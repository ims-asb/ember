// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! One total across Ember and Hackatime, with no minute counted twice.
//!
//! People who also type code by hand have that time on Hackatime, not in an
//! agent's hooks. When someone turns this on, the server asks Hackatime itself
//! for their public time, by the Slack id Hack Club sign-in gave us. Their
//! computer only says when Ember was paused, which can only take time away, so
//! no time can be made up here.
//!
//! What is added is only what is left after taking out:
//!
//! - every stretch Ember already judged: credited, AI alone, or on a receipt;
//! - time Hackatime calls "ai coding", browsing, meetings or chat;
//! - time while the person had Ember paused;
//! - time in a second Hackatime project at the same moment;
//! - on days where Ember's time (credited or AI alone) isn't fully placed on
//!   the clock, as much Hackatime time as Ember has unplaced.
//!
//! It stays its own number next to Ember's and is never "verified". Receipts,
//! approvals, leaderboards, streaks and the public totals file don't read it.
//!
//! `EMBER_HACKATIME=off` turns all of this off for the whole server.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, put};
use axum::{Json, Router};
use ember_core::pushed::is_pushed;
use ember_core::{encode, intervals, BlockKind};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

use crate::api::{bearer, err, escape, hours, internal, now, writer, ApiResult, AppState};
use crate::db;

pub const DEFAULT_URL: &str = "https://hackatime.hackclub.com";

/// The `settings` row that says the whole feature is off.
const OFF_SETTING: &str = "hackatime_off";

const DAY: i64 = 86_400;
/// Hackatime counts at most this long after a heartbeat.
const REACH: i64 = 120;
/// Each read asks again about today and the two days before it, because
/// editors send heartbeats late when they were offline.
const RECENT_DAYS: i64 = 3;
/// How far back time is read, and how much of it per run.
const HISTORY_DAYS: i64 = 365;
const HISTORY_STEP_DAYS: i64 = 30;
/// All of it is read again this often, so time deleted on Hackatime goes here too.
const REREAD_EVERY: i64 = 7 * DAY;
const MAX_PROJECTS: usize = 60;
/// Stretches taken from one answer.
const MAX_SPANS: usize = 4_000;
/// Rows kept from one window and for one account. A person can put anything on
/// Hackatime, and these are written and read with the database locked. Heavy
/// real use is about a thousand a month.
const MAX_WINDOW_ROWS: usize = 4_000;
const MAX_ROWS: usize = 20_000;
/// Requests one run may make. What it can't check for AI time is left out.
const MAX_REQUESTS: u32 = 400;
/// A single stretch with AI time in it is not split finer than this.
const FINEST: i64 = 600;
/// Pauses taken from one request, and kept for one account.
const MAX_PAUSES_SENT: usize = 1_000;
const MAX_PAUSES: i64 = 10_000;

pub const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS hackatime_links (
        user_id    INTEGER PRIMARY KEY REFERENCES users(id),
        since      INTEGER NOT NULL,
        status     TEXT    NOT NULL DEFAULT 'waiting',
        partial    INTEGER NOT NULL DEFAULT 0,
        checked_at INTEGER,
        next_at    INTEGER NOT NULL DEFAULT 0,
        -- The oldest UTC midnight read so far, and when that walk began.
        oldest     INTEGER,
        walk_at    INTEGER,
        -- 0: project names only Hackatime has stay hidden on public pages.
        names      INTEGER NOT NULL DEFAULT 1
    );
    CREATE INDEX IF NOT EXISTS hackatime_links_next ON hackatime_links(next_at);
    -- Hackatime's own time for the person, AI coding left out.
    CREATE TABLE IF NOT EXISTS hackatime_spans (
        user_id  INTEGER NOT NULL REFERENCES users(id),
        project  TEXT    NOT NULL,
        start_ts INTEGER NOT NULL,
        end_ts   INTEGER NOT NULL
    );
    CREATE INDEX IF NOT EXISTS hackatime_spans_user ON hackatime_spans(user_id, start_ts);
    -- When the person had Ember paused. No end: still paused.
    CREATE TABLE IF NOT EXISTS hackatime_pauses (
        user_id  INTEGER NOT NULL REFERENCES users(id),
        start_ts INTEGER NOT NULL,
        end_ts   INTEGER,
        PRIMARY KEY (user_id, start_ts)
    );";

// ---- reading Hackatime ----------------------------------------------------

/// Hackatime's answer to one GET: the status and the JSON body.
pub trait Source: Send + Sync {
    fn get(&self, path: &str) -> Result<(u16, Value), String>;
}

pub struct Web {
    base: String,
    agent: ureq::Agent,
}

impl Web {
    pub fn new(base: &str) -> Result<Web, String> {
        let base = base.trim_end_matches('/');
        let local = base.starts_with("http://127.0.0.1:") || base.starts_with("http://localhost:");
        if !base.starts_with("https://") && !local {
            return Err("EMBER_HACKATIME must be `off` or an https address".into());
        }
        Ok(Web {
            base: base.to_string(),
            agent: ureq::Agent::config_builder()
                .http_status_as_error(false)
                .timeout_global(Some(Duration::from_secs(15)))
                .max_redirects(0)
                .build()
                .into(),
        })
    }
}

