//! Releasing a held receipt: a program's reviewer clears its holds, with a
//! written reason.
//!
//! The receipt itself is never touched. The stored review keeps every hold and
//! gains the time it was released; the receipt's verified time becomes what it
//! would have been without the holds. Each release is a row in `hold_releases`
//! and an entry in the hash-chained audit log.
//!
//! Only holds a person can judge can go (`ember_core::holds`): a broken chain, a
//! changed clock or a copied log can't be released by anyone.

use axum::http::StatusCode;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::api::review_list;
use crate::db;
use ember_core::audit::Action;
use ember_core::{holds, intervals};

pub fn init(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "-- Every hold release, never changed. Goes with the account.
         CREATE TABLE IF NOT EXISTS hold_releases (
             id            INTEGER PRIMARY KEY,
             program       TEXT NOT NULL,
             submission_id TEXT NOT NULL,
             user_id       INTEGER NOT NULL,
             verified_secs INTEGER NOT NULL,
             reason        TEXT NOT NULL,
             reviewer      TEXT NOT NULL,
             at            INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS hold_releases_submission
             ON hold_releases(submission_id);",
    )?;
    let has_column = conn
        .prepare("SELECT 1 FROM pragma_table_info('submissions') WHERE name = 'held_intervals'")?
        .exists([])?;
    if !has_column {
        // The stretches of the clock a held receipt would count if it were
        // released: only the entries the server saw in time. NULL for a receipt
        // that wasn't held when it arrived, or from before releases existed.
        conn.execute_batch("ALTER TABLE submissions ADD COLUMN held_intervals TEXT;")?;
    }
    Ok(())
}

/// Keep what a held receipt would count, for a later release.
pub fn remember(conn: &Connection, id: &str, stretches: &[(i64, i64)]) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE submissions SET held_intervals = ?1 WHERE id = ?2",
        params![json!(stretches).to_string(), id],
    )?;
    Ok(())
}

/// When a stored review's holds were released, if they were.
pub fn released_at(stored: &Value) -> Option<i64> {
    stored["released_at"]
        .as_i64()
        .filter(|_| !db::review_held(stored))
}

/// Whether a stored review is held only by holds a reviewer may release.
pub fn can_release(stored: &Value) -> bool {
    let flags = review_list(&stored["review"], "flags");
    db::review_held(stored)
        && stored["review"]["chain_ok"].as_bool() == Some(true)
        && !flags.is_empty()
        && flags.iter().all(|f| holds::releasable(f))
}

/// This program's latest release of a submission: who, why and when.
pub fn latest(conn: &Connection, slug: &str, id: &str) -> rusqlite::Result<Option<Value>> {
    conn.query_row(
        "SELECT reason, reviewer, at FROM hold_releases
         WHERE program = ?1 AND submission_id = ?2 ORDER BY id DESC LIMIT 1",
        params![slug, id],
        |r| {
            Ok(json!({
                "reason": r.get::<_, String>(0)?,
                "reviewer": r.get::<_, String>(1)?,
                "at": r.get::<_, i64>(2)?,
            }))
        },
    )
    .optional()
}

