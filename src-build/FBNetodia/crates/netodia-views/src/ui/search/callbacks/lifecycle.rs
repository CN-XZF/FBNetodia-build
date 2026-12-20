//! Search section lifecycle: the `section-active-changed` enter/leave
//! handler — UI-thread model teardown + off-thread cache release. See
//! [`super::wire`].

use std::sync::Arc;
use std::sync::atomic::Ordering;

use slint::ComponentHandle;

use super::NAV_SEARCH;
use crate::ui::search::{SearchUi, apply::teardown_models_on_leave};
use netodia_app::state::AppState;
use netodia_ui::{AppWindow, Nav, Search};

/// Wire the Search section-lifecycle callback.
pub(super) fn wire(ui: &AppWindow, state: &AppState, search_ui: &Arc<SearchUi>) {
    let g = ui.global::<Search>();
    let weak = ui.as_weak();

    // Seed the synchronous shadow from the current nav state: the gate's
    // `ChangeTracker` baselines inside `AppWindow::new()` and fires only on a
    // later difference, so a section the boot doesn't land on gets no edge at
    // all, and the one it does land on gets its edge a frame late — after
    // boot has already read this shadow. See the `SectionActiveGate` bullet
    // in `.claude/rules/ui-patterns.md`.
    search_ui.set_section_active(ui.global::<Nav>().get_selected_index() == NAV_SEARCH);
    let mut account = state.cloud.subscribe();
    let shutdown = state.shutdown_token.clone();
    let cloud = state.cloud.clone();
    let account_weak = weak.clone();
    let account_search = search_ui.clone();
    state.task_tracker.spawn(async move {
        let mut generation = account.borrow_and_update().generation;
        loop {
            tokio::select! {
                () = shutdown.cancelled() => return,
                event = account.changed() => if event.is_err() { return },
            }
            let next = account.borrow_and_update().generation;
            if next == generation {
                continue;
            }
            generation = next;
            let search_ui = account_search.clone();
            let cloud = cloud.clone();
            let _ = account_weak.upgrade_in_event_loop(move |ui| {
                let search = ui.global::<Search>();
                if ui.global::<Nav>().get_selected_index() == NAV_SEARCH
                    && !search.get_local_source()
                    && !search.get_loading()
                    && search.get_results_ready()
                    && !search.get_query().trim().is_empty()
                    && search_ui.result_account.load(Ordering::Acquire) != cloud.status().generation
                {
                    search_ui.state().last_results.lock().take();
                    search_ui.state().last_query.lock().clear();
                    teardown_models_on_leave(&ui);
                    search.set_account_changed(true);
                    search.set_failed(true);
                    search.set_results_ready(true);
                }
            });
        }
    });
    {
        let su = search_ui.clone();
        let s = state.clone();
        let weak = weak.clone();
        g.on_section_active_changed(move |active| {
            su.set_section_active(active);
            if active && let Some(ui) = weak.upgrade() {
                let g = ui.global::<Search>();
                if !g.get_query().trim().is_empty() {
                    g.set_debounce_tick_applied(g.get_debounce_tick_pending());
                    let cached = (g.get_local_source()
                        || su.result_account.load(Ordering::Acquire)
                            == s.cloud.status().generation)
                        && su.state().last_query.lock().as_str() == g.get_query().trim();
                    if cached {
                        super::super::fetch::reapply_cached_results(&su, &weak);
                    } else {
                        g.invoke_commit_search(g.get_query());
                    }
                }
            }
            if !active {
                su.replace_fetch();
                su.history_token.fetch_add(1, Ordering::AcqRel);
            }
            if !active && let Some(ui) = weak.upgrade() {
                // UI-thread teardown — clear the result models +
                // Top Result scalars so the LRU drop pairs with
                // already-released Slint properties (no lingering
                // SharedPixelBuffer Arcs). Keeps `query` +
                // `recent-rows` so a brief flip away and back lands
                // on the same view state.
                teardown_models_on_leave(&ui);
            }
            if !active {
                // Off-thread heavy release — runs after the UI
                // teardown so the LRU clear pairs with already-
                // released Slint properties.
                let su = su.clone();
                let runtime = s.runtime.clone();
                runtime.spawn_blocking(move || su.release_section_state());
            }
        });
    }
}