impl Source for Web {
    fn get(&self, path: &str) -> Result<(u16, Value), String> {
        // One reader for the whole server, and never a burst.
        std::thread::sleep(Duration::from_millis(50));
        let mut res = self
            .agent
            .get(format!("{}{path}", self.base))
            .header("Accept", "application/json")
            .call()
            .map_err(|e| e.to_string())?;
        let status = res.status().as_u16();
        let body = res.body_mut().read_json().unwrap_or(Value::Null);
        Ok((status, body))
    }
}

/// How the last read of Hackatime went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Turned on, not read yet.
    Waiting,
    Ok,
    /// The person turned Hackatime's public stats off.
    Private,
    /// No Hackatime account has this Slack id.
    NotFound,
    /// Hackatime banned the account.
    Banned,
    /// Hackatime didn't answer. What was read before stays.
    Unreachable,
    /// No Slack id: the account was never signed in with Hack Club.
    NoSlackId,
    /// Two Ember accounts have this Slack id, so neither gets the time.
    Shared,
}

impl Status {
    const ALL: [Status; 8] = [
        Status::Waiting,
        Status::Ok,
        Status::Private,
        Status::NotFound,
        Status::Banned,
        Status::Unreachable,
        Status::NoSlackId,
        Status::Shared,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Status::Waiting => "waiting",
            Status::Ok => "ok",
            Status::Private => "private",
            Status::NotFound => "not_found",
            Status::Banned => "banned",
            Status::Unreachable => "unreachable",
            Status::NoSlackId => "no_slack_id",
            Status::Shared => "shared",
        }
    }

    /// What anyone may see. Why nothing is added (a ban, a second account) is
    /// only for the person and for programs with a key.
    pub const PUBLIC: &'static str = "on";

    fn parse(s: &str) -> Status {
        *Status::ALL
            .iter()
            .find(|x| x.as_str() == s)
            .unwrap_or(&Status::Waiting)
    }

    /// Whether time read earlier may still be shown.
    fn keeps_time(self) -> bool {
        matches!(self, Status::Ok | Status::Unreachable | Status::Waiting)
    }

    /// Seconds until the next read.
    fn wait(self, active: bool) -> i64 {
        match self {
            Status::Ok if active => 1_800,
            Status::Unreachable => 1_800,
            Status::Banned => DAY,
            _ => 6 * 3_600,
        }
    }
}

pub(crate) type Iv = (i64, i64);

struct Reader<'a> {
    source: &'a dyn Source,
    slack: &'a str,
    requests_left: u32,
    partial: bool,
}

fn iso(ts: i64) -> String {
    let secs = ts.rem_euclid(DAY);
    format!(
        "{}T{:02}:{:02}:{:02}Z",
        ember_core::utc_date(ts),
        secs / 3600,
        secs % 3600 / 60,
        secs % 60
    )
}

