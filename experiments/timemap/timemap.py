#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Which files and lines your hours went into: `git blame`, but with time.

    python3 experiments/timemap/timemap.py REPO [--ledger FILE] [--project NAME] [--html OUT] [--blame FILE]

Ember knows when you worked. Git knows what each commit changed. The time you
earned between two commits is shared out over the lines the second one added, and
`git blame` says which of those lines are still there. It only reads, sends
nothing, and never changes a total: it splits time Ember already counted.
"""
import argparse
import bisect
import collections
import html
import json
import re
import signal
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
COUNT = HERE.parent / "count" / "target" / "release" / "count"
# Files a tool writes: they would swallow the time of every commit they are in.
GENERATED = re.compile(r"(^|/)(package-lock\.json|yarn\.lock|pnpm-lock\.yaml|Cargo\.lock|poetry\.lock|go\.sum|.*\.min\.(js|css)|"
                       r"(node_modules|dist|build|target|vendor)/.*)$|\.(svg|lock|snap|map)$")
# Past this many lines in one file, more lines don't mean more of your time.
ENOUGH = 300


def git(repo, *args):
    return subprocess.run(["git", "-C", str(repo), *args], check=True, capture_output=True).stdout.decode("utf-8", "replace")


def count(ledger):
    done = subprocess.run([str(COUNT)], stdin=open(ledger), capture_output=True, text=True, check=True)
    return json.loads(done.stdout)


def commits(repo):
    """Every commit, oldest first: hash, time, subject and the lines it added to each file."""
    out = git(repo, "-c", "core.quotePath=false", "log", "--reverse", "--no-merges", "--no-renames",
              "--format=%x01%H%x02%ct%x02%s", "--numstat")
    for block in out.split("\x01")[1:]:
        head, _, rest = block.partition("\n")
        sha, ts, subject = head.split("\x02")
        files = {}
        for line in rest.splitlines():
            parts = line.split("\t")
            if len(parts) == 3 and parts[0] != "-" and not GENERATED.search(parts[2]):
                files[parts[2]] = (int(parts[0]), int(parts[1]))
        yield {"sha": sha, "ts": int(ts), "subject": subject, "files": files}


def share(repo, actions, slack=60):
    """Seconds for each commit, and for each file in it. What no commit claims stays apart."""
    log = sorted(commits(repo), key=lambda c: c["ts"])
    times = [c["ts"] for c in log]
    for c in log:
        c["secs"] = 0
    loose = 0
    for a in actions:
        # A hook logs the commit a moment after git stamps it.
        i = bisect.bisect_left(times, a["ts"] - (slack if a["action"] == "commit" else 0))
        if i == len(log):
            loose += a["earned"]
        else:
            log[i]["secs"] += a["earned"]
    for c in log:
        weight = {f: min(added + removed / 4, ENOUGH) for f, (added, removed) in c["files"].items()}
        whole = sum(weight.values())
        c["share"] = {f: c["secs"] * w / whole for f, w in weight.items()} if whole else {}
        if not whole:
            loose += c["secs"]
    return log, loose


def lines_now(repo, log):
    """For each file that is still there: [(seconds, commit, text)] for its lines."""
    by_sha = {c["sha"]: c for c in log}
    files = [f for f in git(repo, "-c", "core.quotePath=false", "ls-files").splitlines() if not GENERATED.search(f)]
    touched = {f for c in log for f in c["share"] if c["share"][f] > 0}
    out = {}
    for f in files:
        if f not in touched:
            continue
        rows, sha = [], None
        for line in git(repo, "blame", "--line-porcelain", "HEAD", "--", f).splitlines():
            if re.match(r"^[0-9a-f]{40} \d+ \d+", line):
                sha = line[:40]
            elif line.startswith("\t"):
                c = by_sha.get(sha)
                added = c["files"].get(f, (0, 0))[0] if c else 0
                rows.append((c["share"].get(f, 0) / added if added else 0, c, line[1:]))
        out[f] = rows
    return out


def analyse(repo, ledger, project=None):
    got = count(ledger)
    project = project or Path(repo).resolve().name
    actions = [a for a in got["actions"] if a["project"] == project and a["earned"] > 0]
    log, loose = share(repo, actions)
    now = lines_now(repo, log)
    files = collections.Counter()
    for c in log:
        for f, s in c["share"].items():
            files[f] += s
    kept = {f: sum(r[0] for r in rows) for f, rows in now.items()}
    return {"project": project, "total": sum(a["earned"] for a in actions), "loose": loose, "files": files,
            "kept": kept, "log": log, "lines": now}


def dur(s):
    s = int(s)
    return f"{s // 3600}h {s % 3600 // 60:02}m" if s >= 3600 else f"{s // 60}m" if s >= 60 else f"{s}s"


def text(d):
    total = max(1, d["total"])
    print(f"{d['project']}: {dur(d['total'])} of your time\n")
    print(f"{'file':<34}{'time':>9}{'share':>7}   still in the code")
    for f, s in d["files"].most_common(15):
        kept = min(1, d["kept"].get(f, 0) / s) if s else 0
        print(f"{f[-33:]:<34}{dur(s):>9}{s / total:>6.0%}   {'gone' if f not in d['kept'] else f'{kept:.0%}'}")
    kept = sum(d["kept"].values())
    print(f"\n{dur(kept)} went into lines that are still there, "
          f"{dur(sum(d['files'].values()) - kept)} into lines you later rewrote or deleted.")
    if d["loose"] >= 60:
        print(f"{dur(d['loose'])} isn't in any commit yet.")


def blame(d, name):
    rows = d["lines"].get(name) or sys.exit(f"no tracked lines in {name}")
    last = None
    for i, (secs, c, line) in enumerate(rows, 1):
        new = c is not last
        mark = f"{dur(c['share'].get(name, 0)):>7}  {c['subject'][:30]:<30}" if c and new else " " * 39
        last = c
        print(f"{mark} {i:>4}  {line}")


def page(d, out):
    """One page: a box for each file (size = your time, paler = more of it was thrown away), and its lines."""
    top = [(f, s) for f, s in d["files"].most_common(40) if s >= 30]
    rows = {f: [[round(s, 1), (c or {}).get("subject", ""), line] for s, c, line in d["lines"].get(f, [])][:1500] for f, _ in top}
    data = {"files": [{"name": f, "secs": round(s), "kept": round(min(1, d["kept"].get(f, 0) / s), 3) if s else 0} for f, s in top],
            "lines": rows, "project": d["project"], "total": d["total"],
            "kept": round(sum(d["kept"].values())), "loose": d["loose"]}
    blob = json.dumps(data).replace("<", "\\u003c")
    Path(out).write_text((HERE / "page.html").read_text().replace("__NAME__", html.escape(d["project"])).replace("__DATA__", blob))
    print(f"wrote {out}")


if __name__ == "__main__":
    signal.signal(signal.SIGPIPE, signal.SIG_DFL)  # so `| head` works
    ap = argparse.ArgumentParser()
    ap.add_argument("repo")
    ap.add_argument("--ledger", default=Path.home() / ".ember" / "ledger.jsonl")
    ap.add_argument("--project")
    ap.add_argument("--html")
    ap.add_argument("--blame", metavar="FILE")
    a = ap.parse_args()
    d = analyse(a.repo, a.ledger, a.project)
    if a.blame:
        blame(d, a.blame)
    else:
        text(d)
    if a.html:
        page(d, a.html)
