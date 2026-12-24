//! Releasing a held receipt: a program's reviewer clears its holds for that
//! program, with a written reason, and can undo it.
//!
//! A release is one program's judgement, so it counts only there: in that
//! program's review list, approvals and totals. The receipt, its stored review
//! and its public page stay as they are (held), and so do profiles,
//! leaderboards and every other program. Each release and each undo is a new row
//! in `hold_releases` and an entry in the hash-chained audit log; the newest row
//! for a program and receipt is the one that counts.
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

type Stretches = Vec<(i64, i64)>;

pub fn init(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "-- Every hold release and undo, never changed. Goes with the account.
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
    let has = |table: &str, column: &str| {
        conn.prepare("SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2")?
            .exists([table, column])
    };
    if !has("hold_releases", "action")? {
        // `release` or `undo`, and the stretches of the clock a release counts.
        conn.execute_batch(
            "ALTER TABLE hold_releases ADD COLUMN action TEXT NOT NULL DEFAULT 'release';
             ALTER TABLE hold_releases ADD COLUMN intervals TEXT NOT NULL DEFAULT '[]';",
        )?;
    }
    if !has("submissions", "held_intervals")? {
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

/// When a review's holds were released, if `Releases::apply` marked it so.
pub fn released_at(review: &Value) -> Option<i64> {
    review["released_at"].as_i64()
}

/// Whether a stored review is held only by holds a reviewer may release.
pub fn can_release(stored: &Value) -> bool {
    let flags = review_list(&stored["review"], "flags");
    db::review_held(stored)
        && stored["review"]["chain_ok"].as_bool() == Some(true)
        && !flags.is_empty()
        && flags.iter().all(|f| holds::releasable(f))
}

fn parse(text: &str) -> Stretches {
    serde_json::from_str(text).unwrap_or_default()
}

/// What a program did with a held receipt: its last release, and the time the
/// receipt keeps from every other receipt.
struct Release {
    submission: String,
    project: String,
    win_to: i64,
    at: i64,
    /// What the last release counted. Empty if there never was one.
    stretches: Stretches,
    /// `stretches` while the release counts or the receipt has approved hours,
    /// plus enough of the receipt's other time to cover those hours.
    reserved: Stretches,
    /// Whether the release counts now: not undone, and the holds may still be
    /// released.
    active: bool,
}

/// One program's releases of one person's receipts, and the held receipts it
/// approved hours for. Approved time stays reserved, so another receipt can't
/// be approved for it too, until a reviewer rejects the first.
pub struct Releases(Vec<Release>);

impl Releases {
    pub fn load(conn: &Connection, slug: &str, user: i64) -> rusqlite::Result<Releases> {
        // A receipt has a row here if this program released it, or if its
        // latest decision here approves time. `held_intervals` is missing for a
        // receipt held only later or stored before releases: `intervals` has
        // all of its credited time then.
        let mut stmt = conn.prepare_cached(
            "SELECT s.id, s.project, s.win_to, s.review, COALESCE(h.at, 0),
                    COALESCE(h.intervals, '[]'),
                    h.id IS NOT NULL AND NOT EXISTS (
                        SELECT 1 FROM hold_releases u
                        WHERE u.program = ?1 AND u.submission_id = s.id AND u.id > h.id),
                    COALESCE(a.approved_secs, 0),
                    COALESCE(s.held_intervals, s.intervals, '[]')
             FROM submissions s
             LEFT JOIN hold_releases h ON h.id = (
                 SELECT MAX(id) FROM hold_releases
                 WHERE program = ?1 AND submission_id = s.id AND action = 'release')
             LEFT JOIN approvals a ON a.decision = 'approved' AND a.id = (
                 SELECT MAX(id) FROM approvals WHERE program = ?1 AND submission_id = s.id)
             WHERE s.user_id = ?2 AND (h.id IS NOT NULL OR a.approved_secs > 0)
             ORDER BY COALESCE(a.id, 0), s.id",
        )?;
        let rows = stmt.query_map(params![slug, user], |r| {
            let release = Release {
                submission: r.get(0)?,
                project: r.get(1)?,
                win_to: r.get(2)?,
                at: r.get(4)?,
                stretches: parse(&r.get::<_, String>(5)?),
                reserved: Vec::new(),
                active: r.get(6)?,
            };
            Ok((
                release,
                r.get::<_, String>(3)?,
                r.get::<_, i64>(7)?,
                parse(&r.get::<_, String>(8)?),
            ))
        })?;
        let mut out = Releases(Vec::new());
        let mut approved = Vec::new();
        for row in rows {
            let (mut release, review, secs, all) = row?;
            let stored = serde_json::from_str(&review).unwrap_or_default();
            // A receipt with no holds has its time everywhere already.
            if !db::review_held(&stored) {
                continue;
            }
            // A log found to be a copy since then has a hold nobody may
            // release, so the release no longer counts.
            release.active &= can_release(&stored);
            if release.active || secs > 0 {
                release.reserved = release.stretches.clone();
                out.0.push(release);
                approved.push((secs, intervals::merge(all)));
            }
        }
        // Hours approved beyond what a release counted. Take time no other
        // receipt has first, then whatever is left of this one.
        if approved.iter().any(|(secs, _)| *secs > 0) {
            let everywhere = counted_everywhere(conn, user)?;
            for (i, (secs, all)) in approved.into_iter().enumerate() {
                let mut taken = everywhere.clone();
                taken.extend(out.reserved(|_| true));
                let free = intervals::subtract(&all, &intervals::merge(taken));
                for from in [free, all] {
                    let r = &mut out.0[i].reserved;
                    let need = secs - intervals::total(r);
                    let more = intervals::trim_to(&intervals::subtract(&from, r), need);
                    r.extend(more);
                    *r = intervals::merge(std::mem::take(r));
                }
            }
        }
        Ok(out)
    }

    /// The release that counts now for a receipt.
    fn of(&self, id: &str) -> Option<&Release> {
        self.0.iter().find(|r| r.active && r.submission == id)
    }

    /// The time the receipts `keep` picks hold back from the others.
    fn reserved(&self, keep: impl Fn(&Release) -> bool) -> Stretches {
        let kept = self.0.iter().filter(|r| keep(r));
        intervals::merge(kept.flat_map(|r| r.reserved.iter().copied()).collect())
    }

    /// A receipt's verified seconds in this program. A released one has what
    /// its release counted. Any other has its own, less time a release counted
    /// or still reserves, so two receipts are never approved for the same hour.
    pub fn verified(&self, conn: &Connection, id: &str) -> rusqlite::Result<i64> {
        if let Some(r) = self.of(id) {
            return Ok(intervals::total(&r.stretches));
        }
        let (secs, text): (i64, Option<String>) = conn
            .prepare_cached(
                "SELECT verified_secs, verified_intervals FROM submissions WHERE id = ?1",
            )?
            .query_row(params![id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?
            .unwrap_or_default();
        Ok(match text {
            Some(t) if secs > 0 && !self.0.is_empty() => intervals::total(&intervals::subtract(
                &parse(&t),
                &self.reserved(|r| r.submission != id),
            )),
            _ => secs,
        })
    }

    /// The stretches `verified` adds up.
    pub fn counted(&self, conn: &Connection, id: &str) -> rusqlite::Result<Vec<(i64, i64)>> {
        if let Some(r) = self.of(id) {
            return Ok(r.stretches.clone());
        }
        let (secs, text): (i64, Option<String>) = conn
            .prepare_cached(
                "SELECT verified_secs, verified_intervals FROM submissions WHERE id = ?1",
            )?
            .query_row(params![id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?
            .unwrap_or_default();
        Ok(match text {
            Some(t) if secs > 0 => {
                intervals::subtract(&parse(&t), &self.reserved(|r| r.submission != id))
            }
            _ => Vec::new(),
        })
    }

    /// Seconds releases add to a project's verified time for receipts whose
    /// window ends in `from..=to`: only time no receipt without holds has.
    pub fn added(
        &self,
        conn: &Connection,
        user: i64,
        project: &str,
        from: i64,
        to: i64,
    ) -> rusqlite::Result<i64> {
        if self.0.is_empty() {
            return Ok(0);
        }
        let mine = self
            .0
            .iter()
            .filter(|r| r.active && r.project == project && (from..=to).contains(&r.win_to))
            .flat_map(|r| r.stretches.iter().copied());
        let mine = intervals::merge(mine.collect());
        Ok(intervals::total(&intervals::subtract(
            &mine,
            &counted_everywhere(conn, user)?,
        )))
    }

    /// Mark a loaded review as released, for this program's eyes only.
    /// Nothing is saved.
    pub fn apply(&self, id: &str, stored: &mut Value) {
        if let Some(r) = self.of(id) {
            stored["held"] = false.into();
            stored["released_at"] = r.at.into();
        }
    }
}

/// The time all of a person's receipts without holds have.
fn counted_everywhere(conn: &Connection, user: i64) -> rusqlite::Result<Stretches> {
    let all = db::verified_intervals(conn, user)?;
    Ok(intervals::merge(
        all.into_iter().flat_map(|(_, v)| v).collect(),
    ))
}

/// This program's latest release or undo of a submission: who, why and when.
pub fn latest(conn: &Connection, slug: &str, id: &str) -> rusqlite::Result<Option<Value>> {
    conn.prepare_cached(
        "SELECT action, reason, reviewer, at FROM hold_releases
         WHERE program = ?1 AND submission_id = ?2 ORDER BY id DESC LIMIT 1",
    )?
    .query_row(params![slug, id], |r| {
        Ok(json!({
            "action": r.get::<_, String>(0)?,
            "reason": r.get::<_, String>(1)?,
            "reviewer": r.get::<_, String>(2)?,
            "at": r.get::<_, i64>(3)?,
        }))
    })
    .optional()
}

fn internal(e: rusqlite::Error) -> (StatusCode, String) {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("server error: {e}"),
    )
}

/// Who is acting, for which program, and why. The caller has checked the
/// reviewer's program, the roster and the text fields.
pub struct Act<'a> {
    pub slug: &'a str,
    pub id: &'a str,
    pub user: i64,
    pub reason: &'a str,
    pub reviewer: &'a str,
    pub at: i64,
}

impl Act<'_> {
    /// Save a release (`Some`: the time it counts) or an undo (`None`) and its
    /// audit entry. All or nothing: neither is kept without the other.
    fn save(&self, conn: &Connection, counted: Option<&[(i64, i64)]>) -> rusqlite::Result<()> {
        let (word, action) = match counted {
            Some(_) => ("release", Action::Released),
            None => ("undo", Action::ReleaseUndone),
        };
        let counted = counted.unwrap_or_default();
        let secs = intervals::total(counted);
        let tx = conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO hold_releases (program, submission_id, user_id, verified_secs, reason,
                                        reviewer, at, action, intervals)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                self.slug,
                self.id,
                self.user,
                secs,
                self.reason,
                self.reviewer,
                self.at,
                word,
                json!(counted).to_string()
            ],
        )?;
        // The audit log outlives accounts and holds no free text, so it gets the
        // reason's hash: enough to show the stored reason was not changed.
        let detail = format!(
            "program={} verified={secs} reason_sha256={:x}",
            self.slug,
            Sha256::digest(self.reason.as_bytes())
        );
        crate::blue::audit_append(&tx, self.at, self.reviewer, action, self.id, &detail)?;
        tx.commit()
    }
}

/// Release the holds on a submission for one program. Returns the receipt's
/// verified seconds there.
pub fn release(conn: &Connection, act: &Act) -> Result<i64, (StatusCode, String)> {
    let conflict = |msg: &str| Err((StatusCode::CONFLICT, msg.to_string()));
    let (claimed, review, kept): (i64, String, Option<String>) = conn
        .query_row(
            "SELECT claimed_secs, review, held_intervals FROM submissions WHERE id = ?1",
            params![act.id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(internal)?;
    let stored: Value = serde_json::from_str(&review).unwrap_or_default();
    if !db::review_held(&stored) {
        return conflict("that receipt is not held");
    }
    if !can_release(&stored) {
        return conflict(
            "this hold can't be released: the log or a clock failed a check, or another account has the same log",
        );
    }
    let releases = Releases::load(conn, act.slug, act.user).map_err(internal)?;
    if releases.of(act.id).is_some() {
        return conflict("your program already released this hold");
    }
    let Some(kept) = kept.and_then(|t| serde_json::from_str::<Stretches>(&t).ok()) else {
        return conflict(
            "this receipt was sent before holds could be released: ask for it to be submitted again",
        );
    };
    let supported = stored["review"]["recomputed_secs"].as_i64().unwrap_or(0);
    let cap = claimed.min(supported);
    // Time this receipt already has approved is its own: it gets that first,
    // so the release covers all the approval does.
    let own = intervals::trim_to(&releases.reserved(|r| r.submission == act.id), cap);
    // The same rules as a receipt with no holds: time another receipt (or
    // another release here) has is not counted twice, and never more than was
    // claimed.
    let mut others = counted_everywhere(conn, act.user).map_err(internal)?;
    others.extend(releases.reserved(|r| r.submission != act.id));
    others.extend(own.iter().copied());
    let mut counted = intervals::trim_to(
        &intervals::subtract(&intervals::merge(kept), &intervals::merge(others)),
        cap - intervals::total(&own),
    );
    counted.extend(own);
    let counted = intervals::merge(counted);
    act.save(conn, Some(&counted)).map_err(internal)?;
    Ok(intervals::total(&counted))
}

/// Undo this program's release: the receipt is held there again.
pub fn undo(conn: &Connection, act: &Act) -> Result<(), (StatusCode, String)> {
    let releases = Releases::load(conn, act.slug, act.user).map_err(internal)?;
    if releases.of(act.id).is_none() {
        return Err((
            StatusCode::CONFLICT,
            "your program has no release to undo on that receipt".into(),
        ));
    }
    act.save(conn, None).map_err(internal)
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

        async fn act(&self, slug: &str, key: &str, id: &str, what: &str) -> (StatusCode, Value) {
            self.call(
                "POST",
                &format!("/api/programs/{slug}/submissions/{id}/{what}"),
                key,
                json!({"reason": REASON, "reviewer": "Mara"}),
            )
            .await
        }

        /// One receipt's row in a program's review list.
        async fn row(&self, slug: &str, key: &str, id: &str) -> Value {
            let uri = format!("/api/programs/{slug}/submissions");
            let (_, v) = self.call("GET", &uri, key, json!(null)).await;
            let rows = v["submissions"].as_array().unwrap();
            rows.iter().find(|s| s["id"] == id).unwrap().clone()
        }

        /// Ada's verified seconds in a program's totals for this week.
        async fn week(&self, slug: &str, key: &str) -> i64 {
            let uri = format!("/api/programs/{slug}/totals");
            let (_, v) = self.call("GET", &uri, key, json!(null)).await;
            v["crews"][0]["verified_secs"].as_i64().unwrap()
        }

        /// A second program with ada on its roster. Returns its key.
        async fn second_program(&self) -> String {
            let key = {
                let c = db::lock(&self.conn);
                admin(&c, &["create", "second", "Second"]);
                new_key(&c, "second")
            };
            self.enrol("second", &key).await;
            key
        }

        async fn enrol(&self, slug: &str, key: &str) {
            let base = format!("/api/programs/{slug}/crews");
            let (_, crew) = self
                .call("POST", &base, key, json!({"name": "Owls", "team": "Moon"}))
                .await;
            let uri = format!("{base}/{}/members/ada", crew["id"]);
            let (code, v) = self
                .call("PUT", &uri, key, json!({"project": "robot"}))
                .await;
            assert_eq!(code, StatusCode::OK, "{v}");
        }

        async fn verified(&self) -> i64 {
            let (_, v) = self.call("GET", "/api/users/ada", "", json!(null)).await;
            v["verified_secs"].as_i64().unwrap()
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
                session: None,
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

    /// How many entries of a log `submit_part` sends.
    const PART: usize = 16;

    /// About half an hour of varied edits at a person's uneven pace.
    fn hand_log() -> Vec<Entry> {
        let mut log = even_log(now() - 3_600);
        let events: Vec<Event> = log.drain(..).map(|e| e.event).collect();
        for (i, mut e) in events.into_iter().enumerate() {
            let i = i as i64;
            e.ts += (i * i * 7 + 3 * i) % 47;
            if let Some(d) = &mut e.diff {
                d.added += 20 + (i * 11 % 17) as u32;
            }
            log.push(Entry::next(log.last(), e));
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
        r.enrol("afterglow", &r.key).await;
        r
    }

    #[tokio::test]
    async fn a_release_counts_only_in_the_program_that_made_it() {
        let r = rig().await;
        let second = r.second_program().await;
        let (id, reply) = r.submit(&r.ada, &even_log(now() - 3_600)).await;
        assert_eq!(reply["held"], true, "{reply}");
        let stored = |r: &Rig| {
            let s = db::submission(&db::lock(&r.conn), &id).unwrap().unwrap();
            (s.receipt, s.review, s.verified_secs)
        };
        let before = stored(&r);
        let public = format!("/api/submissions/{id}");
        let (_, public_before) = r.call("GET", &public, "", json!(null)).await;
        let page_uri = format!("/s/{id}");
        let (_, _, page_before) = r.send("GET", &page_uri, &[], String::new()).await;

        let (code, v) = r.release(&r.key, &id, "Mara").await;
        assert_eq!(code, StatusCode::CREATED, "{v}");
        let secs = v["verified_secs"].as_i64().unwrap();
        assert!(secs > 0);
        assert_eq!(secs, reply["witnessed_secs"], "what a clean receipt gets");

        // Here it counts, and approving defaults to it.
        let row = r.row("afterglow", &r.key, &id).await;
        assert_eq!(
            (&row["held"], &row["verified_secs"]),
            (&json!(false), &json!(secs))
        );
        assert_eq!(row["release"]["reason"], REASON);
        assert_eq!(
            row["flags"], reply["review"]["flags"],
            "the hold still shows"
        );
        assert_eq!(r.week("afterglow", &r.key).await, secs);
        let approve = json!({"decision": "approve", "note": "ok", "reviewer": "Mara"});
        let uri = format!("/api/programs/afterglow/submissions/{id}/review");
        let (_, v) = r.call("POST", &uri, &r.key, approve.clone()).await;
        assert_eq!(v["approved_secs"], secs, "{v}");

        // The other program sees a held receipt, and nothing about the release.
        let row = r.row("second", &second, &id).await;
        assert_eq!(
            (&row["held"], &row["verified_secs"]),
            (&json!(true), &json!(0))
        );
        assert_eq!(
            (&row["release"], &row["released_at"]),
            (&Value::Null, &Value::Null)
        );
        assert_eq!(r.week("second", &second).await, 0);
        let uri = format!("/api/programs/second/submissions/{id}/review");
        let (code, _) = r.call("POST", &uri, &second, approve).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "nothing verified to approve");
        let (code, _) = r.act("second", &second, &id, "release/undo").await;
        assert_eq!(code, StatusCode::CONFLICT, "not theirs to undo");

        // Neither do the profile, the public page or the stored receipt.
        assert_eq!(r.verified().await, 0);
        assert_eq!(stored(&r), before);
        let (_, public_after) = r.call("GET", &public, "", json!(null)).await;
        assert_eq!(public_after, public_before);
        let (_, _, page_after) = r.send("GET", &page_uri, &[], String::new()).await;
        assert_eq!(page_after, page_before);

        // The owner's export says it happened, without the written reason.
        let (_, export) = r.call("GET", "/api/me/export", &r.ada, json!(null)).await;
        assert_eq!(export["hold_releases"][0]["action"], "release");
        assert!(!export.to_string().contains(REASON));

        // The other program can make its own release.
        let (code, v) = r.act("second", &second, &id, "release").await;
        assert_eq!(code, StatusCode::CREATED, "{v}");
        assert_eq!(v["verified_secs"], secs);
        let (code, _) = r.release(&r.key, &id, "Mara").await;
        assert_eq!(code, StatusCode::CONFLICT, "once per program");
    }

    #[tokio::test]
    async fn a_release_can_be_undone_and_both_are_logged() {
        let r = rig().await;
        let second = r.second_program().await;
        let (id, _) = r.submit(&r.ada, &even_log(now() - 3_600)).await;
        let (code, _) = r.act("afterglow", &r.key, &id, "release/undo").await;
        assert_eq!(code, StatusCode::CONFLICT, "nothing to undo yet");
        r.release(&r.key, &id, "Mara").await;
        r.act("second", &second, &id, "release").await;
        let secs = r.week("second", &second).await;

        // The same people may undo as may release.
        let uri = format!("/api/programs/afterglow/submissions/{id}/release/undo");
        for (who, reviewer, reason, want) in [
            ("", "Mara", "x", StatusCode::UNAUTHORIZED),
            (r.ada.as_str(), "Mara", "x", StatusCode::UNAUTHORIZED),
            (second.as_str(), "Mara", "x", StatusCode::FORBIDDEN),
            (r.key.as_str(), "ada", "x", StatusCode::FORBIDDEN),
            (r.key.as_str(), "Mara", " ", StatusCode::BAD_REQUEST),
        ] {
            let body = json!({"reason": reason, "reviewer": reviewer});
            let (code, v) = r.call("POST", &uri, who, body).await;
            assert_eq!(code, want, "{v}");
        }
        assert_eq!(r.releases(), 2);

        let (code, v) = r.act("afterglow", &r.key, &id, "release/undo").await;
        assert_eq!(code, StatusCode::CREATED, "{v}");
        assert_eq!(
            (&v["action"], &v["verified_secs"]),
            (&json!("undo"), &json!(0))
        );
        let row = r.row("afterglow", &r.key, &id).await;
        assert_eq!(
            (&row["held"], &row["can_release"]),
            (&json!(true), &json!(true))
        );
        assert_eq!(row["release"]["action"], "undo");
        assert_eq!(r.week("afterglow", &r.key).await, 0);
        assert_eq!(
            r.week("second", &second).await,
            secs,
            "its own release stays"
        );
        let (code, _) = r.act("afterglow", &r.key, &id, "release/undo").await;
        assert_eq!(code, StatusCode::CONFLICT);
        // It can be released again.
        let (_, v) = r.release(&r.key, &id, "Mara").await;
        assert_eq!(v["verified_secs"], secs);

        // Every step has a row and a chained entry with the reason's hash.
        assert_eq!(r.releases(), 4);
        let log = crate::blue::audit_all(&db::lock(&r.conn), None).unwrap();
        assert_eq!(ember_core::audit::verify(&log), Ok(()));
        let hash = format!("{:x}", Sha256::digest(REASON.as_bytes()));
        let mine: Vec<Action> = log
            .iter()
            .filter(|e| e.detail.starts_with("program=afterglow "))
            .inspect(|e| {
                assert_eq!(
                    (e.actor.as_str(), e.subject.as_str()),
                    ("Mara", id.as_str())
                );
                assert!(e.detail.contains(&hash) && !e.detail.contains(REASON));
            })
            .map(|e| e.action)
            .collect();
        assert_eq!(
            mine,
            [Action::Released, Action::ReleaseUndone, Action::Released]
        );
    }

    #[tokio::test]
    async fn a_receipt_sent_after_a_release_does_not_count_its_time_again() {
        let r = rig().await;
        let log = hand_log();
        let held = r.submit_held(&log).await;
        let (_, v) = r.release(&r.key, &held, "Mara").await;
        let secs = v["verified_secs"].as_i64().unwrap();
        let (clean, own) = r.submit_part(&log).await;
        let clean = clean.as_str();
        assert_eq!(r.row("afterglow", &r.key, clean).await["verified_secs"], 0);
        assert_eq!(r.week("afterglow", &r.key).await, secs, "each hour once");
        // Once the release is undone, the later receipt has its time back.
        r.act("afterglow", &r.key, &held, "release/undo").await;
        assert_eq!(
            r.row("afterglow", &r.key, clean).await["verified_secs"],
            own
        );
        assert_eq!(r.week("afterglow", &r.key).await, own);
    }

    impl Rig {
        /// Sync and submit a whole hand-paced log with a commit far smaller
        /// than its edits, which is held for that alone. Its first part is
        /// synced on the way, as a real computer would.
        async fn submit_held(&self, log: &[Entry]) -> String {
            for log in [&log[..PART], log] {
                let body = json!({"ledger_entries": log.len(), "ledger_head": log.last().unwrap().hash, "days": []});
                let (code, v) = self.call("POST", "/api/sync", &self.ada, body).await;
                assert_eq!(code, StatusCode::OK, "{v}");
            }
            self.submit_held_again(log).await
        }

        async fn submit_held_again(&self, log: &[Entry]) -> String {
            let tiny = receipt::Commit {
                hash: "abc123".into(),
                time: log.last().unwrap().event.ts,
                subject: "small".into(),
                stat: Some(receipt::CommitStat {
                    added: 1,
                    removed: 0,
                    files: 1,
                }),
            };
            let r = receipt::build(log, "robot", now() - 7_200, now(), vec![tiny]);
            let (code, v) = self
                .call("POST", "/api/submissions", &self.ada, json!(r))
                .await;
            assert_eq!(code, StatusCode::CREATED, "{v}");
            let flags = v["review"]["flags"].as_array().unwrap();
            assert_eq!(flags.len(), 1, "{v}");
            assert!(holds::releasable(flags[0].as_str().unwrap()), "{v}");
            v["id"].as_str().unwrap().to_string()
        }

        /// The first part of the same log with no commit, which has no holds.
        /// Returns its id and what it verifies on its own.
        async fn submit_part(&self, log: &[Entry]) -> (String, i64) {
            let before = self.verified().await;
            let part = receipt::build(&log[..PART], "robot", now() - 7_200, now(), vec![]);
            let (code, v) = self
                .call("POST", "/api/submissions", &self.ada, json!(part))
                .await;
            assert_eq!(code, StatusCode::CREATED, "{v}");
            assert_eq!(v["held"], false, "{v}");
            let own = self.verified().await - before;
            assert!(own > 0, "it counts on the profile");
            (v["id"].as_str().unwrap().to_string(), own)
        }

        /// Approve (with the default time) or reject, in `afterglow`.
        async fn decide(&self, id: &str, decision: &str) -> (StatusCode, Value) {
            let body = json!({"decision": decision, "note": "ok", "reviewer": "Mara"});
            let uri = format!("/api/programs/afterglow/submissions/{id}/review");
            self.call("POST", &uri, &self.key, body).await
        }
    }

    #[tokio::test]
    async fn approved_time_stays_reserved_after_its_release_is_undone() {
        let r = rig().await;
        let log = hand_log();
        let held = r.submit_held(&log).await;
        let (_, v) = r.release(&r.key, &held, "Mara").await;
        let secs = v["verified_secs"].as_i64().unwrap();
        let (code, v) = r.decide(&held, "approve").await;
        assert_eq!(
            (code, &v["approved_secs"]),
            (StatusCode::CREATED, &json!(secs))
        );
        r.act("afterglow", &r.key, &held, "release/undo").await;
        assert_eq!(r.row("afterglow", &r.key, &held).await["verified_secs"], 0);

        // The same time on a clean receipt has nothing left to approve.
        let (clean, own) = r.submit_part(&log).await;
        assert_eq!(r.row("afterglow", &r.key, &clean).await["verified_secs"], 0);
        let (code, v) = r.decide(&clean, "approve").await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{v}");
        // Nor on another held receipt that is released.
        let twin = r.submit_held_again(&log).await;
        let (_, v) = r.release(&r.key, &twin, "Mara").await;
        assert_eq!(v["verified_secs"], 0, "{v}");
        r.act("afterglow", &r.key, &twin, "release/undo").await;

        // Released again, the first receipt covers its whole approval, so the
        // clean one still has nothing.
        let (_, v) = r.release(&r.key, &held, "Mara").await;
        assert_eq!(v["verified_secs"], secs);
        assert_eq!(r.row("afterglow", &r.key, &clean).await["verified_secs"], 0);
        r.act("afterglow", &r.key, &held, "release/undo").await;

        // Rejecting the first gives the time back.
        let (code, _) = r.decide(&held, "reject").await;
        assert_eq!(code, StatusCode::CREATED);
        let (code, v) = r.decide(&clean, "approve").await;
        assert_eq!(
            (code, &v["approved_secs"]),
            (StatusCode::CREATED, &json!(own))
        );
        // A new release now gets only what the clean receipt doesn't have.
        let (_, v) = r.release(&r.key, &held, "Mara").await;
        assert_eq!(v["verified_secs"], secs - own);
        let (_, v) = r.decide(&held, "approve").await;
        assert_eq!(v["approved_secs"], secs - own);
        assert_eq!(
            r.row("afterglow", &r.key, &clean).await["verified_secs"],
            own
        );
    }

    #[tokio::test]
    async fn approved_time_stays_reserved_when_the_log_turns_out_to_be_a_copy() {
        let r = rig().await;
        let log = hand_log();
        let held = r.submit_held(&log).await;
        r.release(&r.key, &held, "Mara").await;
        r.decide(&held, "approve").await;
        db::flag_submission(&db::lock(&r.conn), &held, "this looks copied").unwrap();
        let (clean, own) = r.submit_part(&log).await;
        assert_eq!(r.row("afterglow", &r.key, &clean).await["verified_secs"], 0);
        r.decide(&held, "reject").await;
        assert_eq!(
            r.row("afterglow", &r.key, &clean).await["verified_secs"],
            own
        );
    }

    #[tokio::test]
    async fn hours_approved_on_a_held_receipt_are_reserved_without_a_release() {
        let r = rig().await;
        let log = hand_log();
        let first = r.submit_held(&log).await;
        let approve = |id: &str, secs: i64| {
            let uri = format!("/api/programs/afterglow/submissions/{id}/review");
            let body = json!({"decision": "approve", "approved_secs": secs, "note": "ok",
                              "reviewer": "Mara", "override_reason": "watched it"});
            (uri, body)
        };
        // Approved for all of its time: nothing is left for either kind.
        let (uri, body) = approve(&first, 3_600);
        let (code, v) = r.call("POST", &uri, &r.key, body).await;
        assert_eq!(code, StatusCode::CREATED, "{v}");
        let twin = r.submit_held_again(&log).await;
        let (_, v) = r.release(&r.key, &twin, "Mara").await;
        assert_eq!(v["verified_secs"], 0, "{v}");
        let (code, _) = r.decide(&twin, "approve").await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
        r.act("afterglow", &r.key, &twin, "release/undo").await;
        let (clean, own) = r.submit_part(&log).await;
        assert_eq!(r.row("afterglow", &r.key, &clean).await["verified_secs"], 0);

        // Approved for less, it keeps time the clean receipt doesn't have, and
        // another held one gets only what neither has.
        let (uri, body) = approve(&first, 300);
        r.call("POST", &uri, &r.key, body).await;
        assert_eq!(
            r.row("afterglow", &r.key, &clean).await["verified_secs"],
            own
        );
        let (_, v) = r.release(&r.key, &twin, "Mara").await;
        let rest = v["verified_secs"].as_i64().unwrap();
        assert!(rest > 0, "{v}");
        r.act("afterglow", &r.key, &twin, "release/undo").await;
        // Its own release starts from what it has approved.
        let (_, v) = r.release(&r.key, &first, "Mara").await;
        assert_eq!(v["verified_secs"], rest + 300);

        // Rejected, it holds nothing back.
        r.act("afterglow", &r.key, &first, "release/undo").await;
        r.decide(&first, "reject").await;
        let (_, v) = r.release(&r.key, &twin, "Mara").await;
        assert_eq!(v["verified_secs"], rest + 300);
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
        assert_eq!(r.week("afterglow", &r.key).await, secs);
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
        assert!(r.week("afterglow", &r.key).await > 0);
        db::flag_submission(&db::lock(&r.conn), &own, "this looks copied").unwrap();
        assert_eq!(r.week("afterglow", &r.key).await, 0);
        let row = r.row("afterglow", &r.key, &own).await;
        assert_eq!(
            (&row["held"], &row["verified_secs"]),
            (&json!(true), &json!(0))
        );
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
            .send(
                "GET",
                &format!("/p/afterglow/review/{id}"),
                &signed_in[1..],
                String::new(),
            )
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
        let (code, headers, page) = r.send("POST", &uri, &signed_in, body).await;
        assert_eq!(code, StatusCode::SEE_OTHER, "{page}");
        let to = headers["location"].to_str().unwrap();
        let (_, _, page) = r.send("GET", to, &signed_in[1..], String::new()).await;
        assert!(page.contains("Released the hold for ada."), "{page}");
        assert!(page.contains("by Mara: &lt;b&gt;long day&lt;/b&gt;"));
        assert!(page.contains("1 released"));
        assert!(!page.contains("Release hold</button>"));
        assert!(page.contains("1 hold, released by a reviewer of this program on"));

        // Approved, it can still be undone, and the page says the hours stay.
        let body = format!("csrf={csrf}&decision=approve&note=ok");
        let review = format!("/p/afterglow/review/{id}");
        let (code, headers, page) = r.send("POST", &review, &signed_in, body).await;
        assert_eq!(code, StatusCode::SEE_OTHER, "{page}");
        let to = headers["location"].to_str().unwrap();
        let (_, _, page) = r.send("GET", to, &signed_in[1..], String::new()).await;
        assert!(page.contains("Approved"), "{page}");
        let (_, _, page) = r.send("GET", &review, &signed_in[1..], String::new()).await;
        assert!(page.contains("Undo release</button>"), "{page}");
        let undo = format!("{uri}/undo");
        let (code, _, _) = r.send("POST", &undo, &signed_in, "reason=x".into()).await;
        assert_eq!(code, StatusCode::FORBIDDEN, "no token");
        let body = format!("csrf={csrf}&reason=wrong+receipt");
        let (code, headers, page) = r.send("POST", &undo, &signed_in, body).await;
        assert_eq!(code, StatusCode::SEE_OTHER, "{page}");
        let to = headers["location"].to_str().unwrap();
        let (_, _, page) = r.send("GET", to, &signed_in[1..], String::new()).await;
        assert!(page.contains("Undid the release for ada."), "{page}");
        assert!(page.contains("is still approved"));
        assert!(page.contains("Release undone on") && page.contains("by Mara: wrong receipt"));
        assert!(page.contains("Release hold</button>") && page.contains("Reject</button>"));
    }

    #[tokio::test]
    async fn a_held_receipt_approved_with_a_reason_gets_its_own_paste_text() {
        let r = rig().await;
        let (id, _) = r.submit(&r.ada, &even_log(now() - 3_600)).await;
        let public = format!("/api/submissions/{id}");
        let (_, v) = r.call("GET", &public, "", json!(null)).await;
        assert_eq!(v["justification"], Value::Null, "held");
        assert_eq!(
            r.row("afterglow", &r.key, &id).await["justification"],
            Value::Null
        );

        let uri = format!("/api/programs/afterglow/submissions/{id}/review");
        let body = json!({"decision": "approve", "approved_secs": 1_800, "note": "ok",
                          "reviewer": "Mara", "override_reason": "watched the whole recording"});
        let (code, v) = r.call("POST", &uri, &r.key, body).await;
        assert_eq!(code, StatusCode::CREATED, "{v}");
        let text = v["justification"].as_str().unwrap().to_string();
        for part in [
            "Alternate tracking method: Ember",
            "held by Ember, 1 hold not released:\n- ",
            "0.50 h, although Ember held it.\nReason: watched the whole recording\n",
            "Verified: 0.00 h.",
        ] {
            assert!(text.contains(part), "{part:?} not in {text}");
        }
        let row = r.row("afterglow", &r.key, &id).await;
        assert_eq!(row["justification"], json!(text));

        // Nothing of it, or of the reason, is public.
        let (_, v) = r.call("GET", &public, "", json!(null)).await;
        assert_eq!(v["justification"], Value::Null);
        let (_, _, page) = r.send("GET", &format!("/s/{id}"), &[], String::new()).await;
        assert!(!page.contains("watched the whole recording"));
        // Another program gets no text from this one's approval.
        let second = r.second_program().await;
        assert_eq!(
            r.row("second", &second, &id).await["justification"],
            Value::Null
        );
        // A rejection takes it away again.
        r.decide(&id, "reject").await;
        assert_eq!(
            r.row("afterglow", &r.key, &id).await["justification"],
            Value::Null
        );
    }

    #[tokio::test]
    async fn the_approved_list_shows_each_project_beside_its_receipts() {
        let r = rig().await;
        let (id, reply) = r.submit(&r.ada, &hand_log()).await;
        assert_eq!(reply["held"], false, "{reply}");
        let (_, v) = r
            .call("GET", &format!("/api/submissions/{id}"), "", json!(null))
            .await;
        let secs = v["verified_secs"].as_i64().unwrap();
        let text = v["justification"].as_str().unwrap();
        assert!(text.ends_with(&format!("Receipt id: {id}")), "{text}");
        r.decide(&id, "approve").await;

        let copy = r#"[{"code_url":"https://github.com/Ada/Robot.git","hours":3,"ysws":"Terra"}]"#;
        let list =
            |r: &Rig| crate::approved::list(&db::lock(&r.conn), "https://e.test", Some(copy));
        let got = list(&r).unwrap();
        assert!(got.csv.contains("\"no code link\""), "{}", got.csv);

        let (code, v) = r
            .call(
                "PUT",
                "/api/projects/robot",
                &r.ada,
                json!({"repo_url": "https://github.com/ada/robot"}),
            )
            .await;
        assert!(code.is_success(), "{v}");
        let got = list(&r).unwrap();
        let hours = format!("{:.2}", secs as f64 / 3_600.0);
        let row = format!(
            "\"afterglow\",\"ada\",\"robot\",\"{hours}\",\"{hours}\",\"1 clean\",\
             \"https://e.test/s/{id}\",\"https://github.com/ada/robot\",\"yes\",\"Terra\",\"3\",\"\""
        );
        assert!(got.csv.contains(&row), "{row}\n{}", got.csv);
        assert!(
            got.summary.starts_with("1 approved projects"),
            "{}",
            got.summary
        );

        // A private project is not in the list at all.
        let (code, v) = r
            .call(
                "PUT",
                "/api/projects/robot/visibility",
                &r.ada,
                json!({"private": true}),
            )
            .await;
        assert!(code.is_success(), "{v}");
        let got = list(&r).unwrap();
        assert_eq!(got.csv.lines().count(), 1, "{}", got.csv);
        assert!(
            got.summary.contains("Left out: 1 private"),
            "{}",
            got.summary
        );
    }
}