impl Reader<'_> {
    fn get(&mut self, rest: &str) -> Result<Value, Status> {
        self.requests_left = self.requests_left.saturating_sub(1);
        let path = format!("/api/v1/users/{}/{rest}", encode(self.slack));
        match self.source.get(&path) {
            Ok((200, body)) => Ok(body),
            Ok((401 | 403, _)) => Err(Status::Private),
            Ok((404, _)) => Err(Status::NotFound),
            _ => Err(Status::Unreachable),
        }
    }

    fn banned(&mut self) -> Result<bool, Status> {
        let v = self.get("trust_factor")?;
        let level = v["trust_level"].as_str().ok_or(Status::Unreachable)?;
        Ok(level == "red")
    }

    /// The projects with activity between two times.
    fn projects(&mut self, (lo, hi): Iv) -> Result<Vec<String>, Status> {
        let v = self.get(&format!(
            "projects?since={}&until={}",
            encode(&iso(lo)),
            encode(&iso(hi))
        ))?;
        let list = v["projects"].as_array().ok_or(Status::Unreachable)?;
        let mut names: Vec<String> = list
            .iter()
            .filter_map(Value::as_str)
            // Hackatime's filters split names at commas, so one with a comma
            // can't be asked about. "kairos - x" is time Kairos copied there,
            // under rules that aren't Hackatime's, and "ember - x" is our own.
            .filter(|n| !n.contains(',') && !n.starts_with("kairos - "))
            .filter(|n| !is_pushed(n))
            .filter(|n| n.trim() == *n && (1..=100).contains(&n.len()))
            .filter(|n| !n.chars().any(char::is_control))
            .map(String::from)
            .collect();
        names.sort();
        names.dedup();
        if names.len() > MAX_PROJECTS {
            names.truncate(MAX_PROJECTS);
            self.partial = true;
        }
        Ok(names)
    }

    /// One project's stretches of time, everything Hackatime counts included.
    fn spans(&mut self, project: &str, (lo, hi): Iv) -> Result<Vec<Iv>, Status> {
        let v = self.get(&format!(
            "heartbeats/spans?start_date={}&end_date={}&project={}",
            encode(&iso(lo)),
            encode(&iso(hi)),
            encode(project)
        ))?;
        let list = v["spans"].as_array().ok_or(Status::Unreachable)?;
        if list.len() > MAX_SPANS {
            self.partial = true;
        }
        // Rounded inwards, so a fraction of a second is never added.
        let spans = list
            .iter()
            .take(MAX_SPANS)
            .filter_map(|s| Some((s["start_time"].as_f64()?, s["end_time"].as_f64()?)))
            .map(|(s, e)| ((s.ceil() as i64).max(lo), (e.floor() as i64).min(hi)))
            .collect();
        Ok(intervals::merge(spans))
    }

    /// Hackatime's own count between two times, without AI coding, browsing,
    /// meetings and chat.
    fn hand_secs(&mut self, project: &str, (lo, hi): Iv) -> Result<i64, Status> {
        let v = self.get(&format!(
            "stats?total_seconds=true&boundary_aware=true&no_ai_coding=true\
             &start_date={}&end_date={}&filter_by_project={}",
            encode(&iso(lo)),
            encode(&iso(hi)),
            encode(project)
        ))?;
        let secs = v["total_seconds"].as_f64().ok_or(Status::Unreachable)?;
        Ok(secs.clamp(0.0, (hi - lo + REACH) as f64) as i64)
    }

    /// The part of `spans` that is hand coding. Hackatime can't say where in a
    /// stretch the AI's time was, only how much there was between two times, so
    /// this halves the range until each part is all one or the other. Never
    /// keeps more than Hackatime's own hand-coding count.
    fn hand_spans(&mut self, project: &str, spans: &[Iv], out: &mut Vec<Iv>) -> Result<(), Status> {
        let (Some(first), Some(last)) = (spans.first(), spans.last()) else {
            return Ok(());
        };
        if self.requests_left == 0 {
            self.partial = true;
            return Ok(());
        }
        let (lo, hi) = (first.0, last.1);
        let total = intervals::total(spans);
        let secs = self.hand_secs(project, (lo, hi))?;
        if secs == 0 {
            return Ok(());
        }
        // The last stretch runs up to two minutes past its last heartbeat, and
        // Hackatime counts those with the heartbeat after it.
        let single = spans.len() == 1;
        if secs + REACH >= total || (single && hi - lo <= FINEST) {
            out.extend(intervals::trim_to(spans, secs));
            return Ok(());
        }
        if single {
            let mid = lo + (hi - lo) / 2;
            self.hand_spans(project, &[(lo, mid)], out)?;
            self.hand_spans(project, &[(mid, hi)], out)
        } else {
            let (a, b) = spans.split_at(spans.len() / 2);
            self.hand_spans(project, a, out)?;
            self.hand_spans(project, b, out)
        }
    }

    fn window(&mut self, win: Iv) -> Result<Vec<(String, Iv)>, Status> {
        let mut out = Vec::new();
        for project in self.projects(win)? {
            let spans = self.spans(&project, win)?;
            let mut hand = Vec::new();
            self.hand_spans(&project, &spans, &mut hand)?;
            out.extend(
                intervals::merge(hand)
                    .into_iter()
                    .map(|iv| (project.clone(), iv)),
            );
        }
        let mut out = once(out);
        if out.len() > MAX_WINDOW_ROWS {
            out.drain(..out.len() - MAX_WINDOW_ROWS);
            self.partial = true;
        }
        Ok(out)
    }
}

/// Two projects at the same moment: the one that started first has it. What is
/// left never overlaps, oldest first, with touching stretches of a project joined.
pub(crate) fn once(mut list: Vec<(String, Iv)>) -> Vec<(String, Iv)> {
    list.sort_unstable_by(|a, b| (a.1 .0, &a.0).cmp(&(b.1 .0, &b.0)));
    let mut out: Vec<(String, Iv)> = Vec::new();
    let mut free = i64::MIN;
    for (project, (start, end)) in list {
        let start = start.max(free);
        if start >= end {
            continue;
        }
        free = end;
        match out.last_mut() {
            Some(last) if last.0 == project && last.1 .1 == start => last.1 .1 = end,
            _ => out.push((project, (start, end))),
        }
    }
    out
}

// ---- keeping it up to date ------------------------------------------------

struct Due {
    user: i64,
    slack: Option<String>,
    shared: bool,
    since: i64,
    oldest: Option<i64>,
    walk_at: Option<i64>,
}

fn next_due(conn: &Connection, now: i64) -> rusqlite::Result<Option<Due>> {
    conn.query_row(
        "SELECT l.user_id, u.slack_id, l.since, l.oldest, l.walk_at,
                (SELECT COUNT(*) FROM users o WHERE o.slack_id = u.slack_id) > 1
         FROM hackatime_links l JOIN users u ON u.id = l.user_id
         WHERE l.next_at <= ?1 AND u.suspended_at IS NULL
         ORDER BY l.next_at LIMIT 1",
        params![now],
        |r| {
            Ok(Due {
                user: r.get(0)?,
                slack: r.get(1)?,
                since: r.get(2)?,
                oldest: r.get(3)?,
                walk_at: r.get(4)?,
                shared: r.get(5)?,
            })
        },
    )
    .optional()
}

/// What one run read: each window, and all the time in it.
struct Read {
    windows: Vec<(Iv, Vec<(String, Iv)>)>,
    oldest: i64,
    walk_at: i64,
    done: bool,
    partial: bool,
}

