//! Browser-style in-memory back/forward navigation history, tracking the user's path
//! across sidebar-tab switches and detail open/close, walked by Mouse-4 / Mouse-5.
//!
//! [`NavEntry`] is a snapshot of the *visible state* — a section, the tab within it for
//! a section built out of tabs, and the optional detail id open there. [`NavHistory`] is
//! a linear stack with a cursor, where user-initiated navigation truncates the forward
//! portion, as the HTML5 History API does.
//!
//! Recording happens at each user-action call site. The replay path drives the same
//! callbacks, so a single `suppress` flag keeps a replay-triggered callback from
//! re-pushing the entry it just walked to. It is a plain bool rather than a counter, so
//! **the two regions it guards must not nest**: `replay`'s own synchronous step, and the
//! [`PendingNav`] a cross-view walk defers into the destination `open_*`'s hook, which
//! lands a section flip — and so a `record_current` — long after that step returned.
//! [`PendingNav::apply`] and [`PendingNav::apply_deferred`] are that split.
//!
//! Not persisted: each launch starts empty. `boot::ui_setup::views::install_views` seeds one
//! entry for the section landed on, and any persisted detail's async open records itself
//! on the way in.

use netodia_app::services::view_state::{SavedLocation, ViewStateData};
use std::collections::VecDeque;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};

use parking_lot::Mutex;
use slint::{ComponentHandle, Weak};

use crate::ui::my_library::{
    self, MyLibraryTab, NAV_MY_LIBRARY, persist_tab, tab_from_index, tab_of_section,
};
use crate::ui::view_tag;
use netodia_app::state::AppState;
use netodia_core::error::{AppResult, describe};
use netodia_ui::{
    AppWindow, Browse, Dialog, Favorites, MyLibrary, Nav, NavEnterFrom, Playlists, Queue,
    RecentlyPlayed, Search, SettingsPage,
};

const HISTORY_CAP: usize = 24;
const LIST_POSITION_CAP: usize = 48;

#[derive(Clone, Default)]
struct ListPosition {
    first: String,
    filter: String,
    offset: f32,
    focus: String,
}

#[derive(Default)]
struct ListPositions(VecDeque<(String, ListPosition)>);

impl ListPositions {
    fn get(&self, key: &str) -> Option<&ListPosition> {
        self.0.iter().find(|(saved, _)| saved == key).map(|(_, position)| position)
    }

    fn save(&mut self, key: String, update: impl FnOnce(&mut ListPosition)) {
        if key.is_empty() {
            return;
        }
        let item = self
            .0
            .iter()
            .position(|(saved, _)| saved == &key)
            .and_then(|index| self.0.remove(index));
        let (key, mut position) = item.unwrap_or_else(|| (key, ListPosition::default()));
        update(&mut position);
        self.0.push_back((key, position));
        if self.0.len() > LIST_POSITION_CAP {
            let _ = self.0.pop_front();
        }
    }
}

