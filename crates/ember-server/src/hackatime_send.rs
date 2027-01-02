// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Sending a person's Ember hours to their own Hackatime, for programs that
//! read only Hackatime.
//!
//! The person's computer does the sending, with the Hackatime key it already
//! has. That key never comes here. This side decides what may be sent, because
//! only it has the credited time of all the person's computers, and it writes
//! every stretch down before it is sent:
//!
//! - only projects the person chose, and no private ones;
//! - only time from after they chose them, on days that are over;
//! - per project and day, never more than Ember credited;
//! - never the same minute twice, also after the time was moved to another
//!   project or this was turned off and on;
//! - nothing from a receipt that is held right now;
//! - when credited time shrinks after it was sent, as much less later on.
//!
//! The computer leaves out what Hackatime already has, and says which part it
//! kept. Hackatime can't delete single heartbeats, so nothing sent can be
//! taken back from here.
//!
//! Off for the whole server unless `EMBER_HACKATIME_SEND=on`, because
//! Hackatime's team wants to be asked before a new tool sends real time.

use std::collections::{BTreeMap, HashMap};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use ember_core::pushed::MIN_PUSHED;
use ember_core::{encode, intervals, BlockKind};
use rusqlite::{params, Connection};
use serde_json::{json, Value};

use crate::api::{bearer, err, internal, now, writer, ApiResult, AppState};
use crate::db;
use crate::hackatime::{minus, once, Iv};

const DAY: i64 = 86_400;
/// A day may be sent this long after it ended, so late syncs and moved time
/// have settled.
const SETTLE: i64 = 6 * 3_600;
/// How far back time may still be sent, for a computer that was offline.
const REACH_DAYS: i64 = 14;
/// Stretches in one answer. The rest comes with the next one.
const MAX_STRETCHES: usize = 500;
const MAX_CHOSEN: i64 = 100;
const ON_SETTING: &str = "hackatime_send_on";

pub const SCHEMA: &str = "
    -- The projects a person sends to Hackatime, and since when.
    CREATE TABLE IF NOT EXISTS hackatime_send (
        user_id INTEGER NOT NULL REFERENCES users(id),
        project TEXT    NOT NULL,
        since   INTEGER NOT NULL,
        PRIMARY KEY (user_id, project)
    );
    -- Every stretch dealt with, once: 'claimed' (a computer is sending it),
    -- 'sent', 'left' (Hackatime already had something then) or 'paid' (never
    -- sent, because an earlier day turned out to have too much there). They
    -- never overlap. `day` is the person's day when it was written, in days
    -- since 1970. Kept until the account is deleted, like the daily totals: a
    -- total can shrink at any time.
    CREATE TABLE IF NOT EXISTS hackatime_sent (
        user_id  INTEGER NOT NULL REFERENCES users(id),
        start_ts INTEGER NOT NULL,
        end_ts   INTEGER NOT NULL,
        project  TEXT    NOT NULL,
        state    TEXT    NOT NULL,
        day      INTEGER NOT NULL,
        PRIMARY KEY (user_id, start_ts)
    );";

/// From `EMBER_HACKATIME_SEND`: `on`, or unset for off.
pub fn configure(conn: &Connection, setting: Option<&str>) -> Result<bool, String> {
    let on = match setting.map(str::to_ascii_lowercase).as_deref() {
        None | Some("off") => false,
        Some("on") => true,
        Some(_) => return Err("EMBER_HACKATIME_SEND must be `on` or `off`".into()),
    };
    db::set_setting(conn, ON_SETTING, if on { "1" } else { "0" }).map_err(|e| e.to_string())?;
    Ok(on)
}

fn is_on(conn: &Connection) -> rusqlite::Result<bool> {
    Ok(db::setting(conn, ON_SETTING)?.as_deref() == Some("1"))
}

/// The projects to send now, with the time each was chosen.
fn chosen(conn: &Connection, user: i64) -> rusqlite::Result<BTreeMap<String, i64>> {
    conn.prepare(
        "SELECT project, since FROM hackatime_send s WHERE user_id = ?1 AND NOT EXISTS
           (SELECT 1 FROM private_projects p WHERE p.user_id = ?1 AND p.project = s.project)",
    )?
    .query_map(params![user], |r| Ok((r.get(0)?, r.get(1)?)))?
    .collect()
}

/// What a person's credited time looks like right now.
struct Credited {
    /// The person's UTC offset, in seconds.
    offset: i64,
    chosen: BTreeMap<String, i64>,
    /// Credited stretches per chosen project, merged.
    blocks: BTreeMap<String, Vec<Iv>>,
    /// The clock time of held receipts, merged.
    held: Vec<Iv>,
}

