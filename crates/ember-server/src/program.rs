// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Hackatime-shaped read API, so Hack Club YSWS programs that read hours from
//! Hackatime can read Ember hours with small changes.
//!
//! The field names follow Hackatime (see docs/events.md for the files they come
//! from). Time is always Ember's human-credited time, never the AI's time alone.
//! `verified_secs` (time backed by clean receipts) is an extra field.
//!
//! With `hackatime=true`, totals also hold the Hackatime time Ember didn't see,
//! for people who turned that on (see `hackatime.rs`). An `ember` field then
//! says how much came from each. Without it, all time is Ember's own.
//!
//! Per-user routes are public, like public profiles. Routes that read many
//! users need `Authorization: Bearer <program key>` (see `ember-server keys`).

use std::collections::{HashMap, HashSet};

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::api::{api_token, bearer, now, AppState};
use crate::blocks::BlockRow;
use crate::db;
use crate::hackatime::Status;

type Reply = Result<Response, (StatusCode, Json<Value>)>;

fn fail(code: StatusCode, msg: &str) -> (StatusCode, Json<Value>) {
    (code, Json(json!({ "error": msg })))
}

fn internal(e: impl std::fmt::Display) -> (StatusCode, Json<Value>) {
    fail(
        StatusCode::INTERNAL_SERVER_ERROR,
        &format!("server error: {e}"),
    )
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/users/{username}/stats", get(user_stats))
        .route("/api/v1/users/{username}/projects", get(user_projects))
        .route(
            "/api/v1/users/{username}/projects/details",
            get(user_projects_details),
        )
        .route(
            "/api/v1/users/{username}/project/{project}",
            get(user_project),
        )
        .route("/api/v1/users/{username}/trust_factor", get(user_trust))
        .route("/api/v1/users/{username}/heartbeats/spans", get(user_spans))
        .route("/api/summary", get(summary))
        .route(
            "/api/hackatime/v1/users/{id}/summaries",
            get(daily_summaries),
        )
        // These need a program key.
        .route("/api/v1/stats", get(total_stats))
        .route("/api/v1/programs/users/stats", get(bulk_stats))
        .route(
            "/api/v1/users/lookup_slack_uid/{slack_uid}",
            get(lookup_slack_uid),
        )
        .route("/api/v1/users/lookup_email/{email}", get(lookup_email))
}

/// The program a request's key belongs to, or a 401.
fn program(s: &AppState, headers: &HeaderMap) -> Result<String, (StatusCode, Json<Value>)> {
    let key = bearer(headers).ok_or(fail(
        StatusCode::UNAUTHORIZED,
        "this route needs a program key: Authorization: Bearer <key>",
    ))?;
    let conn = db::lock(&s.conn);
    db::program_for_key(&conn, key)
        .map_err(internal)?
        .ok_or(fail(StatusCode::UNAUTHORIZED, "unknown or revoked key"))
}

// ---- dates -----------------------------------------------------------------
// Ember keeps time per day, so a range of dates is whole days, both ends
// included. A program that sends times of day (a week that ends at midnight in
// New York, say) gets exactly that window: see `rows_in`.

fn day_number(date: &str) -> Option<i64> {
    ember_core::parse_rfc3339(&format!("{date}T00:00:00Z")).map(|t| t.div_euclid(86_400))
}

fn date_of(day: i64) -> String {
    ember_core::utc_date(day * 86_400)
}

/// The longest a public caller's window is cut to: times of day are rounded to
/// this, as public blocks are, so a narrow window can't show when someone was
/// at their computer.
const PUBLIC_STEP: i64 = 15 * 60;

/// `YYYY-MM-DD` or a full RFC 3339 time, as unix seconds: the first second it
/// covers, or with `is_end` the first second after it. The flag says whether it
/// names a time of day that isn't the edge of a UTC day.
fn parse_bound(raw: &str, is_end: bool) -> Option<(i64, bool)> {
    let raw = raw.trim();
    if raw.len() == 10 {
        let day = day_number(raw)?;
        return Some(((day + i64::from(is_end)) * 86_400, false));
    }
    let ts = ember_core::parse_rfc3339(raw)?;
    let second = ts.rem_euclid(86_400);
    let whole_day = if is_end {
        second == 86_399
    } else {
        second == 0
    };
    Some((ts + i64::from(is_end), !whole_day))
}

struct Range {
    from: String,
    to: String,
    /// True when the caller gave neither start nor end.
    open: bool,
    /// `[from, to)` in unix seconds, when the caller asked for part of a day.
    window: Option<(i64, i64)>,
    /// The caller gave no end. A window then runs past today, to take in the
    /// days of people ahead of UTC, but the answer still ends today.
    no_end: bool,
}

impl Range {
    /// Hackatime divides by `(end - start) / 86400` with the end at 23:59:59.
    fn total_days(&self) -> f64 {
        (self.reported_end_ts() - self.start_ts()) as f64 / 86_400.0
    }
    /// The last second the answer speaks of (`end_ts` is the last one asked of
    /// the database).
    fn reported_end_ts(&self) -> i64 {
        if self.no_end {
            day_number(&self.to).unwrap_or(0) * 86_400 + 86_399
        } else {
            self.end_ts()
        }
    }
    fn start_ts(&self) -> i64 {
        match self.window {
            Some((from, _)) => from,
            None => day_number(&self.from).unwrap_or(0) * 86_400,
        }
    }
    fn end_ts(&self) -> i64 {
        match self.window {
            Some((_, to)) => to - 1,
            None => day_number(&self.to).unwrap_or(0) * 86_400 + 86_399,
        }
    }
    fn start_iso(&self) -> String {
        ember_core::utc_rfc3339(self.start_ts())
    }
    fn end_iso(&self) -> String {
        ember_core::utc_rfc3339(self.reported_end_ts())
    }
    /// What a caller without a program key or the account's own token gets:
    /// both edges of a window move to the nearest quarter hour. Two windows
    /// that meet still meet, so no time is counted twice.
    fn rounded(mut self) -> Self {
        let near = |t: i64| (t + PUBLIC_STEP / 2).div_euclid(PUBLIC_STEP) * PUBLIC_STEP;
        self.window = self.window.map(|(from, to)| {
            let from = near(from);
            (from, near(to).max(from))
        });
        self
    }
}

/// Like Hackatime: no start means 10 years back, no end means today.
fn range_from(start: Option<&str>, end: Option<&str>) -> Result<Range, (StatusCode, Json<Value>)> {
    let today = now().div_euclid(86_400);
    let pick = |raw: Option<&str>, is_end: bool, default: i64, name: &str| match raw
        .filter(|r| !r.is_empty())
    {
        None => Ok(((default + i64::from(is_end)) * 86_400, false)),
        Some(r) => {
            parse_bound(r, is_end).ok_or(fail(StatusCode::BAD_REQUEST, &format!("Invalid {name}")))
        }
    };
    let (first, part_first) = pick(start, false, today - 3650, "start_date")?;
    let (after, part_last) = pick(end, true, today, "end_date")?;
    let from = ember_core::utc_date(first);
    let to = ember_core::utc_date(after - 1);
    if first >= after {
        return Err(fail(
            StatusCode::BAD_REQUEST,
            "start_date is after end_date",
        ));
    }
    // With no end, a window runs on past the days people ahead of UTC are on.
    let no_end = end.is_none_or(str::is_empty);
    let after_open = if no_end { after + 2 * 86_400 } else { after };
    Ok(Range {
        open: start.is_none_or(str::is_empty) && end.is_none_or(str::is_empty),
        window: (part_first || part_last).then_some((first, after_open)),
        no_end,
        from,
        to,
    })
}

/// The share of a day's time that falls in `[from, to)`: `(inside, all)` seconds
/// of that project's credited blocks on that day.
fn block_share(
    blocks: &[BlockRow],
    project: &str,
    day: (i64, i64),
    from: i64,
    to: i64,
) -> (i64, i64) {
    let (mut inside, mut all) = (0, 0);
    for (start, end, name, _, _) in blocks {
        if name != project {
            continue;
        }
        let (a, b) = ((*start).max(day.0), (*end).min(day.1));
        if b > a {
            all += b - a;
            inside += (b.min(to) - a.max(from)).max(0);
        }
    }
    (inside, all)
}

/// Seconds per project, most first.
type ProjectSecs = Vec<(String, i64)>;

/// Credited seconds per project in the range, most first.
///
/// A range of dates is a sum of whole days. A window with times of day takes
/// every day that is wholly inside it, and of a day it cuts, the same share of
/// that day's time as of its blocks (when the work happened). Two windows that
/// meet therefore never add up to more than the day. A day with no blocks (an
/// old client) goes to the window its midpoint is in.
///
/// `exact` is false for the public: the blocks are then blurred first, so the
/// answer says no more than the public blocks do.
fn rows_in(
    conn: &Connection,
    user: i64,
    range: &Range,
    only: &[String],
    exact: bool,
) -> Result<ProjectSecs, (StatusCode, Json<Value>)> {
    let Some((from, to)) = range.window else {
        return db::project_secs_between(conn, user, &range.from, &range.to, only)
            .map_err(internal);
    };
    if to <= from {
        return Ok(Vec::new());
    }
    let offset = i64::from(db::user_offset(conn, user).map_err(internal)?) * 60;
    // The days, on the person's own clock, that the window touches.
    let first = (from + offset).div_euclid(86_400);
    let last = (to - 1 + offset).div_euclid(86_400);
    let days = db::project_day_secs(conn, user, &date_of(first), &date_of(last), only)
        .map_err(internal)?;
    let bounds = |day: i64| (day * 86_400 - offset, (day + 1) * 86_400 - offset);
    let cut = |day: i64| {
        let (a, b) = bounds(day);
        from > a || to < b
    };
    // Blocks are only needed for the first and last day.
    let mut blocks = Vec::new();
    for day in [first, last] {
        if cut(day) && !(day == last && last == first && !blocks.is_empty()) {
            let (a, b) = bounds(day);
            let mut rows = credited_blocks(conn, user, a, b).map_err(internal)?;
            if !exact {
                rows = crate::blocks::blur(rows);
            }
            blocks.extend(rows);
        }
    }
    blocks.sort();
    blocks.dedup();
    let mut totals: ProjectSecs = Vec::new();
    for (date, project, secs) in days {
        let day = day_number(&date).unwrap_or(0);
        let (a, b) = bounds(day);
        let part = if !cut(day) {
            secs
        } else {
            match block_share(&blocks, &project, (a, b), from, to) {
                (_, 0) => {
                    let midpoint = a + 43_200;
                    if (from..to).contains(&midpoint) {
                        secs
                    } else {
                        0
                    }
                }
                (inside, all) => secs * inside / all,
            }
        };
        if part == 0 {
            continue;
        }
        match totals.iter_mut().find(|t| t.0 == project) {
            Some(t) => t.1 += part,
            None => totals.push((project, part)),
        }
    }
    totals.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    Ok(totals)
}

/// Every block of the person's own time that overlaps `[from, to)`.
fn credited_blocks(
    conn: &Connection,
    user: i64,
    from: i64,
    to: i64,
) -> rusqlite::Result<Vec<BlockRow>> {
    let mut stmt = conn.prepare(
        "SELECT start_ts, end_ts, project, tool, kind FROM blocks
         WHERE user_id = ?1 AND start_ts >= ?2 - 86400 AND start_ts < ?3 AND end_ts > ?2
           AND kind <> 'agent'
         ORDER BY start_ts, end_ts",
    )?;
    let rows = stmt.query_map(rusqlite::params![user, from, to], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
    })?;
    rows.collect()
}

// ---- numbers and text ---------------------------------------------------------

/// Hackatime's `digital_time`: `HH:MM:SS`.
fn digital_time(secs: i64) -> String {
    format!(
        "{:02}:{:02}:{:02}",
        secs / 3600,
        secs % 3600 / 60,
        secs % 60
    )
}