/// Remember the viewport and the focused identity of recently visited track lists.
pub(super) fn wire_list_positions(ui: &AppWindow, state: &netodia_app::state::AppState) {
    let cloud = state.cloud.clone();
    let nav = ui.global::<Nav>();
    let weak = ui.as_weak();
    nav.on_track_list_key(move |context| {
        let Some(ui) = weak.upgrade() else {
            return slint::SharedString::default();
        };
        let section = ui.global::<Nav>().get_selected_index();
        let tab = route_tab(&ui, section);
        let detail = current_detail_id_for(&ui, section, tab);
        let source = playlist_category(&ui, section, tab);
        let path = (section == 1).then(|| ui.global::<Browse>().get_current_path());
        let scope = if source.is_some() && !ui.global::<Playlists>().get_local() {
            let Some(account) = cloud.status().account.filter(|a| a.id > 0) else {
                return slint::SharedString::default();
            };
            format!("netease:{}", account.id)
        } else {
            "local".to_owned()
        };
        format!(
            "list:{scope}:{section}:{tab}:{source:?}:{detail:?}:{context}:{}",
            path.unwrap_or_default()
        )
        .into()
    });

    nav.on_track_list_offset(|key, rows, pitch| {
        use slint::Model;
        let Some(position) = NAVIGATION.positions.lock().get(key.as_str()).cloned() else {
            return 0.0;
        };
        if !position.offset.is_finite() {
            return 0.0;
        }
        if pitch.is_finite() && pitch > 0.0 && !position.first.is_empty() {
            // Both save and restore clamp the offset to a nonnegative value.
            // A saturated index simply misses the row-count check below.
            #[expect(
                clippy::cast_sign_loss,
                clippy::cast_possible_truncation,
                reason = "floor selects the first visible row from a nonnegative pixel offset"
            )]
            let index = (position.offset / pitch).floor() as usize;
            if index < rows.row_count()
                && rows
                    .row_data(index)
                    .is_some_and(|row| row.remote_id.as_str() == position.first.as_str())
            {
                return position.offset;
            }
            if let Some(index) =
                rows.iter().position(|row| row.remote_id.as_str() == position.first.as_str())
                && index <= (1 << f32::MANTISSA_DIGITS)
            {
                #[expect(
                    clippy::cast_precision_loss,
                    reason = "bounded to exactly representable row indices"
                )]
                let offset = index as f32 * pitch;
                if offset.is_finite() {
                    return offset;
                }
            }
        }
        position.offset
    });
    nav.on_track_list_focus(|key| {
        NAVIGATION
            .positions
            .lock()
            .get(key.as_str())
            .map_or_else(slint::SharedString::default, |p| p.focus.as_str().into())
    });
    nav.on_save_track_list_offset(|key, offset, first| {
        NAVIGATION.positions.lock().save(key.to_string(), |p| {
            p.offset = offset.max(0.0);
            p.first = first.to_string();
        });
    });
    nav.on_save_track_list_focus(|key, id| {
        NAVIGATION.positions.lock().save(key.to_string(), |p| p.focus = id.to_string());
    });
}

pub fn seed_positions(saved: Option<&ViewStateData>) {
    let mut positions = nav().positions.lock();
    positions.0.clear();
    if let Some(view) = saved {
        for (key, location) in &view.locations {
            if key.starts_with("list:") || key.starts_with("grid:") {
                positions.save(key.clone(), |p| {
                    p.filter.clone_from(&location.filter);
                    p.first = location.first_visible.clone().unwrap_or_default();
                    p.focus = location.focused.clone().unwrap_or_default();
                    p.offset = location.offset.max(0.0);
                });
            }
        }
    }
}

fn remember_grid(ui: &AppWindow) {
    let grid = ui.global::<Playlists>();
    let key = nav().grid_key.lock().clone();
    let filter = grid.get_filter().to_string();
    let offset = grid.get_scroll_offset();
    nav().positions.lock().save(key, |p| {
        p.filter = filter;
        p.offset = offset;
    });
}

/// Capture under the previous verified identity, even if logout already changed the service.
pub(crate) fn switch_grid(ui: &AppWindow, account: Option<i64>, category: i32) {
    let grid = ui.global::<Playlists>();
    let key = if category == grid.get_local_category() {
        format!("grid:local:3:{category}")
    } else if let Some(id) = account.filter(|id| *id > 0) {
        format!("grid:netease:{id}:3:{category}")
    } else {
        String::new()
    };
    if !key.is_empty() && *nav().grid_key.lock() == key {
        return;
    }
    remember_grid(ui);
    let saved = nav().positions.lock().get(&key).cloned().unwrap_or_default();
    *nav().grid_key.lock() = key;
    grid.set_filter(saved.filter.into());
    grid.set_scroll_offset(saved.offset);
}

