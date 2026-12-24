# How accurate is Ember?

This measures it, and anyone can rerun it. It plays work sessions where the true
time is known through the real `ember` program, and compares what `ember report`
says with the truth. The numbers are in [results.md](results.md), misses included.

```
python3 scripts/accuracy/run.py                          # v0.1.1 against this folder
python3 scripts/accuracy/run.py --versions v0.1.1 main . # any git tags, branches or commits
python3 scripts/accuracy/run.py --check                  # do I get the same numbers as results.md?
```

It needs git, Rust, Python 3.10 or newer and Node 22 or newer. The first run builds each version, and
after that it takes about a minute. It uses temporary folders, so your own Ember log
and AI tool settings are not touched. The numbers are the same on every run. CI
runs `--check` on every pull request.

## How it works

1. [sessions.py](sessions.py) says what the person and the AI did, second by second.
   The true numbers come from adding up those seconds. It knows none of Ember's rules.
2. [tools.py](tools.py) turns each moment into what that AI tool really sends: a hook,
   a plugin event or a line in its session file. The shapes were recorded from the real
   programs, run with a fake model. Cursor and Antigravity need a sign-in, so theirs come
   from their documentation: those rows show what happens if the documentation is right. Where a tool sends nothing, nothing is sent here.
3. The hooks of Claude Code, Copilot, Gemini and Qwen are run by a small program with that
   tool's name ([agent.py](agent.py)), which is really killed in "It crashes or is killed".
4. [run.py](run.py) builds each version of Ember from its own source, runs its own
   `ember setup`, and gives it only the hooks that setup asked for. Then it reads
   `ember report`.

Ember is changed in two ways for this, in a copy that is thrown away: it takes the
time from the session instead of the clock, and it prints whole seconds.

## What the numbers mean

- **Your time**: every second you were typing, reading, testing or coding. Ember is
  built to stay under this when it can't tell: a long gap could be reading or lunch.
- **AI alone**: every second an AI was working and you were not. An AI that waits for
  you is not working.

An "Average miss" of 10% means a session's number was 10% too high or too low on average.

## What this does not prove

- The mixed sessions are made up. How long people read, and how often an AI asks
  something, are guesses, written in `sessions.py`. Other guesses give other numbers.
  So this compares versions of Ember. It does not say how accurate Ember is
  for a real person: that needs people who time themselves by hand.
- Two misses can cancel out. v0.1.1 looks closer to the truth in "It starts subagents" and
  "A background job finishes", but about half of what it counted there was time you were
  away: it took the AI's own messages for prompts you typed. So the results also say how
  much was counted while you were away.
- Tools that need a sign-in or a screen are not here: Amp, Droid,
  Windsurf, Junie, Freebuff and the VS Code extensions.

## Adding a case

Write a function in `sessions.py`, add it to `CASES`, run `run.py` and commit
`results.md` with it. If a tool sends something new, record it from the real program
first. Keep cases Ember gets wrong: they are the list of what to fix next.
