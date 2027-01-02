// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Reports of missing time (`ember missing --send`), and the answers to them.
//!
//! A report never changes anyone's time. It holds a day, two times, a note and
//! a few fixed words about the computer, for whoever runs this server:
//! `ember-server reports` lists them and answers one. The person sees the
//! answer the next time they run `ember missing` or open the app.

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use rusqlite::{params, Connection};
use serde::Deserialize;
use serde_json::json;

use crate::api::{self, AppState};
use crate::db;

const KINDS: [&str; 4] = ["missing", "too_much", "project", "other"];
const MAX_NOTE: usize = 1_000;
const MAX_FACTS: usize = 20;
const MAX_FACT: usize = 300;
/// Reports one account may send in 24 hours.
const A_DAY: i64 = 10;
/// Reports one account gets back.
const SHOWN: i64 = 20;
/// How far back a report may reach: what one receipt can, and a bit.
const MAX_AGE_DAYS: i64 = 31;

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/missing", post(send).get(mine))
}

pub(crate) fn init(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS missing_reports (
             id          INTEGER PRIMARY KEY AUTOINCREMENT,
             user_id     INTEGER NOT NULL REFERENCES users(id),
             at          INTEGER NOT NULL,
             kind        TEXT NOT NULL,
             day         TEXT NOT NULL,
             start_time  TEXT NOT NULL,
             end_time    TEXT NOT NULL,
             note        TEXT NOT NULL,
             -- a JSON list of short texts
             facts       TEXT NOT NULL,
             -- open, answered or closed
             status      TEXT NOT NULL DEFAULT 'open',
             answer      TEXT,
             answered_at INTEGER
         );
         CREATE INDEX IF NOT EXISTS missing_reports_user ON missing_reports(user_id, at);",
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
    kind: String,
    day: String,
    from: String,
    to: String,
    #[serde(default)]
    note: String,
    #[serde(default)]
    facts: Vec<String>,
}

/// Printed in an operator's terminal, so nothing that could drive one.
fn plain(text: &str, newlines: bool) -> bool {
    !text
        .chars()
        .any(|c| c.is_control() && !(newlines && c == '\n'))
}

fn is_time(t: &str) -> bool {
    let b = t.as_bytes();
    b.len() == 5
        && b[2] == b':'
        && [0, 1, 3, 4].iter().all(|i| b[*i].is_ascii_digit())
        && (t == "24:00" || (&t[..2] < "24" && &t[3..] < "60"))
}

impl Report {
    fn check(&self, now: i64) -> Result<(), String> {
        if !KINDS.contains(&self.kind.as_str()) {
            return Err(format!("kind is one of {}", KINDS.join(", ")));
        }
        let today = now.div_euclid(86_400);
        // A day ahead is still possible east of UTC.
        crate::live::day_number(&self.day)
            .filter(|d| ember_core::utc_date(d * 86_400) == self.day)
            .filter(|d| (today - MAX_AGE_DAYS..=today + 1).contains(d))
            .ok_or(format!(
                "day is a YYYY-MM-DD date from the last {MAX_AGE_DAYS} days"
            ))?;
        if !is_time(&self.from) || !is_time(&self.to) || self.from >= self.to {
            return Err("from and to are times like 14:30, from before to".into());
        }
        if self.note.chars().count() > MAX_NOTE || !plain(&self.note, true) {
            return Err(format!(
                "the note is at most {MAX_NOTE} characters, without control characters"
            ));
        }
        if self.facts.len() > MAX_FACTS
            || self
                .facts
                .iter()
                .any(|f| f.chars().count() > MAX_FACT || !plain(f, false))
        {
            return Err(format!(
                "at most {MAX_FACTS} facts of {MAX_FACT} characters, without control characters"
            ));
        }
        Ok(())
    }
}

