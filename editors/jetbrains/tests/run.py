#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
# Copyright (C) Ember contributors. See LICENSE.
"""Test the plugin in a real JetBrains editor on Linux or Windows, against the real `ember`.

    ./gradlew buildPlugin driverJar
    python3 tests/run.py --ide /path/to/idea --ember ../../target/debug/ember

It presses real keys, so it needs a screen of its own with a window manager:
don't use the computer while it runs, or give it a virtual screen (see README.md).
Nothing is downloaded. Everything runs in a temporary folder with its own home
folder and ledger, so your own Ember and editor settings are not touched.
"""

import argparse
import base64
import json
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile
import time
import zipfile

HERE = pathlib.Path(__file__).resolve().parent
WINDOWS = os.name == "nt"
EXE = ".exe" if WINDOWS else ""
BUILD = HERE.parent / "build"
# Words in the test project that must never reach Ember's files.
SECRETS = ["Secret", "private", "Notes", "Diary", "src"]
TIMEOUT = 420


def main() -> int:
    args = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    args.add_argument("--ide", required=True, type=pathlib.Path, help="the folder of the editor, with bin and lib in it")
    args.add_argument("--ember", required=True, type=pathlib.Path, help="the ember command to test with")
    args.add_argument("--keep", type=pathlib.Path, help="put the temporary files here, and leave them")
    options = args.parse_args()

    if options.keep:
        options.keep.mkdir(parents=True)
        return test(options.keep.resolve(), options)
    with tempfile.TemporaryDirectory(prefix="ember-jetbrains-", ignore_cleanup_errors=True) as folder:
        return test(pathlib.Path(folder).resolve(), options)


def test(root: pathlib.Path, options: argparse.Namespace) -> int:
    ide, ember = options.ide.resolve(), options.ember.resolve()
    game, home, plugins = root / "game", root / "home", root / "plugins"
    shutil.copytree(HERE / "game", game)
    shutil.copytree(HERE / "elsewhere", root / "elsewhere")
    (home / ".local" / "bin").mkdir(parents=True)
    shutil.copy(ember, home / ".local" / "bin" / f"ember{EXE}")
    # Ember.js has a command with the same name. The plugin must see that it isn't Ember.
    other = root / "ember-js" / "ember"
    other.parent.mkdir()
    other.write_text('#!/bin/sh\necho "$@" >> "$0.log"\necho "ember-cli: 5.12.0"\n')
    other.chmod(0o755)
    plugins.mkdir()
    (built,) = (BUILD / "distributions").glob("*.zip")
    with zipfile.ZipFile(built) as archive:
        archive.extractall(plugins)
    (driver,) = (BUILD / "driver").glob("*.jar")
    (plugins / "driver" / "lib").mkdir(parents=True)
    shutil.copy(driver, plugins / "driver" / "lib")

    options_folder = root / "config" / "options"
    options_folder.mkdir(parents=True)
    # Otherwise the editor asks whether to trust the project.
    (options_folder / "trusted-paths.xml").write_text(
        '<application><component name="Trusted.Paths"><option name="TRUSTED_PROJECT_PATHS"><map>'
        f'<entry key="{game.as_posix()}" value="true"/></map></option></component></application>'
    )
    # A new install opens "What's New" over the file the test types in.
    (options_folder / "updates.xml").write_text(
        '<application><component name="UpdatesConfigurable">'
        '<option name="WHATS_NEW_SHOWN_FOR" value="999" /></component></application>'
    )
    (root / "idea.properties").write_text(
        f"idea.config.path={root.as_posix()}/config\nidea.system.path={root.as_posix()}/system\n"
        f"idea.plugins.path={plugins.as_posix()}\n"
    )
    (root / "vmoptions").write_text(
        "-Xmx1500m\n-Djava.awt.headless=false\n-Dnosplash=true\n"
        "-Djb.consents.confirmation.enabled=false\n-Djb.privacy.policy.text=<!--999.999-->\n"
        "-Didea.initially.ask.config=never\n-Dide.show.tips.on.startup.default.value=false\n"
        f"-Duser.home={home.as_posix()}\n-Didea.log.path={root.as_posix()}/log\n"
    )

    env = {k: v for k, v in os.environ.items() if not k.startswith(("XDG_", "GIT_", "EMBER_", "JAVA_", "JDK_"))}
    env.update(
        HOME=str(home),
        PATH=f"{other.parent}{os.pathsep}{env['PATH']}",
        EMBER_DIR=str(root / "ember"),
        EMBER_TEST_COMMAND=str(ember),
        EMBER_TEST_RESULT=str(root / "result.txt"),
        USERPROFILE=str(home),
    )
    # Each editor reads variables with its own name.
    for name in ("IDEA", "PYCHARM"):
        env[f"{name}_PROPERTIES"] = str(root / "idea.properties")
        env[f"{name}_VM_OPTIONS"] = str(root / "vmoptions")
    launchers = [ide / "bin" / (f"{n}64.exe" if WINDOWS else n) for n in ("idea", "pycharm")]
    launcher = next(p for p in launchers if p.exists())
    git = ["git", "-c", "user.name=Test", "-c", "user.email=test@example.invalid", "-C", str(game)]
    # Ember excludes whole projects, so the excluded folder is one of its own.
    subprocess.run(["git", "init", "-q", str(game / "private")], env=env, check=True)
    subprocess.run([*git, "init", "-q"], env=env, check=True)
    subprocess.run([*git, "add", "src"], env=env, check=True)
    subprocess.run([*git, "commit", "-q", "-m", "start"], env=env, check=True)

    result = root / "result.txt"
    with open(root / "output.txt", "wb") as output:
        editor = subprocess.Popen(
            [str(launcher), str(game)], env=env, stdout=output, stderr=subprocess.STDOUT, start_new_session=True
        )
        until = time.monotonic() + TIMEOUT
        while not result.exists() and editor.poll() is None and time.monotonic() < until:
            time.sleep(0.5)
        time.sleep(0.5)
        editor.terminate()
        try:
            editor.wait(20)
        except subprocess.TimeoutExpired:
            editor.kill()
    report = result.read_text() if result.exists() else "the editor stopped, or took too long\n"
    part = pathlib.Path(f"{result}.part")
    if not result.exists() and part.exists():
        report = part.read_text() + report
    print(report, end="")
    picture = pathlib.Path(f"{result}.jpg")
    if picture.exists():
        print("PICTURE", base64.b64encode(picture.read_bytes()).decode())
    passed = report.endswith("\nok\n")

    for file in (root / "ember").rglob("*"):
        text = file.read_bytes() if file.is_file() else b""
        # `ember exclude` keeps the path it was given in its own settings.
        for word in SECRETS if file.name != "control.json" else []:
            if word.encode() in text or word in file.name:
                print(f"  FAIL  {word!r} is in {file.name}")
                passed = False
    asked = pathlib.Path(f"{other}.log")
    # On Windows the plugin looks for ember.exe, so the script is never asked.
    if not WINDOWS and (not asked.exists() or asked.read_text().split() != ["--version"]):
        print("  FAIL  another program called ember must be asked its version once, and nothing else")
        passed = False
    ledger = root / "ember" / "ledger.jsonl"
    fields = {k for line in ledger.read_text().splitlines() for k in json.loads(line)["event"]} if ledger.exists() else set()
    print("  fields in the events:", ", ".join(sorted(fields)))
    verify = subprocess.run([str(ember), "verify"], env=env, text=True, capture_output=True)
    print("  ember verify:", (verify.stdout + verify.stderr).strip().splitlines()[0])
    passed = passed and verify.returncode == 0
    print("PASSED" if passed else "FAILED")
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
