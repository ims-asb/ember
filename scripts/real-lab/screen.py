# SPDX-License-Identifier: AGPL-3.0-only
"""A person at a computer: a real (invisible) screen, real windows, real key presses.

Each `Screen` is its own X server with a window manager, so Ember's look at the
keyboard, the mouse and the window in front works as on a normal Linux desktop, and
many can run side by side.
"""
import os
import random
import re
import signal
import subprocess
import time
from pathlib import Path

import pyte

COLS, ROWS = 110, 40


class Window:
    """A terminal window with one program in it."""

    def __init__(self, screen, name, command, cwd, kind="xterm"):
        self.screen, self.name = screen, name
        self.log = screen.folder / f"{name}.term"
        # `-class` is what a window says it is: "xterm" is a terminal, "code" an editor, and so on.
        self.proc = subprocess.Popen(
            ["xterm", "-class", kind, "-T", name, "-geometry", f"{COLS}x{ROWS}", "-fa", "", "-l", "-lf", str(self.log),
             "-xrm", "*allowTitleOps: false", "-e", *command],
            env=screen.env, cwd=cwd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
        self.id = self._find()

    def _find(self):
        for _ in range(100):
            found = subprocess.run(["xdotool", "search", "--name", f"^{re.escape(self.name)}$"], env=self.screen.env,
                                   capture_output=True, text=True).stdout.split()
            if found:
                return found[-1]
            time.sleep(0.1)
        raise RuntimeError(f"no window called {self.name}")

    def text(self):
        """What the window shows now."""
        view = pyte.Screen(COLS, ROWS)
        view.write_process_input = lambda data: None
        stream = pyte.ByteStream(view)
        raw = self.log.read_bytes() if self.log.exists() else b""
        # pyte doesn't know private CSI sequences like `ESC [ > 1 u` and would print them.
        raw = re.sub(rb"\x1b\[[<>=?][^a-zA-Z\x1b]*[a-zA-Z]", lambda m: m[0] if m[0][-1:] in b"hl" else b"", raw)
        raw = re.sub(rb"\x1b(P|_|\]).*?(\x07|\x1b\\)", b"", raw, flags=re.S)
        for piece in re.split(rb"(?=\x1b)", raw):
            try:
                stream.feed(piece)
            except Exception:  # noqa: BLE001 - a sequence it can't draw is no reason to stop
                pass
        return "\n".join(line.rstrip() for line in view.display).strip("\n")

    def wait(self, pattern, secs=60):
        """Until the window shows `pattern`."""
        end = time.time() + secs
        while time.time() < end:
            if re.search(pattern, self.text()):
                return True
            if self.proc.poll() is not None:
                return False
            time.sleep(0.5)
        return False

    def front(self):
        subprocess.run(["xdotool", "windowactivate", "--sync", self.id, "mousemove", "--window", self.id, "200", "200"],
                       env=self.screen.env, stderr=subprocess.DEVNULL, timeout=20)

    def children(self):
        """Every process under this window, newest last."""
        out, todo = [], [self.proc.pid]
        while todo:
            pid = todo.pop()
            for task in Path(f"/proc/{pid}/task").glob("*/children"):
                try:
                    kids = [int(p) for p in task.read_text().split()]
                except OSError:
                    continue
                out += kids
                todo += kids
        return out

    def kill(self):
        """`kill -9` for the program in the window, and what it started."""
        for pid in self.children():
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass

    def close(self):
        """Close the window the way a person does (its X)."""
        if self.proc.poll() is None:
            self.proc.send_signal(signal.SIGHUP)


class Screen:
    def __init__(self, seed, folder, env):
        self.folder = folder
        folder.mkdir(parents=True, exist_ok=True)
        quiet = dict(stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
        # The X server picks a free number itself. Two runs of the lab that both counted up from
        # 100 once shared their screens, and typed into each other's windows.
        ours, its = os.pipe()
        self.server = subprocess.Popen(["Xvfb", "-displayfd", str(its), "-screen", "0", "1280x900x24", "-nolisten", "tcp"],
                                       pass_fds=[its], **quiet)
        os.close(its)
        with os.fdopen(ours) as pipe:
            number = pipe.readline().strip()
        if not number:
            raise RuntimeError("Xvfb didn't start")
        self.env = {**env, "DISPLAY": f":{number}"}
        time.sleep(0.3)
        self.manager = subprocess.Popen(["openbox"], env=self.env, **quiet)
        time.sleep(0.7)
        self.random = random.Random(seed)

    def _xdo(self, *args):
        subprocess.run(["xdotool", *args], env=self.env, check=True, stderr=subprocess.DEVNULL, timeout=600)

    def type(self, text, secs=None):
        """Type at a person's speed, or so that it takes about `secs`."""
        gap = int(1000 * secs / max(len(text), 1)) if secs else 200
        self._xdo("type", "--delay", str(max(gap, 12)), "--", text)

    def key(self, *keys):
        self._xdo("key", "--delay", "120", *keys)

    def nudge(self):
        """A small mouse move."""
        self._xdo("mousemove_relative", "--", str(self.random.choice((-9, -5, 5, 9))), str(self.random.choice((-7, 7))))

    def scroll(self):
        """One notch of the mouse wheel, up and down again."""
        self._xdo("click", "4", "click", "5")

    def stop(self):
        for proc in (self.manager, self.server):
            if proc.poll() is None:
                proc.terminate()
        self.server.wait(10)
