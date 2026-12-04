//! Developer tools for load testing, behind `ember-server dev ...`:
//!
//!   dev seed [--users N] [--days N]        fill a fresh database with fake but
//!                                          realistic data (default 5000 users, 90 days)
//!   dev plans                              EXPLAIN QUERY PLAN for the hot queries
//!   dev bench [--requests N] [--concurrency N] [--only TEXT]
//!                                          time the hot routes against that data
//!                                          (--only: just routes whose name has TEXT)
//!
//! The database is `EMBER_DB`. Nothing here runs unless you ask for it. The
//! data is made up (user0000, proj-12-0, ...): no real names, no real work.

use std::time::Instant;

use axum::body::Body;
use axum::http::Request;
use axum::Router;
use ember_core::event::PromptStats;
use ember_core::{receipt, Entry, Event, EventKind};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use tower::ServiceExt;

use crate::api::{self, AppState};
use crate::db;

pub const USAGE: &str = "  ember-server dev seed [--users N] [--days N]
  ember-server dev plans
  ember-server dev bench [--requests N] [--concurrency N] [--only TEXT]";

/// Flags each dev command takes (all with a value).
fn allowed_flags(command: &str) -> Option<&'static [&'static str]> {
    match command {
        "seed" => Some(&["--users", "--days"]),
        "plans" => Some(&[]),
        "bench" => Some(&["--requests", "--concurrency", "--only"]),
        _ => None,
    }
}

/// Check the words after `dev`: a known command and only its own flags.
pub fn check_args(args: &[String]) -> Result<(), String> {
    let usage = || format!("usage:\n{USAGE}");
    let command = args.first().ok_or_else(usage)?;
    let flags = allowed_flags(command)
        .ok_or_else(|| format!("unknown dev command `{command}`\n{}", usage()))?;
    let mut rest = args[1..].iter();
    while let Some(arg) = rest.next() {
        if !flags.contains(&arg.as_str()) {
            return Err(format!(
                "unexpected `{arg}` for `dev {command}`\n{}",
                usage()
            ));
        }
        let value = rest.next().ok_or(format!("{arg} needs a value"))?;
        // `--only` is a piece of a route's name; the rest are counts.
        let is_count = arg != "--only";
        if is_count && value.parse::<usize>().ok().filter(|n| *n > 0).is_none() {
            return Err(format!("{arg} needs a positive number, got `{value}`"));
        }
    }
    Ok(())
}

fn number(args: &[String], flag: &str, default: usize) -> usize {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// A small repeatable random number generator, so a seed is the same every time.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    /// A number in `lo..=hi`.
    fn between(&mut self, lo: i64, hi: i64) -> i64 {
        lo + (self.next() % (hi - lo + 1) as u64) as i64
    }
}

pub fn username(i: usize) -> String {
    format!("user{i:04}")
}

pub fn token(i: usize) -> String {
    format!("seed-token-{i}")
}

pub fn project(i: usize, k: usize) -> String {
    format!("proj-{i}-{k}")
}

/// The id of user `i`'s seeded submission.
pub fn submission_id(i: usize) -> String {
    db::hash_token(&format!("submission-{i}"))[..32].to_string()
}

/// A program key not tied to any program (for the stats routes).
pub fn program_key() -> &'static str {
    "ember_pk_seed0000000000000000000000000000"
}

/// The seeded program, its key, and how many people are on its roster.
pub const PROGRAM: &str = "seed-program";
pub const PROGRAM_KEY: &str = "ember_pk_seedprogram00000000000000000000";
const ROSTER: usize = 1_000;
const CREW_SIZE: usize = 5;

fn now() -> i64 {
    api::now()
}

/// What `seed` made, for the summary line.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Seeded {
    pub users: usize,
    pub days: usize,
    pub syncs: usize,
    pub submissions: usize,
    pub heartbeats: usize,
    pub blocks: usize,
}

/// A small ledger for a receipt: prompts, agent stops and edits, about every
/// 30 to 90 seconds, starting at `base`. Returns the receipt JSON.
fn fake_receipt(rng: &mut Rng, project: &str, base: i64, entries: usize) -> Value {
    let mut ledger: Vec<Entry> = Vec::new();
    let mut ts = base;
    for n in 0..entries {
        ts += rng.between(30, 90);
        let kind = match n % 4 {
            0 => EventKind::Prompt(PromptStats {
                chars: 80,
                words: 14,
                generic: false,
                sim: None,
            }),
            1 => EventKind::AgentStop,
            2 => EventKind::HumanEdit,
            _ => EventKind::TestRun,
        };
        let event = Event {
            ts,
            project: project.into(),
            tool: "claude-code".into(),
            kind,
            diff: None,
        };
        let next = Entry::next(ledger.last(), event);
        ledger.push(next);
    }
    let r = receipt::build(&ledger, project, base, ts + 1, vec![]);
    serde_json::to_value(&r).expect("receipts serialize")
}

