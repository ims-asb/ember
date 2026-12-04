//! Hackatime-shaped read API, so Hack Club YSWS programs that read hours from
//! Hackatime can read Ember hours with small changes.
//!
//! The field names follow Hackatime (see docs/events.md for the files they come
//! from). Time is always Ember's human-credited time, never the AI's time alone.
//! `verified_secs` (time backed by clean receipts) is an extra field.
//!
//! Per-user routes are public, like public profiles. Routes that read many
//! users need `Authorization: Bearer <program key>` (see `ember-server keys`).

use std::collections::HashSet;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::api::{bearer, now, AppState};
use crate::db;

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
        .route("/api/summary", get(summary))
        // These two need a program key.
        .route("/api/v1/stats", get(total_stats))
        .route("/api/v1/programs/users/stats", get(bulk_stats))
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
// Ember keeps time per UTC day, so every range is whole days, both ends included.

fn day_number(date: &str) -> Option<i64> {
    ember_core::parse_rfc3339(&format!("{date}T00:00:00Z")).map(|t| t.div_euclid(86_400))
}

fn date_of(day: i64) -> String {
    ember_core::utc_date(day * 86_400)
}

/// Accepts `YYYY-MM-DD` or a full RFC 3339 time (only its UTC day is used).
fn parse_day(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.len() == 10 {
        return day_number(raw).map(date_of);
    }
    ember_core::parse_rfc3339(raw).map(ember_core::utc_date)
}

struct Range {
    from: String,
    to: String,
    /// True when the caller gave neither start nor end.
    open: bool,
}

impl Range {
    fn days(&self) -> i64 {
        let (a, b) = (day_number(&self.from), day_number(&self.to));
        (b.unwrap_or(0) - a.unwrap_or(0) + 1).max(1)
    }
    fn start_ts(&self) -> i64 {
        day_number(&self.from).unwrap_or(0) * 86_400
    }
    fn end_ts(&self) -> i64 {
        day_number(&self.to).unwrap_or(0) * 86_400 + 86_399
    }
    fn start_iso(&self) -> String {
        format!("{}T00:00:00Z", self.from)
    }
    fn end_iso(&self) -> String {
        format!("{}T23:59:59Z", self.to)
    }
}

/// Like Hackatime: no start means 10 years back, no end means today.
fn range_from(start: Option<&str>, end: Option<&str>) -> Result<Range, (StatusCode, Json<Value>)> {
    let today = now().div_euclid(86_400);
    let pick = |raw: Option<&str>, default: i64, name: &str| match raw.filter(|r| !r.is_empty()) {
        None => Ok(date_of(default)),
        Some(r) => parse_day(r).ok_or(fail(StatusCode::BAD_REQUEST, &format!("Invalid {name}"))),
    };
    let from = pick(start, today - 3650, "start_date")?;
    let to = pick(end, today, "end_date")?;
    if from > to {
        return Err(fail(
            StatusCode::BAD_REQUEST,
            "start_date is after end_date",
        ));
    }
    Ok(Range {
        open: start.is_none_or(str::is_empty) && end.is_none_or(str::is_empty),
        from,
        to,
    })
}

// ---- numbers and text ---------------------------------------------------------

fn short_time(secs: i64) -> String {
    let (h, m, s) = (secs / 3600, secs % 3600 / 60, secs % 60);
    let parts: Vec<String> = [(h, "h"), (m, "m"), (s, "s")]
        .iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, u)| format!("{n}{u}"))
        .collect();
    if parts.is_empty() {
        "0s".into()
    } else {
        parts.join(" ")
    }
}

fn percent(part: i64, whole: i64) -> f64 {
    if whole == 0 {
        0.0
    } else {
        (10_000.0 * part as f64 / whole as f64).round() / 100.0
    }
}

/// One project row, with the fields Hackatime's `projects` list has.
fn project_row(name: &str, secs: i64, total: i64) -> Value {
    json!({
        "name": name,
        "total_seconds": secs,
        "text": short_time(secs),
        "hours": secs / 3600,
        "minutes": secs % 3600 / 60,
        "percent": percent(secs, total),
        "digital": format!("{}:{:02}", secs / 3600, secs % 3600 / 60),
    })
}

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

/// For the public routes: a suspended account is "not found", like no account.
fn user_or_404(conn: &Connection, username: &str) -> Result<i64, (StatusCode, Json<Value>)> {
    let user = db::user_id(conn, &username.to_lowercase())
        .map_err(internal)?
        .ok_or(fail(StatusCode::NOT_FOUND, "User not found"))?;
    if db::is_suspended(conn, user).map_err(internal)? {
        return Err(fail(StatusCode::NOT_FOUND, "User not found"));
    }
    Ok(user)
}

// ---- GET /api/v1/users/{username}/stats ------------------------------------------

#[derive(Deserialize)]
struct StatsQuery {
    start_date: Option<String>,
    end_date: Option<String>,
    features: Option<String>,
    filter_by_project: Option<String>,
    limit: Option<usize>,
    total_seconds: Option<String>,
}

