# Ember anti-cheat red team (branch `deploy`, e58d3e1)

Method: attacker's view, proof-of-concept tests only. Nothing in the rules or server was changed.
Tests: `crates/ember-core/tests/redteam.rs` and `crates/ember-server/tests/redteam_http.rs` (starts the real server binary on a temp DB).
Each test asserts the defense we want, so **a failing test = an open hole**. `control_*` tests pass today and guard what works.
Run: `cargo test -p ember-core --test redteam` and `cargo test -p ember-server --test redteam_http`.

Result: 12 of 14 attacks succeed; 5 controls pass.

## Ranked: fake time earned vs. cost

| Rank | ID | Attack | Fake time | Attacker cost | Today |
|---|---|---|---|---|---|
| 1 | RT-10 | Forge a hash chain offline, submit as receipt, no sync, no anchor. Receipt is `verified` | Unlimited: any hours in one request | ~30 lines, seconds, no real work | Verified |
| 2 | RT-11 | Same, with window from before the account existed (sync refuses this, receipts don't) | Months back | Same | Verified |
| 3 | RT-13 | Same wall window under N project names (dedup is per project) | N x window | Rename project, or run N devices | 5 names = 10 h from a 2 h window |
| 4 | RT-12 | Copy one ledger/receipt to a second account; no cross-account dedup | x accounts | Copy file, sign up again | Both verified |
| 5 | RT-09 | `/api/sync` day rows are client-asserted; 24 h/date cap is per date, not elapsed time, and tomorrow is allowed | 72 h on a new account in one request, repeated daily | One curl | Stored as credited |
| 6 | RT-01 | Fake `human_edit` every 119 s (cron) | 95% of wall time, 24/7 | cron + `ember event` | 19 h of 20 h, no flag |
| 7 | RT-05 | `git commit --allow-empty` every 119 s. Also silences the "no commits in an hour" flag | ~92% of wall time | post-loop hook | 11 h from 364 empty commits, no flag |
| 8 | RT-02 | Fresh prompt every 4m50s after an agent stop (real `claude -p "<new text>"` loop fires the real hooks, nothing forged) + 1 hand edit | 95% of wall time, all "inferred" | Token spend only | 19 h of 20 h, no flag |
| 9 | RT-14 | Backdate events appended after the last sync (clock check only covers entries the server already saw) | Gaps between syncs, or whole tail | Edit clock/forge tail | Verified |
| 10 | RT-06/08 | Steady-cadence 72 h forged log: no plausibility limit on hours/day or regularity | Unlimited | See RT-10 | 71 h, zero flags |
| 11 | RT-07 | Same hour credited in two projects: receipts redact other projects so rule 6 can't run across receipts | 2x (Nx with N projects) | Alternate projects every minute | 1 h wall = 2 h |
| 12 | RT-03/04 | "Generic prompt" is an exact phrase list; paraphrases dodge the 60 s cap. Events hold counts only, so repeated identical prompts are invisible | Up to 290 s per prompt instead of 60 s | Reword | Dodged |

What already works (controls): gap > 120 s earns 0, exact "continue" is capped, an edited chain is caught, a pure prompt loop trips "No hand edits" (but one fake edit defeats it), future-dated receipts, spoofed `X-Forwarded-For`/`Fly-Client-IP` don't dodge the sign-up limit.

Root cause behind ranks 1-4, 9, 10: the chain is a plain SHA-256 with no secret and the server does not issue anything, so the server can only say "the chain is self-consistent". Every number is something the client chose.

## Fixes

1. **RT-10/11/14/06: server-sealed time (biggest single win).** On each sync the server returns `seal = HMAC(server_key, user, seq, head, server_time, prev_seal)`; the client stores seals in the ledger. A receipt counts only segments covered by a valid seal, entry timestamps may not exceed their covering seal's time + 5 min nor precede the previous seal's time - 5 min, and the unsealed tail earns 0 until sealed. This bounds backdating to one sync interval (~5 min) and makes offline forgery useless. Reject receipt windows older than account creation.
2. **RT-09: stop trusting day rows.** Compute daily totals on the server from sealed, reviewed entries (or show client rows only as "unverified" and exclude them from every submitted total). Cap per date by elapsed time, not 86,400, and drop the +1 day slack for credit.
3. **RT-12: one chain, one account.** Unique index on entry hashes (or the first seal) across accounts; a collision flags both. Bind the chain to its account by putting the account id in the first sealed entry. Keep sign-up behind Hack Club Auth only (one identity each); open sign-up must stay off in production.
4. **RT-13/07: dedup in wall-clock time, across projects.** Verified time = size of the union of credited intervals across all of a user's receipts. Redacted entries should keep `ts` and `human: bool` (no content) so rule 6 works inside a single receipt.
5. **RT-01/05/02/06/08: regularity and plausibility flags (client-forgeable, so layer on 1-4).**
   - Flag low variance in human gaps: 30+ min where gap coefficient of variation < ~0.15, or > 50% of gaps within 10 s of each other. Real work is bursty.
   - Flag > 12 h credited in a day; hard cap at 16 h; require at least one 20+ min gap per 5 h.
   - Flag inferred share > 70% over 1 h and cap inferred credit per hour.
   - Commits only count if the receipt's commit list contains a real, non-empty commit (diffstat > 0) at that time; `--allow-empty` earns 0. Have `human_edit` carry a diffstat bucket, and credit it only where git shows a change.
   - Keep the "AI alone" ratio flag, but the test shows it is easy to evade by omitting agent events, so also require agent events to appear in plausible proportion to prompts.
6. **RT-03/04: prompt quality signals.** Replace the phrase list with a rule (<= 4 words and no identifier or path counts as generic), scale reading credit with prompt length (that change is in the earlier PR #7 stack and is **not on `deploy`**; merge or port it). Store a salted per-ledger SimHash of each prompt (no text leaves the machine) so reviewers can see repeats and near-duplicates.
7. **Headless detection (worth trying, not tested).** Hook can record whether the parent process has a TTY / is non-interactive (`claude -p`). Mark those prompts so they earn agent time, not human time.

## Not tested, worth watching

- Multi-device for one honest user with a single synced ledger is handled by rule 6; separate ledgers per device go through RT-13.
- Sybil accounts with Hack Club Auth: depends on how many accounts one HC identity can have. Unverified here.
- `ember event` CLI lets any local process log any kind. Consider an allowlist of `tool` values per event kind.
- Receipt size is unbounded (DoS, not a time-farming issue).

---

## Round 2: re-run against `main` (seals, witness rule, dedup, prompt rules, diffstat)

Merged `origin/main` (includes PR #44 and #47). Result of the 15 core + 14 server attack tests plus controls:

**Closed (tests pass, no longer `#[ignore]`):** RT-01 (fake edits with no diffstat), RT-02 (prompt loop), RT-05 (commit spam), RT-07 (cross-project double count), RT-09 (sync with no evidence), RT-10 (forged / backdated receipt), RT-11 (before account existed), RT-12 (copied receipt), RT-13 (project-name multiplier), RT-14 (unsealed tail).

**Still beats it (run `cargo test -p ember-core --test redteam -- --ignored`):**

| ID | Attack | Result on main |
|---|---|---|
| RT-15 | Fake `human_edit` every 119 s **with a fabricated diffstat** (6+/2-, plausible lines per hour), live, in real time so seals are honest | ~19 h credited of 20 h wall, no flag. Only notes: "looks scripted", "over 16 h in a day" |
| RT-16 | Two fresh prompts + one fabricated measured edit, repeat (resets the prompt-streak cap) | 17 h of 20 h, no flag |
| RT-17 | Same as RT-15 shows the regularity note fires, but notes don't hold back verified time | 20 h verified |
| RT-06 / RT-08 | Steady unbroken log with diffstat: no plausibility *flag* (24/7 for days) | 71 h of 72 h, zero flags |
| RT-03 | "keep going please", "yes do that" aren't generic (phrase list) | open |
| RT-04 | No prompt fingerprint, repeats invisible | open |

Why: seals and the witness rule now stop **forging time after the fact**, but a script running live is honest about *when* and can make up *what* (the diffstat is client-reported). Everything left is "is a human there", which the server can't see.

**Next fixes, in order**
1. Promote the existing regularity and over-16 h signals from notes to **flags**, and let any flag hold verified time at 0 (or cap it) until a reviewer clears it. This closes RT-15/16/17/06/08 for the cheap cron attacker in one change.
2. Cap credit per day (say 14 h) and per hour of continuous unbroken activity; require a 20+ min gap per 5 h.
3. Make the diffstat checkable: the receipt's commits carry real commit hashes and diffstats, and edit diffstat totals must roughly match them (`git diff --numstat` reproducible by a reviewer). A fabricated edit stat with no commit that contains it earns less.
4. Prompt side (RT-03/04): length-based generic rule, per-ledger salted SimHash of prompts so repeats are visible.
5. Still untestable server-side: headless `claude -p` loops (real hooks, honest timing). Record non-interactive / no-TTY on the event.

---

## Round 3: ported onto current `main`

The tests now compile and pass on `main`. Also closed since round 2: RT-06, RT-08, RT-15, RT-16 (the regularity and no-break signals now hold time out of the verified total), and RT-12 (first account to sync a log owns it). The RT-12 tests use an uneven log so the regularity hold does not mask what they check.

**Still open (`#[ignore]`):** RT-03 (generic prompts are an exact phrase list), RT-04 (prompts have no fingerprint, repeats are invisible), RT-17 (its "notes do not hold time" assertion; the signals now hold time, but the test still fails and needs a review).
