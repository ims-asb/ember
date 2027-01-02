#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Check `ember wsl` on real Windows with real WSL distros.

    python scripts/wsl/check.py --ember target\\debug\\ember.exe --version 2

For a throwaway machine (`.github/workflows/wsl.yml`): it uses the real home
folder and expects two distros, EmberA and EmberB, with Ember for Linux in both.
Hook events are the JSON that Claude Code sends, given to `ember hook` by hand.
"""

import argparse
import json
import os
import subprocess
import sys
import time
from datetime import datetime, timezone
from pathlib import Path

A, B = "EmberA", "EmberB"
DIR = Path.home() / ".ember"
failed = []


def run(*args, stdin="", timeout=200):
    p = subprocess.run([str(a) for a in args], input=stdin.encode(), capture_output=True, timeout=timeout)
    return p.returncode, (p.stdout + p.stderr).decode("utf-8", "replace").replace("\0", "")


def ember(*args, ok=True, stdin=""):
    code, out = run(EMBER, *args, stdin=stdin)
    print(f"  > ember {' '.join(args)}\n" + "".join(f"    {l}\n" for l in out.splitlines()[:30]), end="")
    if ok and code != 0:
        check(f"ember {' '.join(args)} works", False)
    return out


def inside(distro, script):
    code, out = run("wsl.exe", "-d", distro, "--exec", "sh", "-s", stdin=script)
    if code != 0:
        print(f"  {distro} exit {code}: {out}")
    return out


def running():
    code, out = run("wsl.exe", "--list", "--running", "--quiet")
    return out.split() if code == 0 else []


def check(what, good, detail=""):
    print(f"{'ok  ' if good else 'FAIL'} {what}{f' ({detail})' if detail != '' else ''}", flush=True)
    if not good:
        failed.append(what)


def log():
    path = DIR / "ledger.jsonl"
    return [json.loads(l)["event"] for l in path.read_text("utf-8").splitlines()] if path.exists() else []


def events(project):
    return [e for e in log() if e["project"] == project]


def wait(what, seconds, cond):
    """How long it took, or None."""
    start = time.time()
    while time.time() - start < seconds:
        if cond():
            return round(time.time() - start)
        time.sleep(1)
    print(f"  waited {seconds} s for: {what}")
    return None


def hook(folder, prompt):
    payload = {"hook_event_name": "UserPromptSubmit", "session_id": "s1", "cwd": folder, "prompt": prompt}
    return json.dumps(payload)


def prompt_inside(distro, project, prompt):
    folder = f"/root/private-client/{project}"
    return inside(distro, f"mkdir -p {folder}; cd {folder}\nember hook claude-code <<'X'\n{hook(folder, prompt)}\nX\n")


def codex_log(project, t):
    at = lambda s: datetime.fromtimestamp(t + s, timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.000Z")
    sid = f"00000000-0000-4000-8000-{int(t):012}"
    lines = [
        {"timestamp": at(0), "type": "session_meta", "payload": {"id": sid, "cwd": f"/root/{project}", "source": "cli"}},
        {"timestamp": at(1), "type": "event_msg", "payload": {"type": "user_message", "message": "make the frog jump"}},
        {"timestamp": at(9), "type": "event_msg", "payload": {"type": "task_complete"}},
    ]
    return f"rollout-2026-01-01T00-00-00-{sid}.jsonl", "".join(json.dumps(l) + "\n" for l in lines)


def hook_ms(distro):
    """What one hook costs the AI tool, in the middle of ten."""
    script = "mkdir -p /root/speed; cd /root/speed\nfor i in 1 2 3 4 5 6 7 8 9 10; do a=$(date +%s%N)\n"
    script += f"ember hook claude-code <<'X'\n{hook('/root/speed', 'go')}\nX\n"
    out = inside(distro, script + "echo $((($(date +%s%N) - a) / 1000000)); done\n")
    return sorted(int(n) for n in out.split())[5]


def stops(distro, seconds=60):
    return wait(f"{distro} to stop", seconds, lambda: distro not in running())


def main():
    print("== Finding distros leaves them stopped")
    for d in (A, B):
        run("wsl.exe", "--terminate", d)
    out = ember("wsl")
    check("both are found", A in out and B in out)
    check("neither was started", running() == [], running())

    print("== Adding")
    out = ember("wsl", "add", A)
    check("the first is added", f"Added {A}." in out)
    out = ember("wsl", "add", B)
    check("the second is added", f"Added {B}." in out)
    check("the watcher runs", wait("the watcher", 20, lambda: (DIR / "activity-watch.lock").exists()) is not None)

    out = inside(B, "ember auto on hand-coding || true; ember auto")
    check("hand coding is refused in WSL, with what to do", "ember wsl add" in out and "can't work" in out, out)

    print("== A prompt in WSL reaches the log on Windows by itself")
    prompt_inside(A, "frog", "make the frog jump higher")
    prompt_inside(B, "toad", "make the toad sleep longer")
    took = wait("the events", 60, lambda: events("frog") and events("toad"))
    check("the watcher read both distros", took is not None, f"{took} s")
    got = events("frog") + events("toad")
    check("each came once, from WSL", [e["tool"] for e in got] == ["claude-code@wsl"] * 2, got)
    check("their times are right", all(abs(e["ts"] - time.time()) < 90 for e in got))

    print("== The distros stop on their own while Ember on Windows runs")
    for d in (A, B):
        took = stops(d)
        check(f"{d} stopped", took is not None, f"after {took} s more")
    for args in (["report"], ["status"], ["wsl"], ["doctor"], ["wsl", "read"], ["export"]):
        ember(*args, ok=args[0] != "doctor")
    began = time.time()
    woke = wait("a distro to wake (it must not)", 40, lambda: running() != [])
    check("no command and no watcher woke one", woke is None, f"watched {round(time.time() - began)} s")

    print("== The same prompt reported from both sides counts once")
    shared = Path("C:/ember-shared/heron")
    shared.mkdir(parents=True, exist_ok=True)
    inside(A, "true")  # so that it is up, and both hooks come at one moment
    other = subprocess.Popen([EMBER, "hook", "claude-code"], stdin=subprocess.PIPE, cwd=shared)
    other.stdin.write(hook(str(shared), "make the heron fly over the lake").encode())
    other.stdin.close()
    folder = "/mnt/c/ember-shared/heron"
    inside(A, f"cd {folder}\nember hook claude-code <<'X'\n{hook(folder, 'make the heron fly over the lake')}\nX\n")
    other.wait()
    there = inside(A, "grep -c heron ~/.ember/ledger.jsonl").strip()
    time.sleep(5)
    ember("wsl", "read")
    got = events("heron")
    check("both sides logged it, Windows counts it once", there == "1" and len(got) == 1, [e["tool"] for e in got])

    if VERSION == 2:
        print("== The clock in WSL fell behind")
        prompt_inside(A, "snail", "make the snail slower")
        # In one go: WSL sets the clock right when the next command starts.
        folder = "/root/late"
        out = inside(A, f"mkdir {folder}; cd {folder}; date -s '-20 minutes' >/dev/null && date +%s\n"
                        f"ember hook claude-code <<'X'\n{hook(folder, 'make the snail even slower than that')}\nX\n")
        behind = time.time() - int(out.split()[0])
        # The distro's own log must show the wrong time, or this proves nothing.
        raw = [json.loads(l)["event"] for l in inside(A, "cat ~/.ember/ledger.jsonl").splitlines()]
        raw = [e["ts"] for e in raw if e["project"] == "late"]
        inside(A, f"date -s '@{int(time.time())}' >/dev/null")
        time.sleep(4)
        ember("wsl", "read")
        got = [e["ts"] for e in events("late")]
        off = behind > 1100 and bool(raw) and time.time() - raw[0] > 1100
        right = len(got) == 1 and bool(raw) and abs(got[0] - raw[0] - behind) <= 3
        check("the clock was off", off, f"{round(behind)} s")
        check("Windows has the right time", right, got)
        if not (off and right):
            # The prompt has been lost here before: say what the hook and the distro saw.
            print(f"  the hook's run printed:\n{out}")
            print(inside(A, "echo '  the last lines of its log:'; tail -n 5 ~/.ember/ledger.jsonl; ls -la ~/.ember"))

    print("== Codex's log: inside the distro, and in the Windows home")
    name, text = codex_log("eft", time.time() - 90)
    inside(A, f"mkdir -p ~/.codex/sessions; cat >~/.codex/sessions/{name} <<'X'\n{text}X\n")
    ember("wsl", "read")
    asked = time.time()
    name, text = codex_log("newt", time.time() - 60)
    inside(A, f"cat >~/.codex/sessions/{name} <<'X'\n{text}X\n")
    # Something of the user's keeps the distro up, as a terminal would.
    user = subprocess.Popen(["wsl.exe", "-d", A, "--exec", "sleep", "170"])
    took = wait("Ember to ask the distro", 165, lambda: len(events("newt")) >= 2)
    check("a distro that is in use is asked", took is not None, f"after {took} s")
    check("not within 2 minutes of the last question", time.time() - asked >= 119, f"{round(time.time() - asked)} s")
    check("the session came once", len(events("newt")) == 2, [e["tool"] for e in events("newt")])
    user.wait()
    took = stops(A)
    check("it still stops after that", took is not None, f"{took} s after the user left")

    home = "/mnt/c" + str(Path.home())[2:].replace("\\", "/")
    name, text = codex_log("otter", time.time() - 60)
    sessions = Path.home() / ".codex" / "sessions"
    sessions.mkdir(parents=True, exist_ok=True)
    (sessions / name).write_text(text, "utf-8", newline="\n")
    inside(A, f"rm -rf ~/.codex; ln -s '{home}/.codex' ~/.codex; ls ~/.codex/sessions/")
    ember("wsl", "read")
    ember("report")
    ember("wsl", "read")
    got = events("otter")
    check("a shared Codex folder comes in once", [e["tool"] for e in got] == ["codex"] * 2, [e["tool"] for e in got])

    print("== Nothing private crossed over")
    texts = [p.read_text("utf-8") for p in DIR.glob("wsl/*/log.jsonl")] + [(DIR / "ledger.jsonl").read_text("utf-8")]
    check("no prompt, path or distro name", not any(w in t for t in texts
          for w in ("jump", "private-client", "/root", "/mnt", A, B)), f"{len(texts)} files")

    print("== Ending it")
    linked = hook_ms(B)
    ember("verify")
    ember("wsl", "remove", B)
    out = inside(B, "ember status")
    check("the distro is on its own again", "on its own" in out)
    print(f"  one hook takes {linked} ms linked, {hook_ms(B)} ms not linked")
    inside(A, "ember remote release")
    ember("wsl", "read")
    out = ember("wsl")
    check("releasing inside shows on Windows", "no longer shares" in out)
    ember("wsl", "remove", A)
    check("no folder is left", not list(DIR.glob("wsl/*")))


parser = argparse.ArgumentParser()
parser.add_argument("--ember", required=True)
parser.add_argument("--version", type=int, choices=(1, 2), required=True)
args = parser.parse_args()
EMBER, VERSION = str(Path(args.ember).resolve()), args.version
if os.name != "nt" or not os.environ.get("CI"):
    sys.exit("This changes the real home folder. It is for a throwaway Windows machine in CI.")
sys.stdout.reconfigure(encoding="utf-8")
os.environ.update(WSL_UTF8="1", EMBER_AUTO_SYNC="0")
main()
print(f"\n{len(failed)} failed" + "".join(f"\n- {f}" for f in failed))
sys.exit(bool(failed))
