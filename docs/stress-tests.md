# Stress tests: credit rules and server load

All new files; no core code changed. Ported onto current `main` (the credit rules, server
limits and DB schema have moved on since the first draft, so tests and notes were updated
to match). Load numbers below are from the first run on a 4-core cloud container (the load client shares the CPUs with the server, so the server
has it harder than on a real machine, but absolute numbers are only a guide).

## Run them

```sh
cargo test -p ember-core --test personas -- --nocapture            # simulated people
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
| Event spam | 10,000 events at the same 10 timestamps | no extra time |
| Backdater | same events a year earlier, or shuffled order | identical hours |
| Random chaos | 200 random event mixes | credit never exceeds the human span; inferred <= credited |

### Cheaters are covered elsewhere

Main already has the red-team suite (`crates/ember-core/tests/redteam.rs`, `crates/ember-server/tests/redteam_http.rs`):
prompt farmers, fake-edit metronomes, forged chains, copied logs and backdated receipts. The first
draft of this suite found those gaps; they have since been closed or are tracked there, so those
personas were dropped here to avoid duplicates. What is unique here: honest people (they must
not lose time to the anti-cheat rules), clock/ordering invariants, `blind_edit_metronome_earns_little`,
the server abuse checks, and the load test. A plain sync is still self-reported, but only up to the
time that has passed (`self_reported_time_is_accepted_up_to_what_has_passed`); receipts are the check.

Server-side defences that held: days older than the account/31 days or in the future are
refused, time that hasn't passed yet is refused (the abuse tests scale their amounts to the
time of day they run at), the 24 h cap holds across projects and syncs, inferred > credited and negative
numbers are refused, logs that shrink get 409, usernames are validated, big/garbage
bodies are rejected, rate limits work, and a spoofed address header can't dodge limits.

## 2. Load (`crates/ember-server/tests/load.rs`)

Setup: the real `ember-server` binary, release build. 15,500 users, 30 days x 3 projects
each (1.4M day rows). Traffic mix 70% sync (6 day rows), 20% profile JSON, 10% profile page.
"Realistic peak" = 2,000 people active at once, each syncing every 5 min = 7 req/s.

| Phase | req/s | p50 | p95 | p99 | CPU per request |
| --- | --- | --- | --- | --- | --- |
| Fresh DB, realistic peak | 7 | 9 ms | 20 ms | 38 ms | 1.3 ms |
| Fresh DB, 10x peak | 70 | 16 ms | 37 ms | 61 ms | 1.2 ms |
| Fresh DB, flat out | 662 | 24 ms | 41 ms | 54 ms | 1.1 ms |
| After a month of syncs (1.3M log rows), realistic peak | 7 | 15 ms | 78 ms | 90 ms | 2.4 ms |
| After a month, 10x peak | 70 | 20 ms | 49 ms | 104 ms | 1.6 ms |
| After a month, flat out | 554 | 28 ms | 50 ms | 66 ms | 1.3 ms |

(The server now creates the sync index itself, so "after a month" is the indexed case; adding it
again changes nothing.) Last run, 4-core container shared with the load client; times are noisy.

The server cleans out old sync-log and heartbeat rows at most once an hour, inside a request,
while the database is locked. It used to read the whole table to do that: about 50 ms at 1.3M
sync rows (150 ms when the file wasn't cached yet), even with nothing to delete, and growing
with the log. That is why the first phase after a restart could show a p95 of 130-150 ms one
run and 55 ms the next. Both clean-ups now find old rows through an index on their time.

Memory stays tiny: 5 MB at start, 14 MB under full load. 5,000 sign-ups take 2 s.

### Performance bug found (since fixed on `main`)

Every sync inserts a row into `syncs`, and `last_ledger_entries` ran
`SELECT MAX(ledger_entries) FROM syncs WHERE user_id = ?` with **no index**, so each sync
scanned the whole log while holding the DB mutex. At 1.3M rows (about one month at the
bounty's scale) the server topped out at **17 req/s**. `main` now creates
`syncs_user ON syncs(user_id, ledger_entries)`, and the "After a month + index" rows above are
what the table shows. The `bounty_scale` test (ignored, `--release`) is the one that proves it.

Also fix the disk estimate in `hosting.md`: it says ~200 MB per year, but measured size
is **~105 MB per month for day rows** plus **~100 MB per month for the sync log**
(~270 MB/month with the indexes, about 17 MB of that the
time index). A 1 GB volume lasts ~4 months at full scale. If the sync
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
