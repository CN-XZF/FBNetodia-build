use crate::ui::my_library::{NAV_MY_LIBRARY, NO_TAB};
use crate::ui::nav_history::{
    LIST_POSITION_CAP, ListPositions, NavEntry, NavHistory, SearchPosition,
};

// `MyLibrary`'s `tab-*` values, restated here because a unit test has no `AppWindow` to
// read them off. `ui::my_library::tests` pins the Slint side against the tab count.
const SONGS: i32 = 1;
const ALBUMS: i32 = 2;
const ARTISTS: i32 = 3;
const PLAYLISTS: i32 = 0;

// Sections that carry no tabs, so no detail either.
const FAVORITES: i32 = 2;
const BROWSE: i32 = 1;

fn tab(tab: i32, detail: Option<i64>) -> NavEntry {
    NavEntry { section: NAV_MY_LIBRARY, tab, category: None, detail_id: detail }
}

fn section(section: i32) -> NavEntry {
    NavEntry { section, tab: NO_TAB, category: None, detail_id: None }
}

#[test]
fn identical_ids_in_different_playlist_sources_do_not_collapse() {
    let mut h = NavHistory::new();
    let cloud = NavEntry { category: Some(0), ..tab(PLAYLISTS, Some(7)) };
    let local = NavEntry { category: Some(4), ..cloud };
    assert!(h.record(cloud));
    assert!(h.record(local));
    assert_eq!(h.back(), Some(cloud));
    assert_eq!(h.forward(), Some(local));
}

#[test]
fn first_record_seeds_history_and_cursor() {
    let mut h = NavHistory::new();
    assert_eq!(h.len(), 0);
    h.record(tab(ALBUMS, None));
    assert_eq!(h.len(), 1);
    assert_eq!(h.cursor(), 0);
    assert_eq!(h.current(), Some(tab(ALBUMS, None)));
}

#[test]
fn consecutive_duplicate_record_dedups() {
    let mut h = NavHistory::new();
    h.record(tab(ALBUMS, None));
    h.record(tab(ALBUMS, None));
    h.record(tab(ALBUMS, None));
    assert_eq!(h.len(), 1);
    assert_eq!(h.cursor(), 0);
}

/// The whole reason [`NavEntry`] carries a tab. Every My Library tab shares nav index
/// 3, so without it these two snapshots are equal and `record`'s dedup drops the second
/// — leaving Mouse-4 unable to walk back across a tab switch.
#[test]
fn a_tab_switch_is_not_a_duplicate_of_the_tab_it_left() {
    let mut h = NavHistory::new();
    h.record(tab(SONGS, None));
    h.record(tab(ALBUMS, None));
    assert_eq!(h.len(), 2);
    assert_eq!(h.back(), Some(tab(SONGS, None)));
}

#[test]
fn distinct_record_advances_cursor() {
    let mut h = NavHistory::new();
    h.record(tab(ALBUMS, None));
    h.record(tab(ALBUMS, Some(7)));
    h.record(tab(SONGS, None));
    assert_eq!(h.len(), 3);
    assert_eq!(h.cursor(), 2);
    assert_eq!(h.current(), Some(tab(SONGS, None)));
}

#[test]
fn back_and_forward_walk_cursor() {
    let mut h = NavHistory::new();
    h.record(tab(ALBUMS, None));
    h.record(tab(ALBUMS, Some(7)));
    h.record(tab(SONGS, None));

    assert_eq!(h.back(), Some(tab(ALBUMS, Some(7))));
    assert_eq!(h.cursor(), 1);
    assert_eq!(h.back(), Some(tab(ALBUMS, None)));
    assert_eq!(h.cursor(), 0);
    assert_eq!(h.back(), None, "cannot back past the start");
    assert_eq!(h.cursor(), 0, "cursor stays at 0 on overshoot");

    assert_eq!(h.forward(), Some(tab(ALBUMS, Some(7))));
    assert_eq!(h.cursor(), 1);
    assert_eq!(h.forward(), Some(tab(SONGS, None)));
    assert_eq!(h.cursor(), 2);
    assert_eq!(h.forward(), None, "cannot forward past the end");
    assert_eq!(h.cursor(), 2);
}

#[test]
fn user_navigation_truncates_forward_stack() {
    let mut h = NavHistory::new();
    h.record(tab(ALBUMS, None));
    h.record(tab(ALBUMS, Some(7)));
    h.record(tab(SONGS, None));
    // Walk back twice, leaving cursor=0 with 2 entries forward of it.
    h.back();
    h.back();
    assert_eq!(h.cursor(), 0);
    assert_eq!(h.len(), 3);

    // A new user navigation while cursor is not at the tail truncates
    // the forward stack and appends after the cursor.
    h.record(tab(ARTISTS, None));
    assert_eq!(h.len(), 2, "forward entries dropped");
    assert_eq!(h.cursor(), 1);
    assert_eq!(h.current(), Some(tab(ARTISTS, None)));
    assert_eq!(h.forward(), None, "no forward after truncation");
}

#[test]
fn suppress_blocks_record() {
    let mut h = NavHistory::new();
    h.record(tab(ALBUMS, None));
    h.set_suppress(true);
    h.record(tab(SONGS, None));
    h.record(tab(PLAYLISTS, None));
    assert_eq!(h.len(), 1, "no records while suppressed");
    assert_eq!(h.current(), Some(tab(ALBUMS, None)));
    h.set_suppress(false);
    h.record(tab(SONGS, None));
    assert_eq!(h.len(), 2);
    assert_eq!(h.current(), Some(tab(SONGS, None)));
}

