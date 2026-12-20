//! Playlists grid: DB fetch + filter / sort / chunk / prewarm logic. Mirrors
//! `albums::grid`.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, Model, ModelRc, VecModel, Weak};
use tokio_util::sync::CancellationToken;

use super::state::{CachedGrid, GRID_PREWARM_AHEAD, GridData, GridIndexCache};
use super::{PlaylistsUi, to_slint_playlist_row};
use crate::ui::grid_prewarm;
use crate::ui::grid_rows::chunk_rows;
use crate::ui::row_match;
use crate::ui::util::len_as_i32;
use netodia_app::platforms::{Platform, PlaylistKey};
use netodia_app::state::AppState;
use netodia_core::entities::cloud::{MusicLibraryCategory, Playlist as CloudPlaylist};
use netodia_core::entities::playlist::PlaylistStats;
use netodia_core::error::{AppResult, describe};
use netodia_ui::{AppWindow, PlaylistGridRow as UiPlaylistGridRow, Playlists};

// Bound recommendation staleness while ordinary tab switches stay entirely in memory.
pub(super) const CATEGORY_CACHE_TTL: Duration = Duration::from_mins(5);

/// Paint the category's last successful snapshot before starting any background refresh.
/// Returns whether it is fresh enough to skip the request. UI thread only.
pub(super) fn restore_cached_grid(
    ui: &AppWindow,
    playlists_ui: &PlaylistsUi,
    account_generation: u64,
) -> bool {
    let fresh = playlists_ui.restore_category(account_generation);
    rebuild_grid(ui, playlists_ui);
    let count = ui.global::<Playlists>().get_total_count();
    set_cloud_state(ui, false, None, count);
    fresh
}

/// Fetch the current source and prewarm covers before publishing the grid.
pub async fn fetch_grid(
    state: &AppState,
    playlists_ui: &Arc<PlaylistsUi>,
    weak: Weak<AppWindow>,
) -> AppResult<()> {
    fetch_grid_inner(state, playlists_ui, weak, false).await
}

/// `stats_changed`-driven grid refresh: recount only the stat-dependent smart
/// playlists (others keep their previous counts, which a play stat change can't
/// move). Gated upstream by `has_stat_dependent_smart_playlists`.
pub async fn fetch_grid_stats(
    state: &AppState,
    playlists_ui: &Arc<PlaylistsUi>,
    weak: Weak<AppWindow>,
) -> AppResult<()> {
    fetch_grid_inner(state, playlists_ui, weak, false).await
}

#[derive(Default)]
pub(super) struct PageJobs {
    active: Option<(u64, u64, CancellationToken)>,
    last_error: Option<Instant>,
}

impl PageJobs {
    pub(super) fn cancel(&mut self) {
        if let Some((_, _, token)) = self.active.take() {
            token.cancel();
        }
        self.last_error = None;
    }
}

struct Page {
    request: u64,
    category: i32,
    generation: u64,
    token: CancellationToken,
    delay: Duration,
    prior: Option<Arc<GridData>>,
}

impl Page {
    fn start(pu: &PlaylistsUi, generation: u64, more: bool) -> Option<Self> {
        let _gate = pu.section.gate();
        let category = pu.category.load(Ordering::Acquire);
        let prior = if more {
            let cache = pu.grid.categories.lock();
            let entry = cache.get(&category)?;
            if entry.account_generation != generation || entry.data.next_offset.is_none() {
                return None;
            }
            Some(entry.data.clone())
        } else {
            None
        };
        let mut jobs = pu.grid_job.lock();
        if category != super::LOCAL_CATEGORY
            && let Some((active, epoch, _)) = &jobs.active
            && *epoch == generation
            && pu.grid_request_current(*active)
        {
            return None;
        }
        let delay = jobs
            .last_error
            .map_or(Duration::ZERO, |t| Duration::from_secs(2).saturating_sub(t.elapsed()));
        jobs.cancel();
        let request = pu.grid_request.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
        let token = CancellationToken::new();
        jobs.active = Some((request, generation, token.clone()));
        Some(Self { request, category, generation, token, delay, prior })
    }

