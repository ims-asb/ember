//! Load test for the bounty's scale: ~15.5k monthly users and ~110k hours a month.
//!
//! It starts the real `ember-server` binary, fills the database with a month of data
//! (users, per-day rows, and the `syncs` log the server writes on every sync), then
//! measures latency and throughput, CPU per request and memory.
//!
//! Run the big one in release mode (a debug build is 10x slower and proves nothing):
//!
//!   cargo test --release -p ember-server --test load -- --ignored --nocapture --test-threads=1
//!
//! Knobs: EMBER_LOAD_USERS (15500), EMBER_LOAD_SYNCS (1300000), EMBER_LOAD_SECS (15).
//! `load_smoke` is a 300-user version that runs in the normal test suite.

mod common;
use common::*;
use rusqlite::{params, Connection};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn env_n(k: &str, d: u64) -> u64 {
    std::env::var(k)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(d)
}
fn token(i: u64) -> String {
    format!("load-token-{i:06}")
}
fn username(i: u64) -> String {
    format!("user{i:06}")
}
fn ip(i: u64) -> String {
    format!("10.{}.{}.{}", (i >> 16) & 255, (i >> 8) & 255, i & 255)
}
fn token_hash(t: &str) -> String {
    Sha256::digest(t.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Insert users and 30 days x 3 projects of history straight into SQLite.
/// Returns rows inserted into `days`.
fn seed_users(db: &std::path::Path, users: u64) -> u64 {
    let mut conn = Connection::open(db).unwrap();
    conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = OFF;")
        .unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let dates: Vec<String> = (1..=30).map(date_ago).collect();
    let mut rows = 0;
    let tx = conn.transaction().unwrap();
    {
        let mut u = tx
            .prepare(
                "INSERT INTO users (id, username, token_hash, created_at) VALUES (?1, ?2, ?3, ?4)",
            )
            .unwrap();
        let mut d = tx.prepare("INSERT INTO days (user_id, project, date, credited_secs, inferred_secs, agent_alone_secs, prompts, generic_prompts) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)").unwrap();
        for i in 0..users {
            let id = i as i64 + 1;
            u.execute(params![
                id,
                username(i),
                token_hash(&token(i)),
                now - 40 * 86_400
            ])
            .unwrap();
            for date in &dates {
                for p in ["web-app", "game", "discord-bot"] {
                    d.execute(params![id, p, date, 1800, 600, 900, 12, 1])
                        .unwrap();
                    rows += 1;
                }
            }
        }
    }
    tx.commit().unwrap();
    rows
}

/// Insert `n` rows into the `syncs` log, spread over the users.
fn seed_syncs(db: &std::path::Path, users: u64, n: u64) {
    let mut conn = Connection::open(db).unwrap();
    conn.execute_batch("PRAGMA synchronous = OFF;").unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let tx = conn.transaction().unwrap();
    {
        let mut s = tx.prepare("INSERT INTO syncs (user_id, at, ledger_entries, ledger_head) VALUES (?1, ?2, ?3, ?4)").unwrap();
        for k in 0..n {
            let user = (k % users) as i64 + 1;
            s.execute(params![
                user,
                // Spread over the last 30 days, inside the server's keep window, so the
                // hourly prune has nothing to delete (as in real use).
                now - 30 * 86_400 + (k as i64) * (30 * 86_400 / n as i64),
                (k / users) as i64 + 1,
                HEAD
            ])
            .unwrap();
        }
    }
    tx.commit().unwrap();
}

#[derive(Default, Clone)]
struct Stats {
    lat_ms: Vec<f64>,
    by_code: std::collections::BTreeMap<u16, u64>,
}
impl Stats {
    fn pct(&mut self, p: f64) -> f64 {
        if self.lat_ms.is_empty() {
            return 0.0;
        }
        self.lat_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
        self.lat_ms[((self.lat_ms.len() - 1) as f64 * p) as usize]
    }
}

/// What a request does: 70% sync, 20% profile JSON, 10% profile page.
fn one_request(a: &ureq::Agent, base: &str, users: u64, n: u64, counter: &AtomicU64) -> (u16, f64) {
    let u = n % users;
    let t0 = Instant::now();
    let code = match n % 10 {
        0..=6 => {
            // Hooks send the last few days of every project they touched.
            let days: Vec<_> = (1..3)
                .flat_map(|d| {
                    ["web-app", "game", "discord-bot"]
                        .map(|p| day(&date_ago(d), p, 1800 + (n % 600) as i64))
                })
                .collect();
            // Entry counts only ever grow for one user (the same user is never hit by
            // two requests at once because there are thousands of users).
            let _ = counter;
            let entries = 1_000_000 + (n / users) as i64;
            send(a, "POST", &format!("{base}/api/sync"), Some(&token(u)), Some(&ip(n)),
                Some(serde_json::json!({"ledger_entries": entries, "ledger_head": HEAD, "days": days}))).0
        }
        7 | 8 => {
            send(
                a,
                "GET",
                &format!("{base}/api/users/{}", username(u)),
                None,
                Some(&ip(n)),
                None,
            )
            .0
        }
        _ => {
            send(
                a,
                "GET",
                &format!("{base}/u/{}", username(u)),
                None,
                Some(&ip(n)),
                None,
            )
            .0
        }
    };
    (code, t0.elapsed().as_secs_f64() * 1000.0)
}

struct Phase {
    name: String,
    requests: u64,
    secs: f64,
    cpu_ms_per_req: f64,
    p50: f64,
    p95: f64,
    p99: f64,
    max: f64,
    ok: u64,
    other: String,
    rss: f64,
}

/// Run requests from `threads` clients. With `target_rps` the clients are paced to
/// that overall rate (how real hooks behave); without it they go flat out.
fn run_phase(
    name: &str,
    s: &Server,
    users: u64,
    threads: usize,
    secs: u64,
    target_rps: Option<f64>,
) -> Phase {
    let stop = Arc::new(AtomicBool::new(false));
    let counter = Arc::new(AtomicU64::new(0));
    let next = Arc::new(AtomicU64::new(0));
    let all = Arc::new(Mutex::new(Stats::default()));
    let cpu0 = s.cpu_secs();
    let t0 = Instant::now();
    let handles: Vec<_> = (0..threads)
        .map(|_| {
            let (stop, counter, next, all) =
                (stop.clone(), counter.clone(), next.clone(), all.clone());
            let base = s.base.clone();
            std::thread::spawn(move || {
                let a = agent();
                let mut local = Stats::default();
                let per_thread = target_rps.map(|r| Duration::from_secs_f64(threads as f64 / r));
                let mut due = Instant::now();
                while !stop.load(Ordering::Relaxed) {
                    if let Some(gap) = per_thread {
                        due += gap;
                        let now = Instant::now();
                        if due > now {
                            std::thread::sleep(due - now);
                        }
                    }
                    let n = next.fetch_add(1, Ordering::Relaxed);
                    let (code, ms) = one_request(&a, &base, users, n, &counter);
                    local.lat_ms.push(ms);
                    *local.by_code.entry(code).or_default() += 1;
                }
                let mut g = all.lock().unwrap();
                g.lat_ms.extend(local.lat_ms);
                for (c, n) in local.by_code {
                    *g.by_code.entry(c).or_default() += n;
                }
            })
        })
        .collect();
    std::thread::sleep(Duration::from_secs(secs));
    stop.store(true, Ordering::Relaxed);
    for h in handles {
        h.join().unwrap();
    }
    let elapsed = t0.elapsed().as_secs_f64();
    let cpu = s.cpu_secs() - cpu0;
    let mut st = all.lock().unwrap().clone();
    let requests = st.lat_ms.len() as u64;
    let ok = *st.by_code.get(&200).unwrap_or(&0);
    let other = st
        .by_code
        .iter()
        .filter(|(c, _)| **c != 200)
        .map(|(c, n)| format!("{c}x{n}"))
        .collect::<Vec<_>>()
        .join(" ");
    Phase {
        name: name.into(),
        requests,
        secs: elapsed,
        cpu_ms_per_req: cpu * 1000.0 / requests.max(1) as f64,
        p50: st.pct(0.50),
        p95: st.pct(0.95),
        p99: st.pct(0.99),
        max: st.pct(1.0),
        ok,
        other,
        rss: s.rss_mb(),
    }
}

fn print_phase(p: &Phase) {
    println!(
        "{:<34} {:>7.0} req/s  p50 {:>6.1}  p95 {:>6.1}  p99 {:>6.1}  max {:>7.1} ms  cpu {:>5.2} ms/req  rss {:>5.0} MB  ok {}/{} {}",
        p.name, p.requests as f64 / p.secs, p.p50, p.p95, p.p99, p.max, p.cpu_ms_per_req, p.rss, p.ok, p.requests, p.other
    );
}

fn seeded_server(name: &str, users: u64, syncs: u64) -> Server {
    // First start creates the schema, then we fill it and start again.
    let first = Server::start(name, true);
    let dir = first.stop_keep_db();
    let db = dir.join("ember.db");
    let rows = seed_users(&db, users);
    if syncs > 0 {
        seed_syncs(&db, users, syncs);
    }
    println!("seeded {users} users, {rows} day rows, {syncs} sync-log rows");
    Server::start_in(name, true, Some(dir))
}

/// Small, fast, runs everywhere: 300 users, a short burst, and a correctness check.
#[test]
fn load_smoke() {
    let s = seeded_server("smoke", 300, 5_000);
    let p = run_phase("smoke: 8 clients flat out", &s, 300, 8, 3, None);
    print_phase(&p);
    assert!(p.requests > 50, "server barely answered: {}", p.requests);
    assert_eq!(p.ok, p.requests, "unexpected errors: {}", p.other);
    // And the data is right: user 0 has 30 days x 3 projects x 1800 s of history.
    let a = agent();
    let (c, body) = send(
        &a,
        "GET",
        &format!("{}/api/users/{}?days=60", s.base, username(0)),
        None,
        Some("9.9.9.9"),
        None,
    );
    assert_eq!(c, 200);
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert!(v["total_credited_secs"].as_i64().unwrap() >= 30 * 3 * 1800);
}

/// New accounts: 15.5k sign-ups through the API (one-off during launch month).
#[test]
#[ignore = "heavy"]
fn signup_burst() {
    let n = env_n("EMBER_LOAD_USERS", 15_500).min(5_000);
    let s = Server::start("signups", true);
    let next = Arc::new(AtomicU64::new(0));
    let t0 = Instant::now();
    let hs: Vec<_> = (0..8)
        .map(|_| {
            let (next, base) = (next.clone(), s.base.clone());
            std::thread::spawn(move || {
                let a = agent();
                let mut lat = vec![];
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= n {
                        break lat;
                    }
                    let t = Instant::now();
                    signup(&a, &base, &username(i), &ip(i));
                    lat.push(t.elapsed().as_secs_f64() * 1000.0);
                }
            })
        })
        .collect();
    let mut lat: Vec<f64> = hs.into_iter().flat_map(|h| h.join().unwrap()).collect();
    lat.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let secs = t0.elapsed().as_secs_f64();
    println!(
        "signups: {n} in {secs:.1}s = {:.0}/s, p50 {:.1} ms, p99 {:.1} ms, db {:.1} MB",
        n as f64 / secs,
        lat[lat.len() / 2],
        lat[lat.len() * 99 / 100],
        s.db_mb()
    );
}

/// The real thing. Compares an empty `syncs` log with a month of syncs in it.
#[test]
#[ignore = "heavy: run with --release"]
fn bounty_scale() {
    let users = env_n("EMBER_LOAD_USERS", 15_500);
    let syncs = env_n("EMBER_LOAD_SYNCS", 1_300_000);
    let secs = env_n("EMBER_LOAD_SECS", 15);
    println!("\n=== Ember load test: {users} users, sync log {syncs} rows, {secs}s per phase ===");

    // 1. A fresh server: day rows only, empty sync log.
    let s = seeded_server("scale-fresh", users, 0);
    println!("db {:.0} MB, rss at start {:.0} MB", s.db_mb(), s.rss_mb());
    // 2,000 people active at once, each syncing every 5 minutes, is about 7 requests/s.
    print_phase(&run_phase(
        "fresh: realistic peak (7 req/s)",
        &s,
        users,
        8,
        secs,
        Some(7.0),
    ));
    print_phase(&run_phase(
        "fresh: 10x peak (70 req/s)",
        &s,
        users,
        16,
        secs,
        Some(70.0),
    ));
    print_phase(&run_phase(
        "fresh: flat out, 16 clients",
        &s,
        users,
        16,
        secs,
        None,
    ));
    drop(s);

    // 2. After a month of use: the sync log has ~1.3M rows (every sync adds one row).
    let s = seeded_server("scale-month", users, syncs);
    println!("db {:.0} MB, rss at start {:.0} MB", s.db_mb(), s.rss_mb());
    print_phase(&run_phase(
        "month in: realistic peak (7 req/s)",
        &s,
        users,
        8,
        secs,
        Some(7.0),
    ));
    print_phase(&run_phase(
        "month in: 10x peak (70 req/s)",
        &s,
        users,
        16,
        secs,
        Some(70.0),
    ));
    print_phase(&run_phase(
        "month in: flat out, 16 clients",
        &s,
        users,
        16,
        secs,
        None,
    ));
    println!("db at end {:.0} MB, rss {:.0} MB", s.db_mb(), s.rss_mb());

    // 3. The server now creates this index itself (so this is a no-op); on a server
    //    without it, `last_ledger_entries` scans the whole `syncs` log on every sync.
    let conn = Connection::open(&s.db).unwrap();
    let t = Instant::now();
    conn.execute_batch("CREATE INDEX IF NOT EXISTS syncs_user ON syncs(user_id, ledger_entries);")
        .unwrap();
    println!(
        "added index syncs(user_id, ledger_entries) in {:.1}s",
        t.elapsed().as_secs_f64()
    );
    drop(conn);
    print_phase(&run_phase(
        "month in + index: realistic peak",
        &s,
        users,
        8,
        secs,
        Some(7.0),
    ));
    print_phase(&run_phase(
        "month in + index: 10x peak",
        &s,
        users,
        16,
        secs,
        Some(70.0),
    ));
    print_phase(&run_phase(
        "month in + index: flat out",
        &s,
        users,
        16,
        secs,
        None,
    ));
    println!("db at end {:.0} MB, rss {:.0} MB", s.db_mb(), s.rss_mb());
}
