//! Search fetch flow: debounced commit → `NetEase` song search → stale-token
//! guard → cover prewarm → apply. Plus the 2-second delayed history-add
//! scheduler.
//!
//! Where the results *go* is [`super::apply`]; what wins the Top Result card
//! is [`super::top_result`].

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use slint::{ComponentHandle, ModelRc, SharedString, VecModel, Weak};

use super::SearchUi;
use super::apply::apply_results_to_slint;
use netodia_app::library;
use netodia_app::state::AppState;
use netodia_core::entities::cloud::{SearchKind, Song};
use netodia_core::entities::search::SearchResults;
use netodia_core::error::{AppResult, describe};
use netodia_ui::{AppWindow, Search};

/// Bump the fetch token, search `NetEase` for songs, and (if the token is still
/// current after the request resolves) apply the result to the Slint
/// models. A newer keystroke that supersedes this one will have moved
/// the token, and the post-fetch check drops the stale UI write.
///
/// Loading state: set ON synchronously *before* the await so the view's
/// "Searching…" line is visible during the round-trip; turned OFF in
/// the apply step. Empty query bypasses the fetch and clears
/// everything synchronously.
pub async fn kick_search(
    state: &AppState,
    search_ui: &Arc<SearchUi>,
    weak: &Weak<AppWindow>,
    query: String,
    my_token: u64,
    cancellation: tokio_util::sync::CancellationToken,
    local: bool,
) -> AppResult<()> {
    let trimmed = query.trim().to_owned();
    if search_ui.fetch_token.load(Ordering::Acquire) != my_token {
        return Ok(());
    }
    let account_task = if local {
        tokio_util::sync::CancellationToken::new()
    } else {
        state.cloud.account_tasks_token()
    };
    let account = if local { u64::MAX } else { state.cloud.status().generation };
    let fetched = tokio::select! {
        biased;
        () = cancellation.cancelled() => {
            log::debug!(target: "flagship_perf", "FBPERF search_cancelled");
            return Ok(());
        }
        () = state.shutdown_token.cancelled() => return Ok(()),
        () = account_task.cancelled() => {
            log::debug!(target: "flagship_perf", "FBPERF search_cancelled");
            Err(netodia_core::error::AppError::network_msg("网易云账号已变更，请重试搜索"))
        },
        result = async {
            if local {
                return library::search::search_all(&state.db, trimmed.clone()).await;
            }
            let cloud = tokio::time::timeout(
                Duration::from_secs(12),
                state.cloud.search(&trimmed, SearchKind::Songs, 0),
            )
            .await
            .map_err(|_| netodia_core::error::AppError::network_msg("搜索超时"))??;
            Ok(SearchResults {
                tracks: cloud.songs.into_iter().map(|song| cloud_song_row(song, state)).collect(),
                albums: Vec::new(),
                artists: Vec::new(),
                genres: Vec::new(),
            })
        } => result,
    };
    let results = match fetched {
        Ok(results) => results,
        Err(error) => {
            if search_ui.fetch_token.load(Ordering::Relaxed) == my_token {
                let search_ui = search_ui.clone();
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    let search = ui.global::<Search>();
                    if search_ui.fetch_token.load(Ordering::Acquire) == my_token
                        && ui.global::<netodia_ui::Nav>().get_selected_index() == 0
                        && search.get_query().trim() == trimmed
                    {
                        search.set_account_changed(account_task.is_cancelled());
                        search.set_loading(false);
                        search.set_failed(true);
                        search.set_results_ready(true);
                    }
                });
            }
            return Err(error);
        }
    };
    if search_ui.fetch_token.load(Ordering::Acquire) != my_token {
        return Ok(());
    }
    prewarm_result_covers(search_ui, &results).await;
    if search_ui.fetch_token.load(Ordering::Acquire) != my_token {
        return Ok(());
    }

    apply_results_to_slint(
        search_ui,
        weak,
        &results,
        &trimmed,
        Some((my_token, account, account_task)),
    );
    // Schedule the 2-second delayed history add. The 2 s window is
    // Tauri parity — a query the user paused on long enough is worth
    // remembering; a fast typo isn't.
    schedule_history_add(state, search_ui, weak, query);
    Ok(())
}

/// Adapt `NetEase` search songs to the shared track-list projection. The empty local path and the
/// exact remote ID keep cloud results out of `SQLite` while letting the standard row renderer fetch
/// their remote artwork and cloud playback callbacks handle activation.
fn cloud_song_row(song: Song, state: &AppState) -> netodia_core::entities::track::TrackListRow {
    let artist = song.artist_names();
    let artwork_path =
        song.album.cover_url.filter(|url| crate::ui::remote_covers::is_remote_artwork_url(url));
    netodia_core::entities::track::TrackListRow {
        id: song.id,
        file_path: String::new(),
        file_name: song.name.clone(),
        title: song.name,
        artist: (!artist.is_empty()).then_some(artist),
        album_artist: None,
        album: (!song.album.name.is_empty()).then_some(song.album.name),
        genre: None,
        track_number: None,
        disc_number: None,
        year: None,
        duration_ms: i64::try_from(song.duration_ms).unwrap_or(i64::MAX),
        artwork_path,
        is_favorite: state.cloud.cached_is_liked(song.id).unwrap_or(false),
        rating: 0,
        album_id: (song.album.id > 0).then_some(song.album.id),
        artist_id: song.artists.first().map(|artist| artist.id),
        genre_id: None,
        date_added: String::new(),
        sort_key: None,
    }
}

