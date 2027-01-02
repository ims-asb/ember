#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""How accurate is Ember with the real AI tools?

    python3 scripts/real-lab/run.py                              # every tool and scene
    python3 scripts/real-lab/run.py claude-code codex --scenes chat killed
    python3 scripts/real-lab/run.py --again FOLDER               # read the same sittings with the Ember built now

Each sitting starts a real tool in a real window on an invisible screen, in a throwaway
home folder, with the fake model in `model.py`. Real keys are typed. Afterwards
`ember report` is compared with what really happened. See README.md.
"""
import argparse
import concurrent.futures
import datetime
import importlib.util
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
import traceback
from pathlib import Path

import model
import scenes
import screen
import tools

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent
sys.path.insert(0, str(HERE.parent / "accuracy"))
spec = importlib.util.spec_from_file_location("accuracy", HERE.parent / "accuracy" / "run.py")
accuracy = importlib.util.module_from_spec(spec)
spec.loader.exec_module(accuracy)


PROGRAMS = (".codex/packages", ".codex/.tmp", ".cache/copilot", ".config/opencode/node_modules", ".config/kilo/node_modules", ".npm",
            ".hermes/bin")


class Sitting:
    """One tool, one scene, one home folder."""

    def __init__(self, tool, scene, folder, seed, ember, ssh):
        self.folder, self.scene, self.ember, self.ssh = folder, scene, ember, ssh
        home, project = folder / "home", folder / "game"
        home.mkdir(parents=True)
        project.mkdir()
        env = {k: os.environ[k] for k in ("PATH", "LANG") if k in os.environ}
        env.update(HOME=str(home), XDG_CONFIG_HOME=str(home / ".config"), XDG_DATA_HOME=str(home / ".local" / "share"),
                   XDG_CACHE_HOME=str(home / ".cache"), XDG_STATE_HOME=str(home / ".local" / "state"),
                   NO_PROXY="127.0.0.1,localhost", LANG="C.UTF-8", TERM="xterm-256color", TZ=timezone(scene))
        subprocess.run(["git", "init", "-q"], cwd=project, env=env, check=True)
        self.model = model.Model(folder / "model.jsonl")
        self.tool = tools.ALL[tool](home, project, self.model.url)
        env.update(self.tool.env)
        self.home, self.project = home, project
        self.screen = screen.Screen(seed, folder / "screen", env)
        self.env = self.screen.env
        # What someone who installs Ember does: connect the tool, and read what else it counts.
        if self.tool.setup:
            self.run("setup", self.tool.setup, "--write")
        self.run("auto", "on", "activity")
        self.windows = []

    def run(self, *args, ember=None, home=None, **more):
        env = {**self.env, **more, **({"HOME": str(home)} if home else {})}
        if self.ssh:
            env.pop("DISPLAY")
            env["SSH_CONNECTION"] = "192.0.2.1 50000 192.0.2.2 22"
        done = subprocess.run([str(ember or self.ember), *args], env=env, cwd=self.folder, text=True, capture_output=True)
        if done.returncode:
            raise RuntimeError(f"ember {args}: {done.stderr}")
        return done.stdout

    def open(self, name):
        far = ["env", "-u", "DISPLAY", "SSH_CONNECTION=192.0.2.1 50000 192.0.2.2 22"] if self.ssh else []
        window = screen.Window(self.screen, name, [*far, *self.tool.command], self.project)
        self.windows.append(window)
        window.front()
        for pattern, keys in self.tool.dialogs:
            if not window.wait(f"{pattern}|{self.tool.ready}", 180):
                raise RuntimeError(f"{self.tool.name} didn't start:\n{window.text()}")
            if re.search(pattern, window.text()):
                time.sleep(1)
                self.screen.key(*keys)
        if not window.wait(self.tool.ready, 180):
            raise RuntimeError(f"{self.tool.name} didn't start:\n{window.text()}")
        time.sleep(3)
        for pattern, keys in self.tool.dialogs:  # some come up late
            if re.search(pattern, window.text()):
                self.screen.key(*keys)
                time.sleep(2)
        self.tool.keep_warm()
        return window

    def log(self):
        return [json.loads(line) for line in (self.folder / "model.jsonl").read_text().splitlines()]

    def wait_for(self, fits, secs, what):
        end = time.time() + secs
        while time.time() < end:
            if any(fits(e) for e in self.log()):
                return
            time.sleep(0.5)
        raise RuntimeError(f"never saw {what}. The windows:\n" + "\n====\n".join(w.text() for w in self.windows))

    def play(self):
        """Play the scene and write down what happened. Returns the folder's `truth.json`."""
        me = scenes.Person(self)
        try:
            scenes.ALL[self.scene](me)
            # The person looks at `ember report` a little later. The background process has done its round by then.
            time.sleep(75 if not self.ssh else 5)
            (self.folder / "truth.json").write_text(json.dumps(
                {"tool": self.tool.name, "scene": self.scene, "ssh": self.ssh, "end": time.time(), "tz": self.env["TZ"],
                 "you": me.you, "stops": me.stops, "env": self.tool.env}))
        finally:
            for w in self.windows:
                (self.folder / f"last-{w.name}.txt").write_text(w.text())
            self.stop()

    def stop(self):
        for w in self.windows:
            w.kill()
        lock = self.home / ".ember" / "activity-watch.lock"
        for proc in Path("/proc").glob("[0-9]*"):
            # What was started from this sitting's own home folder, and nothing else: Ember's
            # background process, and the servers that Codex and Cline leave running.
            try:
                if f"HOME={self.home}\0".encode() in (proc / "environ").read_bytes():
                    os.kill(int(proc.name), signal.SIGTERM)
            except OSError:
                pass
        lock.unlink(missing_ok=True)
        self.screen.stop()
        self.model.shutdown()
        # Copies of themselves that the tools put in every new home. 120 of those filled a disk.
        for copy in PROGRAMS:
            shutil.rmtree(self.home / copy, ignore_errors=True)


