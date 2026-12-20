"""Verify the bounded export schema, never exposing raw playback logs."""

import unittest

from flagship_perf import summarize


class FlagshipPerfTests(unittest.TestCase):
    def test_export_preserves_event_order_and_excludes_raw_fields(self):
        result = summarize([
            "date [DEBUG] user=private path=C:\\Music FBPERF search_send\n",
            "FBPERF search_send\n",
            "FBPERF queue_one_off_return\n",
            "FBPERF queue_eos id=123\n",
            "FBPERF unknown_token\n",
            "server: https://host/?key=example\n",
        ])
        self.assertEqual(result["events"], ["search_send", "search_send", "queue_one_off_return"])
        self.assertEqual(result["counts"]["search_send"], 2)
        self.assertEqual(result["counts"]["queue_one_off_return"], 1)
        self.assertEqual(result["counts"]["queue_eos"], 0)
        for raw in ("123", "private", "Music", "https:", "example", "unknown_token"):
            self.assertNotIn(raw, str(result))
