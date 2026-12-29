//! RED TEAM: attacks on the running server (real binary, temp database).
//!
//! Ported from the red team's proof-of-concept tests (draft PR #34, written
//! against `deploy` e58d3e1) to the current server: receipt v2, server seals,
//! the witness rule, and the day-row limits. Every test asserts the defense we
//! want, so a failing test is an open hole. Tests marked `#[ignore = "open: ..."]`
//! are holes that are still open; run them with `--ignored` to see them fail.
//! `control_*` tests guard defenses that already worked.
//!
//! Receipts here are fully forged: the attacker builds a valid hash chain
//! offline. The honest-looking attack path syncs its head to get a real seal.

use ember_core::receipt::{self, Seal};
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
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}
fn start() -> Server {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let db = std::env::temp_dir().join(format!("ember-rt-{}-{port}.db", std::process::id()));
    let child = Command::new(env!("CARGO_BIN_EXE_ember-server"))
        .env("EMBER_DB", &db)
        .env("EMBER_ADDR", format!("127.0.0.1:{port}"))
        .env("EMBER_OPEN_SIGNUP", "1")
        .env_remove("FLY_APP_NAME")
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .build()
        .into();
    let s = Server {
        child,
        base: format!("http://127.0.0.1:{port}"),
        db,
        agent,
    };
    for _ in 0..100 {
        if s.agent.get(&format!("{}/healthz", s.base)).call().is_ok() {
            return s;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("server did not start");
}
impl Server {
    fn req(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> (u16, Value) {
        let url = format!("{}{path}", self.base);
        let mut r = if method == "GET" {
            self.agent.get(&url).force_send_body()
        } else {
            self.agent.post(&url)
        };
        if let Some(t) = token {
            r = r.header("authorization", format!("Bearer {t}"));
        }
        let mut res = match body {
            Some(b) => r.send_json(b).unwrap(),
            None => r.send_empty().unwrap(),
        };
        let code = res.status().as_u16();
        let text = res.body_mut().read_to_string().unwrap_or_default();
        (
            code,
            serde_json::from_str(&text).unwrap_or(Value::String(text)),
        )
    }
    fn signup(&self, name: &str) -> String {
        let (c, b) = self.req("POST", "/api/signup", None, Some(json!({"username": name})));
        assert_eq!(c, 201, "{b}");
        b["token"].as_str().unwrap().to_string()
    }
    fn verified(&self, user: &str) -> i64 {
        self.req("GET", &format!("/api/users/{user}"), None, None).1["verified_secs"]
            .as_i64()
            .unwrap()
    }
    /// Sync a log's head and entry count. Returns the status and the seal.
    fn sync_log(&self, token: &str, ledger: &[Entry]) -> (u16, Option<Seal>) {
        let (code, body) = self.req(
            "POST",
            "/api/sync",
            Some(token),
            Some(
                json!({"ledger_entries": ledger.len(), "ledger_head": ledger.last().unwrap().hash,
                        "days": []}),
            ),
        );
        (code, serde_json::from_value(body["seal"].clone()).ok())
    }
    fn submit(&self, token: &str, r: &receipt::Receipt) -> (u16, Value) {
        self.req(
            "POST",
            "/api/submissions",
            Some(token),
            Some(serde_json::to_value(r).unwrap()),
        )
    }
    fn flags_of(&self, id: &str) -> String {
        self.req("GET", &format!("/api/submissions/{id}"), None, None)
            .1
            .to_string()
    }
}

fn ev(ts: i64, project: &str) -> Event {
    Event {
        ts,
        project: project.into(),
        tool: "claude-code".into(),
        kind: EventKind::HumanEdit,
        diff: None,
        session: None,
    }
}
fn chain(events: Vec<Event>) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    for e in events {
        let n = Entry::next(out.last(), e);
        out.push(n);
    }
    out
}
/// A steady log of edits every 100 s across [from, from+secs].
fn forged_log(project: &str, from: i64, secs: i64) -> Vec<Entry> {
    chain(
        (0..=secs / 100)
            .map(|i| ev(from + i * 100, project))
            .collect(),
    )
}
/// An honest-looking log over [from, from+secs]: edits 60-109 s apart, never
/// on a steady beat (a steady one is held as scripted).
fn human_log(project: &str, from: i64, secs: i64) -> Vec<Entry> {
    let mut times = Vec::new();
    let (mut t, mut k) = (from, 0i64);
    while t < from + secs {
        times.push(t);
        t += 60 + (k * k * 7 + 3 * k) % 50;
        k += 1;
    }
    times.push(from + secs);
    chain(times.into_iter().map(|t| ev(t, project)).collect())
}
fn commits(from: i64, secs: i64) -> Vec<receipt::Commit> {
    (0..=secs / 3600)
        .map(|i| receipt::Commit {
            hash: format!("{i:040x}"),
            time: from + i * 3600,
            subject: "wip".into(),
            stat: None,
        })
        .collect()
}
fn receipt_for(ledger: &[Entry], project: &str, from: i64, secs: i64) -> receipt::Receipt {
    receipt::build(ledger, project, from, from + secs, commits(from, secs))
}
/// Forged receipt with no seal at all.
fn forged_receipt(project: &str, from: i64, secs: i64) -> receipt::Receipt {
    receipt_for(&forged_log(project, from, secs), project, from, secs)
}
fn day_row(date: &str, secs: i64) -> Value {
    json!({"date": date, "project": "p", "credited_secs": secs, "inferred_secs": 0,
           "agent_alone_secs": 0, "prompts": 0, "generic_prompts": 0})
}

// ---- RT-09: day rows are the client's word ----

/// 24 h for yesterday, today and tomorrow in one request from a new account.
#[test]
fn rt09_sync_refuses_72_hours_with_no_evidence() {
    let s = start();
    let t = s.signup("mallory");
    let days: Vec<Value> = (-1..=1)
        .map(|d| day_row(&ember_core::utc_date(now() - d * 86_400), 86_400))
        .collect();
    let (code, body) = s.req(
        "POST",
        "/api/sync",
        Some(&t),
        Some(json!({"ledger_entries": 1, "ledger_head": "ab".repeat(32), "days": days})),
    );
    let total = s.req("GET", "/api/users/mallory", None, None).1["total_credited_secs"]
        .as_i64()
        .unwrap_or(0);
    assert!(
        code == 400 && total == 0,
        "server stored {} h (status {code}: {body})",
        total / 3600
    );
}

/// Even a single day can't hold a full 24 h when the account is minutes old:
/// only the time since the account existed (less one day) can be claimed.
#[test]
fn rt09_a_new_account_cannot_claim_a_whole_past_day() {
    let s = start();
    let t = s.signup("mallory");
    let yesterday = ember_core::utc_date(now() - 86_400);
    let (code, _) = s.req(
        "POST",
        "/api/sync",
        Some(&t),
        Some(json!({"ledger_entries": 1, "ledger_head": "ab".repeat(32),
                   "days": [day_row(&yesterday, 86_400)]})),
    );
    assert_eq!(code, 400);
}

/// A date beyond the user's own tomorrow is refused, whatever the offset.
#[test]
fn rt09_future_dates_are_refused() {
    let s = start();
    let t = s.signup("mallory");
    for ahead in [2, 3, 30] {
        let date = ember_core::utc_date(now() + ahead * 86_400);
        let (code, _) = s.req(
            "POST",
            "/api/sync",
            Some(&t),
            Some(json!({"ledger_entries": 1, "ledger_head": "ab".repeat(32),
                       "utc_offset_minutes": 840, "days": [day_row(&date, 60)]})),
        );
        assert_eq!(code, 400, "{date}");
    }
}

// ---- RT-10: forged chains ----

/// A fully forged 6 h log, never synced: nothing for the server to witness.
#[test]
fn rt10_forged_unsynced_receipt_is_not_verified() {
    let s = start();
    let t = s.signup("mallory");
    let (code, body) = s.submit(&t, &forged_receipt("p", now() - 8 * 3600, 6 * 3600));
    assert_eq!(code, 201);
    assert!(body
        .to_string()
        .contains("Nothing in this receipt was seen"));
    assert_eq!(s.verified("mallory"), 0);
}

/// The forger syncs the forged chain's head to get a real seal. Backdating is
/// then limited to the 6 h witness window: entries older than that, seen
/// first now, are not counted. (Time inside the window is not stopped: that is
/// the same as logging fake edits in real time, RT-01.)
#[test]
fn rt10_forged_chain_backdated_past_the_witness_window_counts_nothing() {
    let s = start();
    let t = s.signup("mallory");
    let from = now() - 12 * 3600;
    let ledger = forged_log("p", from, 4 * 3600); // 12 h to 8 h ago
    let (code, seal) = s.sync_log(&t, &ledger);
    assert_eq!(code, 200);
    let mut r = receipt_for(&ledger, "p", from, 4 * 3600);
    r.attach_seals(&[seal.unwrap()]);
    let (code, body) = s.submit(&t, &r);
    assert_eq!(code, 201);
    assert!(body.to_string().contains("unwitnessed"), "{body}");
    assert_eq!(s.verified("mallory"), 0);
}

// ---- RT-11: before the account existed ----

#[test]
fn rt11_receipt_window_before_the_account_existed_is_refused() {
    let s = start();
    let t = s.signup("mallory");
    let from = now() - 60 * 86_400;
    let ledger = forged_log("p", from, 6 * 3600);
    let (_, seal) = s.sync_log(&t, &ledger);
    let mut r = receipt_for(&ledger, "p", from, 6 * 3600);
    r.attach_seals(&[seal.unwrap()]);
    let (code, body) = s.submit(&t, &r);
    assert_eq!(code, 400, "{body}");
    assert_eq!(s.verified("mallory"), 0);
}

// ---- RT-12: one chain, one account ----
// The account whose sync first covered a log owns it. A copy is flagged and
// counts for nothing; the owner keeps its time. Only when no account's sync
// covered the shared entries (two forgeries) are both flagged.

fn synced_receipt(
    s: &Server,
    token: &str,
    ledger: &[Entry],
    from: i64,
    secs: i64,
) -> receipt::Receipt {
    let (code, seal) = s.sync_log(token, ledger);
    assert_eq!(code, 200);
    let mut r = receipt_for(ledger, "p", from, secs);
    r.attach_seals(&[seal.unwrap()]);
    r
}

/// Two accounts sync and submit the very same log. Each has its own seals, so
/// the seals alone can't tell. The one that synced first keeps its time.
#[test]
fn rt12_the_second_account_to_sync_a_log_is_the_copy() {
    let s = start();
    let (a, b) = (s.signup("alice"), s.signup("bob"));
    let from = now() - 3 * 3600;
    let ledger = human_log("p", from, 2 * 3600);
    let (code, first) = s.submit(&a, &synced_receipt(&s, &a, &ledger, from, 2 * 3600));
    assert_eq!(code, 201);
    let owned = s.verified("alice");
    assert!(owned > 0, "{first}");
    let (code, second) = s.submit(&b, &synced_receipt(&s, &b, &ledger, from, 2 * 3600));
    assert_eq!(code, 201);
    assert_eq!(s.verified("bob"), 0, "{second}");
    assert!(second.to_string().contains("synced this same log first"));
    assert_eq!(s.verified("alice"), owned, "the owner is not hurt");
    let first_id = first["id"].as_str().unwrap();
    assert!(!s.flags_of(first_id).contains("looks copied"));
}

/// An attacker copies a victim's synced, public receipt (seals and all) to a
/// new account. The victim stays verified and the attacker is flagged.
#[test]
fn rt12_copying_a_public_receipt_does_not_hurt_its_owner() {
    let s = start();
    let (victim, attacker) = (s.signup("victim"), s.signup("mallory"));
    let from = now() - 3 * 3600;
    let ledger = human_log("p", from, 2 * 3600);
    let (code, body) = s.submit(
        &victim,
        &synced_receipt(&s, &victim, &ledger, from, 2 * 3600),
    );
    assert_eq!(code, 201);
    let owned = s.verified("victim");
    assert!(owned > 0);
    // The receipt is public: read it back from the page and resubmit it.
    let id = body["id"].as_str().unwrap();
    let public = s
        .req("GET", &format!("/api/submissions/{id}"), None, None)
        .1["receipt"]
        .clone();
    let copy: receipt::Receipt = serde_json::from_value(public).unwrap();
    let (code, copied) = s.submit(&attacker, &copy);
    assert_eq!(code, 201);
    assert_eq!(s.verified("mallory"), 0, "{copied}");
    assert!(copied.to_string().contains("looks copied"));
    assert_eq!(s.verified("victim"), owned);
    assert!(!s.flags_of(id).contains("looks copied"));
    // The victim submitting again afterwards is not held back either.
    let (code, _) = s.submit(
        &victim,
        &synced_receipt(&s, &victim, &ledger, from, 2 * 3600),
    );
    assert_eq!(code, 201);
    assert!(s.verified("victim") > 0);
}

/// The attacker also syncs the copied head to get seals of his own: he synced
/// second, so he is still the copy.
#[test]
fn rt12_syncing_the_victims_head_later_does_not_take_ownership() {
    let s = start();
    let (victim, attacker) = (s.signup("victim"), s.signup("mallory"));
    let from = now() - 3 * 3600;
    let ledger = human_log("p", from, 2 * 3600);
    s.submit(
        &victim,
        &synced_receipt(&s, &victim, &ledger, from, 2 * 3600),
    );
    let owned = s.verified("victim");
    assert!(owned > 0);
    s.submit(
        &attacker,
        &synced_receipt(&s, &attacker, &ledger, from, 2 * 3600),
    );
    assert_eq!(s.verified("mallory"), 0);
    assert_eq!(s.verified("victim"), owned);
}

/// Two forgeries of the same unsynced log: nobody synced it, so both are
/// flagged.
#[test]
fn rt12_two_unsynced_copies_are_both_flagged() {
    let s = start();
    let (a, b) = (s.signup("alice"), s.signup("bob"));
    let r = forged_receipt("p", now() - 3 * 3600, 2 * 3600);
    let (_, first) = s.submit(&a, &r);
    let (_, second) = s.submit(&b, &r);
    assert!(second
        .to_string()
        .contains("neither account's syncs covered it"));
    assert!(s
        .flags_of(first["id"].as_str().unwrap())
        .contains("neither account's syncs covered it"));
    // The earlier receipt is marked held too, and so is the new one.
    let earlier = s.req(
        "GET",
        &format!("/api/submissions/{}", first["id"].as_str().unwrap()),
        None,
        None,
    );
    assert_eq!(earlier.1["held"], true, "{}", earlier.1);
    // The hold names no other account, project or submission.
    let later = s.flags_of(second["id"].as_str().unwrap());
    assert!(!later.contains("alice"), "{later}");
    assert!(!later.contains(first["id"].as_str().unwrap()), "{later}");
    assert_eq!(second["held"], true, "{second}");
    assert_eq!(s.verified("alice"), 0);
    assert_eq!(s.verified("bob"), 0);
}

// ---- RT-13: same window, many project names ----
// Stopped today by the overlap flag: a receipt whose hours overlap an earlier
// receipt for another project is flagged and not verified. (The wall-clock
// dedup the red team suggested, RT-07, is still open inside the credit rules.)

#[test]
fn rt13_same_window_under_five_project_names() {
    let s = start();
    let t = s.signup("mallory");
    let from = now() - 3 * 3600;
    for p in ["a", "b", "c", "d", "e"] {
        let ledger = human_log(p, from, 2 * 3600);
        let (_, seal) = s.sync_log(&t, &ledger);
        let mut r = receipt_for(&ledger, p, from, 2 * 3600);
        r.attach_seals(&[seal.unwrap()]);
        s.submit(&t, &r);
    }
    let v = s.verified("mallory");
    assert!(v > 0, "the first project name keeps its time");
    assert!(
        v <= 2 * 3600,
        "a 2 h window verified as {} h across 5 project names",
        v / 3600
    );
}

// ---- RT-14: entries appended after the last sync ----

/// The real chain is synced and sealed, then extended with 5 h of entries
/// stamped before that sync. Entries past the sealed point are not covered by
/// any seal, so they earn nothing until synced, and syncing them now is too
/// late for entries older than the witness window.
#[test]
fn rt14_entries_after_the_last_sync_are_not_verified() {
    let s = start();
    let t = s.signup("mallory");
    let base = now() - 10 * 3600;
    let first = chain(vec![ev(base, "p"), ev(base + 60, "p")]);
    let (code, seal) = s.sync_log(&t, &first);
    assert_eq!(code, 200);
    let mut events: Vec<Event> = first.iter().map(|e| e.event.clone()).collect();
    events.extend((2..=180).map(|i| ev(base + i * 100, "p")));
    let ledger = chain(events);
    let mut r = receipt_for(&ledger, "p", base, 180 * 100);
    r.attach_seals(&[seal.unwrap()]);
    let (code, body) = s.submit(&t, &r);
    assert_eq!(code, 201);
    assert!(body.to_string().contains("not been synced"), "{body}");
    assert!(
        s.verified("mallory") <= 60,
        "backdated entries after the last sync were verified"
    );
}

// ---- controls ----

#[test]
fn control_spoofed_forwarded_for_does_not_dodge_signup_limit() {
    let s = start();
    let mut limited = false;
    for i in 0..14 {
        let (c, _) = s
            .agent
            .post(&format!("{}/api/signup", s.base))
            .header("x-forwarded-for", format!("10.0.0.{i}"))
            .header("fly-client-ip", format!("10.0.1.{i}"))
            .send_json(json!({"username": format!("user{i}")}))
            .map(|r| (r.status().as_u16(), ()))
            .unwrap();
        limited |= c == 429;
    }
    assert!(
        limited,
        "spoofed address headers bypassed the sign-up rate limit"
    );
}

#[test]
fn control_future_dated_receipt_is_refused() {
    let s = start();
    let t = s.signup("mallory");
    let (code, _) = s.submit(&t, &forged_receipt("p", now() + 86_400, 3600));
    assert_eq!(code, 400);
    assert_eq!(s.verified("mallory"), 0);
}

// ---- RT-15/17: a live script with honest timing ----

/// A cron job logs an edit every 100 s, synced and sealed as it goes, so the
/// seals and witness rule are satisfied. The steady beat is a hold, and a hold
/// keeps the time at zero.
#[test]
fn rt17_a_sealed_but_scripted_log_is_held_for_a_reviewer() {
    let s = start();
    let t = s.signup("mallory");
    let from = now() - 3 * 3600;
    let ledger = forged_log("p", from, 2 * 3600);
    let (code, body) = s.submit(&t, &synced_receipt(&s, &t, &ledger, from, 2 * 3600));
    assert_eq!(code, 201);
    assert!(body.to_string().contains("looks scripted"), "{body}");
    assert_eq!(s.verified("mallory"), 0);
    // The same two hours from a person verify.
    let h = s.signup("honest");
    let ledger = human_log("p", from, 2 * 3600);
    s.submit(&h, &synced_receipt(&s, &h, &ledger, from, 2 * 3600));
    assert!(s.verified("honest") > 0);
}

/// RT-18 over HTTP: a synced, sealed log of reworded prompts at a jittered
/// pace, with a varied fabricated edit after every pair. The server holds it.
#[test]
fn rt18_a_sealed_reworded_prompt_loop_is_held_for_a_reviewer() {
    use ember_core::event::{DiffStat, PromptStats};
    let s = start();
    let t = s.signup("mallory");
    let from = now() - 3 * 3600;
    let secs = 2 * 3600;
    let verbs = ["repair", "resolve", "correct", "debug", "handle", "sort"];
    let tails = ["please", "again", "today", "carefully", "quickly", "now"];
    let mut events = Vec::new();
    let (mut at, mut k) = (from, 0u64);
    while at < from + secs {
        let (v, w) = (verbs[(k * 5 % 6) as usize], tails[(k * 7 % 6) as usize]);
        let text = match k % 3 {
            0 => format!("{v} the failing unicode escape parser tests {w}"),
            1 => format!("{w} {v} failing unicode escape tests in the parser"),
            _ => format!("the unicode escape parser tests are failing so {v} them {w}"),
        };
        let mut e = ev(at, "p");
        if k % 3 == 2 {
            e.tool = "vscode".into();
            e.diff = Some(DiffStat {
                added: 3 + (k % 17) as u32,
                removed: (k % 5) as u32,
                bytes: 100 + k * 37 % 900,
                ..Default::default()
            });
        } else {
            e.kind = EventKind::Prompt(PromptStats::from_text_salted(&text, b"salt"));
        }
        events.push(e);
        at += (40 + (k * k * 7 + 3 * k) % 79) as i64;
        k += 1;
    }
    let ledger = chain(events);
    let (code, body) = s.submit(&t, &synced_receipt(&s, &t, &ledger, from, secs));
    assert_eq!(code, 201);
    assert!(body.to_string().contains("reworded"), "{body}");
    assert_eq!(s.verified("mallory"), 0);
}

// ---- receipts judged together, vouching syncs, deleted accounts ----

/// A hand edit with a size that differs from its neighbours'.
fn measured(ts: i64, project: &str) -> Event {
    let mut e = ev(ts, project);
    let k = ts.rem_euclid(9_973) as u32;
    e.diff = Some(ember_core::DiffStat {
        added: 3 + k * 7 % 41,
        removed: k * 3 % 17,
        bytes: 100 + u64::from(k * 13 % 1_999),
        ..Default::default()
    });
    e
}
/// Hand edits at a person's uneven pace.
fn honest_log(from: i64, to: i64) -> Vec<Entry> {
    let mut events = Vec::new();
    let (mut ts, mut k) = (from, 0i64);
    while ts < to {
        events.push(measured(ts, "p"));
        ts += 15 + (k * k * 7 + 31 * k) % 100;
        k += 1;
    }
    chain(events)
}
/// Sync the log as it was at `to`, like the CLI does, then submit `from..=to`.
fn submit_window(s: &Server, token: &str, log: &[Entry], from: i64, to: i64) -> Value {
    let end = log.partition_point(|e| e.event.ts <= to);
    assert_eq!(s.sync_log(token, &log[..end]).0, 200);
    send_window(s, token, log, from, to)
}
fn send_window(s: &Server, token: &str, log: &[Entry], from: i64, to: i64) -> Value {
    let (code, body) = s.submit(token, &receipt::build(log, "p", from, to, vec![]));
    assert_eq!(code, 201, "{body}");
    body
}

/// A log that is held as one receipt is held as several short ones too.
#[test]
fn short_receipts_are_judged_together() {
    let s = start();
    let t = s.signup("mallory");
    let from = now() - 3 * 3_600;
    let log = chain((0..180).map(|i| measured(from + i * 60, "p")).collect());
    for k in 0..8 {
        let at = from + k * 1_080;
        let body = submit_window(&s, &t, &log, at, at + 1_079);
        if k >= 2 {
            assert_eq!(body["held"], true, "receipt {k}: {body}");
        }
    }
    assert!(s.verified("mallory") < 2 * 1_080);
}

/// An ordinary afternoon sent as several receipts keeps all its time.
#[test]
fn control_an_honest_day_in_short_receipts_is_not_held() {
    let s = start();
    let t = s.signup("ada");
    let from = now() - 3 * 3_600;
    let log = honest_log(from, now());
    for k in 0..6 {
        let at = from + k * 1_500;
        let body = submit_window(&s, &t, &log, at, at + 1_500);
        assert_eq!(body["held"], false, "receipt {k}: {body}");
    }
    assert!(s.verified("ada") > 8_000, "{}", s.verified("ada"));
}

/// A sync vouches only for the log it names: an entry count with some other
/// hash says nothing about this one.
#[test]
fn a_sync_of_another_log_vouches_for_nothing() {
    let s = start();
    let t = s.signup("mallory");
    let (code, _) = s.req(
        "POST",
        "/api/sync",
        Some(&t),
        Some(json!({"ledger_entries": 90_000, "ledger_head": "ab".repeat(32), "days": []})),
    );
    assert_eq!(code, 200);
    let from = now() - 3 * 3_600;
    let body = send_window(&s, &t, &human_log("p", from, 3 * 3_600), from, now());
    assert!(body.to_string().contains("unwitnessed"), "{body}");
    assert_eq!(s.verified("mallory"), 0);
}

/// Ada works on `p` and `q` by turns for two hours, sends `p`, a program makes
/// `decisions` on it, and she deletes the account. Returns the log's start and
/// the log, for a new account to send again.
fn decided_then_deleted(s: &Server, decisions: &[&str]) -> (i64, Vec<Entry>) {
    let programs = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_ember-server"))
            .arg("programs")
            .args(args)
            .env("EMBER_DB", &s.db)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    programs(&["create", "afterglow", "Afterglow"]);
    let made = programs(&["key", "afterglow"]);
    let key = made.lines().find(|l| l.starts_with("ember_pk_")).unwrap();
    let from = now() - 2 * 3_600;
    // Ten actions on one project, then ten on the other.
    let events = honest_log(from, now()).into_iter().enumerate();
    let log = chain(
        events
            .map(|(i, e)| Event {
                project: if i / 10 % 2 == 0 { "p" } else { "q" }.into(),
                ..e.event
            })
            .collect(),
    );

    let t = s.signup("ada");
    let id = submit_window(s, &t, &log, from, now())["id"].clone();
    assert!(s.verified("ada") > 2_000);
    let base = "/api/programs/afterglow";
    let (_, crew) = s.req(
        "POST",
        &format!("{base}/crews"),
        Some(key),
        Some(json!({"name": "c", "team": "Sun"})),
    );
    let member = format!("{}{base}/crews/{}/members/ada", s.base, crew["id"]);
    let added = s
        .agent
        .put(&member)
        .header("authorization", format!("Bearer {key}"))
        .send_json(json!({"project": "p"}))
        .unwrap();
    assert_eq!(added.status(), 200);
    for decision in decisions {
        let (code, body) = s.req(
            "POST",
            &format!("{base}/submissions/{}/review", id.as_str().unwrap()),
            Some(key),
            Some(json!({"decision": decision, "note": "ok", "reviewer": "Mara"})),
        );
        assert_eq!(code, 201, "{body}");
    }
    let gone = s
        .agent
        .delete(&format!("{}/api/me", s.base))
        .header("authorization", format!("Bearer {t}"))
        .force_send_body()
        .send_json(json!({"confirm": "ada"}))
        .unwrap();
    assert_eq!(gone.status(), 200);
    (from, log)
}

/// Time a program approved doesn't count again for a new account after the old
/// one was deleted. Another project's time, worked in between, still does.
#[test]
fn approved_time_does_not_come_back_after_signing_up_again() {
    let s = start();
    let (from, log) = decided_then_deleted(&s, &["approve"]);
    let t = s.signup("ada-again");
    let body = submit_window(&s, &t, &log, from, now());
    assert_eq!(body["held"], false, "{body}");
    assert_eq!(s.verified("ada-again"), 0, "approved before");
    let other = receipt::build(&log, "q", from, now(), vec![]);
    let (code, body) = s.submit(&t, &other);
    assert_eq!(code, 201);
    assert!(other.claimed_secs > 2_000);
    assert_eq!(s.verified("ada-again"), other.claimed_secs, "{body}");
}

/// An approval that was taken back leaves the time free to count.
#[test]
fn time_approved_then_rejected_counts_for_a_new_account() {
    let s = start();
    let (from, log) = decided_then_deleted(&s, &["approve", "reject"]);
    let t = s.signup("ada-again");
    submit_window(&s, &t, &log, from, now());
    assert!(s.verified("ada-again") > 2_000);
}

/// A prompt of its own length, as a person's are.
fn asked(k: i64) -> EventKind {
    let words = 6 + (k * k * 5 % 47) as u32;
    EventKind::Prompt(ember_core::PromptStats {
        chars: words * 5,
        words,
        ..Default::default()
    })
}

/// Five and a half hours of keyboard and mouse use, with a test run now and then.
fn active_log(from: i64, ai: bool) -> Vec<Entry> {
    let mut events = Vec::new();
    for m in 0..330 {
        let ts = from + m * 60;
        let mut add = |ts, tool: &str, kind, diff| {
            events.push(Event {
                ts,
                project: "p".into(),
                tool: tool.into(),
                kind,
                diff,
                session: None,
            })
        };
        if ai && m % 21 == 0 {
            add(ts + 1, "claude-code", asked(m / 21), None);
            add(ts + 1, "claude-code", EventKind::AgentStop, None);
        }
        if m % 24 == 0 {
            let took = ember_core::DiffStat {
                secs: 5 + m as u32 % 7,
                ..Default::default()
            };
            add(ts + 2 + m % 50, "cli", EventKind::TestRun, Some(took));
        }
        let active = EventKind::Active { secs: 60 };
        add(ts + 60, ember_core::ACTIVITY_TOOL, active, None);
    }
    chain(events)
}

#[test]
fn active_time_with_no_ai_near_it_is_held_for_a_reviewer() {
    let s = start();
    let from = now() - 330 * 60;
    for (name, ai) in [("noai", false), ("withai", true)] {
        let token = s.signup(name);
        let log = active_log(from, ai);
        s.sync_log(&token, &log);
        let v = submit_window(&s, &token, &log, from, now());
        let flags = v["review"]["flags"].to_string();
        assert_eq!(flags.contains("no AI tool used"), !ai, "{flags}");
        assert_eq!(v["held"], !ai, "{flags}");
        assert_eq!(s.verified(name) > 0, ai);
        // Held or not, the reviewer is told what most of it rests on.
        let notes = v["review"]["notes"].to_string();
        assert!(notes.contains("logged actions"), "{notes}");
    }
}

/// Coding by hand in `p` while the AI is used in `q`, for 330 minutes.
fn ai_in_q(from: i64) -> Vec<Entry> {
    let mut events: Vec<Event> = active_log(from, false)
        .into_iter()
        .map(|e| e.event)
        .collect();
    for i in 0..16 {
        for kind in [asked(i), EventKind::AgentStop] {
            events.push(Event {
                ts: from + 5 + i * 1_260,
                project: "q".into(),
                tool: "claude-code".into(),
                kind,
                diff: None,
                session: None,
            });
        }
    }
    // Something of theirs in q, so that it has time to put on a receipt.
    for i in 0..3 {
        events.push(measured(from + 7 + i * 20, "q"));
    }
    events.sort_by_key(|e| e.ts);
    chain(events)
}

/// The AI's work in another project counts for a hold only when the server saw it
/// as it happened, in the same log, on a receipt that isn't held itself.
#[test]
fn only_witnessed_ai_use_elsewhere_lifts_a_hold() {
    let s = start();
    let from = now() - 330 * 60;
    let log = ai_in_q(from);
    let says = |v: &Value| v["review"]["flags"].to_string().contains("no AI tool used");
    let q = |log: &[Entry]| receipt::build(log, "q", from, now(), vec![]);

    let t = s.signup("honest");
    s.sync_log(&t, &log);
    let first = submit_window(&s, &t, &log, from, now());
    assert!(says(&first), "{first}");
    let (code, body) = s.submit(&t, &q(&log));
    assert_eq!((code, &body["held"]), (201, &json!(false)), "{body}");
    let again = submit_window(&s, &t, &log, from, now());
    assert_eq!(again["held"], false, "{again}");
    assert!(s.verified("honest") > 0);

    // A second log, made up afterwards and never synced.
    let plain = chain(
        active_log(from, false)
            .into_iter()
            .map(|e| e.event)
            .collect(),
    );
    let t = s.signup("unsynced");
    s.sync_log(&t, &plain);
    assert_eq!(s.submit(&t, &q(&log)).0, 201);
    assert!(says(&submit_window(&s, &t, &plain, from, now())));

    // The same, sent as another computer's log, and synced as that.
    let t = s.signup("elsewhere");
    let mut other = q(&log);
    other.device = "laptop".into();
    let head = &log.last().unwrap().hash;
    let sync =
        json!({"ledger_entries": log.len(), "ledger_head": head, "days": [], "device": "laptop"});
    assert_eq!(s.req("POST", "/api/sync", Some(&t), Some(sync)).0, 200);
    assert_eq!(s.submit(&t, &other).0, 201);
    assert!(says(&submit_window(&s, &t, &plain, from, now())));

    // The other receipt is held for something of its own.
    let t = s.signup("heldtoo");
    s.sync_log(&t, &log);
    let mut greedy = q(&log);
    greedy.claimed_secs += 3_600;
    assert_eq!(s.submit(&t, &greedy).1["held"], true);
    assert!(says(&submit_window(&s, &t, &log, from, now())));
}

/// Projects worked on side by side share one stretch of the log. Each receipt
/// lists the others' entries without saying what they are, and they are still
/// judged together.
#[test]
fn projects_side_by_side_in_one_log_are_judged_together() {
    let s = start();
    let t = s.signup("sam");
    let from = now() - 3 * 3_600;
    let names = ["p0", "p1", "p2", "p3", "p4", "p5"];
    let same = |i: i64| {
        let stats = ember_core::PromptStats {
            chars: 60,
            words: 12,
            sim: Some(0x1234_5678_9abc_def0),
            bag: Some([7; 16]),
            ..Default::default()
        };
        Event {
            ts: from + i * 300 + i * i * 13 % 97,
            project: names[i as usize % names.len()].into(),
            tool: "claude-code".into(),
            kind: EventKind::Prompt(stats),
            diff: None,
            session: None,
        }
    };
    let log = chain((0..30).map(same).collect());
    assert_eq!(s.sync_log(&t, &log).0, 200);
    let held: Vec<bool> = names
        .iter()
        .map(|p| {
            let r = receipt::build(&log, p, from, now(), vec![]);
            let (code, body) = s.submit(&t, &r);
            assert_eq!(code, 201, "{body}");
            body["review"]["flags"]
                .to_string()
                .contains("near-duplicates")
        })
        .collect();
    // Five prompts each: too few to judge until there are enough together.
    assert_eq!(held, [false, false, false, true, true, true]);
}

/// Entries of the receipt's own project that an earlier receipt shows can't be
/// passed off as another project's in the next one.
#[test]
fn a_receipt_can_not_hide_entries_an_earlier_one_shows() {
    let s = start();
    let t = s.signup("mallory");
    let from = now() - 2 * 3_600;
    let log = honest_log(from, now());
    let first = submit_window(&s, &t, &log, from, from + 3_600);
    assert_eq!(first["held"], false, "{first}");
    // A later window hides the first one's entries, as it should: no hold.
    let next = submit_window(&s, &t, &log, from + 3_000, now());
    assert_eq!(next["held"], false, "{next}");
    let mut r = receipt::build(&log, "p", from, now(), vec![]);
    for i in [10, 20, 30] {
        r.entries[i] = ember_core::SegmentEntry::redact(&log[i]);
    }
    r.claimed_secs = receipt::recompute(&r).credited;
    let body = s.submit(&t, &r).1;
    assert_eq!(body["held"], true, "{body}");
    assert!(
        body.to_string().contains("3 entries of this project"),
        "{body}"
    );
}

/// Held time sent again from another log, another computer's or a rebuilt one, waits
/// for a reviewer too. The same log sent again is judged as it was.
#[test]
fn held_time_is_not_verified_from_another_log() {
    let says = |v: &Value| v.to_string().contains("made from another log");
    let s = start();
    let t = s.signup("mallory");
    let from = now() - 4 * 3_600;
    let end = from + 5_400;
    let steady = chain((0..90).map(|i| measured(from + i * 60, "p")).collect());
    let held = submit_window(&s, &t, &steady, from + 60, end);
    assert_eq!(held["held"], true, "{held}");
    // One log, sent again with a wider window: this hold isn't added.
    let wider = submit_window(&s, &t, &steady, from, end);
    assert!(!says(&wider), "{wider}");
    // Another computer.
    let device = "ab".repeat(16);
    let log = honest_log(from + 7, end);
    let sync = json!({"ledger_entries": log.len(), "ledger_head": log.last().unwrap().hash,
                      "days": [], "device": device});
    assert_eq!(s.req("POST", "/api/sync", Some(&t), Some(sync)).0, 200);
    let mut r = receipt::build(&log, "p", from, end, vec![]);
    r.device = device;
    let again = s.submit(&t, &r).1;
    assert!(again["held"] == true && says(&again), "{again}");
    // The same computer, its log rebuilt so that no earlier sync is in the window.
    let older = (0..200).map(|i| measured(from - 40_000 + i * 9, "p"));
    let newer = log.into_iter().map(|e| e.event);
    let rebuilt = chain(older.chain(newer).collect());
    let again = submit_window(&s, &t, &rebuilt, from, end);
    assert!(again["held"] == true && says(&again), "{again}");
    assert_eq!(s.verified("mallory"), 0);
}

/// The reviewer hears when the server saw most of the work only hours later.
#[test]
fn a_log_synced_hours_late_gets_a_note() {
    let s = start();
    let t = s.signup("ada");
    let from = now() - 4 * 3_600;
    let log = honest_log(from, now());
    let late = submit_window(&s, &t, &log, from, now());
    assert_eq!(late["held"], false, "{late}");
    assert!(
        late["review"]["notes"]
            .to_string()
            .contains("over an hour after"),
        "{late}"
    );
    let t = s.signup("bea");
    let recent = honest_log(now() - 3_000, now());
    let live = submit_window(&s, &t, &recent, now() - 3_000, now());
    assert!(
        !live["review"]["notes"]
            .to_string()
            .contains("over an hour after"),
        "{live}"
    );
}

/// Held work rewritten under a new computer id, with the first entry kept as it was.
#[test]
fn held_time_from_a_log_that_shares_its_first_entries_is_held_too() {
    let s = start();
    let t = s.signup("mallory");
    let from = now() - 4 * 3_600;
    let end = from + 5_400;
    let steady = chain((0..90).map(|i| measured(from + i * 60, "p")).collect());
    let held = submit_window(&s, &t, &steady, from, end);
    assert_eq!(held["held"], true, "{held}");
    let device = "ab".repeat(16);
    let first = steady[0].event.clone();
    let rest = honest_log(from + 7, end).into_iter().map(|e| e.event);
    let log = chain(std::iter::once(first).chain(rest).collect());
    let sync = json!({"ledger_entries": log.len(), "ledger_head": log.last().unwrap().hash,
                      "days": [], "device": device});
    assert_eq!(s.req("POST", "/api/sync", Some(&t), Some(sync)).0, 200);
    let mut r = receipt::build(&log, "p", from, end, vec![]);
    r.device = device;
    let again = s.submit(&t, &r).1;
    assert_eq!(again["held"], true, "{again}");
}