impl Credited {
    fn load(conn: &Connection, user: i64, now: i64) -> rusqlite::Result<Credited> {
        let offset = i64::from(db::user_offset(conn, user)?) * 60;
        // The person's day `SETTLE` ago is the first one not over long enough.
        let end = (now - SETTLE + offset).div_euclid(DAY) * DAY - offset;
        let window = (end - REACH_DAYS * DAY, end);
        let chosen = chosen(conn, user)?;
        let mut blocks: BTreeMap<String, Vec<Iv>> = BTreeMap::new();
        let mut stmt = conn.prepare(
            "SELECT project, start_ts, end_ts, kind FROM blocks
             WHERE user_id = ?1 AND start_ts < ?3 AND end_ts > ?2",
        )?;
        let mut rows = stmt.query(params![user, window.0, window.1])?;
        while let Some(r) = rows.next()? {
            let (project, kind): (String, String) = (r.get(0)?, r.get(3)?);
            if kind != BlockKind::Agent.as_str() && chosen.contains_key(&project) {
                let iv = (window.0.max(r.get(1)?), window.1.min(r.get(2)?));
                blocks.entry(project).or_default().push(iv);
            }
        }
        for list in blocks.values_mut() {
            *list = intervals::merge(std::mem::take(list));
        }
        let held = intervals::merge(db::held_intervals(conn, user, window.0, window.1)?);
        Ok(Credited {
            offset,
            chosen,
            blocks,
            held,
        })
    }

    fn day_of(&self, ts: i64) -> i64 {
        (ts + self.offset).div_euclid(DAY)
    }

    /// Cut a stretch at the person's midnights.
    fn by_day(&self, (mut s, e): Iv) -> Vec<(i64, Iv)> {
        let mut out = Vec::new();
        while s < e {
            let day = self.day_of(s);
            let cut = e.min((day + 1) * DAY - self.offset);
            out.push((day, (s, cut)));
            s = cut;
        }
        out
    }
}

/// A stretch with its project.
type Stretch = (String, Iv);

/// A row of `hackatime_sent`.
struct Row {
    stretch: Stretch,
    state: String,
    day: i64,
}

fn ledger(conn: &Connection, user: i64) -> rusqlite::Result<Vec<Row>> {
    conn.prepare(
        "SELECT project, start_ts, end_ts, state, day FROM hackatime_sent
         WHERE user_id = ?1 ORDER BY start_ts",
    )?
    .query_map(params![user], |r| {
        Ok(Row {
            stretch: (r.get(0)?, (r.get(1)?, r.get(2)?)),
            state: r.get(3)?,
            day: r.get(4)?,
        })
    })?
    .collect()
}

/// Seconds per project and day.
type PerDay = BTreeMap<(String, i64), i64>;

/// What may still be sent, and what never will be because it pays for time
/// that Hackatime has too much of. Both oldest first.
struct Open {
    send: Vec<Stretch>,
    pay: Vec<Stretch>,
}

