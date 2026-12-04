# Stress tests: credit rules and server load

All new files; no core code changed. Numbers below are from one run on a 4-core
cloud container (the load client shares the CPUs with the server, so the server
has it harder than on a real machine, but absolute numbers are only a guide).

## Run them

```sh
cargo test -p ember-core --test personas -- --nocapture            # simulated people
cargo test -p ember-core --test personas -- --ignored              # the 2 known rule gaps (fail on purpose)
cargo test -p ember-server --test abuse                            # cheaters vs the real server binary
cargo test -p ember-server --test load load_smoke                  # 300-user load check (also in plain `cargo test`)
cargo test --release -p ember-server --test load -- --ignored --nocapture --test-threads=1   # full 15.5k-user run, ~2 min
```

## 1. Credit rules (`crates/ember-core/tests/personas.rs`)

| Person | What they do | Result |
| --- | --- | --- |
| Flow-state coder | edits every 20-100 s for 3 h, one 10 min break (20 seeds) | 97-100% of focused time credited, break not credited |
| Pair-programming with an AI | prompt, agent runs 1-5 min, reads 20-150 s | credited = the reading time only; agent time shown as "AI alone" |
| 5 minutes before school | 8 edits in 5 min | 4-5 min credited, never more |
| ...but mostly the agent working | prompt, agent 4 min, one reply | at most 60 s credited |
| Multitasker, 5 projects | switches every 20-90 s for 1 h | total credit <= wall clock, >= 90% of it |
| 5 agents at once | prompts across 5 projects for 2 h | total credit <= wall clock |
| Prompt-only "continue" farmer | generic replies | capped at 60 s per reply |
| Event spam | 10,000 events at the same 10 timestamps | no extra time |
| Backdater | same events a year earlier, or shuffled order | identical hours |
| Random chaos | 200 random event mixes | credit never exceeds the human span; inferred <= credited |

### Rule gaps found (not fixed here)

1. **Prompt farmer with fresh prompts earns ~98% of wall time.** A script that sends a
   new non-generic prompt every 4 min 50 s (agent finishes in seconds) gets nearly
   every gap counted as "reading" (rule 3). 24 h of script = **23.5 h**. 8 h = 7.8 h.
   Ideas: cap inferred time per hour (e.g. 50%), cap inferred gap by what the agent
   actually produced, require a human event (edit/test/commit) at least once per N
   prompts, or scale the reading window with the agent's output size.
   Test: `prompt_farmer_with_fresh_prompts_should_not_earn_most_of_the_clock` (ignored).
2. **A metronome of fake edits earns 24 h/day.** An "edit" every 119 s, forever, credits
   24.0 h (the server's 24 h cap is the only limit). Perfectly regular timing is a cheap
   signal; a plausibility cap (say 16 h/day) or a variance check would catch it.
   Test: `scripted_faker_should_not_earn_a_full_day` (ignored).
3. **Hash chain is integrity, not proof.** A cheater can rebuild the whole chain with any
   timestamps and `verify` passes (`a_rebuilt_chain_still_verifies...`). Only the
   server's stored head/entry count and reviewer receipts constrain that.
4. **Plain syncs are self-reported.** With zero ledger entries a user can sync 24 h for
   today and it shows on their profile (`self_reported_full_day_is_accepted_today`).
   By design for now; receipts are the check.

Server-side defences that held: days older than the account/31 days or in the future are
refused, the 24 h cap holds across projects and syncs, inferred > credited and negative
numbers are refused, logs that shrink get 409, usernames are validated, big/garbage
bodies are rejected, rate limits work, and a spoofed `fly-client-ip` is ignored off Fly.

## 2. Load (`crates/ember-server/tests/load.rs`)

Setup: the real `ember-server` binary, release build. 15,500 users, 30 days x 3 projects
each (1.4M day rows). Traffic mix 70% sync (6 day rows), 20% profile JSON, 10% profile page.
"Realistic peak" = 2,000 people active at once, each syncing every 5 min = 7 req/s.

| Phase | req/s | p50 | p95 | p99 | CPU per request |
| --- | --- | --- | --- | --- | --- |
| Fresh DB, realistic peak | 7 | 4 ms | 7 ms | 8 ms | 0.5 ms |
| Fresh DB, 10x peak | 70 | 6 ms | 15 ms | 113 ms | 0.5 ms |
| Fresh DB, flat out | 1,170 | 13 ms | 24 ms | 28 ms | 0.7 ms |
| **After a month of syncs (1.3M log rows), realistic peak** | 7 | **278 ms** | 492 ms | 528 ms | **60 ms** |
| **After a month, flat out** | **17** | 963 ms | 1.5 s | 1.7 s | **59 ms** |
| After a month + index (below), realistic peak | 7 | 4 ms | 7 ms | 8 ms | 0.5 ms |
| After a month + index, flat out | 1,620 | 10 ms | 17 ms | 21 ms | 0.5 ms |

Memory stays tiny: 5 MB at start, 14 MB under full load. 5,000 sign-ups take 2 s.

### Performance bug found (fix is one line, not applied)

Every sync inserts a row into `syncs`, and `last_ledger_entries` runs
`SELECT MAX(ledger_entries) FROM syncs WHERE user_id = ?` on a table with **no index**,
so each sync scans the whole log while holding the DB mutex. It is fine on day 1 and
falls over as the log grows: at 1.3M rows (about one month at the bounty's scale) the
server tops out at **17 req/s** and a realistic peak already uses ~40% of a core. It
gets worse every day until the machine is stuck.

Fix (tested in `bounty_scale` on the live DB, 0.6 s to build):

```sql
CREATE INDEX IF NOT EXISTS syncs_user ON syncs(user_id, ledger_entries);
```

Add it next to the other `CREATE TABLE IF NOT EXISTS` statements in `db::open`. Better
long term: keep one row per user (update `ledger_entries`/`ledger_head` in place) so
the table stops growing.

Also fix the disk estimate in `hosting.md`: it says ~200 MB per year, but measured size
is **~105 MB per month for day rows** plus **~100 MB per month for the sync log**
(~250 MB/month with the index). A 1 GB volume lasts ~4 months at full scale. If the sync
log becomes one row per user, growth drops to about 105 MB/month.

## 3. Cost at the bounty's scale (15.5k users, 110k hours a month)

Work per month: 110k hours x 12 syncs/hour = 1.3M syncs, plus roughly 1M profile views
= ~2.3M requests x 0.5 ms = **about 20 CPU-minutes a month** once the index is in. A
`shared-cpu-2x` machine is hugely more than enough; one core flat out could do ~1,600 req/s.

Prices below come from `ember/hosting.md` (Fly's pricing page could not be fetched while
writing this, so check them before paying):

| Item | Monthly |
| --- | --- |
| Fly shared-cpu-2x, 512 MB | ~$4.55 |
| Volume, 10 GB at $0.15/GB (room for ~1 year without pruning) | ~$1.50 |
| Egress, <10 GB | ~$0.20 |
| **Total** | **~$6-7 per month** (about 1.5% of the $500 cap) |

Hetzner CX23 at ~$5 is the same story. Without the index fix the same machine would
not keep up after the first month, no matter how much it costs.
