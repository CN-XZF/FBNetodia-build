"""Offline checks only. No Cargo, Windows program, archive or network calls."""
import io
import json
from pathlib import Path
import struct
import tempfile
import unittest
import wave

from windows_bench import compare, counters, fixture, FIELDS, read_run
from windows_portable import check_pe, EXE, GUIDE, LICENSES, ROOT, SOURCE, validate_manifest


class WindowsPipeline(unittest.TestCase):
    def test_strict_order_and_manual_dispatch(self):
        workflow = (ROOT / ".github/workflows/windows-x64.yml").read_text("utf-8")
        self.assertIn('"on":\n  workflow_dispatch:\n\npermissions:\n  contents: read', workflow)
        self.assertIn("persist-credentials: false", workflow)
        self.assertIn("if-no-files-found: error", workflow)
        self.assertNotIn("--skip", workflow)
        self.assertNotIn("continue-on-error", workflow)
        self.assertNotIn("Compress-Archive", workflow)
        checks = ["cargo metadata --locked --no-deps", "cargo fmt --all -- --check",
                  "cargo clippy --all-targets --locked --workspace -- -D warnings",
                  "cargo test --locked --workspace --no-fail-fast",
                  "cargo build --release -p netodia --target x86_64-pc-windows-msvc --locked",
                  "python -B scripts/windows_portable.py", "actions/upload-artifact@",
                  "name: FengBroMusic-Windows-x64", "path: portable/"]
        self.assertEqual([workflow.index(c) for c in checks], sorted(workflow.index(c) for c in checks))
        self.assertIn('name = "FengBroMusic"', (SOURCE / "crates/netodia/Cargo.toml").read_text("utf-8"))
        self.assertIn(EXE, GUIDE.read_text("utf-8"))
        self.assertEqual(sorted(p.name for p in (SOURCE / "licenses").iterdir()), sorted(LICENSES))
        self.assertEqual((SOURCE / "LICENSE").read_text("utf-8"), (ROOT / "LICENSE").read_text("utf-8"))
        test = SOURCE / "crates/netodia-app/src/state/tests/headless.rs"
        self.assertIn("headless_scan_persists_track", test.read_text("utf-8"))

    def test_pe_header_checks(self):
        # In-memory header fields only. No binary is written or executed.
        header = bytearray(512)
        header[:2] = b"MZ"
        struct.pack_into("<I", header, 60, 128)
        struct.pack_into("<4sHH12xHHH", header, 128, b"PE\0\0", 0x8664, 1, 240, 0x22, 0x20B)
        check_pe(io.BytesIO(header))
        for offset, damaged in [(0, b"ZZ"), (60, b"\xff"*4), (128, b"XX"),
                                (132, b"\x4c\x01"), (151, b"\x20"), (152, b"\x0b\x01")]:
            data = header.copy()
            data[offset:offset + len(damaged)] = damaged
            with self.subTest(offset=offset), self.assertRaises(ValueError):
                check_pe(io.BytesIO(data))
        with self.assertRaises(ValueError):
            check_pe(io.BytesIO(header[:174]))

    def test_no_extra_private_files(self):
        with tempfile.TemporaryDirectory() as scratch:
            folder = Path(scratch)
            (folder / "settings.json").write_text("{}")
            with self.assertRaisesRegex(ValueError, "settings.json"):
                validate_manifest(folder)


class Benchmark(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)

    def profile(self, scenario):
        profile = dict.fromkeys(FIELDS, "fixture")
        profile.update(resolution="1920x1080", hz=60)
        return {"scenario": scenario, "profile": profile,
                "baseline": {"commit": "a" * 40, "runs": []},
                "candidate": {"commit": "b" * 40, "runs": []}}

    def report(self, record):
        path = self.root / "runs.json"
        path.write_text(json.dumps(record), encoding="utf-8")
        return compare(path)

    def test_three_runs_per_build_and_device(self):
        record = self.profile("startup")
        with self.assertRaises(ValueError):
            self.report(record)
        for section, times in [("baseline", [3100, 2100, 2300]), ("candidate", [1800, 2800, 1600])]:
            record[section]["runs"] = [{"startup_ms": v} for v in times]
        result = self.report(record)
        self.assertEqual(result["median_change"], -500)
        self.assertEqual(result["candidate"]["above_limit_runs"], [2])
        self.assertEqual(result["candidate"]["stats"]["startup_ms"]["peak"], 2800)
        record["profile"]["hz"] = 144
        self.assertIsNone(self.report(record)["within_reference"])

    def test_background_trace_and_missing_counters(self):
        head = "elapsed_s,cpu_percent,gpu_percent,working_set_bytes,private_bytes\n"
        record = self.profile("hidden-playing")
        for n in range(6):
            filename = f"{n}.csv"
            cpu = 2 if n < 3 else 1
            (self.root / filename).write_text(head + "".join(
                f"{i},{cpu},,100000000,115000000\n" for i in range(1, 301)))
            record["baseline" if n < 3 else "candidate"]["runs"].append({"samples": filename})
        data = self.report(record)
        self.assertEqual(data["median_change"], -1)
        stats = data["candidate"]["stats"]
        self.assertEqual(stats["private_mb"]["median"], 115)
        self.assertIsNone(stats["gpu_percent"]["median"])
        self.assertIsNone(stats["audio_interruptions"]["median"])
        record["candidate"]["runs"][1]["samples"] = "0.csv"
        with self.assertRaisesRegex(ValueError, "reused"):
            self.report(record)
        with self.assertRaises(ValueError):
            counters(self.root / "0.csv", 1800)

    def test_frame_and_input_p95(self):
        frame = self.root / "frames.csv"
        frame.write_text("MsBetweenPresents\n0\n" + "16\n" * 95 + "42\n" * 5)
        stats = read_run(self.root, "scroll", {"frames": frame.name}, set())
        self.assertEqual(stats["frame_p95_ms"], 16)
        self.assertEqual(stats["frame_peak_ms"], 42)
        events = self.root / "timings.csv"
        events.write_text("feedback_ms\n" + "92\n"*19 + "110\n")
        result = read_run(self.root, "input", {"events": events.name}, set())
        self.assertEqual(result["feedback_p95_ms"], 92)

    def test_stress_data_is_unique_and_never_overwritten(self):
        folder = self.root / "synthetic"
        fixture(folder, 2)
        files = sorted(folder.glob("*.wav"))
        self.assertNotEqual(files[0].read_bytes(), files[1].read_bytes())
        with wave.open(str(files[0])) as track:
            self.assertEqual(track.getnframes(), track.getframerate())
        with self.assertRaises(FileExistsError):
            fixture(folder, 1)