fn sendable(conn: &Connection, user: i64, c: &Credited) -> rusqlite::Result<Open> {
    let credited: HashMap<(String, String), i64> = conn
        .prepare("SELECT project, date, credited_secs FROM days WHERE user_id = ?1")?
        .query_map(params![user], |r| Ok(((r.get(0)?, r.get(1)?), r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let credit = |(project, day): &(String, i64)| {
        let key = (project.clone(), ember_core::utc_date(day * DAY));
        credited.get(&key).copied().unwrap_or(0)
    };

    let mut taken: Vec<Iv> = c.held.clone();
    // The part of each day's credit that is used up: by the person's days as
    // they are now, and as they were when it was written down.
    let (mut used, mut used_then) = (PerDay::new(), PerDay::new());
    let mut paid: HashMap<String, i64> = HashMap::new();
    for row in ledger(conn, user)? {
        let (project, iv) = row.stretch;
        taken.push(iv);
        if row.state == "left" {
            continue;
        }
        for (day, (s, e)) in c.by_day(iv) {
            *used.entry((project.clone(), day)).or_default() += e - s;
        }
        *used_then.entry((project.clone(), row.day)).or_default() += iv.1 - iv.0;
        if row.state == "paid" {
            *paid.entry(project).or_default() += iv.1 - iv.0;
        }
    }
    // Credited time can shrink after it was sent. Hackatime keeps it, so that
    // much of the project's next time stays here. All days count, however long
    // ago. In another time zone old stretches fall on other days than their
    // totals do, which looks like too much was sent, so the smaller of the two
    // counts. `most` below holds in any case.
    let over = |used: &PerDay| {
        let mut out: HashMap<String, i64> = HashMap::new();
        for (key, secs) in used {
            *out.entry(key.0.clone()).or_default() += (secs - credit(key)).max(0);
        }
        out
    };
    let then = over(&used_then);
    let mut owed = over(&used);
    for (project, secs) in &mut owed {
        let least = (*secs).min(then.get(project).copied().unwrap_or(0));
        *secs = (least - paid.get(project).copied().unwrap_or(0)).max(0);
    }

    // A project never gets more in all than is credited in all.
    let mut most = paid;
    for ((project, _), secs) in &credited {
        *most.entry(project.clone()).or_default() += secs;
    }
    for ((project, _), secs) in &used {
        *most.entry(project.clone()).or_default() -= secs;
    }

    let mut all = Vec::new();
    let mut blocks = PerDay::new();
    for (project, list) in &c.blocks {
        let since = c.chosen[project];
        for &iv in list {
            for (day, (s, e)) in c.by_day(iv) {
                *blocks.entry((project.clone(), day)).or_default() += e - s;
            }
            all.push((project.clone(), (iv.0.max(since), iv.1)));
        }
    }
    let mut free: BTreeMap<(i64, String), Vec<Iv>> = BTreeMap::new();
    for (project, iv) in minus(once(all), &intervals::merge(taken)) {
        for (day, part) in c.by_day(iv) {
            free.entry((day, project.clone())).or_default().push(part);
        }
    }

    let (mut send, mut pay) = (Vec::new(), Vec::new());
    for ((day, project), list) in free {
        let key = (project.clone(), day);
        // Blocks bridge short gaps nobody was credited for. As if all of those
        // were in the part that is left.
        let bridged = (blocks.get(&key).copied().unwrap_or(0) - credit(&key)).max(0);
        let room = (intervals::total(&list) - bridged)
            .min(credit(&key) - used.get(&key).copied().unwrap_or(0))
            .max(0);
        let owed = owed.entry(project.clone()).or_default();
        let due = room.min(*owed);
        *owed -= due;
        let most = most.entry(project.clone()).or_default();
        let fits = (room - due).min(*most).max(0);
        *most -= fits;
        let now = intervals::trim_to(&list, fits);
        let rest = intervals::subtract(&list, &now);
        let named = |iv| (project.clone(), iv);
        pay.extend(intervals::trim_to(&rest, due).into_iter().map(named));
        send.extend(
            now.into_iter()
                .filter(|(s, e)| e - s >= MIN_PUSHED)
                .map(named),
        );
    }
    send.sort_by_key(|(_, iv)| *iv);
    send.truncate(MAX_STRETCHES);
    Ok(Open { send, pay })
}

/// What a computer said it would send and hasn't said it did, as long as it is
/// still credited. Sending it twice is safe: the heartbeats are the same.
fn unconfirmed(conn: &Connection, user: i64, c: &Credited) -> rusqlite::Result<Vec<Stretch>> {
    let mut out = ledger(conn, user)?;
    out.retain(|row| {
        let (project, iv) = &row.stretch;
        row.state == "claimed"
            && c.chosen.get(project).is_some_and(|since| *since <= iv.0)
            && c.blocks
                .get(project)
                .is_some_and(|b| intervals::subtract(&[*iv], b).is_empty())
            && intervals::overlap(&[*iv], &c.held) == 0
    });
    Ok(out
        .into_iter()
        .map(|row| row.stretch)
        .take(MAX_STRETCHES)
        .collect())
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/hackatime/send", get(show).put(choose).delete(stop))
        .route("/api/hackatime/send/claim", post(claim))
        .route("/api/hackatime/send/done", post(done))
}

const NOT_HERE: &str = "this server doesn't send hours to Hackatime";

fn available(conn: &Connection) -> Result<(), (StatusCode, String)> {
    if is_on(conn).map_err(internal)? {
        Ok(())
    } else {
        Err(err(StatusCode::NOT_FOUND, NOT_HERE))
    }
}

fn list_json(list: &[Stretch]) -> Value {
    list.iter()
        .map(|(p, (s, e))| json!({"project": p, "start": s, "end": e}))
        .collect()
}

fn projects_json(conn: &Connection, user: i64) -> rusqlite::Result<Value> {
    let chosen: Vec<(String, bool)> = conn
        .prepare(
            "SELECT project, EXISTS (SELECT 1 FROM private_projects p
                 WHERE p.user_id = ?1 AND p.project = s.project)
             FROM hackatime_send s WHERE user_id = ?1 ORDER BY project",
        )?
        .query_map(params![user], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut sum = conn.prepare(
        "SELECT COALESCE(SUM(end_ts - start_ts), 0) FROM hackatime_sent
         WHERE user_id = ?1 AND project = ?2 AND state = 'sent'",
    )?;
    chosen
        .into_iter()
        .map(|(p, private)| {
            let secs: i64 = sum.query_row(params![user, p], |r| r.get(0))?;
            Ok(json!({"project": p, "private": private, "sent_secs": secs}))
        })
        .collect()
}

/// `GET /api/hackatime/send`: the chosen projects, and what may be sent now.
async fn show(State(s): State<AppState>, headers: HeaderMap) -> ApiResult {
    let token = bearer(&headers).ok_or(err(StatusCode::UNAUTHORIZED, "missing token"))?;
    let conn = db::lock(&s.conn);
    let (user, _) = writer(&conn, token)?;
    let on = is_on(&conn).map_err(internal)?;
    let list = if on {
        let c = Credited::load(&conn, user, now()).map_err(internal)?;
        sendable(&conn, user, &c).map_err(internal)?.send
    } else {
        Vec::new()
    };
    let projects = projects_json(&conn, user).map_err(internal)?;
    Ok(Json(json!({
        "available": on,
        "projects": projects,
        "stretches": list_json(&list),
    }))
    .into_response())
}

/// `PUT /api/hackatime/send`: send this project's hours from now on.
async fn choose(State(s): State<AppState>, headers: HeaderMap, body: Bytes) -> ApiResult {
    let token = bearer(&headers).ok_or(err(StatusCode::UNAUTHORIZED, "missing token"))?;
    let conn = db::lock(&s.conn);
    let (user, _) = writer(&conn, token)?;
    available(&conn)?;
    let sent: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let project = sent["project"].as_str().unwrap_or("");
    let known = conn
        .prepare("SELECT 1 FROM days WHERE user_id = ?1 AND project = ?2")
        .and_then(|mut q| q.exists(params![user, project]))
        .map_err(internal)?;
    if !known {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "Ember has no time for a project with that name",
        ));
    }
    if db::is_private(&conn, user, project).map_err(internal)? {
        return Err(err(
            StatusCode::CONFLICT,
            "that project is private: Hackatime would show its name",
        ));
    }
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM hackatime_send WHERE user_id = ?1",
            params![user],
            |r| r.get(0),
        )
        .map_err(internal)?;
    if count >= MAX_CHOSEN {
        return Err(err(StatusCode::CONFLICT, "too many projects chosen"));
    }
    conn.execute(
        "INSERT OR IGNORE INTO hackatime_send (user_id, project, since) VALUES (?1, ?2, ?3)",
        params![user, project, now()],
    )
    .map_err(internal)?;
    let projects = projects_json(&conn, user).map_err(internal)?;
    Ok(Json(json!({ "projects": projects })).into_response())
}