/// Release the holds on a submission. The caller has checked the reviewer's
/// program, the roster and the text fields. Returns the receipt's verified
/// seconds after it.
pub fn release(
    conn: &Connection,
    slug: &str,
    id: &str,
    reason: &str,
    reviewer: &str,
    at: i64,
) -> Result<i64, (StatusCode, String)> {
    let internal = |e: rusqlite::Error| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("server error: {e}"),
        )
    };
    let conflict = |msg: &str| Err((StatusCode::CONFLICT, msg.to_string()));
    let (user, claimed, review, kept): (i64, i64, String, Option<String>) = conn
        .query_row(
            "SELECT user_id, claimed_secs, review, held_intervals FROM submissions WHERE id = ?1",
            params![id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .map_err(internal)?
        .ok_or((StatusCode::NOT_FOUND, "no such submission".to_string()))?;
    let mut stored: Value = serde_json::from_str(&review).unwrap_or_default();
    if !db::review_held(&stored) {
        return conflict("that receipt is not held");
    }
    if !can_release(&stored) {
        return conflict(
            "this hold can't be released: the log or a clock failed a check, or another account has the same log",
        );
    }
    let Some(kept) = kept.and_then(|t| serde_json::from_str::<Vec<(i64, i64)>>(&t).ok()) else {
        return conflict(
            "this receipt was sent before holds could be released: ask for it to be submitted again",
        );
    };
    // The same rules as a receipt with no holds: time another receipt has
    // counted since is not counted twice, and never more than was claimed.
    let others = db::verified_intervals(conn, user).map_err(internal)?;
    let others = intervals::merge(others.into_iter().flat_map(|(_, v)| v).collect());
    let supported = stored["review"]["recomputed_secs"].as_i64().unwrap_or(0);
    let counted = intervals::trim_to(
        &intervals::subtract(&intervals::merge(kept), &others),
        claimed.min(supported),
    );
    let verified = intervals::total(&counted);
    let holds = review_list(&stored["review"], "flags").len();
    stored["held"] = false.into();
    stored["released_at"] = at.into();

    // All or nothing: no release without its log entry.
    let tx = conn.unchecked_transaction().map_err(internal)?;
    tx.execute(
        "UPDATE submissions SET review = ?1, verified_secs = ?2, verified_intervals = ?3
         WHERE id = ?4",
        params![stored.to_string(), verified, json!(counted).to_string(), id],
    )
    .map_err(internal)?;
    tx.execute(
        "INSERT INTO hold_releases (program, submission_id, user_id, verified_secs, reason,
                                    reviewer, at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![slug, id, user, verified, reason, reviewer, at],
    )
    .map_err(internal)?;
    // The audit log outlives accounts and holds no free text, so it gets the
    // reason's hash: enough to show the stored reason was not changed.
    let detail = format!(
        "program={slug} holds={holds} verified={verified} reason_sha256={:x}",
        Sha256::digest(reason.as_bytes())
    );
    crate::blue::audit_append(&tx, at, reviewer, Action::Released, id, &detail)
        .map_err(internal)?;
    tx.commit().map_err(internal)?;
    Ok(verified)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use axum::Router;
    use ember_core::{receipt, DiffStat, Entry, Event, EventKind};
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    use crate::api::{now, router, AppState};
    use crate::programs;

    const REASON: &str = "watched the recording, the rhythm is a metronome app";

    struct Rig {
        app: Router,
        conn: std::sync::Arc<std::sync::Mutex<Connection>>,
        key: String,
        ada: String,
    }

    fn admin(conn: &Connection, args: &[&str]) -> String {
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        programs::run(conn, &args, 0).unwrap()
    }

    fn new_key(conn: &Connection, slug: &str) -> String {
        admin(conn, &["key", slug])
            .lines()
            .find(|l| l.starts_with("ember_pk_"))
            .unwrap()
            .to_string()
    }

    impl Rig {
        async fn send(
            &self,
            method: &str,
            uri: &str,
            headers: &[(&str, &str)],
            body: String,
        ) -> (StatusCode, axum::http::HeaderMap, String) {
            let mut req = Request::builder().method(method).uri(uri);
            for (k, v) in headers {
                req = req.header(*k, *v);
            }
            let res = self
                .app
                .clone()
                .oneshot(req.body(Body::from(body)).unwrap())
                .await
                .unwrap();
            let (code, headers) = (res.status(), res.headers().clone());
            let bytes = res.into_body().collect().await.unwrap().to_bytes();
            (code, headers, String::from_utf8_lossy(&bytes).into_owned())
        }

        async fn call(
            &self,
            method: &str,
            uri: &str,
            who: &str,
            body: Value,
        ) -> (StatusCode, Value) {
            let auth = format!("Bearer {who}");
            let headers = [
                ("content-type", "application/json"),
                ("authorization", auth.as_str()),
            ];
            let headers = if who.is_empty() {
                &headers[..1]
            } else {
                &headers[..]
            };
            let (code, _, text) = self.send(method, uri, headers, body.to_string()).await;
            (
                code,
                serde_json::from_str(&text).unwrap_or(Value::String(text)),
            )
        }

        async fn signup(&self, name: &str) -> String {
            let (code, v) = self
                .call("POST", "/api/signup", "", json!({"username": name}))
                .await;
            assert_eq!(code, StatusCode::CREATED, "{v}");
            v["token"].as_str().unwrap().to_string()
        }

        /// Sync a log and submit it. Returns the submission's id and the reply.
        async fn submit(&self, token: &str, log: &[Entry]) -> (String, Value) {
            let (code, v) = self
                .call(
                    "POST",
                    "/api/sync",
                    token,
                    json!({"ledger_entries": log.len(), "ledger_head": log.last().unwrap().hash, "days": []}),
                )
                .await;
            assert_eq!(code, StatusCode::OK, "{v}");
            self.submit_only(token, log).await
        }

        async fn submit_only(&self, token: &str, log: &[Entry]) -> (String, Value) {
            let (from, to) = (now() - 2 * 3_600, now());
            let r = receipt::build(log, "robot", from, to, vec![]);
            let (code, v) = self.call("POST", "/api/submissions", token, json!(r)).await;
            assert_eq!(code, StatusCode::CREATED, "{v}");
            (v["id"].as_str().unwrap().to_string(), v)
        }

        async fn release(&self, who: &str, id: &str, reviewer: &str) -> (StatusCode, Value) {
            self.call(
                "POST",
                &format!("/api/programs/afterglow/submissions/{id}/release"),
                who,
                json!({"reason": REASON, "reviewer": reviewer}),
            )
            .await
        }

        async fn verified(&self) -> i64 {
            let (_, v) = self.call("GET", "/api/users/ada", "", json!(null)).await;
            v["verified_secs"].as_i64().unwrap()
        }

        /// The stored receipt, exactly as it was sealed.
        fn receipt_text(&self, id: &str) -> String {
            db::submission(&db::lock(&self.conn), id)
                .unwrap()
                .unwrap()
                .receipt
        }

        fn releases(&self) -> i64 {
            db::lock(&self.conn)
                .query_row("SELECT COUNT(*) FROM hold_releases", [], |r| r.get(0))
                .unwrap()
        }
    }

    /// Half an hour of edits exactly a minute apart, which is held as scripted.
    /// `start` tells two logs apart.
    fn even_log(start: i64) -> Vec<Entry> {
        let mut log: Vec<Entry> = Vec::new();
        for i in 0..=30 {
            let event = Event {
                ts: start + i * 60,
                project: "robot".into(),
                tool: "cursor".into(),
                kind: EventKind::HumanEdit,
                diff: Some(DiffStat {
                    added: 5 + (i * i % 23) as u32,
                    removed: (i % 5) as u32,
                    bytes: 200 + i as u64 * 7,
                    ..Default::default()
                }),
            };
            log.push(Entry::next(log.last(), event));
        }
        log
    }

    /// Program `afterglow` with ada on the roster for `robot`.
    async fn rig() -> Rig {
        let state = AppState::new(db::open(":memory:").unwrap(), true);
        let conn = state.conn.clone();
        let key = {
            let c = db::lock(&conn);
            admin(&c, &["create", "afterglow", "Afterglow"]);
            new_key(&c, "afterglow")
        };
        let mut r = Rig {
            app: router(state),
            conn,
            key,
            ada: String::new(),
        };
        r.ada = r.signup("ada").await;
        let base = "/api/programs/afterglow/crews";
        let (_, crew) = r
            .call(
                "POST",
                base,
                &r.key,
                json!({"name": "Owls", "team": "Moon"}),
            )
            .await;
        let (code, v) = r
            .call(
                "PUT",
                &format!("{base}/{}/members/ada", crew["id"]),
                &r.key,
                json!({"project": "robot"}),
            )
            .await;
        assert_eq!(code, StatusCode::OK, "{v}");
        r
    }

    #[tokio::test]
    async fn a_release_counts_the_time_and_leaves_the_receipt_alone() {
        let r = rig().await;
        let (id, reply) = r.submit(&r.ada, &even_log(now() - 3_600)).await;
        assert_eq!(reply["held"], true, "{reply}");
        assert_eq!(r.verified().await, 0);
        let sealed = r.receipt_text(&id);
        let claimed = reply["review"]["claimed_secs"].as_i64().unwrap();

        let (code, v) = r.release(&r.key, &id, "Mara").await;
        assert_eq!(code, StatusCode::CREATED, "{v}");
        let secs = v["verified_secs"].as_i64().unwrap();
        assert!(secs > 0 && secs <= claimed, "{secs} of {claimed}");
        assert_eq!(secs, reply["witnessed_secs"], "what a clean receipt gets");
        assert_eq!(r.verified().await, secs);
        assert_eq!(r.receipt_text(&id), sealed, "the receipt is untouched");

        // The public JSON and page show the hold, that it was released and
        // when. Not why, by whom, or in which program.
        let (_, public) = r
            .call("GET", &format!("/api/submissions/{id}"), "", json!(null))
            .await;
        assert_eq!(public["held"], false);
        assert!(public["released_at"].is_i64());
        assert_eq!(public["verified_secs"], secs);
        assert_eq!(public["review"]["flags"], reply["review"]["flags"]);
        let (_, _, page) = r.send("GET", &format!("/s/{id}"), &[], String::new()).await;
        assert!(
            page.contains("Held, then released by a reviewer on"),
            "{page}"
        );
        assert!(page.contains("looks scripted"));
        assert!(page.contains("1 hold, released by a reviewer on"), "{page}");
        assert!(!page.contains("no holds;"));
        for text in [&public.to_string(), &page] {
            for hidden in [REASON, "Mara", "afterglow", "Afterglow", "\"analysis\""] {
                assert!(!text.contains(hidden), "{hidden}");
            }
        }
        // The owner's export says it happened, without the written reason.
        let (_, export) = r.call("GET", "/api/me/export", &r.ada, json!(null)).await;
        assert_eq!(export["hold_releases"][0]["reviewer"], "Mara");
        assert!(!export.to_string().contains(REASON));
        assert!(!export.to_string().contains("held_intervals"));

        // The program sees who and why, and approving now defaults to the time.
        let (_, list) = r
            .call(
                "GET",
                "/api/programs/afterglow/submissions",
                &r.key,
                json!(null),
            )
            .await;
        let row = &list["submissions"][0];
        assert_eq!(row["release"]["reason"], REASON);
        assert_eq!(row["release"]["reviewer"], "Mara");
        assert_eq!(
            (&row["held"], &row["can_release"]),
            (&json!(false), &json!(false))
        );
        let (code, v) = r
            .call(
                "POST",
                &format!("/api/programs/afterglow/submissions/{id}/review"),
                &r.key,
                json!({"decision": "approve", "note": "ok", "reviewer": "Mara"}),
            )
            .await;
        assert_eq!(code, StatusCode::CREATED, "{v}");
        assert_eq!(v["approved_secs"], secs);

        // Logged in the chain, with the reason's hash and not its text.
        {
            let c = db::lock(&r.conn);
            let log = crate::blue::audit_all(&c, None).unwrap();
            assert_eq!(ember_core::audit::verify(&log), Ok(()));
            let last = log.last().unwrap();
            assert_eq!(
                (last.action, last.actor.as_str()),
                (Action::Released, "Mara")
            );
            assert_eq!(last.subject, id);
            assert!(
                last.detail.contains("program=afterglow holds=1"),
                "{}",
                last.detail
            );
            let hash = format!("{:x}", Sha256::digest(REASON.as_bytes()));
            assert!(last.detail.contains(&hash) && !last.detail.contains(REASON));
        }
        // Once is enough.
        let (code, _) = r.release(&r.key, &id, "Mara").await;
        assert_eq!(code, StatusCode::CONFLICT);
        assert_eq!(r.releases(), 1);
    }

    #[tokio::test]
    async fn only_another_reviewer_of_the_owners_program_may_release() {
        let r = rig().await;
        let (id, _) = r.submit(&r.ada, &even_log(now() - 3_600)).await;
        let other = {
            let c = db::lock(&r.conn);
            admin(&c, &["create", "other", "Other"]);
            new_key(&c, "other")
        };
        let mine = r.ada.as_str();
        for (who, want) in [
            ("", StatusCode::UNAUTHORIZED),
            ("nonsense", StatusCode::UNAUTHORIZED),
            (mine, StatusCode::UNAUTHORIZED),
            (other.as_str(), StatusCode::FORBIDDEN),
        ] {
            let (code, v) = r.release(who, &id, "Mara").await;
            assert_eq!(code, want, "{who}: {v}");
        }
        // The owner can't sign for their own receipt, however it is typed.
        for name in ["ada", " Ada ", "@ADA"] {
            let (code, v) = r.release(&r.key, &id, name).await;
            assert_eq!(code, StatusCode::FORBIDDEN, "{name}: {v}");
        }
        // The other program can't reach someone who isn't on its roster.
        let (code, _) = r
            .call(
                "POST",
                &format!("/api/programs/other/submissions/{id}/release"),
                &other,
                json!({"reason": REASON, "reviewer": "Mara"}),
            )
            .await;
        assert_eq!(code, StatusCode::NOT_FOUND);
        for (reason, reviewer) in [("  ", "Mara"), ("ok", " "), (&*"x".repeat(1_001), "Mara")] {
            let (code, _) = r
                .call(
                    "POST",
                    &format!("/api/programs/afterglow/submissions/{id}/release"),
                    &r.key,
                    json!({"reason": reason, "reviewer": reviewer}),
                )
                .await;
            assert_eq!(code, StatusCode::BAD_REQUEST);
        }
        db::lock(&r.conn)
            .execute(
                "UPDATE users SET suspended_at = 1 WHERE username = 'ada'",
                [],
            )
            .unwrap();
        let (code, _) = r.release(&r.key, &id, "Mara").await;
        assert_eq!(code, StatusCode::CONFLICT);
        db::lock(&r.conn)
            .execute("UPDATE users SET suspended_at = NULL", [])
            .unwrap();
        assert_eq!(
            (r.releases(), r.verified().await),
            (0, 0),
            "nothing changed"
        );
    }

    #[tokio::test]
    async fn the_same_time_is_never_released_twice() {
        let r = rig().await;
        let log = even_log(now() - 3_600);
        let (first, _) = r.submit(&r.ada, &log).await;
        let (second, _) = r.submit_only(&r.ada, &log).await;
        let (_, v) = r.release(&r.key, &first, "Mara").await;
        let secs = v["verified_secs"].as_i64().unwrap();
        assert!(secs > 0);
        let (code, v) = r.release(&r.key, &second, "Mara").await;
        assert_eq!(code, StatusCode::CREATED, "{v}");
        assert_eq!(v["verified_secs"], 0, "already counted on the first");
        assert_eq!(r.verified().await, secs);
    }

    #[tokio::test]
    async fn a_copied_log_cannot_be_released() {
        let r = rig().await;
        let bob = r.signup("bob").await;
        let log = even_log(now() - 3_600);
        // Bob synced and submitted it first; ada's is the copy.
        r.submit(&bob, &log).await;
        let (copy, reply) = r.submit(&r.ada, &log).await;
        assert!(
            reply["review"]["flags"].to_string().contains("copied"),
            "{reply}"
        );
        let (code, v) = r.release(&r.key, &copy, "Mara").await;
        assert_eq!(code, StatusCode::CONFLICT, "{v}");
    }

    #[tokio::test]
    async fn a_receipt_found_to_be_a_copy_after_its_release_is_held_again() {
        let r = rig().await;
        let (own, _) = r.submit(&r.ada, &even_log(now() - 3_000)).await;
        let (code, v) = r.release(&r.key, &own, "Mara").await;
        assert_eq!(code, StatusCode::CREATED, "{v}");
        assert!(r.verified().await > 0);
        db::flag_submission(&db::lock(&r.conn), &own, "this looks copied").unwrap();
        assert_eq!(r.verified().await, 0);
        let (_, public) = r
            .call("GET", &format!("/api/submissions/{own}"), "", json!(null))
            .await;
        assert_eq!(public["held"], true);
        assert_eq!(public["released_at"], Value::Null);
        let (code, _) = r.release(&r.key, &own, "Mara").await;
        assert_eq!(code, StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn a_receipt_from_before_releases_must_be_sent_again() {
        let r = rig().await;
        let (id, _) = r.submit(&r.ada, &even_log(now() - 3_600)).await;
        db::lock(&r.conn)
            .execute("UPDATE submissions SET held_intervals = NULL", [])
            .unwrap();
        let (code, v) = r.release(&r.key, &id, "Mara").await;
        assert_eq!(code, StatusCode::CONFLICT);
        assert!(v["error"].as_str().unwrap().contains("submitted again"));
    }

    #[tokio::test]
    async fn the_review_page_releases_a_hold_with_its_token() {
        let r = rig().await;
        let (id, _) = r.submit(&r.ada, &even_log(now() - 3_600)).await;
        let form = ("content-type", "application/x-www-form-urlencoded");
        let (_, headers, _) = r
            .send(
                "POST",
                "/p/afterglow/login",
                &[form],
                format!("key={}&reviewer=Mara", r.key),
            )
            .await;
        let cookie = headers["set-cookie"].to_str().unwrap();
        let cookie = cookie.split(';').next().unwrap().to_string();
        let signed_in = [form, ("cookie", cookie.as_str())];
        let (_, _, page) = r
            .send("GET", "/p/afterglow", &signed_in[1..], String::new())
            .await;
        assert!(page.contains("Release hold"), "{page}");
        let csrf = page.split("name=csrf value='").nth(1).unwrap();
        let csrf = csrf.split('\'').next().unwrap();
        let uri = format!("/p/afterglow/release/{id}");
        let (code, _, _) = r.send("POST", &uri, &signed_in, "reason=ok".into()).await;
        assert_eq!(code, StatusCode::FORBIDDEN, "no token");
        let (code, _, _) = r.send("POST", &uri, &[form], "reason=ok".into()).await;
        assert_eq!(code, StatusCode::SEE_OTHER, "not signed in");
        assert_eq!(r.releases(), 0);
        let body = format!("csrf={csrf}&reason=%3Cb%3Elong+day%3C%2Fb%3E");
        let (code, _, page) = r.send("POST", &uri, &signed_in, body).await;
        assert_eq!(code, StatusCode::OK, "{page}");
        assert!(page.contains("Released the hold for ada."), "{page}");
        assert!(page.contains("by Mara: &lt;b&gt;long day&lt;/b&gt;"));
        assert!(page.contains("1 released · "));
        assert!(!page.contains("Release hold</button>"));
    }
}