pub fn snapshot_positions(ui: &AppWindow, view: &mut ViewStateData) {
    remember_grid(ui);
    view.locations.retain(|key, _| !key.starts_with("list:") && !key.starts_with("grid:"));
    for (key, p) in &nav().positions.lock().0 {
        view.locations.insert(
            key.clone(),
            SavedLocation {
                filter: p.filter.clone(),
                first_visible: (!p.first.is_empty()).then(|| p.first.clone()),
                focused: (!p.focus.is_empty()).then(|| p.focus.clone()),
                offset: p.offset,
                detail: None,
            },
        );
    }
}

static REVISION: AtomicU64 = AtomicU64::new(0);

pub(super) fn next_revision() -> u64 {
    REVISION.fetch_add(1, Ordering::AcqRel).wrapping_add(1)
}

pub(super) fn revision_current(revision: u64) -> bool {
    REVISION.load(Ordering::Acquire) == revision
}

/// One snapshot of the visible state. `detail_id == None` means the section's grid or
/// list is showing, `Some(id)` its detail view.
///
/// Tabbed pages record the selected tab. The playlist tab also records its source category.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct NavEntry {
    pub section: i32,
    pub tab: i32,
    pub category: Option<i32>,
    pub detail_id: Option<i64>,
}

struct HistoryItem {
    route: NavEntry,
    search: Option<SearchPosition>,
}

#[derive(Clone)]
struct SearchPosition {
    filter: i32,
    query: String,
    scroll_anchor: f32,
    focused_track: String,
    restore_input: bool,
    show_all: bool,
}

impl SearchPosition {
    fn capture(ui: &AppWindow) -> Self {
        let g = ui.global::<Search>();
        Self {
            filter: g.get_source_filter(),
            query: g.get_query().to_string(),
            scroll_anchor: g.get_scroll_anchor(),
            focused_track: g.get_focused_track().to_string(),
            restore_input: g.get_restore_input(),
            show_all: g.get_show_all_tracks(),
        }
    }

    fn restore(self, ui: &AppWindow) {
        let g = ui.global::<Search>();
        g.set_has_keyword(!self.query.trim().is_empty());
        g.set_query(self.query.into());
        g.set_source_filter(self.filter);
        g.set_local_source(self.filter == 1);
        g.set_scroll_anchor(self.scroll_anchor);
        g.set_focused_track(self.focused_track.into());
        g.set_restore_input(self.restore_input);
        g.set_show_all_tracks(self.show_all);
        g.set_debounce_tick_applied(g.get_debounce_tick_pending());
    }
}

/// Linear back/forward stack with a cursor. See module docs.
pub struct NavHistory {
    entries: VecDeque<HistoryItem>,
    cursor: usize,
    suppress: bool,
}

impl NavHistory {
    pub fn new() -> Self {
        Self { entries: VecDeque::with_capacity(HISTORY_CAP), cursor: 0, suppress: false }
    }

    /// Push a new entry at `cursor + 1`, truncating any forward history. A no-op while a
    /// replay is in flight; consecutive duplicates collapse.
    ///
    /// Returns whether the entry was taken, which is what [`record_current`] logs on:
    /// the eleven hooks fire two or three times per move, so an unconditional line reads
    /// as a stutter rather than as a navigation.
    pub fn record(&mut self, entry: NavEntry) -> bool {
        if self.suppress {
            return false;
        }
        if self.entries.is_empty() {
            self.entries.push_back(HistoryItem { route: entry, search: None });
            self.cursor = 0;
            return true;
        }
        if self.current() == Some(entry) {
            return false;
        }
        // User-initiated navigation invalidates the forward stack.
        self.entries.truncate(self.cursor + 1);
        self.entries.push_back(HistoryItem { route: entry, search: None });
        if self.entries.len() > HISTORY_CAP {
            self.entries.pop_front();
        }
        self.cursor = self.entries.len() - 1;
        true
    }

