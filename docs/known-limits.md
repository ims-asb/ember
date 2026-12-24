# What's honest about Ember

Ember makes inflating hours harder and leaves a trail. It does not make it
impossible. This page lists what it cannot do, what is not proven yet, and what is
not finished. Each line was checked against `main`.

## What it cannot stop

- **Faking work on your own machine.** The log is hash-chained and the server seals
  it at each sync, so nobody can edit or backdate it afterwards. But a log of
  made-up activity, written live, looks like a log of real activity. No tracker
  that runs on the person's computer can fix that.
- **A script that really changes a file each time.** Rule 9 ignores edits that
  change zero lines, so the plain "touch a file every two minutes" cron earns
  nothing. A cron that really edits a file each time (with a bit of random timing)
  looks like a person typing. The regular-rhythm and "no 20-minute break in 6 hours"
  holds catch crude versions. A careful one is only caught by a reviewer looking at
  the receipt and the repository.
- **A script that sends long prompts and also edits.** Typing time for prompts sent
  while the agent runs has a 10 minute allowance that hand work fills up again. Faking
  an edit now and then gets it filled once an hour, so such a script gains up to about
  10 minutes an hour over a plain loop. One that hops between folders shows more time
  on its own computer, and its receipts are held after 30 minutes of it in a day.
- **An AI tool Ember doesn't know, with hand edits on.** `ember auto on hand-edits`
  leaves out changes made while a known agent works. Small edits by a tool with no
  Ember hook or log reader look like typing. A script that writes new lines of code
  every minute does too, the same as in the point above.
  So does a program that keeps rewriting a text file in the repository (a JSON
  database, test snapshots) while you are away, for up to 30 minutes after the last
  AI event. Put such files in `.gitignore`.
  The watcher never connects to servers you added over SSH, so an agent on a server
  that edits a folder shared with this computer can look like you too.
- **Scripted Pi and Hermes runs.** `pi -p` and `hermes chat -q` leave the same log as typing,
  so their prompts count. A reviewer gets a note when a receipt has 10 or more prompts from them.
- **Paraphrased prompts.** The generic-prompt cap covers prompts of 4 words or fewer
  that name nothing ("continue"). A five-word paraphrase ("continue with the next
  one") is not generic under that rule. Repeats and reworded loops are caught by
  holds instead (near-duplicate prompts, prompts that keep reusing the same subject
  words, prompts all of one length), which hold the time rather than
  cap it. A script that changes both its words and its length each time gets past
  them. `rt03_...` stays ignored on purpose for the 5-word case.
- **Many project names, one receipt.** The caps run on each project a stretch was
  logged under. Someone who logs under ten made-up names gets each cap ten times, and
  `ember move` can then bring it all onto one receipt with no hold (143 min instead of
  37 in one test). Every move is a note the reviewer sees.
- **A made-up Kindle timelapse.** `ember kindle verify` catches a frame that was
  edited, removed or reordered. But the hashes use no secret key and nothing is
  sent to a server, so someone can build a whole new chain from their own pictures.
  It also cannot tell if the last frames were cut off the end, unless you compare
  the `head_hash` from `ember kindle receipt` with one you shared earlier.
  A Kindle video helps a reviewer look at the work. It is not proof by itself.
- **Splitting work over a server to dodge checks.** Events read over SSH (`@ssh`) skip
  the "clock went backwards" hold, as Codex's do, and each computer salts its prompt
  hashes differently, so the same prompt sent once here and once on a server is not
  seen as a repeat. Repeats on the same computer still are, and late entries are
  still left out of verified time.
- **Browser ticks from a script.** A tick says someone was on a page and nothing
  about what they made, and a script can write the same event. Runs of up to an
  hour count once in the rhythm check, so a script that pauses every hour is not
  held. Over 30 minutes of ticks that are also over half a receipt's credit get a
  note for the reviewer.
- **Hours that were never at a keyboard.** A receipt proves the log was not changed
  and the hours follow the rules. It cannot prove who typed the prompts.
- **Hours of edits over commits that changed almost nothing.** These are only
  noted (first and in bold for the reviewer), not held, so honest work on images,
  docs or a long debug is not zeroed. `rt22b_...` stays ignored on purpose.

## What holds time, and the cost of it

Scripted-looking rhythm, a day over 16 hours, over 6 hours with no 20-minute break,
reworded or uniform prompts, repeated diffstats, and a log another account synced
first are *holds*. The receipt's time stays out of
verified time. An honest long day can trip one. That is
the price of not paying out on scripts automatically.

Generic prompts, no commits, the AI running alone, no hand edits and many hours over
few committed lines are notes: they never hold time. A reviewer of
a program the person is in can release a hold about how the work looks, with a written
reason. Holds about the log, the clock or a copied log can't be released.

A program key says which program is asking, not which person: the reviewer types their
name. Ember refuses the receipt owner's own username, but someone who holds the key could
type another name. Give the key only to reviewers. A release counts only in the program
that made it, can be undone, and is logged both times.

## Not proven yet

- Nobody has used it on a real program. No program has adopted it.
- The credit rules have never been calibrated against a large group of real people.
- Claude Code, Codex, Gemini CLI, Qwen Code, opencode, Copilot CLI, Pi, Cline CLI, Kilo CLI,
  Hermes and the git hook are run for real against a fake model
  (`scripts/real-tools/run.py`). Cursor, Amp, Antigravity, Droid, Windsurf, Junie, Freebuff and the VS
  Code extensions need a sign-in or a screen, so they are only tested against fixtures.
- It has not been run on a real Windows laptop or an old machine.
- Hack Club sign-in has not been shown against the real Hack Club Auth.
- The server's cost and speed numbers come from a load test whose write-up is in an
  open pull request (#22), not in `main`. No running server is confirmed yet, so
  there is no production number.
- Kindle's `--app` (picture only the apps you name) works on Linux with X11 only.
  It was tested on a virtual screen with no window manager, not on a real desktop.
  The app list is not part of the hash chain, so a reviewer cannot tell from the
  log whether a session was limited to one app.
- Kindle has only been tested on Linux. The macOS and Windows screenshot paths come
  from reading the code, not from a run.

## Not finished

- **Kindle needs v0.1.1 or newer.** `ember update` gets the latest release.
- **Kindle pictures stay on your computer.** `ember receipt --kindle NAME` adds a
  summary (counts, times and a hash) to a receipt, never pictures or video. The
  server cannot check that summary, and it changes no hours. If a program wants to
  see the timelapse, you share the video by hand. A server older than this
  feature drops the summary without saying so, and a receipt still needs tracked
  AI or editor time, so a timelapse alone cannot make one.
- **CI runs on GitHub Actions** (fmt, clippy, tests, installers on Linux, macOS
  and Windows). Run the same checks by hand before a pull request:
  `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`
  and `cargo test --workspace`.
- Editor tracking through Ember replaces Hackatime. Ember can instead read your daily totals from Hackatime (`ember auto on hackatime`). They are shown apart and not checked by Ember.
- The browser extension works on macOS and Linux only.
- Plain syncs are self-reported: they show on the public profile as logged time.
  Only a receipt (with its checks) adds *verified* time.
- Receipts include commit subjects. Receipt pages hide your other projects.
- Reviewer sign-in uses a shared program key, not a login per reviewer.
