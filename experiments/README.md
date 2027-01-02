# Experiments

Ideas being tried out. Nothing here is part of Ember, changes an hour or sends anything. None of it gives a
score: it measures time, or shows a reviewer what happened so they can judge.

They share one small program that runs Ember's own rules:
`cargo build --release --manifest-path experiments/count/Cargo.toml`

All numbers below are from made-up projects and a fake model, not real people.

## [timemap](timemap): which files and lines your hours went into

`git blame` with time. The time between two commits is shared over the lines the second one added, and the page shows
how much of it is in lines you later rewrote. It splits time Ember already counted and never adds any.

`python3 experiments/timemap/timemap.py REPO --html map.html` (or `--blame FILE`)

- 10 made-up projects where the time on each file is known: 8% of the time lands on the wrong file with a commit for each
  task, 20% with one every 3 tasks, 22% with one a day. Guessing from line counts gets 26% wrong.
- So it needs regular commits. Noting on your computer which file changed when would fix that (not tried).

## [readcheck](readcheck): which of the AI's lines you have looked at

A VS Code extension. It marks the AI's new lines until they were on your screen long enough to read (0.4 s a line, shared
by what you see), and a command jumps to the next ones. Flying through a file counts as nothing.

`node --test experiments/readcheck/reads.test.js`, and `editor.test.mjs` scrolls through code in a real VS Code (code-server).

- "On screen" is not "read", and a script can scroll slowly. So it should never earn time.
- It only sees the editor. Changes read in Claude Code's or Codex's own window don't count.
- After a commit it starts again, and it tells your lines from the AI's in a very simple way. The real plugin has better code for it.

## [terminal](terminal): runs, and how many tries they took

A hook for bash and zsh. It notices when you run your program, tests or a flash to a board, and whether it failed. Then
`tries.py` can say "tests failed 4 times over 38 min, then worked". Only the kind of command is kept, never the command.

`python3 experiments/terminal/check.py target/release/ember` types into real shells. `worth.py` has the numbers.

- Where Ember can't see the keyboard (SSH), 60 made-up days went from 65% off to 17%.
- **Not safe to count as it is**: a run is easy to fake. With a limit on runs in a row it is 35% off, and still gives a
  script too much. Worth keeping as something a reviewer reads, not as time.
- It stays off in VS Code's and Cursor's terminals, where the AI's commands look like yours.

## [lookback](lookback): the hours from before you installed Ember

Reads the files Claude Code already keeps on your computer, and lets Ember's rules count them. It only prints.

`python3 experiments/lookback/lookback.py`

- 13 short sittings with the real Claude Code 2.1.358 and a fake model: all 38 prompts found, and the same hours to the
  second as Ember's hooks gave without the keyboard (`check.py`). Older versions of Claude Code weren't tried.
- Never verified time: anyone can edit those files. Claude Code deletes them after 30 days unless told otherwise.
- Waiting for "allow this?" counts as the AI working, and subagents' time is missed. Your own time isn't affected.

## Tried and dropped

A small AI on your computer (Qwen3 0.6B and 1.7B) that spots mindless prompts. On 52 made-up prompts the bigger one found
6 of 25, the smaller none. It is also a score, which Ember shouldn't give.