def timezone(scene):
    """UTC, or for "midnight" a zone where the date changes 3 to 4 minutes from now."""
    if scene != "midnight":
        return "UTC"
    now = datetime.datetime.now(datetime.timezone.utc)
    left = (24 * 60 - (now.hour * 60 + now.minute) - 4) % (24 * 60)
    # POSIX counts west of Greenwich as plus, so this is `left` minutes ahead of UTC.
    ahead = left if left <= 12 * 60 else left - 24 * 60
    return f"LAB{'-' if ahead >= 0 else '+'}{abs(ahead) // 60}:{abs(ahead) % 60:02d}"


# ---- The truth --------------------------------------------------------------

def ai_spans(log, stops, tool_ends):
    """When the AI was working, from what the fake model saw.

    From each request to its answer, plus the commands it ran in between. Not: the wait
    for a question or a yes, a build left in the background, requests nobody waits for.
    """
    spans, open_at, told, wakes = [], {}, set(), {}
    asks = {}
    log = sorted(log, key=lambda e: e["t"])
    for e in log:
        plan = e.get("plan")
        if e["ev"] not in ("think", "sent", "cut"):
            continue
        key = plan
        if e["ev"] == "think":
            if key in asks:
                at, kind, secs = asks.pop(key)
                if kind in ("shell", "agent"):
                    spans.append((at, e["t"]))
                elif kind == "permit":
                    spans.append((max(at, e["t"] - secs), e["t"]))
            open_at[key] = e["t"]
        elif key in open_at:
            start = open_at.pop(key)
            spans.append((start, e["t"]))
            if e["ev"] == "sent" and e["do"] != "say":
                asks[key] = (e["t"], e["do"], e.get("secs") or 0)
    # A command that never came back was stopped by the person, or died with the tool.
    for at, kind, secs in asks.values():
        if kind == "shell":
            later = [t for t in tool_ends if t >= at]
            spans.append((at, min([at + secs, *later])))
    return spans


def seconds(spans, start):
    return {t for a, b in spans for t in range(round(a - start), round(b - start))}


def truth(folder):
    """(seconds that were yours, seconds the AI was working), as sets counted from the first key press."""
    t = json.loads((folder / "truth.json").read_text())
    log = [json.loads(line) for line in (folder / "model.jsonl").read_text().splitlines()]
    start = int(t["you"][0][0])
    ends = [at for at, _ in t["stops"]] + [t["end"]]
    return start, seconds(t["you"], start), seconds(ai_spans(real_work(log), t["stops"], ends), start)


def real_work(log):
    """Without the requests a tool makes for itself after it answered (guessing your next prompt)."""
    done, out, skip = {}, [], set()
    for e in sorted((e for e in log if e["ev"] in ("think", "sent", "cut")), key=lambda e: e["t"]):
        plan = e["plan"]
        if e["ev"] == "think" and done.get(plan) and not e["again"] and e["do"] == "say" and e["step"] <= done[plan]["step"]:
            skip.add(plan)
        if plan in skip:
            if e["ev"] != "think":
                skip.discard(plan)
            continue
        if e["ev"] == "sent" and e["do"] == "say":
            done[plan] = e
        out.append(e)
    return out


# ---- What Ember says --------------------------------------------------------