    /// Move cursor one step back; return the entry now under the cursor,
    /// or `None` if already at the start.
    pub fn back(&mut self) -> Option<NavEntry> {
        if self.cursor == 0 {
            return None;
        }
        self.cursor -= 1;
        self.entries.get(self.cursor).map(|item| item.route)
    }

    /// Move cursor one step forward; return the entry now under the
    /// cursor, or `None` if already at the end.
    pub fn forward(&mut self) -> Option<NavEntry> {
        if self.cursor + 1 >= self.entries.len() {
            return None;
        }
        self.cursor += 1;
        self.entries.get(self.cursor).map(|item| item.route)
    }

    fn remember_search(&mut self, position: SearchPosition) {
        if !self.suppress
            && let Some(item) = self.entries.get_mut(self.cursor)
            && item.route.section == 0
        {
            item.search = Some(position);
        }
    }

    pub fn set_suppress(&mut self, on: bool) {
        self.suppress = on;
    }

    /// The entry the cursor is on, or `None` if the history is empty. Read by
    /// [`spawn_open_detail`]'s future to bail when a newer replay has already moved the
    /// cursor past the target it was scheduled to fulfil.
    pub fn current(&self) -> Option<NavEntry> {
        self.entries.get(self.cursor).map(|item| item.route)
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[cfg(test)]
    pub fn cursor(&self) -> usize {
        self.cursor
    }
}

impl Default for NavHistory {
    fn default() -> Self {
        Self::new()
    }
}

/// The visible detail id for `(section, tab)`, or `None` if that view has no detail
/// concept or its detail is closed. Past the My Library check everything is
/// [`my_library::detail_id_for`] — which takes the tab rather than reading the mounted one
/// precisely so this caller can ask about a *recorded* entry's tab.
///
fn current_detail_id_for(ui: &AppWindow, section: i32, tab: i32) -> Option<i64> {
    if section != NAV_MY_LIBRARY {
        return None;
    }
    my_library::detail_id_for(ui, tab_from_index(&ui.global::<MyLibrary>(), tab))
}

/// Record an arbitrary snapshot, for the detail open/close hooks where the new state is
/// known at the call site.
pub fn record(entry: NavEntry) {
    nav().history().record(entry);
}

fn route_tab(ui: &AppWindow, section: i32) -> i32 {
    match section {
        2 => ui.global::<Favorites>().get_tab_idx(),
        8 => ui.global::<RecentlyPlayed>().get_tab_idx(),
        9 => ui.global::<SettingsPage>().get_tab_idx(),
        _ => tab_of_section(ui, section),
    }
}

fn playlist_category(ui: &AppWindow, section: i32, tab: i32) -> Option<i32> {
    (section == NAV_MY_LIBRARY && tab == ui.global::<MyLibrary>().get_tab_playlists())
        .then(|| ui.global::<Playlists>().get_category())
}

fn publish_controls(ui: &AppWindow) {
    let (back, forward) = {
        let h = nav().history();
        (h.cursor > 0, h.cursor + 1 < h.entries.len())
    };
    let controls = ui.global::<Nav>();
    controls.set_can_back(back);
    controls.set_can_forward(forward);
}

/// Record the current visible state by reading globals, for the hooks that fire once the
/// *new* state is already there.
pub fn record_current(ui: &AppWindow) {
    let section = ui.global::<Nav>().get_selected_index();
    let tab = route_tab(ui, section);
    let detail_id = current_detail_id_for(ui, section, tab);
    // Only what the history took: the eleven hooks fire two or three deep for one click,
    // and logging each reads as a stutter rather than a navigation.
    let entry = NavEntry { section, tab, category: playlist_category(ui, section, tab), detail_id };
    let recorded = {
        let mut history = nav().history();
        history.remember_search(SearchPosition::capture(ui));
        history.record(entry)
    };
    if recorded {
        next_revision();
        publish_controls(ui);
        view_tag::log_current(ui);
    }
}

/// Walk one step back or forward and drive the UI into the new state, under
/// `set_suppress(true)` so the transition hooks it triggers don't re-record. Suppress is
/// cleared after the synchronous portion — but a cross-view walk into a detail defers
/// its navigation into the destination `open_*`'s hook, which lands a section flip long
/// after that, so [`PendingNav::apply_deferred`] re-arms the flag around itself. The two
/// regions must not nest; see the module docs.
pub fn replay(state: &AppState, ui: &AppWindow, going_back: bool) {
    let (target, position) = {
        let mut hist = nav().history();
        if ui.global::<Nav>().get_selected_index() == 0 {
            hist.remember_search(SearchPosition::capture(ui));
        }
        let target = if going_back { hist.back() } else { hist.forward() };
        let position = hist.entries.get(hist.cursor).and_then(|entry| entry.search.clone());
        (target, position)
    };
    publish_controls(ui);
    let Some(target) = target else {
        return;
    };

    let revision = next_revision();
    let current_section = ui.global::<Nav>().get_selected_index();
    let current_tab = route_tab(ui, current_section);
    let current_detail = current_detail_id_for(ui, current_section, current_tab);
    let direction = if going_back { NavEnterFrom::Left } else { NavEnterFrom::Right };

    // Its own line because a replay suppresses recording, so this is otherwise
    // the one navigation leaving no trace.
    log::debug!(
        "nav: history {} → section {} tab {} detail {:?}",
        if going_back { "back" } else { "forward" },
        target.section,
        target.tab,
        target.detail_id
    );

    nav().history().set_suppress(true);
    if target.section == 0
        && let Some(position) = position
    {
        position.restore(ui);
    }

    let playlists = ui.global::<Playlists>();
    if let Some(category) = target.category
        && category != playlists.get_category()
    {
        playlists.set_category(category);
        playlists.invoke_category_changed(category);
    }
    if target.section == current_section && target.tab == current_tab {
        apply_same_view(state, ui, target, current_detail, direction, revision);
    } else {
        // A different *view* — a My Library tab move, a section switch, or both. Four
        // things are owed either way: tear down whatever the leaving view has open so
        // its release and persist side-effects run, mark the direction, land on the
        // target tab, and put the section where the target names.
        //
        // **Whether those run now or later turns on whether a detail is coming.**
        // `my-library-view.slint`'s body router is a pure function of `(tab-idx, the
        // four ids)` with no third state, and the id lands a DB fetch plus an artwork
        // decode after the tab would — so a tab written here mounts the destination's
        // *grid* for the length of that fetch. Handed to `open_*_with`'s hook instead,
        // both land in one UI-thread tick and the router only ever sees the detail.
        let pending = PendingNav {
            from: current_detail.is_some().then_some((current_section, current_tab)),
            section: target.section,
            tab: target.tab,
            direction,
        };
        if target.detail_id.is_some() {
            spawn_open_detail(state, ui, target, direction, Some(pending), revision);
        } else {
            // Nothing to wait for — the destination view *is* the grid.
            pending.apply(ui);
        }
    }

    nav().history().set_suppress(false);
}

fn apply_same_view(
    state: &AppState,
    ui: &AppWindow,
    target: NavEntry,
    current: Option<i64>,
    direction: NavEnterFrom,
    revision: u64,
) {
    match (current, target.detail_id) {
        (Some(_), None) => invoke_close_detail(ui, target.section, target.tab),
        // No navigation to defer — the view the detail belongs to is already the one
        // on screen, so the hook has nothing to land and `open_*` marks for itself.
        (_, Some(_)) => spawn_open_detail(state, ui, target, direction, None, revision),
        (None, None) => crate::ui::nav_transition::mark(ui, direction),
    }
}

/// The navigation a cross-view replay owes, deferred so it lands in the same UI-thread
/// tick as the destination detail's id rather than a fetch ahead of it. The call site in
/// [`replay`] says why the two must share a tick.
#[derive(Clone, Copy)]
struct PendingNav {
    /// The view being left, when it has a detail to close.
    from: Option<(i32, i32)>,
    section: i32,
    tab: i32,
    direction: NavEnterFrom,
}

impl PendingNav {
    /// Land it. For [`replay`]'s own synchronous arm, which is already inside
    /// the suppression — the deferred callers take [`Self::apply_deferred`].
    fn apply(self, ui: &AppWindow) {
        if let Some((section, tab)) = self.from {
            invoke_close_detail(ui, section, tab);
        }
        // **After the close**, which runs `mark_drill_back` and would otherwise clobber
        // the direction `open_*` marked a few statements above this hook.
        crate::ui::nav_transition::mark(ui, self.direction);
        // Before the section flip, so the page mounts on the tab it is meant to be on
        // rather than on whichever one it was left at.
        match self.section {
            2 => {
                let favorites = ui.global::<Favorites>();
                favorites.set_tab_idx(self.tab);
                favorites.invoke_tab_changed(self.tab);
            }
            8 => {
                let recent = ui.global::<RecentlyPlayed>();
                recent.set_tab_idx(self.tab);
                recent.invoke_tab_changed(self.tab);
            }
            9 => {
                let settings = ui.global::<SettingsPage>();
                settings.set_tab_idx(self.tab);
                settings.invoke_tab_changed(self.tab);
            }
            _ => persist_tab(ui, self.tab),
        }
        // **Read the index live, after the close.** "Did this walk cross a section" is a
        // different question from "is the section where the target names", and only the
        // second is the flip's: a detail opened by a cross-section drill carries an
        // `origin-nav-index` and closing it *restores that section*, so a same-section
        // walk out of one has already left the page by now. The live read still skips
        // the redundant persist on an ordinary same-section move.
        let nav = ui.global::<Nav>();
        if nav.get_selected_index() != self.section {
            nav.set_selected_index(self.section);
            nav.invoke_persist_selected_index(self.section);
        }
    }

