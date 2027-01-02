# Reviewing receipts

For people checking submitted hours, such as a program reviewer. You do not need
Ember installed to read a receipt page.

## What you are looking at

A receipt page (`/s/<id>`) is one project's proof for a time window: the unbroken
run of log entries, plus the git commits made in the window. The same data is at
`/api/submissions/<id>` as JSON.

The page has a small table of credited time per tool. Tool names are whatever the
client wrote, so any the server doesn't know (anything but `claude-code`, `codex`,
`copilot`, `cursor`, `gemini`, `git`, `opencode`, `qwen`, `amp`, `antigravity`, `droid`, `windsurf`, `junie`, `vscode`, `cli`) is marked "unknown tool, reported by the client".
Treat that as a question to ask, not as proof of anything.
`@ssh` after a name means it ran on a server the person reached over SSH ([remote-servers.md](remote-servers.md)).
`@wsl` means it ran inside WSL on the person's Windows computer ([wsl.md](wsl.md)).

The page opens with the verified time, what was claimed, and a strip of the last day.
Under that is the **reviewer card**: the holds and notes, then one list of
facts, then text to paste.

- Rows marked "reported by the submitter", "from the submitter's git" or "from the
  submitter's computer" are the submitter's word: commits, commit sizes, test run
  evidence and the non-interactive mark. The server checked the rest: the chain,
  the hours under the rules, matches with earlier syncs, seals, and the time it saw
  within 6 hours.
- A "Kindle timelapse" block appears only when the submitter added one. It is
  counts, times and a hash from their computer, not checked, with no pictures.
  It changes no hours. Ask them for the video if you want to watch it.
- A "Read check" block appears only when the submitter added one. It says how many
  AI lines were on their screen in VS Code before they committed them. It comes from
  their computer, not checked, and changes no hours. A low number isn't a fault:
  they may have read the code in the AI tool or on GitHub. Ask them about the code.
- A "Terminal tries" block appears only when the submitter added one. It says how
  often their program, tests, builds or board flashes ran and failed in their own
  terminal, like "tests failed 4 times over 38 min, then worked". It comes from their
  computer, not checked, and changes no hours. It is something to ask about ("what was
  wrong with the tests?"), not a grade: few failures aren't a fault.
- Hours show as hours and minutes, then hours with two decimals.
- A check that did not run says "not checked" (the rhythm check needs 21 actions,
  the commit size check needs commit sizes).
- Verified time says "held" when a hold stops it. On a program's own review page it says
  "hold released" after a reviewer of that program released it.
- The text to paste is for the field "Optional - Override Hours Spent
  Justification" in a program's own YSWS Airtable base (it reaches the Unified
  YSWS DB as "Override Hours Spent Justification"). It lists the
  project, the window in UTC, the hours, prompts, commits, the server's checks and
  every note in full, and the receipt link. A held receipt has no paste text, unless
  your program approves it anyway with a reason (below).
- **A held receipt you approved with a reason** gets a text of its own on your review
  page, in your list and in your CSV: it says Ember held it, lists each hold, and
  gives the hours you approved and your reason. Only your program sees it. Approving
  more than the verified time on any other receipt adds the same hours and reason.
  Paste the text unchanged, so the project can be counted as tracked with Ember.
- The same card, folded, is on each submission on the program reviewer page.

The server did these checks itself, without trusting the client:

1. **Chain.** Every entry carries the hash of the one before. Editing, removing or
   reordering an entry breaks it.
2. **Recompute.** It re-ran the credit rules ([how-time-is-counted.md](how-time-is-counted.md))
   on the events shown and compared the result to the hours claimed.
3. **Anchors.** It compared the entries to the log heads the person synced
   earlier. A log rebuilt after the fact does not match what the server saw. Entries
   the server had already counted cannot carry a timestamp later than that sync,
   which catches faked clocks.
4. **Holds and notes.** It listed what holds the time and what is only a note.

Only a receipt whose chain holds and that has **no holds** counts as verified time
on the person's profile. Held receipts are still readable.

## Holds and notes

A hold stops verified time. A note is shown to the reviewer and never stops time.
Neither is a verdict.

### Holds