    fn current(&self, pu: &PlaylistsUi, cloud: &netodia_app::cloud::CloudService) -> bool {
        !self.token.is_cancelled()
            && pu.grid_request_current(self.request)
            && pu.category.load(Ordering::Acquire) == self.category
            && (self.category == super::LOCAL_CATEGORY
                || cloud.status().generation == self.generation)
    }

    async fn load(&self, state: &AppState) -> AppResult<GridData> {
        if self.category == super::LOCAL_CATEGORY {
            return netodia_app::library::playlists::get_playlists(&state.db)
                .await
                .map(GridData::new);
        }
        if !self.delay.is_zero() {
            tokio::time::sleep(self.delay).await;
        }
        if self.generation != state.cloud.status().generation {
            return Err(netodia_core::error::AppError::network_msg("网易云账号已切换"));
        }
        let offset = self.prior.as_ref().and_then(|data| data.next_offset).unwrap_or(0);
        let category = MusicLibraryCategory::from_index(self.category);
        let account = state.cloud.status().account.map_or(0, |a| a.id);
        let (page, more) = state.cloud.library_playlists_page(category, offset).await?;
        let prior = self.prior.as_ref().map_or(&[][..], |data| data.playlists.as_slice());
        Ok(merge_page(prior, page, account, offset, more, |id| {
            state.cloud.cached_playlist_duration(id)
        }))
    }
}

fn merge_page(
    prior: &[PlaylistStats],
    page: Vec<CloudPlaylist>,
    account: i64,
    offset: u64,
    more: bool,
    duration: impl Fn(i64) -> Option<u64>,
) -> GridData {
    // The endpoint filters created and collected playlists after paging. An
    // empty filtered page may still have a successor at the next raw offset.
    let key = |id: i64| PlaylistKey {
        platform: Platform::NetEase,
        account: account.to_string(),
        original: id.to_string(),
    };
    let mut seen: HashSet<_> = prior.iter().map(|p| key(p.id)).collect();
    let mut rows = prior.to_vec();
    for playlist in page {
        if playlist.id <= 0 || !seen.insert(key(playlist.id)) {
            continue;
        }
        let cover = playlist
            .cover_url
            .clone()
            .filter(|url| crate::ui::remote_covers::is_remote_artwork_url(url));
        let duration = duration(playlist.id);
        rows.push(cloud_playlist_stats(playlist, cover, duration));
    }
    let mut result = GridData::new(rows);
    result.next_offset = offset.checked_add(30).filter(|next| more && *next <= 100_000);
    result.refreshed = refresh_time();
    result
}

pub(super) fn refresh_time() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    format!("{:02}:{:02}:{:02} UTC", secs / 3600 % 24, secs / 60 % 60, secs % 60)
}

pub(super) async fn fetch_grid_inner(
    state: &AppState,
    playlists_ui: &Arc<PlaylistsUi>,
    weak: Weak<AppWindow>,
    more: bool,
) -> AppResult<()> {
    let Some(page) = Page::start(playlists_ui, state.cloud.status().generation, more) else {
        return Ok(());
    };
    let pu = playlists_ui.clone();
    let request = page.request;
    let _ = weak.upgrade_in_event_loop(move |ui| {
        if pu.grid_request_current(request) {
            let count = ui.global::<Playlists>().get_total_count();
            set_cloud_state(&ui, true, None, count);
        }
    });
    let result = tokio::select! {
        biased;
        ()=page.token.cancelled()=>return Ok(()),
        result=page.load(state)=>result,
    };
    let pu = playlists_ui.clone();
    let cloud = state.cloud.clone();
    {
        let _gate = pu.section.gate();
        if !page.current(&pu, &cloud) {
            return Ok(());
        }
        let mut jobs = pu.grid_job.lock();
        jobs.active = None;
        jobs.last_error = result.as_ref().err().map(|_| Instant::now());
    }
    let error = match result {
        Ok(data) => {
            let _gate = pu.section.gate();
            if !page.current(&pu, &cloud) {
                return Ok(());
            }
            let data = Arc::new(data);
            pu.grid.categories.lock().insert(
                page.category,
                CachedGrid {
                    account_generation: page.generation,
                    fetched_at: Instant::now(),
                    data: data.clone(),
                },
            );
            *pu.grid.data.lock() = data;
            *pu.grid.index_cache.lock() = None;
            None
        }
        Err(error) => Some(error),
    };
    if error.is_none() && page.category == super::LOCAL_CATEGORY {
        grid_prewarm::prewarm_off_thread(playlists_ui, PlaylistsUi::prewarm_visible_covers).await;
    }
    let message = error.as_ref().map(|e| describe(e));
    let _ = weak.upgrade_in_event_loop(move |ui| {
        if !page.current(&pu, &cloud) {
            return;
        }
        rebuild_grid(&ui, &pu);
        let count = ui.global::<Playlists>().get_total_count();
        set_cloud_state(&ui, false, message, count);
    });
    error.map_or(Ok(()), Err)
}