async fn user_stats(
    State(s): State<AppState>,
    Path(username): Path<String>,
    Query(q): Query<StatsQuery>,
) -> Reply {
    let range = range_from(q.start_date.as_deref(), q.end_date.as_deref())?;
    let conn = db::lock(&s.conn);
    let user = user_or_404(&conn, &username)?;
    let private = private_of(&conn, user)?;
    let only = public_filter(split_list(q.filter_by_project.as_deref()), &private);
    let rows =
        db::project_secs_between(&conn, user, &range.from, &range.to, &only).map_err(internal)?;
    let total: i64 = rows.iter().map(|r| r.1).sum();
    if q.total_seconds.as_deref() == Some("true") {
        return Ok(Json(json!({ "total_seconds": total })).into_response());
    }

    let average = total as f64 / range.days() as f64;
    let features = split_list(q.features.as_deref());
    let has = |f: &str| features.iter().any(|x| x == f);
    let mut data = json!({
        "username": username.to_lowercase(),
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
        "human_readable_total": short_time(total),
        "human_readable_daily_average": short_time(average as i64),
        "streak": streak(&conn, user).map_err(internal)?,
        "verified_secs": db::verified_secs_in(&conn, user, &only, range.start_ts(), range.end_ts())
            .map_err(internal)?,
    });
    if has("projects") {
        let limit = q.limit.filter(|l| *l > 0).unwrap_or(usize::MAX);
        let list: Vec<Value> = rows
            .iter()
            .take(limit)
            .map(|(name, secs)| project_row(&shown(name, &private), *secs, total))
            .collect();
        data["projects"] = json!(list);
        if !only.is_empty() {
            // Ember has no overlapping heartbeats: its total is already unique.
            data["unique_total_seconds"] = json!(total);
        }
    }
    // Ember doesn't see languages. An empty list keeps clients that ask for them working.
    if has("languages") {
        data["languages"] = json!([]);
    }
    Ok(Json(json!({ "data": data })).into_response())
}

// ---- project lists --------------------------------------------------------------------

async fn user_projects(State(s): State<AppState>, Path(username): Path<String>) -> Reply {
    let conn = db::lock(&s.conn);
    let user = user_or_404(&conn, &username)?;
    let private = private_of(&conn, user)?;
    let names: Vec<String> = db::project_names(&conn, user)
        .map_err(internal)?
        .iter()
        .map(|n| shown(n, &private))
        .collect();
    Ok(Json(json!({ "projects": names })).into_response())
}

#[derive(Deserialize)]
struct DetailsQuery {
    start_date: Option<String>,
    end_date: Option<String>,
    projects: Option<String>,
}

/// `{name, total_seconds, verified_secs}` for each project that has time in the range.
fn details(
    conn: &Connection,
    user: i64,
    range: &Range,
    only: &[String],
) -> Result<Vec<Value>, (StatusCode, Json<Value>)> {
    let private = private_of(conn, user)?;
    let only = public_filter(only.to_vec(), &private);
    let rows =
        db::project_secs_between(conn, user, &range.from, &range.to, &only).map_err(internal)?;
    rows.into_iter()
        .map(|(name, secs)| {
            let verified = db::verified_secs_in(
                conn,
                user,
                std::slice::from_ref(&name),
                range.start_ts(),
                range.end_ts(),
            )
            .map_err(internal)?;
            let name = shown(&name, &private);
            Ok(json!({ "name": name, "total_seconds": secs, "verified_secs": verified }))
        })
        .collect()
}

async fn user_projects_details(
    State(s): State<AppState>,
    Path(username): Path<String>,
    Query(q): Query<DetailsQuery>,
) -> Reply {
    let range = range_from(q.start_date.as_deref(), q.end_date.as_deref())?;
    let only = split_list(q.projects.as_deref());
    let conn = db::lock(&s.conn);
    let user = user_or_404(&conn, &username)?;
    let list = details(&conn, user, &range, &only)?;
    Ok(Json(json!({ "projects": list })).into_response())
}

async fn user_project(
    State(s): State<AppState>,
    Path((username, project)): Path<(String, String)>,
    Query(q): Query<DetailsQuery>,
) -> Reply {
    let range = range_from(q.start_date.as_deref(), q.end_date.as_deref())?;
    let conn = db::lock(&s.conn);
    let user = user_or_404(&conn, &username)?;
    let mut list = details(&conn, user, &range, &[project])?;
    match list.pop() {
        Some(one) => Ok(Json(one).into_response()),
        None => Err(fail(StatusCode::NOT_FOUND, "No time on that project")),
    }
}

// ---- GET /api/summary (WakaTime style) ----------------------------------------------------

#[derive(Deserialize)]
struct SummaryQuery {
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

async fn summary(State(s): State<AppState>, Query(q): Query<SummaryQuery>) -> Reply {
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
        }
    };
    let conn = db::lock(&s.conn);
    let user = user_or_404(&conn, who)?;
    let rows =
        db::project_secs_between(&conn, user, &range.from, &range.to, &[]).map_err(internal)?;
    let private = private_of(&conn, user)?;
    let projects: Vec<Value> = rows
        .iter()
        .map(|(name, secs)| json!({ "key": shown(name, &private), "total": secs }))
        .collect();
    Ok(Json(json!({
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
    }))
    .into_response())
}