/// Hackatime's `short_time_simple`: `1h 30m`, or `0m`. No seconds.
fn short_time_simple(secs: i64) -> String {
    let (h, m) = (secs / 3600, secs % 3600 / 60);
    if h == 0 && m == 0 {
        return "0m".into();
    }
    [(h, "h"), (m, "m")]
        .iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, u)| format!("{n}{u}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Hackatime's `short_time_detailed`: `5h 10m 10s`; empty for zero.
fn short_time_detailed(secs: i64) -> String {
    [
        (secs / 3600, "h"),
        (secs % 3600 / 60, "m"),
        (secs % 60, "s"),
    ]
    .iter()
    .filter(|(n, _)| *n > 0)
    .map(|(n, u)| format!("{n}{u}"))
    .collect::<Vec<_>>()
    .join(" ")
}

/// `duration_text` in Hackatime's service: detailed, but `0s` for zero.
fn duration_text(secs: i64) -> String {
    match short_time_detailed(secs) {
        t if t.is_empty() => "0s".into(),
        t => t,
    }
}

fn percent(part: i64, whole: i64) -> f64 {
    if whole == 0 {
        0.0
    } else {
        (10_000.0 * part as f64 / whole as f64).round() / 100.0
    }
}

/// A project's id and linked repo, shown for public projects only.
type Extra = Option<(i64, Option<String>)>;

/// A stable id for a project: a hash of the account and the name, so it never
/// changes when the project is hidden or shown. 53 bits, so JSON clients keep it exact.
fn project_id(user: i64, name: &str) -> i64 {
    let hash = Sha256::digest(format!("{user}:{name}").as_bytes());
    let mut first = [0u8; 8];
    first.copy_from_slice(&hash[..8]);
    (u64::from_be_bytes(first) >> 11) as i64
}

/// The id and repo for a project, or `None` for a private one.
fn extra(
    conn: &Connection,
    user: i64,
    name: &str,
    private: &HashSet<String>,
) -> Result<Extra, (StatusCode, Json<Value>)> {
    if private.contains(name) {
        return Ok(None);
    }
    let repo = db::repo_for(conn, user, name).map_err(internal)?;
    Ok(Some((project_id(user, name), repo)))
}

/// One project row, with the fields of Hackatime's `generate_summary_chunk`
/// (plus `id` and `repo_url` for public projects).
fn project_row(name: &str, secs: i64, total: i64, extra: &Extra) -> Value {
    let mut row = json!({
        "name": if name.is_empty() { "Other" } else { name },
        "total_seconds": secs,
        "text": short_time_simple(secs),
        "hours": secs / 3600,
        "minutes": secs % 3600 / 60,
        "percent": percent(secs, total),
        "digital": digital_time(secs),
    });
    if let Some((id, repo)) = extra {
        row["id"] = json!(id);
        row["repo_url"] = json!(repo);
    }
    row
}

/// The `source` of a span that came from Hackatime.
const HACKATIME: &str = "hackatime";

/// What public pages show instead of a private project's name.
const PRIVATE_NAME: &str = "Private project";

/// The name to show: private projects keep their hours but not their name.
fn shown(name: &str, private: &HashSet<String>) -> String {
    if private.contains(name) {
        PRIVATE_NAME.to_string()
    } else {
        name.to_string()
    }
}

/// A project filter in which private names match nothing, so asking for one
/// looks the same as asking for a project that doesn't exist. (An empty list
/// would mean "no filter", so a private name becomes one that can't match.)
fn public_filter(only: Vec<String>, private: &HashSet<String>) -> Vec<String> {
    only.into_iter()
        .map(|p| {
            if private.contains(&p) {
                "\u{0}".to_string()
            } else {
                p
            }
        })
        .collect()
}

fn private_of(conn: &Connection, user: i64) -> Result<HashSet<String>, (StatusCode, Json<Value>)> {
    db::private_projects(conn, user).map_err(internal)
}

fn split_list(raw: Option<&str>) -> Vec<String> {
    raw.unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect()
}

/// Days in a row with time, counting back from today (or from yesterday if
/// today has none yet).
fn streak(conn: &Connection, user: i64) -> rusqlite::Result<i64> {
    let active: HashSet<String> = db::active_dates(conn, user)?.into_iter().collect();
    let mut day = now().div_euclid(86_400);
    if !active.contains(&date_of(day)) {
        day -= 1;
    }
    let mut count = 0;
    while active.contains(&date_of(day)) {
        count += 1;
        day -= 1;
    }
    Ok(count)
}

/// Seconds per project from Ember and, when the person turned that on, from
/// Hackatime too, with no minute counted twice.
struct Combined {
    /// Both together, most time first.
    rows: Vec<(String, i64)>,
    /// Hackatime's part of each row that has one.
    added: HashMap<String, i64>,
    /// How the person's Hackatime reading stands. `None`: not turned on, or
    /// the caller didn't ask for it.
    link: Option<crate::hackatime::Link>,
}

impl Combined {
    fn total(&self) -> i64 {
        self.rows.iter().map(|r| r.1).sum()
    }

    fn added_total(&self) -> i64 {
        self.added.values().sum()
    }

    /// Say on `v` which part of its `total_seconds` came from Hackatime. Only a
    /// caller with a program key is told why there may be none (`exact`).
    fn label(&self, v: &mut Value, exact: bool) {
        let Some(link) = &self.link else { return };
        let added = self.added_total();
        let status = if exact {
            link.status.as_str()
        } else {
            Status::PUBLIC
        };
        v["ember"] = json!({
            "ember_seconds": self.total() - added,
            "hackatime_seconds": added,
            "hackatime": status,
            "hackatime_partial": link.partial,
            "hackatime_checked_at": link.checked_at,
        });
    }

    fn label_project(&self, v: &mut Value, name: &str) {
        if self.link.is_some() {
            v["hackatime_seconds"] = json!(self.added.get(name).copied().unwrap_or(0));
        }
    }
}

/// The person's Hackatime link, if the caller said `hackatime=true`. Without
/// that every answer is Ember's own time, so no program approves Hackatime
/// hours by accident.
fn hackatime_link(
    conn: &Connection,
    user: i64,
    param: &Option<String>,
) -> Result<Option<crate::hackatime::Link>, (StatusCode, Json<Value>)> {
    if param.as_deref() != Some("true") {
        return Ok(None);
    }
    crate::hackatime::link(conn, user).map_err(internal)
}

/// First and last date, or `None` for no dates.
type Dates = Option<(String, String)>;

/// The first and last date whose time belongs in the range, for totals that
/// only come by the day: all of its dates, or, for a window, those whose
/// midpoint on the person's clock is inside it. `None` when there are none.
fn day_dates(
    conn: &Connection,
    user: i64,
    range: &Range,
) -> Result<Dates, (StatusCode, Json<Value>)> {
    let Some((from, to)) = range.window else {
        return Ok(Some((range.from.clone(), range.to.clone())));
    };
    let offset = i64::from(db::user_offset(conn, user).map_err(internal)?) * 60;
    // Day `d` has its midpoint at d * 86400 - offset + 43200.
    let day_at = |t: i64| (t + offset - 43_200 + 86_399).div_euclid(86_400);
    let (first, after) = (day_at(from), day_at(to));
    Ok((first < after).then(|| (date_of(first), date_of(after - 1))))
}

fn combined(
    conn: &Connection,
    user: i64,
    range: &Range,
    only: &[String],
    exact: bool,
    param: &Option<String>,
) -> Result<Combined, (StatusCode, Json<Value>)> {
    let mut rows = rows_in(conn, user, range, only, exact)?;
    let link = hackatime_link(conn, user, param)?;
    let mut added = HashMap::new();
    if link.is_some() {
        // Hackatime's totals are whole days: in a window a day goes where its
        // midpoint is, so windows that meet never both take it.
        let more = match day_dates(conn, user, range)? {
            Some((from, to)) => {
                crate::hackatime::by_project(conn, user, &from, &to, only).map_err(internal)?
            }
            None => Vec::new(),
        };
        for (project, secs) in more {
            match rows.iter_mut().find(|r| r.0 == project) {
                Some(row) => row.1 += secs,
                None => rows.push((project.clone(), secs)),
            }
            added.insert(project, secs);
        }
        rows.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    }
    Ok(Combined { rows, added, link })
}

/// The account for a username (any case) and nothing else. Public routes use
/// this, so a Slack id or Hack Club id can never unmask an account. A
/// suspended account is "not found", like no account.
fn user_or_404(conn: &Connection, name: &str) -> Result<(i64, String), (StatusCode, Json<Value>)> {
    let name = name.trim().to_lowercase();
    let id = db::user_id(conn, &name)
        .map_err(internal)?
        .ok_or(fail(StatusCode::NOT_FOUND, "User not found"))?;
    if db::is_suspended(conn, id).map_err(internal)? {
        return Err(fail(StatusCode::NOT_FOUND, "User not found"));
    }
    Ok((id, name))
}

/// The account a public route asks about. With a program key it may also be a
/// Slack id or Hack Club id, which Hackatime takes on the same routes; the key
/// could already look those up. Never a number: Ember's ids aren't Hackatime's.
fn account(
    conn: &Connection,
    headers: &HeaderMap,
    ident: &str,
) -> Result<(i64, String), (StatusCode, Json<Value>)> {
    if let Some(key) = bearer(headers) {
        let valid = db::program_for_key(conn, key).map_err(internal)?.is_some();
        // A program whose key was revoked must hear so, not read every Slack
        // id as someone who doesn't use Ember.
        if !valid && key.starts_with("ember_pk_") {
            return Err(fail(StatusCode::UNAUTHORIZED, "unknown or revoked key"));
        }
        if valid {
            let by_id = db::user_for_slack(conn, ident.trim()).map_err(internal)?;
            let by_id = match by_id {
                Some(found) => Some(found),
                None => db::user_for_hc(conn, ident.trim()).map_err(internal)?,
            };
            if let Some((user, username)) = by_id {
                if db::is_suspended(conn, user).map_err(internal)? {
                    return Err(fail(StatusCode::NOT_FOUND, "User not found"));
                }
                return Ok((user, username));
            }
        }
    }
    user_or_404(conn, ident)
}

/// For program-key routes: a username, Slack id, Hack Club id or numeric id
/// (like Hackatime's `lookup_by_identifier`), with the account's username.
fn user_by_any_id(
    conn: &Connection,
    ident: &str,
) -> Result<(i64, String), (StatusCode, Json<Value>)> {
    db::user_by_identifier(conn, ident.trim())
        .map_err(internal)?
        .ok_or(fail(StatusCode::NOT_FOUND, "User not found"))
}

/// Hackatime's `trust_factor`: `{trust_level, trust_value}` with blue 0
/// (unscored), red 1 (convicted), green 2 (trusted). Ember maps its receipts:
///
/// - red: a receipt's log chain is broken (the log was edited or has gaps);
/// - green: a receipt with no holds that the server's own seals back (it has
///   verified time and at least one valid seal);
/// - blue: everything else, including no receipts yet and held receipts.
///
/// Hackatime's hidden fourth level, yellow, shows as blue there too.
fn trust_of(reviews: &[(i64, String)]) -> (&'static str, i64) {
    let parsed: Vec<(i64, Value)> = reviews
        .iter()
        .map(|(secs, text)| (*secs, serde_json::from_str(text).unwrap_or(Value::Null)))
        .collect();
    if parsed
        .iter()
        .any(|(_, r)| r["review"]["chain_ok"] == json!(false))
    {
        return ("red", 1);
    }
    let backed = |(secs, r): &(i64, Value)| *secs > 0 && r["sealed"].as_i64().unwrap_or(0) > 0;
    if parsed.iter().any(backed) {
        ("green", 2)
    } else {
        ("blue", 0)
    }
}

fn trust_factor(conn: &Connection, user: i64) -> Result<Value, (StatusCode, Json<Value>)> {
    let reviews = db::receipt_reviews(conn, user).map_err(internal)?;
    let (level, value) = trust_of(&reviews);
    Ok(json!({ "trust_level": level, "trust_value": value }))
}

async fn user_trust(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(username): Path<String>,
) -> Reply {
    let conn = db::lock(&s.conn);
    let (user, _) = account(&conn, &headers, &username)?;
    Ok(Json(trust_factor(&conn, user)?).into_response())
}

// ---- GET /api/v1/users/{username}/stats ------------------------------------------

#[derive(Deserialize)]
struct StatsQuery {
    /// `true` adds the Hackatime time Ember didn't see.
    hackatime: Option<String>,
    start_date: Option<String>,
    end_date: Option<String>,
    start: Option<String>,
    end: Option<String>,
    /// Programs ask for `ai coding` alone to see how much of a total was AI.
    filter_by_category: Option<String>,
    features: Option<String>,
    filter_by_project: Option<String>,
    limit: Option<usize>,
    total_seconds: Option<String>,
}

/// The project rows of a stats answer, most time first. Private projects keep
/// their hours but show as "Private project", with no id or repo.
fn project_rows(
    conn: &Connection,
    user: i64,
    time: &Combined,
    private: &HashSet<String>,
    limit: usize,
) -> Result<Vec<Value>, (StatusCode, Json<Value>)> {
    let total = time.total();
    time.rows
        .iter()
        .take(limit)
        .map(|(name, secs)| {
            let more = extra(conn, user, name, private)?;
            let mut row = project_row(&shown(name, private), *secs, total, &more);
            time.label_project(&mut row, name);
            Ok(row)
        })
        .collect()
}

/// Everything Ember counts is the person's own coding, so a category filter
/// that leaves out `coding` matches nothing. Hackatime's `ai coding` is the
/// one that matters: programs take it off a total, and Ember's has none in it.
fn category_matches(filter: Option<&str>) -> bool {
    let wanted = split_list(filter);
    wanted.is_empty() || wanted.iter().any(|c| c.eq_ignore_ascii_case("coding"))
}

async fn user_stats(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(username): Path<String>,
    Query(q): Query<StatsQuery>,
) -> Reply {
    let range = range_from(
        q.start_date.as_deref().or(q.start.as_deref()),
        q.end_date.as_deref().or(q.end.as_deref()),
    )?;
    let conn = db::lock(&s.conn);
    let (user, username) = account(&conn, &headers, &username)?;
    let exact = crate::blocks::sees_exact_times(&conn, &headers, user).map_err(internal)?;
    let range = if exact { range } else { range.rounded() };
    let private = private_of(&conn, user)?;
    let only = public_filter(split_list(q.filter_by_project.as_deref()), &private);
    // A category filter that leaves out coding matches nothing, Hackatime
    // time included.
    let coding = category_matches(q.filter_by_category.as_deref());
    let time = if coding {
        combined(&conn, user, &range, &only, exact, &q.hackatime)?
    } else {
        Combined {
            rows: Vec::new(),
            added: HashMap::new(),
            link: None,
        }
    };
    let total = time.total();
    if q.total_seconds.as_deref() == Some("true") {
        let mut one = json!({ "total_seconds": total });
        time.label(&mut one, false);
        return Ok(Json(one).into_response());
    }

    let days = range.total_days();
    let average = if days == 0.0 {
        0.0
    } else {
        total as f64 / days
    };
    // Like Hackatime, `languages` is what you get when you ask for nothing.
    let features = split_list(q.features.as_deref());
    let has = |f: &str| {
        if features.is_empty() {
            f == "languages"
        } else {
            features.iter().any(|x| x == f)
        }
    };
    let mut data = json!({
        "username": username,
        "user_id": user.to_string(),
        "is_coding_activity_visible": true,
        "is_other_usage_visible": true,
        "status": "ok",
        "start": range.start_iso(),
        "end": range.end_iso(),
        "range": if range.open { "all_time" } else { "custom" },
        "human_readable_range": if range.open { "All Time" } else { "Custom" },
        "total_seconds": total,
        "daily_average": average,
        "human_readable_total": short_time_detailed(total),
        "human_readable_daily_average": short_time_detailed(average as i64),
        "streak": streak(&conn, user).map_err(internal)?,
        "verified_secs": if coding {
            db::verified_secs_in(&conn, user, &only, range.start_ts(), range.end_ts())
                .map_err(internal)?
        } else {
            0
        },
    });
    time.label(&mut data, false);
    if has("projects") {
        let limit = q.limit.filter(|l| *l > 0).unwrap_or(usize::MAX);
        data["projects"] = json!(project_rows(&conn, user, &time, &private, limit)?);
        if !only.is_empty() {
            // Ember has no overlapping heartbeats: its total is already unique.
            data["unique_total_seconds"] = json!(total);
        }
    }
    // Ember doesn't see languages; an empty list is the true answer.
    if has("languages") {
        data["languages"] = json!([]);
    }
    let trust = trust_factor(&conn, user)?;
    Ok(Json(json!({ "data": data, "trust_factor": trust })).into_response())
}

// ---- project lists --------------------------------------------------------------------

async fn user_projects(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(username): Path<String>,
) -> Reply {
    let conn = db::lock(&s.conn);
    let (user, _) = account(&conn, &headers, &username)?;
    let private = private_of(&conn, user)?;
    let all = db::project_names(&conn, user).map_err(internal)?;
    let names: Vec<String> = all.iter().map(|n| shown(n, &private)).collect();
    // `projects` is Hackatime's plain list of names. `project_list` adds id and repo.
    let list: Vec<Value> = all
        .iter()
        .map(|name| {
            let mut one = json!({ "name": shown(name, &private) });
            if let Some((id, repo)) = extra(&conn, user, name, &private)? {
                one["id"] = json!(id);
                one["repo_url"] = json!(repo);
            }
            Ok(one)
        })
        .collect::<Result<_, (StatusCode, Json<Value>)>>()?;
    Ok(Json(json!({ "projects": names, "project_list": list })).into_response())
}

#[derive(Deserialize)]
struct DetailsQuery {
    /// `true` adds the Hackatime time Ember didn't see.
    hackatime: Option<String>,
    start_date: Option<String>,
    end_date: Option<String>,
    start: Option<String>,
    end: Option<String>,
    projects: Option<String>,
}

impl DetailsQuery {
    fn range(&self) -> Result<Range, (StatusCode, Json<Value>)> {
        range_from(
            self.start_date.as_deref().or(self.start.as_deref()),
            self.end_date.as_deref().or(self.end.as_deref()),
        )
    }
}

/// `{name, total_seconds, verified_secs, id, repo_url}` for each project that
/// has time in the range. A private project has no `id` or `repo_url`.
fn details(
    conn: &Connection,
    user: i64,
    range: &Range,
    only: &[String],
    exact: bool,
    hackatime: &Option<String>,
) -> Result<Vec<Value>, (StatusCode, Json<Value>)> {
    let private = private_of(conn, user)?;
    let only = public_filter(only.to_vec(), &private);
    let time = combined(conn, user, range, &only, exact, hackatime)?;
    time.rows
        .iter()
        .map(|(name, secs)| {
            let verified = db::verified_secs_in(
                conn,
                user,
                std::slice::from_ref(name),
                range.start_ts(),
                range.end_ts(),
            )
            .map_err(internal)?;
            let mut one = json!({
                "name": shown(name, &private),
                "total_seconds": secs,
                "verified_secs": verified,
            });
            time.label_project(&mut one, name);
            if let Some((id, repo)) = extra(conn, user, name, &private)? {
                one["id"] = json!(id);
                one["repo_url"] = json!(repo);
            }
            Ok(one)
        })
        .collect()
}

async fn user_projects_details(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(username): Path<String>,
    Query(q): Query<DetailsQuery>,
) -> Reply {
    let range = q.range()?;
    let only = split_list(q.projects.as_deref());
    let conn = db::lock(&s.conn);
    let (user, _) = account(&conn, &headers, &username)?;
    let exact = crate::blocks::sees_exact_times(&conn, &headers, user).map_err(internal)?;
    let range = if exact { range } else { range.rounded() };
    let list = details(&conn, user, &range, &only, exact, &q.hackatime)?;
    Ok(Json(json!({ "projects": list })).into_response())
}

async fn user_project(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path((username, project)): Path<(String, String)>,
    Query(q): Query<DetailsQuery>,
) -> Reply {
    let range = q.range()?;
    let conn = db::lock(&s.conn);
    let (user, _) = account(&conn, &headers, &username)?;
    let exact = crate::blocks::sees_exact_times(&conn, &headers, user).map_err(internal)?;
    let range = if exact { range } else { range.rounded() };
    let mut list = details(&conn, user, &range, &[project], exact, &q.hackatime)?;
    match list.pop() {
        Some(one) => Ok(Json(one).into_response()),
        None => Err(fail(StatusCode::NOT_FOUND, "No time on that project")),
    }
}

// ---- GET /api/summary (WakaTime style) ----------------------------------------------------

#[derive(Deserialize)]
struct SummaryQuery {
    /// `true` adds the Hackatime time Ember didn't see.
    hackatime: Option<String>,
    user: Option<String>,
    user_id: Option<String>,
    interval: Option<String>,
    range: Option<String>,
    from: Option<String>,
    start: Option<String>,
    to: Option<String>,
    end: Option<String>,
}

fn split_ymd(day: i64) -> (i64, i64, i64) {
    let d = date_of(day);
    let n = |r: std::ops::Range<usize>| d[r].parse().unwrap_or(1);
    (n(0..4), n(5..7), n(8..10))
}

fn days_in_month(y: i64, m: i64) -> i64 {
    let next = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    let first = |(y, m): (i64, i64)| day_number(&format!("{y:04}-{m:02}-01")).unwrap_or(0);
    first(next) - first((y, m))
}

fn from_ymd(y: i64, m: i64, d: i64) -> i64 {
    day_number(&format!("{y:04}-{m:02}-01")).unwrap_or(0) + d - 1
}

/// The same day `n` months back; a short month clamps (31 March - 1 month = 28 Feb).
fn months_back(day: i64, n: i64) -> i64 {
    let (y, m, d) = split_ymd(day);
    let index = y * 12 + (m - 1) - n;
    let (ny, nm) = (index.div_euclid(12), index.rem_euclid(12) + 1);
    from_ymd(ny, nm, d.min(days_in_month(ny, nm)))
}

/// Inclusive first and last day (day numbers) for a WakaTime interval name.
/// Same names as Hackatime; anything else means today.
fn interval_days(name: Option<&str>, today: i64) -> (i64, i64) {
    let (y, m, _) = split_ymd(today);
    let month_start = from_ymd(y, m, 1);
    let month_end = from_ymd(y, m, days_in_month(y, m));
    // 1970-01-01 was a Thursday; weeks start on Monday.
    let week_start = today - (today + 3).rem_euclid(7);
    match name {
        Some("yesterday") => (today - 1, today - 1),
        Some("week" | "7_days") => (week_start, week_start + 6),
        Some("last_7_days") => (today - 7, today),
        Some("month" | "30_days") => (month_start, month_end),
        Some("last_30_days") => (today - 30, today),
        Some("6_months") => (months_back(month_start, 5), month_end),
        Some("last_6_months") => (months_back(today, 6), today),
        Some("year" | "12_months") => (from_ymd(y, 1, 1), from_ymd(y, 12, 31)),
        Some("last_12_months" | "last_year") => (months_back(today, 12), today),
        None | Some("any" | "all_time") => (0, today),
        _ => (today, today),
    }
}

async fn summary(
    State(s): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<SummaryQuery>,
) -> Reply {
    let who = q.user_id.as_deref().or(q.user.as_deref()).unwrap_or("");
    if who.is_empty() {
        return Err(fail(
            StatusCode::BAD_REQUEST,
            "Missing required parameter: user_id",
        ));
    }
    let from = q.from.as_deref().or(q.start.as_deref()).unwrap_or("");
    let to = q.to.as_deref().or(q.end.as_deref()).unwrap_or("");
    let range = if !from.is_empty() && !to.is_empty() {
        range_from(Some(from), Some(to))
            .map_err(|_| fail(StatusCode::BAD_REQUEST, "Invalid date range"))?
    } else {
        let name = q.interval.as_deref().or(q.range.as_deref());
        let (a, b) = interval_days(name, now().div_euclid(86_400));
        Range {
            from: date_of(a),
            to: date_of(b),
            open: false,
            window: None,
            no_end: false,
        }
    };
    let conn = db::lock(&s.conn);
    let (user, _) = account(&conn, &headers, who)?;
    let exact = crate::blocks::sees_exact_times(&conn, &headers, user).map_err(internal)?;
    let range = if exact { range } else { range.rounded() };
    let time = combined(&conn, user, &range, &[], exact, &q.hackatime)?;
    let private = private_of(&conn, user)?;
    // Hackatime's rows are `{key, total}`; `id` and `repo_url` are extras.
    let projects: Vec<Value> = time
        .rows
        .iter()
        .map(|(name, secs)| {
            let mut one = json!({ "key": shown(name, &private), "total": secs });
            time.label_project(&mut one, name);
            if let Some((id, repo)) = extra(&conn, user, name, &private)? {
                one["id"] = json!(id);
                one["repo_url"] = json!(repo);
            }
            Ok(one)
        })
        .collect::<Result<_, (StatusCode, Json<Value>)>>()?;
    let mut out = json!({
        "user_id": who,
        "from": range.start_iso(),
        "to": range.end_iso(),
        "projects": projects,
        "languages": [],
        "editors": {},
        "operating_systems": {},
        "machines": {},
        "categories": {},
        "branches": {},
        "entities": {},
        "labels": {},
    });
    time.label(&mut out, false);
    Ok(Json(out).into_response())
}

// ---- GET /api/hackatime/v1/users/{id}/summaries (WakaTime daily summaries) ----------------------

#[derive(Deserialize)]
struct DailyQuery {
    /// `true` adds the Hackatime time Ember didn't see.
    hackatime: Option<String>,
    start: Option<String>,
    end: Option<String>,
    project: Option<String>,
}

const DAILY_MAX_DAYS: i64 = 366;

/// Hackatime's `duration`: the same seven fields for every total.
fn duration(secs: i64) -> Value {
    json!({
        "total_seconds": secs,
        "hours": secs / 3600,
        "minutes": secs % 3600 / 60,
        "seconds": secs % 60,
        "digital": digital_time(secs),
        "decimal": format!("{:.2}", secs as f64 / 3600.0),
        "text": duration_text(secs),
    })
}

/// Hackatime's `summary_date_text`: Today, Yesterday, or `December 04, 2026`.
fn date_text(day: i64, today: i64) -> String {
    const MONTHS: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    match today - day {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        _ => {
            let (y, m, d) = split_ymd(day);
            format!("{} {d:02}, {y}", MONTHS[(m - 1) as usize])
        }
    }
}

/// One day of Hackatime's `build_daily_summary`. Fields Ember can't see are `[]`.
fn daily_entry(
    date: &str,
    today: i64,
    projects: &[(String, i64)],
    private: &HashSet<String>,
) -> Value {
    let day = day_number(date).unwrap_or(0);
    let total: i64 = projects.iter().map(|p| p.1).sum();
    // Several private projects share one name, so add them up.
    let mut shown_rows: Vec<(String, i64)> = Vec::new();
    for (name, secs) in projects {
        let name = shown(name, private);
        match shown_rows.iter_mut().find(|r| r.0 == name) {
            Some(row) => row.1 += secs,
            None => shown_rows.push((name, *secs)),
        }
    }
    shown_rows.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let rows: Vec<Value> = shown_rows
        .iter()
        .filter(|(_, secs)| *secs > 0)
        .map(|(name, secs)| {
            let mut one = duration(*secs);
            one["name"] = json!(name);
            one["percent"] = json!(percent(*secs, total));
            one
        })
        .collect();
    json!({
        "grand_total": duration(total),
        "branches": [], "categories": [], "dependencies": [], "editors": [],
        "entities": [], "languages": [], "machines": [], "operating_systems": [],
        "projects": rows,
        "range": {
            "date": date,
            "start": format!("{date}T00:00:00Z"),
            "end": format!("{date}T23:59:59Z"),
            "text": date_text(day, today),
            "timezone": "UTC",
        },
    })
}

async fn daily_summaries(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(q): Query<DailyQuery>,
) -> Reply {
    let today = now().div_euclid(86_400);
    let range = range_from(
        q.start.as_deref().or(Some(&date_of(today))),
        q.end.as_deref().or(Some(&date_of(today))),
    )?;
    let (first, last) = (
        day_number(&range.from).unwrap_or(0),
        day_number(&range.to).unwrap_or(0),
    );
    if last - first + 1 > DAILY_MAX_DAYS {
        return Err(fail(StatusCode::BAD_REQUEST, "at most 366 days per call"));
    }
    let conn = db::lock(&s.conn);
    // `current` is the account that owns the token; any other id is looked up like stats.
    let user = if id == "current" {
        let token = api_token(&headers).ok_or(fail(StatusCode::UNAUTHORIZED, "missing token"))?;
        db::user_for_token(&conn, &token)
            .map_err(internal)?
            .ok_or(fail(StatusCode::UNAUTHORIZED, "unknown token"))?
            .0
    } else {
        account(&conn, &headers, &id)?.0
    };
    let private = private_of(&conn, user)?;
    let only = public_filter(split_list(q.project.as_deref()), &private);
    let mut rows =
        db::project_day_secs(&conn, user, &range.from, &range.to, &only).map_err(internal)?;
    let linked = hackatime_link(&conn, user, &q.hackatime)?.is_some();
    let mut added: HashMap<String, i64> = HashMap::new();
    if linked {
        let pieces = crate::hackatime::pieces(&conn, user, &range.from, &range.to);
        for p in pieces.map_err(internal)? {
            if !only.is_empty() && !only.contains(&p.project) {
                continue;
            }
            *added.entry(p.date.clone()).or_default() += p.secs();
            let same = |r: &&mut (String, String, i64)| r.0 == p.date && r.1 == p.project;
            match rows.iter_mut().find(same) {
                Some(row) => row.2 += p.secs(),
                None => rows.push((p.date.clone(), p.project.clone(), p.secs())),
            }
        }
    }

    let data: Vec<Value> = (first..=last)
        .map(|day| {
            let date = date_of(day);
            let of_day: Vec<(String, i64)> = rows
                .iter()
                .filter(|r| r.0 == date)
                .map(|r| (r.1.clone(), r.2))
                .collect();
            let mut entry = daily_entry(&date, today, &of_day, &private);
            if linked {
                entry["hackatime_seconds"] = json!(added.get(&date).copied().unwrap_or(0));
            }
            entry
        })
        .collect();
    let seconds_of = |d: &Value| d["grand_total"]["total_seconds"].as_i64().unwrap_or(0);
    let total: i64 = data.iter().map(seconds_of).sum();
    let active = data.iter().filter(|d| seconds_of(d) > 0).count() as i64;
    let length = data.len() as i64;
    let average = total / length;
    let mut cumulative = duration(total);
    cumulative["seconds"] = cumulative["total_seconds"].take();
    cumulative
        .as_object_mut()
        .map(|o| o.remove("total_seconds"));
    if linked {
        let more: i64 = added.values().sum();
        cumulative["ember_seconds"] = json!(total - more);
        cumulative["hackatime_seconds"] = json!(more);
    }
    Ok(Json(json!({
        "data": data,
        "cumulative_total": cumulative,
        "daily_average": {
            "holidays": length - active,
            "days_including_holidays": length,
            "days_minus_holidays": active,
            "seconds": average,
            "seconds_including_other_language": average,
            "text": duration_text(average),
            "text_including_other_language": duration_text(average),
        },
        "start": range.from,
        "end": range.to,
    }))
    .into_response())
}

// ---- program-key routes ------------------------------------------------------------------------

/// The identity fields only program-key routes show: Hackatime's names for the
/// Hack Club id (`hca_id`) and the Slack id (`slack_uid`).
fn identity_fields(conn: &Connection, user: i64) -> Result<Value, (StatusCode, Json<Value>)> {
    let (hca, slack) = db::identity_of(conn, user).map_err(internal)?;
    Ok(json!({ "user_id": user, "hca_id": hca, "slack_uid": slack }))
}

#[derive(Deserialize)]
struct TotalQuery {
    /// `true` adds the Hackatime time Ember didn't see.
    hackatime: Option<String>,
    start_date: Option<String>,
    end_date: Option<String>,
    username: Option<String>,
    user_email: Option<String>,
    format: Option<String>,
}

/// Hackatime's `GET /api/v1/stats`: the plain-text number of seconds, for one
/// user or (without `username`) for everyone. `username` may also be a Slack
/// id, Hack Club id or numeric id. With `format=json` you get
/// `{total_seconds}` plus, for one user, `username`, `user_id`, `hca_id` and `slack_uid`.
async fn total_stats(
    State(s): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<TotalQuery>,
) -> Reply {
    program(&s, &headers)?;
    if q.user_email.is_some() {
        return Err(fail(
            StatusCode::BAD_REQUEST,
            "Ember keeps no email addresses; use username",
        ));
    }
    let range = range_from(q.start_date.as_deref(), q.end_date.as_deref())?;
    let conn = db::lock(&s.conn);
    let mut who = json!({});
    let total = match q.username.as_deref().filter(|u| !u.is_empty()) {
        Some(name) => {
            let (user, username) = user_by_any_id(&conn, name)?;
            who = identity_fields(&conn, user)?;
            who["username"] = json!(username);
            // A program key still sees the account, with no time.
            if db::is_suspended(&conn, user).map_err(internal)? {
                who["suspended"] = json!(true);
                0
            } else {
                let time = combined(&conn, user, &range, &[], true, &q.hackatime)?;
                time.label(&mut who, true);
                time.total()
            }
        }
        None => db::all_secs_between(&conn, &range.from, &range.to).map_err(internal)?,
    };
    if q.format.as_deref() == Some("json") {
        who["total_seconds"] = json!(total);
        return Ok(Json(who).into_response());
    }
    Ok(total.to_string().into_response())
}

/// Hackatime's `lookup_slack_uid`: `{user_id, slack_uid}` (plus `username` and
/// `hca_id`), or 404 with `{error, slack_uid}`.
async fn lookup_slack_uid(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(slack_uid): Path<String>,
) -> Reply {
    program(&s, &headers)?;
    let conn = db::lock(&s.conn);
    match db::user_for_slack(&conn, &slack_uid).map_err(internal)? {
        Some((user, username)) => {
            let mut one = identity_fields(&conn, user)?;
            one["username"] = json!(username);
            Ok(Json(one).into_response())
        }
        None => Err((
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "User not found", "slack_uid": slack_uid })),
        )),
    }
}