async fn send(
    State(s): State<AppState>,
    headers: HeaderMap,
    Json(report): Json<Report>,
) -> api::ApiResult {
    let token = api::bearer(&headers).ok_or(api::err(StatusCode::UNAUTHORIZED, "missing token"))?;
    let now = api::now();
    let conn = db::lock(&s.conn);
    let (user, _) = api::writer(&conn, token)?;
    report
        .check(now)
        .map_err(|e| api::err(StatusCode::BAD_REQUEST, e))?;
    let today: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM missing_reports WHERE user_id = ?1 AND at > ?2",
            params![user, now - 86_400],
            |r| r.get(0),
        )
        .map_err(api::internal)?;
    if today >= A_DAY {
        return Err(api::err(
            StatusCode::TOO_MANY_REQUESTS,
            format!("you sent {A_DAY} reports in the last day. Try again tomorrow"),
        ));
    }
    conn.execute(
        "INSERT INTO missing_reports (user_id, at, kind, day, start_time, end_time, note, facts)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            user,
            now,
            report.kind,
            report.day,
            report.from,
            report.to,
            report.note.trim(),
            json!(report.facts).to_string()
        ],
    )
    .map_err(api::internal)?;
    Ok(Json(json!({ "id": conn.last_insert_rowid() })).into_response())
}

/// Your own reports, newest first.
async fn mine(State(s): State<AppState>, headers: HeaderMap) -> api::ApiResult {
    let token = api::bearer(&headers).ok_or(api::err(StatusCode::UNAUTHORIZED, "missing token"))?;
    let conn = db::lock(&s.conn);
    let (user, _) = db::user_for_token(&conn, token)
        .map_err(api::internal)?
        .ok_or(api::err(StatusCode::UNAUTHORIZED, "unknown token"))?;
    let reports: Vec<serde_json::Value> = conn
        .prepare(
            "SELECT id, at, kind, day, start_time, end_time, note, status, answer, answered_at
             FROM missing_reports WHERE user_id = ?1 ORDER BY id DESC LIMIT ?2",
        )
        .and_then(|mut q| {
            q.query_map(params![user, SHOWN], |r| {
                Ok(json!({
                    "id": r.get::<_, i64>(0)?,
                    "at": r.get::<_, i64>(1)?,
                    "kind": r.get::<_, String>(2)?,
                    "day": r.get::<_, String>(3)?,
                    "from": r.get::<_, String>(4)?,
                    "to": r.get::<_, String>(5)?,
                    "note": r.get::<_, String>(6)?,
                    "status": r.get::<_, String>(7)?,
                    "answer": r.get::<_, Option<String>>(8)?,
                    "answered_at": r.get::<_, Option<i64>>(9)?,
                }))
            })?
            .collect()
        })
        .map_err(api::internal)?;
    Ok(Json(json!({ "reports": reports })).into_response())
}

// ---- for whoever runs the server ---------------------------------------------------

const USAGE: &str = "usage:
  ember-server reports list [--all]       reports of missing time still open, oldest first
  ember-server reports answer ID \"TEXT\"   answer one: the person sees it in Ember
  ember-server reports close ID           close one without an answer";

pub fn run(conn: &Connection, args: &[String], now: i64) -> Result<String, String> {
    let sql = |e: rusqlite::Error| format!("database error: {e}");
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let decide = |id: &str, status: &str, answer: Option<&str>| -> Result<(), String> {
        let id: i64 = id.parse().map_err(|_| USAGE.to_string())?;
        let n = conn
            .execute(
                "UPDATE missing_reports SET status = ?1, answer = ?2, answered_at = ?3 WHERE id = ?4",
                params![status, answer, now, id],
            )
            .map_err(sql)?;
        if n == 0 {
            return Err(format!("there is no report {id}"));
        }
        Ok(())
    };
    match args[..] {
        ["list"] => list(conn, false).map_err(sql),
        ["list", "--all"] => list(conn, true).map_err(sql),
        ["answer", id, text] => {
            let text = text.trim();
            if text.is_empty() || text.chars().count() > MAX_NOTE || !plain(text, true) {
                return Err(format!("an answer is 1 to {MAX_NOTE} plain characters"));
            }
            decide(id, "answered", Some(text))?;
            Ok(format!("answered {id}"))
        }
        ["close", id] => {
            decide(id, "closed", None)?;
            Ok(format!("closed {id}"))
        }
        _ => Err(USAGE.into()),
    }
}

