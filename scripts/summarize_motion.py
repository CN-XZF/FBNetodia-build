"""Summarize one Windows run. Inputs must be filtered to one process and scenario.

Export active motion intervals from PresentMon. Record background samples at
one-second intervals, normalizing CPU to the whole machine. Use empty cells
or omit a column for unavailable counters. Missing data stays null.
"""

import argparse
import csv
import json
import math
import statistics
from pathlib import Path


def rows(path):
    if path is None:
        return
    with path.open(encoding="utf-8-sig", newline="") as stream:
        for row in csv.DictReader(stream):
            yield {key.lower().strip(): value.strip() for key, value in row.items()
                   if key and value and value.strip()}


def value(text, *, percentage=False):
    number = float(text)
    if not math.isfinite(number) or number < 0 or (percentage and number > 100):
        raise ValueError(f"invalid counter value {text!r}")
    return number


def summarize(frames=None, background=None, interruptions=None):
    if interruptions is not None and interruptions < 0:
        raise ValueError("negative interruption count")
    intervals = []
    for row in rows(frames):
        if "msbetweenpresents" not in row:
            raise ValueError("expected a numeric MsBetweenPresents column")
        duration = value(row["msbetweenpresents"])
        if duration > 0:  # The initial present may have no predecessor.
            intervals.append(duration)
    intervals.sort()
    p95 = intervals[math.ceil(len(intervals) * 0.95) - 1] if intervals else None
    result = {"active_frame_intervals": len(intervals), "active_p95_ms": p95,
              "audio_interruptions": interruptions}
    samples = list(rows(background))
    for counter in ("cpu", "gpu"):
        key = counter + "_percent"
        numbers = [value(row[key], percentage=True) for row in samples if key in row]
        result[f"background_{counter}_samples"] = len(numbers)
        result[f"background_{counter}_mean_percent"] = (
            round(statistics.fmean(numbers), 4) if numbers else None
        )
    if samples and not (result["background_cpu_samples"] or result["background_gpu_samples"]):
        raise ValueError("expected cpu_percent or gpu_percent")
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--frames", type=Path, help="active PresentMon CSV")
    parser.add_argument("--background", type=Path, help="CPU/GPU counters CSV at 1 Hz")
    parser.add_argument("--audio-interruptions", type=int, help="independently observed events")
    args = parser.parse_args()
    try:
        report = summarize(args.frames, args.background, args.audio_interruptions)
    except (OSError, ValueError, csv.Error) as exc:
        parser.error(str(exc))
    print(json.dumps(report, indent=2, allow_nan=False))