fn cloud_playlist_stats(
    playlist: CloudPlaylist,
    thumbnail_path: Option<String>,
    duration_ms: Option<u64>,
) -> PlaylistStats {
    PlaylistStats {
        id: playlist.id,
        name: playlist.name,
        description: playlist.description,
        thumbnail_path,
        is_smart: false,
        smart_criteria: None,
        created_at: String::new(),
        updated_at: String::new(),
        custom_thumbnail: false,
        track_count: i32::try_from(playlist.track_count).unwrap_or(i32::MAX),
        total_duration_ms: duration_ms
            .map_or(0, |duration| i64::try_from(duration).unwrap_or(i64::MAX)),
    }
}

fn set_cloud_state(ui: &AppWindow, loading: bool, error: Option<String>, count: i32) {
    let g = ui.global::<Playlists>();
    g.set_cloud_loading(loading);
    g.set_cloud_error(error.map_or_else(slint::SharedString::default, slint::SharedString::from));
    g.set_total_count(count);
}

/// Rebuild the grid model from the cached grid data — no DB hit. Same
/// memoization contract as `albums::grid::rebuild_grid`.
pub fn rebuild_grid(ui: &AppWindow, playlists_ui: &PlaylistsUi) {
    let g = ui.global::<Playlists>();
    let sort_field = g.get_sort_field().to_string();
    let sort_dir = g.get_sort_dir().to_string();
    let filter = g.get_filter().to_string();
    let columns = g.get_columns().max(1);

    let data = playlists_ui.grid.data.lock().clone();
    g.set_has_more(data.next_offset.is_some());
    g.set_last_refresh(data.refreshed.as_str().into());

    let rows = {
        let mut cache = playlists_ui.grid.index_cache.lock();
        let stale =
            !matches!(cache.as_ref(), Some(c) if c.matches(&filter, &sort_field, &sort_dir));
        if stale {
            let indices = compute_indices(&data, &sort_field, &sort_dir, &filter);
            *cache = Some(GridIndexCache { filter, sort_field, sort_dir, indices });
        }
        let indices = cache.as_ref().map_or(&[][..], |c| c.indices.as_slice());
        chunk_indices(&data, indices, columns)
    };
    let total = len_as_i32(data.playlists.len());

    g.set_total_count(total);
    let model = g.get_grid_rows();
    if let Some(vm) = model.as_any().downcast_ref::<VecModel<UiPlaylistGridRow>>() {
        vm.set_vec(rows);
    } else {
        g.set_grid_rows(ModelRc::new(VecModel::from(rows)));
    }
}

pub(super) fn compute_indices(
    data: &GridData,
    sort_field: &str,
    sort_dir: &str,
    filter: &str,
) -> Vec<usize> {
    let needle = row_match::fold_needle(filter);
    let mut indices: Vec<usize> = if needle.is_empty() {
        (0..data.playlists.len()).collect()
    } else {
        data.playlists
            .iter()
            .enumerate()
            .filter(|(_, p)| needle.contains(&p.name))
            .map(|(i, _)| i)
            .collect()
    };
    sort_playlist_indices(&mut indices, data, sort_field, sort_dir);
    indices
}