    /// The deferred form, for the two callers that run after [`replay`] has returned:
    /// the `open_*` hook and [`Self::land`]. Suppression is dropped by then and the
    /// section flip inside reaches the sidebar hook's `record_current`, which would push
    /// the entry the walk just walked *to*. `record`'s dedup swallows it today;
    /// re-arming is two lines and stops the fix resting on that.
    fn apply_deferred(self, ui: &AppWindow) {
        nav().history().set_suppress(true);
        self.apply(ui);
        nav().history().set_suppress(false);
    }

    /// Land it on an event-loop hop of its own, for the paths where the open never ran
    /// or failed. Without it a press against a deleted playlist — or one arriving before
    /// the view handles are wired — does nothing at all, the whole navigation having
    /// been handed to a hook that never fires.
    fn land(self, weak: &Weak<AppWindow>, revision: u64) {
        let _ = weak.upgrade_in_event_loop(move |ui| {
            if revision_current(revision) {
                self.apply_deferred(&ui);
            }
        });
    }
}

fn invoke_close_detail(ui: &AppWindow, section: i32, tab: i32) {
    if section != NAV_MY_LIBRARY {
        return;
    }
    let tab = tab_from_index(&ui.global::<MyLibrary>(), tab);
    crate::ui::my_library::close_open_detail(ui, tab);
}

/// Schedule the tab's `open_*` future, bailing at the start if a newer replay has
/// already advanced the cursor past `expected`.
///
/// That bail closes the spam-click window: pressed faster than the DB fetch returns,
/// Mouse-4/5 would otherwise leave a stale `*-id` on the destination global — invisible
/// while another section is selected, ready to pop a phantom detail on the next visit. A
/// residual race remains for a press landing *after* the future starts awaiting, which
/// would need a real cancellation token plumbed through `open_*`.
///
/// `pending` is the cross-view navigation, handed to the `open_*_with` hook so it shares
/// a tick with the id write; `None` when the target is the view already on screen.
/// **Every path that can still open something and doesn't reach the hook has to land it
/// instead**, or the press is silently swallowed — that is the missing-handle bail and
/// each open's `Err` arm. Three paths deliberately land nothing: the newer-replay bail,
/// where a later replay already owns the screen, and the two guards below, a
/// non-My-Library section and the Songs tab owning no detail at all.
fn spawn_open_detail(
    state: &AppState,
    ui: &AppWindow,
    expected: NavEntry,
    direction: NavEnterFrom,
    pending: Option<PendingNav>,
    revision: u64,
) {
    let Some(id) = expected.detail_id else { return };
    let tab = expected.tab;
    if expected.section != NAV_MY_LIBRARY {
        return;
    }
    // `weak` is consumed by whichever `open_*_with` runs; `ReplayOpen::fallback` is what is
    // left to land the navigation on if it never gets there.
    let weak: Weak<AppWindow> = ui.as_weak();
    let replay = |label| ReplayOpen { revision, expected, pending, fallback: ui.as_weak(), label };
    match tab_from_index(&ui.global::<MyLibrary>(), tab) {
        MyLibraryTab::Songs => {}
        MyLibraryTab::Albums => {
            let handle = nav().handles().albums.lock().clone();
            spawn_open(state, handle, replay("open_album"), move |s, au| async move {
                let hook = pending_hook(pending);
                crate::ui::albums::open_album_with(
                    &s,
                    &au,
                    weak,
                    id,
                    direction,
                    Some(revision),
                    hook,
                )
                .await
            });
        }
        MyLibraryTab::Artists => {
            let handle = nav().handles().artists.lock().clone();
            spawn_open(state, handle, replay("open_artist"), move |s, au| async move {
                let hook = pending_hook(pending);
                crate::ui::artists::open_artist_with(
                    &s,
                    &au,
                    weak,
                    id,
                    direction,
                    Some(revision),
                    hook,
                )
                .await
            });
        }
        MyLibraryTab::Genres => {
            let handle = nav().handles().genres.lock().clone();
            spawn_open(state, handle, replay("open_genre"), move |s, gu| async move {
                let hook = pending_hook(pending);
                crate::ui::genres::open_genre_with(
                    &s,
                    &gu,
                    weak,
                    id,
                    direction,
                    Some(revision),
                    hook,
                )
                .await
            });
        }
        MyLibraryTab::Playlists => {
            let handle = nav().handles().playlists.lock().clone();
            let open = handle.as_ref().map(|pu| pu.begin_open(id));
            spawn_open(state, handle, replay("open_playlist"), move |s, pu| async move {
                let hook = pending_hook(pending);
                let Some(open) = open else { return Ok(()) };
                crate::ui::playlists::open_playlist_with(
                    &s,
                    &pu,
                    weak,
                    open,
                    direction,
                    Some(revision),
                    hook,
                )
                .await
            });
        }
    }
}

/// One replay's open: the entry it must still be current against when it starts, the
/// navigation it owes, and the handle to land that navigation on if the open never reaches
/// its hook.
struct ReplayOpen {
    revision: u64,
    expected: NavEntry,
    pending: Option<PendingNav>,
    fallback: Weak<AppWindow>,
    /// Names the open in the warning a failure leaves.
    label: &'static str,
}

/// Run `open` behind the newer-replay bail. The missing-handle bail and a failed open each land
/// the pending navigation, being the two paths that can still open something and don't reach
/// the hook.
fn spawn_open<H, Fut>(
    state: &AppState,
    handle: Option<Arc<H>>,
    replay: ReplayOpen,
    open: impl FnOnce(AppState, Arc<H>) -> Fut + Send + 'static,
) where
    H: Send + Sync + 'static,
    Fut: Future<Output = AppResult<()>> + Send + 'static,
{
    let ReplayOpen { revision, expected, pending, fallback, label } = replay;
    let Some(handle) = handle else {
        land_pending(pending, &fallback, revision);
        return;
    };
    let s = state.clone();
    state.runtime.spawn(async move {
        if !revision_current(revision) || nav().history().current() != Some(expected) {
            return;
        }
        if let Err(e) = open(s, handle).await {
            let id = expected.detail_id.unwrap_or_default();
            log::warn!("nav_history::replay {label}({id}): {}", describe(&e));
            land_pending(pending, &fallback, revision);
        }
    });
}

/// The `on_applied` hook the four `open_*_with` calls share — a no-op when the
/// replay has no navigation to defer.
fn pending_hook(pending: Option<PendingNav>) -> impl FnOnce(&AppWindow) + Send + 'static {
    move |ui: &AppWindow| {
        if let Some(pending) = pending {
            pending.apply_deferred(ui);
        }
    }
}