/// Hackatime's `lookup_email`. Ember keeps no email addresses (see
/// docs/privacy.md), so no address can match. The route exists so a program
/// that calls it gets a clear answer instead of a missing-route error. It
/// needs a program key, like the other lookups, and nothing is logged or kept.
async fn lookup_email(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(email): Path<String>,
) -> Reply {
    program(&s, &headers)?;
    Err((
        StatusCode::NOT_FOUND,
        Json(json!({
            "error": "User not found: Ember keeps no email addresses; use lookup_slack_uid or a username",
            "email": email,
        })),
    ))
}

#[derive(Deserialize)]
struct SpansQuery {
    /// `true` adds the Hackatime time Ember didn't see.
    hackatime: Option<String>,
    start_date: Option<String>,
    end_date: Option<String>,
    project: Option<String>,
    filter_by_project: Option<String>,
}

/// Hackatime's `heartbeats/spans`: when the credited time happened, as
/// `{spans: [{start_time, end_time, duration, project}]}` (unix seconds).
///
/// Ember has no heartbeats, so spans are its credited blocks (human time only,
/// never the AI alone). Like `/api/users/{u}/blocks`, the public gets times
/// rounded to 15 minutes; the account's own token or a program key gets exact
/// times, plus `tool` and `kind`. Private projects show as "Private project"
/// and can't be filtered by name.
async fn user_spans(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(username): Path<String>,
    Query(q): Query<SpansQuery>,
) -> Reply {
    let range = range_from(q.start_date.as_deref(), q.end_date.as_deref())?;
    let conn = db::lock(&s.conn);
    let (user, _) = account(&conn, &headers, &username)?;
    // Which spans a narrow window returns says when they start and end, so the
    // public's window is rounded before anything is looked up.
    let exact = crate::blocks::sees_exact_times(&conn, &headers, user).map_err(internal)?;
    let range = if exact { range } else { range.rounded() };
    let (start, after) = (range.start_ts(), range.end_ts() + 1);
    let mut only = split_list(q.filter_by_project.as_deref());
    only.extend(split_list(q.project.as_deref()));
    let private = db::private_projects(&conn, user).map_err(internal)?;
    let max = crate::blocks::MAX_BLOCKS;
    // A window rounded down to nothing holds nothing.
    let mut rows = if start < after {
        crate::blocks::between(&conn, user, start, after, max + 1).map_err(internal)?
    } else {
        Vec::new()
    };
    let truncated = rows.len() > max;
    rows.truncate(max);
    // Programs add up span durations, so time the AI ran alone (shown on
    // profiles, never credited) must not be a span.
    rows.retain(|r| r.4 != ember_core::BlockKind::Agent.as_str());
    if start < after && hackatime_link(&conn, user, &q.hackatime)?.is_some() {
        // Pieces are read by the person's own dates; in a window, those are the
        // dates it touches, and only what overlaps it is kept.
        let (first, last) = if range.window.is_some() {
            let offset = i64::from(db::user_offset(&conn, user).map_err(internal)?) * 60;
            let date = |t: i64| date_of((t + offset).div_euclid(86_400));
            (date(start), date(after - 1))
        } else {
            (range.from.clone(), range.to.clone())
        };
        let pieces = crate::hackatime::pieces(&conn, user, &first, &last);
        let from = |s: &str| s.to_string();
        rows.extend(
            pieces
                .map_err(internal)?
                .into_iter()
                .filter(|p| range.window.is_none() || (p.end > start && p.start < after))
                .map(|p| (p.start, p.end, p.project, from(HACKATIME), from(HACKATIME))),
        );
        rows.sort_by_key(|r| (r.0, r.1));
    }
    if !exact {
        rows = crate::blocks::blur(rows);
    }
    let spans: Vec<Value> = rows
        .into_iter()
        .filter(|r| only.is_empty() || (!private.contains(&r.2) && only.contains(&r.2)))
        .map(|(start, end, project, tool, kind)| {
            let project = if private.contains(&project) {
                crate::blocks::PRIVATE_NAME.to_string()
            } else {
                project
            };
            let mut one = json!({
                "start_time": start, "end_time": end,
                "duration": end - start, "project": project,
            });
            if kind == HACKATIME {
                one["source"] = json!(HACKATIME);
            }
            if exact {
                one["tool"] = json!(tool);
                one["kind"] = json!(kind);
            }
            one
        })
        .collect();
    Ok(Json(json!({
        "start_date": range.start_iso(),
        "end_date": range.end_iso(),
        "precision": if exact { "exact" } else { "15min" },
        "truncated": truncated,
        "spans": spans,
    }))
    .into_response())
}

