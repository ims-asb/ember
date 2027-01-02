#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""How many tries things took: what hook.sh noted, as a reviewer could read it.

    python3 experiments/terminal/tries.py [~/.ember/tries.jsonl]

It only says what happened (failed 4 times, then worked). It gives no score."""
import datetime
import json
import sys
from pathlib import Path

GAP = 90 * 60  # a longer break starts a new story


def stories(notes):
    """Runs of the same kind in one project, from the first failure to the next success."""
    open_, done = {}, []
    for n in sorted(notes, key=lambda n: n["ts"]):
        key = (n["project"], "program" if n["what"] in ("run", "build") else n["what"])
        s = open_.get(key)
        if s and n["ts"] - s["end"] > GAP:
            done.append(open_.pop(key))
            s = None
        if s is None:
            if n["ok"]:
                continue
            s = open_[key] = {"project": key[0], "what": key[1], "start": n["ts"], "failed": 0, "worked": False}
        s["end"] = n["ts"] + n["secs"]
        if n["ok"]:
            s["worked"] = True
            done.append(open_.pop(key))
        else:
            s["failed"] += 1
    return sorted(done + list(open_.values()), key=lambda s: s["start"])


def line(s):
    at = datetime.datetime.fromtimestamp(s["start"])
    times = "once" if s["failed"] == 1 else f"{s['failed']} times"
    what = {"test": "tests", "program": "the program", "flash": "flashing the board"}[s["what"]]
    return (f"{at:%b %d %H:%M}  {s['project']}: {what} failed {times} over {max(1, (s['end'] - s['start']) // 60)} min, "
            + ("then worked" if s["worked"] else "not fixed then"))


if __name__ == "__main__":
    path = Path(sys.argv[1] if len(sys.argv) > 1 else Path.home() / ".ember" / "tries.jsonl")
    for s in stories([json.loads(x) for x in path.read_text().splitlines()]):
        print(line(s))
