"""Create local stress inputs or compare matching Windows baseline and candidate runs."""
import argparse
import csv
import json
import math
from pathlib import Path
import re
import statistics
import struct
import wave

from summarize_motion import rows, summarize, value

SCENARIOS = {
    "startup": ("startup_ms", 2000),
    "idle": ("working_set_mb", 120),
    "playing": ("working_set_mb", 200),
    "immersive": ("working_set_mb", 300),
    "hidden-playing": ("cpu_percent", 2),
    "hidden-paused": ("cpu_percent", 0.5),
    "scroll": ("frame_p95_ms", 20),
    "input": ("feedback_p95_ms", 100),
    "stress": ("audio_interruptions", None),
    "mini": ("working_set_mb", None),
    "desktop-lyrics": ("working_set_mb", None),
}
FIELDS = ("system", "cpu", "gpu", "ram", "resolution", "scale", "hz", "power",
          "dataset", "audio_format", "output", "renderer")


def fixture(directory, count=10000):
    """Create a new, independent PCM dataset with a different tone per title."""
    directory.mkdir(parents=True, exist_ok=False)
    for n in range(count):
        path = directory / f"Track-{n + 1:05}.wav"
        tone = 180 + n / 50
        pcm = [int(600 * math.sin(math.tau * tone * i / 8000)) for i in range(8000)]
        with wave.open(str(path), "wb") as stream:
            stream.setparams((1, 2, 8000, 0, "NONE", ""))
            stream.writeframes(struct.pack("<8000h", *pcm))


def counters(path, seconds):
    times, cpu, gpu, working, private = [], [], [], [], []
    elapsed = 0
    for row in rows(path):
        now = value(row["elapsed_s"])
        dt = now - elapsed
        if not 0 < dt <= 3:
            raise ValueError("non-increasing clock or sampling gap above 3 seconds")
        elapsed = now
        times.append(dt)
        cpu.append(value(row["cpu_percent"], percentage=True))
        if "gpu_percent" in row:
            gpu.append(value(row["gpu_percent"], percentage=True))
        working.append(value(row["working_set_bytes"]) / 1e6)
        private.append(value(row["private_bytes"]) / 1e6)
    if elapsed < seconds or len(times) < 0.9 * seconds:
        raise ValueError(f"incomplete trace: need {seconds} seconds at approximately 1 Hz")
    return {
        "seconds": elapsed,
        "cpu_percent": statistics.fmean(cpu, weights=times),
        "cpu_peak_percent": max(cpu),
        "gpu_percent": statistics.fmean(gpu, weights=times) if len(gpu) == len(times) else None,
        "gpu_samples": len(gpu),
        "gpu_peak_percent": max(gpu, default=None),
        "working_set_mb": statistics.median(working),
        "working_set_peak_mb": max(working),
        "private_mb": statistics.median(private),
        "private_peak_mb": max(private),
        "working_set_change_mb": statistics.median(working[-30:]) - statistics.median(working[:30]),
        "private_change_mb": statistics.median(private[-30:]) - statistics.median(private[:30]),
    }


def read_run(root, scenario, trial, seen):
    def source(key):
        path = (root / trial[key]).resolve(strict=True)
        if path in seen:
            raise ValueError(f"reused trace: {path.name}")
        seen.add(path)
        return path

    if scenario == "startup":
        ms = value(trial["startup_ms"])
        if ms == 0:
            raise ValueError("startup time must be positive")
        return {"startup_ms": ms}
    if scenario == "input":
        latencies = sorted(value(r["feedback_ms"]) for r in rows(source("events")))
        if len(latencies) < 20:
            raise ValueError("need at least 20 independent input samples")
        return {"feedback_p95_ms": latencies[math.ceil(len(latencies) * .95) - 1],
                "feedback_peak_ms": max(latencies), "events": len(latencies)}
    if scenario == "scroll":
        frames = source("frames")
        stats = summarize(frames=frames)
        if stats["active_frame_intervals"] < 60:
            raise ValueError("insufficient active frame intervals")
        intervals = [value(r["msbetweenpresents"]) for r in rows(frames)]
        return {"frame_p95_ms": stats["active_p95_ms"], "frame_peak_ms": max(intervals),
                "fps": 1000 * stats["active_frame_intervals"] / sum(intervals)}
    minimum = 1800 if scenario == "stress" else 300 if scenario.startswith("hidden-") else 60
    stats = counters(source("samples"), minimum)
    interruptions = trial.get("audio_interruptions")
    if interruptions is not None and (type(interruptions) is not int or interruptions < 0):
        raise ValueError("audio_interruptions must be an independently measured count")
    stats["audio_interruptions"] = interruptions
    return stats


def compare(path):
    data = json.loads(path.read_text("utf-8-sig"))
    profile = data["profile"]
    if any(not str(profile.get(k) or "").strip() for k in FIELDS):
        raise ValueError("incomplete measurement profile")
    scenario = data["scenario"]
    metric, target = SCENARIOS[scenario]
    if profile["resolution"] != "1920x1080" or profile["hz"] != 60:
        target = None
    result = {"profile": profile, "scenario": scenario, "metric": metric, "reference_limit": target}
    seen = set()
    for role in ("baseline", "candidate"):
        build = data[role]
        if not re.fullmatch("[0-9a-f]{40}", build["commit"]):
            raise ValueError("use the full Git commit from the Actions summary")
        trials = build["runs"]
        if len(trials) < 3:
            raise ValueError("at least three runs per version required")
        measurements = [read_run(path.parent, scenario, trial, seen) for trial in trials]
        aggregate = {}
        for key in measurements[0]:
            values = [m[key] for m in measurements if m[key] is not None]
            aggregate[key] = {"count": len(values), "peak": max(values, default=None),
                              "median": statistics.median(values) if len(values) == len(trials) else None}
        result[role] = {"commit": build["commit"], "runs": measurements, "stats": aggregate,
                        "above_limit_runs": None if target is None else
                        [i for i, m in enumerate(measurements, 1) if m[metric] > target]}
    if result["baseline"]["commit"] == result["candidate"]["commit"]:
        raise ValueError("baseline and candidate must be different builds")
    before, after = [result[role]["stats"][metric]["median"] for role in ("baseline", "candidate")]
    result["median_change"] = after - before if before is not None and after is not None else None
    result["within_reference"] = after <= target if target is not None and after is not None else None
    if scenario == "scroll" and target is not None:
        result["below_60fps_runs"] = {
            role: [i for i, m in enumerate(result[role]["runs"], 1) if m["fps"] < 60]
            for role in ("baseline", "candidate")
        }
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    selection = parser.add_mutually_exclusive_group(required=True)
    selection.add_argument("--fixture", type=Path, help="new directory for 10000 WAV files")
    selection.add_argument("--compare", type=Path, help="one matching profile and scenario, JSON")
    args = parser.parse_args()
    try:
        if args.fixture:
            fixture(args.fixture)
        else:
            print(json.dumps(compare(args.compare), indent=2, allow_nan=False))
    except (OSError, ValueError, TypeError, KeyError, csv.Error) as error:
        parser.error(str(error))