/// The part that talks to Hackatime. Holds no database lock.
fn read(source: &dyn Source, due: &Due, now: i64) -> Result<Read, Status> {
    let slack = due.slack.as_deref().filter(|s| !s.is_empty());
    let slack = slack.ok_or(Status::NoSlackId)?;
    if due.shared {
        return Err(Status::Shared);
    }
    let mut r = Reader {
        source,
        slack,
        requests_left: MAX_REQUESTS,
        partial: false,
    };
    if r.banned()? {
        return Err(Status::Banned);
    }
    let today = now.div_euclid(DAY) * DAY;
    let recent = today - (RECENT_DAYS - 1) * DAY;
    let floor = today - HISTORY_DAYS * DAY;
    // Start the walk back again once a week.
    let walk = due.walk_at.filter(|at| now - at < REREAD_EVERY);
    let (from, walk_at) = match (walk, due.oldest) {
        (Some(at), Some(oldest)) => (oldest.min(recent), at),
        _ => (recent, now),
    };
    let mut windows = vec![((recent, now), r.window((recent, now))?)];
    let mut oldest = from;
    if from > floor {
        let start = (from - HISTORY_STEP_DAYS * DAY).max(floor);
        windows.push(((start, from), r.window((start, from))?));
        oldest = start;
    }
    Ok(Read {
        windows,
        oldest,
        walk_at,
        done: oldest <= floor,
        partial: r.partial,
    })
}

/// Save what a run found, unless the person turned this off (or off and on
/// again, or got another Slack id) while it was reading.
fn save(
    conn: &mut Connection,
    due: &Due,
    found: Result<Read, Status>,
    now: i64,
) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    let same = tx
        .prepare(
            "SELECT 1 FROM hackatime_links l JOIN users u ON u.id = l.user_id
             WHERE l.user_id = ?1 AND l.since = ?2 AND u.slack_id IS ?3",
        )?
        .exists(params![due.user, due.since, due.slack])?;
    if !same {
        return Ok(());
    }
    match found {
        Ok(read) => {
            let active = read.windows.first().is_some_and(|(_, v)| !v.is_empty());
            for ((lo, hi), rows) in &read.windows {
                // Windows start at a UTC midnight and stretches are cut to
                // them, so none reaches over an edge.
                tx.execute(
                    "DELETE FROM hackatime_spans WHERE user_id = ?1 AND start_ts >= ?2 AND start_ts < ?3",
                    params![due.user, lo, hi],
                )?;
                let mut add =
                    tx.prepare("INSERT INTO hackatime_spans (user_id, project, start_ts, end_ts) VALUES (?1, ?2, ?3, ?4)")?;
                for (project, (s, e)) in rows {
                    add.execute(params![due.user, project, s, e])?;
                }
            }
            // The newest stay.
            let dropped = tx.execute(
                "DELETE FROM hackatime_spans WHERE rowid IN (
                     SELECT rowid FROM hackatime_spans WHERE user_id = ?1
                     ORDER BY start_ts DESC LIMIT -1 OFFSET ?2)",
                params![due.user, MAX_ROWS as i64],
            )?;
            let wait = if read.done {
                Status::Ok.wait(active)
            } else {
                60
            };
            tx.execute(
                // What one step of a walk left out stays left out until the next walk.
                "UPDATE hackatime_links SET status = 'ok',
                     partial = ?2 OR (partial AND walk_at IS ?6), checked_at = ?3,
                     next_at = ?4, oldest = ?5, walk_at = ?6 WHERE user_id = ?1",
                params![
                    due.user,
                    read.partial || dropped > 0,
                    now,
                    now + wait,
                    read.oldest,
                    read.walk_at
                ],
            )?;
        }
        Err(status) => {
            if !status.keeps_time() {
                tx.execute(
                    "DELETE FROM hackatime_spans WHERE user_id = ?1",
                    params![due.user],
                )?;
                tx.execute(
                    "UPDATE hackatime_links SET oldest = NULL, walk_at = NULL WHERE user_id = ?1",
                    params![due.user],
                )?;
            }
            tx.execute(
                "UPDATE hackatime_links SET status = ?2, checked_at = ?3, next_at = ?4 WHERE user_id = ?1",
                params![due.user, status.as_str(), now, now + status.wait(true)],
            )?;
        }
    }
    tx.commit()
}

/// Read Hackatime for the one account that has waited longest. Returns false
/// when nobody is due.
fn step(s: &AppState, source: &dyn Source, now: i64) -> Result<bool, String> {
    let due = next_due(&db::lock(&s.conn), now).map_err(|e| e.to_string())?;
    let Some(due) = due else { return Ok(false) };
    let found = read(source, &due, now);
    save(&mut db::lock(&s.conn), &due, found, now).map_err(|e| e.to_string())?;
    s.hub.notify(due.user);
    Ok(true)
}

/// Turn the feature on or off for this server, from `EMBER_HACKATIME`: unset
/// for Hackatime itself, another address, or `off`.
pub fn configure(
    conn: &Connection,
    setting: Option<&str>,
) -> Result<Option<Arc<dyn Source>>, String> {
    let off = setting.is_some_and(|s| s.eq_ignore_ascii_case("off"));
    db::set_setting(conn, OFF_SETTING, if off { "1" } else { "0" }).map_err(|e| e.to_string())?;
    if off {
        return Ok(None);
    }
    let web = Web::new(setting.unwrap_or(DEFAULT_URL))?;
    Ok(Some(Arc::new(web)))
}

