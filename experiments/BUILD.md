# Building look back and the time map for real

Picked on 2027-01-02. Two draft PRs against `main`, one each, look back first. The prototypes here show what each does
and their `check.py` shows how right it is. Write them in Rust in `crates/ember`; none of the Python ships.

Both only read and show. They never write to the ledger, never change a total, send nothing, and need no server change.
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

Neither merges before the owner has said yes to that PR.
