# Reviewing receipts

For people checking submitted hours, such as a program reviewer. You do not need
Ember installed to read a receipt page.

## What you are looking at

A receipt page (`/s/<id>`) is one project's proof for a time window: the unbroken
run of log entries, plus the git commits made in the window. The same data is at
`/api/submissions/<id>` as JSON.

The page has a small table of credited time per tool. Tool names are whatever the
client wrote, so any the server doesn't know (anything but `claude-code`, `codex`,
`copilot`, `cursor`, `gemini`, `git`, `opencode`, `qwen`, `amp`, `antigravity`, `droid`, `windsurf`, `vscode`, `cli`) is marked "unknown tool, reported by the client".
Treat that as a question to ask, not as proof of anything.

The server did these checks itself, without trusting the client:

1. **Chain.** Every entry carries the hash of the one before. Editing, removing or
   reordering an entry breaks it.
2. **Recompute.** It re-ran the credit rules ([how-time-is-counted.md](how-time-is-counted.md))
   on the events shown and compared the result to the hours claimed.
3. **Anchors.** It compared the entries to the log heads the person synced
   earlier. A log rebuilt after the fact does not match what the server saw. Entries
   the server had already counted cannot carry a timestamp later than that sync,
   which catches faked clocks.
4. **Flags.** It listed anything a person should look at.

Only a receipt whose chain holds and that has **no flags** counts as verified time
on the person's profile. Flagged receipts are still readable.

## Flags

A flag is a question, not a verdict.

| Flag | What to look at |
| --- | --- |
| Log chain broken at entry N | The log was edited or has gaps. Serious. |
| Events outside the submitted window | Usually imported history. Check the dates. |
| Claims X min but the log supports Y min | The claim is higher than the rules allow. |
| Many generic prompts | 6+ prompts and over a third were short and named nothing ("continue", "make it better"). |
| N of M prompts reuse about half of one prompt's subject words | Over half the prompts (10 or more with a bag) each share about half their content words with one prompt: the same request, reworded (salted MinHash). Prompts with under 3 content words, and common words, are ignored. Time is held until cleared. |
| N prompts have a SimHash but no MinHash | Prompts logged after 2026-12-18 with a `sim` but no `bag`: an old client, or the bag was stripped. Time is held until cleared. |
| N prompts are all of similar length | 15 or more prompts within 20% of one length. Hand-written prompts vary far more. Time is held until cleared. |
| N of M edits report the same diffstat down to the byte | Over 40% of 12 or more measured edits share one exact (added, removed, bytes). Real edits don't repeat. Time is held until cleared. |
| N of M prompts are near-duplicates | Over 30% of the prompts have a near-twin (same words, salted SimHash within 3 bits). Probably one prompt sent in a loop. |
| The N commits show only X changed lines | Measured edits claim 400+ lines (over 8x the commits) or 3+ hours of credit with over 10 minutes per committed line. Commit sizes are counts from the client; check a hash against the repo. Time is held until cleared. |
| N of M prompts came from non-interactive runs | Most prompts were logged under `claude -p`, `codex exec` or `CI`: a script, not someone at a keyboard. Time is held until cleared. |
| Over an hour with no commits | Could be research or design. Ask what was made. |
| AI ran alone more than 4x as long as the person worked | Mostly watching an agent. |
| No hand edits at all | 20+ actions and every change came through the AI. Fine for some work, worth asking about. |
| Entry N differs from the one this account synced earlier | The log was rewritten after a sync. Serious. |
| Entries timestamped after the server had received them, or in the future | The computer's clock was changed. |
| Activity is unusually regular, or repeats the same pattern every N s | Events on an even beat, or a loop of 2 to 4 actions. Looks scripted. |
| A day claims over 16 hours of credit | Held until a reviewer clears it. Honest marathons can trip this. |
| Over 6 hours of credited time with no break of 20 minutes or more | People stop for food and rest. Held. |
| Another account synced this same log first, or both presented the same log | One account is a copy. The copy is held; when neither synced it first, both are. |

**Every flag holds.** While a receipt has any flag above, the server keeps its
time out of verified time until a reviewer clears it. Flags are not accusations: an
honest long day can trip the rhythm, 16-hour or no-break rows, and a person looks
before anything is paid.

## Time claimed twice

Verified time counts each real minute once across all of the account's receipts and
projects. A note like "N min overlap an earlier receipt for another project" means
those minutes are already counted on the earlier receipt and are not counted again
here. It is not a flag: the totals are right. Receipts submitted in a different
order, or the same hours under new project names, cannot add up to more than the
clock had.

## A quick audit

1. Open the page. Is the chain OK, and are there flags?
2. Compare *claimed* hours with *recomputed* hours. They should match or the claim
   should be lower.
3. Look at the commits. Do the subjects and times match what the project shows?
4. Look at the shape of the session: prompts spread over the window, with
   edits, tests and commits, looks different from one prompt and hours of waiting.
5. Open the project's repository and check that its history lines up.

## What a receipt cannot prove

It proves the log was not changed after the fact and that the hours follow the
rules. It cannot prove the person was at the keyboard or that they wrote the
prompts themselves. That is why the flags exist and why a person decides.

## Checking by hand

Receipts are plain JSON. The hash-chain and credit code is small and in
[`crates/ember-core`](../crates/ember-core/src): `ledger.rs` (chain),
`credit.rs` (rules), `receipt.rs` (checks and flags).
