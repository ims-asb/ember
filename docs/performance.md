# Performance

Hooks run on every prompt, tool call and stop, so they have to stay fast on an
old laptop and must not slow down as the log grows.

## What a hook does

`ember hook <tool>` (and `ember event`) reads the hook's JSON from stdin, builds
one event, and appends one line to `ledger.jsonl` under a lock. It never reads
the whole log, never imports Codex sessions, and starts no process, except the
detached auto-sync (`ember sync --quiet`), at most once every 5 minutes.

To chain the new entry it needs only the last entry's `seq` and hash. They are
kept in a tiny `head.json` next to the log, written (temp file, then rename) right
after each append. Before using it, Ember checks that the log's size matches and
that the last 1 KB of the log contains the hash. If `head.json` is missing, stale
(for example a crash between the append and the update) or doesn't match, Ember
reads only the last 64 KB of the log instead and rewrites it. `head.json` is a
hint; the log is the truth, and `ember verify` still checks the whole chain.

## Numbers

Measured on a 50,000-entry log (12 MB), release build, a busy shared Linux
machine, 50 hook calls after a warm-up (each is a full process start):

| | before | after |
| --- | --- | --- |
| `ember hook claude-code`, best | 1.4 ms | 1.4 ms |
| `ember hook claude-code`, median | 1.6 to 2.1 ms | 1.8 to 4.6 ms (noise from other jobs) |
| `ember report` / `export` / `verify`, time | about 310 ms | about 300 ms |
| `ember report` / `export` / `verify`, peak memory | 31 MB | 19 to 20 MB |

The hook was already independent of log size (it read only the end of the log),
so the sidecar makes little difference to the time. It mostly removes the
64 KB read and keeps the cost flat if the tail logic ever changes. The memory
number is from reading the log as a stream instead of as one big string.

Reports, exports and syncs still check the whole chain (about 6 ms per 1,000
entries), so they grow with the log. Hooks do not.

## Measure it yourself

```sh
EMBER_BENCH=1 cargo test -p ember --release --test hook_speed -- --nocapture
```

`EMBER_BENCH_N` sets the entry count (default 50,000). CI does not run it. A
regular test (`hooks_do_not_read_the_whole_log`) puts garbage in front of the log
and checks a hook still works, which a whole-file read would not survive.

## One known slow case

If a process crashes while holding the log lock, other hooks wait for it. A lock
is cleared once it is older than 30 seconds and its owner is gone, so hooks can
stall for that long (they poll every 10 ms and give up after about 2 seconds,
logging an error) after a crash. That is rare.