fn list(conn: &Connection, all: bool) -> rusqlite::Result<String> {
    let rows: Vec<String> = conn
        .prepare(
            "SELECT m.id, u.username, m.kind, m.day, m.start_time, m.end_time, m.at, m.note,
                    m.facts, m.status, m.answer
             FROM missing_reports m JOIN users u ON u.id = m.user_id
             WHERE ?1 OR m.status = 'open' ORDER BY m.id",
        )?
        .query_map([all], |r| {
            let (note, facts): (String, String) = (r.get(7)?, r.get(8)?);
            let facts: Vec<String> = serde_json::from_str(&facts).unwrap_or_default();
            let mut out = format!(
                "{}  {}  {}  {} {} to {}  (sent {}, {})",
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                ember_core::utc_minute(r.get(6)?),
                r.get::<_, String>(9)?,
            );
            // Indented, so a note can't pass for a report of its own.
            for line in note.lines().filter(|l| !l.trim().is_empty()) {
                out.push_str(&format!("\n    > {line}"));
            }
            for f in facts {
                out.push_str(&format!("\n    {f}"));
            }
            if let Some(a) = r.get::<_, Option<String>>(10)? {
                out.push_str(&format!("\n    answer: {}", a.replace('\n', " ")));
            }
            Ok(out)
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(if rows.is_empty() {
        "no reports".into()
    } else {
        rows.join("\n\n")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 20_000 * 86_400 + 50_000;

    fn report() -> Report {
        Report {
            kind: "missing".into(),
            day: ember_core::utc_date(NOW),
            from: "14:00".into(),
            to: "16:00".into(),
            note: "line art\nin Krita".into(),
            facts: vec!["ember 0.2.0".into()],
        }
    }

    #[test]
    fn a_report_is_checked() {
        assert_eq!(report().check(NOW), Ok(()));
        let bad: [fn(&mut Report); 11] = [
            |r| r.kind = "money".into(),
            |r| r.day = "2026-02-31".into(),
            |r| r.day = "2020-01-01".into(),
            |r| r.day = ember_core::utc_date(NOW + 3 * 86_400),
            |r| r.from = "16:00".into(),
            |r| r.to = "24:30".into(),
            |r| r.to = "1é:0".into(),
            |r| r.note = "x".repeat(MAX_NOTE + 1),
            |r| r.note = "\u{1b}[2J".into(),
            |r| r.facts = vec!["a\nb".into()],
            |r| r.facts = vec![String::new(); MAX_FACTS + 1],
        ];
        for (i, change) in bad.iter().enumerate() {
            let mut r = report();
            change(&mut r);
            assert!(r.check(NOW).is_err(), "case {i}");
        }
        let mut r = report();
        r.to = "24:00".into();
        assert_eq!(r.check(NOW), Ok(()));
    }

    async fn call(
        s: &AppState,
        method: &str,
        token: &str,
        body: serde_json::Value,
    ) -> (StatusCode, serde_json::Value) {
        use http_body_util::BodyExt;
        use tower::ServiceExt;
        let req = axum::http::Request::builder()
            .method(method)
            .uri("/api/missing")
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {token}"))
            .body(axum::body::Body::from(body.to_string()))
            .unwrap();
        let res = api::router(s.clone()).oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or_default())
    }

    #[tokio::test]
    async fn only_the_sender_gets_a_report_back_and_ten_a_day_is_the_limit() {
        let conn = db::open(":memory:").unwrap();
        db::create_user(&conn, "ada", "ada-token", 0).unwrap();
        db::create_user(&conn, "bob", "bob-token", 0).unwrap();
        let s = AppState::new(conn, false);
        let good = json!({
            "kind": "missing", "day": ember_core::utc_date(api::now()),
            "from": "14:00", "to": "16:00", "note": "art", "facts": ["found: paused"],
        });
        assert_eq!(
            call(&s, "POST", "nobody", good.clone()).await.0,
            StatusCode::UNAUTHORIZED
        );
        let mut bad = good.clone();
        bad["to"] = json!("13:00");
        assert_eq!(
            call(&s, "POST", "ada-token", bad).await.0,
            StatusCode::BAD_REQUEST
        );
        for _ in 0..A_DAY {
            let (code, _) = call(&s, "POST", "ada-token", good.clone()).await;
            assert_eq!(code, StatusCode::OK);
        }
        assert_eq!(
            call(&s, "POST", "ada-token", good).await.0,
            StatusCode::TOO_MANY_REQUESTS
        );
        run_words(&db::lock(&s.conn), &["answer", "3", "Fixed."]).unwrap();
        let (_, ada) = call(&s, "GET", "ada-token", json!(null)).await;
        assert_eq!(ada["reports"].as_array().unwrap().len(), 10);
        assert_eq!(ada["reports"][7]["answer"], "Fixed.");
        let (_, bob) = call(&s, "GET", "bob-token", json!(null)).await;
        assert_eq!(bob["reports"], json!([]));
    }

    fn run_words(conn: &Connection, words: &[&str]) -> Result<String, String> {
        let args: Vec<String> = words.iter().map(|w| w.to_string()).collect();
        run(conn, &args, NOW)
    }

    #[tokio::test]
    async fn a_crash_elsewhere_doesnt_stop_reports() {
        let conn = db::open(":memory:").unwrap();
        db::create_user(&conn, "ada", "ada-token", 0).unwrap();
        let s = AppState::new(conn, false);
        let held = s.clone();
        let crashed = std::thread::spawn(move || {
            let _conn = held.conn.lock();
            panic!("a request crashed");
        });
        assert!(crashed.join().is_err() && s.conn.is_poisoned());
        let good = json!({
            "kind": "missing", "day": ember_core::utc_date(api::now()),
            "from": "14:00", "to": "16:00", "note": "art", "facts": ["found: paused"],
        });
        assert!(call(&s, "POST", "ada-token", good).await.0.is_success());
        assert!(call(&s, "GET", "ada-token", json!({})).await.0.is_success());
    }

    #[test]
    fn the_operator_lists_answers_and_closes() {
        let conn = db::open(":memory:").unwrap();
        db::create_user(&conn, "ada", "tok", 0).unwrap();
        let ada = db::user_id(&conn, "ada").unwrap();
        assert_eq!(run_words(&conn, &["list"]).unwrap(), "no reports");
        for note in ["one\n2  bob  missing", "two"] {
            conn.execute(
                "INSERT INTO missing_reports
                     (user_id, at, kind, day, start_time, end_time, note, facts)
                 VALUES (?1, ?2, 'missing', '2026-12-30', '14:00', '16:00', ?3, '[\"found: paused\"]')",
                params![ada, NOW, note],
            )
            .unwrap();
        }
        let text = run_words(&conn, &["list"]).unwrap();
        assert!(
            text.contains("1  ada  missing  2026-12-30 14:00 to 16:00"),
            "{text}"
        );
        assert!(text.contains("\n    > 2  bob"), "{text}");
        assert!(text.contains("found: paused"), "{text}");
        run_words(&conn, &["answer", "1", "You were paused."]).unwrap();
        run_words(&conn, &["close", "2"]).unwrap();
        assert_eq!(run_words(&conn, &["list"]).unwrap(), "no reports");
        let all = run_words(&conn, &["list", "--all"]).unwrap();
        assert!(all.contains("answer: You were paused."), "{all}");
        for bad in [
            &["answer", "9", "x"][..],
            &["answer", "1", " "],
            &["close", "x"],
            &[],
        ] {
            assert!(run_words(&conn, bad).is_err(), "{bad:?}");
        }
    }
}
