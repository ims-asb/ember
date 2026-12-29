# The real tools lab

`scripts/accuracy` plays invented events through Ember. This plays real programs. It starts
Claude Code, Codex, Copilot and others in real windows on an invisible screen, types into them
like a person, and lets a fake model decide how long the AI works. Then it compares what
`ember report` says with what really happened. The numbers are in [results.md](results.md),
misses included.

```
python3 scripts/real-lab/run.py                          # every tool and scene
python3 scripts/real-lab/run.py codex --scenes chat killed
python3 scripts/real-lab/run.py --terminal-only          # as over SSH: Ember can't see keyboard or screen
python3 scripts/real-lab/run.py --again FOLDER           # read the same sittings with the Ember built now
python3 scripts/real-lab/run.py --table BEFORE AFTER     # the tables in results.md, from two folders
```

It runs in real time. A sitting takes 4 to 9 minutes, and 20 at a time (`--jobs 20`) take about
50 minutes for all 120. So it isn't part of CI.
Don't run `scripts/accuracy/run.py` at the same time: both build Ember in the same folder. To play an older
Ember, build it and pass `--ember PROGRAM --version GIT_REF`.

## What it needs

Linux with `Xvfb`, `xterm`, `openbox`, `xdotool`, git, Rust, and Python 3.10 with `pyte`. The
tools have to be on the `PATH`; one that isn't is skipped:

```
npm install @anthropic-ai/claude-code @openai/codex @github/copilot opencode-ai @google/gemini-cli \
  @qwen-code/qwen-code @kilocode/cli @mariozechner/pi-coding-agent cline
```

Hermes comes from its own installer. No account and no key is needed: every tool gets a
home folder of its own with a made-up key, and talks to a model on this computer.

## How it works

1. [scenes.py](scenes.py) is what the person does: 13 scenes, from a plain chat to closing the
   window while the AI works. It writes down when they typed, read and answered. That is the
   true "your time".
2. [model.py](model.py) is the fake model. Each prompt names a plan ("think 15 seconds, run a
   command for 20, answer"), and the model keeps to it. What it was asked and when gives the
   true "AI alone": the AI works and you don't. Waiting for your answer or your yes isn't work.
3. [screen.py](screen.py) is the computer: an X server for each sitting, a window manager, real
   key presses, mouse moves and the wheel. Ember's background process looks at it like at any desktop.
4. [tools.py](tools.py) sets each tool up: which model it talks to, how it asks for a yes, how
   you interrupt it. Ember is connected the way anyone does it, with `ember setup`.
5. [run.py](run.py) plays, and reads `ember report` and `ember explain` at the end.

Every sitting keeps its folder: the home folder with Ember's log, what the model saw, the true
times and what `ember explain` said. That is where to look when a number is off.

## What it can't tell

- The scenes are short and full of the hard cases, so a percentage here is much worse than on
  a normal day. `scripts/accuracy` is for that.
- Only the Linux desktop. macOS and Windows look at the keyboard and the windows their own way.
- Real models are less regular, and the tools' cloud features, sign-ins and editor
  extensions aren't used.
- The person moves the mouse or scrolls every 6 to 18 seconds while they read. Someone who reads for
  minutes without touching anything looks the same as someone who left, to Ember and to anyone.
