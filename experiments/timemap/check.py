#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""How right is the time map? Made-up projects where the time on each file is known.

    python3 experiments/timemap/check.py            # the table
    python3 experiments/timemap/check.py --demo DIR # one project to look at

Lines and minutes are drawn apart from each other on purpose: a hard bug takes an hour
and changes two lines. "Off" is the share of your time the map puts on the wrong file."""
import argparse
import collections
import json
import os
import random
import statistics
import subprocess
import tempfile
from pathlib import Path

import timemap

FILES = ["src/player.js", "src/enemy.js", "src/physics.js", "src/levels.js", "src/sound.js", "src/menu.js", "src/save.js",
         "src/particles.js", "style.css", "index.html", "README.md", "tests/physics.test.js"]
DOES = ["Fix jump", "Add dash", "Tune enemy speed", "New level", "Save the score", "Menu buttons", "Sound on hit", "Fix wall clip",
        "Double jump", "Boss fight", "Pause screen", "Particles on landing", "Smaller sprites", "Touch controls"]
START = 1_796_000_000


def project(root, every, seed, tasks=36):
    """`every`: how many tasks go into one commit. Returns the true seconds for each file."""
    r = random.Random(seed)
    repo = Path(root) / "game"
    repo.mkdir(parents=True)
    env = {**os.environ, "GIT_AUTHOR_NAME": "a", "GIT_AUTHOR_EMAIL": "a@a", "GIT_COMMITTER_NAME": "a", "GIT_COMMITTER_EMAIL": "a@a"}

    def git(*args, at=0):
        subprocess.run(["git", "-C", str(repo), "-c", "commit.gpgsign=false", *args], check=True, capture_output=True,
                       env={**env, "GIT_AUTHOR_DATE": f"{at} +0000", "GIT_COMMITTER_DATE": f"{at} +0000"})
    git("init", "-q")
    now, events, where, texts, n, subjects = START, [], [], collections.defaultdict(list), 0, []

    def event(**kind):
        events.append({"ts": now, "project": "game", "tool": "claude-code", **kind})
    for task in range(tasks):
        if task % 6 == 0:
            now += 50_000  # the next day
        main = r.choices(FILES, weights=[8, 6, 7, 5, 2, 3, 2, 3, 2, 1, 1, 2])[0]
        mix = {main: 1.0} if r.random() < 0.6 else {main: 0.7, r.choice([f for f in FILES if f != main]): 0.3}
        begin = now
        subjects.append(r.choice(DOES))
        for _ in range(max(1, int(r.lognormvariate(1.2, 0.7)))):
            now += r.randint(15, 60)
            event(kind="prompt", chars=90, words=r.randint(8, 25), generic=False)
            now += int(r.lognormvariate(4.2, 0.6))
            event(kind="agent_stop")
            now += r.randint(20, 110)
            event(kind="human_edit", diff={"added": r.randint(2, 20), "removed": r.randint(0, 5), "bytes": 300})
        for f in mix:
            lines = texts[f]
            for _ in range(min(len(lines), int(r.lognormvariate(1.5, 1)))):  # some of what was there is rewritten
                lines.pop(r.randrange(len(lines)))
            at = r.randint(0, len(lines))
            for _ in range(int(r.lognormvariate(3, 1)) + 1):
                n += 1
                lines.insert(at, f"const v{n} = step({r.randint(1, 99)}, {r.randint(1, 9)})")
            path = repo / f
            path.parent.mkdir(exist_ok=True)
            path.write_text("\n".join(lines) + "\n")
        now += 20
        if (task + 1) % every == 0 or task == tasks - 1:
            git("add", "-A")
            git("commit", "-qm", ", ".join(dict.fromkeys(subjects)), at=now)
            subjects = []
            event(kind="commit")
            events[-1]["tool"] = "git"
        where.append((begin, now, mix))
    ledger = Path(root) / "ledger.jsonl"
    ledger.write_text("".join(json.dumps(e) + "\n" for e in events))
    true = collections.Counter()
    for a in timemap.count(ledger)["actions"]:
        for begin, end, mix in where:
            if begin <= a["ts"] <= end:
                for f, part in mix.items():
                    true[f] += a["earned"] * part
                break
    return repo, ledger, true


def off(got, true):
    total = sum(true.values())
    return sum(abs(got.get(f, 0) - true.get(f, 0)) for f in set(got) | set(true)) / 2 / total


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("--demo")
    ap.add_argument("--seed", type=int, default=4100)
    a = ap.parse_args()
    if a.demo:
        repo, ledger, _ = project(a.demo, 1, a.seed)
        print(repo, ledger)
        raise SystemExit
    for every, name in ((1, "a commit for each task"), (3, "a commit every 3 tasks"), (6, "one commit a day")):
        bad, first, flat = [], 0, []
        for seed in range(a.seed, a.seed + 10):
            with tempfile.TemporaryDirectory() as root:
                repo, ledger, true = project(root, every, seed)
                got = timemap.analyse(repo, ledger)
                assert abs(sum(got["files"].values()) + got["loose"] - got["total"]) < 2, "time was made or lost"
                bad.append(off(got["files"], true))
                first += got["files"].most_common(1)[0][0] == true.most_common(1)[0][0]
                # What you'd guess from git alone: every line took the same time.
                lines = collections.Counter()
                for c in got["log"]:
                    for f, (added, _) in c["files"].items():
                        lines[f] += added
                scale = sum(true.values()) / sum(lines.values())
                flat.append(off({f: n * scale for f, n in lines.items()}, true))
        print(f"{name:<24} off {statistics.mean(bad):>4.0%}   top file right {first}/10   (line counts alone: off {statistics.mean(flat):.0%})")
