# SPDX-License-Identifier: AGPL-3.0-only
# Copyright (C) Ember contributors. See LICENSE.
"""Types into real shells after `ember setup terminal --write`, and looks at what was noted.

    python3 crates/ember/tests/tries_shell.py target/debug/ember bash zsh

Run by tries.rs. Every case is its own terminal, all at the same time."""
import json
import os
import pty
import select
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

EMBER = Path(sys.argv[1]).resolve()
PROMPT = b"READY> "

# (typed, what Ember should note or None, in which shells when not in both)
LINES = [
    ("ls", None),
    ("python3 game.py", ("run", True)),
    ("python3 broken.py", ("run", False)),
    ("python3 broken.py", ("run", False)),  # Typed again: many shells keep that out of the history.
    (" python3 broken.py", ("run", False)),
    ("", None),
    ("cd src && python3 ../game.py", ("run", True)),
    ("cd ..", None),
    ("make test", ("test", False)),
    ("make", ("build", True)),
    ("SPEED=2 ./play.sh 2>/dev/null", ("run", True)),
    ("echo a | ./play.sh", ("run", True)),
    ("t", ("test", False)),  # An alias.
    # How these ended isn't what $? says, or nobody can tell.
    ("python3 broken.py; true", None),
    ("python3 broken.py | cat", None),
    ("python3 broken.py || true", None),
    ("python3 game.py >/dev/null &", None),
    ("(python3 broken.py)", None),
    ("python3 nothere.sh; python3 game.py", ("run", True)),
    ("python3 --version", None),
    ("echo python3 game.py", None),
    ("./nothere", None),
    ("for i in $(seq 300); do :; done", None),
    ("python3 game.py 'secret words'", ("run", True)),
    ("python3 game.py > /dev/null # secret", ("run", True)),
]


KINDS = {
    "test": ["pytest", "pytest -x", ".venv/bin/pytest -q", "python -m pytest", "uv run pytest", "CI=1 npm test", "npm run test:unit",
             "npx vitest run", "cargo test -p core", "go test ./...", "sudo make check", "env A=1 B=2 cargo test", "pio test -e native"],
    "run": ["python main.py", "python3 -u src/app.py --port 80", "./game", "node index.js", "npm run dev", "cargo run --release",
            "./gradlew run", "tools/seed.py", "go run ."],
    "build": ["make", "make -j8", "cargo build", "npm run build", "gcc -o a a.c", "./gradlew assembleDebug", "pio run", "tsc -p ."],
    "flash": ["pio run -t upload", "arduino-cli compile -b x -u .", "esptool.py write_flash 0 a.bin", "make flash", "idf.py -p /dev/x flash"],
    "": ["", "ls", "vim main.py", "cat test.py", "git commit -m 'pytest run'", "cd make", "python", "python -c 'x=1'", "A=1", "pytest --help",
         "cargo --version", "make clean", "./configure", "echo cargo test", "grep test a.py", "npm install", "code ./game", "man make"],
}


def kinds(shell):
    """What each command is taken for."""
    script = Path(__file__).parent.parent / "src" / "tries.sh"
    typed = [(c, want) for want, commands in KINDS.items() for c in commands]
    out = subprocess.run([shell, "-c", f'. "{script}"; for c in "$@"; do _ember_kind "$c"; echo "=$_ember_what"; done', shell,
                          *(c for c, _ in typed)], capture_output=True, text=True, check=True).stdout.split("\n")
    return [b for (c, want), got in zip(typed, out) for b in same(repr(c), got, f"={want}")]