#[derive(Deserialize)]
struct BulkQuery {
    /// `true` adds the Hackatime time Ember didn't see.
    hackatime: Option<String>,
    usernames: Option<String>,
    start_date: Option<String>,
    end_date: Option<String>,
    filter_by_project: Option<String>,
}

const BULK_MAX: usize = 200;

/// Many users in one call (up to 200): each one's credited and verified time,
/// trust factor, identity and a per-project breakdown. Each name may be a
/// username, Slack id, Hack Club id or numeric id. Ones that don't exist are
/// listed, as given, in `not_found`.
async fn bulk_stats(
    State(s): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<BulkQuery>,
) -> Reply {
    program(&s, &headers)?;
    let names = split_list(q.usernames.as_deref());
    if names.is_empty() {
        return Err(fail(StatusCode::BAD_REQUEST, "usernames is required"));
    }
    if names.len() > BULK_MAX {
        return Err(fail(
            StatusCode::BAD_REQUEST,
            &format!("at most {BULK_MAX} usernames per call"),
        ));
    }
    let range = range_from(q.start_date.as_deref(), q.end_date.as_deref())?;
    let only = split_list(q.filter_by_project.as_deref());
    let conn = db::lock(&s.conn);
    let (mut users, mut missing) = (Vec::new(), Vec::new());
    for given in names {
        let Some((user, username)) = db::user_by_identifier(&conn, &given).map_err(internal)?
        else {
            missing.push(given);
            continue;
        };
        if db::is_suspended(&conn, user).map_err(internal)? {
            let mut one = identity_fields(&conn, user)?;
            one["username"] = json!(username);
            one["total_seconds"] = json!(0);
            one["verified_secs"] = json!(0);
            one["projects"] = json!([]);
            one["suspended"] = json!(true);
            users.push(one);
            continue;
        }
        let private = private_of(&conn, user)?;
        let only = public_filter(only.clone(), &private);
        let time = combined(&conn, user, &range, &only, true, &q.hackatime)?;
        let verified = db::verified_secs_in(&conn, user, &only, range.start_ts(), range.end_ts())
            .map_err(internal)?;
        let mut one = identity_fields(&conn, user)?;
        one["username"] = json!(username);
        one["total_seconds"] = json!(time.total());
        time.label(&mut one, true);
        one["verified_secs"] = json!(verified);
        one["trust_factor"] = trust_factor(&conn, user)?;
        one["projects"] = json!(project_rows(&conn, user, &time, &private, usize::MAX)?);
        one["suspended"] = json!(false);
        users.push(one);
    }
    Ok(Json(json!({
        "start": range.start_iso(),
        "end": range.end_iso(),
        "users": users,
        "not_found": missing,
    }))
    .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::router;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    const HEAD: &str = "9e6cc4d7dfb19749be3808b07b230d2e67781686b1ac0dec606dc7f33739461c";

    async fn get_as(app: &Router, uri: &str, key: Option<&str>) -> (StatusCode, String) {
        let mut req = Request::builder().method("GET").uri(uri);
        if let Some(k) = key {
            req = req.header("authorization", format!("Bearer {k}"));
        }
        let res = app
            .clone()
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    async fn get_json(app: &Router, uri: &str, key: Option<&str>) -> (StatusCode, Value) {
        let (code, body) = get_as(app, uri, key).await;
        (code, serde_json::from_str(&body).unwrap_or(Value::Null))
    }

    async fn post(
        app: &Router,
        uri: &str,
        token: Option<&str>,
        body: Value,
    ) -> (StatusCode, Value) {
        let mut req = Request::builder()
            .method("POST")
            .uri(uri)
            .header("content-type", "application/json");
        if let Some(t) = token {
            req = req.header("authorization", format!("Bearer {t}"));
        }
        let res = app
            .clone()
            .oneshot(req.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    fn day_ago(n: i64) -> String {
        ember_core::utc_date(now() - n * 86_400)
    }

    /// An app with a key for program "sleepover", and users luke (my-game 3600
    /// today + 1800 yesterday, site 600 today) and ada (lab 900 today).
    async fn setup() -> (Router, String) {
        let (app, key, _) = setup_state().await;
        (app, key)
    }

    /// `setup()`, also handing back the state so tests can reach the database.
    async fn setup_state() -> (Router, String, AppState) {
        let conn = db::open(":memory:").unwrap();
        let key = "ember_pk_testkey";
        db::create_program_key(&conn, "sleepover", key, 0).unwrap();
        let state = AppState::new(conn, true);
        let app = router(state.clone());
        for (name, rows) in [
            (
                "luke",
                vec![(0, "my-game", 3600), (1, "my-game", 1800), (0, "site", 600)],
            ),
            ("ada", vec![(0, "lab", 900)]),
        ] {
            let (_, v) = post(&app, "/api/signup", None, json!({ "username": name })).await;
            let token = v["token"].as_str().unwrap().to_string();
            let days: Vec<Value> = rows
                .iter()
                .map(|(ago, project, secs)| {
                    json!({"date": day_ago(*ago), "project": project, "credited_secs": secs,
                           "inferred_secs": 0, "agent_alone_secs": 5000, "prompts": 3,
                           "generic_prompts": 0})
                })
                .collect();
            let (code, v) = post(
                &app,
                "/api/sync",
                Some(&token),
                json!({"ledger_entries": 5, "ledger_head": HEAD, "days": days}),
            )
            .await;
            assert_eq!(code, StatusCode::OK, "{v}");
        }
        (app, key.to_string(), state)
    }

    #[tokio::test]
    async fn stats_default_has_totals_and_no_agent_time() {
        let (app, _) = setup().await;
        let (code, v) = get_json(&app, "/api/v1/users/luke/stats", None).await;
        assert_eq!(code, StatusCode::OK);
        let d = &v["data"];
        assert_eq!(
            d["total_seconds"], 6000,
            "credited only, not the AI's 5000s"
        );
        assert_eq!(d["username"], "luke");
        assert_eq!(d["status"], "ok");
        assert_eq!(d["range"], "all_time");
        assert_eq!(d["streak"], 2);
        assert_eq!(d["verified_secs"], 0);
        assert_eq!(d["human_readable_total"], "1h 40m");
        assert!(d.get("projects").is_none(), "projects only when asked for");
        assert!(d.get("agent_alone_secs").is_none());
    }

    #[tokio::test]
    async fn stats_projects_filter_and_range() {
        let (app, _) = setup().await;
        let uri = "/api/v1/users/luke/stats?features=projects";
        let (_, v) = get_json(&app, uri, None).await;
        let p = v["data"]["projects"].as_array().unwrap();
        assert_eq!(p.len(), 2);
        assert_eq!(p[0]["name"], "my-game");
        assert_eq!(p[0]["total_seconds"], 5400);
        assert_eq!(p[0]["hours"], 1);
        assert_eq!(p[0]["minutes"], 30);
        assert_eq!(p[0]["percent"], 90.0);
        assert!(v["data"].get("unique_total_seconds").is_none());

        let uri = format!("{uri}&filter_by_project=site,nope&limit=5");
        let (_, v) = get_json(&app, &uri, None).await;
        assert_eq!(v["data"]["total_seconds"], 600);
        assert_eq!(v["data"]["unique_total_seconds"], 600);
        assert_eq!(v["data"]["projects"].as_array().unwrap().len(), 1);

        // Today only: yesterday's 1800s drops out. Full timestamps work too.
        let today = day_ago(0);
        let uri = format!("/api/v1/users/luke/stats?start_date={today}&end_date={today}T23:59:59Z");
        let (_, v) = get_json(&app, &uri, None).await;
        assert_eq!(v["data"]["total_seconds"], 4200);
        assert_eq!(v["data"]["range"], "custom");
        assert_eq!(v["data"]["start"], format!("{today}T00:00:00Z"));
        // Hackatime divides by (end - start) / 86400, with the end at 23:59:59.
        let avg = v["data"]["daily_average"].as_f64().unwrap();
        assert!((avg - 4200.0 * 86_400.0 / 86_399.0).abs() < 1e-6, "{avg}");

        let (_, v) = get_json(&app, "/api/v1/users/luke/stats?total_seconds=true", None).await;
        assert_eq!(v, json!({ "total_seconds": 6000 }));

        let (_, v) = get_json(&app, "/api/v1/users/luke/stats?features=languages", None).await;
        assert_eq!(v["data"]["languages"], json!([]));
    }

    #[tokio::test]
    async fn stats_errors() {
        let (app, _) = setup().await;
        let (code, v) = get_json(&app, "/api/v1/users/ghost/stats", None).await;
        assert_eq!(code, StatusCode::NOT_FOUND);
        assert_eq!(v["error"], "User not found");
        let (code, v) = get_json(&app, "/api/v1/users/luke/stats?start_date=banana", None).await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
        assert_eq!(v["error"], "Invalid start_date");
        let uri = "/api/v1/users/luke/stats?start_date=2026-12-02&end_date=2026-12-01";
        assert_eq!(get_json(&app, uri, None).await.0, StatusCode::BAD_REQUEST);
        // Names are case-insensitive, like sign-up.
        let (code, _) = get_json(&app, "/api/v1/users/LUKE/stats", None).await;
        assert_eq!(code, StatusCode::OK);
    }

    #[tokio::test]
    async fn verified_secs_counts_receipts_in_range() {
        let conn = db::open(":memory:").unwrap();
        db::create_user(&conn, "luke", "tok", 0).unwrap();
        let user = db::user_id(&conn, "luke").unwrap().unwrap();
        let sub = |id: &'static str, project: &'static str, from: i64, to: i64, secs: i64| {
            db::NewSubmission {
                id,
                user,
                project,
                claimed_secs: secs,
                receipt: "{}",
                review: "{}",
                from,
                to,
                verified_secs: secs,
                first_ts: from,
                last_ts: to,
                intervals: None,
                verified_intervals: None,
            }
        };
        let t = now();
        db::save_submission(&conn, &sub("a", "my-game", t - 7200, t - 3600, 3000), t).unwrap();
        db::save_submission(&conn, &sub("b", "site", t - 7200, t - 3600, 500), t).unwrap();
        db::save_submission(&conn, &sub("c", "old", 10, 20, 999), t).unwrap();
        let app = router(AppState::new(conn, false));

        // "a" and "b" sit in the last two hours, so they may straddle midnight:
        // ask for the whole of both days.
        let (d1, d2) = (ember_core::utc_date(t - 7200), ember_core::utc_date(t));
        let uri = format!("/api/v1/users/luke/stats?start_date={d1}&end_date={d2}");
        let (_, v) = get_json(&app, &uri, None).await;
        assert_eq!(v["data"]["verified_secs"], 3500);

        // The default range reaches back 10 years, so the 1970 receipt is outside it.
        let (_, v) = get_json(&app, "/api/v1/users/luke/stats", None).await;
        assert_eq!(v["data"]["verified_secs"], 3500);
        let uri = "/api/v1/users/luke/stats?start_date=1970-01-01";
        let (_, v) = get_json(&app, uri, None).await;
        assert_eq!(v["data"]["verified_secs"], 4499);
        let (_, v) = get_json(
            &app,
            "/api/v1/users/luke/stats?filter_by_project=site",
            None,
        )
        .await;
        assert_eq!(v["data"]["verified_secs"], 500);
    }

    #[tokio::test]
    async fn project_endpoints() {
        let (app, _) = setup().await;
        let (_, v) = get_json(&app, "/api/v1/users/luke/projects", None).await;
        assert_eq!(v["projects"], json!(["my-game", "site"]));
        assert_eq!(v["project_list"][0]["name"], "my-game");
        assert!(v["project_list"][0]["id"].as_i64().unwrap() > 0);

        let (_, v) = get_json(&app, "/api/v1/users/luke/projects/details", None).await;
        assert_eq!(v["projects"][0]["name"], "my-game");
        assert_eq!(v["projects"][0]["total_seconds"], 5400);
        assert_eq!(v["projects"][0]["verified_secs"], 0);

        let (_, v) = get_json(
            &app,
            "/api/v1/users/luke/projects/details?projects=site",
            None,
        )
        .await;
        assert_eq!(v["projects"].as_array().unwrap().len(), 1);

        let (code, v) = get_json(&app, "/api/v1/users/luke/project/site", None).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(v["total_seconds"], 600);
        let (code, _) = get_json(&app, "/api/v1/users/luke/project/nope", None).await;
        assert_eq!(code, StatusCode::NOT_FOUND);
        let (code, _) = get_json(&app, "/api/v1/users/ghost/projects", None).await;
        assert_eq!(code, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn summary_matches_wakatime_shape() {
        let (app, _) = setup().await;
        let (code, v) = get_json(&app, "/api/summary?user=luke&interval=today", None).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(v["user_id"], "luke");
        let rows: Vec<(&str, i64)> = v["projects"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| (r["key"].as_str().unwrap(), r["total"].as_i64().unwrap()))
            .collect();
        assert_eq!(rows, [("my-game", 3600), ("site", 600)]);
        assert_eq!(v["editors"], json!({}));
        assert_eq!(v["from"], format!("{}T00:00:00Z", day_ago(0)));

        let (_, v) = get_json(&app, "/api/summary?user_id=luke&range=last_7_days", None).await;
        assert_eq!(v["projects"][0]["total"], 5400);

        let uri = format!(
            "/api/summary?user=luke&from={}&to={}",
            day_ago(1),
            day_ago(1)
        );
        let (_, v) = get_json(&app, &uri, None).await;
        assert_eq!(v["projects"].as_array().unwrap().len(), 1);
        assert_eq!(v["projects"][0]["key"], "my-game");
        assert_eq!(v["projects"][0]["total"], 1800);

        let (code, _) = get_json(&app, "/api/summary", None).await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
        let (code, _) = get_json(&app, "/api/summary?user=ghost", None).await;
        assert_eq!(code, StatusCode::NOT_FOUND);
    }

    #[test]
    fn interval_names_pick_the_right_days() {
        // 2026-12-04 is a Friday.
        let today = day_number("2026-12-04").unwrap();
        let span = |n| {
            let (a, b) = interval_days(Some(n), today);
            (date_of(a), date_of(b))
        };
        assert_eq!(span("today"), ("2026-12-04".into(), "2026-12-04".into()));
        assert_eq!(span("yesterday").0, "2026-12-03");
        assert_eq!(span("week"), ("2026-11-30".into(), "2026-12-06".into()));
        assert_eq!(span("month"), ("2026-12-01".into(), "2026-12-31".into()));
        assert_eq!(span("year"), ("2026-01-01".into(), "2026-12-31".into()));
        assert_eq!(span("last_7_days").0, "2026-11-27");
        assert_eq!(span("6_months").0, "2026-07-01");
        assert_eq!(span("last_6_months").0, "2026-06-04");
        assert_eq!(span("last_12_months").0, "2025-12-04");
        assert_eq!(interval_days(None, today).0, 0);
        assert_eq!(
            months_back(day_number("2026-03-31").unwrap(), 1),
            day_number("2026-02-28").unwrap()
        );
    }

    #[tokio::test]
    async fn program_routes_need_a_key() {
        let (app, key) = setup().await;
        for uri in [
            "/api/v1/stats",
            "/api/v1/programs/users/stats?usernames=luke",
        ] {
            assert_eq!(get_as(&app, uri, None).await.0, StatusCode::UNAUTHORIZED);
            assert_eq!(
                get_as(&app, uri, Some("ember_pk_wrong")).await.0,
                StatusCode::UNAUTHORIZED
            );
            assert_eq!(
                get_as(&app, uri, Some(&key)).await.0,
                StatusCode::OK,
                "{uri}"
            );
        }
    }

    #[tokio::test]
    async fn a_user_token_is_not_a_program_key() {
        let (app, _) = setup().await;
        let (_, v) = post(&app, "/api/signup", None, json!({"username": "sly"})).await;
        let token = v["token"].as_str().unwrap();
        let (code, _) = get_as(&app, "/api/v1/stats", Some(token)).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn total_stats_is_plain_text() {
        let (app, key) = setup().await;
        let (_, body) = get_as(&app, "/api/v1/stats", Some(&key)).await;
        assert_eq!(body, "6900", "everyone: luke 6000 + ada 900");
        let (_, body) = get_as(&app, "/api/v1/stats?username=ada", Some(&key)).await;
        assert_eq!(body, "900");
        let uri = format!("/api/v1/stats?start_date={0}&end_date={0}", day_ago(1));
        let (_, body) = get_as(&app, &uri, Some(&key)).await;
        assert_eq!(body, "1800");
        let (code, _) = get_as(&app, "/api/v1/stats?username=ghost", Some(&key)).await;
        assert_eq!(code, StatusCode::NOT_FOUND);
        let (code, _) = get_as(&app, "/api/v1/stats?user_email=a@b.c", Some(&key)).await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
    }

    fn suspend(state: &AppState, name: &str) {
        let args = ["suspend".to_string(), name.to_string()];
        crate::users::run(&db::lock(&state.conn), &args, now()).unwrap();
    }

    #[tokio::test]
    async fn a_suspended_user_is_not_found_on_public_routes() {
        let (app, _, state) = setup_state().await;
        suspend(&state, "luke");
        for uri in [
            "/api/v1/users/luke/stats",
            "/api/v1/users/luke/projects",
            "/api/v1/users/luke/projects/details?projects=my-game",
            "/api/v1/users/luke/project/my-game",
            "/api/summary?user=luke&interval=last_7_days",
        ] {
            let (code, _) = get_as(&app, uri, None).await;
            assert_eq!(code, StatusCode::NOT_FOUND, "{uri}");
        }
        let (code, _) = get_as(&app, "/api/v1/users/ada/stats", None).await;
        assert_eq!(code, StatusCode::OK, "other users are untouched");
    }

    #[tokio::test]
    async fn program_keys_see_a_suspended_user_with_no_time_and_a_flag() {
        let (app, key, state) = setup_state().await;
        suspend(&state, "luke");
        let (_, body) = get_as(&app, "/api/v1/stats?username=luke", Some(&key)).await;
        assert_eq!(body, "0");
        let (_, v) = get_json(&app, "/api/v1/stats?username=luke&format=json", Some(&key)).await;
        assert_eq!(v["total_seconds"], 0);
        assert_eq!(v["suspended"], true);
        let (_, body) = get_as(&app, "/api/v1/stats", Some(&key)).await;
        assert_eq!(body, "900", "everyone's total leaves out luke's 6000");

        let uri = "/api/v1/programs/users/stats?usernames=luke,ada,ghost";
        let (code, v) = get_json(&app, uri, Some(&key)).await;
        assert_eq!(code, StatusCode::OK);
        let luke = &v["users"][0];
        assert_eq!(luke["username"], "luke");
        assert_eq!(luke["suspended"], true);
        assert_eq!(luke["total_seconds"], 0);
        assert_eq!(luke["verified_secs"], 0);
        assert_eq!(luke["projects"], json!([]));
        assert_eq!(v["users"][1]["suspended"], false);
        assert_eq!(v["users"][1]["total_seconds"], 900);
        assert_eq!(v["not_found"], json!(["ghost"]));

        // Lifted: the time is back, nothing was lost.
        let args = ["unsuspend".to_string(), "luke".to_string()];
        crate::users::run(&db::lock(&state.conn), &args, now()).unwrap();
        let (_, body) = get_as(&app, "/api/v1/stats?username=luke", Some(&key)).await;
        assert_eq!(body, "6000");
    }

    #[tokio::test]
    async fn bulk_stats() {
        let (app, key) = setup().await;
        let uri = "/api/v1/programs/users/stats?usernames=luke,ADA,ghost";
        let (code, v) = get_json(&app, uri, Some(&key)).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(v["users"].as_array().unwrap().len(), 2);
        assert_eq!(v["users"][0]["username"], "luke");
        assert_eq!(v["users"][0]["total_seconds"], 6000);
        assert_eq!(v["users"][0]["projects"][0]["name"], "my-game");
        assert_eq!(v["users"][1]["total_seconds"], 900);
        assert_eq!(v["not_found"], json!(["ghost"]));

        let (_, v) = get_json(&app, &format!("{uri}&filter_by_project=site"), Some(&key)).await;
        assert_eq!(v["users"][0]["total_seconds"], 600);
        assert_eq!(v["users"][1]["total_seconds"], 0);

        let (code, _) = get_as(&app, "/api/v1/programs/users/stats", Some(&key)).await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
        let many: Vec<String> = (0..201).map(|i| format!("u{i}")).collect();
        let uri = format!("/api/v1/programs/users/stats?usernames={}", many.join(","));
        assert_eq!(
            get_as(&app, &uri, Some(&key)).await.0,
            StatusCode::BAD_REQUEST
        );
    }

    #[tokio::test]
    async fn program_keys_are_rate_limited_one_by_one() {
        let (app, key) = setup().await;
        for _ in 0..120 {
            assert_eq!(
                get_as(&app, "/api/v1/stats", Some(&key)).await.0,
                StatusCode::OK
            );
        }
        let (code, _) = get_as(&app, "/api/v1/stats", Some(&key)).await;
        assert_eq!(code, StatusCode::TOO_MANY_REQUESTS);
        // The 121st call above was the 122nd request from this address; the
        // address limit (240) is still far off, so the public route still works.
        let (code, _) = get_as(&app, "/api/v1/users/luke/stats", None).await;
        assert_eq!(code, StatusCode::OK);
    }

    #[test]
    fn text_helpers_match_hackatime() {
        assert_eq!(digital_time(3725), "01:02:05");
        assert_eq!(digital_time(0), "00:00:00");
        assert_eq!(digital_time(100 * 3600), "100:00:00");
        assert_eq!(short_time_simple(0), "0m");
        assert_eq!(short_time_simple(59), "0m");
        assert_eq!(short_time_simple(3600), "1h");
        assert_eq!(short_time_simple(5400), "1h 30m");
        assert_eq!(short_time_simple(3725), "1h 2m");
        assert_eq!(short_time_detailed(0), "");
        assert_eq!(short_time_detailed(3725), "1h 2m 5s");
        assert_eq!(short_time_detailed(610), "10m 10s");
        assert_eq!(duration_text(0), "0s");
        assert_eq!(duration_text(45), "45s");
        assert_eq!(
            duration(5400),
            json!({"total_seconds": 5400, "hours": 1, "minutes": 30, "seconds": 0,
                   "digital": "01:30:00", "decimal": "1.50", "text": "1h 30m"})
        );
        assert_eq!(percent(1, 3), 33.33);
    }

    #[tokio::test]
    async fn project_rows_use_hackatime_text_and_digital() {
        let (app, _) = setup().await;
        let (_, v) = get_json(&app, "/api/v1/users/luke/stats?features=projects", None).await;
        let p = &v["data"]["projects"][0];
        assert_eq!(p["text"], "1h 30m");
        assert_eq!(p["digital"], "01:30:00");
        assert_eq!(v["data"]["human_readable_total"], "1h 40m");
        assert!(v["data"]["human_readable_daily_average"].is_string());
        // A user with no time in the range: Hackatime's detailed text is empty.
        let uri = format!(
            "/api/v1/users/ada/stats?start_date={0}&end_date={0}",
            day_ago(5)
        );
        let (_, v) = get_json(&app, &uri, None).await;
        assert_eq!(v["data"]["human_readable_total"], "");
        assert_eq!(v["data"]["total_seconds"], 0);
        // Default features are `languages`, like Hackatime.
        assert_eq!(v["data"]["languages"], json!([]));
        assert!(v["data"].get("projects").is_none());
    }

    #[tokio::test]
    async fn project_ids_are_stable_and_repos_are_listed() {
        let (app, _key, state) = setup_state().await;
        let (_, v) = get_json(&app, "/api/v1/users/luke/stats?features=projects", None).await;
        let id = v["data"]["projects"][0]["id"].as_i64().unwrap();
        assert_eq!(v["data"]["projects"][0]["repo_url"], Value::Null);
        assert_eq!(id, project_id(1, "my-game"));
        assert_ne!(id, project_id(2, "my-game"), "ids are per account");
        assert!(id < (1 << 53), "small enough for JSON clients");

        {
            let conn = db::lock(&state.conn);
            db::set_repo(&conn, 1, "my-game", "https://github.com/luke/my-game").unwrap();
        }
        let url = "https://github.com/luke/my-game";
        for uri in [
            "/api/v1/users/luke/stats?features=projects",
            "/api/v1/users/luke/projects/details",
            "/api/v1/users/luke/project/my-game",
            "/api/v1/users/luke/projects",
            "/api/summary?user=luke&interval=last_7_days",
        ] {
            let (_, body) = get_as(&app, uri, None).await;
            assert!(body.contains(url), "{uri}: {body}");
            assert!(body.contains(&id.to_string()), "{uri}: {body}");
        }

        // Hiding the project, then showing it again, doesn't change its id.
        let (_, v) = get_json(&app, "/api/v1/users/luke/project/my-game", None).await;
        assert_eq!(v["id"], id);
        {
            let conn = db::lock(&state.conn);
            db::set_private(&conn, 1, "my-game", true).unwrap();
        }
        let (_, body) = get_as(&app, "/api/v1/users/luke/stats?features=projects", None).await;
        assert!(
            !body.contains(url) && !body.contains(&id.to_string()),
            "{body}"
        );
        {
            let conn = db::lock(&state.conn);
            db::set_private(&conn, 1, "my-game", false).unwrap();
        }
        let (_, v) = get_json(&app, "/api/v1/users/luke/project/my-game", None).await;
        assert_eq!(v["id"], id);
    }

    /// luke gets a Hack Club id and a Slack id.
    fn give_identity(state: &AppState) {
        let conn = db::lock(&state.conn);
        conn.execute(
            "UPDATE users SET hc_id = 'ident!luke1' WHERE username = 'luke'",
            [],
        )
        .unwrap();
        db::set_slack_id(&conn, 1, Some("U0LUKE")).unwrap();
    }

    #[tokio::test]
    async fn identity_is_only_on_program_key_routes() {
        let (app, key, state) = setup_state().await;
        give_identity(&state);
        for uri in [
            "/api/v1/users/luke/stats?features=projects",
            "/api/v1/users/luke/projects",
            "/api/v1/users/luke/projects/details",
            "/api/v1/users/luke/trust_factor",
            "/api/summary?user=luke&interval=all_time",
            "/api/hackatime/v1/users/luke/summaries",
        ] {
            let (_, body) = get_as(&app, uri, None).await;
            assert!(
                !body.contains("U0LUKE") && !body.contains("ident!luke1"),
                "{uri}"
            );
            assert!(
                !body.contains("hca_id") && !body.contains("slack_uid"),
                "{uri}"
            );
        }

        let (_, v) = get_json(
            &app,
            "/api/v1/programs/users/stats?usernames=luke,ada",
            Some(&key),
        )
        .await;
        assert_eq!(v["users"][0]["hca_id"], "ident!luke1");
        assert_eq!(v["users"][0]["slack_uid"], "U0LUKE");
        assert_eq!(v["users"][0]["user_id"], 1);
        assert_eq!(
            v["users"][1]["hca_id"],
            Value::Null,
            "ada never signed in with Hack Club"
        );
        assert_eq!(v["users"][1]["slack_uid"], Value::Null);
        assert_eq!(v["users"][0]["trust_factor"]["trust_level"], "blue");

        let (_, v) = get_json(&app, "/api/v1/stats?username=luke&format=json", Some(&key)).await;
        assert_eq!(v["total_seconds"], 6000);
        assert_eq!(v["hca_id"], "ident!luke1");
        assert_eq!(v["slack_uid"], "U0LUKE");
        assert_eq!(v["username"], "luke");
        let (_, v) = get_json(&app, "/api/v1/stats?format=json", Some(&key)).await;
        assert_eq!(
            v,
            json!({ "total_seconds": 6900 }),
            "no identity for everyone"
        );
        // Plain text stays plain text.
        let (_, body) = get_as(&app, "/api/v1/stats?username=U0LUKE", Some(&key)).await;
        assert_eq!(body, "6000");
    }

    #[tokio::test]
    async fn public_routes_take_usernames_only() {
        let (app, key, state) = setup_state().await;
        give_identity(&state);
        for who in ["luke", "LUKE"] {
            let (code, v) = get_json(&app, &format!("/api/v1/users/{who}/stats"), None).await;
            assert_eq!(code, StatusCode::OK, "{who}");
            assert_eq!(v["data"]["username"], "luke", "{who}");
        }
        // A Slack id, a Hack Club id or a number never finds an account here,
        // on any public per-user route.
        for who in ["U0LUKE", "ident%21luke1", "1"] {
            for route in [
                "stats",
                "trust_factor",
                "projects",
                "projects/details",
                "project/site",
            ] {
                let uri = format!("/api/v1/users/{who}/{route}");
                let (code, body) = get_as(&app, &uri, None).await;
                assert_eq!(code, StatusCode::NOT_FOUND, "{uri}");
                assert!(!body.contains("luke"), "{uri}: {body}");
            }
            let uri = format!("/api/summary?user={who}");
            assert_eq!(get_as(&app, &uri, None).await.0, StatusCode::NOT_FOUND);
            let uri = format!("/api/hackatime/v1/users/{who}/summaries");
            assert_eq!(get_as(&app, &uri, None).await.0, StatusCode::NOT_FOUND);
        }
        // The program-key routes do take every kind of id.
        let uri = "/api/v1/programs/users/stats?usernames=U0LUKE,ident!luke1,1,nope";
        let (_, v) = get_json(&app, uri, Some(&key)).await;
        assert_eq!(v["users"].as_array().unwrap().len(), 3);
        assert_eq!(v["users"][2]["username"], "luke");
        assert_eq!(v["not_found"], json!(["nope"]));
        let (_, body) = get_as(&app, "/api/v1/stats?username=ident!luke1", Some(&key)).await;
        assert_eq!(body, "6000");
        let (_, body) = get_as(&app, "/api/v1/stats?username=1", Some(&key)).await;
        assert_eq!(body, "6000");
    }

    #[tokio::test]
    async fn lookup_slack_uid_needs_a_key_and_matches_hackatime() {
        let (app, key, state) = setup_state().await;
        give_identity(&state);
        let uri = "/api/v1/users/lookup_slack_uid/U0LUKE";
        assert_eq!(get_as(&app, uri, None).await.0, StatusCode::UNAUTHORIZED);
        let (code, v) = get_json(&app, uri, Some(&key)).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(v["user_id"], 1);
        assert_eq!(v["slack_uid"], "U0LUKE");
        assert_eq!(v["username"], "luke");
        assert_eq!(v["hca_id"], "ident!luke1");
        let (code, v) = get_json(&app, "/api/v1/users/lookup_slack_uid/UNKNOWN", Some(&key)).await;
        assert_eq!(code, StatusCode::NOT_FOUND);
        assert_eq!(
            v,
            json!({"error": "User not found", "slack_uid": "UNKNOWN"})
        );
        // The other `users/...` routes still work next to it.
        let (code, _) = get_json(&app, "/api/v1/users/luke/stats", None).await;
        assert_eq!(code, StatusCode::OK);
    }

    #[test]
    fn trust_levels_follow_the_receipts() {
        let review = |chain_ok: bool, sealed: i64| {
            json!({"review": {"chain_ok": chain_ok, "flags": []}, "sealed": sealed}).to_string()
        };
        assert_eq!(trust_of(&[]), ("blue", 0), "no receipts: unscored");
        assert_eq!(trust_of(&[(500, review(true, 2))]), ("green", 2));
        assert_eq!(
            trust_of(&[(500, review(true, 0))]),
            ("blue", 0),
            "clean but nothing sealed by the server"
        );
        assert_eq!(
            trust_of(&[(0, review(true, 2))]),
            ("blue", 0),
            "flagged receipts have no verified time"
        );
        assert_eq!(trust_of(&[(500, review(false, 2))]), ("red", 1));
        assert_eq!(
            trust_of(&[(500, review(true, 1)), (0, review(false, 0))]),
            ("red", 1),
            "a broken chain outweighs a good receipt"
        );
        assert_eq!(trust_of(&[(9, "not json".into())]), ("blue", 0));
    }

    #[tokio::test]
    async fn trust_factor_is_in_stats_and_has_its_own_route() {
        let (app, _key, state) = setup_state().await;
        let (_, v) = get_json(&app, "/api/v1/users/luke/stats", None).await;
        assert_eq!(
            v["trust_factor"],
            json!({"trust_level": "blue", "trust_value": 0})
        );
        let sub = |id: &'static str, user: i64, verified: i64, review: &'static str| {
            let conn = db::lock(&state.conn);
            let s = db::NewSubmission {
                id,
                user,
                project: "my-game",
                claimed_secs: 100,
                receipt: "{}",
                review,
                from: 100,
                to: 200,
                verified_secs: verified,
                first_ts: 0,
                last_ts: 0,
                intervals: None,
                verified_intervals: None,
            };
            db::save_submission(&conn, &s, 0).unwrap();
        };
        sub(
            "a",
            1,
            100,
            r#"{"review":{"chain_ok":true,"flags":[]},"sealed":3}"#,
        );
        sub(
            "b",
            2,
            0,
            r#"{"review":{"chain_ok":false,"flags":["broken"]},"sealed":0}"#,
        );
        let (_, v) = get_json(&app, "/api/v1/users/luke/trust_factor", None).await;
        assert_eq!(v, json!({"trust_level": "green", "trust_value": 2}));
        let (_, v) = get_json(&app, "/api/v1/users/ada/stats", None).await;
        assert_eq!(
            v["trust_factor"],
            json!({"trust_level": "red", "trust_value": 1})
        );
        let (code, _) = get_json(&app, "/api/v1/users/ghost/trust_factor", None).await;
        assert_eq!(code, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn daily_summaries_match_hackatime_shape() {
        let (app, _) = setup().await;
        let uri = format!(
            "/api/hackatime/v1/users/luke/summaries?start={}&end={}",
            day_ago(1),
            day_ago(0)
        );
        let (code, v) = get_json(&app, &uri, None).await;
        assert_eq!(code, StatusCode::OK, "{v}");
        let days = v["data"].as_array().unwrap();
        assert_eq!(days.len(), 2);
        assert_eq!(days[0]["grand_total"]["total_seconds"], 1800);
        assert_eq!(days[0]["range"]["text"], "Yesterday");
        assert_eq!(days[1]["range"]["text"], "Today");
        assert_eq!(days[1]["range"]["timezone"], "UTC");
        assert_eq!(days[1]["grand_total"]["digital"], "01:10:00");
        assert_eq!(days[1]["projects"][0]["name"], "my-game");
        assert_eq!(days[1]["projects"][0]["percent"], 85.71);
        assert_eq!(days[1]["languages"], json!([]));
        assert_eq!(v["cumulative_total"]["seconds"], 6000);
        assert_eq!(v["cumulative_total"]["text"], "1h 40m");
        assert!(v["cumulative_total"].get("total_seconds").is_none());
        assert_eq!(v["daily_average"]["days_including_holidays"], 2);
        assert_eq!(v["daily_average"]["seconds"], 3000);
        assert_eq!(v["start"], day_ago(1));

        let uri = format!("{uri}&project=site");
        let (_, v) = get_json(&app, &uri, None).await;
        assert_eq!(v["cumulative_total"]["seconds"], 600);

        let over = "/api/hackatime/v1/users/luke/summaries?start=2020-01-01&end=2026-01-01";
        assert_eq!(get_as(&app, over, None).await.0, StatusCode::BAD_REQUEST);
        let (code, _) = get_json(&app, "/api/hackatime/v1/users/ghost/summaries", None).await;
        assert_eq!(code, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn daily_summaries_for_current_need_the_token() {
        let (app, _) = setup().await;
        let uri = "/api/hackatime/v1/users/current/summaries";
        assert_eq!(get_as(&app, uri, None).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(
            get_as(&app, uri, Some("nope")).await.0,
            StatusCode::UNAUTHORIZED
        );
        let (_, v) = post(&app, "/api/signup", None, json!({"username": "newbie"})).await;
        let token = v["token"].as_str().unwrap();
        let (code, v) = get_json(&app, uri, Some(token)).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(v["data"].as_array().unwrap().len(), 1, "today only");
        assert_eq!(v["data"][0]["grand_total"]["text"], "0s");
    }

    #[test]
    fn dates_read_like_hackatime() {
        let today = day_number("2026-12-04").unwrap();
        assert_eq!(date_text(today, today), "Today");
        assert_eq!(date_text(today - 1, today), "Yesterday");
        assert_eq!(date_text(today - 30, today), "November 04, 2026");
    }

    #[tokio::test]
    async fn the_openapi_file_is_served() {
        let (app, _) = setup().await;
        let res = app
            .clone()
            .oneshot(Request::get("/openapi.yaml").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert!(res.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("application/yaml"));
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.starts_with("openapi: 3.1.0"));
        // Every route this module serves is described.
        for path in [
            "/api/v1/users/{username}/stats",
            "/api/v1/users/{username}/trust_factor",
            "/api/v1/users/{username}/projects",
            "/api/v1/users/{username}/projects/details",
            "/api/v1/users/{username}/project/{project}",
            "/api/summary",
            "/api/hackatime/v1/users/{id}/summaries",
            "/api/v1/stats",
            "/api/v1/programs/users/stats",
            "/api/v1/users/lookup_slack_uid/{slack_uid}",
            "/api/hackatime/v1/users/{id}/heartbeats",
            "/api/hackatime/v1/users/{id}/heartbeats.bulk",
        ] {
            assert!(text.contains(&format!("\n  {path}:")), "{path} missing");
        }
    }

    #[tokio::test]
    async fn a_revoked_key_stops_working() {
        let conn = db::open(":memory:").unwrap();
        let out = crate::keys::run(&conn, &["create".into(), "p".into()], 0).unwrap();
        let key = out
            .lines()
            .find(|l| l.starts_with("ember_pk_"))
            .unwrap()
            .to_string();
        let state = AppState::new(conn, false);
        let app = router(state.clone());
        assert_eq!(
            get_as(&app, "/api/v1/stats", Some(&key)).await.0,
            StatusCode::OK
        );
        {
            let conn = state.conn.lock().unwrap();
            crate::keys::run(&conn, &["revoke".into(), "p".into()], 0).unwrap();
        }
        assert_eq!(
            get_as(&app, "/api/v1/stats", Some(&key)).await.0,
            StatusCode::UNAUTHORIZED
        );
    }

    /// `setup()` plus luke's project `my-game` made private.
    async fn setup_private() -> (Router, String) {
        let conn = db::open(":memory:").unwrap();
        let key = "ember_pk_testkey";
        db::create_program_key(&conn, "sleepover", key, 0).unwrap();
        let app = router(AppState::new(conn, true));
        let (_, v) = post(&app, "/api/signup", None, json!({"username": "luke"})).await;
        let token = v["token"].as_str().unwrap().to_string();
        let days: Vec<Value> = [("my-game", 3600), ("site", 600)]
            .iter()
            .map(|(p, secs)| {
                json!({"date": day_ago(0), "project": p, "credited_secs": secs, "inferred_secs": 0,
                       "agent_alone_secs": 0, "prompts": 1, "generic_prompts": 0})
            })
            .collect();
        let sync = json!({"ledger_entries": 1, "ledger_head": HEAD, "days": days});
        post(&app, "/api/sync", Some(&token), sync).await;
        let req = Request::builder()
            .method("PUT")
            .uri("/api/projects/my-game/visibility")
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {token}"))
            .body(Body::from(json!({"private": true}).to_string()))
            .unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        (app, key.to_string())
    }

    #[tokio::test]
    async fn private_project_names_are_hidden_in_program_routes_but_totals_stay() {
        let (app, key) = setup_private().await;
        let uris = [
            "/api/v1/users/luke/stats?features=projects",
            "/api/v1/users/luke/projects",
            "/api/v1/users/luke/projects/details",
            "/api/summary?user=luke&interval=today",
            "/api/v1/users/luke/stats?features=projects&filter_by_project=site",
        ];
        for uri in uris {
            let (code, body) = get_as(&app, uri, None).await;
            assert_eq!(code, StatusCode::OK, "{uri}");
            assert!(!body.contains("my-game"), "{uri}: {body}");
        }
        let (_, v) = get_json(&app, "/api/v1/users/luke/stats?features=projects", None).await;
        assert_eq!(v["data"]["total_seconds"], 4200, "totals are unchanged");
        assert_eq!(v["data"]["projects"][0]["name"], "Private project");
        assert_eq!(v["data"]["projects"][0]["total_seconds"], 3600);
        let (_, v) = get_json(&app, "/api/v1/users/luke/projects", None).await;
        assert_eq!(v["projects"], json!(["Private project", "site"]));
        // A private project has no id or repo; a public one has both keys.
        assert!(v["project_list"][0].get("id").is_none());
        assert!(v["project_list"][0].get("repo_url").is_none());
        assert!(v["project_list"][1]["id"].is_i64());
        let (_, v) = get_json(&app, "/api/v1/users/luke/projects/details", None).await;
        assert!(v["projects"][0].get("id").is_none() && v["projects"][0].get("repo_url").is_none());
        let (_, v) = get_json(&app, "/api/v1/users/luke/stats?features=projects", None).await;
        assert!(v["data"]["projects"][0].get("id").is_none());
        assert!(v["data"]["projects"][1]["id"].is_i64());
        let (_, v) = get_json(&app, "/api/summary?user=luke&interval=today", None).await;
        assert_eq!(v["projects"][0]["key"], "Private project");

        let (code, body) = get_as(
            &app,
            "/api/v1/programs/users/stats?usernames=luke",
            Some(&key),
        )
        .await;
        assert_eq!(code, StatusCode::OK);
        assert!(!body.contains("my-game"), "{body}");
        assert!(body.contains("Private project"));
    }

    #[tokio::test]
    async fn asking_for_a_private_project_looks_like_an_unknown_one() {
        let (app, key) = setup_private().await;
        let (code, _) = get_json(&app, "/api/v1/users/luke/project/my-game", None).await;
        assert_eq!(code, StatusCode::NOT_FOUND);
        let (code, _) = get_json(&app, "/api/v1/users/luke/project/nope", None).await;
        assert_eq!(code, StatusCode::NOT_FOUND);

        // A filter on a private project matches nothing; it never turns into "no filter".
        let (_, v) = get_json(
            &app,
            "/api/v1/users/luke/stats?filter_by_project=my-game&features=projects",
            None,
        )
        .await;
        assert_eq!(v["data"]["total_seconds"], 0);
        assert_eq!(v["data"]["projects"], json!([]));
        let (_, v) = get_json(
            &app,
            "/api/v1/users/luke/projects/details?projects=my-game",
            None,
        )
        .await;
        assert_eq!(v["projects"], json!([]));
        let uri = "/api/v1/programs/users/stats?usernames=luke&filter_by_project=my-game";
        let (_, body) = get_as(&app, uri, Some(&key)).await;
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["users"][0]["total_seconds"], 0);
    }

    fn give_blocks(state: &AppState) {
        let conn = db::lock(&state.conn);
        let t = now().div_euclid(86_400) * 86_400 - 3_600; // an hour before today starts
        for (start, end, project) in [
            (t + 100, t + 1_000, "my-game"),
            (t + 2_000, t + 2_500, "site"),
            (t + 3_000, t + 9_000, "agent-only"),
        ] {
            let kind = if project == "agent-only" {
                "agent"
            } else {
                "human"
            };
            conn.execute(
                "INSERT INTO blocks (user_id, project, start_ts, end_ts, kind, tool)
                 VALUES (1, ?1, ?2, ?3, ?4, 'claude-code')",
                rusqlite::params![project, start, end, kind],
            )
            .unwrap();
        }
    }

    #[tokio::test]
    async fn spans_are_blurred_in_public_and_exact_with_a_key() {
        let (app, key, state) = setup_state().await;
        give_blocks(&state);
        let uri = "/api/v1/users/luke/heartbeats/spans";
        let (code, v) = get_json(&app, uri, None).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(v["precision"], "15min");
        let spans = v["spans"].as_array().unwrap();
        assert!(!spans.is_empty());
        for sp in spans {
            assert_eq!(sp["start_time"].as_i64().unwrap() % 900, 0);
            assert!(sp.get("tool").is_none(), "public spans don't name the tool");
        }
        let (_, v) = get_json(&app, uri, Some(&key)).await;
        assert_eq!(v["precision"], "exact");
        let spans = v["spans"].as_array().unwrap();
        assert_eq!(spans.len(), 2, "AI-alone blocks are never spans");
        assert!(!v.to_string().contains("agent-only"));
        assert_eq!(spans[0]["duration"], 900);
        assert_eq!(spans[0]["project"], "my-game");
        assert_eq!(spans[0]["tool"], "claude-code");
        let (_, v) = get_json(&app, &format!("{uri}?filter_by_project=site"), Some(&key)).await;
        assert_eq!(v["spans"].as_array().unwrap().len(), 1);
        let (code, _) = get_json(&app, "/api/v1/users/nobody/heartbeats/spans", None).await;
        assert_eq!(code, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn spans_hide_private_project_names() {
        let (app, key, state) = setup_state().await;
        give_blocks(&state);
        db::set_private(&db::lock(&state.conn), 1, "my-game", true).unwrap();
        let uri = "/api/v1/users/luke/heartbeats/spans";
        let (_, v) = get_json(&app, uri, Some(&key)).await;
        assert!(!v.to_string().contains("my-game"));
        assert_eq!(v["spans"][0]["project"], "Private project");
        // The real name can't be used to probe for the project.
        let (_, v) = get_json(
            &app,
            &format!("{uri}?filter_by_project=my-game"),
            Some(&key),
        )
        .await;
        assert!(v["spans"].as_array().unwrap().is_empty());
    }

    #[tokio::test]
    async fn lookup_email_needs_a_key_and_never_matches() {
        let (app, key, _state) = setup_state().await;
        let uri = "/api/v1/users/lookup_email/luke@example.com";
        assert_eq!(get_as(&app, uri, None).await.0, StatusCode::UNAUTHORIZED);
        let (code, v) = get_json(&app, uri, Some(&key)).await;
        assert_eq!(code, StatusCode::NOT_FOUND);
        assert!(v["error"].as_str().unwrap().contains("no email"));
    }

    // ---- what a program like Terra sends ----------------------------------------

    /// A server with a program key and `ada`, signed in with Slack id U0ADA,
    /// who worked 03:00-04:00 and 06:00-06:30 UTC on a day three days ago, on a
    /// clock five hours behind UTC (so that is two of her days).
    async fn terra() -> (Router, AppState, i64) {
        let conn = db::open(":memory:").unwrap();
        db::create_program_key(&conn, "terra", "ember_pk_testkey", 0).unwrap();
        let state = AppState::new(conn, true);
        let app = router(state.clone());
        let midnight = (now().div_euclid(86_400) - 3) * 86_400;
        {
            let c = db::lock(&state.conn);
            db::create_user(&c, "ada", "tok-ada", 0).unwrap();
            let id = db::user_id(&c, "ada").unwrap().unwrap();
            c.execute(
                "UPDATE users SET slack_id = 'U0ADA', utc_offset_minutes = -300 WHERE id = ?1",
                [id],
            )
            .unwrap();
            for (date, secs) in [
                (ember_core::utc_date(midnight - 86_400), 3_600),
                (ember_core::utc_date(midnight), 1_800),
            ] {
                c.execute(
                    "INSERT INTO days VALUES (?1, 'game', ?2, ?3, 0, 9000, 1, 0)",
                    rusqlite::params![id, date, secs],
                )
                .unwrap();
            }
            for (from, to, kind) in [
                (3 * 3_600, 4 * 3_600, "human"),
                (4 * 3_600, 5 * 3_600, "agent"),
                (6 * 3_600, 6 * 3_600 + 1_800, "inferred"),
            ] {
                c.execute(
                    "INSERT INTO blocks (user_id, project, start_ts, end_ts, kind, tool)
                     VALUES (?1, 'game', ?2, ?3, ?4, 'claude-code')",
                    rusqlite::params![id, midnight + from, midnight + to, kind],
                )
                .unwrap();
            }
        }
        (app, state, midnight)
    }

    async fn total_between(app: &Router, from: i64, to: i64, key: Option<&str>) -> i64 {
        let uri = format!(
            "/api/v1/users/ada/stats?start_date={}&end_date={}",
            ember_core::utc_rfc3339(from),
            ember_core::utc_rfc3339(to)
        );
        let (code, v) = get_json(app, &uri, key).await;
        assert_eq!(code, StatusCode::OK, "{v}");
        v["data"]["total_seconds"].as_i64().unwrap()
    }

    #[tokio::test]
    async fn a_week_ending_at_new_york_midnight_counts_only_its_own_hours() {
        let (app, _, midnight) = terra().await;
        let key = Some("ember_pk_testkey");
        // The week ends at 04:59:59 UTC (23:59:59 in New York).
        let cut = midnight + 5 * 3_600;
        let before = total_between(&app, cut - 7 * 86_400, cut - 1, key).await;
        let after = total_between(&app, cut, cut + 7 * 86_400 - 1, key).await;
        assert_eq!((before, after), (3_600, 1_800));
        // Cutting through the hour of work splits it, and nothing is counted twice.
        let cut = midnight + 3 * 3_600 + 900;
        let before = total_between(&app, cut - 7 * 86_400, cut - 1, key).await;
        let after = total_between(&app, cut, cut + 7 * 86_400 - 1, key).await;
        assert_eq!((before, after), (900, 4_500));
    }

    #[tokio::test]
    async fn whole_day_ranges_are_unchanged() {
        let (app, _, midnight) = terra().await;
        let day = ember_core::utc_date(midnight);
        let uri = format!("/api/v1/users/ada/stats?start_date={day}&end_date={day}");
        let (_, v) = get_json(&app, &uri, None).await;
        assert_eq!(v["data"]["total_seconds"], 1_800);
        assert_eq!(
            total_between(&app, midnight, midnight + 86_399, None).await,
            1_800
        );
    }

    #[tokio::test]
    async fn a_narrow_window_tells_the_public_nothing_below_a_quarter_hour() {
        let (app, _, midnight) = terra().await;
        let at = midnight + 3 * 3_600;
        // Five minutes around the start of the block round to one instant.
        assert_eq!(total_between(&app, at - 60, at + 239, None).await, 0);
        // The same window is exact with a program key.
        let key = Some("ember_pk_testkey");
        assert_eq!(total_between(&app, at - 60, at + 239, key).await, 240);
    }

    #[tokio::test]
    async fn ai_coding_is_never_part_of_the_total() {
        let (app, _, _) = terra().await;
        let base = "/api/v1/users/ada/stats?total_seconds=true";
        for (filter, secs) in [
            ("", 5_400),
            ("&filter_by_category=ai%20coding", 0),
            ("&filter_by_category=coding", 5_400),
            ("&filter_by_category=Coding,ai%20coding", 5_400),
        ] {
            let (_, v) = get_json(&app, &format!("{base}{filter}"), None).await;
            assert_eq!(v, json!({ "total_seconds": secs }), "{filter}");
        }
    }

    #[tokio::test]
    async fn a_slack_id_finds_the_account_only_with_a_program_key() {
        let (app, state, _) = terra().await;
        for route in [
            "/api/v1/users/U0ADA/stats",
            "/api/v1/users/U0ADA/trust_factor",
            "/api/v1/users/U0ADA/projects",
            "/api/v1/users/U0ADA/projects/details",
            "/api/v1/users/U0ADA/project/game",
            "/api/v1/users/U0ADA/heartbeats/spans",
            "/api/summary?user=U0ADA",
            "/api/hackatime/v1/users/U0ADA/summaries",
        ] {
            let (code, _) = get_json(&app, route, Some("ember_pk_testkey")).await;
            assert_eq!(code, StatusCode::OK, "{route}");
            for key in [None, Some("tok-ada"), Some("their-hackatime-key")] {
                let (code, _) = get_json(&app, route, key).await;
                assert_eq!(code, StatusCode::NOT_FOUND, "{route} with {key:?}");
            }
            let (code, _) = get_json(&app, route, Some("ember_pk_revoked")).await;
            assert_eq!(code, StatusCode::UNAUTHORIZED, "{route}");
        }
        // A numeric id is Ember's own, not Hackatime's, so it never matches here.
        let (code, _) = get_json(&app, "/api/v1/users/1/stats", Some("ember_pk_testkey")).await;
        assert_eq!(code, StatusCode::NOT_FOUND);
        // An account named like the Slack id doesn't take its place.
        db::create_user(&db::lock(&state.conn), "u0ada", "tok-x", 0).unwrap();
        let (_, v) = get_json(&app, "/api/v1/users/U0ADA/stats", Some("ember_pk_testkey")).await;
        assert_eq!(v["data"]["username"], "ada");
        let (_, v) = get_json(
            &app,
            "/api/v1/programs/users/stats?usernames=U0ADA",
            Some("ember_pk_testkey"),
        )
        .await;
        assert_eq!(v["users"][0]["username"], "ada");
    }

    #[tokio::test]
    async fn whole_day_totals_go_to_one_of_two_windows_that_meet() {
        let (_, state, midnight) = terra().await;
        let c = db::lock(&state.conn);
        let user = db::user_id(&c, "ada").unwrap().unwrap();
        let cut = midnight + 5 * 3_600;
        let dates = |from: i64, to: i64| {
            let range = range_from(
                Some(&ember_core::utc_rfc3339(from)),
                Some(&ember_core::utc_rfc3339(to - 1)),
            )
            .unwrap();
            day_dates(&c, user, &range).unwrap().unwrap()
        };
        let before = dates(cut - 7 * 86_400, cut);
        let after = dates(cut, cut + 7 * 86_400);
        assert_eq!(before.1, ember_core::utc_date(midnight - 86_400));
        assert_eq!(after.0, ember_core::utc_date(midnight));
    }

    async fn spans_between(app: &Router, from: i64, to: i64, key: Option<&str>) -> Vec<Value> {
        let uri = format!(
            "/api/v1/users/ada/heartbeats/spans?hackatime=true&start_date={}&end_date={}",
            ember_core::utc_rfc3339(from),
            ember_core::utc_rfc3339(to)
        );
        let (code, v) = get_json(app, &uri, key).await;
        assert_eq!(code, StatusCode::OK, "{v}");
        v["spans"].as_array().unwrap().clone()
    }

    #[tokio::test]
    async fn one_second_windows_dont_tell_the_public_when_a_span_starts_or_ends() {
        let (app, _, midnight) = terra().await;
        // Ada's first block is 03:00:00 to 04:00:00.
        let (start, end) = (midnight + 3 * 3_600, midnight + 4 * 3_600);
        let key = Some("ember_pk_testkey");
        for (second, found) in [(start - 1, 0), (start, 1), (end - 1, 1), (end, 0)] {
            let public = spans_between(&app, second, second, None).await;
            assert_eq!(public.len(), 0, "{}", second - midnight);
            let exact = spans_between(&app, second, second, key).await;
            assert_eq!(exact.len(), found, "{}", second - midnight);
        }
        // A quarter hour is as fine as the public gets.
        let public = spans_between(&app, start, start + 899, None).await;
        assert_eq!(public.len(), 1);
    }

    #[tokio::test]
    async fn windows_that_meet_inside_a_day_share_no_hackatime_spans() {
        let (app, state, midnight) = terra().await;
        {
            let c = db::lock(&state.conn);
            let id = db::user_id(&c, "ada").unwrap().unwrap();
            c.execute(
                "INSERT INTO hackatime_links (user_id, since, status) VALUES (?1, 0, 'ok')",
                [id],
            )
            .unwrap();
            for hour in [1, 8] {
                c.execute(
                    "INSERT INTO hackatime_spans VALUES (?1, 'game', ?2, ?3)",
                    rusqlite::params![id, midnight + hour * 3_600, midnight + hour * 3_600 + 600],
                )
                .unwrap();
            }
        }
        let cut = midnight + 5 * 3_600;
        let key = Some("ember_pk_testkey");
        let theirs = |spans: Vec<Value>| -> Vec<i64> {
            spans
                .iter()
                .filter(|s| s["source"] == HACKATIME)
                .map(|s| (s["start_time"].as_i64().unwrap() - midnight) / 3_600)
                .collect()
        };
        let before = spans_between(&app, cut - 86_400, cut - 1, key).await;
        let after = spans_between(&app, cut, cut + 86_400 - 1, key).await;
        assert_eq!((theirs(before), theirs(after)), (vec![1], vec![8]));
    }

    #[tokio::test]
    async fn a_window_with_no_end_still_ends_today() {
        let (app, _, midnight) = terra().await;
        let from = midnight + 3_600;
        let uri = format!(
            "/api/v1/users/ada/stats?start_date={}",
            ember_core::utc_rfc3339(from)
        );
        let (_, v) = get_json(&app, &uri, Some("ember_pk_testkey")).await;
        let today_ends = (now().div_euclid(86_400) + 1) * 86_400 - 1;
        assert_eq!(v["data"]["end"], ember_core::utc_rfc3339(today_ends));
        assert_eq!(v["data"]["total_seconds"], 5_400);
        let days = (today_ends - from) as f64 / 86_400.0;
        let average = v["data"]["daily_average"].as_f64().unwrap();
        assert!((average - 5_400.0 / days).abs() < 1e-6, "{average}");
    }
}
