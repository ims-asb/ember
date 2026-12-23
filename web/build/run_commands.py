"""Run every `ember` command shown on the site against a real build.

    cargo build -p ember --bin ember
    python3 web/build/run_commands.py target/debug/ember

check.py reads the argument definitions; this asks the program itself. Each
command runs with a made-up flag added at the end. Ember checks its arguments
before it does anything, so a command it accepts stops on that flag, and one
with a wrong subcommand or flag stops earlier with a different message.
Nothing is written or sent.

Ember looks at flags before it looks at setup targets and some subcommands,
so this catches made-up commands and flags, and check.py catches made-up
targets and subcommands. Use both. It
runs with a throwaway HOME. Placeholders like NAME or YOUR-SERVER get a
sample value first.
"""
import os
import re
import shlex
import subprocess
import sys
import tempfile

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import check  # noqa: E402

PROBE = "--zz-not-a-flag"

SAMPLES = [
    (r"https://YOUR-SERVER\S*", "https://example.invalid"),
    (r"<[^>]+>", "sample"),
    (r"\b[A-Z][A-Z0-9_-]{2,}\b", "sample"),
]


def commands():
    out = set()
    for p in check.pages():
        g = check.Grab()
        g.text = open(os.path.join(check.SITE, p), encoding="utf-8").read()
        g.feed(g.text)
        out |= check.commands_in(g.code)
    return sorted(out)


def argv(cmd):
    for pat, val in SAMPLES:
        cmd = re.sub(pat, val, cmd)
    try:
        words = shlex.split(cmd)
    except ValueError:
        words = cmd.split()
    args = []
    for w in words[1:]:
        if w in ("|", ">", ">>", "&&", ";", "||") or w.startswith((">", "|")):
            break
        w = w.strip("[]")
        if "|" in w and w.startswith("--"):  # "--a|--b" means either
            w = w.split("|")[0]
        if w in ("[", "]", "...", "…"):
            continue
        args.append(w)
    return [a for a in args if a]


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    exe = os.path.abspath(sys.argv[1])
    bad, unsure = [], []
    cmds = commands()
    with tempfile.TemporaryDirectory() as home:
        env = {"PATH": os.environ.get("PATH", ""), "HOME": home, "EMBER_NO_UPDATE_CHECK": "1"}
        for cmd in cmds:
            if re.fullmatch(r"ember (--version|\d+\.\d+\.\d+)", cmd):
                continue  # the version check and its output
            args = argv(cmd)
            full = [exe] + args + [PROBE]
            try:
                r = subprocess.run(full, env=env, cwd=home, capture_output=True, text=True, timeout=20)
            except subprocess.TimeoutExpired:
                bad.append(f"{cmd}: timed out")
                continue
            out = (r.stderr + r.stdout).strip()
            if "not logged in yet" in out:
                unsure.append(cmd)  # account commands check the sign-in first
                continue
            if r.returncode == 0 or PROBE not in out:
                first = out.splitlines()[0] if out else f"exit {r.returncode}"
                bad.append(f"{cmd}: {first}")
    for b in bad:
        print(b)
    if unsure:
        print("Not checked here, because they need a sign-in first (check.py still reads their flags):")
        for u in unsure:
            print("  " + u)
    print(f"{len(cmds)} commands, {len(bad)} refused, {len(unsure)} need a sign-in")
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
