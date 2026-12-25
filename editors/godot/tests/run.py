#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
# Copyright (C) Ember contributors. See LICENSE.
"""Test the Godot plugin in the real Godot editor, against the real `ember`.

    python3 editors/godot/tests/run.py --godot PATH --ember target/debug/ember

Nothing is downloaded. Everything runs in a temporary folder with its own home
folder and ledger, so your own Ember and Godot settings are not touched.
"""

import argparse
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile

HERE = pathlib.Path(__file__).resolve().parent


def main() -> int:
    args = argparse.ArgumentParser(description=__doc__)
    args.add_argument("--godot", required=True, help="a Godot 4.3 or newer editor")
    args.add_argument("--ember", required=True, help="the ember command to test with")
    args.add_argument("--window", action="store_true", help="open a real window (needs a screen)")
    options = args.parse_args()
    godot = str(pathlib.Path(options.godot).resolve())
    ember = pathlib.Path(options.ember).resolve()

    with tempfile.TemporaryDirectory(prefix="ember-godot-") as folder:
        root = pathlib.Path(folder)
        game, home = root / "game", root / "home"
        shutil.copytree(HERE / "game", game)
        shutil.copytree(HERE.parent / "addons" / "ember", game / "addons" / "ember")
        shutil.copytree(HERE / "driver", game / "addons" / "ember_test")
        shutil.copy(HERE / "unit.gd", game)
        (home / ".local" / "bin").mkdir(parents=True)
        shutil.copy(ember, home / ".local" / "bin" / ember.name)

        env = {k: v for k, v in os.environ.items() if not k.startswith(("XDG_", "GIT_", "EMBER_"))}
        env.update(
            HOME=str(home),
            USERPROFILE=str(home),
            APPDATA=str(home / "AppData" / "Roaming"),
            LOCALAPPDATA=str(home / "AppData" / "Local"),
            EMBER_DIR=str(root / "ember"),
            EMBER_TEST_COMMAND=str(ember),
        )
        if os.name == "nt":
            env["PATH"] = f"{ember.parent};{env['PATH']}"
        subprocess.run(["git", "init", "-q", str(game)], env=env, check=True)

        def run(name: str, seconds: int, *extra: str) -> bool:
            headless = ["--rendering-driver", "opengl3"] if options.window and name == "editor" else ["--headless"]
            done = subprocess.run(
                [godot, *headless, "--path", str(game), *extra],
                cwd=game,
                env=env,
                timeout=seconds,
                text=True,
                encoding="utf-8",
                errors="replace",
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
            )
            print(done.stdout)
            # Godot exits with 0 even when a script has an error.
            return done.returncode == 0 and f"{name}: ok" in done.stdout and "SCRIPT ERROR" not in done.stdout

        subprocess.run([godot, "--headless", "--path", str(game), "--version"], env=env, check=True)
        passed = run("unit", 60, "--script", "res://unit.gd")
        passed = run("editor", 300, "--editor") and passed
    print("PASSED" if passed else "FAILED")
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