| Hold | What to look at |
| --- | --- |
| Log chain broken at entry N | The log was edited or has gaps. Serious. |
| Events outside the submitted window | Usually imported history. Check the dates. |
| N entries are timestamped earlier than entries before them | The clock went backwards, or the log was put together out of order. Entries from tools read after the fact (Codex, Pi, Hermes, Freebuff, Cline, Roo Code, Kilo Code, and any tool ending in `@ssh` or `@wsl`) are skipped. |
| Claims X min but the log supports Y min | The claim is higher than the rules allow. |
| N of M prompts reuse about half of one prompt's subject words | Over half the prompts (10 or more with a bag) each share about half their content words with one prompt: the same request, reworded (salted MinHash). Prompts with under 3 content words, and common words, are ignored. |
| N prompts have a SimHash but no MinHash | Prompts logged after 2026-12-18 with a `sim` but no `bag`: an old client, or the bag was stripped. |
| N prompts are all of similar length | 15 or more prompts with a nonzero length whose standard deviation is under 20% of the mean. |
| N of M edits report the same diffstat down to the byte | Over 40% of 12 or more measured edits share one exact (added, removed, bytes). |
| N of M prompts are near-duplicates | Over 30% of the prompts have a near-twin (same words, salted SimHash within 3 bits). Probably one prompt sent in a loop. |
| Edits reported by the submitter ... the N commits show X changed lines ... The edits claim over 8 times as many | Measured edits claim 400+ lines, over 8x what the commits show. Commit sizes are counts from the submitter's git; check a hash against the repo. |
| N of M prompts were marked by the submitter's computer as non-interactive runs | Most of 10 or more prompts were logged under `claude -p`, `codex exec` or `CI`. |
| Entry N differs from the one this account synced earlier | The log was rewritten after a sync. Serious. |
| Entries timestamped after the server had received them, or in the future | The computer's clock was changed. |
| Seals that fail their check | A checkpoint was forged or belongs to another account. |
| Activity is unusually regular, or repeats the same pattern every N s | Events on an even beat, or a loop of 2 to 4 actions. Looks scripted. |
| A day claims over 16 hours of credit | Honest marathons can trip this. |
| Over 6 hours of credited time with no break of 20 minutes or more | People stop for food and rest. |
| N minutes of typing time in one day come from receipts with prompts but no edit, test or commit | Several receipts of nothing but prompts typed while the AI ran. A script can hop between folders this way; so can an honest day of steering AIs in many projects. Look at what was made. |
| N minutes in one day count only because the keyboard or mouse was in use or a test run was reported, with no hand work on the receipt or no AI tool used in the half hour before | Over 2 hours, all of the account's receipts together. Reading looks like this, and so does something that moves the mouse. Ember only looks at the keyboard and mouse up to 30 minutes after an AI was used, so ask which AI was used, in which project, and what was read or made. A test run straight after a measured edit is left out. AI use in another project counts when an earlier receipt from the same computer shows it, isn't held, and the server saw it within 6 hours. |
| Another account synced this same log first, or both presented the same log | One account is a copy. The copy is held; when neither synced it first, both are. |
| N min of the time moved here from another project was already submitted | The same time is on an earlier receipt. `ember move` refuses this, so the client was changed or was not signed in. |
| N min of this time is already on a held receipt made from another log | Over 10 minutes. Someone can use two computers at once, or have a server counted twice. It can also be the held work sent again after the log was changed. Compare the two receipts. |
| N entries of this project are hidden here, though another receipt shows them | Ember never leaves those out, so the receipt was changed after it was made. Serious. |
| More than 500 moves between projects | None of them were read. |

### Notes

