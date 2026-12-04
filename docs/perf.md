# Server performance

How fast the server answers on a big database, and how to measure it again.

## How to measure

```sh
cargo build --release -p ember-server
EMBER_DB=/tmp/load.db ./target/release/ember-server dev seed        # 5,000 users, 90 days (about 10 seconds)
EMBER_DB=/tmp/load.db ./target/release/ember-server dev plans       # EXPLAIN QUERY PLAN for the hot queries
EMBER_DB=/tmp/load.db ./target/release/ember-server dev bench       # time the routes
```

- `dev seed [--users N] [--days N]` fills a *fresh* database with made-up data
  (user0000, proj-12-0, ...). With the defaults that is 5,000 users, about
  630,000 project-days, 150,000 syncs, 5,000 submissions with 80-entry receipts,
  200,000 heartbeats, 630,000 session blocks, a leaderboard with 3,000 people and
  a program with 1,000 people on its roster. Nothing real goes in. It refuses a
  database that already has users.
- `dev plans` prints `EXPLAIN QUERY PLAN` for the hot queries and marks any that
  read a whole table. A test (`hot_queries_never_scan_a_whole_table`) fails if
  one does, so a new query that needs an index shows up in `cargo test`.
- `dev bench [--requests N] [--concurrency N] [--only TEXT]` sends requests
  straight into the server's router (no network) and prints p50, p95 and max
  time per route. Each route gets at most 20 seconds. Rate limits are off for
  the run. It changes the database (syncs, submissions, heartbeats), so use a
  copy if you want to run it twice on the same data.
- Use a release build. A debug build is 10 to 50 times slower.

## What was slow, and the fix

`dev plans` found full table scans on `submissions` (every profile page, every
submit, every project page read all 5,000 rows, and each row holds a whole
receipt). The program pages asked about every person on the roster, and each
question scanned `submissions` and `approvals`.

| Change | Fixes |
|---|---|
| index `submissions(user_id, project, win_to, win_from, verified_secs, created_at, id)` | verified hours, the overlap check on submit, project pages, program queues. It holds the numbers, so the receipt text is never read. |
| indexes on `approvals`, `manual_hours`, `crew_members(user_id)` | program totals and the review queue |
| index `days(date, user_id, credited_secs)` replaces `days(date)` | leaderboard and all-user totals read only the index |
| index `heartbeats(time_ms)` | deleting old heartbeats |
| `all_secs_between`: skip suspended people with `NOT IN (subquery)` instead of joining every row | `/api/v1/stats`. Same numbers. |
| leaderboard groups by `date, user_id` (the index order) | no sort step. Same numbers. |
| prepared statements are kept (`prepare_cached`) in the program code | the loops that ask the same question for every member |
| `busy_timeout = 5000`, `synchronous = NORMAL`, `temp_store = MEMORY`, 64 MB cache, 256 MB mmap | waits for a lock instead of failing; fewer disk waits. WAL was already on. |

Credit rules and API shapes are unchanged.

## Before and after

5,000 users, 90 days, 200 requests per route, release build, SQLite file on local
disk, p95 in milliseconds. "8 at once" means eight requests in flight, which is
a burst: the server has one database connection, so they queue. "1 at a time" is
closer to the time one request takes. * = the route was too slow to finish its
200 requests in 20 seconds (or had errors from the old benchmark), so it stopped early.

| Route | Before p95 (8 at once) | After p95 (8 at once) | After p95 (1 at a time) |
|---|---:|---:|---:|
| POST /api/sync (7 days, 3 projects) | 52.1 | 15.2 | 4.6 |
| POST /api/submissions (80-entry receipt) | 3835.6* | 56.9 | 14.4 |
| GET /u/{user} (profile page) | 20.9 | 6.2 | 0.7 |
| GET /u/{user}?days=90 | 22.9 | 6.1 | 1.1 |
| GET /api/users/{user} (profile JSON) | 11.3 | 4.6 | 0.4 |
| GET /api/users/{user}/stats (live stats) | 2.0 | 0.2 | 0.2 |
| GET /u/{user}/{project} | 24.9 | 1.0 | 0.2 |
| GET /s/{id} (receipt page) | 0.3 | 1.2 | 0.2 |
| GET /api/submissions/{id} | 8.4 | 6.0 | 0.4 |
| GET /api/summary (WakaTime style) | 0.4 | 0.1 | 0.1 |
| GET /api/v1/users/{user}/stats (Hackatime) | 20.0 | 4.5 | 0.3 |
| GET /api/hackatime/v1/users/current/summaries | 8.9 | 4.2 | 0.6 |
| GET /api/hackatime/v1/users/current/statusbar/today | 0.2 | 2.2 | 0.1 |
| POST /api/hackatime/v1/users/current/heartbeats.bulk (20) | 5.2 | 2.3 | 0.1 |
| GET /api/v1/stats (all users, program key) | 988.2* | 155.1 | 13.6 |
| GET /api/v1/programs/users/stats (50 users) | 913.0 | 46.9 | 6.1 |
| GET /api/v1/users/{user}/stats (program key, trust) | 21.3 | 3.4 | 0.3 |
| GET /api/users/{user}/blocks (public) | 2.2 | 1.8 | 0.1 |
| GET /api/users/{user}/blocks (own token) | 1.4 | 1.9 | 0.1 |
| GET /api/leaderboard (day) | 60.1 | 14.9 | 2.7 |
| GET /api/leaderboard (week) | 400.3 | 54.4 | 15.4 |
| GET /leaderboard (page) | 330.8 | 87.9 | 11.9 |
| GET /api/me/export (account export) | 28.0 | 21.6 | 2.2 |
| GET /api/me | 0.0 | 0.0 | 0.0 |
| GET /api/programs/{slug}/totals (1000 members) | 6032.3* | 285.1 | 37.5 |
| GET /api/programs/{slug}/submissions (review queue) | 6760.1* | 168.9 | 24.4 |

## Limits

- **Not real traffic.** The numbers come from the server's own router with no
  network and one fast machine. A real request adds TLS and the network.
- **One connection.** All requests share one SQLite connection behind a lock, so
  slow routes make others wait. At 8 at once, four routes are still over 50 ms at
  p95: `/api/v1/stats` (all users), the weekly leaderboard, the 1,000-person
  program totals and the review queue. One at a time they take 15 ms,
  15 ms, 38 ms and 24 ms. Fixing that means a read-only connection pool or
  cached results, which was left out because it changes how fresh the numbers are.
- **Program totals** still ask four questions per person (about 4,000 queries).
  Batching them into a few grouped queries would make it faster again.
- **Made-up data.** Real people are less even: a few very busy accounts could
  make some pages slower than these.
- The seed has no `chain_claims` rows, and the bench does not time the live
  event stream, sign-in, or the reviewer pages with a session cookie.
- No `leaderboard` cache, no pagination change, and no change to how much work
  each request does beyond the queries above.
