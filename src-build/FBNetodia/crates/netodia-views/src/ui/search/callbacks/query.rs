//! `Search.*` query callbacks: keystroke debounce, commit → FTS fetch,
//! and the compact/full Songs toggle. See [`super::wire`].

use std::sync::Arc;
use std::sync::atomic::Ordering;

use slint::ComponentHandle;

use crate::ui::callbacks::macros::spawn_logged;
use crate::ui::search::{self as search_ui_mod, SearchUi, apply, fetch};
use netodia_app::state::AppState;
use netodia_ui::{AppWindow, Search};

/// Wire the query / debounce / show-all callbacks.
pub(super) fn wire(ui: &AppWindow, state: &AppState, search_ui: &Arc<SearchUi>) {
    let g = ui.global::<Search>();
    let weak = ui.as_weak();

    // A keystroke invalidates in-flight requests before the debounce can commit the new text.
    // Clear the rendered rows and selection on the same tick.
    {
        let su = search_ui.clone();
        let weak = weak.clone();
        g.on_query_changed(move |text| {
            su.history_token.fetch_add(1, Ordering::Relaxed);
            su.fetch_token.fetch_add(1, Ordering::AcqRel);
            if let Some(ui) = weak.upgrade() {
                let g = ui.global::<Search>();
                g.set_show_all_tracks(false);
                g.set_scroll_anchor(0.0);
                g.set_focused_track(slint::SharedString::default());
                g.set_restore_input(true);
                apply::clear_results_on_ui(&ui);
                g.set_loading(!text.trim().is_empty());
                search_ui_mod::clear_selection(&ui, &su);
            }
        });
    }
    {
        let s = state.clone();
        let su = search_ui.clone();
        let weak = weak.clone();
        g.on_commit_search(move |text| {
            let s = s.clone();
            let su = su.clone();
            let weak = weak.clone();
            let q = text.to_string();
            // The commit, not `query-changed` beside it, which fires per
            // keystroke. Behind the view's 300 ms debounce or an Enter press.
            log::debug!("search: {q:?}");
            // Reset selection if this commit targets a different
            // query than the one whose results currently populate
            // the model. Previous selection ids reference tracks
            // that may not appear in the new result set, so the
            // "{N} selected" pill would lie. Compare against the
            // cached `last_query` (not `Search.query`, which is
            // the live keystroke text — they're equal at commit
            // time only when the throttle Timer just fired against
            // a quiet field).
            if q.trim() != su.state().last_query.lock().as_str()
                && let Some(ui) = weak.upgrade()
            {
                search_ui_mod::clear_selection(&ui, &su);
            }
            let Some(ui) = weak.upgrade() else { return };
            if ui.global::<netodia_ui::Nav>().get_selected_index() != 0 {
                return;
            }
            let request = su.fetch_token.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
            let g = ui.global::<Search>();
            if q.trim().is_empty() {
                apply::clear_results_on_ui(&ui);
                return;
            }
            g.set_failed(false);
            g.set_results_ready(false);
            g.set_loading(true);
            spawn_logged!(s, "search::commit", fetch::kick_search(&s, &su, &weak, q, request));
        });
    }
    {
        let su = search_ui.clone();
        let weak = weak.clone();
        g.on_toggle_show_all_tracks(move || {
            if let Some(ui) = weak.upgrade() {
                let g = ui.global::<Search>();
                g.set_show_all_tracks(!g.get_show_all_tracks());
            }
            fetch::reapply_cached_results(&su, &weak);
        });
    }
}