/// `DELETE /api/hackatime/send`: stop one project, or all without a body. The
/// list of what was sent stays, so nothing is ever sent twice.
async fn stop(State(s): State<AppState>, headers: HeaderMap, body: Bytes) -> ApiResult {
    let token = bearer(&headers).ok_or(err(StatusCode::UNAUTHORIZED, "missing token"))?;
    let conn = db::lock(&s.conn);
    let (user, _) = writer(&conn, token)?;
    let project = if body.is_empty() {
        None
    } else {
        let sent: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let project = sent["project"].as_str().map(String::from);
        Some(project.ok_or(err(StatusCode::BAD_REQUEST, "which project?"))?)
    };
    conn.execute(
        "DELETE FROM hackatime_send WHERE user_id = ?1 AND (?2 IS NULL OR project = ?2)",
        params![user, project],
    )
    .map_err(internal)?;
    let projects = projects_json(&conn, user).map_err(internal)?;
    Ok(Json(json!({ "projects": projects })).into_response())
}

fn read_iv(v: &Value) -> Option<Iv> {
    Some((v[0].as_i64()?, v[1].as_i64()?)).filter(|(s, e)| s < e)
}

/// One stretch from `show` and the parts of it the computer will send.
fn read_claim(v: &Value) -> Option<(Stretch, Vec<Iv>)> {
    let keep = v["keep"].as_array()?;
    if keep.len() > MAX_STRETCHES {
        return None;
    }
    Some((
        (
            v["project"].as_str()?.to_string(),
            (v["start"].as_i64()?, v["end"].as_i64()?),
        ),
        intervals::merge(keep.iter().map(read_iv).collect::<Option<_>>()?),
    ))
}

