"""Offline stage 05 acceptance scenarios. No provider or application is invoked."""
import re
import unittest
from pathlib import Path

APP = Path(__file__).resolve().parents[1] / "src-build/FBNetodia/crates/netodia-app/src"


class PolicyCoverage(unittest.TestCase):
    def test_all_non_website_operations_are_in_the_rust_denial_test(self):
        text = (APP / "platforms.rs").read_text(encoding="utf8")
        defined = text.split("pub enum Operation {", 1)[1].split("}", 1)[0]
        operations = set(re.findall(r"^    (\w+),", defined, re.M))
        tested = text.split("for op in [", 1)[1].split("]", 1)[0]
        self.assertEqual(operations - {"Website"}, set(re.findall(r"Operation::(\w+)", tested)))
        self.assertIn("Login::ExternalOnly => op == Op::Website", text)
        self.assertIn("_ => Login::ExternalOnly", text)
        scope = (APP / "flagship.rs").read_text(encoding="utf8").split("pub enum SourceScope {")[1]
        self.assertNotRegex(scope.split("\n}", 1)[0], "Spotify|QqMusic|Kugou|Qishui")

    def test_combined_permission_checked_before_dispatch(self):
        code = (APP / "library/search.rs").read_text(encoding="utf8")
        self.assertLess(code.index("Operation::AggregateSearch"), code.index("netease_group("))


class SyntheticPlaylist:
    """Reference model for future authorized adapters, including lost write replies."""
    def __init__(self):
        self.scope = ("mock", "user-a", 1, "001")
        self.rows = {}
        self.next_offset = 0
        self.base = ("1", "2", "1")
        self.draft = ("1", "1", "2")
        self.events = []
        self.pending = False

    def page(self, scope, offset, ids):
        if scope != self.scope or offset != self.next_offset:
            return
        self.rows.update(dict.fromkeys(ids))
        self.next_offset += len(ids)

    def sync(self, scope, writable, remote, readback):
        if scope != self.scope or not writable:
            return "blocked"
        self.events.append("read")
        if remote == self.draft:
            self.pending = False
            self.base = remote
            return "confirmed"
        if remote != self.base:
            return "conflict"
        if self.pending:
            return "uncertain"
        self.events.extend(["write", "read"])
        if readback != self.draft:
            self.pending = True
            return "uncertain"
        self.base = readback
        return "confirmed"


class SyntheticCases(unittest.TestCase):
    def setUp(self):
        self.case = SyntheticPlaylist()

    def test_wrong_scope_and_revocation(self):
        c = self.case
        for wrong in [("mock", "user-b", 1, "001"), ("mock", "user-a", 0, "001"),
                      ("other", "user-a", 1, "001"), ("mock", "user-a", 1, "1")]:
            c.page(wrong, 0, ["7"])
            self.assertEqual(c.sync(wrong, True, c.base, c.draft), "blocked")
        self.assertEqual(c.sync(c.scope, False, c.base, c.draft), "blocked")
        self.assertEqual((c.rows, c.events), ({}, []))

    def test_duplicate_page_overlap_and_last_row(self):
        c = self.case
        for offset, ids in [(0, ["1", "2"]), (0, ["1", "2"]), (2, ["2", "3"]), (4, ["4"])]:
            c.page(c.scope, offset, ids)
        self.assertEqual(list(c.rows), ["1", "2", "3", "4"])
        self.assertEqual(c.next_offset, 5)

    def test_remote_reorder_preserves_draft(self):
        c = self.case
        self.assertEqual(c.sync(c.scope, True, ("2", "1", "1"), None), "conflict")
        self.assertEqual(c.events, ["read"])
        self.assertEqual(c.draft, ("1", "1", "2"))

    def test_lost_reply_reconciled_without_replay(self):
        c = self.case
        self.assertEqual(c.sync(c.scope, True, c.base, None), "uncertain")
        self.assertEqual(c.sync(c.scope, True, c.base, None), "uncertain")
        self.assertEqual(c.sync(c.scope, True, c.draft, None), "confirmed")
        self.assertEqual(c.events, ["read", "write", "read", "read", "read"])
        self.assertEqual(c.base, c.draft)
