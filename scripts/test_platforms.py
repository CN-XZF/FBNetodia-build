"""Offline checks of source contracts and the shipped SQLite playlist schema.

These checks never import the application, open an OS vault or contact a provider.
"""

import re
import sqlite3
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1] / "src-build/FBNetodia"
CRATES = ROOT / "crates"
APP = CRATES / "netodia-app/src"
VIEWS = CRATES / "netodia-views/src/ui"
UI = CRATES / "netodia-ui/ui"


def source(path):
    return path.read_text(encoding="utf-8")


class PlatformContracts(unittest.TestCase):
    def test_external_links_are_fixed_and_non_integrated(self):
        policy = source(APP / "platforms.rs")
        self.assertEqual(re.findall(r'"(https://[^"]+)"', policy), [
            "https://y.qq.com/", "https://www.kugou.com/",
            "https://open.spotify.com/", "https://www.douyin.com/qishui/",
        ])
        self.assertIn("Login::ExternalOnly => op == Op::Website", policy)
        page = source(UI / "views/settings/pages/services-page.slint")
        self.assertEqual(re.findall(r"service-index: (\d);", page), list("0123"))
        self.assertIn("Nav.open-platform(root.service-index)", page)
        self.assertIn("Nav.platform-website-enabled[root.service-index]", page)
        self.assertIn("Nav.platform-domains[root.service-index]", page)
        self.assertIn("Website only. No in-app sign-in or sync.", page)
        self.assertIn("Search, library and playback unavailable.", page)
        self.assertIn("Platform::website(index)", source(VIEWS / "callbacks/mod.rs"))
        self.assertNotIn("https://", page)

    def test_qq_preview_is_explicit_and_separate_from_cloud_accounts(self):
        adapter = CRATES / "netodia-platform/src/services/platform"
        window = source(adapter / "qq_profile.rs")
        reader = source(adapter / "qq_profile.js")
        callback = source(VIEWS / "callbacks/qq_profile.rs")
        page = source(UI / "views/settings/pages/services-page.slint")
        library = source(UI / "views/qq-library.slint")
        self.assertIn("Nav.open-qq()", page)
        self.assertIn("Nav.read-qq-lists(false)", library)
        self.assertIn("Nav.read-qq-lists(true)", library)
        self.assertIn("Nav.clear-qq-lists()", library)
        self.assertIn("epoch != nav.get_qq_epoch()", callback)
        self.assertIn("close.borrow_mut().take()", callback)
        self.assertIn("!Nav.qq-library", source(UI / "app-window.slint"))
        self.assertIn("!nav.get_qq_library()", source(VIEWS / "settings/netease_account.rs"))
        self.assertIn("if Nav.qq-library: QqLibrary", source(UI / "app-window.slint"))
        self.assertIn("Nav.clear-qq-lists()", page)
        self.assertIn("Nav.qq-reader", page)
        self.assertIn("SetIsInPrivateModeEnabled(true)", window)
        self.assertIn("SetIsWebMessageEnabled(false)", window)
        self.assertIn("SetAreHostObjectsAllowed(false)", window)
        self.assertIn("if !personal_page(&before)", window)
        self.assertIn("source(view)? != before", window)
        self.assertIn("if nav.get_qq_busy()", callback)
        self.assertNotIn("CloudAccount", callback)
        self.assertNotIn("state.cloud", callback)
        for token in ["document.cookie", "localStorage", "sessionStorage", "fetch(",
                      "XMLHttpRequest", "contentWindow", "innerHTML", "postMessage"]:
            self.assertNotIn(token, reader)

    def test_qr_polling_is_scoped_to_the_visible_account_form(self):
        shell = source(UI / "app-window.slint")
        active = shell.split("watched-qr-login-page-active:", 1)[1].split(";", 1)[0]
        for guard in ("!Nav.now-playing-open", "SettingsPage.tab-services",
                      'SettingsPage.search-query == ""', "CloudAccount.qr-mode"):
            self.assertIn(guard, active)
        form = source(UI / "views/settings/netease-account-section.slint")
        self.assertIn("CloudAccount.cancel-qr-login()", form)
        self.assertEqual(form.count("CloudAccount.start-qr-login()"), 1)
        self.assertIn('changed login-mode => { root.password = ""; }', form)
        self.assertEqual(form.count("if (!root.can-submit"), 2)

    def test_no_unconfirmed_playlist_mutation_or_write_retry(self):
        client = source(CRATES / "netodia-net/src/netease/client.rs")
        self.assertIn("if endpoint.read_only { 2 } else { 1 }", client)
        membership = source(APP / "cloud/membership.rs")
        method = membership.split("fn set_playlist_subscription", 1)[1].split("fn like(", 1)[0]
        self.assertEqual(method.count("self.client.subscribe_playlist("), 1)
        self.assertLess(method.index("verified_writer("), method.index("subscribe_playlist("))
        self.assertLess(method.index("read().await?"), method.index("subscribe_playlist("))
        self.assertIn("reconcile(current, wanted, send, read())", method)
        self.assertLess(method.index("return Err(AppError::PlaylistConflict)"),
                        method.index("subscribe_playlist("))
        self.assertIn("info.owner != target.expected.owner", method)
        sync = source(VIEWS / "playlists/callbacks/sync.rs")
        self.assertIn("g.set_sync_conflict(matches!(&err, AppError::PlaylistConflict))", sync)
        self.assertIn("view.subscription.lock().take()", sync)
        self.assertIn("target.is_current(self, id)", method)
        self.assertIn("owner > 0 && owner != account", membership)
        self.assertIn("Op::EditTracks | Op::Mix | Op::Website => false", source(APP / "platforms.rs"))
        local = source(VIEWS / "playlists/callbacks/detail.rs").split("fn wire_remove_track(", 1)[1]
        self.assertLess(local.index("!pu.editable()"), local.index("remove_tracks_from_playlist_batch"))
        self.assertNotIn("subscribe_playlist(", local)

    def test_switching_source_checks_the_requested_track_before_queue_commit(self):
        local = source(APP / "library/playback.rs").split("async fn switch_to_local(", 1)[1]
        self.assertLess(local.index("FileDecoder::open"), local.index("play_prepared_source("))
        self.assertLess(local.index("play_prepared_source("), local.index("with_state_emit("))
        cloud = source(APP / "cloud_playback.rs")
        candidates = cloud.split("fn playback_candidates(", 1)[1].split("let mut candidates", 1)[0]
        self.assertRegex(candidates, r"if from_local\s*\{\s*return vec!\[start_index\]")
        switch = cloud.split("async fn play_reserved_with_ticket(", 1)[1]
        self.assertLess(switch.index("play_prepared_source("), switch.index("plan.apply("))

    def test_refresh_and_manual_paging(self):
        grid = source(VIEWS / "playlists/grid.rs")
        page = grid.split("async fn load(", 1)[1].split("fn merge_page(", 1)[0]
        self.assertEqual(page.count("library_playlists_page("), 1)
        self.assertNotIn("loop {", page)
        self.assertIn("page.token.cancelled()", grid)
        self.assertIn("entry.account_generation != generation", grid)
        self.assertIn("Playlists.load-more()", source(UI / "views/my-library/playlists-tab.slint"))
        self.assertIn("set_confirm_subscription(false)", source(VIEWS / "playlists/callbacks/sync.rs"))
        detail = source(VIEWS / "playlists/detail.rs")
        self.assertIn("if !refresh", detail)
        self.assertIn("revision != state.cloud.liked_ids_revision()", detail)
        self.assertIn("PlaylistDetail.playlist.remote_id", source(UI / "views/my-library/playlist-detail.slint"))

    def test_account_secrets_and_late_qr_results(self):
        cloud = source(APP / "cloud.rs")
        qr = cloud.split("fn check_qr_login(", 1)[1].split("fn logout(", 1)[0]
        self.assertLess(qr.index("probe.account()"), qr.index("self.client.restore_cookie"))
        self.assertIn("commit_login(account, Some(cancel))", qr)
        self.assertIn("saved.account_id.is_none_or(|id| id == account.id)", cloud)
        self.assertIn("keyring::Entry::new(keyring_service(), user)", cloud)
        self.assertIn("self.account_tasks.read().cancel()", cloud)
        settings = source(VIEWS / "settings/netease_account.rs")
        self.assertIn("current_generation.load(Ordering::Acquire) != generation", settings)
        self.assertNotRegex(settings, r'log::\w+!\([^;]*(?:password|cookie|phone\.as_str|\{key\})')