fn has_table(conn: &Connection, name: &str) -> rusqlite::Result<bool> {
    conn.prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1")?
        .exists(params![name])
}

/// Fill an empty database. Refuses one that already has users.
pub fn seed(conn: &mut Connection, users: usize, days: usize) -> Result<Seeded, String> {
    let sql = |e: rusqlite::Error| format!("database error: {e}");
    let existing: i64 = conn
        .query_row("SELECT COUNT(*) FROM users", [], |r| r.get(0))
        .map_err(sql)?;
    if existing > 0 {
        return Err("this database already has users: seed a fresh one".into());
    }
    let with_blocks = has_table(conn, "blocks").map_err(sql)?;
    // Seeding is a bulk load: no need to wait for the disk on every row.
    conn.execute_batch("PRAGMA synchronous = OFF;")
        .map_err(sql)?;
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut out = Seeded::default();
    let t = now();
    let tx = conn.transaction().map_err(sql)?;
    {
        let mut user_q = tx
            .prepare(
                "INSERT INTO users (id, username, token_hash, created_at, last_sync_at, hc_id, slack_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )
            .map_err(sql)?;
        let mut day_q = tx
            .prepare("INSERT INTO days VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)")
            .map_err(sql)?;
        let mut sync_q = tx
            .prepare("INSERT INTO syncs VALUES (?1, ?2, ?3, ?4)")
            .map_err(sql)?;
        let mut editor_q = tx
            .prepare("INSERT INTO editor_days VALUES (?1, ?2, ?3, ?4)")
            .map_err(sql)?;
        let mut beat_q = tx
            .prepare("INSERT INTO heartbeats VALUES (?1, ?2, ?3, 'coding', ?4)")
            .map_err(sql)?;
        let mut private_q = tx
            .prepare("INSERT INTO private_projects VALUES (?1, ?2)")
            .map_err(sql)?;
        let mut repo_q = tx
            .prepare("INSERT INTO project_repos VALUES (?1, ?2, ?3)")
            .map_err(sql)?;
        let mut block_q = if with_blocks {
            Some(
                tx.prepare("INSERT INTO blocks VALUES (?1, ?2, ?3, ?4, ?5, ?6)")
                    .map_err(sql)?,
            )
        } else {
            None
        };
        let dates: Vec<String> = (0..days)
            .map(|d| ember_core::utc_date(t - d as i64 * 86_400))
            .collect();
        for i in 0..users {
            let id = i as i64 + 1;
            user_q
                .execute(params![
                    id,
                    username(i),
                    db::hash_token(&token(i)),
                    t - (days as i64 + 10) * 86_400,
                    t - rng.between(0, 3_600),
                    format!("hc{i}"),
                    format!("U{i:07}")
                ])
                .map_err(sql)?;
            let projects = rng.between(3, 5) as usize;
            for (d, date) in dates.iter().enumerate() {
                // Most people skip some days.
                if rng.between(0, 9) < 3 {
                    continue;
                }
                for k in 0..projects {
                    if rng.between(0, 9) < 5 {
                        continue;
                    }
                    let credited = rng.between(600, 14_400);
                    day_q
                        .execute(params![
                            id,
                            project(i, k),
                            date,
                            credited,
                            rng.between(0, credited / 3),
                            rng.between(0, 20_000),
                            rng.between(2, 80),
                            rng.between(0, 5)
                        ])
                        .map_err(sql)?;
                    out.days += 1;
                }
                editor_q
                    .execute(params![id, project(i, 0), date, rng.between(0, 7_200)])
                    .map_err(sql)?;
                if let (Some(q), true) = (&mut block_q, d < 30) {
                    let mut start = ember_core::parse_rfc3339(&format!("{date}T08:00:00Z"))
                        .unwrap_or(0)
                        + rng.between(0, 7_200);
                    for _ in 0..6 {
                        let len = rng.between(300, 2_700);
                        let kind = ["human", "inferred", "agent"][rng.between(0, 2) as usize];
                        q.execute(params![
                            id,
                            project(i, rng.between(0, projects as i64 - 1) as usize),
                            start,
                            start + len,
                            kind,
                            "claude-code"
                        ])
                        .map_err(sql)?;
                        start += len + rng.between(60, 3_600);
                        out.blocks += 1;
                    }
                }
            }
            // About a month of syncs: every one adds entries and a new head.
            for s in 0..30 {
                let head = db::hash_token(&format!("head-{i}-{s}"));
                sync_q
                    .execute(params![id, t - (30 - s) * 86_400, (s + 1) * 100, head])
                    .map_err(sql)?;
                out.syncs += 1;
            }
            for b in 0..40 {
                beat_q
                    .execute(params![
                        id,
                        (t - 3_600 + b * 60) * 1000,
                        project(i, 0),
                        b % 2
                    ])
                    .map_err(sql)?;
                out.heartbeats += 1;
            }
            if i % 20 == 0 {
                private_q.execute(params![id, project(i, 1)]).map_err(sql)?;
            }
            if i % 5 == 0 {
                repo_q
                    .execute(params![
                        id,
                        project(i, 0),
                        format!("https://github.com/seed/repo{i}")
                    ])
                    .map_err(sql)?;
            }
            out.users += 1;
        }
        tx.execute(
            "INSERT INTO program_keys (name, key_hash, created_at) VALUES ('seed-stats', ?1, ?2)",
            params![db::hash_token(program_key()), t],
        )
        .map_err(sql)?;
        tx.execute(
            "INSERT INTO program_keys (name, key_hash, created_at, program_slug)
             VALUES ('seed-program', ?1, ?2, ?3)",
            params![db::hash_token(PROGRAM_KEY), t, PROGRAM],
        )
        .map_err(sql)?;
        tx.execute(
            "INSERT INTO programs (slug, name, weekly_cap_secs, created_at) VALUES (?1, 'Seed program', 36000, ?2)",
            params![PROGRAM, t],
        )
        .map_err(sql)?;
        // Six in ten people are on the leaderboard.
        let mut optin_q = tx
            .prepare("INSERT INTO leaderboard_optin VALUES (?1, ?2)")
            .map_err(sql)?;
        for i in (0..users).filter(|i| i % 10 < 6) {
            optin_q
                .execute(params![i as i64 + 1, t - 86_400])
                .map_err(sql)?;
        }
        // The program: crews of five, each person on their first project.
        let roster = users.min(ROSTER);
        let mut crew_q = tx
            .prepare("INSERT INTO crews (id, program, name, team, created_at) VALUES (?1, ?2, ?3, ?4, ?5)")
            .map_err(sql)?;
        let mut member_q = tx
            .prepare("INSERT INTO crew_members VALUES (?1, ?2, ?3, ?4)")
            .map_err(sql)?;
        for c in 0..roster.div_ceil(CREW_SIZE) {
            crew_q
                .execute(params![
                    c as i64 + 1,
                    PROGRAM,
                    format!("Crew {c}"),
                    format!("Team {}", c % 4),
                    t
                ])
                .map_err(sql)?;
        }
        for i in 0..roster {
            member_q
                .execute(params![
                    (i / CREW_SIZE) as i64 + 1,
                    i as i64 + 1,
                    project(i, 0),
                    t
                ])
                .map_err(sql)?;
        }
    }
    // One submission each, with a real receipt, from a few days ago.
    for i in 0..users {
        let base = t - rng.between(2, 20) * 86_400;
        let name = project(i, 0);
        let r = fake_receipt(&mut rng, &name, base, 80);
        let review =
            receipt::review(&serde_json::from_value(r.clone()).map_err(|e| e.to_string())?);
        let review_json =
            json!({"review": review, "anchored_heads": 0, "sealed": false, "witnessed_secs": 0});
        let (first, last) = (base, base + 80 * 90);
        tx.execute(
            "INSERT INTO submissions (id, user_id, project, created_at, claimed_secs, receipt, review,
                                      win_from, win_to, verified_secs, first_ts, last_ts)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                submission_id(i),
                i as i64 + 1,
                name,
                t - 86_400,
                r["claimed_secs"].as_i64().unwrap_or(0),
                r.to_string(),
                review_json.to_string(),
                first,
                last,
                0,
                first,
                last
            ],
        )
        .map_err(sql)?;
        out.submissions += 1;
        // A reviewer has looked at a third of the roster's submissions.
        if i < users.min(ROSTER) && i % 3 == 0 {
            tx.execute(
                "INSERT INTO approvals (program, submission_id, user_id, week, decision, approved_secs,
                                        verified_secs, note, reviewer, at)
                 VALUES (?1, ?2, ?3, ?4, 'approved', 3600, 3600, '', 'seed', ?5)",
                params![PROGRAM, submission_id(i), i as i64 + 1, ember_core::utc_date(base), t],
            )
            .map_err(sql)?;
        }
    }
    tx.commit().map_err(sql)?;
    conn.execute_batch("PRAGMA synchronous = NORMAL; ANALYZE;")
        .map_err(sql)?;
    Ok(out)
}

