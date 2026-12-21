//! `Search.*` query callbacks: keystroke debounce, commit → FTS fetch,
//! and the compact/full Songs toggle. See [`super::wire`].

use std::sync::Arc;
use std::sync::atomic::Ordering;

use slint::ComponentHandle;

use super::groups::Groups;
use crate::ui::search::{self as search_ui_mod, SearchUi, apply, fetch};
use netodia_ui::{AppWindow, Search};

/// Wire the query / debounce / show-all callbacks.
pub(super) fn wire(ui: &AppWindow, search_ui: &Arc<SearchUi>, groups: &Groups) {
    let g = ui.global::<Search>();
    let weak = ui.as_weak();

    {
        let weak = weak.clone();
        g.on_select_source(move |filter| {
            let Some(ui) = weak.upgrade() else { return };
            let search = ui.global::<Search>();
            if (0..=2).contains(&filter) && filter != search.get_source_filter() {
                search.set_source_filter(filter);
                search.set_local_source(filter == 1);
                let query = search.get_query();
                search.invoke_query_changed(query.clone());
                search.invoke_commit_search(query);
            }
        });
    }

    // A keystroke invalidates in-flight requests before the debounce can commit the new text.
    // Clear the rendered rows and selection on the same tick.
    {
        let su = search_ui.clone();
        let groups = groups.clone();
        let weak = weak.clone();
        g.on_query_changed(move |text| {
            su.history_token.fetch_add(1, Ordering::Relaxed);

            if let Some(ui) = weak.upgrade() {
                groups.clear(&ui);
                let g = ui.global::<Search>();
                g.set_show_all_tracks(false);
                g.set_scroll_anchor(0.0);
                g.set_focused_track(slint::SharedString::default());
                g.set_restore_input(true);
                apply::clear_results_on_ui(&ui);
                let has_keyword = !text.trim().is_empty();
                g.set_has_keyword(has_keyword);
                g.set_loading(has_keyword);
                search_ui_mod::clear_selection(&ui, &su);
            }
        });
    }
    {
        let groups = groups.clone();
        let weak = weak.clone();
        let su = search_ui.clone();
        g.on_commit_search(move |text| {
            let Some(ui) = weak.upgrade() else { return };
            let g = ui.global::<Search>();
            let keyword = text.trim();
            if ui.global::<netodia_ui::Nav>().get_selected_index() != 0
                || keyword != g.get_query().trim()
            {
                return;
            }
            g.set_debounce_tick_applied(g.get_debounce_tick_pending());
            groups.clear(&ui);
            apply::clear_results_on_ui(&ui);
            search_ui_mod::clear_selection(&ui, &su);
            if !keyword.is_empty() {
                groups.commit(&ui, keyword.to_owned());
            }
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
