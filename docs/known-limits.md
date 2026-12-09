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
- **Paraphrased prompts.** The generic-prompt cap covers prompts of 4 words or fewer
  that name nothing ("continue"). A five-word paraphrase ("continue with the next
  one") is not generic under that rule. Repeats and reworded loops are caught by
  holds instead (near-duplicate prompts, prompts that keep reusing the same subject
  words, prompts all of one length), which hold the time rather than
  cap it. A script that changes both its words and its length each time gets past
  them. `rt03_...` stays ignored on purpose for the 5-word case.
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
few committed lines are notes: they never hold time. There is no way to clear a hold yet.

## Not proven yet

- Nobody has used it on a real program. No program has adopted it.
- The credit rules have never been calibrated against a large group of real people.
- The tool hooks (Cursor, Copilot, Gemini, opencode, Qwen, Amp, Antigravity, Droid, Windsurf) are
  tested against fixtures and unit tests, not seen working in each real tool.
- It has not been run on a real Windows laptop or an old machine.
- Hack Club sign-in has not been shown against the real Hack Club Auth.
- The server's cost and speed numbers come from a load test whose write-up is in an
  open pull request (#22), not in `main`. Nothing is deployed, so there is no
  production number.

## Not finished

- **No release is published.** The install scripts need a `v*` release, so today you
  build from source ([install.md](install.md)).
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