/// Keep everyone's Hackatime time fresh, one account at a time.
pub fn start(s: AppState, source: Arc<dyn Source>) {
    tokio::spawn(async move {
        loop {
            let (state, src) = (s.clone(), Arc::clone(&source));
            let ran = tokio::task::spawn_blocking(move || step(&state, &*src, now())).await;
            let more = match ran {
                Ok(Ok(more)) => more,
                Ok(Err(e)) => {
                    eprintln!("could not save Hackatime time: {e}");
                    false
                }
                Err(e) => {
                    eprintln!("the Hackatime reader failed: {e}");
                    false
                }
            };
            if !more {
                tokio::time::sleep(Duration::from_secs(15)).await;
            }
        }
    });
}

// ---- one total ------------------------------------------------------------

/// Where a person's Hackatime reading stands.
#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    pub status: Status,
    /// Some time was left out because there was too much to check.
    pub partial: bool,
    pub checked_at: Option<i64>,
    /// How far back time has been read (a UTC midnight).
    pub oldest: Option<i64>,
    /// Whether public pages may name projects that only Hackatime has.
    pub names: bool,
}

/// `None` when the person hasn't turned this on, or the server has it off.
pub fn link(conn: &Connection, user: i64) -> rusqlite::Result<Option<Link>> {
    if db::setting(conn, OFF_SETTING)?.as_deref() == Some("1") {
        return Ok(None);
    }
    conn.query_row(
        "SELECT status, partial, checked_at, oldest, names FROM hackatime_links WHERE user_id = ?1",
        params![user],
        |r| {
            Ok(Link {
                status: Status::parse(&r.get::<_, String>(0)?),
                partial: r.get(1)?,
                checked_at: r.get(2)?,
                oldest: r.get(3)?,
                names: r.get(4)?,
            })
        },
    )
    .optional()
}

/// A stretch of Hackatime time that Ember has nothing about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    pub date: String,
    pub project: String,
    pub start: i64,
    pub end: i64,
}

impl Piece {
    pub fn secs(&self) -> i64 {
        self.end - self.start
    }
}

fn day_number(date: &str) -> Option<i64> {
    ember_core::parse_rfc3339(&format!("{date}T00:00:00Z")).map(|t| t.div_euclid(DAY))
}

/// `list` without `holes`. Both sorted; `holes` merged.
pub(crate) fn minus(list: Vec<(String, Iv)>, holes: &[Iv]) -> Vec<(String, Iv)> {
    let mut out = Vec::new();
    let mut first = 0;
    for (project, (start, end)) in list {
        while first < holes.len() && holes[first].1 <= start {
            first += 1;
        }
        let mut at = start;
        for &(s, e) in holes[first..].iter().take_while(|h| h.0 < end) {
            if s > at {
                out.push((project.clone(), (at, s)));
            }
            at = at.max(e);
        }
        if at < end {
            out.push((project, (at, end)));
        }
    }
    out
}

/// Seconds of `list` (merged) between two times.
fn secs_in(list: &[Iv], (lo, hi): Iv) -> i64 {
    let first = list.partition_point(|iv| iv.1 <= lo);
    list[first..]
        .iter()
        .take_while(|iv| iv.0 < hi)
        .map(|iv| iv.1.min(hi) - iv.0.max(lo))
        .sum()
}