def read_back(folder, ember):
    """(seconds yours, seconds of AI alone, the seconds it counted) from `ember`.

    It reads the home folder where it is: `ember` knows the session files it has read by where they are.
    """
    t = json.loads((folder / "truth.json").read_text())
    home = folder / "home"
    env = {"PATH": os.environ["PATH"], "TZ": t["tz"], "HOME": str(home), "EMBER_BENCH_NOW": str(int(t["end"])),
           "SSH_CONNECTION": "192.0.2.1 50000 192.0.2.2 22"}

    def run(*args):
        done = subprocess.run([str(ember), *args], env=env, cwd=folder, text=True, capture_output=True)
        if done.returncode:
            raise RuntimeError(f"ember {args}: {done.stderr}")
        return done.stdout
    report = run("report")
    row = re.search(r"^game\s+(\d+)s\s+\d+s\s+(\d+)s\s+(\d+)\s*$", report, re.M)
    you, alone, prompts = (int(row[1]), int(row[2]), int(row[3])) if row else (0, 0, 0)
    days = [None]
    if t["scene"] == "midnight":
        # The profile cuts days at midnight and credits each on its own. `report` doesn't cut.
        def local(at):
            return subprocess.run(["date", "-d", f"@{int(at)}", "+%F"], env=env, text=True, capture_output=True).stdout.strip()
        days = [local(t["you"][0][0]), local(t["end"])]
    counted, why, cut_alone = set(), "", 0
    for day in days:
        text = run("explain", "--all", *(["--date", day] if day else []))
        why += text
        for at, secs in re.findall(r"^  @(\d+)\s+game\s+\S+\s+\S+\s+(\d+)s(?: of \d+s)?  ", text, re.M):
            counted |= set(range(int(at) - int(secs), int(at)))
        m = re.search(r"^  (\d+)m of the AI working alone", text, re.M)
        cut_alone += int(m[1]) if m else 0
    start = int(t["you"][0][0])
    (folder / "explain.txt").write_text(report + "\n" + why)
    return you, alone, prompts, {c - start for c in counted}, (len(counted), cut_alone * 60) if days[0] else None


def result(folder, ember):
    t = json.loads((folder / "truth.json").read_text())
    _, you, ai = truth(folder)
    got_you, got_alone, prompts, counted, by_day = read_back(folder, ember)
    out = {"tool": t["tool"], "scene": t["scene"], "ssh": t["ssh"], "you": len(you), "alone": len(ai - you),
           "got_you": got_you, "got_alone": got_alone, "away": len(counted - you), "missed": len(you - counted),
           "prompts": prompts, "by_day": by_day}
    (folder / "result.json").write_text(json.dumps(out))
    return out


def line(r):
    def off(got, true):
        return f"{got - true:+4d}s"
    day = f"   by day: you {r['by_day'][0]}s, AI alone about {r['by_day'][1]}s" if r.get("by_day") else ""
    return (f"{r['tool']:12} {r['scene']:13} {'terminal' if r['ssh'] else 'screen':8} "
            f"you {r['got_you']:4d}s of {r['you']:4d}s ({off(r['got_you'], r['you'])}, {r['away']:3d}s while away)   "
            f"AI alone {r['got_alone']:4d}s of {r['alone']:4d}s ({off(r['got_alone'], r['alone'])})   {r['prompts']} prompts{day}")


def own_copy(folder, version):
    """Ember with a clock that can be set, to read the logs. A copy, so a later build can't pull it away."""
    return Path(shutil.copy2(accuracy.build(version), folder / "ember")).resolve()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("tools", nargs="*", help=f"some of: {' '.join(tools.ALL)}")
    ap.add_argument("--scenes", nargs="*", default=list(scenes.ALL))
    ap.add_argument("--ember", help="the program the tools and hooks use (default: a release build of this folder)")
    ap.add_argument("--version", default=".", help="the Ember that reads the logs: a git ref (default: this folder)")
    ap.add_argument("--out", type=Path, help="where to keep everything (default: a new folder under /tmp)")
    ap.add_argument("--again", type=Path, help="don't play: read the sittings in this folder again")
    ap.add_argument("--table", type=Path, nargs=2, metavar=("BEFORE", "AFTER"), help="don't play: print results.md from two folders")
    ap.add_argument("--terminal-only", action="store_true", help="as over SSH: Ember can't see the keyboard or the screen")
    ap.add_argument("--jobs", type=int, default=12)
    args = ap.parse_args()
    results = []
    if args.table:
        return print(table(*args.table))
    if args.again:
        reader = own_copy(args.again, args.version)
        folders = sorted(p.parent for p in args.again.rglob("truth.json"))
        folders = [f for f in folders if not args.tools or f.name.split(".")[0] in args.tools]
        with concurrent.futures.ThreadPoolExecutor(4) as pool:
            for r in pool.map(lambda f: result(f, reader), folders):
                results.append(r)
                print(line(r), flush=True)
        return summary(results)
    ember = args.ember
    if not ember:
        subprocess.run(["cargo", "build", "-q", "--release", "-p", "ember"], cwd=REPO, check=True)
        ember = REPO / "target" / "release" / "ember"
    ember = Path(ember).resolve()
    out = args.out or Path(tempfile.mkdtemp(prefix="ember-real-lab-"))
    out.mkdir(parents=True, exist_ok=True)
    reader = own_copy(out, args.version)
    jobs = []
    for name in args.tools or list(tools.ALL):
        if not shutil.which(tools.ALL[name].command[0]):
            print(f"{name}: not installed", flush=True)
            continue
        jobs += [(name, s) for s in args.scenes if scenes.fits(tools.ALL[name], s)]
    lock = threading.Lock()

    def one(job):
        name, scene = job
        with lock:
            time.sleep(2)  # so they don't all start in the same second
        folder = out / f"{name}.{scene}{'.terminal' if args.terminal_only else ''}"
        try:
            sitting = Sitting(name, scene, folder, f"{name}.{scene}", ember, args.terminal_only)
            sitting.play()
            r = result(folder, reader)
            print(line(r), flush=True)
            return r
        except Exception:  # noqa: BLE001 - the others go on
            (folder / "failed.txt").write_text(traceback.format_exc())
            print(f"{name:12} {scene:13} FAILED: {traceback.format_exc().strip().splitlines()[-1][:200]} ({folder}/failed.txt)", flush=True)
            return None
    print(f"{len(jobs)} sittings, {args.jobs} at a time, in {out}", flush=True)
    with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
        results = [r for r in pool.map(one, jobs) if r]
    summary(results)