/// [`PendingNav::land`] over the same `Option`, so the bails read as one line.
fn land_pending(pending: Option<PendingNav>, weak: &Weak<AppWindow>, revision: u64) {
    if let Some(pending) = pending {
        pending.land(weak, revision);
    }
}

/// Whether Now Playing, the queue sheet or a modal dialog is up. Mouse-4/5 gate on it:
/// overlays have their own input contexts, Esc and F closing them, and absorbing
/// browser-style nav while one is up would surprise the user.
pub fn overlay_open(ui: &AppWindow) -> bool {
    ui.global::<Nav>().get_now_playing_open()
        || ui.global::<Queue>().get_open()
        || ui.global::<Dialog>().get_open()
}

/// Per-section UI-handle registry, filled at startup by each `wire_*` once its
/// `Arc<*Ui>` exists and read by the replay's `open_*` dispatch.
/// `Mutex<Option<…>>` so it can be populated lazily during boot rather than threading
/// the handles through every callback.
///
/// Named for the *sections* it registers rather than for the handles, `boot::ui_setup::views`
/// having its own unrelated `UiHandles` that this used to collide with.
#[derive(Default)]
pub struct SectionHandles {
    pub albums: Mutex<Option<Arc<crate::ui::albums::AlbumsUi>>>,
    pub artists: Mutex<Option<Arc<crate::ui::artists::ArtistsUi>>>,
    pub genres: Mutex<Option<Arc<crate::ui::genres::GenresUi>>>,
    pub playlists: Mutex<Option<Arc<crate::ui::playlists::PlaylistsUi>>>,
}