class Terminal:
    def __init__(self, shell, env=None, before="", after="", setup=True):
        self.tmp = Path(tempfile.mkdtemp(prefix="ember-tries-"))
        self.home, self.game = self.tmp / "home", self.tmp / "my game"
        for d in (self.home, self.game / "src", self.game / ".git"):
            d.mkdir(parents=True)
        (self.game / "game.py").write_text("print('hi')\n")
        (self.game / "broken.py").write_text("raise SystemExit(1)\n")
        (self.game / "play.sh").write_text("#!/bin/sh\necho hi\n")
        (self.game / "play.sh").chmod(0o755)
        (self.game / "Makefile").write_text("all:\n\ttrue\ntest:\n\tfalse\n")
        name = Path(shell).name
        self.rc = self.home / f".{name}rc"
        self.rc.write_text(f"PS1='{PROMPT.decode()}'\nHISTCONTROL=ignoreboth\nalias t='make test'\n{before}\n")
        keep = {k: v for k, v in os.environ.items() if k in ("PATH", "LANG", "TMPDIR")}
        self.env = {**keep, "HOME": str(self.home), "SHELL": shell, "TERM": "dumb"}
        if setup:
            subprocess.run([EMBER, "setup", "terminal", "--write"], env=self.env, check=True, capture_output=True)
            if name == "bash" and not self.rc.read_text().count("terminal.sh"):
                # On a Mac, new terminals read this one.
                self.rc = self.home / ".bash_profile"
                self.rc.write_text(f". ~/.bashrc\n{self.rc.read_text()}")
        with self.rc.open("a") as f:
            f.write(after + "\n")
        args = [shell, "-i"] if self.rc.name != ".bash_profile" else [shell, "-l", "-i"]
        self.pid, self.fd = pty.fork()
        if self.pid == 0:
            os.chdir(self.game)
            os.execvpe(shell, args, {**self.env, **(env or {})})
        self.ready()

    def ready(self):
        seen, end = b"", time.time() + 30
        while time.time() < end:
            if select.select([self.fd], [], [], 0.2)[0]:
                seen += os.read(self.fd, 65536)
            elif seen.replace(b"\x1b[?2004h", b"").replace(b"\x1b[K", b"").rstrip().endswith(PROMPT.rstrip()):
                return seen.decode(errors="replace")
        raise SystemExit(f"the shell hangs: {seen!r}")

    def run_for(self, line, secs):
        """Types a line and watches for so long. A Mac's terminal waits until someone reads it."""
        os.write(self.fd, line.encode() + b"\n")
        end = time.time() + secs
        while (left := end - time.time()) > 0:
            if select.select([self.fd], [], [], left)[0]:
                os.read(self.fd, 65536)

    def type(self, line):
        os.write(self.fd, line.encode() + b"\n")
        return self.ready()

    def says(self, line):
        """What a command printed."""
        out = self.type(line).replace("\r", "").split("\n")
        return [x for x in out if x and PROMPT.decode().strip() not in x and line not in x]

    def notes(self, want=None):
        """Everything noted. Waits for `want` of them: they are written in the background."""
        file = self.home / ".ember" / "tries.jsonl"
        end = time.time() + 15
        while True:
            got = [json.loads(x) for x in file.read_text().splitlines()] if file.exists() else []
            if (want is not None and len(got) >= want) or time.time() > end:
                break
            if want is None and time.time() > end - 13.5:
                break
            time.sleep(0.1)
        return sorted(got, key=lambda n: n["ts"] + n["secs"])

    def close(self):
        os.close(self.fd)
        try:
            os.kill(self.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        os.waitpid(self.pid, 0)
        shutil.rmtree(self.tmp, ignore_errors=True)


def same(what, got, want):
    return [] if got == want else [f"{what}: got {got}, want {want}"]


def lines(shell):
    t, bad = Terminal(shell), []
    try:
        want = []
        for typed, note in LINES:
            t.type(typed)
            # One at a time, so the order is theirs.
            had = len(want)
            want += [note] if note else []
            got = t.notes(len(want)) if note else None
            if got is not None:
                bad += same(repr(typed), [(n["what"], n["ok"]) for n in got][had:], [note])
                if bad:
                    return bad
        bad += same("all", [(n["what"], n["ok"]) for n in t.notes()], want)
        bad += same("project", {n["project"] for n in t.notes(1)}, {"my game"})
        kept = "".join(p.read_text() for p in (t.home / ".ember").glob("*.json*"))
        bad += [f"kept {w}" for w in ("secret", ".py", "Makefile", "play", str(t.game)) if w in kept]
        bad += same("log", (t.home / ".ember" / "ledger.jsonl").exists(), False)
        return bad
    finally:
        t.close()


def nothing_else_changes(shell):
    """$?, $_ and the time of a loop are what they are without Ember."""
    t, bad = Terminal(shell), []
    try:
        for typed, want in (("false", ["1"]), ("sh -c 'exit 7'", ["7"]), ("python3 broken.py", ["1"]), ("true", ["0"])):
            t.type(typed)
            bad += same(f"$? after {typed}", t.says("echo $?"), want)
        bad += same("$_", t.says("true one two; echo $_"), ["two"])
        # The bash 3.2 on a Mac loses this to any DEBUG trap. docs/known-limits.md says so.
        old = subprocess.run([shell, "-c", "[[ ${BASH_VERSINFO[0]-9} -lt 4 ]]"]).returncode == 0
        bad += same("PIPESTATUS", t.says("false | true; echo ${PIPESTATUS[0]}${pipestatus[1]}"), ["0" if old else "1"])
        bad += same("jobs", t.says("jobs"), [])
        return bad
    finally:
        t.close()


def duration(shell):
    t = Terminal(shell)
    try:
        (t.game / "slow.py").write_text("import time\ntime.sleep(2.2)\n")
        t.run_for("python3 slow.py", 1)
        t.ready()
        secs = [n["secs"] for n in t.notes(1)]
        return [] if len(secs) == 1 and 2 <= secs[0] <= 4 else [f"secs {secs}"]
    finally:
        t.close()


def stopped(shell):
    """Ctrl+C is how you end a server. It says nothing about a test."""
    t = Terminal(shell)
    try:
        (t.game / "serve.py").write_text("import time\ntime.sleep(60)\n")
        # Not make: stopped, it ends with 130 or with 2, whichever it sees first.
        (t.game / "pytest").write_text("#!/bin/sh\nexec sleep 60\n")
        (t.game / "pytest").chmod(0o755)
        seen = ""
        for typed in ("python3 serve.py", "./pytest"):
            t.run_for(typed, 1.5)
            os.write(t.fd, b"\x03")
            seen += t.ready()
        bad = same("notes", [(n["what"], n["ok"]) for n in t.notes(1)], [("run", True)])
        return [*bad, f"on screen: {seen!r}"] if bad else []
    finally:
        t.close()


def quiet(shell, **how):
    t = Terminal(shell, **how)
    try:
        t.type("python3 game.py")
        return same("notes", t.notes(), [])
    finally:
        t.close()


def taken_out(shell):
    """A terminal that was open when Ember was taken out notes nothing more."""
    t, bad = Terminal(shell), []
    try:
        before = (t.rc.read_text(), t.type("python3 game.py"))[0]
        bad += same("before", len(t.notes(1)), 1)
        subprocess.run([EMBER, "setup", "terminal", "--remove", "--write"], env=t.env, check=True, capture_output=True)
        t.type("python3 game.py")
        bad += same("after", len(t.notes()), 1)
        ours = [x for x in before.splitlines(True) if "terminal.sh" in x]
        bad += same("its line", len(ours), 1)
        bad += same("your file", t.rc.read_text(), before.replace(ours[0], ""))
        return bad
    finally:
        t.close()


def with_your_own(shell, line, check, want, noted=1, after=None):
    """Your own prompt commands and traps go on working. `after`: how many notes
    when your line comes after Ember's, where `PROMPT_COMMAND=` takes Ember's out."""
    for where, noted in (("before", noted), ("after", noted if after is None else after)):
        t = Terminal(shell, **{where: line})
        try:
            t.type("python3 broken.py")
            bad = same(f"{where}: {check}", t.says(check)[-1:], [want])
            bad += same(f"{where}: notes", [n["ok"] for n in t.notes(noted or None)], [False] * noted)
            if bad:
                return bad
        finally:
            t.close()
    return []


def main():
    cases = []
    for shell in sys.argv[2:]:
        name = Path(shell).name
        for case in (kinds, lines, nothing_else_changes, duration, stopped, taken_out):
            cases.append((f"{name}: {case.__name__}", case, (shell,), {}))
        for env in ({"CLAUDECODE": "1"}, {"TERM_PROGRAM": "vscode"}, {"VSCODE_GIT_IPC_HANDLE": "/x", "TERM_PROGRAM": "tmux"},
                    {"TERMINAL_EMULATOR": "JetBrains-JediTerm"}):
            cases.append((f"{name}: quiet with {env}", quiet, (shell,), {"env": env}))
        cases.append((f"{name}: quiet before setup", quiet, (shell,), {"setup": False}))
        if name == "bash":
            own = [
                ("PROMPT_COMMAND='last=$?; mine=yes'", "echo $mine", "yes"),
                ("PROMPT_COMMAND=\"last=\\$?${PROMPT_COMMAND:+; $PROMPT_COMMAND}\"; mine() { :; }", "echo $last", "1"),
                ("PROMPT_COMMAND='status=$?;'; mine=1", "echo $mine", "1"),
            ]
            if subprocess.run([shell, "-c", "((BASH_VERSINFO[0] * 10 + BASH_VERSINFO[1] >= 51))"]).returncode == 0:
                own.append(("PROMPT_COMMAND=('a=1' 'b=2')", "echo $a$b", "12"))
            for line, check, want in own[:1] + own[2:]:
                cases.append((f"{name}: {line}", with_your_own, (shell, line, check, want), {"after": 0}))
            cases.append((f"{name}: {own[1][0]}", with_your_own, (shell, *own[1]), {}))
            trap = "trap 'mine=$BASH_COMMAND' DEBUG"
            cases.append((f"{name}: {trap}", with_your_own, (shell, trap, "echo ${mine:0:4}", "echo"), {"noted": 0}))
        else:
            cases.append((f"{name}: your own precmd", with_your_own,
                          (shell, "precmd() { last=$?; }; preexec() { mine=$1; }", "echo ${mine[1,4]} $last", "echo 1"), {}))
    with ThreadPoolExecutor(max(4, (os.cpu_count() or 2) * 2)) as pool:
        runs = [(name, pool.submit(case, *args, **kw)) for name, case, args, kw in cases]
        failed = 0
        for name, run in runs:
            try:
                bad = run.result()
            except BaseException as e:  # noqa: BLE001 - say which one, and go on
                bad = [f"{type(e).__name__}: {e}"]
            failed += bool(bad)
            print("BAD " if bad else "ok  ", name, *bad, sep="\n     " if bad else " ")
    sys.exit(failed > 0)


main()