/// Warm every result surface's covers off-thread before the apply. Returns
/// whether it actually yielded, which is what obliges the caller to re-check
/// its fetch token.
///
/// Track rows resolve their thumbnail per mounted row through `RowCovers.request`, and the
/// Album / Artist strip cards via lazy `request-*-cover` lookups that decode on miss *on the
/// UI thread* — without this, a cold cache pays one synchronous decode per card at paint time.
///
/// Three prewarms rather than one because the three lists land in three
/// different tiers, so each is capped against its own capacity. Result sets
/// are LIMIT-bounded, so no cap binds today.
async fn prewarm_result_covers(search_ui: &Arc<SearchUi>, results: &SearchResults) -> bool {
    let track_covers: Vec<PathBuf> = crate::ui::grid_prewarm::unique_artwork_paths(
        results.tracks.iter().map(|t| t.artwork_path.as_deref()),
        search_ui.cover_thumbs.capacity(),
    );
    let album_covers: Vec<PathBuf> = crate::ui::grid_prewarm::unique_artwork_paths(
        results.albums.iter().map(|a| a.artwork_path.as_deref()),
        search_ui.album_strip_thumbs.capacity(),
    );
    let artist_covers: Vec<PathBuf> = crate::ui::grid_prewarm::unique_artwork_paths(
        results.artists.iter().map(|a| a.image_path.as_deref()),
        search_ui.artist_strip_thumbs.capacity(),
    );
    if track_covers.is_empty() && album_covers.is_empty() && artist_covers.is_empty() {
        return false;
    }

    let row_thumbs = search_ui.cover_thumbs.clone();
    let album_thumbs = search_ui.album_strip_thumbs.clone();
    let artist_thumbs = search_ui.artist_strip_thumbs.clone();
    let _ = tokio::task::spawn_blocking(move || {
        if !track_covers.is_empty() {
            row_thumbs.prewarm(&track_covers);
        }
        if !album_covers.is_empty() {
            album_thumbs.prewarm(&album_covers);
        }
        if !artist_covers.is_empty() {
            artist_thumbs.prewarm(&artist_covers);
        }
    })
    .await;
    true
}

/// Re-derive everything visible from `last_results` — no DB hit, the apply step owning the
/// slice, sort and label logic. Named for the operation rather than for the
/// `show-all-tracks` toggle it started as: the sort is the other caller, and it re-derives
/// the two strips and the Top Result along with the Songs slice.
pub fn reapply_cached_results(search_ui: &Arc<SearchUi>, weak: &Weak<AppWindow>) {
    let Some(results) = search_ui.state().last_results.lock().clone() else {
        return;
    };
    let query = search_ui.state().last_query.lock().clone();
    apply_results_to_slint(search_ui, weak, &results, &query, None);
}

/// 2-second delayed history add. The history token is bumped on every
/// keystroke (via the `query-changed` callback in `callbacks::query`); the
/// delayed task captures the token at spawn time and bails if a newer
/// keystroke moved it. After persisting, pushes the returned ordered
/// `Vec<String>` into `Search.recent-rows` so the empty-input state
/// surfaces the latest add at the top.
pub fn schedule_history_add(
    state: &AppState,
    search_ui: &Arc<SearchUi>,
    weak: &Weak<AppWindow>,
    query: String,
) {
    let my_token = search_ui.history_token.load(Ordering::Relaxed);
    let s = state.clone();
    let su = search_ui.clone();
    let weak = weak.clone();
    state.runtime.clone().spawn(async move {
        tokio::time::sleep(Duration::from_secs(2)).await;
        if su.history_token.load(Ordering::Relaxed) != my_token {
            return; // newer keystroke since we scheduled; bail.
        }
        match library::search::add_search_history(&s, query).await {
            Ok(rows) => {
                (*su.state().recent.lock()).clone_from(&rows);
                push_recent_rows_to_slint(&weak, rows);
            }
            Err(e) => log::warn!("search::add_history: {}", describe(&e)),
        }
    });
}

/// Push a freshly-loaded recent-searches list into `Search.recent-rows`.
/// Called from `callbacks::recent` on initial hydrate, after a successful
/// history-add, and after `recent-remove` / `recent-clear`.
/// A **fresh** model rather than `set_vec` on the one already there, which the rest of the
/// tree prefers: the chip strip packs its rows through a `pure callback` reading this
/// property, and a cached pure result is only re-evaluated when a property it read is
/// dirtied. Writing through the existing model leaves the property untouched, so a
/// reorder — or an add at the history cap, both of which keep the length — would paint the
/// previous terms. Nothing here holds a `ListView` delegate cache worth the reuse.
pub fn push_recent_rows_to_slint(weak: &Weak<AppWindow>, rows: Vec<String>) {
    let weak = weak.clone();
    let _ = slint::invoke_from_event_loop(move || {
        let Some(ui) = weak.upgrade() else { return };
        let ss: Vec<SharedString> = rows.into_iter().map(SharedString::from).collect();
        ui.global::<Search>().set_recent_rows(ModelRc::from(Rc::new(VecModel::from(ss))));
    });
}