/// The hot queries, as the server runs them (copied from `db.rs` and
/// `program.rs`). A test keeps them free of full table scans.
pub const HOT_QUERIES: &[(&str, &str)] = &[
    ("sync: last entries", "SELECT COALESCE(MAX(ledger_entries), 0) FROM syncs WHERE user_id = 1"),
    ("sync: last head", "SELECT ledger_head FROM syncs WHERE user_id = 1 ORDER BY rowid DESC LIMIT 1"),
    ("sync: day total", "SELECT project, credited_secs FROM days WHERE user_id = 1 AND date = '2026-12-01'"),
    ("profile: projects", "SELECT project, SUM(credited_secs), SUM(agent_alone_secs), SUM(prompts), MAX(date) FROM days WHERE user_id = 1 AND date >= '2026-11-01' GROUP BY project"),
    ("profile: daily", "SELECT date, SUM(credited_secs), SUM(agent_alone_secs) FROM days WHERE user_id = 1 AND date >= '2026-11-01' GROUP BY date ORDER BY date"),
    ("profile: verified", "SELECT verified_secs, review FROM submissions WHERE user_id = 1"),
    ("profile: editor", "SELECT project, SUM(secs) FROM editor_days WHERE user_id = 1 AND date >= '2026-11-01' GROUP BY project"),
    ("profile: last sync", "SELECT MAX(at) FROM syncs WHERE user_id = 1"),
    ("submit: sync heads", "SELECT ledger_entries, ledger_head, at FROM syncs WHERE user_id = 1"),
    ("submit: overlap", "SELECT project, first_ts, last_ts FROM submissions WHERE user_id = 1 AND last_ts > 0 AND first_ts <= 9 AND 1 <= last_ts"),
    ("receipt page", "SELECT s.user_id, u.username, s.project FROM submissions s JOIN users u ON u.id = s.user_id WHERE s.id = 'x'"),
    ("project page: days", "SELECT date, credited_secs, agent_alone_secs FROM days WHERE user_id = 1 AND project = 'p' AND date >= '2026-11-01' ORDER BY date"),
    ("project page: submissions", "SELECT id, created_at, claimed_secs, verified_secs, review FROM submissions WHERE user_id = 1 AND project = 'p' ORDER BY created_at DESC, id LIMIT 50"),
    ("hackatime: projects", "SELECT project, SUM(credited_secs) FROM days WHERE user_id = 1 AND date >= '2026-11-01' AND date <= '2026-12-01' GROUP BY project"),
    ("hackatime: by day", "SELECT date, project, credited_secs FROM days WHERE user_id = 1 AND date >= '2026-11-01' AND date <= '2026-12-01' ORDER BY date, project"),
    ("program: all users", "SELECT COALESCE(SUM(credited_secs), 0) FROM days WHERE date >= '2026-11-01' AND date <= '2026-12-01'"),
    ("program: key", "SELECT name FROM program_keys WHERE key_hash = 'x' AND revoked = 0"),
    ("user by token", "SELECT id, username FROM users WHERE token_hash = 'x'"),
    ("user by slack id", "SELECT id, username FROM users WHERE slack_id = 'x'"),
    ("leaderboard", "SELECT u.username, SUM(MIN(d.secs, 50400)) AS total FROM (SELECT user_id, date, SUM(credited_secs) AS secs FROM days WHERE date BETWEEN '2026-11-30' AND '2026-12-06' GROUP BY date, user_id) d JOIN users u ON u.id = d.user_id JOIN leaderboard_optin o ON o.user_id = u.id WHERE u.suspended_at IS NULL GROUP BY u.id HAVING total > 0 ORDER BY total DESC, u.username ASC"),
    ("blocks: a week", "SELECT start_ts, end_ts, project, tool, kind FROM blocks WHERE user_id = 1 AND end_ts > 1 AND start_ts < 9 ORDER BY start_ts LIMIT 5001"),
    ("export: days", "SELECT project, date, credited_secs FROM days WHERE user_id = 1 ORDER BY date, project"),
    ("export: syncs", "SELECT at, ledger_entries, ledger_head FROM syncs WHERE user_id = 1 ORDER BY rowid"),
    ("export: submissions", "SELECT id, project FROM submissions WHERE user_id = 1 ORDER BY created_at"),
    ("program: roster", "SELECT c.id, u.id FROM crew_members m JOIN crews c ON c.id = m.crew_id JOIN users u ON u.id = m.user_id WHERE c.program = 'x' ORDER BY c.team, c.name, u.username"),
    ("program: member credited", "SELECT COALESCE(SUM(credited_secs), 0) FROM days WHERE user_id = 1 AND project = 'p' AND date >= '2026-11-30' AND date <= '2026-12-06'"),
    ("program: member submissions", "SELECT id FROM submissions WHERE user_id = 1 AND project = 'p' AND win_to >= 1 AND win_to <= 9 ORDER BY created_at, id"),
    ("program: member approved", "SELECT COALESCE(SUM(a.approved_secs), 0) FROM approvals a WHERE a.program = 'x' AND a.user_id = 1 AND a.week = 'w' AND a.decision = 'approved' AND a.submission_id != 'y' AND a.id = (SELECT MAX(b.id) FROM approvals b WHERE b.program = a.program AND b.submission_id = a.submission_id)"),
    ("program: decision", "SELECT decision FROM approvals WHERE program = 'x' AND submission_id = 'y' ORDER BY id DESC LIMIT 1"),
    ("program: manual hours", "SELECT COALESCE(SUM(secs), 0) FROM manual_hours WHERE program = 'x' AND user_id = 1 AND week = 'w' AND voided_at IS NULL"),
    ("heartbeats: last before", "SELECT MAX(time_ms) FROM heartbeats WHERE user_id = 1 AND time_ms < 9"),
    ("heartbeats: day", "SELECT time_ms, project FROM heartbeats WHERE user_id = 1 AND time_ms >= 1 AND time_ms < 9 ORDER BY time_ms, project"),
    ("heartbeats: old ones", "DELETE FROM heartbeats WHERE time_ms < 1"),
];

