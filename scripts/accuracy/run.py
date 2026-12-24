#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""How close does Ember get to the truth? See README.md beside this file.

    python3 scripts/accuracy/run.py                      # v0.1.1 against this folder
    python3 scripts/accuracy/run.py --versions v0.1.1 main .
    python3 scripts/accuracy/run.py --check              # fail if results.md is out of date
"""
import argparse
import concurrent.futures
import json
import os
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
from pathlib import Path

import sessions

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent
CACHE = REPO / "target" / "accuracy"
MIXED = 60  # mixed sessions, shared out over the tools

# The only two changes made to Ember, in a copy that is thrown away: it takes
# the time from the session instead of the clock, and prints whole seconds.
PATCHES = {
    "crates/ember/src/store.rs": (
        "pub fn now() -> i64 {\n",
        "pub fn now() -> i64 {\n    if let Some(t) = std::env::var(\"EMBER_BENCH_NOW\").ok().and_then(|t| t.parse().ok()) "
        "{\n        return t;\n    }\n"),
    "crates/ember/src/cli.rs": (
        "pub fn duration(secs: i64) -> String {\n",
        "pub fn duration(secs: i64) -> String {\n    if std::env::var_os(\"EMBER_BENCH_NOW\").is_some() {\n"
        "        return format!(\"{secs}s\");\n    }\n"),
}


def build(version):
    """Build Ember as it is in `version` (a git ref, or "." for this folder)."""
    name = "this-folder" if version == "." else re.sub(r"[^\w.-]", "-", version)
    src = CACHE / name / "src"
    shutil.rmtree(src, ignore_errors=True)
    src.mkdir(parents=True)
    if version == ".":
        files = subprocess.run(["git", "ls-files", "-co", "--exclude-standard", "-z"], cwd=REPO, check=True,
                               capture_output=True).stdout.decode().split("\0")
        for f in filter(None, files):
            if (REPO / f).is_file():
                (src / f).parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(REPO / f, src / f)
    else:
        tar = subprocess.run(["git", "archive", version], cwd=REPO, check=True, capture_output=True).stdout
        subprocess.run(["tar", "x", "-C", str(src)], input=tar, check=True)
    for path, (old, new) in PATCHES.items():
        text = (src / path).read_text(encoding="utf-8")
        assert text.count(old) == 1, f"{version}: {path} changed; update PATCHES"
        (src / path).write_text(text.replace(old, new), encoding="utf-8")
    env = {**os.environ, "CARGO_TARGET_DIR": str(CACHE / name / "target")}
    # The copy's file times don't say what changed, so Ember itself is rebuilt.
    subprocess.run(["cargo", "clean", "-q", "-p", "ember", "-p", "ember-core"], cwd=src, env=env, check=True)
    subprocess.run(["cargo", "build", "-q", "--locked", "-p", "ember"], cwd=src, env=env, check=True)
    exe = "ember.exe" if os.name == "nt" else "ember"
    return CACHE / name / "target" / "debug" / exe


def hooked(settings, tool):
    """The hook names `ember setup` really asked this tool for."""
    if not settings.exists():
        return set()
    hooks = json.loads(settings.read_text(encoding="utf-8")).get("hooks", {})
    return {name for name, entries in hooks.items() if f"hook {tool}" in json.dumps(entries)}


SETTINGS = {
    "claude-code": ".claude/settings.json",
    "copilot": ".copilot/hooks/ember.json",
    "gemini": ".gemini/settings.json",
    "qwen": ".qwen/settings.json",
}


def play(ember, session, tool, seed):
    """Play one session through the real `ember` and read its report."""
    root = Path(tempfile.mkdtemp(prefix="ember-accuracy-"))
    try:
        home = root / "home"
        (home / ".claude").mkdir(parents=True)
        (home / ".claude.json").write_text('{"lastReleaseNotesSeen":"2.1.357"}')
        day = sessions.Day(root, home, seed)
        session(day, tool)
        keep = {k: os.environ[k] for k in ("PATH", "SYSTEMROOT", "TEMP", "TMP") if k in os.environ}
        env = {**keep, "HOME": str(home), "USERPROFILE": str(home), "TZ": "UTC"}

        def run(t, *args, stdin="", cwd=root):
            done = subprocess.run([str(ember), *args], input=stdin, text=True, capture_output=True, cwd=cwd,
                                  env={**env, "EMBER_BENCH_NOW": str(t)}, encoding="utf-8")
            assert done.returncode == 0, f"ember {args}: {done.stderr}"
            return done.stdout

        setup = day.agents[0].tool.setup
        if setup:
            run(sessions.START, "setup", setup, "--write")
        listens = hooked(home / SETTINGS[setup], setup) if setup in SETTINGS else set()
        (root / "game").mkdir(exist_ok=True)

        steps, cline = [], {}
        for t, _, agent, what, args in sorted(day.events, key=lambda e: e[:2]):
            if agent is None:
                extra = ["--secs", str(args["secs"])] if "secs" in args else []
                steps.append((t, ("ember", ["event", what, "--project", "game", *extra])))
                continue
            for step in getattr(agent.tool, what)(t, *args):
                steps.append((t, (*step, agent.tool)))

        plugin = home / ".config" / str(setup) / "plugins" / "ember.js"
        if any(s[0] == "plugin" for _, s in steps):
            shutil.copy(plugin, root / "ember.mjs")
            (root / "steps.json").write_text(json.dumps([[t, s if s[0] == "ember" else s[:-1]] for t, s in steps]))
            subprocess.run(["node", str(HERE / "plugin.mjs"), str(root / "ember.mjs"), str(root / "steps.json"),
                            str(ember)], cwd=root, env=env, check=True)
        else:
            for t, step in steps:
                if step[0] == "ember":
                    run(t, *step[1])
                elif step[0] == "hook":
                    if step[1]["hook_event_name"] in listens:
                        run(t, "hook", setup, stdin=json.dumps(step[1]))
                else:
                    log = step[2].log
                    log.parent.mkdir(parents=True, exist_ok=True)
                    if step[2].name == "cline":
                        meta, about = step[2].meta
                        meta.write_text(json.dumps(about))
                        cline.setdefault(log, []).append(step[1])
                        log.write_text(json.dumps({"version": 1, "agent": "lead", "messages": cline[log]}))
                    else:
                        with open(log, "a", encoding="utf-8") as f:
                            f.write(json.dumps(step[1], separators=(",", ":")) + "\n")
        end = max(day.now, *(b for _, b in day.agent_spans)) + 60
        report = run(end, "report")
        row = re.search(r"^game\s+(\d+)s\s+\d+s\s+(\d+)s\s+(\d+)\s*$", report, re.M)
        got = (int(row[1]), int(row[2])) if row else (0, 0)
        return day.truth(), got
    finally:
        shutil.rmtree(root, ignore_errors=True)


def minutes(secs):
    return f"{secs / 60:.1f}"


def off(got, true):
    return f"{(got - true) / true * 100:+.0f}%" if true else "-"


def table(head, rows):
    return "\n".join("| " + " | ".join(r) + " |" for r in [head, ["---"] * len(head), *rows]) + "\n"


def measure(versions):
    embers = {v: build(v) for v in versions}
    jobs = {}
    with concurrent.futures.ThreadPoolExecutor(os.cpu_count()) as pool:
        for v, ember in embers.items():
            for name, session, names in sessions.CASES:
                for tool in names:
                    jobs[v, name, tool] = pool.submit(play, ember, session, tool, 1)
            for n in range(MIXED):
                tool = sessions.MIXED_TOOLS[n % len(sessions.MIXED_TOOLS)]
                jobs[v, "mixed", tool, n] = pool.submit(play, ember, sessions.mixed, tool, 1000 + n)
    return {k: j.result() for k, j in jobs.items()}


def write_up(versions, results):
    label = {v: "this version" if v == "." else v for v in versions}
    out = ["<!-- Made by scripts/accuracy/run.py. Don't edit by hand. -->\n# Accuracy results\n",
           "How to read and rerun this: [README.md](README.md). Minutes, except the last tables.\n"]
    for title, i in (("Your time", 0), ("AI alone", 1)):
        out.append(f"## {title}, one situation at a time\n")
        rows = []
        for name, _, names in sessions.CASES:
            for tool in names:
                true = results[versions[0], name, tool][0][i]
                row = [name, tool, minutes(true)]
                for v in versions:
                    got = results[v, name, tool][1][i]
                    row.append(f"{minutes(got)} ({off(got, true)})")
                rows.append(row)
        out.append(table(["Situation", "Tool", "True", *(label[v] for v in versions)], rows))
    out.append(f"## {MIXED} mixed sessions\n")
    out.append("Average miss: how far a session's number is from the truth, as a share of the truth, "
               "whichever way it is off. Total: all sessions added up, against the truth.\n")
    for title, i in (("Your time", 0), ("AI alone", 1)):
        rows = []
        for tool in [*sessions.MIXED_TOOLS, "all"]:
            for v in versions:
                picked = [r for k, r in results.items() if k[0] == v and k[1] == "mixed" and tool in (k[2], "all")]
                misses = [abs(got[i] - true[i]) / true[i] for true, got in picked if true[i]]
                total = off(sum(got[i] for _, got in picked), sum(true[i] for true, _ in picked))
                rows.append([tool, label[v], f"{statistics.mean(misses) * 100:.0f}%", f"{max(misses) * 100:.0f}%", total])
        out.append(f"**{title}**\n")
        out.append(table(["Tool", "Version", "Average miss", "Worst session", "Total"], rows))
    return "\n".join(out)


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--versions", nargs="+", default=["v0.1.1", "."],
                    help='git tags, branches or commits; "." is this folder as it is now')
    ap.add_argument("--check", action="store_true", help="compare with results.md instead of writing it")
    args = ap.parse_args()
    text = write_up(args.versions, measure(args.versions))
    saved = HERE / "results.md"
    if args.check:
        if saved.read_text(encoding="utf-8") != text:
            print(text)
            sys.exit("results.md is out of date: run scripts/accuracy/run.py and commit it")
        print("results.md matches")
    else:
        saved.write_text(text, encoding="utf-8")
        print(text)


if __name__ == "__main__":
    main()