/// Everything browser-style navigation needs, owned by the view layer.
///
/// Both halves sat on `AppState` and were the only reason it named anything under `ui::`. That
/// edge is the one no dependency direction survives, `src/ui/` reaching `state` from 138 places.
#[derive(Default)]
pub struct Navigation {
    history: Mutex<NavHistory>,
    positions: Mutex<ListPositions>,
    grid_key: Mutex<String>,
    handles: SectionHandles,
}

impl Navigation {
    /// The back/forward stack. In-memory only — reset on each launch.
    pub fn history(&self) -> parking_lot::MutexGuard<'_, NavHistory> {
        self.history.lock()
    }

    pub fn handles(&self) -> &SectionHandles {
        &self.handles
    }
}

/// The one navigation state this process has.
///
/// A static rather than a value threaded from `boot`, because reaching it from the twelve
/// `'static` callbacks that record and the five `open_*_with` futures that land would mean a
/// parameter on about fifty functions to arrive at a value there is exactly one of — the same
/// bargain `utils::toast`'s bridge and `window_chrome`'s geometry statics already take. It
/// carries no `AppState`, so nothing here can grow a second way to reach the app layer.
static NAVIGATION: LazyLock<Navigation> = LazyLock::new(Navigation::default);

/// The process's navigation state. Fresh on first use, so there is no install to order.
pub fn nav() -> &'static Navigation {
    &NAVIGATION
}

#[cfg(test)]
#[path = "tests/nav_history_tests.rs"]
mod tests;
