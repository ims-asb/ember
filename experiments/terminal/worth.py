#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""What the terminal hook adds where Ember can't see the keyboard.

    python3 experiments/terminal/worth.py [SEED]

Made-up days (60, so this shows the direction, not a figure for real people): prompt, the AI works, you read, you run it (maybe more than once), you prompt again."""
import json
import random
import statistics
import subprocess
import sys
from pathlib import Path

COUNT = Path(__file__).resolve().parent.parent / "count" / "target" / "release" / "count"
START = 1_796_000_000


def count(events):
    done = subprocess.run([str(COUNT)], input="".join(json.dumps(e) + "\n" for e in events), capture_output=True, text=True, check=True)
    got = json.loads(done.stdout)
    return got["totals"].get("game", {"you": 0})["you"], got["reviews"].get("game", {"holds": [], "notes": []})


def event(ts, kind, tool="claude-code", **more):
    return {"ts": ts, "project": "game", "tool": tool, "kind": kind, **more}


def run(ts):
    return event(ts, "test_run", "cli", diff={"added": 0, "removed": 0, "bytes": 0, "files": 2})


def limited(events, runs):
    """The rule that would have to ship with it: after 3 runs in a row with nothing between them (no prompt, edit,
    commit or AI at work), more runs earn nothing. And a run never starts rule 8's count again: it has no size."""
    out, left = [], 3
    for e in sorted(events + [{**r, "diff": None} for r in runs], key=lambda e: e["ts"]):
        if e["kind"] != "test_run":
            left = 3
        elif left == 0:
            continue
        else:
            left -= 1
        out.append(e)
    return out


def day(r):
    """(events, runs, seconds truly worked, seconds of it Ember could only count wrongly)"""
    now, events, runs, you = START, [], [], 0
    for _ in range(r.randint(10, 25)):
        typing = r.randint(10, 50)
        now += typing
        you += typing
        events.append(event(now, "prompt", chars=typing * 3, words=max(3, typing // 2), generic=False))
        now += int(r.lognormvariate(4.5, 0.7))
        events.append(event(now, "agent_stop"))
        now += r.choice([0, 0, 0, 30, 90, 600])  # not there
        reading = int(r.lognormvariate(3.6, 0.7))
        now += reading
        you += reading
        for _ in range(r.choices([0, 1, 2, 4], [3, 4, 2, 1])[0]):
            runs.append(run(now))
            trying = int(r.lognormvariate(3.8, 0.7))
            now += trying
            you += trying
        if r.random() < 0.2:
            events.append(event(now, "commit", "git", diff={"added": 20, "removed": 2, "bytes": 500}))
    return events, runs, you


if __name__ == "__main__":
    seed = int(sys.argv[1]) if len(sys.argv) > 1 else 660_000
    off = {"without the hook": [], "with it": [], "with it and its limit": []}
    total = dict.fromkeys([*off, "true"], 0)
    for s in range(seed, seed + 60):
        events, runs, you = day(random.Random(s))
        for name, e in zip(off, (events, events + runs, limited(events, runs))):
            got = count(e)[0]
            off[name].append(abs(got - you) / you)
            total[name] += got
        total["true"] += you
    for name in off:
        print(f"{name:<22} off by {statistics.mean(off[name]):.0%} on average, {total[name] / total['true'] - 1:+.0%} in total")