/// The time Hackatime adds to Ember's between two of the person's own days
/// (both included), oldest first. Pieces never overlap each other or anything
/// Ember has. Empty when this is off.
///
/// Worked out on every read, not once: a sync, a move or a second computer can
/// change what Ember has at any time.
pub fn pieces(conn: &Connection, user: i64, from: &str, to: &str) -> rusqlite::Result<Vec<Piece>> {
    if !link(conn, user)?.is_some_and(|l| l.status.keeps_time()) {
        return Ok(Vec::new());
    }
    let (Some(first), Some(last)) = (day_number(from), day_number(to)) else {
        return Ok(Vec::new());
    };
    let offset = i64::from(db::user_offset(conn, user)?) * 60;
    let (lo, hi) = (first * DAY - offset, (last + 1) * DAY - offset);
    let mut stmt = conn.prepare(
        "SELECT project, start_ts, end_ts FROM hackatime_spans
         WHERE user_id = ?1 AND start_ts < ?3 AND end_ts > ?2 ORDER BY start_ts, project",
    )?;
    let theirs = stmt
        .query_map(params![user, lo, hi], |r| {
            Ok((r.get::<_, String>(0)?, (r.get(1)?, r.get(2)?)))
        })?
        .collect::<rusqlite::Result<Vec<(String, Iv)>>>()?;
    if theirs.is_empty() {
        return Ok(Vec::new());
    }
    let theirs: Vec<(String, Iv)> = once(theirs)
        .into_iter()
        .map(|(project, (s, e))| (project, (s.max(lo), e.min(hi))))
        .collect();
    // Only the days Hackatime has something on matter from here.
    let day_of = |ts: i64| (ts + offset).div_euclid(DAY);
    let first = day_of(theirs.first().map_or(lo, |p| p.1 .0));
    let last = day_of(theirs.last().map_or(hi, |p| p.1 .1) - 1);
    let (lo, hi) = (first * DAY - offset, (last + 1) * DAY - offset);

    // Everything Ember has judged, AI alone too: that never counts, however
    // many heartbeats an editor sent meanwhile.
    let mut credited: Vec<Iv> = Vec::new();
    let mut seen: Vec<Iv> = Vec::new();
    // Seconds each computer's blocks cover on a day, and the part it credited
    // to each project. One computer's blocks never overlap.
    let mut covered: HashMap<(i64, String), i64> = HashMap::new();
    let mut own: HashMap<(i64, String, String), i64> = HashMap::new();
    let mut stmt = conn.prepare(
        "SELECT start_ts, end_ts, kind, device, project FROM blocks
         WHERE user_id = ?1 AND start_ts < ?3 AND end_ts > ?2",
    )?;
    let rows = stmt.query_map(params![user, lo, hi], |r| {
        Ok((
            (r.get(0)?, r.get(1)?),
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
        ))
    })?;
    for row in rows {
        let ((s, e), kind, device, project): (Iv, String, String, String) = row?;
        let is_credited = kind != BlockKind::Agent.as_str();
        seen.push((s, e));
        if is_credited {
            credited.push((s, e));
        }
        let mut at = s.max(lo);
        while at < e.min(hi) {
            let day = day_of(at);
            let cut = e.min((day + 1) * DAY - offset);
            *covered.entry((day, device.clone())).or_default() += cut - at;
            if is_credited {
                let key = (day, device.clone(), project.clone());
                *own.entry(key).or_default() += cut - at;
            }
            at = cut;
        }
    }
    // Receipts say where their time was on their own, so sending wrong blocks
    // doesn't free those minutes.
    seen.extend(db::receipt_intervals(conn, user, lo, hi)?);
    let mut stmt = conn.prepare(
        "SELECT start_ts, COALESCE(end_ts, ?3) FROM hackatime_pauses
         WHERE user_id = ?1 AND start_ts < ?3 AND (end_ts IS NULL OR end_ts > ?2)",
    )?;
    let paused = stmt.query_map(params![user, lo, hi], |r| Ok((r.get(0)?, r.get(1)?)))?;
    seen.extend(paused.collect::<rusqlite::Result<Vec<Iv>>>()?);
    let (credited, seen) = (intervals::merge(credited), intervals::merge(seen));

    // Cut at the person's midnights.
    let mut by_day: BTreeMap<i64, Vec<(String, Iv)>> = BTreeMap::new();
    for (project, (mut s, e)) in minus(theirs, &seen) {
        while s < e {
            let day = day_of(s);
            let cut = e.min((day + 1) * DAY - offset);
            by_day
                .entry(day)
                .or_default()
                .push((project.clone(), (s, cut)));
            s = cut;
        }
    }

    let dates = (
        ember_core::utc_date(first * DAY),
        ember_core::utc_date(last * DAY),
    );
    let mut stmt = conn.prepare(
        "SELECT date, SUM(credited_secs) FROM days
         WHERE user_id = ?1 AND date >= ?2 AND date <= ?3 GROUP BY date",
    )?;
    let ember: HashMap<String, i64> = stmt
        .query_map(params![user, dates.0, dates.1], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?
        .collect::<rusqlite::Result<_>>()?;

    // AI-alone time the blocks don't account for. In one project on one
    // computer the AI is alone only while the person did nothing there, so
    // all of it lies inside that computer's other blocks: the AI's own, or
    // work in another project meanwhile. Whatever can't fit there was left
    // out. Judged per project, because agents running side by side each count
    // the same minutes, and those are one stretch in the blocks.
    let mut hidden: HashMap<i64, i64> = HashMap::new();
    let mut stmt = conn.prepare(
        "SELECT date, device, project, agent_alone_secs FROM device_days
         WHERE user_id = ?1 AND date >= ?2 AND date <= ?3 AND agent_alone_secs > 0",
    )?;
    let rows = stmt.query_map(params![user, dates.0, dates.1], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
        ))
    })?;
    for row in rows {
        let (date, device, project, alone) = row?;
        let Some(day) = day_number(&date) else {
            continue;
        };
        let all = covered.get(&(day, device.clone())).copied().unwrap_or(0);
        let mine = own.get(&(day, device, project)).copied().unwrap_or(0);
        *hidden.entry(day).or_default() += (alone - (all - mine)).max(0);
    }

    let mut out = Vec::new();
    for (day, list) in by_day {
        let date = ember_core::utc_date(day * DAY);
        let counted = ember.get(&date).copied().unwrap_or(0);
        let placed = secs_in(&credited, (day * DAY - offset, (day + 1) * DAY - offset));
        // Older clients sent no times, only totals. Any of that may be the
        // same minutes, so all of it comes off.
        let unplaced = (counted - placed).max(0) + hidden.get(&day).copied().unwrap_or(0);
        let free: i64 = list.iter().map(|(_, (s, e))| e - s).sum();
        let mut left = (free - unplaced).min(DAY - counted).max(0);
        for (project, (s, e)) in list {
            let take = (e - s).min(left);
            if take > 0 {
                out.push(Piece {
                    date: date.clone(),
                    project,
                    start: s,
                    end: s + take,
                });
                left -= take;
            }
        }
    }
    Ok(out)
}

