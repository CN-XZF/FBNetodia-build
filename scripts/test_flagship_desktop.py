"""Offline contract checks for the desktop source and playback bindings."""

import json
from pathlib import Path
import unittest


ROOT = Path(__file__).resolve().parents[1]
CRATES = ROOT / "src-build/FBNetodia/crates"
FIXTURE = ROOT / "docs/feng-bro-music/flagship/fixture-v1.json"


class DesktopContractTests(unittest.TestCase):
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