def summary(results):
    print()
    for name in tools.ALL:
        mine = [r for r in results if r["tool"] == name]
        if mine:
            print(f"{name:12} {len(mine):2} sittings   your time off by {miss(mine, 'you'):.0%} on average, {total(mine, 'you'):+.0%} in total   "
                  f"AI alone {miss(mine, 'alone'):.0%} on average, {total(mine, 'alone'):+.0%} in total   "
                  f"{sum(r['away'] for r in mine) / max(1, sum(r['got_you'] for r in mine)):.0%} counted while away")


def table(*folders):
    """results.md: the same sittings with two versions of Ember."""
    both = [{(r["tool"], r["scene"]): r for r in (json.loads(p.read_text()) for p in f.rglob("result.json"))} for f in folders]
    keys = [(t, s) for t in tools.ALL for s in scenes.ALL if all((t, s) in b for b in both)]
    out = ["## By tool", "", "| Tool | Sittings | Your time, average miss | Your time, total | Counted while you were away | "
           "AI alone, average miss | AI alone, total |", "| --- | --- | --- | --- | --- | --- | --- |"]

    def arrow(rows, show):
        return " → ".join(show(r) for r in rows)

    def cells(rows):
        return " | ".join([arrow(rows, lambda r: f"{miss(r, 'you'):.0%}"), arrow(rows, lambda r: f"{total(r, 'you'):+.0%}"),
                           arrow(rows, lambda r: f"{sum(x['away'] for x in r) / max(1, sum(x['got_you'] for x in r)):.0%}"),
                           arrow(rows, lambda r: f"{miss(r, 'alone'):.0%}"), arrow(rows, lambda r: f"{total(r, 'alone'):+.0%}")])
    for name in [*tools.ALL, "all"]:
        mine = [[b[k] for k in keys if name in (k[0], "all")] for b in both]
        if mine[0]:
            out.append(f"| {name} | {len(mine[0])} | {cells(mine)} |")
    out += ["", "## By scene, all tools", "", "| Scene | Sittings | Your time, average miss | Your time, total | Counted while you were away | "
            "AI alone, average miss | AI alone, total |", "| --- | --- | --- | --- | --- | --- | --- |"]
    for scene, play in scenes.ALL.items():
        mine = [[b[k] for k in keys if k[1] == scene] for b in both]
        if mine[0]:
            out.append(f"| {scene}: {play.__doc__.strip().splitlines()[0].rstrip('.')} | {len(mine[0])} | {cells(mine)} |")
    out += ["", "## Every sitting", "", "Seconds. \"True\" differs a little between two runs, so each count has its own.", "",
            "| Tool | Scene | Your time: before (true) | after (true) | AI alone: before (true) | after (true) |", "| --- | --- | --- | --- | --- | --- |"]
    for k in keys:
        out.append(f"| {k[0]} | {k[1]} | " + " | ".join(f"{b[k]['got_' + w]} ({b[k][w]})" for w in ("you", "alone") for b in both) + " |")
    return "\n".join(out)


def miss(rows, what):
    rows = [r for r in rows if r[what]]
    return sum(abs(r["got_" + what] - r[what]) / r[what] for r in rows) / max(1, len(rows))


def total(rows, what):
    return sum(r["got_" + what] for r in rows) / max(1, sum(r[what] for r in rows)) - 1


if __name__ == "__main__":
    main()
