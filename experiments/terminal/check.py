#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Types into a real bash and a real zsh with the hook on, and looks at what Ember logged.

    python3 experiments/terminal/check.py target/debug/ember"""
import json
import os
import pty
import select
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HOOK = Path(__file__).resolve().parent / "hook.sh"
EMBER = Path(sys.argv[1]).resolve()
# (typed, what Ember should note, or None)
LINES = [
    ("ls", None),
    ("python3 game.py", ("run", True)),
    ("python3 broken.py", ("run", False)),
    ("cd src && python3 ../game.py; cd ..", ("run", True)),
    ("git status", None),
    ("make test", ("test", False)),
    ("SPEED=2 ./play.sh 2>/dev/null | cat", ("run", True)),
    ("for i in 1 2 3 4 5; do python3 game.py; done", ("run", True)),
    ("python3 --version", None),
    ("echo python3 game.py", None),
    ("python3 game.py 'secret words'", ("run", True)),
]


def play(shell, extra=None):
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as tmp:
        home, game = Path(tmp) / "home", Path(tmp) / "game"
        (home / ".ember").mkdir(parents=True)
        (game / "src").mkdir(parents=True)
        (home / "bin").mkdir()
        shutil.copy(EMBER, home / "bin" / "ember")
        (game / "game.py").write_text("print('hi')\n")
        (game / "broken.py").write_text("raise SystemExit(1)\n")
        (game / "play.sh").write_text("#!/bin/sh\necho hi\n")
        (game / "play.sh").chmod(0o755)
        (game / "Makefile").write_text("test:\n\tfalse\n")
        subprocess.run(["git", "init", "-q"], cwd=game, check=True)
        for rc in (".bashrc", ".zshrc"):
            (home / rc).write_text(f"PS1='READY> '\n. {HOOK}\n")
        env = {"HOME": str(home), "PATH": f"{home}/bin:{os.environ['PATH']}", "TERM": "dumb", "LANG": "C.UTF-8", **(extra or {})}
        pid, fd = pty.fork()
        if pid == 0:
            os.chdir(game)
            os.execvpe(shell, [shell, "-i"], env)

        def until_ready():
            seen, end = b"", time.time() + 15
            while time.time() < end:
                if select.select([fd], [], [], 0.25)[0]:
                    seen += os.read(fd, 65536)
                elif seen.replace(b"\x1b[?2004h", b"").rstrip().endswith(b"READY>"):
                    return seen
            raise SystemExit(f"{shell} hangs: {seen!r}")
        until_ready()
        codes = []
        for typed, _ in LINES:
            os.write(fd, typed.encode() + b"\n")
            until_ready()
        os.write(fd, b"false\n")
        until_ready()
        os.write(fd, b"echo code=$?\n")
        codes = until_ready()
        time.sleep(1)
        os.write(fd, b"exit\n")
        tries = home / ".ember" / "tries.jsonl"
        ledger = home / ".ember" / "ledger.jsonl"
        raw = (tries.read_text() if tries.exists() else "") + (ledger.read_text() if ledger.exists() else "")
        notes = [json.loads(x) for x in tries.read_text().splitlines()] if tries.exists() else []
        events = [json.loads(x)["event"] for x in ledger.read_text().splitlines()] if ledger.exists() else []
        os.close(fd)
        return notes, events, raw, b"code=1" in codes


bad = 0


def say(ok, what):
    global bad
    bad += not ok
    print("ok  " if ok else "BAD ", what)


want = [w for _, w in LINES if w]
for shell in ("bash", "zsh"):
    notes, events, raw, code = play(shell)
    got = [(n["what"], n["ok"]) for n in notes]
    say(got == want, f"{shell}: notes {got if got != want else 'are right'}")
    say(len(events) == len(want) and all(e["kind"] == "test_run" and e["project"] == "game" for e in events),
        f"{shell}: {len(events)} runs in Ember's log, {len(want)} typed (a loop is one)")
    say("secret" not in raw and "game.py" not in raw, f"{shell}: no command text kept")
    say(code, f"{shell}: $? still works")
for extra in ({"CLAUDECODE": "1"}, {"TERM_PROGRAM": "vscode"}):
    say(play("bash", extra)[:2] == ([], []), f"nothing logged with {extra}")
sys.exit(bad > 0)
