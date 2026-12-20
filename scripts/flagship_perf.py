"""Export only fixed diagnostic events and counts from a single run's desktop log."""

import argparse
from collections import Counter
import json
from pathlib import Path
import re

EVENTS = (
    "search_send", "lyrics_send", "cover_send", "search_cancelled", "lyrics_cancelled",
    "preload_attempt", "preload_staged", "queue_gapless", "queue_eos",
    "queue_one_off_return", "snapshot_saved",
)
EVENT_LINE = re.compile(r"\bFBPERF (" + "|".join(EVENTS) + r")$")


def summarize(lines):
    """Keep input order and suppress timestamps, locations, and all other log data."""
    events = []
    for line in lines:
        if found := EVENT_LINE.search(line.rstrip("\r\n")):
            events.append(found[1])
    counts = Counter(events)
    return {"counts": {event: counts[event] for event in EVENTS}, "events": events}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("log", type=Path)
    args = parser.parse_args()
    with args.log.open(encoding="utf-8-sig", errors="replace") as stream:
        print(json.dumps(summarize(stream), indent=2))


if __name__ == "__main__":
    main()