/// Added seconds per project between two days, most first. With `only`, just
/// those projects.
pub fn by_project(
    conn: &Connection,
    user: i64,
    from: &str,
    to: &str,
    only: &[String],
) -> rusqlite::Result<Vec<(String, i64)>> {
    let mut sums: HashMap<String, i64> = HashMap::new();
    for p in pieces(conn, user, from, to)? {
        if only.is_empty() || only.contains(&p.project) {
            *sums.entry(p.project.clone()).or_default() += p.secs();
        }
    }
    let mut out: Vec<(String, i64)> = sums.into_iter().collect();
    out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    Ok(out)
}

/// What Hackatime has for one receipt's project inside its window, that Ember
/// didn't see. When two receipts for a project cover the same time, only the
/// first shows it.
pub fn on_receipt(
    conn: &Connection,
    id: &str,
    user: i64,
    project: &str,
    (from, to): Iv,
) -> rusqlite::Result<i64> {
    let offset = i64::from(db::user_offset(conn, user)?) * 60;
    let date = |ts: i64| ember_core::utc_date(ts + offset);
    let mine: Vec<Iv> = pieces(conn, user, &date(from), &date(to))?
        .into_iter()
        .filter(|p| p.project == project)
        .map(|p| (p.start.max(from), p.end.min(to)))
        .collect();
    let mut stmt = conn.prepare(
        "SELECT o.win_from, o.win_to FROM submissions o JOIN submissions me ON me.id = ?1
         WHERE o.user_id = ?2 AND o.project = ?3 AND o.id <> me.id
           AND (o.created_at, o.id) < (me.created_at, me.id)",
    )?;
    let earlier = stmt
        .query_map(params![id, user, project], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<Iv>>>()?;
    let left = intervals::subtract(&intervals::merge(mine), &intervals::merge(earlier));
    Ok(intervals::total(&left))
}

// ---- pages ----------------------------------------------------------------

/// The profile's `combined` value: Ember's total, what Hackatime adds, and the
/// sum. Null when this is off. `shown` gives the public name of a project.
pub fn profile_json(
    conn: &Connection,
    user: i64,
    (from, to): (&str, &str),
    ember_secs: i64,
    shown: impl Fn(&str) -> String,
) -> rusqlite::Result<Value> {
    let Some(link) = link(conn, user)? else {
        return Ok(Value::Null);
    };
    let rows = by_project(conn, user, from, to, &[])?;
    let added: i64 = rows.iter().map(|r| r.1).sum();
    let projects: Vec<Value> = rows
        .iter()
        .map(|(p, secs)| json!({"project": shown(p), "hackatime_secs": secs}))
        .collect();
    Ok(json!({
        "total_secs": ember_secs + added,
        "ember_secs": ember_secs,
        "hackatime_secs": added,
        "projects": projects,
        "status": Status::PUBLIC,
        "partial": link.partial,
        "checked_at": link.checked_at,
    }))
}

pub fn profile_html(data: &Value, days: i64) -> String {
    let c = &data["combined"];
    let added = c["hackatime_secs"].as_i64().unwrap_or(0);
    if added == 0 {
        return String::new();
    }
    let total = c["total_secs"].as_i64().unwrap_or(0);
    let ember = c["ember_secs"].as_i64().unwrap_or(0);
    // Whole minutes that add up: 1h 00m and 1h 59m must not read as 3h 00m.
    let rest = (total / 60 - ember / 60) * 60;
    let rows: String = c["projects"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| {
            format!(
                "<tr><td>{}</td><td>{}</td></tr>",
                escape(p["project"].as_str().unwrap_or("")),
                hours(p["hackatime_secs"].as_i64().unwrap_or(0))
            )
        })
        .collect();
    format!(
        "<h2>With Hackatime</h2><p><strong>{}</strong> in the last {days} days: {} from Ember and \
         {} from Hackatime.</p><p class=muted>No minute is counted twice, and AI coding on \
         Hackatime is left out. Hackatime counted its part, not Ember.</p>\
         <table><tr><th>Project</th><th>From Hackatime</th></tr>{rows}</table>",
        hours(total),
        hours(ember),
        hours(rest),
    )
}

/// The receipt page's line. Empty when there is nothing to say.
pub fn receipt_html(secs: i64) -> String {
    if secs == 0 {
        return String::new();
    }
    format!(
        "<h2>Also on Hackatime</h2><p><strong>{}</strong> on this project in this window that Ember \
         didn't see, such as code typed by hand.</p><p class=muted>Counted by Hackatime, not checked \
         by Ember, and not part of the hours above. AI coding is left out.</p>",
        hours(secs)
    )
}

// ---- the switch -----------------------------------------------------------

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/hackatime",
            get(show_link).put(turn_on).delete(turn_off),
        )
        .route("/api/hackatime/pauses", put(put_pauses))
}

fn link_json(link: Option<&Link>) -> Value {
    match link {
        // `names` is here too, so a client can tell that hiding them works.
        None => json!({ "on": false, "names": false }),
        Some(l) => json!({
            "on": true,
            "names": l.names,
            "status": l.status.as_str(),
            "partial": l.partial,
            "checked_at": l.checked_at,
            "read_back_to": l.oldest.map(ember_core::utc_date),
        }),
    }
}

fn is_off(conn: &Connection) -> rusqlite::Result<bool> {
    Ok(db::setting(conn, OFF_SETTING)?.as_deref() == Some("1"))
}

