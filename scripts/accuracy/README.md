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
4. [desk.py](desk.py) stands in for the keyboard, the mouse and the screen, for versions of
   Ember that look at them. The real background process runs with its real rules. While the person
   is there, a key or the mouse is used every 10 seconds in a coding app. Hand edits and coding with no
   AI around are turned off: they need files that change on the real clock.
5. [run.py](run.py) builds each version of Ember from its own source, runs its own
   `ember setup`, and gives it only the hooks that setup asked for. Then it reads
   `ember report`.

Ember is changed in three ways for this, in a copy that is thrown away: it takes the
time from the session instead of the clock, it prints whole seconds, and it asks
`desk.py` when the keyboard or mouse was last used.

## Messy days

`python3 scripts/accuracy/run.py --messy` plays 180 sessions with a person who behaves less neatly
([mess.py](mess.py)): switching windows, a video or chat while the AI works, a bumped mouse, breaks with the
window still open, two screens, reading without touching anything, and closing the laptop. Its result is only
printed, and CI doesn't check it.

`--messier` does the same with [messier.py](messier.py): a screen split between shorts and the coding
tool, flipping between the two every few seconds, a phone in the hand, a game while the AI works,
prompts said out loud or written in a notes app, and trying the project on another device.

`--chaos` does the same with [chaos.py](chaos.py): a new window every 5 to 10 seconds, mid-prompt too, two
screens for most people (where they can look or scroll without bringing anything to the front), and games.

Average miss, 2026-12-29, on days no rule was chosen on (seed 90210), before and after the fixes that came out of
the [real tools lab](../real-lab/README.md):

| Days | Your time | Counted, but not your time | AI alone |
| --- | --- | --- | --- |
| messy | 9% → 8% | 16% → 14% | 6% → 5% |
| messier | 15% → 15% | 24% → 23% | 7% → 6% |
| chaos | 9% → 9% | 21% → 20% | 8% → 8% |

Average miss on your time, 2026-12-27, on days no rule was chosen on (seed 52000):

| Days | Before | With "a use over another app while the AI works doesn't count" |
| --- | --- | --- |
| messy | 9% | 9% |
| messier | 18% | 16% |
| chaos | 12% | 9% |
| chaos, people with two screens | 13% | 9% |

Average miss on your time, 2026-12-25, on days no rule was chosen on (seed 41000):

| Days | Before | With the app under the mouse and short browser trips |
| --- | --- | --- |
| messy | 10% | 9% |
| messier | 30% | 19% |

What is left on the messier days is mostly shorts and videos in the minutes before a prompt, which rule 3 takes for
reading, and reading with the hands off.

- Only watching the AI work is not your time here. That is a choice, and it moves the numbers a lot.
- The mess is a guess about people, written down before any score was seen. Don't change it to get a better one.
- To choose a rule, look at some days (`--messy 1000`), then judge it once on days you haven't looked at
  (`--messy` with another number).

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
- The keyboard and mouse use is the best case: regular, always in a coding app, nothing while
  away, and the desktop app open for Codex. With a use every 30 or 50 seconds instead, the average
  miss on your time was 7% and 6% (measured once, on 2026-12-24). In real life people test in a browser, which
  doesn't count, and touch the mouse while they wait, which does.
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
