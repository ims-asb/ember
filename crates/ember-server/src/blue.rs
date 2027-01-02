//! Reviewer-side checks: the stored analysis of a receipt, the plain-language
//! report, and the hash-chained audit log. None of it changes credit.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse};
use axum::routing::get;
use axum::{Json, Router};
use rusqlite::{params, Connection};
use serde_json::json;

use crate::api::{bearer, err, internal, ApiResult, AppState};
use crate::db;
use crate::receipt_page::load_submission;
use ember_core::analyze::{analyze, Analysis, Context, Prior};
use ember_core::audit::{Action, AuditEntry};
use ember_core::receipt::{self, Receipt};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/s/{id}/report", get(submission_report))
        .route("/api/submissions/{id}/analysis", get(submission_analysis))
        .route("/api/audit", get(audit_json))
}

/// How many earlier submissions a new one is compared with for copies.
const PRIOR_LIMIT: i64 = 50;
/// Receipts bigger than this are not compared with (parsing them costs too much
/// inside a request).
const PRIOR_MAX_BYTES: i64 = 64 * 1024;

pub fn init(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS audit_log (
             seq     INTEGER PRIMARY KEY,
             at      INTEGER NOT NULL,
             actor   TEXT NOT NULL,
             action  TEXT NOT NULL,
             subject TEXT NOT NULL,
             detail  TEXT NOT NULL,
             prev    TEXT NOT NULL,
             hash    TEXT NOT NULL
         );",
    )?;
    // Every new receipt reads the newest small ones. Without this index SQLite
    // reads every stored receipt to find them, inside the one database lock: at
    // a program's deadline submissions queue up and the whole server stalls.
    conn.execute_batch(&format!(
        "CREATE INDEX IF NOT EXISTS submissions_small ON submissions(created_at)
         WHERE length(receipt) <= {PRIOR_MAX_BYTES};"
    ))
}

/// The newest small receipts. The size is written out, not bound: SQLite only
/// uses a partial index when the query names the same number.
fn recent_sql() -> String {
    format!(
        "SELECT id, user_id, receipt FROM submissions WHERE length(receipt) <= {PRIOR_MAX_BYTES}
         ORDER BY created_at DESC LIMIT ?1"
    )
}

type PriorRow = (String, i64, String);

/// The newest submissions (id, account id, receipt JSON), for copy detection.
pub fn recent_receipts(s: &AppState) -> Result<Vec<PriorRow>, (StatusCode, String)> {
    let conn = db::lock(&s.conn);
    let mut stmt = conn.prepare(&recent_sql()).map_err(internal)?;
    let rows = stmt
        .query_map(params![PRIOR_LIMIT], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .map_err(internal)?;
    rows.collect::<Result<_, _>>().map_err(internal)
}

/// Run the analyzer off the async threads, without holding the database.
pub async fn analyze_blocking(
    r: Arc<Receipt>,
    rows: Vec<PriorRow>,
    user: i64,
    at: i64,
) -> Result<Analysis, (StatusCode, String)> {
    tokio::task::spawn_blocking(move || {
        let prior = rows
            .iter()
            .filter_map(|(id, uid, text)| {
                let p: Receipt = serde_json::from_str(text).ok()?;
                Some(Prior::from_receipt(id, *uid == user, &p))
            })
            .collect();
        analyze(
            &r,
            &Context {
                now: Some(at),
                prior,
            },
        )
    })
    .await
    .map_err(internal)
}

/// Log that a submission arrived and what the analysis said. A failed log
/// write never fails the submission.
pub fn audit_submission(conn: &Connection, id: &str, a: &Analysis, claimed: i64, verified: i64) {
    let at = crate::api::now();
    let mut codes: Vec<&str> = a
        .receipt_findings
        .iter()
        .chain(a.hours.iter().flat_map(|h| h.findings.iter()))
        .map(|f| f.code.as_str())
        .collect();
    codes.sort_unstable();
    codes.dedup();
    let _ = audit_append(conn, at, "system", Action::Received, id, "");
    let detail = format!(
        "verdict={:?} score={} claimed={} verified={} codes={}",
        a.verdict,
        a.score,
        claimed,
        verified,
        codes.join(",")
    );
    let _ = audit_append(conn, at, "system", Action::Analyzed, id, &detail);
}

/// Add one entry to the hash-chained audit log. Call with the connection lock
/// held so entries never race for the same position.
pub fn audit_append(
    conn: &Connection,
    at: i64,
    actor: &str,
    action: Action,
    subject: &str,
    detail: &str,
) -> rusqlite::Result<()> {
    let last = audit_all(conn, Some(1))?.pop();
    let e = AuditEntry::next(last.as_ref(), at, actor, action, subject, detail);
    conn.execute(
        "INSERT INTO audit_log (seq, at, actor, action, subject, detail, prev, hash)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            e.seq as i64,
            e.at,
            e.actor,
            serde_json::to_value(e.action)
                .unwrap()
                .as_str()
                .unwrap_or(""),
            e.subject,
            e.detail,
            e.prev,
            e.hash
        ],
    )?;
    Ok(())
}

