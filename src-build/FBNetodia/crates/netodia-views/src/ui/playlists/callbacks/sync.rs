//! One explicit action against the open playlist. The full remote ID stays
//! in Rust. Slint's legacy i32 detail sentinel never identifies a write.
use std::sync::Arc;
use std::sync::atomic::Ordering;

use netodia_app::state::AppState;
use netodia_core::error::{AppError, describe};
use netodia_ui::{AppWindow, PlaylistDetail};
use slint::{ComponentHandle, SharedString};

use super::super::{PlaylistsUi, fetch_grid, refresh_detail};

pub(super) fn wire(ui: &AppWindow, state: &AppState, pu: &Arc<PlaylistsUi>) {
    let state = state.clone();
    let pu = pu.clone();
    let weak = ui.as_weak();
    ui.global::<PlaylistDetail>().on_sync_remote(move |write| {
        let Some(ui) = weak.upgrade() else { return };
        let detail = ui.global::<PlaylistDetail>();
        let id = pu.detail_playlist_id();
        if pu.is_local()
            || !detail.get_cloud_collection()
            || detail.get_loading()
            || detail.get_sync_busy()
            || id < 0
        {
            return;
        }
        let target = if write {
            if !detail.get_confirm_subscription() {
                return;
            }
            let Some(target) =
                pu.subscription.lock().clone().filter(|target| target.is_current(&state.cloud, id))
            else {
                return;
            };
            Some(target)
        } else {
            None
        };
        detail.set_confirm_subscription(false);
        detail.set_sync_busy(true);
        detail.set_sync_conflict(false);
        detail.set_sync_message(SharedString::default());
        detail.set_sync_confirmed(false);
        let weak = weak.clone();
        let pu = pu.clone();
        let request = pu.detail_request.load(Ordering::Acquire);
        let generation = state.cloud.status().generation;
        let s = state.clone();
        state.runtime.spawn(async move {
            if pu.detail_request.load(Ordering::Acquire) != request
                || s.cloud.status().generation != generation
            {
                return;
            }
            let result = if let Some(target) = target {
                s.cloud.set_playlist_subscription(&target).await.map(Some)
            } else {
                refresh_detail(&s, &pu, weak.clone(), id).await.map(|()| None)
            };
            if s.cloud.status().generation != generation {
                return;
            }
            let reload = write && result.is_ok();
            if reload {
                pu.grid.categories.lock().remove(&0);
            }
            let view = pu.clone();
            let cloud = s.cloud.clone();
            let _ = weak.upgrade_in_event_loop(move |ui| {
                if cloud.status().generation != generation
                    || view.detail_request.load(Ordering::Acquire) != request
                    || view.detail_playlist_id() != id
                    || view.is_local()
                {
                    return;
                }
                let g = ui.global::<PlaylistDetail>();
                g.set_sync_busy(false);
                match result {
                    Ok(Some(updated)) => {
                        g.set_subscription_state(if updated.subscribed() { 2 } else { 1 });
                        *view.subscription.lock() = Some(updated);
                        g.set_sync_confirmed(true);
                    }
                    Ok(None) => {}
                    Err(err) => {
                        // No further write until a fresh header verifies eligibility again.
                        view.subscription.lock().take();
                        g.set_subscription_state(0);
                        g.set_sync_conflict(matches!(&err, AppError::PlaylistConflict));
                        g.set_sync_message(describe(&err).into());
                    }
                }
            });
            if reload && pu.category.load(Ordering::Acquire) == 0 && pu.section_active() {
                pu.grid_job.lock().cancel();
                if let Err(error) = fetch_grid(&s, &pu, weak).await {
                    log::warn!("playlist collection refresh failed: {}", describe(&error));
                }
            }
        });
    });
}
