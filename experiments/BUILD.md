# Building the four ideas for real

Picked on 2027-01-02. Four draft PRs against `main`, one each, in this order. The prototypes here show what each does
and their checks show how right it is. Write them in Rust in `crates/ember` (the read check in `editors/vscode`); none of
the Python ships.

None of them ever adds time, changes a total or gives a score. 1 and 2 only read and show: no ledger writes, nothing
sent, no server change. 3 and 4 also put a short summary on a receipt, only when the person asks for it.
New commands go in `args.rs`, the help text, `docs/`, and `docs/privacy.md` gets a line on what is read.

## 1. `ember lookback`

Shows the hours from before Ember, from Claude Code's session files (`tokens.rs` already finds the folder).

- Turn each file into events as [lookback.py](lookback/lookback.py) does, then run `ember_core::credit` on them. Use what is
  there: `claude_code::without_automatic`, `hooks::answer_stats`, `control::logged_project`, `commits::names_ai`.
- Stop at the ledger's first entry, so no hour shows twice. Leave out excluded folders (`control`).
- `ember setup` says it once when there is something: "Before Ember: 12h 40m over 9 days. `ember lookback` shows it."
- Always labelled "from before Ember, not verified". Not in `ember report`, goals, streaks, sync, receipts or the profile.
- Easy to get wrong: a prompt typed while it works is an `attachment` of type `queued_command`, not a message. Going on with
  a session copies old messages. A file can end mid-turn (killed). `isSidechain` and `isMeta` lines aren't you. Older versions
  have no `origin`. Folders may be gone. Files can be hundreds of MB, so read line by line.
- Known gaps, say them in the docs: waiting for "allow this?" shows as AI time, and subagents' time is missed.
- Done when a test plays one session through the hooks and through its file and gets the same hours, and
  `scripts/real-lab/run.py claude-code` with [check.py](lookback/check.py) still matches.

## 2. `ember map`

Opens a private page like `ember explain --web` does (`explain_page::write`): which files and lines your hours went into,
and how much was rewritten. `--project NAME`, `--out FILE`, and `ember map FILE` for the blame view in the terminal.

- Same sharing rule as [timemap.py](timemap/timemap.py), on `ember_core::explain` over `store::load_filed()`. The parts must
  add up to the project's total, with a line for what isn't committed yet.
- Leave out generated files with the list `handedits.rs` has. Follow renames (the prototype doesn't). Show commit subjects
  as text, never as HTML. Big repositories: blame only the files shown, and say so when something is cut.
- With fewer than about one commit for each 2 hours counted, the page says it is a rough guess (22% on the wrong file with
  one commit a day, 8% with one for each task).
- It stays on the person's computer. Showing it to reviewers would send file names, so that is a separate decision.
- Done when a test with known seconds for each file passes, and the page works at 390 px wide, in dark mode and by keyboard.

## 3. Read check, in the VS Code plugin

Marks the AI's new lines until they were on screen long enough to read, with a count in the status bar and a command that
jumps to the next ones. Start from [reads.js](readcheck/reads.js) and its tests.

- Tell your lines from the AI's with what the plugin has (`typing.js`, `edits.js`), not the prototype's one-letter test.
- After a commit the prototype starts again. Keep the counts for what was just committed.
- A setting turns the marks off. Nothing is marked in an excluded folder or while Ember is paused.
- Say "on your screen", never "read" or "understood": that is all it knows. It doesn't see what is read in an AI tool's own
  window, and the setting, the docs and the receipt say so.
- Keep per project and day only: how many AI lines, how many were on screen. No file names, no code.
- Big files and diffs: don't compare the whole text twice a second as the prototype does.
- Done when its unit tests pass and `editor.test.mjs` shows that flying through a file counts as nothing.

## 4. Tries, from the terminal

Notices when you run your program, tests or a flash to a board in bash or zsh, and whether it failed. `ember tries` shows
"tests failed 4 times over 38 min, then worked". Start from [hook.sh](terminal/hook.sh) and [tries.py](terminal/tries.py).

- **It must not log a `test_run`**, as the prototype does, or any event that earns, carries on or refills anything. Runs
  are too easy to fake. Keep them in a file of their own.
- `ember setup terminal --write` adds one line to `~/.bashrc` or `~/.zshrc`, and `--remove` takes it out. Off by default.
- Never the command: only test, run, build or flash, the time, how long, and failed or not.
- Stay off in VS Code's and Cursor's terminals and inside AI tools, where the AI's commands look like yours.
- It must not slow the prompt down, break `$?`, or replace someone's own `DEBUG` trap or `PROMPT_COMMAND` (the prototype
  replaces the trap). Try it with the bash 3.2 that macOS has.
- Done when [check.py](terminal/check.py) passes for the real thing, and a log with and without tries gives the same hours.

## On a receipt (3 and 4)

`ember receipt --tries` and `--read-check` add a summary the way `--kindle` does: a few numbers, shown before sending, marked
"reported by this computer, not checked". Never a hold, never a reason to release one, and no hours. The server has to be
updated before a client release with it.

None of these merges before the owner has said yes to that PR.
