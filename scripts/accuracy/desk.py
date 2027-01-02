# SPDX-License-Identifier: AGPL-3.0-only
"""Stands in for the keyboard, the mouse and the screen, for versions of Ember that
look at them. The real `ember activity-watch` runs, with its real rules: it asks
this file instead of the computer, and waits for the session instead of the clock.

While the person is there, a key or the mouse is used every 10 seconds, with a
terminal or editor in front. Nothing is used while they are away. Real life is messier: see mess.py.
"""
import os
import subprocess

EVERY = 10  # seconds between two uses of the keyboard or mouse
# What Ember is told is in front, for each window of mess.py and messier.py.
APPS = {"agent": "xterm", "editor": "code", "browser_test": "firefox", "game": "my-game", "docs": "firefox",
        "video": "firefox", "chat": "discord", "notes": "obsidian", "play": "minecraft"}

FILE = "crates/ember/src/desk.rs"
PATCHES = {
    FILE: {
        "\npub fn supported() -> bool {\n":
            "    if std::env::var_os(\"EMBER_BENCH_NOW\").is_some() {\n        return true;\n    }\n",
        "\npub fn idle_secs() -> Option<i64> {\n":
            "    if std::env::var_os(\"EMBER_BENCH_NOW\").is_some() {\n"
            "        return std::env::var(\"EMBER_BENCH_IDLE\").ok()?.parse().ok();\n    }\n",
        "\npub fn front_app() -> Option<String> {\n":
            "    if std::env::var_os(\"EMBER_BENCH_NOW\").is_some() {\n        return std::env::var(\"EMBER_BENCH_FRONT\").ok();\n    }\n",
        "\npub fn app_under_mouse() -> Option<String> {\n":
            "    if std::env::var_os(\"EMBER_BENCH_NOW\").is_some() {\n        return std::env::var(\"EMBER_BENCH_OVER\").ok();\n    }\n",
    },
    "crates/ember/src/activity.rs": {
        # "my-game" is the project's own program, run from its folder.
        "                    let own = || {\n":
            "                        if std::env::var_os(\"EMBER_BENCH_NOW\").is_some() {\n"
            "                            let front = std::env::var(\"EMBER_BENCH_FRONT\").unwrap_or_default();\n"
            "                            return (front == \"my-game\").then(|| \"game\".to_string());\n"
            "                        }\n",
        # Only the one this file starts, not one a hook starts.
        "\npub fn watch() -> Result<(), String> {\n":
            "    if std::env::var_os(\"EMBER_BENCH_DESK\").is_none() {\n        return Ok(());\n    }\n",
        "            save(stretch.due(now));\n":
            "            if std::env::var_os(\"EMBER_BENCH_NOW\").is_some() {\n"
            "                let mut line = String::new();\n                println!(\"next {}\", POLL);\n"
            "                if std::io::stdin().read_line(&mut line).unwrap_or(0) == 0 {\n                    break;\n"
            "                }\n                let (at, rest) = line.trim().split_once(' ').unwrap();\n"
            "                let (idle, rest) = rest.split_once(' ').unwrap();\n"
            "                let (front, over) = rest.split_once(' ').unwrap();\n"
            "                std::env::set_var(\"EMBER_BENCH_OVER\", over);\n"
            "                std::env::set_var(\"EMBER_BENCH_FRONT\", front);\n"
            "                std::env::set_var(\"EMBER_BENCH_NOW\", at);\n"
            "                std::env::set_var(\"EMBER_BENCH_IDLE\", idle);\n                continue;\n            }\n",
    },
}


class Desk:
    def __init__(self, ember, day, cwd, env):
        self.ember, self.cwd, self.env = ember, cwd, env
        self.uses = sorted({t for t in day.present() if t % EVERY == 0} | {a for a, _ in day.you_spans})
        self.now, self.next, self.last, self.watcher = 0, 0, 0, None
        # A messy day (mess.py) says what was used and what was in front.
        self.mess = getattr(day, "mess", None)
        if self.mess:
            self.uses = self.mess.uses
        self.window = 0
        # Which window the mouse is over, where messier.py says so: else the one in front.
        self.pointer = getattr(self.mess, "pointer", [])
        self.mouse = 0

    def front(self, t):
        if not self.mess:
            return "xterm"
        fronts = self.mess.front
        while self.window + 1 < len(fronts) and fronts[self.window + 1][0] <= t:
            self.window += 1
        return APPS[fronts[self.window][1]]

    def over(self, t):
        if not self.pointer or self.pointer[0][0] > t:
            return self.front(t)
        while self.mouse + 1 < len(self.pointer) and self.pointer[self.mouse + 1][0] <= t:
            self.mouse += 1
        return APPS[self.pointer[self.mouse][1]]

    def asleep(self, t):
        return self.mess and any(a <= t < b for a, b in self.mess.sleeps)

    def idle(self, t):
        while self.next < len(self.uses) and self.uses[self.next] <= t:
            self.last = self.uses[self.next]
            self.next += 1
        return t - self.last

    def start(self, t):
        """An AI tool was used, so Ember looks from now on, unless it already does."""
        if self.watcher:
            return
        self.now = t
        self.watcher = subprocess.Popen(
            [str(self.ember), "activity-watch"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, cwd=self.cwd,
            env={**self.env, "EMBER_BENCH_DESK": "1", "EMBER_BENCH_NOW": str(t), "EMBER_BENCH_IDLE": str(self.idle(t)),
                 "EMBER_BENCH_FRONT": self.front(t), "EMBER_BENCH_OVER": self.over(t)})
        self._ready()

    def _ready(self):
        line = self.watcher.stdout.readline()
        if line.startswith("next "):
            self.poll = int(line.split()[1])  # seconds between two looks
        else:
            assert self.watcher.wait() == 0, "ember activity-watch failed"
            self.watcher = None  # no AI tool was used for a while

    def until(self, t):
        """Let it look every few seconds up to `t`."""
        while self.watcher and self.now + self.poll <= t:
            self.now += self.poll
            if self.asleep(self.now):
                continue
            self.watcher.stdin.write(f"{self.now} {self.idle(self.now)} {self.front(self.now)} {self.over(self.now)}\n")
            self.watcher.stdin.flush()
            self._ready()

    def stop(self):
        if self.watcher:
            self.watcher.stdin.close()
            self.watcher.wait()
            self.watcher = None