/// Write down what a computer is about to send. A stretch that isn't exactly
/// one that may be sent now is passed over: something changed since it asked,
/// or another computer was first. Time that pays for an earlier day is written
/// down too, or it would be sent once that day is paid for.
fn write_claims(
    conn: &Connection,
    user: i64,
    c: &Credited,
    claims: &[(Stretch, Vec<Iv>)],
) -> rusqlite::Result<()> {
    let open = sendable(conn, user, c)?;
    let mut add = conn.prepare(
        "INSERT OR IGNORE INTO hackatime_sent (user_id, start_ts, end_ts, project, state, day)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;
    for (project, (s, e)) in &open.pay {
        add.execute(params![user, s, e, project, "paid", c.day_of(*s)])?;
    }
    let mut used = std::collections::HashSet::new();
    for (stretch, keep) in claims {
        if !open.send.contains(stretch) || !used.insert(stretch) {
            continue;
        }
        let (project, iv) = stretch;
        let outside = intervals::subtract(keep, &[*iv]);
        let mut keep = intervals::subtract(keep, &outside);
        keep.retain(|(s, e)| e - s >= MIN_PUSHED);
        for (s, e) in intervals::subtract(&[*iv], &keep) {
            add.execute(params![user, s, e, project, "left", c.day_of(s)])?;
        }
        for (s, e) in keep {
            add.execute(params![user, s, e, project, "claimed", c.day_of(s)])?;
        }
    }
    Ok(())
}

/// `POST /api/hackatime/send/claim`: the answer lists everything to send,
/// also what was claimed earlier and never confirmed.
async fn claim(State(s): State<AppState>, headers: HeaderMap, body: Bytes) -> ApiResult {
    let token = bearer(&headers).ok_or(err(StatusCode::UNAUTHORIZED, "missing token"))?;
    let mut conn = db::lock(&s.conn);
    let (user, name) = writer(&conn, token)?;
    available(&conn)?;
    let sent: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let claims = sent["stretches"]
        .as_array()
        .filter(|l| l.len() <= MAX_STRETCHES)
        .and_then(|l| l.iter().map(read_claim).collect::<Option<Vec<_>>>())
        .ok_or(err(StatusCode::BAD_REQUEST, "bad list of stretches"))?;
    let c = Credited::load(&conn, user, now()).map_err(internal)?;
    let tx = conn.transaction().map_err(internal)?;
    write_claims(&tx, user, &c, &claims).map_err(internal)?;
    let list = unconfirmed(&tx, user, &c).map_err(internal)?;
    tx.commit().map_err(internal)?;
    // Where someone looking at the heartbeat on Hackatime can see the hours.
    let pages: serde_json::Map<String, Value> = list
        .iter()
        .map(|(p, _)| {
            let page = format!("{}/u/{}/{}", s.public_url, encode(&name), encode(p));
            (p.clone(), page.into())
        })
        .collect();
    Ok(Json(json!({ "stretches": list_json(&list), "pages": pages })).into_response())
}

/// `POST /api/hackatime/send/done`: Hackatime has these now.
async fn done(State(s): State<AppState>, headers: HeaderMap, body: Bytes) -> ApiResult {
    let token = bearer(&headers).ok_or(err(StatusCode::UNAUTHORIZED, "missing token"))?;
    let mut conn = db::lock(&s.conn);
    let (user, _) = writer(&conn, token)?;
    let sent: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let list = sent["stretches"]
        .as_array()
        .filter(|l| l.len() <= MAX_STRETCHES)
        .and_then(|l| l.iter().map(read_iv).collect::<Option<Vec<_>>>())
        .ok_or(err(StatusCode::BAD_REQUEST, "bad list of stretches"))?;
    let tx = conn.transaction().map_err(internal)?;
    for (start, end) in list {
        tx.execute(
            "UPDATE hackatime_sent SET state = 'sent'
             WHERE user_id = ?1 AND start_ts = ?2 AND end_ts = ?3 AND state = 'claimed'",
            params![user, start, end],
        )
        .map_err(internal)?;
    }
    tx.commit().map_err(internal)?;
    Ok(Json(json!({ "ok": true })).into_response())
}

#[cfg(test)]
#[path = "hackatime_send_tests.rs"]
mod tests;