| Note | What to look at |
| --- | --- |
| **Many hours, few committed lines** | Shown first and in bold. 3+ hours of credit with over 10 minutes per committed line. Look at the repo: images and other binary files count 0 lines, docs and long debugging can end in small commits, and work may be committed on another branch. Not shown when the few-lines note below already says it. |
| N min of M reached the server over an hour after they happened | Over 30 minutes, and most of the receipt. The server didn't see the work as it went on. Being offline, signing in later, or a tool whose log is read later does this. Ask which, and look at the commit times. |
| Many generic prompts | 6+ prompts and over a third were short and named nothing ("continue", "make it better"). Each one is already capped at 60 s. |
| Over an hour with no commits | Could be research or design. Ask what was made. |
| AI ran alone more than 4x as long as the person worked | Mostly watching an agent. AI-alone time is never counted. |
| No hand edits logged. | 20+ actions and no hand edit in the log. Hand edits are logged by newer clients unless turned off, by `ember auto on hand-edits` in older ones, or by `ember event human_edit`, and a person working only through an AI tool in a terminal has none. |
| N min count only because the keyboard or mouse was in use | Over 30 minutes, and over a quarter of the credit, with no edit, test or commit within 30 minutes. It can be reading or planning. Something that moves the mouse looks the same. The card shows the whole of it as "Counted only because the keyboard or mouse was in use". |
| In the held keyboard, mouse and test time: edits, test runs, commits, actions in other projects | Comes with the hold above, to help you judge it. Many edits and commits, and actions in other projects, fit someone coding by hand here while an AI works elsewhere. The count of other projects' actions is the sender's word. |
| N min have no AI tool used in this project in the half hour before. They are not held | Another receipt from this account shows an AI in use then. Look at that one too. |
| N min count only because the keyboard or mouse was in use, between M logged actions | Over 2 hours, and over three quarters of the credit, even with some work near it. A day of coding by hand looks like this. Compare it with what the commits changed. |
| N min were spent in the project's own program | Over an hour, and over half of the credit. The person was using a game or app run from the project's folder. Someone testing their game a lot looks like this, and so does someone playing a game that isn't theirs. Try the project, and ask what was tested. The card shows this time whenever there is any. It is the sender's word, and an older Ember doesn't tell it apart. |
| N prompts came from Pi or Hermes logs | Those tools do not record whether a prompt was typed or sent by a script (`pi -p`, `hermes chat -q`), so look for scripted-looking timing. 10 or more such prompts. |
| N min credited for X changed lines | Over 10 minutes of credit a changed line, over at least an hour. Images and other binary files count 0 lines, and a long debug can end in a small fix. |
| Entries first seen late, Codex entries imported late, or entries not synced yet | Not counted as verified, since the server did not see them in time. |
| Overlaps an earlier submission, or N min overlap an earlier receipt for another project | Counted once (see below). |
| N min of this time was logged under another project and moved here | See "Time moved between projects" below. The other project's name is in the receipt's JSON, unless it is private. |
| N moves into this project say they brought far more time than their log entries earn | Only what the entries earn is counted. The move's number was made up, or entries logged late took some of the time. Checked only when the whole move is inside the window. |
| N min logged in this project was moved to another project | Not counted here. |
| Nothing in this receipt was seen by the server before it was submitted | No sync covered it, so none of it is verified. |

**Holds stop verified time. Notes do not.** A reviewer sees both. A program reviewer can release some holds, or approve hours above verified time, each with a written reason.

### Releasing a hold

An honest person can trip a hold that is about how the work looks. A reviewer of a
program the person is in can release it (see [programs.md](programs.md#releasing-a-hold)).
Then the receipt's time counts as verified in that program, by the same rules as a
receipt with no holds: only time the server saw within 6 hours, counted once, and never
more than was claimed.

- It counts only in that program. The receipt page, the person's profile, the
  leaderboard and every other program still show the receipt as held.
- The receipt is not changed. The program's review page still lists every hold, and its
  text to paste says they were released and when.
- A reviewer of that program can undo it.
- It is all or nothing: every hold on the receipt goes, or none.
- These can't be released by anyone: a broken chain, entries out of time order,
  a rewritten log, seals that fail, wrong clocks, and a log another account also has.
- If the log later turns out to be shared with another account, the release stops counting.

## Time moved between projects

`ember move` fixes time logged under the wrong project. The log isn't edited: the
move is an entry of its own, and the receipt shows it as a note. The server checks
that the moved entries are real, sealed ones and re-runs the rules on them. What it
can't check is that the work belongs to the new project. If a lot of the time came
from elsewhere, compare its hours with the commits.

The holds for scripted-looking work look at the time from each project on its own as
well as together, so moving honest time in doesn't hide a script.

## Time claimed twice

Verified time counts each real minute once across all of the account's receipts and
projects. A note like "N min overlap an earlier receipt for another project" means
those minutes are already counted on the earlier receipt and are not counted again
here. It is a note: the totals are right. Receipts submitted in a different
order, or the same hours under new project names, cannot add up to more than the
clock had.

## Several short receipts

Some checks need a number of actions, or a whole day. A receipt too short for one is
judged together with the account's nearest activity from its other receipts, up to a
day either side and in any project. A hold found that way starts with "Counting this
account's other receipts from around that time" and can be released like the others.

## A quick audit

1. Open the page. Is the chain OK, and are there holds or notes?
2. Compare *claimed* hours with *recomputed* hours. They should match or the claim
   should be lower.
3. Look at the commits. Do the subjects and times match what the project shows?
4. Look at the shape of the session: prompts spread over the window, with
   edits, tests and commits, looks different from one prompt and hours of waiting.
5. Open the project's repository and check that its history lines up.

## What a receipt cannot prove

It proves the log was not changed after the fact and that the hours follow the
rules. It cannot prove the person was at the keyboard or that they wrote the
prompts themselves. That is why holds and notes exist and why a person decides.

## Checking by hand

Receipts are plain JSON. The hash-chain and credit code is small and in
[`crates/ember-core`](../crates/ember-core/src): `ledger.rs` (chain),
`credit.rs` (rules), `receipt.rs` (holds and notes).