/// The audit log, oldest first. With `last_n`, only the final n entries.
pub fn audit_all(conn: &Connection, last_n: Option<i64>) -> rusqlite::Result<Vec<AuditEntry>> {
    let mut stmt = conn.prepare(
        "SELECT seq, at, actor, action, subject, detail, prev, hash FROM (
             SELECT * FROM audit_log ORDER BY seq DESC LIMIT ?1
         ) ORDER BY seq",
    )?;
    let rows = stmt.query_map(params![last_n.unwrap_or(i64::MAX)], |r| {
        let action: String = r.get(3)?;
        Ok(AuditEntry {
            seq: r.get::<_, i64>(0)? as u64,
            at: r.get(1)?,
            actor: r.get(2)?,
            action: serde_json::from_value(serde_json::Value::String(action))
                .unwrap_or(Action::Analyzed),
            subject: r.get(4)?,
            detail: r.get(5)?,
            prev: r.get(6)?,
            hash: r.get(7)?,
        })
    })?;
    rows.collect()
}

fn stored_analysis(sub: &db::Submission) -> Result<Option<Analysis>, (StatusCode, String)> {
    let v: serde_json::Value = serde_json::from_str(&sub.review).map_err(internal)?;
    Ok(serde_json::from_value(v["analysis"].clone()).ok())
}

const OLD: &str = "this submission was made before analysis existed";

/// A suspended account's pages say nothing about its receipts.
fn check_visible(s: &AppState, sub: &db::Submission) -> Result<(), (StatusCode, String)> {
    if db::is_suspended(&db::lock(&s.conn), sub.user).map_err(internal)? {
        return Err(err(StatusCode::NOT_FOUND, "no such submission"));
    }
    Ok(())
}

async fn submission_analysis(
    State(s): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult {
    reviewer_only(&s, &headers)?;
    let sub = load_submission(&s, &id)?;
    check_visible(&s, &sub)?;
    match stored_analysis(&sub)? {
        Some(a) => Ok(Json(a).into_response()),
        None => Err(err(StatusCode::NOT_FOUND, OLD)),
    }
}

async fn submission_report(
    State(s): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult {
    reviewer_only(&s, &headers)?;
    let sub = load_submission(&s, &id)?;
    check_visible(&s, &sub)?;
    let Some(analysis) = stored_analysis(&sub)? else {
        return Err(err(StatusCode::NOT_FOUND, OLD));
    };
    let stored: serde_json::Value = serde_json::from_str(&sub.review).map_err(internal)?;
    let review: receipt::Review =
        serde_json::from_value(stored["review"].clone()).map_err(internal)?;
    let r: Receipt = serde_json::from_str(&sub.receipt).map_err(internal)?;
    let body = ember_core::report::render_html(&r, &review, &analysis);
    let page = format!(
        "{head}{HEADER}<p><a href='/s/{id}'>Back to the receipt</a></p>{body}</main>",
        head = crate::brand::head("Ember review report"),
        HEADER = crate::brand::HEADER,
    );
    Ok(Html(page).into_response())
}

/// Only a reviewer may read analyses, reports and the audit log. Unset token:
/// they are off (404). Analysis is a hint for reviewers, not a public label, and
/// showing it to submitters would let them tune forged logs against it.
fn reviewer_only(s: &AppState, headers: &HeaderMap) -> Result<(), (StatusCode, String)> {
    use sha2::{Digest, Sha256};
    let want = s.reviewer_token.as_deref().ok_or(err(
        StatusCode::NOT_FOUND,
        "reviewer pages are not enabled on this server",
    ))?;
    let got = bearer(headers).ok_or(err(StatusCode::UNAUTHORIZED, "missing token"))?;
    // Compare digests so the check doesn't leak how much of the token matched.
    if Sha256::digest(want.as_bytes()) != Sha256::digest(got.as_bytes()) {
        return Err(err(StatusCode::UNAUTHORIZED, "wrong token"));
    }
    Ok(())
}

/// Reviewer-only: the whole audit log and whether its chain still holds.
async fn audit_json(State(s): State<AppState>, headers: HeaderMap) -> ApiResult {
    reviewer_only(&s, &headers)?;
    let conn = db::lock(&s.conn);
    let entries = audit_all(&conn, None).map_err(internal)?;
    let intact = ember_core::audit::verify(&entries);
    Ok(Json(json!({
        "chain_ok": intact.is_ok(),
        "first_bad_entry": intact.err(),
        "head": entries.last().map(|e| e.hash.clone()),
        "entries": entries,
    }))
    .into_response())
}

#[cfg(test)]
mod speed_tests {
    #[test]
    fn finding_recent_receipts_does_not_read_them_all() {
        let conn = crate::db::open(":memory:").unwrap();
        let plan: Vec<String> = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {}", super::recent_sql()))
            .unwrap()
            .query_map([1], |r| r.get(3))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert!(
            plan.iter().any(|p| p.contains("submissions_small")),
            "{plan:?}"
        );
    }
}