fn chunk_indices(data: &GridData, indices: &[usize], columns: i32) -> Vec<UiPlaylistGridRow> {
    chunk_rows(
        indices,
        columns,
        |&i| to_slint_playlist_row(&data.playlists[i]),
        |playlists| UiPlaylistGridRow { playlists },
    )
}

/// Sort `indices` into the grid data by the chosen field. `playlist_stats`
/// is fetched in `updated_at DESC` order, so any other sort must be done
/// in memory.
///
/// Supported fields:
/// * `"name"` — case-insensitive, with name as the deterministic tiebreaker.
/// * `"track_count"` — primary key; name (asc) as a stable tiebreaker.
/// * `"updated"` (default) — `updated_at` RFC3339 string (lex = chrono).
fn sort_playlist_indices(indices: &mut [usize], data: &GridData, field: &str, dir: &str) {
    match field {
        "track_count" => indices
            .sort_by_cached_key(|&i| (data.playlists[i].track_count, data.keys[i].name_lc.clone())),
        "name" => indices.sort_by_cached_key(|&i| data.keys[i].name_lc.clone()),
        // "updated" and anything unrecognised fall through to the default
        // (most-recently-updated first).
        _ => {
            // Cloud rows have no update timestamp: equal keys must retain the server's order.
            if dir == "desc" {
                indices.sort_by_cached_key(|&i| {
                    std::cmp::Reverse(data.playlists[i].updated_at.clone())
                });
            } else {
                indices.sort_by_cached_key(|&i| data.playlists[i].updated_at.clone());
            }
            return;
        }
    }
    if dir == "desc" {
        indices.reverse();
    }
}

/// The first `GRID_PREWARM_AHEAD` distinct thumbnail paths in display order —
/// the covers first on screen, which `PlaylistsUi::prewarm_visible_covers`
/// warms. The cap counts kept *paths*, so a run of thumbnail-less playlists is
/// walked past rather than spending the budget on them.
pub(super) fn first_screenful_paths(data: &GridData) -> Vec<PathBuf> {
    grid_prewarm::unique_artwork_paths(
        data.playlists.iter().map(|p| {
            p.thumbnail_path
                .as_deref()
                .filter(|url| !crate::ui::remote_covers::is_remote_artwork_url(url))
        }),
        GRID_PREWARM_AHEAD,
    )
}

#[cfg(test)]
mod paging_tests {
    use super::*;

    fn item(id: i64, name: &str) -> CloudPlaylist {
        CloudPlaylist { id, name: name.into(), ..CloudPlaylist::default() }
    }

    #[test]
    fn filtered_empty_pages_can_continue_and_refresh_replaces_deleted_rows() {
        let empty = merge_page(&[], Vec::new(), 7, 0, true, |_| None);
        assert_eq!(empty.next_offset, Some(30));
        let a = merge_page(&[], vec![item(1, "Same"), item(2, "Same")], 7, 30, true, |_| None);
        let b =
            merge_page(&a.playlists, vec![item(2, "Same"), item(3, "Third")], 7, 60, false, |_| {
                None
            });
        assert_eq!(b.next_offset, None);
        assert_eq!(b.playlists.iter().map(|p| p.id).collect::<Vec<_>>(), [1, 2, 3]);
        let changed = merge_page(&[], vec![item(2, "Mobile edit")], 7, 0, false, |_| None);
        assert_eq!(changed.playlists.len(), 1);
        assert_eq!(changed.playlists[0].name, "Mobile edit");
    }

    #[test]
    fn page_work_deduplicates_and_cancels_on_account_change() {
        let pu = PlaylistsUi::new(Arc::new(super::super::CoverThumbs::new()), None);
        let Some(first) = Page::start(&pu, 7, false) else { unreachable!() };
        assert!(Page::start(&pu, 7, false).is_none());
        assert!(Page::start(&pu, 7, true).is_none());
        let Some(other) = Page::start(&pu, 8, false) else { unreachable!() };
        assert!(first.token.is_cancelled());
        pu.clear_account_data();
        assert!(other.token.is_cancelled());
        assert!(!pu.grid_request_current(other.request));
    }
}
