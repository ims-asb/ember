# SPDX-License-Identifier: AGPL-3.0-only
"""Stands in for the keyboard, the mouse and the screen, for versions of Ember that
look at them. The real `ember activity-watch` runs, with its real rules: it asks
this file instead of the computer, and waits for the session instead of 5 seconds.

While the person is there, a key or the mouse is used every 10 seconds, with a
terminal or editor in front. Nothing is used while they are away. Real life is messier.
"""
import os
import subprocess

EVERY = 10  # seconds between two uses of the keyboard or mouse
POLL = 5

FILE = "crates/ember/src/desk.rs"
PATCHES = {
    FILE: {
        "\npub fn supported() -> bool {\n":
            "    if std::env::var_os(\"EMBER_BENCH_NOW\").is_some() {\n        return true;\n    }\n",
        "\npub fn idle_secs() -> Option<i64> {\n":
            "    if std::env::var_os(\"EMBER_BENCH_NOW\").is_some() {\n"
            "        return std::env::var(\"EMBER_BENCH_IDLE\").ok()?.parse().ok();\n    }\n",
        "\npub fn front_app() -> Option<String> {\n":
            "    if std::env::var_os(\"EMBER_BENCH_NOW\").is_some() {\n        return Some(\"xterm\".into());\n    }\n",
    },
    "crates/ember/src/activity.rs": {
        # Only the one this file starts, not one a hook starts.
        "\npub fn watch() -> Result<(), String> {\n":
            "    if std::env::var_os(\"EMBER_BENCH_DESK\").is_none() {\n        return Ok(());\n    }\n",
        "            save(stretch.due(now));\n":
            "            if std::env::var_os(\"EMBER_BENCH_NOW\").is_some() {\n"
            "                let mut line = String::new();\n                println!(\"next\");\n"
            "                if std::io::stdin().read_line(&mut line).unwrap_or(0) == 0 {\n                    break;\n"
            "                }\n                let (at, idle) = line.trim().split_once(' ').unwrap();\n"
            "                std::env::set_var(\"EMBER_BENCH_NOW\", at);\n"
            "                std::env::set_var(\"EMBER_BENCH_IDLE\", idle);\n                continue;\n            }\n",
    },
}


class Desk:
    def __init__(self, ember, day, cwd, env):
        self.ember, self.cwd, self.env = ember, cwd, env
        self.uses = sorted({t for t in day.present() if t % EVERY == 0} | {a for a, _ in day.you_spans})
        self.now, self.next, self.last, self.watcher = 0, 0, 0, None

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
            env={**self.env, "EMBER_BENCH_DESK": "1", "EMBER_BENCH_NOW": str(t), "EMBER_BENCH_IDLE": str(self.idle(t))})
        self._ready()

    def _ready(self):
        if self.watcher.stdout.readline() != "next\n":
            assert self.watcher.wait() == 0, "ember activity-watch failed"
            self.watcher = None  # no AI tool was used for a while

    def until(self, t):
        """Let it look every few seconds up to `t`."""
        while self.watcher and self.now + POLL <= t:
            self.now += POLL
            self.watcher.stdin.write(f"{self.now} {self.idle(self.now)}\n")
            self.watcher.stdin.flush()
            self._ready()

    def stop(self):
        if self.watcher:
            self.watcher.stdin.close()
            self.watcher.wait()
            self.watcher = None
