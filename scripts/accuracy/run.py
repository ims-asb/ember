#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""How close does Ember get to the truth? See README.md beside this file.

    python3 scripts/accuracy/run.py                      # v0.1.1 against this folder
    python3 scripts/accuracy/run.py --versions v0.1.1 main .
    python3 scripts/accuracy/run.py --check              # fail if results.md is out of date
    python3 scripts/accuracy/run.py --messy              # the same sessions on messy days, only printed
    python3 scripts/accuracy/run.py --messier            # and on messier ones: split screens, shorts, phones
    python3 scripts/accuracy/run.py --chaos              # and on the worst: two screens, new window every few seconds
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

import chaos
import desk
import mess
import messier
import sessions

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent
CACHE = REPO / "target" / "accuracy"
MIXED = 60  # mixed sessions, shared out over the tools
MESSY = 180  # messy ones
MESSY_TOOLS = ["claude-code", "codex", "copilot"]

# The only changes made to Ember, in a copy that is thrown away: it takes
# the time from the session instead of the clock, and prints whole seconds.
SECONDS = 'if std::env::var_os("EMBER_BENCH_NOW").is_some() {\n        return '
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
EXPLAIN = {
    "pub(crate) fn clock(local: i64) -> String {\n": f"    {SECONDS}format!(\"@{{local}}\");\n    }}\n",
    "fn short(secs: i64) -> String {\n": f"    {SECONDS}format!(\"{{secs}}s\");\n    }}\n",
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
    path = src / "crates/ember/src/explain.rs"
    text = path.read_text(encoding="utf-8")
    for old, new in EXPLAIN.items():
        assert text.count(old) == 1, f"{version}: explain.rs changed; update EXPLAIN"
        text = text.replace(old, old + new)
    path.write_text(text, encoding="utf-8")
    if (src / desk.FILE).exists():
        for path, patches in desk.PATCHES.items():
            text = (src / path).read_text(encoding="utf-8")
            for old, new in patches.items():
                if ("app_under_mouse" in old or "let own = " in old) and old not in text:
                    continue  # older versions don't look at that
                assert text.count(old) == 1, f"{version}: {path} changed; update desk.py"
                text = text.replace(old, old + new)
            (src / path).write_text(text, encoding="utf-8")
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
    settings = json.loads(settings.read_text(encoding="utf-8"))
    hooks = settings.get("ember" if tool == "antigravity" else "hooks", {})
    return {name for name, entries in hooks.items() if f"hook {tool}" in json.dumps(entries)}


SETTINGS = {
    "claude-code": ".claude/settings.json",
    "cursor": ".cursor/hooks.json",
    "antigravity": ".gemini/config/hooks.json",
    "copilot": ".copilot/hooks/ember.json",
    "gemini": ".gemini/settings.json",
    "qwen": ".qwen/settings.json",
}


def play(ember, session, tool, seed, messy=None, seconds=False, mess=mess):
    """Play one session through the real `ember` and read its report."""
    root = Path(tempfile.mkdtemp(prefix="ember-accuracy-"))
    programs, watch, plugin = {}, None, None
    try:
        home = root / "home"
        (home / ".claude").mkdir(parents=True)
        (home / ".claude.json").write_text('{"lastReleaseNotesSeen":"2.1.357"}')
        day = sessions.Day(root, home, seed)
        session(day, tool)
        if messy is not None:
            mess.make(day, messy)
        keep = {k: os.environ[k] for k in ("PATH", "SYSTEMROOT", "TEMP", "TMP") if k in os.environ}
        env = {**keep, "HOME": str(home), "USERPROFILE": str(home), "TZ": "UTC"}

        def run(t, *args, stdin="", cwd=root):
            done = subprocess.run([str(ember), *args], input=stdin, text=True, capture_output=True, cwd=cwd,
                                  env={**env, "EMBER_BENCH_NOW": str(t)}, encoding="utf-8")
            assert done.returncode == 0, f"ember {args}: {done.stderr}"
            return done.stdout

        # One running program per AI session, named like the real one, that runs the
        # hooks. Ember looks up which program that is, and whether it still runs.
        def start(tool):
            path = root / "bin" / {"claude-code": "claude"}.get(tool, tool)
            path.parent.mkdir(exist_ok=True)
            shutil.copy(HERE / "agent.py", path)
            return subprocess.Popen([sys.executable, str(path)], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                    text=True, encoding="utf-8", cwd=root, env=env)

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

        if any(s[0] == "plugin" for _, s in steps):
            shutil.copy(home / ".config" / str(setup) / "plugins" / "ember.js", root / "ember.mjs")
            plugin = subprocess.Popen(["node", str(HERE / "plugin.mjs"), str(root / "ember.mjs")], cwd=root, env=env,
                                      stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, encoding="utf-8")
        # Versions that look at the keyboard and mouse do so once you were told.
        if "activity" in run(sessions.START, "auto"):
            run(sessions.START, "auto", "on", "activity")
            # They look at files on the real clock, and nobody changes any here.
            for part in ("hand-coding", "hand-edits"):
                if part in run(sessions.START, "auto"):
                    run(sessions.START, "auto", "off", part)
            watch = desk.Desk(ember, day, root, env)
        for t, step in steps:
            if watch:
                watch.until(t)
            if step[0] == "ember":
                run(t, *step[1])
            elif step[0] == "plugin":
                plugin.stdin.write(json.dumps([t, step[:-1]]) + "\n")
                plugin.stdin.flush()
                assert plugin.stdout.readline() == "done\n", "the plugin failed"
            elif step[0] == "hook":
                chat = step[1].get("transcript_path")
                if chat:
                    # The tool has just written to it.
                    Path(chat).parent.mkdir(parents=True, exist_ok=True)
                    Path(chat).touch()
                    os.utime(chat, (t, t))
                if (step[1].get("hook_event_name") or step[1]["hookEventName"]) in listens:
                    agent = programs.get(step[2]) or programs.setdefault(step[2], start(setup))
                    ask = [t, [str(ember), "hook", setup], json.dumps(step[1])]
                    agent.stdin.write(json.dumps(ask) + "\n")
                    agent.stdin.flush()
                    failed = json.loads(agent.stdout.readline())
                    assert not failed, f"ember hook {setup}: {failed}"
            elif step[0] == "killed":
                programs[step[1]].kill()
                programs[step[1]].wait()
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
            if watch and step[0] != "ember":
                watch.start(t)
        end = max(day.now, *(b for _, b in day.agent_spans)) + 60
        if watch:
            watch.until(end)
            watch.stop()
        report = run(end, "report")
        row = re.search(r"^game\s+(\d+)s\s+\d+s\s+(\d+)s\s+(\d+)\s*$", report, re.M)
        got = (int(row[1]), int(row[2])) if row else (0, 0)
        # Which seconds it counted as yours, to see how many really were.
        why = run(end, "explain", "--all")
        lines = re.findall(r"^  @(\d+)\s+game\s+\S+\s+\S+\s+(\d+)s(?: of \d+s)?  ", why, re.M)
        counted = {t for at, secs in lines for t in range(int(at) - int(secs), int(at))}
        assert len(counted) == got[0], f"explain says {len(counted)} s, report {got[0]} s"
        if seconds:
            return day, got, counted
        return day.truth(), (*got, len(counted - day.present()))
    finally:
        for program in [*programs.values(), plugin, watch and watch.watcher]:
            if program:
                program.kill()
                program.wait()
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
                    away = results[v, name, tool][1][2] if i == 0 else 0
                    wrong = f", {minutes(away)} of it while you were away" if away else ""
                    row.append(f"{minutes(got)} ({off(got, true)}{wrong})")
                rows.append(row)
        out.append(table(["Situation", "Tool", "True", *(label[v] for v in versions)], rows))
    out.append(f"## {MIXED} mixed sessions\n")
    out.append("Average miss: how far a session's number is from the truth, as a share of the truth, "
               "whichever way it is off. Total: all sessions added up, against the truth. "
               "Counted while you were away: how much of what it counted was wrong.\n")
    for title, i in (("Your time", 0), ("AI alone", 1)):
        rows = []
        for tool in [*sessions.MIXED_TOOLS, "all"]:
            for v in versions:
                picked = [r for k, r in results.items() if k[0] == v and k[1] == "mixed" and tool in (k[2], "all")]
                misses = [abs(got[i] - true[i]) / true[i] for true, got in picked if true[i]]
                total = off(sum(got[i] for _, got in picked), sum(true[i] for true, _ in picked))
                row = [tool, label[v], f"{statistics.mean(misses) * 100:.0f}%", f"{max(misses) * 100:.0f}%", total]
                if i == 0:
                    away, all_of_it = (sum(got[n] for _, got in picked) for n in (2, 0))
                    row.append(f"{away / all_of_it * 100:.0f}%")
                rows.append(row)
        out.append(f"**{title}**\n")
        head = ["Tool", "Version", "Average miss", "Worst session", "Total"]
        out.append(table(head + ["Counted while you were away"] * (i == 0), rows))
    return "\n".join(out)


def measure_messy(versions, seed, mess=mess):
    """The mixed sessions again, with a messy person (mess.py, messier.py or chaos.py) in front of the screen."""
    embers = {v: build(v) for v in versions}
    jobs = {}
    with concurrent.futures.ThreadPoolExecutor(os.cpu_count()) as pool:
        for v, ember in embers.items():
            jobs[v] = [pool.submit(play, ember, sessions.mixed, MESSY_TOOLS[n % len(MESSY_TOOLS)], seed + n, seed + n, mess=mess)
                       for n in range(MESSY)]
    rows = []
    for v in versions:
        results = [j.result() for j in jobs[v]]
        miss = [[abs(got[i] - true[i]) / true[i] for true, got in results if true[i]] for i in (0, 1)]
        true, count, away = (sum(x) for x in zip(*((t[0], g[0], g[2]) for t, g in results)))
        rows.append(["this version" if v == "." else v, f"{statistics.mean(miss[0]) * 100:.0f}%",
                     f"{max(miss[0]) * 100:.0f}%", off(count, true), f"{(1 - (count - away) / true) * 100:.0f}%",
                     f"{away / count * 100:.0f}%", f"{statistics.mean(miss[1]) * 100:.0f}%"])
    return table(["Version", "Your time, average miss", "Worst session", "Total", "Your real time it missed",
                  "Share of its count that wasn't your time", "AI alone, average miss"], rows)


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--versions", nargs="+", default=["v0.1.1", "."],
                    help='git tags, branches or commits; "." is this folder as it is now')
    ap.add_argument("--check", action="store_true", help="compare with results.md instead of writing it")
    ap.add_argument("--messy", nargs="?", type=int, const=1000, metavar="SEED",
                    help="print the result for messy days instead; another number gives other days")
    ap.add_argument("--messier", nargs="?", type=int, const=1000, metavar="SEED",
                    help="the same with split screens, shorts, phones and more")
    ap.add_argument("--chaos", nargs="?", type=int, const=1000, metavar="SEED",
                    help="the same with a new window every 5 to 10 seconds, two screens and games")
    args = ap.parse_args()
    if args.chaos is not None:
        print(measure_messy(args.versions, args.chaos, chaos))
        return
    if args.messier is not None:
        print(measure_messy(args.versions, args.messier, messier))
        return
    if args.messy is not None:
        print(measure_messy(args.versions, args.messy))
        return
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