class LocalPlaylistSchema(unittest.TestCase):
    def setUp(self):
        db = sqlite3.connect(":memory:")
        self.addCleanup(db.close)
        db.execute("PRAGMA foreign_keys=ON")
        for migration in sorted((ROOT / "migrations").glob("*.sql")):
            db.executescript(source(migration))
        db.execute("INSERT INTO folders(id,path,added_at) VALUES (1,'/synthetic','now')")
        db.executemany(
            "INSERT INTO tracks(id,file_name,file_path,title,folder_id,date_added)"
            " VALUES (?,?,?,'Same song',1,'now')",
            [(n, str(n), f"/synthetic/{n}.flac") for n in (1, 2, 3)],
        )
        db.executemany(
            "INSERT INTO playlists(id,name,created_at,updated_at) VALUES (?,'Same name','now','now')",
            [(42,), (43,)],
        )
        db.executemany(
            "INSERT INTO playlist_items(playlist_id,track_id,position,added_at) VALUES (?,?,?,'now')",
            [(42, 1, 1), (42, 2, 0), (42, 3, 2), (43, 1, 0)],
        )
        self.db = db

    def tracks(self, number):
        return [r[0] for r in self.db.execute(
            "SELECT track_id FROM playlist_items WHERE playlist_id=? ORDER BY position", (number,)
        )]

    def test_local_removal_and_order_are_independent_of_names_and_other_sources(self):
        self.assertEqual(self.tracks(42), [2, 1, 3])
        self.db.execute("UPDATE playlist_items SET position=5 WHERE playlist_id=42 AND track_id=2")
        self.assertEqual(self.tracks(42), [1, 3, 2])
        queries = source(CRATES / "netodia-store/src/database/queries/playlist.rs")
        delete = re.search(r'"(DELETE FROM playlist_items WHERE playlist_id = [^"]+)"', queries)
        self.assertIsNotNone(delete)
        self.db.execute(delete.group(1).replace("{placeholders}", "?"), (42, 1))
        self.assertEqual(self.tracks(42), [3, 2])
        self.assertEqual(self.tracks(43), [1])
        self.assertEqual(self.db.execute("SELECT count(*) FROM tracks").fetchone(), (3,))
        self.assertFalse(self.db.execute("PRAGMA foreign_key_check").fetchall())

    def test_duplicate_or_unresolved_local_ids_cannot_be_inserted(self):
        for number in (1, 4000000000):
            with self.assertRaises(sqlite3.IntegrityError):
                self.db.execute(
                    "INSERT INTO playlist_items(playlist_id,track_id,position,added_at)"
                    " VALUES(42,?,3,'now')", (number,)
                )
        self.assertEqual(self.tracks(42), [2, 1, 3])


if __name__ == "__main__":
    unittest.main()