/// Lines of `EXPLAIN QUERY PLAN` output for `sql`.
pub fn plan(conn: &Connection, sql: &str) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(3))?;
    rows.collect()
}

/// Whether a plan reads a whole table (an index scan is fine, a table scan is not).
pub fn scans_table(plan: &[String]) -> bool {
    // `SCAN d` of a subquery (listed as CO-ROUTINE d or MATERIALIZE d) reads
    // the subquery's rows, not a table.
    let is_subquery = |name: &str| {
        plan.iter().any(|l| {
            l.strip_prefix("CO-ROUTINE ")
                .or_else(|| l.strip_prefix("MATERIALIZE "))
                .is_some_and(|n| n == name)
        })
    };
    plan.iter().any(|l| {
        l.strip_prefix("SCAN ")
            .is_some_and(|rest| !l.contains("USING") && !is_subquery(rest))
    })
}

fn print_plans(conn: &Connection) -> Result<String, String> {
    let mut out = String::new();
    for (name, sql) in HOT_QUERIES {
        let lines = plan(conn, sql).map_err(|e| format!("{name}: {e}"))?;
        let flag = if scans_table(&lines) {
            "  <-- TABLE SCAN"
        } else {
            ""
        };
        out.push_str(&format!("{name}{flag}\n"));
        for l in lines {
            out.push_str(&format!("    {l}\n"));
        }
    }
    Ok(out)
}