async fn show_link(State(s): State<AppState>, headers: HeaderMap) -> ApiResult {
    let token = bearer(&headers).ok_or(err(StatusCode::UNAUTHORIZED, "missing token"))?;
    let conn = db::lock(&s.conn);
    let (user, _) = writer(&conn, token)?;
    let link = link(&conn, user).map_err(internal)?;
    Ok(Json(link_json(link.as_ref())).into_response())
}

/// `[[start, end], ...]`, where a null end means still paused.
fn read_pauses(v: &Value) -> Option<Vec<(i64, Option<i64>)>> {
    let list = v["pauses"].as_array()?;
    if list.len() > MAX_PAUSES_SENT {
        return None;
    }
    list.iter()
        .map(|p| {
            let start = p[0].as_i64()?;
            let end = match &p[1] {
                Value::Null => None,
                v => Some(v.as_i64()?),
            };
            (start > 0 && end.is_none_or(|e| e >= start)).then_some((start, end))
        })
        .collect()
}

fn save_pauses(
    conn: &Connection,
    user: i64,
    pauses: &[(i64, Option<i64>)],
) -> rusqlite::Result<()> {
    for (start, end) in pauses {
        conn.execute(
            "INSERT INTO hackatime_pauses (user_id, start_ts, end_ts) VALUES (?1, ?2, ?3)
             ON CONFLICT (user_id, start_ts) DO UPDATE SET end_ts = excluded.end_ts",
            params![user, start, end],
        )?;
    }
    conn.execute(
        "DELETE FROM hackatime_pauses WHERE user_id = ?1 AND start_ts NOT IN
           (SELECT start_ts FROM hackatime_pauses WHERE user_id = ?1
            ORDER BY start_ts DESC LIMIT ?2)",
        params![user, MAX_PAUSES],
    )?;
    Ok(())
}

/// `PUT /api/hackatime/pauses`: leave out what Hackatime has from while Ember
/// was paused. Never turns the total on.
async fn put_pauses(State(s): State<AppState>, headers: HeaderMap, body: Bytes) -> ApiResult {
    let token = bearer(&headers).ok_or(err(StatusCode::UNAUTHORIZED, "missing token"))?;
    let mut conn = db::lock(&s.conn);
    let (user, _) = writer(&conn, token)?;
    let sent: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let pauses = read_pauses(&sent).ok_or(err(StatusCode::BAD_REQUEST, "bad list of pauses"))?;
    let link = link(&conn, user).map_err(internal)?;
    if link.is_some() {
        let tx = conn.transaction().map_err(internal)?;
        save_pauses(&tx, user, &pauses).map_err(internal)?;
        tx.commit().map_err(internal)?;
        s.hub.notify(user);
    }
    Ok(Json(link_json(link.as_ref())).into_response())
}

/// `PUT /api/hackatime`: add my Hackatime time to my total. `{"names": false}`
/// keeps project names Ember doesn't already show off public pages. It never
/// hides names the person chose to show; a PUT without it shows them, which is
/// what older clients told people it does.
async fn turn_on(State(s): State<AppState>, headers: HeaderMap, body: Bytes) -> ApiResult {
    let token = bearer(&headers).ok_or(err(StatusCode::UNAUTHORIZED, "missing token"))?;
    let mut conn = db::lock(&s.conn);
    let (user, _) = writer(&conn, token)?;
    if is_off(&conn).map_err(internal)? {
        return Err(err(
            StatusCode::NOT_FOUND,
            "this server doesn't read Hackatime",
        ));
    }
    let (_, slack) = db::identity_of(&conn, user).map_err(internal)?;
    if slack.is_none_or(|s| s.is_empty()) {
        return Err(err(
            StatusCode::CONFLICT,
            "sign in with Hack Club first: Ember finds your Hackatime account by your Slack id",
        ));
    }
    let sent: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let names = sent["names"] != false;
    conn.execute(
        "INSERT INTO hackatime_links (user_id, since, names) VALUES (?1, ?2, ?3)
         ON CONFLICT (user_id) DO UPDATE SET names = MAX(names, excluded.names)",
        params![user, now(), names],
    )
    .map_err(internal)?;
    // Totals the person's computer reported are replaced by Hackatime's own.
    db::delete_external(&mut conn, user, "hackatime").map_err(internal)?;
    let link = link(&conn, user).map_err(internal)?;
    Ok(Json(link_json(link.as_ref())).into_response())
}

/// `DELETE /api/hackatime`: stop, and forget all of it.
async fn turn_off(State(s): State<AppState>, headers: HeaderMap) -> ApiResult {
    let token = bearer(&headers).ok_or(err(StatusCode::UNAUTHORIZED, "missing token"))?;
    let mut conn = db::lock(&s.conn);
    let (user, _) = writer(&conn, token)?;
    let tx = conn.transaction().map_err(internal)?;
    for table in ["hackatime_spans", "hackatime_pauses", "hackatime_links"] {
        tx.execute(
            &format!("DELETE FROM {table} WHERE user_id = ?1"),
            params![user],
        )
        .map_err(internal)?;
    }
    tx.commit().map_err(internal)?;
    Ok(Json(link_json(None)).into_response())
}

#[cfg(test)]
#[path = "hackatime_tests.rs"]
mod tests;
