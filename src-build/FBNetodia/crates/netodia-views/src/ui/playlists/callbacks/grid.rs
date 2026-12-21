//! `Playlists.*` grid callbacks: lazy cover lookup, re-chunk on column
//! count, client-side filter, the open-playlist drill-in, and the
//! per-id name / description lookups backing the grid card's Rename overlay.

use std::sync::Arc;

use slint::{ComponentHandle, SharedString};

use crate::ui::callbacks::macros::spawn_logged;
use crate::ui::playlists::{self as playlists_ui_mod, PlaylistsUi};
use netodia_app::services::view_state::mutate_view_state;
use netodia_app::state::AppState;
use netodia_core::error::describe;
use netodia_ui::{AppWindow, Playlists};

/// Wire the `Playlists` grid callbacks. See [`super::wire`].
pub(super) fn wire(ui: &AppWindow, state: &AppState, playlists_ui: &Arc<PlaylistsUi>) {
    let playlists = ui.global::<Playlists>();
    wire_paging(ui, state, playlists_ui);
    let weak = ui.as_weak();

    wire_covers(ui, state, playlists_ui);

    {
        let pu = playlists_ui.clone();
        let weak = weak.clone();
        playlists.on_columns_changed(move |_cols| {
            let Some(ui) = weak.upgrade() else { return };
            playlists_ui_mod::rebuild_grid(&ui, &pu);
        });
    }

    {
        let pu = playlists_ui.clone();
        let weak = weak.clone();
        playlists.on_apply_filter(move |_text| {
            let Some(ui) = weak.upgrade() else { return };
            playlists_ui_mod::rebuild_grid(&ui, &pu);
        });
    }

    {
        let s = state.clone();
        let pu = playlists_ui.clone();
        let weak = weak.clone();
        playlists.on_open_playlist(move |playlist_id| {
            let id = match playlist_id.to_string().parse::<i64>() {
                Ok(id) if id > 0 => id,
                _ => {
                    log::warn!("playlists::open_playlist: invalid playlist id");
                    return;
                }
            };

            if let Some(ui) = weak.upgrade() {
                let grid = ui.global::<Playlists>();
                grid.set_retry_detail(SharedString::default());
                grid.set_cloud_error(SharedString::default());
                grid.set_retry_special(-1);
            }
            let open = pu.begin_open(id);
            let s_fetch = s.clone();
            let pu_fetch = pu.clone();
            let weak_fetch = weak.clone();
            spawn_logged!(
                s_fetch,
                "playlists::open_playlist",
                playlists_ui_mod::open_playlist(
                    &s_fetch,
                    &pu_fetch,
                    weak_fetch,
                    open,
                    netodia_ui::NavEnterFrom::Right
                )
            );

            s.runtime.spawn_blocking(crate::ui::grid_prewarm::hand_back_covers);

            let s_disk = s.clone();
            let pending = pu.clone();
            s.runtime.spawn_blocking(move || {
                if let Err(e) = mutate_view_state(&s_disk.paths, |view| {
                    if pending.detail_request.load(std::sync::atomic::Ordering::Acquire)
                        == open.request
                    {
                        view.last_playlist_category = Some(open.category);
                        view.last_detail_ids.insert(
                            crate::ui::track_list_view::view_id::PLAYLIST_DETAIL.to_owned(),
                            id,
                        );
                    }
                }) {
                    log::warn!("playlists::open_playlist persist: {}", describe(&e));
                }
            });
        });
    }

    // row-name / row-description: per-id lookups against the cached
    // grid `PlaylistStats` list — back the grid card's "Rename" overlay
    // which only carries the playlist id (the `PlaylistGridRow` doesn't
    // include description).
    {
        let pu = playlists_ui.clone();
        playlists.on_row_name(move |id| {
            pu.grid_stats_by_id(i64::from(id))
                .map(|p| SharedString::from(p.name.as_str()))
                .unwrap_or_default()
        });
    }
    {
        let pu = playlists_ui.clone();
        playlists.on_row_description(move |id| {
            pu.grid_stats_by_id(i64::from(id))
                .and_then(|p| p.description)
                .map(SharedString::from)
                .unwrap_or_default()
        });
    }
}

fn wire_covers(ui: &AppWindow, state: &AppState, pu: &Arc<PlaylistsUi>) {
    let weak = ui.as_weak();
    let s = state.clone();
    let pu = pu.clone();
    ui.global::<Playlists>().on_request_cover(move |path, _| {
        if pu.is_local() {
            return crate::ui::grid_prewarm::grid_cover(path.as_str());
        }
        if path.is_empty() {
            return slint::Image::default();
        }
        let status = s.cloud.status();
        if status.account.is_none() {
            return slint::Image::default();
        }
        let generation = status.generation;
        let mut cards = pu.cards.lock();
        if cards.as_ref().is_some_and(|(id, _)| *id != generation) {
            cards.take();
        }
        let (_, cache) = cards.get_or_insert_with(|| {
            let w = weak.clone();
            let cloud = s.cloud.clone();
            let token = cloud.account_tasks_token().child_token();
            let cache = crate::ui::remote_covers::RemoteCoverThumbs::for_playlists(
                s.http_client().clone(),
                s.runtime.clone(),
                token,
                move || {
                    if cloud.status().generation != generation {
                        return;
                    }
                    let account = cloud.clone();
                    let _ = w.upgrade_in_event_loop(move |ui| {
                        let g = ui.global::<Playlists>();
                        if !g.get_local() && account.status().generation == generation {
                            g.set_remote_artwork_revision(
                                g.get_remote_artwork_revision().wrapping_add(1),
                            );
                        }
                    });
                },
            );
            (generation, Arc::new(cache))
        });
        let cache = cache.clone();
        drop(cards);
        cache.get_or_schedule(path.as_str())
    });
}

fn wire_paging(ui: &AppWindow, state: &AppState, playlists_ui: &Arc<PlaylistsUi>) {
    let playlists = ui.global::<Playlists>();
    {
        let state = state.clone();
        let pu = playlists_ui.clone();
        let weak = ui.as_weak();
        playlists.on_retry_cloud(move || {
            let state = state.clone();
            let pu = pu.clone();
            let weak = weak.clone();
            let runtime = state.runtime.clone();
            runtime.spawn(async move {
                if let Err(error) = playlists_ui_mod::fetch_grid(&state, &pu, weak).await {
                    log::warn!("playlists::retry_cloud: {}", describe(&error));
                }
            });
        });
    }

    let next_ui = ui.as_weak();
    let next_state = state.clone();
    let next_pu = playlists_ui.clone();
    playlists.on_load_more(move || {
        let s = next_state.clone();
        let pu = next_pu.clone();
        let weak = next_ui.clone();
        if let Some(ui) = weak.upgrade() {
            let g = ui.global::<Playlists>();
            if g.get_cloud_loading() || !g.get_has_more() || g.get_local() {
                return;
            }
        }
        s.runtime.clone().spawn(async move {
            if let Err(error) = super::super::grid::fetch_grid_inner(&s, &pu, weak, true).await {
                log::warn!("playlists::next_page: {}", describe(&error));
            }
        });
    });
}