#[test]
fn cap_evicts_from_front_and_pins_cursor_to_tail() {
    let mut h = NavHistory::new();
    // Push 30 distinct entries; cap is 24.
    for i in 0..30 {
        h.record(tab(ALBUMS, Some(i)));
    }
    assert_eq!(h.len(), 24, "len clamped to HISTORY_CAP");
    assert_eq!(h.cursor(), 23, "cursor sits at the tail");
    assert_eq!(h.current(), Some(tab(ALBUMS, Some(29))));
    // Oldest 6 entries (ids 0..=5) were dropped; first surviving is id 6.
    for _ in 0..23 {
        h.back();
    }
    assert_eq!(h.current(), Some(tab(ALBUMS, Some(6))));
    assert_eq!(h.back(), None);
}

#[test]
fn detail_close_after_open_records_then_back_reopens() {
    let mut h = NavHistory::new();
    h.record(tab(ALBUMS, None));
    h.record(tab(ALBUMS, Some(42)));
    h.record(tab(ALBUMS, None)); // close-detail records grid state
    assert_eq!(h.cursor(), 2);
    assert_eq!(h.back(), Some(tab(ALBUMS, Some(42))));
    assert_eq!(h.forward(), Some(tab(ALBUMS, None)));
}

#[test]
fn cross_section_walk() {
    let mut h = NavHistory::new();
    h.record(tab(PLAYLISTS, Some(5))); // seeded boot state
    h.record(section(BROWSE));
    h.record(section(FAVORITES));
    h.record(tab(ALBUMS, Some(11)));

    // Walk all the way back to the seed.
    assert_eq!(h.back(), Some(section(FAVORITES)));
    assert_eq!(h.back(), Some(section(BROWSE)));
    assert_eq!(h.back(), Some(tab(PLAYLISTS, Some(5))));
    assert_eq!(h.back(), None);

    // Forward all the way to the latest.
    assert_eq!(h.forward(), Some(section(BROWSE)));
    assert_eq!(h.forward(), Some(section(FAVORITES)));
    assert_eq!(h.forward(), Some(tab(ALBUMS, Some(11))));
    assert_eq!(h.forward(), None);
}

/// `record`'s verdict is what the verbose log's `nav:` line fires on, so it has
/// to agree with what the history did — `true` exactly when the entry landed.
///
/// The three cases are the three the log gets wrong if this drifts: a repeat
/// (the eleven hooks fire two or three deep per click), a replay in flight
/// (which logs its own line), and a real move.
#[test]
fn record_reports_whether_it_took_the_entry() {
    let mut h = NavHistory::new();
    assert!(h.record(tab(ALBUMS, None)), "the first entry lands");
    assert!(!h.record(tab(ALBUMS, None)), "a repeat collapses onto the cursor");
    assert!(h.record(tab(ARTISTS, None)), "a real move lands");

    h.set_suppress(true);
    assert!(!h.record(tab(PLAYLISTS, None)), "a replay records nothing");
    h.set_suppress(false);
    assert!(h.record(tab(PLAYLISTS, None)), "and lands once the replay is done");
}

#[test]
fn returning_to_two_search_visits_restores_their_own_query_anchor_and_focus() {
    let mut history = NavHistory::new();
    let search = section(0);
    let position = |query: &str, offset: f32, id: &str| SearchPosition {
        local: true,
        query: query.to_owned(),
        scroll_anchor: offset,
        focused_track: id.to_owned(),
        restore_input: false,
        show_all: true,
    };
    history.record(search);
    history.remember_search(position("first", 312.0, "3000000001"));
    history.record(tab(PLAYLISTS, Some(7)));
    history.record(search);
    history.remember_search(position("second", 15.0, "3000000002"));

    assert_eq!(history.back(), Some(tab(PLAYLISTS, Some(7))));
    assert_eq!(history.back(), Some(search));
    let restored = history.entries[history.cursor].search.as_ref();
    assert_eq!(restored.map(|entry| entry.query.as_str()), Some("first"));
    assert_eq!(restored.map(|entry| entry.scroll_anchor), Some(312.0));
    assert_eq!(restored.map(|entry| entry.focused_track.as_str()), Some("3000000001"));
    assert_eq!(history.forward(), Some(tab(PLAYLISTS, Some(7))));
    assert_eq!(history.forward(), Some(search));
    let restored = history.entries[history.cursor].search.as_ref();
    assert_eq!(restored.map(|entry| entry.query.as_str()), Some("second"));
}

#[test]
fn track_list_bookmarks_keep_offset_and_focus_together_and_evict_old_routes() {
    let mut lists = ListPositions::default();
    lists.save("playlist-a".to_owned(), |position| position.offset = 280.0);
    lists.save("playlist-a".to_owned(), |position| position.focus = "123".to_owned());
    assert_eq!(lists.get("playlist-a").map(|entry| entry.offset), Some(280.0));
    assert_eq!(lists.get("playlist-a").map(|entry| entry.focus.as_str()), Some("123"));
    for i in 0..LIST_POSITION_CAP {
        lists.save(format!("route-{i}"), |position| position.offset = 20.0);
    }
    assert!(lists.get("playlist-a").is_none());
    assert_eq!(lists.0.len(), LIST_POSITION_CAP);
}
