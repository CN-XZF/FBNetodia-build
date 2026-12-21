"""Offline contract checks for the desktop source and playback bindings."""

import json
from pathlib import Path
import unittest


ROOT = Path(__file__).resolve().parents[1]
CRATES = ROOT / "src-build/FBNetodia/crates"
FIXTURE = ROOT / "docs/feng-bro-music/flagship/fixture-v1.json"


class DesktopContractTests(unittest.TestCase):
    def test_playlist_file_checks_follow_the_live_tab_and_expire_on_leave(self):
        playlists = CRATES / "netodia-views/src/ui/playlists"
        detail = (playlists / "detail.rs").read_text(encoding="utf-8")
        lifecycle = (playlists / "callbacks/lifecycle.rs").read_text(encoding="utf-8")
        callers, worker = detail.split("fn check_local_files(", 1)
        scan = "check_local_files(&runtime, &ui, &playlists_ui, request);"
        self.assertEqual(callers.count(scan), 2)
        self.assertNotIn(scan, callers.split("on_applied(&ui);", 1)[0])
        self.assertEqual(" ".join(callers.split()).count("if on_screen { " + scan + " }"), 2)
        self.assertIn("pu.file_check.load(Ordering::Acquire) == check", worker)
        self.assertIn("current(&pu) && tab_is_mounted(&ui, MyLibraryTab::Playlists)", worker)
        leave = lifecycle.split("pu.set_section_active(active);", 1)[1].split("}", 1)[0]
        self.assertIn("if !active {", leave)
        self.assertIn("pu.file_check.fetch_add(", leave)

    def test_search_timer_and_empty_state_use_the_committed_keyword_rules(self):
        search = CRATES / "netodia-views/src/ui/search/callbacks"
        view = (CRATES / "netodia-ui/ui/views/search-view.slint").read_text()
        query = (search / "query.rs").read_text()
        commit = query.split("g.on_commit_search", 1)[1]
        self.assertIn("debounce.restart()", view)
        self.assertLess(commit.index("set_debounce_tick_applied"), commit.index("groups.commit("))
        self.assertIn("let has_keyword = !text.trim().is_empty()", query)
        self.assertIn("!Search.has-keyword && Search.recent-rows.length", view)
        self.assertIn("set_has_keyword(!self.query.trim().is_empty())",
                      (CRATES / "netodia-views/src/ui/nav_history.rs").read_text())

    def test_history_removal_cancels_pending_add_before_dispatch(self):
        callbacks = (CRATES / "netodia-views/src/ui/search/callbacks/recent.rs").read_text()
        for event in ["on_recent_remove", "on_recent_clear"]:
            handler = callbacks.split(event, 1)[1].split("spawn(async", 1)[0]
            self.assertIn("history_token.fetch_add", handler)

    def test_exit_merges_positions_and_columns_under_the_view_state_lock(self):
        shutdown = (CRATES / "netodia/src/shutdown.rs").read_text()
        snapshot = shutdown.split("view_state::mutate_view_state(", 1)[1].split("})", 1)[0]
        self.assertIn("track_list_view::snapshot_all", snapshot)
        self.assertIn("nav_history::snapshot_positions", snapshot)
        self.assertNotIn("view_state::write_view_state(", shutdown)

    def test_fixture_distinguishes_equal_ids_and_covers_panel_states(self):
        fixture = json.loads(FIXTURE.read_text(encoding="utf-8"))
        first, second = [group["tracks"][0]["key"] for group in fixture["groups"]]
        self.assertEqual(first["original"], second["original"])
        self.assertEqual((first["platform"], second["platform"]), ("Local", "NetEase"))
        cases = fixture["examples"]
        self.assertEqual(cases["loading"]["state"], "Loading")
        self.assertEqual(cases["empty"]["tracks"], [])
        self.assertEqual(cases["expired"]["reason"], "SessionChanged")
        self.assertFalse(cases["late_group"]["apply"])
        self.assertFalse(cases["read_only"]["allowed"])
        self.assertEqual(cases["start_local"]["bottom_bar"], cases["browse_netease"]["bottom_bar"])

    def test_search_dispatch_and_playback_highlight_follow_the_source(self):
        ui = CRATES / "netodia-ui/ui"
        rows = (ui / "views/search/songs-section.slint").read_text(encoding="utf-8")
        self.assertIn("Search.play-local-result(Search.tracks[idx].remote_id)", rows)
        self.assertIn("cloud-rows: !Search.local-source", rows)
        self.assertIn('Player.vm.track.file_path != "" ? Player.vm.track.id : 0', rows)
        bar = (ui / "layout/now-playing-bar.slint").read_text(encoding="utf-8")
        self.assertIn('Player.vm.track.file_path == ""', bar)
        self.assertNotIn("Search.local-source", bar)

    def test_home_uses_bounded_local_ranking_and_keeps_empty_playlists(self):
        import sqlite3
        source = (CRATES / "netodia-store/src/database/queries/playlist.rs").read_text()
        query = source.split("pub async fn home_playlists(", 1)[1].split('"', 2)[1]
        db = sqlite3.connect(":memory:")
        self.addCleanup(db.close)
        db.executescript("""
            CREATE TABLE playlists(id INTEGER PRIMARY KEY, name TEXT, updated_at INTEGER);
            CREATE TABLE playlist_items(playlist_id INTEGER, track_id INTEGER);
            CREATE TABLE tracks(id INTEGER PRIMARY KEY, play_count INTEGER);
            INSERT INTO tracks VALUES(1, 2), (2, 7);
            INSERT INTO playlists VALUES(1,'recent',9),(2,'popular',2),(3,'empty',4);
            INSERT INTO playlist_items VALUES(1,1),(2,1),(2,2);
        """)
        self.assertEqual(db.execute(query).fetchall(), [(2, "popular"), (1, "recent"), (3, "empty")])
        db.execute("INSERT INTO playlists VALUES(4,'older',1),(5,'newer',5)")
        self.assertEqual([row[0] for row in db.execute(query)], [2, 1, 5, 3])

    def test_home_route_and_startup_controls(self):
        ui = CRATES / "netodia-ui/ui"
        window = (ui / "app-window.slint").read_text()
        self.assertIn("if Nav.selected-index == 11: ViewTransition", window)
        self.assertIn("&& Nav.selected-index != 11", window)
        home = (ui / "views/home-view.slint").read_text()
        self.assertIn("if CloudAccount.logged-in:", home)
        self.assertIn("Nav.play-home-track(track.original)", home)
        self.assertIn("Nav.persist-selected-index(section)", home)
        playback = (CRATES / "netodia-views/src/ui/settings/playback_settings.rs").read_text()
        for field in ["startup_page", "resume_playback_on_startup"]:
            self.assertIn(f"s.{field} =", playback)
        settings = (CRATES / "netodia-app/src/services/settings/data.rs").read_text()
        self.assertIn("resume_playback_on_startup: false", settings)

    def test_source_group_buttons_use_typed_queue_operations(self):
        ui = CRATES / "netodia-ui/ui"
        view = (ui / "views/search-view.slint").read_text()
        for index in range(3):
            self.assertIn(f"Search.select-source({index})", view)
        group = (ui / "views/search/source-group.slint").read_text()
        self.assertIn("Search.play-source-group(root.group.source)", group)
        self.assertIn("Search.request-source-page(root.group.source)", group)
        callbacks = (CRATES / "netodia-views/src/ui/search/callbacks/groups.rs").read_text()
        for command in ["play_once", "play_search_group", "continue_source"]:
            self.assertIn(f"flagship::{command}(", callbacks)
        self.assertIn("result.belongs_to(&active.request, &live)", callbacks)
        self.assertIn("Player.vm.next_title", view)

    def test_late_favorite_cannot_patch_another_account_or_local_result(self):
        callbacks = CRATES / "netodia-views/src/ui/search/callbacks/results.rs"
        handler = callbacks.read_text().split("on_toggle_cloud_favorite", 1)[1]
        self.assertLess(handler.index("row.file_path.is_empty()"), handler.index("s.cloud.like("))
        delivery = handler.split("weak.upgrade_in_event_loop", 1)[1].split("su.flip_favorite", 1)[0]
        for guard in ("get_source_filter() == 2", "s.cloud.status().generation == generation",
                      "su.result_account.load"):
            self.assertIn(guard, delivery)