// ---- the benchmark ----------------------------------------------------------

/// One request to send.
struct Req {
    method: &'static str,
    uri: String,
    token: Option<String>,
    body: Option<Value>,
}

/// A hot route: its name, and how to make the n-th request for a given user.
struct Case {
    name: &'static str,
    make: Box<dyn Fn(usize, usize) -> Req + Send + Sync>,
}

fn get(uri: String, token: Option<String>) -> Req {
    Req {
        method: "GET",
        uri,
        token,
        body: None,
    }
}

fn cases() -> Vec<Case> {
    let case = |name, make: Box<dyn Fn(usize, usize) -> Req + Send + Sync>| Case { name, make };
    let key = Some(program_key().to_string());
    let today = ember_core::utc_date(now());
    let month_ago = ember_core::utc_date(now() - 30 * 86_400);
    let (k1, k2, k3) = (key.clone(), key.clone(), key);
    let (t1, m1) = (today.clone(), month_ago.clone());
    vec![
        case(
            "POST /api/sync (7 days, 3 projects)",
            Box::new(move |i, n| {
                let days: Vec<Value> = (0..7)
                    .flat_map(|d| {
                        let date = ember_core::utc_date(now() - d * 86_400);
                        (0..3).map(move |k| {
                            json!({
                                "date": date, "project": project(i, k), "credited_secs": 1_800,
                                "inferred_secs": 300, "agent_alone_secs": 900, "prompts": 12,
                                "generic_prompts": 1
                            })
                        })
                    })
                    .collect();
                Req {
                    method: "POST",
                    uri: "/api/sync".into(),
                    token: Some(token(i)),
                    body: Some(json!({
                        "ledger_entries": 1_000_000 + n,
                        "ledger_head": db::hash_token(&format!("bench-{i}-{n}")),
                        "days": days
                    })),
                }
            }),
        ),
        case(
            "POST /api/submissions (80-entry receipt)",
            Box::new(|i, n| {
                // Far from the seeded receipts so nothing overlaps.
                let base = now() - 10_000 - (n as i64 % 50) * 10_000;
                let mut rng = Rng(0xABCD ^ (i as u64) << 8 ^ n as u64);
                Req {
                    method: "POST",
                    uri: "/api/submissions".into(),
                    token: Some(token(i)),
                    body: Some(fake_receipt(&mut rng, &project(i, 2), base, 80)),
                }
            }),
        ),
        case(
            "GET /u/{user} (profile page)",
            Box::new(|i, _| get(format!("/u/{}", username(i)), None)),
        ),
        case(
            "GET /u/{user}?days=90",
            Box::new(|i, _| get(format!("/u/{}?days=90", username(i)), None)),
        ),
        case(
            "GET /api/users/{user} (profile JSON)",
            Box::new(|i, _| get(format!("/api/users/{}", username(i)), None)),
        ),
        case(
            "GET /api/users/{user}/stats (live stats)",
            Box::new(|i, _| get(format!("/api/users/{}/stats", username(i)), None)),
        ),
        case(
            "GET /u/{user}/{project}",
            Box::new(|i, _| get(format!("/u/{}/{}", username(i), project(i, 0)), None)),
        ),
        case(
            "GET /s/{id} (receipt page)",
            Box::new(|i, _| get(format!("/s/{}", submission_id(i)), None)),
        ),
        case(
            "GET /api/submissions/{id}",
            Box::new(|i, _| get(format!("/api/submissions/{}", submission_id(i)), None)),
        ),
        case(
            "GET /api/summary (WakaTime style)",
            Box::new(|i, _| {
                get(
                    format!("/api/summary?user={}&range=last_30_days", username(i)),
                    None,
                )
            }),
        ),
        case(
            "GET /api/v1/users/{user}/stats (Hackatime)",
            Box::new(|i, _| {
                get(
                    format!("/api/v1/users/{}/stats?features=projects", username(i)),
                    None,
                )
            }),
        ),
        case(
            "GET /api/hackatime/v1/users/current/summaries",
            Box::new(move |i, _| {
                get(
                    format!("/api/hackatime/v1/users/current/summaries?start={m1}&end={t1}"),
                    Some(token(i)),
                )
            }),
        ),
        case(
            "GET /api/hackatime/v1/users/current/statusbar/today",
            Box::new(|i, _| {
                get(
                    "/api/hackatime/v1/users/current/statusbar/today".into(),
                    Some(token(i)),
                )
            }),
        ),
        case(
            "POST /api/hackatime/v1/users/current/heartbeats.bulk (20)",
            Box::new(|i, n| {
                let beats: Vec<Value> = (0..20)
                .map(|b| json!({"time": (now() - 600 + b + (n as i64 % 1000) * 1000) as f64 + 0.5, "project": project(i, 0), "category": "coding", "is_write": b % 2 == 0, "entity": "x"}))
                .collect();
                Req {
                    method: "POST",
                    uri: "/api/hackatime/v1/users/current/heartbeats.bulk".into(),
                    token: Some(token(i)),
                    body: Some(json!(beats)),
                }
            }),
        ),
        case(
            "GET /api/v1/stats (all users, program key)",
            Box::new(move |_, _| {
                get(
                    format!("/api/v1/stats?start_date={month_ago}&end_date={today}"),
                    k1.clone(),
                )
            }),
        ),
        case(
            "GET /api/v1/programs/users/stats (50 users)",
            Box::new(move |i, _| {
                let names: Vec<String> = (0..50).map(|k| username((i + k * 97) % 5000)).collect();
                get(
                    format!("/api/v1/programs/users/stats?usernames={}", names.join(",")),
                    k2.clone(),
                )
            }),
        ),
        case(
            "GET /api/v1/users/{user}/stats (program key, trust)",
            Box::new(move |i, _| {
                get(
                    format!("/api/v1/users/{}/stats?features=projects", username(i)),
                    k3.clone(),
                )
            }),
        ),
        case(
            "GET /api/users/{user}/blocks (public)",
            Box::new(|i, _| get(format!("/api/users/{}/blocks", username(i)), None)),
        ),
        case(
            "GET /api/users/{user}/blocks (own token)",
            Box::new(|i, _| get(format!("/api/users/{}/blocks", username(i)), Some(token(i)))),
        ),
        case(
            "GET /api/leaderboard (day)",
            Box::new(|_, _| get("/api/leaderboard?period=day".into(), None)),
        ),
        case(
            "GET /api/leaderboard (week)",
            Box::new(|_, _| get("/api/leaderboard?period=week".into(), None)),
        ),
        case(
            "GET /leaderboard (page)",
            Box::new(|_, _| get("/leaderboard?period=week".into(), None)),
        ),
        case(
            "GET /api/me/export (account export)",
            Box::new(|i, _| get("/api/me/export".into(), Some(token(i)))),
        ),
        case(
            "GET /api/me",
            Box::new(|i, _| get("/api/me".into(), Some(token(i)))),
        ),
        case(
            "GET /api/programs/{slug}/totals (1000 members)",
            Box::new(|_, _| {
                get(
                    format!("/api/programs/{PROGRAM}/totals"),
                    Some(PROGRAM_KEY.to_string()),
                )
            }),
        ),
        case(
            "GET /api/programs/{slug}/submissions (review queue)",
            Box::new(|_, _| {
                get(
                    format!("/api/programs/{PROGRAM}/submissions"),
                    Some(PROGRAM_KEY.to_string()),
                )
            }),
        ),
    ]
}

