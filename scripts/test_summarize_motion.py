"""Synthetic CSV checks for the Windows motion report."""

import tempfile
import unittest
from pathlib import Path

from summarize_motion import summarize


class MotionReportTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.frames = Path(temp.name) / "frames.csv"
        self.counters = Path(temp.name) / "counters.csv"

    def test_active_frames_and_separate_background_samples(self):
        intervals = "".join(f"{i}\n" for i in range(21))
        self.frames.write_text("MsBetweenPresents\n" + intervals, encoding="utf-8-sig")
        self.counters.write_text("cpu_percent,gpu_percent\n1,2\n2,3\n", encoding="utf-8")
        data = summarize(self.frames, self.counters, 0)
        self.assertEqual(data["active_frame_intervals"], 20)
        self.assertEqual(data["active_p95_ms"], 19)
        self.assertEqual(data["background_cpu_mean_percent"], 1.5)
        self.assertEqual(data["background_gpu_mean_percent"], 2.5)
        self.assertEqual(data["audio_interruptions"], 0)

    def test_missing_counters_have_no_measurement(self):
        self.counters.write_text("cpu_percent,gpu_percent\n1,\n2,\n", encoding="utf-8")
        data = summarize(background=self.counters)
        self.assertIsNone(data["active_p95_ms"])
        self.assertIsNone(data["background_gpu_mean_percent"])
        self.assertIsNone(data["audio_interruptions"])
        self.assertEqual(data["background_gpu_samples"], 0)

    def test_bad_inputs_are_rejected(self):
        for sample in ("-1", "nan", "inf", "150", "invalid"):
            with self.subTest(sample=sample), self.assertRaises(ValueError):
                self.counters.write_text(f"cpu_percent\n{sample}\n", encoding="utf-8")
                summarize(background=self.counters)
        with self.assertRaises(ValueError):
            summarize(interruptions=-1)


if __name__ == "__main__":
    unittest.main()
