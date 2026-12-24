//! Hooks run on every prompt, tool call and stop, so they must not slow down
//! as the log grows. This runs the real `ember` binary against big logs.
//!
//! - `hooks_do_not_read_the_whole_log` always runs. It puts garbage in front of
//!   the log: a hook that parsed the whole file would fail on it.
//! - `bench_hook_time_on_a_big_log` only runs with `EMBER_BENCH=1` (so CI skips
//!   it). `EMBER_BENCH_N` sets the entry count (default 50000):
//!   `EMBER_BENCH=1 cargo test -p ember --release --test hook_speed -- --nocapture`

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ember_core::{Entry, Event, EventKind};

const EMBER: &str = env!("CARGO_BIN_EXE_ember");

struct Temp(PathBuf);

impl Temp {
    fn new(name: &str) -> Temp {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .subsec_nanos();
        let dir =
            std::env::temp_dir().join(format!("ember-speed-{name}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Temp(dir)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn event(i: u64) -> Event {
    Event {
        ts: 1_700_000_000 + i as i64,
        project: "bench".into(),
        tool: "claude-code".into(),
        kind: if i.is_multiple_of(3) {
            EventKind::HumanEdit
        } else {
            EventKind::AgentTool
        },
        diff: None,
        session: None,
    }
}

/// Write a valid chain of `n` entries (optionally after `junk` bytes of garbage lines).
fn write_ledger(dir: &Path, n: u64, junk: usize) {
    let mut out = String::new();
    while out.len() < junk {
        out.push_str("this line is not json and would break any full read of the log\n");
    }
    let mut last: Option<Entry> = None;
    for i in 0..n {
        let e = Entry::next(last.as_ref(), event(i));
        out.push_str(&serde_json::to_string(&e).unwrap());
        out.push('\n');
        last = Some(e);
    }
    std::fs::write(dir.join("ledger.jsonl"), out).unwrap();
}

fn hook(dir: &Path) -> Duration {
    let started = Instant::now();
    let mut child = Command::new(EMBER)
        .args(["hook", "claude-code"])
        .env("EMBER_DIR", dir)
        .env("EMBER_AUTO_SYNC", "0")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let input = r#"{"hook_event_name":"PostToolUse","cwd":"/tmp/bench"}"#;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let took = started.elapsed();
    assert!(
        out.stderr.is_empty(),
        "hook complained: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    took
}

fn lines(dir: &Path) -> usize {
    std::fs::read_to_string(dir.join("ledger.jsonl"))
        .unwrap()
        .lines()
        .count()
}

#[test]
fn hooks_do_not_read_the_whole_log() {
    let t = Temp::new("junk");
    // 3 MB of garbage first, then a short valid chain.
    write_ledger(&t.0, 20, 3 * 1024 * 1024);
    let before = lines(&t.0);
    hook(&t.0);
    assert_eq!(lines(&t.0), before + 1, "the hook appended one entry");
    // The new entry links to the old last one.
    let text = std::fs::read_to_string(t.0.join("ledger.jsonl")).unwrap();
    let mut it = text.lines().rev();
    let new: Entry = serde_json::from_str(it.next().unwrap()).unwrap();
    let old: Entry = serde_json::from_str(it.next().unwrap()).unwrap();
    assert_eq!(new.seq, old.seq + 1);
    assert_eq!(new.prev, old.hash);
    // And it works again with the sidecar in place and with it deleted.
    hook(&t.0);
    let _ = std::fs::remove_file(t.0.join("head.json"));
    hook(&t.0);
    assert_eq!(lines(&t.0), before + 3);
}

#[test]
fn bench_hook_time_on_a_big_log() {
    if std::env::var_os("EMBER_BENCH").is_none() {
        eprintln!("skipped: set EMBER_BENCH=1 to run the hook timing");
        return;
    }
    let n: u64 = std::env::var("EMBER_BENCH_N")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(50_000);
    let t = Temp::new("bench");
    write_ledger(&t.0, n, 0);
    // Keep a copy for measuring other commands by hand.
    if let Some(keep) = std::env::var_os("EMBER_BENCH_KEEP") {
        std::fs::create_dir_all(&keep).unwrap();
        std::fs::copy(
            t.0.join("ledger.jsonl"),
            Path::new(&keep).join("ledger.jsonl"),
        )
        .unwrap();
    }
    let size = std::fs::metadata(t.0.join("ledger.jsonl")).unwrap().len();
    hook(&t.0); // warm the file cache and the binary
    let mut times: Vec<Duration> = (0..50).map(|_| hook(&t.0)).collect();
    times.sort();
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    let avg = times.iter().map(|d| ms(*d)).sum::<f64>() / times.len() as f64;
    eprintln!(
        "BENCH hook on {n} entries ({} MB): min {:.1} ms, median {:.1} ms, avg {avg:.1} ms, max {:.1} ms",
        size / 1_000_000,
        ms(times[0]),
        ms(times[times.len() / 2]),
        ms(times[times.len() - 1]),
    );
}

#[test]
fn hooks_never_import_codex_sessions() {
    let t = Temp::new("codex");
    let codex = Temp::new("codex-home");
    let sessions = codex.0.join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::write(sessions.join("rollout-x.jsonl"), "{}\n").unwrap();
    let mut child = Command::new(EMBER)
        .args(["hook", "claude-code"])
        .env("EMBER_DIR", &t.0)
        .env("CODEX_HOME", &codex.0)
        .env("EMBER_AUTO_SYNC", "0")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let input = r#"{"hook_event_name":"Stop","cwd":"/tmp/x"}"#;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    assert!(child.wait().unwrap().success());
    assert!(
        !t.0.join("codex.json").exists(),
        "a hook must not read Codex sessions"
    );
    assert_eq!(lines(&t.0), 1);
}