// ---- program-key routes ------------------------------------------------------------------------

#[derive(Deserialize)]
struct TotalQuery {
    start_date: Option<String>,
    end_date: Option<String>,
    username: Option<String>,
    user_email: Option<String>,
}

/// Hackatime's `GET /api/v1/stats`: the plain-text number of seconds, for one
/// user or (without `username`) for everyone.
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
    let total = match q.username.as_deref().filter(|u| !u.is_empty()) {
        Some(name) => {
            let user = db::user_id(&conn, &name.to_lowercase())
                .map_err(internal)?
                .ok_or(fail(StatusCode::NOT_FOUND, "User not found"))?;
            // A program key still sees the account, with no time.
            if db::is_suspended(&conn, user).map_err(internal)? {
                0
            } else {
                let rows = db::project_secs_between(&conn, user, &range.from, &range.to, &[])
                    .map_err(internal)?;
                rows.iter().map(|r| r.1).sum()
            }
        }
        None => db::all_secs_between(&conn, &range.from, &range.to).map_err(internal)?,
    };
    Ok(total.to_string().into_response())
}

#[derive(Deserialize)]
struct BulkQuery {
    usernames: Option<String>,
    start_date: Option<String>,
    end_date: Option<String>,
    filter_by_project: Option<String>,
}

const BULK_MAX: usize = 200;

/// Many users in one call (up to 200): each one's credited and verified time,
/// with a per-project breakdown. Names that don't exist are listed in `not_found`.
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
    for name in names {
        let name = name.to_lowercase();
        let Some(user) = db::user_id(&conn, &name).map_err(internal)? else {
            missing.push(name);
            continue;
        };
        if db::is_suspended(&conn, user).map_err(internal)? {
            users.push(json!({
                "username": name,
                "total_seconds": 0,
                "verified_secs": 0,
                "projects": [],
                "suspended": true,
            }));
            continue;
        }
        let private = private_of(&conn, user)?;
        let only = public_filter(only.clone(), &private);
        let rows = db::project_secs_between(&conn, user, &range.from, &range.to, &only)
            .map_err(internal)?;
        let total: i64 = rows.iter().map(|r| r.1).sum();
        let verified = db::verified_secs_in(&conn, user, &only, range.start_ts(), range.end_ts())
            .map_err(internal)?;
        let projects: Vec<Value> = rows
            .iter()
            .map(|(p, secs)| json!({ "name": shown(p, &private), "total_seconds": secs }))
            .collect();
        users.push(json!({
            "username": name,
            "total_seconds": total,
            "verified_secs": verified,
            "projects": projects,
            "suspended": false,
        }));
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
        let (app, key, _) = setup_shared().await;
        (app, key)
    }

    /// `setup`, plus the database, so a test can act as the operator.
    async fn setup_shared() -> (Router, String, std::sync::Arc<std::sync::Mutex<Connection>>) {
        let conn = db::open(":memory:").unwrap();
        let key = "ember_pk_testkey";
        db::create_program_key(&conn, "sleepover", key, 0).unwrap();
        let state = AppState::new(conn, true);
        let shared = state.conn.clone();
        let app = router(state);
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
        (app, key.to_string(), shared)
    }

    fn suspend(conn: &std::sync::Arc<std::sync::Mutex<Connection>>, name: &str) {
        let args = ["suspend".to_string(), name.to_string()];
        crate::users::run(&db::lock(conn), &args, now()).unwrap();
    }

    #[tokio::test]
    async fn a_suspended_user_is_not_found_on_public_routes() {
        let (app, _, conn) = setup_shared().await;
        suspend(&conn, "luke");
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
        let (app, key, conn) = setup_shared().await;
        suspend(&conn, "luke");
        let (_, body) = get_as(&app, "/api/v1/stats?username=luke", Some(&key)).await;
        assert_eq!(body, "0");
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
        crate::users::run(&db::lock(&conn), &args, now()).unwrap();
        let (_, body) = get_as(&app, "/api/v1/stats?username=luke", Some(&key)).await;
        assert_eq!(body, "6000");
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
        let uri = format!("/api/v1/users/luke/stats?start_date={today}&end_date={today}T23:00:00Z");
        let (_, v) = get_json(&app, &uri, None).await;
        assert_eq!(v["data"]["total_seconds"], 4200);
        assert_eq!(v["data"]["range"], "custom");
        assert_eq!(v["data"]["start"], format!("{today}T00:00:00Z"));
        assert_eq!(v["data"]["daily_average"], 4200.0);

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
        assert_eq!(v, json!({ "projects": ["my-game", "site"] }));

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
        assert_eq!(
            v["projects"],
            json!([{"key": "my-game", "total": 3600}, {"key": "site", "total": 600}])
        );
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
        assert_eq!(v["projects"], json!([{"key": "my-game", "total": 1800}]));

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
        assert_eq!(v, json!({ "projects": ["Private project", "site"] }));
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
}