async fn send(app: &Router, r: Req) -> u16 {
    let mut req = Request::builder().method(r.method).uri(r.uri);
    if let Some(t) = &r.token {
        req = req.header("authorization", format!("Bearer {t}"));
    }
    let body = match r.body {
        Some(v) => {
            req = req.header("content-type", "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let res = app.clone().oneshot(req.body(body).expect("request")).await;
    match res {
        Ok(res) => {
            let status = res.status().as_u16();
            let _ = axum::body::to_bytes(res.into_body(), usize::MAX).await;
            status
        }
        Err(_) => 599,
    }
}

/// The most time one route gets. Slower ones are cut short after this.
const BUDGET: std::time::Duration = std::time::Duration::from_secs(20);

/// One result row of the benchmark.
#[derive(Debug)]
pub struct Timing {
    pub name: &'static str,
    pub status: u16,
    pub errors: usize,
    /// How many requests finished before the time budget ran out.
    pub done: usize,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub max_ms: f64,
    pub per_sec: f64,
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let i = ((sorted.len() as f64 * p).ceil() as usize).clamp(1, sorted.len()) - 1;
    sorted[i]
}

async fn run_case(
    app: &Router,
    case: &Case,
    users: usize,
    requests: usize,
    workers: usize,
) -> Timing {
    let started = Instant::now();
    let mut tasks = tokio::task::JoinSet::new();
    for w in 0..workers {
        let app = app.clone();
        // Each worker takes every `workers`-th request.
        let reqs: Vec<(usize, usize)> = (0..requests)
            .filter(|n| n % workers == w)
            .map(|n| ((n * 7_919 + 13) % users, n))
            .collect();
        let made: Vec<Req> = reqs.iter().map(|(u, n)| (case.make)(*u, *n)).collect();
        tasks.spawn(async move {
            let mut out = Vec::new();
            for r in made {
                // A route that is far too slow stops early; the table says so.
                if started.elapsed() > BUDGET {
                    break;
                }
                let t = Instant::now();
                let status = send(&app, r).await;
                out.push((t.elapsed().as_secs_f64() * 1000.0, status));
            }
            out
        });
    }
    let mut times = Vec::new();
    let mut status = 0;
    let mut errors = 0;
    while let Some(Ok(batch)) = tasks.join_next().await {
        for (ms, s) in batch {
            if s >= 400 {
                errors += 1;
            }
            status = status.max(s);
            times.push(ms);
        }
    }
    let wall = started.elapsed().as_secs_f64();
    times.sort_by(|a, b| a.total_cmp(b));
    Timing {
        name: case.name,
        status,
        errors,
        done: times.len(),
        p50_ms: percentile(&times, 0.5),
        p95_ms: percentile(&times, 0.95),
        max_ms: *times.last().unwrap_or(&0.0),
        per_sec: times.len() as f64 / wall,
    }
}

/// Time every hot route. Needs a seeded database.
pub async fn bench(
    path: &str,
    requests: usize,
    workers: usize,
    only: Option<&str>,
) -> Result<String, String> {
    let conn = db::open(path).map_err(|e| format!("cannot open {path}: {e}"))?;
    let users: i64 = conn
        .query_row("SELECT COUNT(*) FROM users", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    if users == 0 {
        return Err("the database is empty: run `ember-server dev seed` first".into());
    }
    let app = api::router(AppState::new(conn, false).without_rate_limits());
    let mut out = format!(
        "{users} users, {requests} requests per route, {workers} at a time (in-process, no network)\n\n\
         | route | p50 ms | p95 ms | max ms | req/s | errors |\n|---|---:|---:|---:|---:|---:|\n"
    );
    for case in cases()
        .into_iter()
        .filter(|c| only.is_none_or(|o| c.name.contains(o)))
    {
        let t = run_case(&app, &case, users as usize, requests, workers).await;
        let mut note = match t.errors {
            0 => "0".to_string(),
            n => format!("{n} (HTTP {})", t.status),
        };
        if t.done < requests {
            note.push_str(&format!(" (stopped after {} requests)", t.done));
        }
        out.push_str(&format!(
            "| {} | {:.1} | {:.1} | {:.1} | {:.0} | {} |\n",
            t.name, t.p50_ms, t.p95_ms, t.max_ms, t.per_sec, note
        ));
    }
    Ok(out)
}

/// `ember-server dev ...` (everything after `dev`). Async because `bench`
/// drives the server's own router.
pub async fn run(path: &str, args: &[String]) -> Result<String, String> {
    match args[0].as_str() {
        "seed" => {
            let mut conn = db::open(path).map_err(|e| format!("cannot open {path}: {e}"))?;
            let started = Instant::now();
            let s = seed(
                &mut conn,
                number(args, "--users", 5_000),
                number(args, "--days", 90),
            )?;
            Ok(format!(
                "Seeded {path} in {:.1}s: {} users, {} user-days, {} syncs, {} submissions, {} heartbeats, {} blocks.\n\
                 Tokens are seed-token-N, program key {}.",
                started.elapsed().as_secs_f64(),
                s.users, s.days, s.syncs, s.submissions, s.heartbeats, s.blocks, program_key()
            ))
        }
        "plans" => {
            let conn = db::open(path).map_err(|e| format!("cannot open {path}: {e}"))?;
            print_plans(&conn)
        }
        _ => {
            let only = args
                .iter()
                .position(|a| a == "--only")
                .and_then(|i| args.get(i + 1))
                .map(String::as_str);
            let n = number(args, "--requests", 300);
            bench(path, n, number(args, "--concurrency", 8), only).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn dev_arguments_are_checked() {
        assert!(check_args(&args(&["seed"])).is_ok());
        assert!(check_args(&args(&["seed", "--users", "10", "--days", "5"])).is_ok());
        assert!(check_args(&args(&["bench", "--requests", "50", "--concurrency", "4"])).is_ok());
        assert!(check_args(&args(&["plans"])).is_ok());
        assert!(check_args(&args(&["bench", "--only", "leaderboard"])).is_ok());
        assert!(check_args(&args(&["bench", "--requests", "x"])).is_err());
        for bad in [
            &[][..],
            &["nope"],
            &["seed", "--requests", "5"],
            &["seed", "--users"],
            &["seed", "--users", "abc"],
            &["seed", "--users", "0"],
            &["plans", "--users", "5"],
            &["seed", "stray"],
        ] {
            assert!(check_args(&args(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn seeding_fills_every_table_and_refuses_a_second_time() {
        let mut conn = db::open(":memory:").unwrap();
        let s = seed(&mut conn, 20, 10).unwrap();
        assert_eq!((s.users, s.submissions), (20, 20));
        assert!(s.days > 20 && s.syncs == 600 && s.heartbeats == 800);
        let count = |t: &str| -> i64 {
            conn.query_row(&format!("SELECT COUNT(*) FROM {t}"), [], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(count("users"), 20);
        assert_eq!(count("submissions"), 20);
        assert_eq!(count("program_keys"), 2);
        assert_eq!(count("programs"), 1);
        assert_eq!(count("crew_members"), 20);
        assert_eq!(count("leaderboard_optin"), 12);
        assert!(count("approvals") > 0 && count("blocks") > 0);
        assert!(count("editor_days") > 20 && count("project_repos") == 4);
        assert!(seed(&mut conn, 5, 5)
            .unwrap_err()
            .contains("already has users"));
        // The seeded names and tokens are the ones the bench uses.
        let id: i64 = conn
            .query_row(
                "SELECT id FROM users WHERE token_hash = ?1 AND username = ?2",
                params![db::hash_token(&token(3)), username(3)],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(id, 4);
        assert!(db::submission(&conn, &submission_id(3)).unwrap().is_some());
        assert!(db::program_for_key(&conn, program_key()).unwrap().is_some());
    }

    #[test]
    fn seeded_days_obey_the_daily_limit() {
        let mut conn = db::open(":memory:").unwrap();
        seed(&mut conn, 30, 20).unwrap();
        let worst: i64 = conn
            .query_row(
                "SELECT MAX(s) FROM (SELECT SUM(credited_secs) s FROM days GROUP BY user_id, date)",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(worst <= 5 * 14_400, "{worst}");
    }

    #[test]
    fn hot_queries_never_scan_a_whole_table() {
        // Enough people that the planner prefers the indexes (on a handful of
        // rows it may choose to read a whole table, which is fine there).
        let mut conn = db::open(":memory:").unwrap();
        seed(&mut conn, 400, 10).unwrap();
        for (name, sql) in HOT_QUERIES {
            let lines = plan(&conn, sql).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(!scans_table(&lines), "{name} scans a table: {lines:?}");
        }
    }

    #[test]
    fn the_plan_checker_tells_scans_from_searches() {
        assert!(scans_table(&["SCAN days".to_string()]));
        assert!(!scans_table(&[
            "SCAN days USING COVERING INDEX days_date".to_string()
        ]));
        assert!(!scans_table(&[
            "SEARCH days USING INDEX x (user_id=?)".to_string()
        ]));
    }

    #[test]
    fn percentiles_pick_the_right_sample() {
        let v: Vec<f64> = (1..=100).map(f64::from).collect();
        assert_eq!(percentile(&v, 0.5), 50.0);
        assert_eq!(percentile(&v, 0.95), 95.0);
        assert_eq!(percentile(&[7.0], 0.95), 7.0);
    }

    #[tokio::test]
    async fn the_bench_runs_every_route_against_a_small_seed() {
        let dir = std::env::temp_dir().join(format!("ember-bench-{}.db", std::process::id()));
        let path = dir.to_string_lossy().into_owned();
        let _ = std::fs::remove_file(&path);
        {
            let mut conn = db::open(&path).unwrap();
            seed(&mut conn, 12, 10).unwrap();
        }
        // The table is a markdown table with one row per route.
        let table = bench(&path, 10, 2, None).await.unwrap();
        let rows = table.lines().filter(|l| l.starts_with("| ")).count();
        assert_eq!(rows, cases().len() + 1, "{table}");
        // Every route answered successfully.
        for line in table
            .lines()
            .filter(|l| l.starts_with("| GET") || l.starts_with("| POST"))
        {
            assert!(line.trim_end().ends_with("| 0 |"), "errors in: {line}");
        }
        let _ = std::fs::remove_file(&path);
    }
}
