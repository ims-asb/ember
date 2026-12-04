//! RED TEAM: attacks on the running server (real binary, temp database).
//! A FAILING test marks an open gap (docs/redteam-findings.md). `control_*` tests pass.

use ember_core::receipt;
use ember_core::{Entry, Event, EventKind};
use serde_json::{json, Value};
use std::process::{Child, Command};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

struct Server {
    child: Child,
    base: String,
    db: std::path::PathBuf,
    agent: ureq::Agent,
}
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = std::fs::remove_file(&self.db);
    }
}
fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64
}
fn start() -> Server {
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let db = std::env::temp_dir().join(format!("ember-rt-{}-{port}.db", std::process::id()));
    let child = Command::new(env!("CARGO_BIN_EXE_ember-server"))
        .env("EMBER_DB", &db)
        .env("EMBER_ADDR", format!("127.0.0.1:{port}"))
        .env("EMBER_OPEN_SIGNUP", "1")
        .env_remove("FLY_APP_NAME")
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
    let s = Server { child, base: format!("http://127.0.0.1:{port}"), db, agent };
    for _ in 0..100 {
        if s.agent.get(&format!("{}/healthz", s.base)).call().is_ok() {
            return s;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("server did not start");
}
impl Server {
    fn req(&self, method: &str, path: &str, token: Option<&str>, body: Option<Value>) -> (u16, Value) {
        let url = format!("{}{path}", self.base);
        let mut r = if method == "GET" { self.agent.get(&url).force_send_body() } else { self.agent.post(&url) };
        if let Some(t) = token {
            r = r.header("authorization", format!("Bearer {t}"));
        }
        let mut res = match body {
            Some(b) => r.send_json(b).unwrap(),
            None => r.send_empty().unwrap(),
        };
        let code = res.status().as_u16();
        let text = res.body_mut().read_to_string().unwrap_or_default();
        (code, serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }
    fn signup(&self, name: &str) -> String {
        let (c, b) = self.req("POST", "/api/signup", None, Some(json!({"username": name})));
        assert_eq!(c, 201, "{b}");
        b["token"].as_str().unwrap().to_string()
    }
    fn verified(&self, user: &str) -> i64 {
        self.req("GET", &format!("/api/users/{user}"), None, None).1["verified_secs"].as_i64().unwrap()
    }
}

fn ev(ts: i64, project: &str) -> Event {
    Event { ts, project: project.into(), tool: "claude-code".into(), kind: EventKind::HumanEdit }
}
fn chain(events: Vec<Event>) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    for e in events {
        let n = Entry::next(out.last(), e);
        out.push(n);
    }
    out
}
/// Forged receipt: steady edits every 100 s across [from, from+secs]; commits added so no flag fires.
fn forged_receipt(project: &str, from: i64, secs: i64) -> Value {
    let ledger = chain((0..=secs / 100).map(|i| ev(from + i * 100, project)).collect());
    let to = from + secs;
    let commits = (0..=secs / 3600)
        .map(|i| receipt::Commit { hash: format!("{i:040x}"), time: from + i * 3600, subject: "wip".into() })
        .collect();
    serde_json::to_value(receipt::build(&ledger, project, from, to, commits)).unwrap()
}

/// RT-09: `/api/sync` day rows are client-asserted. No ledger, no receipt, a random head:
/// one request claims 24 h for yesterday, today AND tomorrow (the time-zone slack allows
/// tomorrow) on a brand-new account: 72 h in under a second. Repeat daily. The cap is per
/// date, not elapsed time. Want: rejected or not shown as credited.
#[test]
fn rt09_sync_accepts_72_hours_with_no_evidence() {
    let s = start();
    let t = s.signup("mallory");
    let today = now();
    let days: Vec<Value> = (-1..=1)
        .map(|d| {
            let date = ember_core::utc_date(today - d * 86_400);
            json!({"date": date, "project": "p", "credited_secs": 86_400, "inferred_secs": 0,
                   "agent_alone_secs": 0, "prompts": 0, "generic_prompts": 0})
        })
        .collect();
    let (code, body) = s.req("POST", "/api/sync", Some(&t),
        Some(json!({"ledger_entries": 1, "ledger_head": "ab".repeat(32), "days": days})));
    let total = s.req("GET", "/api/users/mallory", None, None).1["total_credited_secs"].as_i64().unwrap_or(0);
    assert!(code != 200 || total < 86_400,
        "server stored {} h from 1 ledger entry (status {code}: {body})", total / 3600);
}

/// RT-10: a receipt needs no sync, no anchor and no account history. A fully forged 6 h log
/// is `verified` immediately.
#[test]
fn rt10_forged_receipt_becomes_verified_with_no_anchor() {
    let s = start();
    let t = s.signup("mallory");
    let (code, _) = s.req("POST", "/api/submissions", Some(&t), Some(forged_receipt("p", now() - 8 * 3600, 6 * 3600)));
    assert_eq!(code, 201);
    assert_eq!(s.verified("mallory"), 0, "forged unanchored receipt was counted as verified time");
}

/// RT-11: a receipt window from before the account existed. `/api/sync` refuses such days
/// ("server only vouches for time it could have seen arrive"); `/api/submissions` doesn't.
#[test]
fn rt11_receipt_backdated_before_account_existed() {
    let s = start();
    let t = s.signup("mallory");
    let (_, body) = s.req("POST", "/api/submissions", Some(&t), Some(forged_receipt("p", now() - 60 * 86_400, 6 * 3600)));
    let _ = body;
    assert_eq!(s.verified("mallory"), 0, "60-day-old time counted for an account created seconds ago");
}

/// RT-12: the same forged/copied receipt submitted from two accounts. No cross-account dedup
/// on chain hashes, so a copied ledger earns twice (Sybil or friends sharing one log).
#[test]
fn rt12_same_receipt_verified_on_two_accounts() {
    let s = start();
    let a = s.signup("alice");
    let b = s.signup("bob");
    let r = forged_receipt("p", now() - 8 * 3600, 4 * 3600);
    s.req("POST", "/api/submissions", Some(&a), Some(r.clone()));
    s.req("POST", "/api/submissions", Some(&b), Some(r));
    assert!(s.verified("alice") == 0 || s.verified("bob") == 0,
        "alice={}s bob={}s from one chain", s.verified("alice"), s.verified("bob"));
}

/// RT-13: one wall-clock window verified under many project names. Overlap dedup is per
/// project, so renaming the project (or running several devices) multiplies time.
#[test]
fn rt13_same_window_under_five_project_names() {
    let s = start();
    let t = s.signup("mallory");
    let from = now() - 8 * 3600;
    for p in ["a", "b", "c", "d", "e"] {
        s.req("POST", "/api/submissions", Some(&t), Some(forged_receipt(p, from, 2 * 3600)));
    }
    let v = s.verified("mallory");
    assert!(v <= 2 * 3600, "a 2 h window verified as {} h across 5 project names", v / 3600);
}

/// RT-14: a clock change. Local chain stamped in the past after the server already saw its
/// head is flagged, but ONLY for entries the server counted at sync time. Entries appended after
/// the last sync can be backdated freely.
#[test]
fn rt14_entries_after_last_sync_can_be_backdated() {
    let s = start();
    let t = s.signup("mallory");
    let base = now() - 10 * 3600;
    let ledger = chain(vec![ev(base, "p"), ev(base + 60, "p")]);
    let (c, _) = s.req("POST", "/api/sync", Some(&t),
        Some(json!({"ledger_entries": 2, "ledger_head": ledger[1].hash, "days": []})));
    assert_eq!(c, 200);
    // Extend the real chain with 5 h of events stamped BEFORE the sync happened.
    let mut events: Vec<Event> = ledger.iter().map(|e| e.event.clone()).collect();
    events.extend((2..=180).map(|i| ev(base + i * 100, "p")));
    let ledger = chain(events);
    let to = base + 180 * 100;
    let r = serde_json::to_value(receipt::build(&ledger, "p", base, to, vec![
        receipt::Commit { hash: "a".repeat(40), time: base + 3600, subject: "x".into() },
        receipt::Commit { hash: "b".repeat(40), time: base + 9000, subject: "x".into() },
        receipt::Commit { hash: "c".repeat(40), time: base + 14400, subject: "x".into() },
    ])).unwrap();
    s.req("POST", "/api/submissions", Some(&t), Some(r));
    assert_eq!(s.verified("mallory"), 0, "events appended after the last sync were backdated and verified");
}

// ---- controls ----

#[test]
fn control_spoofed_forwarded_for_does_not_dodge_signup_limit() {
    let s = start();
    let mut limited = false;
    for i in 0..14 {
        let (c, _) = s.agent.post(&format!("{}/api/signup", s.base))
            .header("x-forwarded-for", format!("10.0.0.{i}"))
            .header("fly-client-ip", format!("10.0.1.{i}"))
            .send_json(json!({"username": format!("user{i}")}))
            .map(|r| (r.status().as_u16(), ()))
            .unwrap();
        limited |= c == 429;
    }
    assert!(limited, "spoofed address headers bypassed the sign-up rate limit");
}

#[test]
fn control_future_dated_receipt_is_not_verified() {
    let s = start();
    let t = s.signup("mallory");
    s.req("POST", "/api/submissions", Some(&t), Some(forged_receipt("p", now() + 86_400, 3600)));
    assert_eq!(s.verified("mallory"), 0);
}
