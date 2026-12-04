//! HTTP routes.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::{ConnectInfo, DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::json;

use crate::auth;
use crate::db::{self, DayRow};
use crate::limit::{self, Rate};
use ember_core::ledger::SegmentEntry;
use ember_core::receipt::{self, Receipt};

#[derive(Clone)]
pub struct AppState {
    conn: Arc<Mutex<Connection>>,
    open_signup: bool,
    /// Hack Club sign-in, when the server is configured for it.
    hackclub: Option<Arc<dyn auth::Provider>>,
    states: Arc<auth::States>,
    /// This server's own address, shown in the `ember login` command.
    public_url: String,
    limiter: Arc<limit::Limiter>,
    /// Behind Fly's proxy, the client's address is in `Fly-Client-IP`.
    trust_fly_ip: bool,
}

impl AppState {
    pub fn new(conn: Connection, open_signup: bool) -> Self {
        AppState {
            conn: Arc::new(Mutex::new(conn)),
            open_signup,
            hackclub: None,
            states: Arc::default(),
            public_url: String::new(),
            limiter: Arc::default(),
            trust_fly_ip: false,
        }
    }

    pub fn behind_fly(mut self, yes: bool) -> Self {
        self.trust_fly_ip = yes;
        self
    }

    pub fn with_hackclub(mut self, provider: Arc<dyn auth::Provider>, public_url: &str) -> Self {
        self.hackclub = Some(provider);
        self.public_url = public_url.trim_end_matches('/').to_string();
        self
    }
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/api/signup", post(signup))
        .route("/api/sync", post(sync))
        .route("/api/users/{username}", get(profile_json))
        .route("/u/{username}", get(profile_html))
        .route(
            "/api/users/{username}/projects/{project}",
            get(project_json),
        )
        .route("/u/{username}/{project}", get(project_html))
        .route("/api/projects/{project}", put(link_repo))
        // Receipts carry log entries, so they can be bigger than other bodies.
        .route(
            "/api/submissions",
            post(submit).layer(DefaultBodyLimit::max(16 * 1024 * 1024)),
        )
        .route("/api/submissions/{id}", get(submission_json))
        .route("/s/{id}", get(submission_html))
        .route("/auth/login", get(login))
        .route("/auth/callback", get(callback))
        .layer(DefaultBodyLimit::max(256 * 1024))
        .layer(middleware::from_fn_with_state(state.clone(), rate_limit))
        .with_state(state)
}

/// How fast a client address may call each kind of route, and (for routes that
/// take a token) how fast one account may. Both must allow a request. The
/// address limit always applies, so making up new tokens doesn't help.
fn rates_for(path: &str) -> (&'static str, Rate, Option<Rate>) {
    match path {
        "/api/signup" | "/auth/login" | "/auth/callback" => ("signin", Rate::per_minute(10), None),
        // Hooks sync every 5 minutes at most. A school network can put many
        // people behind one address, so the address limit is generous.
        "/api/sync" => ("sync", Rate::per_minute(300), Some(Rate::per_minute(30))),
        "/api/submissions" => ("submit", Rate::per_minute(30), Some(Rate::per_minute(10))),
        p if p.starts_with("/api/projects/") => {
            ("link", Rate::per_minute(30), Some(Rate::per_minute(10)))
        }
        // Project pages and their JSON are polled every 30 seconds by open tabs.
        p if p.starts_with("/u/") && p[3..].contains('/') => {
            ("project", Rate::per_minute(240), None)
        }
        p if p.starts_with("/api/users/") && p.contains("/projects/") => {
            ("project", Rate::per_minute(240), None)
        }
        _ => ("read", Rate::per_minute(240), None),
    }
}

async fn rate_limit(State(s): State<AppState>, req: Request, next: Next) -> Response {
    let (class, ip_rate, token_rate) = rates_for(req.uri().path());
    let fly = s
        .trust_fly_ip
        .then(|| req.headers().get("fly-client-ip")?.to_str().ok())
        .flatten()
        .map(str::to_string);
    let peer = req
        .extensions()
        .get::<ConnectInfo<std::net::SocketAddr>>()
        .map(|c| c.0.ip().to_string());
    let ip = fly.or(peer).unwrap_or_default();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    let mut ok = s.limiter.allow(&format!("{class}|ip:{ip}"), ip_rate, now);
    if let (true, Some(rate), Some(token)) = (ok, token_rate, bearer(req.headers())) {
        let key = format!("{class}|t:{}", db::hash_token(token));
        ok = s.limiter.allow(&key, rate, now);
    }
    if ok {
        next.run(req).await
    } else {
        (
            StatusCode::TOO_MANY_REQUESTS,
            [(header::RETRY_AFTER, "60")],
            "Too many requests. Try again in a minute.",
        )
            .into_response()
    }
}

type ApiResult = Result<Response, (StatusCode, String)>;

fn err(code: StatusCode, msg: impl Into<String>) -> (StatusCode, String) {
    (code, msg.into())
}

fn internal(e: impl std::fmt::Display) -> (StatusCode, String) {
    err(
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("server error: {e}"),
    )
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn valid_username(name: &str) -> bool {
    (2..=32).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

#[derive(Deserialize)]
struct SignupBody {
    username: String,
}

async fn signup(State(s): State<AppState>, Json(body): Json<SignupBody>) -> ApiResult {
    if !s.open_signup {
        return Err(err(
            StatusCode::FORBIDDEN,
            "sign-up is closed on this server",
        ));
    }
    let username = body.username.trim().to_lowercase();
    if !valid_username(&username) {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "username must be 2-32 characters: a-z, 0-9, - or _",
        ));
    }
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(internal)?;
    let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let conn = s.conn.lock().map_err(internal)?;
    if db::user_id(&conn, &username).map_err(internal)?.is_some() {
        return Err(err(StatusCode::CONFLICT, "that username is taken"));
    }
    db::create_user(&conn, &username, &token, now()).map_err(internal)?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "username": username, "token": token })),
    )
        .into_response())
}

#[derive(Deserialize)]
struct SyncBody {
    ledger_entries: i64,
    ledger_head: String,
    days: Vec<DayRow>,
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get("authorization")?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
        .map(str::trim)
}

fn valid_date(d: &str) -> bool {
    let b = d.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

/// Reject numbers that can't be real. This is a sanity check, not the trust
/// model: submitted hours get their own audit.
fn check_rows(rows: &[DayRow], today: &str) -> Result<(), String> {
    let mut per_date: HashMap<&str, i64> = HashMap::new();
    for r in rows {
        if !valid_date(&r.date) {
            return Err(format!("bad date `{}`", r.date));
        }
        if r.date.as_str() > today {
            return Err(format!("date {} is in the future", r.date));
        }
        if r.project.is_empty() || r.project.len() > 100 {
            return Err("project names must be 1-100 bytes".into());
        }
        let nums = [
            r.credited_secs,
            r.inferred_secs,
            r.agent_alone_secs,
            r.prompts,
            r.generic_prompts,
        ];
        if nums.iter().any(|n| *n < 0) {
            return Err("negative numbers are not allowed".into());
        }
        if r.inferred_secs > r.credited_secs || r.generic_prompts > r.prompts {
            return Err(format!(
                "numbers for {} on {} don't add up",
                r.project, r.date
            ));
        }
        let day = per_date.entry(r.date.as_str()).or_default();
        *day += r.credited_secs;
        if *day > 86_400 || r.agent_alone_secs > 86_400 {
            return Err(format!("more than 24 hours on {}", r.date));
        }
    }
    Ok(())
}

async fn sync(
    State(s): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<SyncBody>,
) -> ApiResult {
    let token = bearer(&headers).ok_or(err(StatusCode::UNAUTHORIZED, "missing token"))?;
    let mut conn = s.conn.lock().map_err(internal)?;
    let (user, _) = db::user_for_token(&conn, token)
        .map_err(internal)?
        .ok_or(err(StatusCode::UNAUTHORIZED, "unknown token"))?;

    let last = db::last_ledger_entries(&conn, user).map_err(internal)?;
    if body.ledger_entries < last {
        return Err(err(
            StatusCode::CONFLICT,
            format!(
                "your log has {} entries but an earlier sync had {last}; logs only grow",
                body.ledger_entries
            ),
        ));
    }
    if body.ledger_head.len() != 64 || !body.ledger_head.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "ledger_head must be a sha256 hex hash",
        ));
    }
    // One day of slack for time zones.
    let today = ember_core::utc_date(now() + 86_400);
    check_rows(&body.days, &today).map_err(|m| err(StatusCode::BAD_REQUEST, m))?;
    // Days from before the account existed (or over a month back) can't be
    // added: the server only vouches for time it could have seen arrive.
    let created = db::user_created_at(&conn, user).map_err(internal)?;
    let earliest = ember_core::utc_date(created.max(now() - 31 * 86_400) - 86_400);
    if let Some(r) = body.days.iter().find(|r| r.date < earliest) {
        return Err(err(
            StatusCode::BAD_REQUEST,
            format!(
                "{} is too far back: this server takes days from {earliest} on",
                r.date
            ),
        ));
    }
    // The 24-hour cap holds across syncs too: rows replace the same project
    // and day, so add what's already stored for the day's other projects.
    let mut per_date: HashMap<&str, (i64, Vec<&str>)> = HashMap::new();
    for r in &body.days {
        let e = per_date.entry(r.date.as_str()).or_default();
        e.0 += r.credited_secs;
        e.1.push(r.project.as_str());
    }
    for (date, (secs, projects)) in per_date {
        let others = db::credited_on(&conn, user, date, &projects).map_err(internal)?;
        if secs + others > 86_400 {
            return Err(err(
                StatusCode::BAD_REQUEST,
                format!("more than 24 hours on {date}"),
            ));
        }
    }

    db::save_sync(
        &mut conn,
        user,
        &body.days,
        body.ledger_entries,
        &body.ledger_head,
        now(),
    )
    .map_err(internal)?;
    Ok(Json(json!({ "saved": body.days.len() })).into_response())
}

#[derive(Deserialize)]
struct ProfileQuery {
    days: Option<i64>,
}

fn profile_data(
    s: &AppState,
    username: &str,
    days: i64,
) -> Result<serde_json::Value, (StatusCode, String)> {
    let conn = s.conn.lock().map_err(internal)?;
    let user = db::user_id(&conn, username)
        .map_err(internal)?
        .ok_or(err(StatusCode::NOT_FOUND, "no such user"))?;
    let since = ember_core::utc_date(now() - days.clamp(1, 3650) * 86_400);
    let projects = db::projects(&conn, user, &since).map_err(internal)?;
    let total: i64 = projects.iter().map(|p| p.credited_secs).sum();
    let daily = db::daily(&conn, user, &since).map_err(internal)?;
    let today = ember_core::utc_date(now());
    let today_secs = daily
        .iter()
        .find(|d| d.date == today)
        .map(|d| d.credited_secs)
        .unwrap_or(0);
    let last_sync = db::last_sync_at(&conn, user).map_err(internal)?;
    let verified = db::verified_secs(&conn, user).map_err(internal)?;
    Ok(json!({
        "username": username,
        "days": days,
        "total_credited_secs": total,
        "today_credited_secs": today_secs,
        "last_sync_at": last_sync,
        "verified_secs": verified,
        "projects": projects,
        "daily": daily,
    }))
}

async fn profile_json(
    State(s): State<AppState>,
    Path(username): Path<String>,
    Query(q): Query<ProfileQuery>,
) -> ApiResult {
    Ok(Json(profile_data(&s, &username, q.days.unwrap_or(7))?).into_response())
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn hours(secs: i64) -> String {
    let m = secs / 60;
    if m >= 60 {
        format!("{}h {:02}m", m / 60, m % 60)
    } else {
        format!("{m}m")
    }
}

fn ago(secs: i64) -> String {
    match secs.max(0) {
        s if s < 90 => "just now".into(),
        s if s < 5_400 => format!("{} min ago", s / 60),
        s if s < 172_800 => format!("{} h ago", s / 3_600),
        s => format!("{} days ago", s / 86_400),
    }
}

/// A bar per day for the last `days` days (UTC): your time in colour, the AI's
/// time alone in grey behind it. Plain SVG, no scripts.
fn day_chart(data: &serde_json::Value, days: i64, now: i64) -> String {
    let mut by_date: HashMap<&str, (i64, i64)> = HashMap::new();
    for d in data["daily"].as_array().into_iter().flatten() {
        if let Some(date) = d["date"].as_str() {
            by_date.insert(
                date,
                (
                    d["credited_secs"].as_i64().unwrap_or(0),
                    d["agent_alone_secs"].as_i64().unwrap_or(0),
                ),
            );
        }
    }
    let dates: Vec<String> = (0..days)
        .rev()
        .map(|i| ember_core::utc_date(now - i * 86_400))
        .collect();
    let max = dates
        .iter()
        .map(|d| by_date.get(d.as_str()).map_or(0, |(c, a)| (*c).max(*a)))
        .max()
        .unwrap_or(0)
        .max(3_600);
    let (w, h) = (600.0, 120.0);
    let slot = w / days as f64;
    let mut bars = String::new();
    for (i, date) in dates.iter().enumerate() {
        let (credited, alone) = by_date.get(date.as_str()).copied().unwrap_or((0, 0));
        let x = i as f64 * slot + slot * 0.15;
        let bw = slot * 0.7;
        // Label each day (MM-DD) when there's room for it.
        if days <= 14 {
            bars.push_str(&format!(
                "<text class=lbl x='{:.1}' y='{}' text-anchor=middle>{}</text>",
                x + bw / 2.0,
                h + 16.0,
                escape(date.get(5..).unwrap_or(date))
            ));
        }
        for (secs, class) in [(alone, "alone"), (credited, "bar")] {
            let bh = secs as f64 / max as f64 * h;
            if bh > 0.0 {
                bars.push_str(&format!(
                    "<rect class={class} x='{x:.1}' y='{:.1}' width='{bw:.1}' height='{bh:.1}'><title>{} {}: {}</title></rect>",
                    h - bh,
                    escape(date),
                    if class == "bar" { "you" } else { "AI alone" },
                    hours(secs)
                ));
            }
        }
    }
    format!(
        "<svg viewBox='0 0 {w} {}' role=img aria-label='Time per day, last {days} days'>{bars}</svg>",
        h + 22.0
    )
}

const CSS: &str = "body{font:16px system-ui,sans-serif;max-width:640px;margin:2rem auto;padding:0 16px;color:#111;background:#fff}\
    table{width:100%;border-collapse:collapse}td,th{text-align:left;padding:6px;border-bottom:1px solid #ddd;overflow-wrap:anywhere}\
    td+td,th+th{white-space:nowrap}h1{overflow-wrap:anywhere}a{color:#c2410c}.today{font-size:2.5rem;font-weight:700;margin:.5rem 0 0}.muted{color:#666;font-size:.9rem}\
    svg{width:100%;height:auto;margin:1rem 0}.lbl{font-size:12px;fill:#666}.bar{fill:#e8590c}.alone{fill:#ccc}\
    ul.list{padding-left:1.2rem}ul.list li{margin:.3rem 0;overflow-wrap:anywhere}\
    @media(prefers-color-scheme:dark){body{color:#eee;background:#111}td,th{border-color:#333}a{color:#ffa94d}.muted{color:#999}.alone{fill:#444}.lbl{fill:#999}}";

/// Every 30 seconds, ask the JSON route for fresh numbers and update the
/// "today" total and the "last synced" text. The page's own address for the
/// JSON is in `data-json` on the body. Without scripts, the page falls back to
/// a meta refresh (inside <noscript>, so it never fires when this runs).
const LIVE_JS: &str = "(function(){var b=document.body;\
function hm(s){var m=Math.floor(s/60);return m>=60?Math.floor(m/60)+'h '+('0'+m%60).slice(-2)+'m':m+'m'}\
function ago(s){s=Math.max(0,s);return s<90?'just now':s<5400?Math.floor(s/60)+' min ago':s<172800?Math.floor(s/3600)+' h ago':Math.floor(s/86400)+' days ago'}\
setInterval(function(){fetch(b.dataset.json,{cache:'no-store'}).then(function(r){return r.json()}).then(function(d){\
document.getElementById('today').textContent=hm(d.today_credited_secs);\
document.getElementById('synced').textContent=d.last_sync_at?'Last synced '+ago(Date.now()/1000-d.last_sync_at)+'.':'Not synced yet.';\
}).catch(function(){})},30000)})()";

/// One page: shared style, the no-JS refresh fallback and the live script.
/// `title` and `json_url` must already be escaped.
fn live_page(title: &str, json_url: &str, body: &str) -> String {
    format!(
        "<!doctype html><html lang=en><meta charset=utf-8>\
         <meta name=viewport content='width=device-width,initial-scale=1'>\
         <noscript><meta http-equiv=refresh content=60></noscript>\
         <title>{title}</title><style>{CSS}</style>\
         <body data-json='{json_url}'>{body}<script>{LIVE_JS}</script>"
    )
}

fn synced_text(last_sync_at: Option<i64>) -> String {
    match last_sync_at {
        Some(t) => format!("Last synced {}.", ago(now() - t)),
        None => "Not synced yet.".to_string(),
    }
}

/// `/u/{user}/{project}` with both parts percent-encoded.
fn project_path(username: &str, project: &str) -> String {
    format!(
        "/u/{}/{}",
        ember_core::encode(username),
        ember_core::encode(project)
    )
}

async fn profile_html(
    State(s): State<AppState>,
    Path(username): Path<String>,
    Query(q): Query<ProfileQuery>,
) -> ApiResult {
    let days = q.days.unwrap_or(7);
    let data = profile_data(&s, &username, days)?;
    let mut rows = String::new();
    for p in data["projects"].as_array().into_iter().flatten() {
        let name = p["project"].as_str().unwrap_or("");
        rows.push_str(&format!(
            "<tr><td><a href='{}'>{}</a></td><td>{}</td><td>{}</td><td>{}</td></tr>",
            escape(&project_path(&username, name)),
            escape(name),
            hours(p["credited_secs"].as_i64().unwrap_or(0)),
            hours(p["agent_alone_secs"].as_i64().unwrap_or(0)),
            escape(p["last_active"].as_str().unwrap_or("")),
        ));
    }
    let name = escape(&username);
    let chart = day_chart(&data, days.clamp(1, 60), now());
    let body = format!(
        "<h1>{name}</h1>\
         <p class=today id=today>{today}</p><p class=muted>of their own work today (UTC). \
         <span id=synced>{synced}</span> This page updates every 30 seconds.</p>\
         {chart}\
         <p><strong>{}</strong> of their own work in the last {days} days. \
         Time the AI ran alone (grey) is shown but never counted.</p>\
         <p class=muted>Logged time comes from their own computer. <strong>{verified}</strong> of it is \
         backed by receipts the server checked.</p>\
         <table><tr><th>Project</th><th>Their time</th><th>AI alone</th><th>Last active</th></tr>{rows}</table>",
        hours(data["total_credited_secs"].as_i64().unwrap_or(0)),
        today = hours(data["today_credited_secs"].as_i64().unwrap_or(0)),
        synced = synced_text(data["last_sync_at"].as_i64()),
        verified = hours(data["verified_secs"].as_i64().unwrap_or(0)),
    );
    let json_url = escape(&format!(
        "/api/users/{}?days={days}",
        ember_core::encode(&username)
    ));
    Ok(Html(live_page(&format!("{name} on Ember"), &json_url, &body)).into_response())
}

fn project_data(
    s: &AppState,
    username: &str,
    project: &str,
    days: i64,
) -> Result<serde_json::Value, (StatusCode, String)> {
    let conn = s.conn.lock().map_err(internal)?;
    let user = db::user_id(&conn, username)
        .map_err(internal)?
        .ok_or(err(StatusCode::NOT_FOUND, "no such user"))?;
    let total = db::project_total(&conn, user, project)
        .map_err(internal)?
        .ok_or(err(StatusCode::NOT_FOUND, "no such project"))?;
    let since = ember_core::utc_date(now() - days.clamp(1, 3650) * 86_400);
    let daily = db::project_daily(&conn, user, project, &since).map_err(internal)?;
    let today = ember_core::utc_date(now());
    let today_secs = daily
        .iter()
        .find(|d| d.date == today)
        .map_or(0, |d| d.credited_secs);
    let receipts: Vec<serde_json::Value> = db::project_receipts(&conn, user, project)
        .map_err(internal)?
        .into_iter()
        .map(|r| {
            let review: serde_json::Value = serde_json::from_str(&r.review).unwrap_or_default();
            json!({
                "id": r.id,
                "url": format!("/s/{}", r.id),
                "created_at": r.created_at,
                "claimed_secs": r.claimed_secs,
                "supported_secs": review["review"]["recomputed_secs"].as_i64().unwrap_or(0),
                "verified_secs": r.verified_secs,
            })
        })
        .collect();
    Ok(json!({
        "username": username,
        "project": project,
        "days": days,
        "total_credited_secs": total,
        "today_credited_secs": today_secs,
        "verified_secs": db::project_verified_secs(&conn, user, project).map_err(internal)?,
        "last_sync_at": db::last_sync_at(&conn, user).map_err(internal)?,
        "repo_url": db::repo_for(&conn, user, project).map_err(internal)?,
        "daily": daily,
        "receipts": receipts,
    }))
}

async fn project_json(
    State(s): State<AppState>,
    Path((username, project)): Path<(String, String)>,
    Query(q): Query<ProfileQuery>,
) -> ApiResult {
    Ok(Json(project_data(&s, &username, &project, q.days.unwrap_or(7))?).into_response())
}

fn receipt_list(data: &serde_json::Value) -> String {
    let items: String = data["receipts"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| {
            format!(
                "<li><a href='{}'>{}</a>: claimed {}, log supports {}{}</li>",
                escape(r["url"].as_str().unwrap_or("")),
                escape(&ember_core::utc_date(r["created_at"].as_i64().unwrap_or(0))),
                hours(r["claimed_secs"].as_i64().unwrap_or(0)),
                hours(r["supported_secs"].as_i64().unwrap_or(0)),
                if r["verified_secs"].as_i64().unwrap_or(0) > 0 {
                    ", verified"
                } else {
                    ""
                },
            )
        })
        .collect();
    if items.is_empty() {
        "<p class=muted>No receipts submitted for this project yet.</p>".to_string()
    } else {
        format!("<ul class=list>{items}</ul>")
    }
}

async fn project_html(
    State(s): State<AppState>,
    Path((username, project)): Path<(String, String)>,
    Query(q): Query<ProfileQuery>,
) -> ApiResult {
    let days = q.days.unwrap_or(7);
    let data = project_data(&s, &username, &project, days)?;
    let secs = |k: &str| hours(data[k].as_i64().unwrap_or(0));
    let repo = match data["repo_url"].as_str() {
        Some(url) => format!(
            "<p>Code: <a href='{u}' rel=noopener>{}</a></p>",
            escape(url.trim_start_matches("https://github.com/")),
            u = escape(url)
        ),
        None => {
            "<p class=muted>No GitHub repo linked. Run <code>ember link</code> in the project.</p>"
                .to_string()
        }
    };
    let body = format!(
        "<p class=muted><a href='/u/{user_enc}'>{user}</a> / project</p><h1>{name}</h1>{repo}\
         <p class=today id=today>{today}</p><p class=muted>of their own work today (UTC). \
         <span id=synced>{synced}</span> This page updates every 30 seconds.</p>\
         {chart}\
         <p><strong>{total}</strong> of their own work on this project, all time. \
         Time the AI ran alone (grey) is shown but never counted.</p>\
         <p class=muted><strong>{verified}</strong> of it is backed by receipts the server checked.</p>\
         <h2>Receipts</h2>{receipts}",
        user_enc = escape(&ember_core::encode(&username)),
        user = escape(&username),
        name = escape(&project),
        today = secs("today_credited_secs"),
        synced = synced_text(data["last_sync_at"].as_i64()),
        chart = day_chart(&data, days.clamp(1, 60), now()),
        total = secs("total_credited_secs"),
        verified = secs("verified_secs"),
        receipts = receipt_list(&data),
    );
    let json_url = escape(&format!(
        "/api/users/{}/projects/{}?days={days}",
        ember_core::encode(&username),
        ember_core::encode(&project)
    ));
    let title = format!("{} on Ember", escape(&project));
    Ok(Html(live_page(&title, &json_url, &body)).into_response())
}

#[derive(Deserialize)]
struct RepoBody {
    repo_url: String,
}

/// Link one of your projects to its GitHub repo.
async fn link_repo(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(project): Path<String>,
    Json(body): Json<RepoBody>,
) -> ApiResult {
    let token = bearer(&headers).ok_or(err(StatusCode::UNAUTHORIZED, "missing token"))?;
    if project.is_empty() || project.len() > 100 {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "project names must be 1-100 bytes",
        ));
    }
    let Some(url) = ember_core::valid_repo_url(&body.repo_url) else {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "repo_url must look like https://github.com/owner/name",
        ));
    };
    let conn = s.conn.lock().map_err(internal)?;
    let (user, _) = db::user_for_token(&conn, token)
        .map_err(internal)?
        .ok_or(err(StatusCode::UNAUTHORIZED, "unknown token"))?;
    db::set_repo(&conn, user, &project, url).map_err(internal)?;
    Ok(Json(json!({ "project": project, "repo_url": url })).into_response())
}

/// Check a receipt against what this account synced before, using the
/// server's own clock and hashes:
/// - a synced head pins the hash of one entry; a different hash there means
///   the log was rebuilt after the fact;
/// - an entry the server had already counted at sync time can't carry a
///   timestamp later than that sync, or the clock was faked.
fn anchor_flags(
    entries: &[SegmentEntry],
    heads: &[db::SyncHead],
    now: i64,
) -> (usize, Vec<String>) {
    // Five minutes of slack for ordinary clock drift.
    const SLACK: i64 = 300;
    let mut matched = 0;
    let mut flags = Vec::new();
    for h in heads {
        let seq = h.entries - 1;
        if let Some(e) = entries.iter().find(|e| e.seq() as i64 == seq) {
            if e.hash() == h.head {
                matched += 1;
            } else {
                flags.push(format!(
                    "Entry {seq} differs from the one this account synced earlier: the log was rewritten."
                ));
            }
        }
        let late = entries.iter().any(|e| {
            (e.seq() as i64) < h.entries && e.event().is_some_and(|ev| ev.ts > h.at + SLACK)
        });
        if late {
            flags.push(
                "Some entries are timestamped after the server had already received them: the clock was changed."
                    .into(),
            );
        }
    }
    if entries
        .iter()
        .any(|e| e.event().is_some_and(|ev| ev.ts > now + SLACK))
    {
        flags.push("Some entries are timestamped in the future.".into());
    }
    flags.sort();
    flags.dedup();
    (matched, flags)
}

async fn submit(
    State(s): State<AppState>,
    headers: HeaderMap,
    Json(r): Json<Receipt>,
) -> ApiResult {
    let token = bearer(&headers).ok_or(err(StatusCode::UNAUTHORIZED, "missing token"))?;
    if r.version != 1 {
        return Err(err(StatusCode::BAD_REQUEST, "unsupported receipt version"));
    }
    if r.project.is_empty() || r.project.len() > 100 || r.from > r.to || r.entries.is_empty() {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "receipt is empty or malformed",
        ));
    }
    let (user, username) = {
        let conn = s.conn.lock().map_err(internal)?;
        db::user_for_token(&conn, token)
            .map_err(internal)?
            .ok_or(err(StatusCode::UNAUTHORIZED, "unknown token"))?
    };
    // The server never trusts the client's own review: it re-runs it, without
    // holding the database, so a big receipt can't stall everyone else.
    let r = Arc::new(r);
    let rr = Arc::clone(&r);
    let mut review = tokio::task::spawn_blocking(move || receipt::review(&rr))
        .await
        .map_err(internal)?;
    let conn = s.conn.lock().map_err(internal)?;
    let heads = db::sync_heads(&conn, user).map_err(internal)?;
    let (anchored, mut flags) = anchor_flags(&r.entries, &heads, now());
    review.flags.append(&mut flags);
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(internal)?;
    let id: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let review_json = json!({ "review": review, "anchored_heads": anchored });
    let receipt_text = serde_json::to_string(&*r).map_err(internal)?;
    let review_text = review_json.to_string();
    // Only a receipt whose chain holds and that nothing flagged counts as
    // verified time on the profile.
    let verified = if review.chain_ok && review.flags.is_empty() {
        review.recomputed_secs.min(r.claimed_secs)
    } else {
        0
    };
    let new = db::NewSubmission {
        id: &id,
        user,
        project: &r.project,
        claimed_secs: r.claimed_secs,
        receipt: &receipt_text,
        review: &review_text,
        from: r.from,
        to: r.to,
        verified_secs: verified,
    };
    db::save_submission(&conn, &new, now()).map_err(internal)?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "id": id,
            "url": format!("/s/{id}"),
            "username": username,
            "review": review,
            "anchored_heads": anchored,
        })),
    )
        .into_response())
}

fn load_submission(s: &AppState, id: &str) -> Result<db::Submission, (StatusCode, String)> {
    if id.len() != 32 || !id.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(err(StatusCode::NOT_FOUND, "no such submission"));
    }
    let conn = s.conn.lock().map_err(internal)?;
    db::submission(&conn, id)
        .map_err(internal)?
        .ok_or(err(StatusCode::NOT_FOUND, "no such submission"))
}

async fn submission_json(State(s): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let sub = load_submission(&s, &id)?;
    let receipt: serde_json::Value = serde_json::from_str(&sub.receipt).map_err(internal)?;
    let review: serde_json::Value = serde_json::from_str(&sub.review).map_err(internal)?;
    Ok(Json(json!({
        "id": id,
        "username": sub.username,
        "project": sub.project,
        "created_at": sub.created_at,
        "review": review["review"],
        "anchored_heads": review["anchored_heads"],
        "receipt": receipt,
    }))
    .into_response())
}

/// A short commit hash, linked to the commit on GitHub when the project has a
/// linked repo and the hash is really hex.
fn commit_hash(repo: Option<&str>, hash: &str) -> String {
    let short = escape(&hash.chars().take(8).collect::<String>());
    match repo {
        Some(repo) if !hash.is_empty() && hash.bytes().all(|b| b.is_ascii_hexdigit()) => format!(
            "<a href='{}/commit/{}' rel=noopener><code>{short}</code></a>",
            escape(repo),
            escape(hash)
        ),
        _ => format!("<code>{short}</code>"),
    }
}

async fn submission_html(State(s): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let sub = load_submission(&s, &id)?;
    let review: serde_json::Value = serde_json::from_str(&sub.review).map_err(internal)?;
    let r = &review["review"];
    let receipt: Receipt = serde_json::from_str(&sub.receipt).map_err(internal)?;
    let n = |k: &str| r[k].as_i64().unwrap_or(0);
    let flags: Vec<&str> = r["flags"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| f.as_str())
        .collect();
    let flag_html = if flags.is_empty() {
        "<p class=ok>Nothing stood out.</p>".to_string()
    } else {
        let items: String = flags
            .iter()
            .map(|f| format!("<li>{}</li>", escape(f)))
            .collect();
        format!("<ul class=flags>{items}</ul>")
    };
    let repo = {
        let conn = s.conn.lock().map_err(internal)?;
        db::repo_for(&conn, sub.user, &sub.project).map_err(internal)?
    };
    let commits: String = receipt
        .commits
        .iter()
        .map(|c| {
            format!(
                "<li>{} {}</li>",
                commit_hash(repo.as_deref(), &c.hash),
                escape(&c.subject)
            )
        })
        .collect();
    let commits = if commits.is_empty() {
        "<p>None in this window.</p>".to_string()
    } else {
        format!("<ul>{commits}</ul>")
    };
    let chain = if r["chain_ok"].as_bool() == Some(true) {
        "intact"
    } else {
        "<strong>broken</strong>"
    };
    let page = format!(
        "<!doctype html><html lang=en><meta charset=utf-8>\
         <meta name=viewport content='width=device-width,initial-scale=1'>\
         <title>Ember receipt</title>\
         <style>body{{font:16px system-ui,sans-serif;max-width:640px;margin:2rem auto;padding:0 16px;color:#111;background:#fff}}\
         dl{{display:grid;grid-template-columns:auto 1fr;gap:4px 16px}}dt{{color:#555}}dd{{margin:0}}\
         .flags li{{color:#a40}}.ok{{color:#070}}a{{color:#c2410c}}h1{{overflow-wrap:anywhere}}\
         @media(prefers-color-scheme:dark){{body{{color:#eee;background:#111}}dt{{color:#aaa}}a{{color:#ffa94d}}.flags li{{color:#fb6}}.ok{{color:#6d6}}}}</style>\
         <h1><a href='{project_href}'>{project}</a></h1><p>Submitted by <a href='/u/{user_enc}'>{user}</a>. \
         The server re-ran the credit rules on this log.</p>\
         <dl><dt>Claimed</dt><dd>{claimed}</dd><dt>Log supports</dt><dd>{credited}</dd>\
         <dt>AI ran alone</dt><dd>{alone} (not counted)</dd>\
         <dt>Prompts</dt><dd>{prompts} ({generic} generic)</dd>\
         <dt>Log chain</dt><dd>{chain}</dd><dt>Matches earlier syncs</dt><dd>{anchored}</dd></dl>\
         <h2>For the reviewer</h2>{flag_html}<h2>Commits</h2>{commits}",
        project = escape(&sub.project),
        project_href = escape(&project_path(&sub.username, &sub.project)),
        user_enc = escape(&ember_core::encode(&sub.username)),
        user = escape(&sub.username),
        claimed = hours(n("claimed_secs")),
        credited = hours(n("recomputed_secs")),
        alone = hours(n("agent_alone_secs")),
        prompts = n("prompts"),
        generic = n("generic_prompts"),
        anchored = review["anchored_heads"].as_i64().unwrap_or(0),
    );
    Ok(Html(page).into_response())
}

fn random_hex(bytes: usize) -> Result<String, (StatusCode, String)> {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).map_err(internal)?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

const STATE_COOKIE: &str = "ember_state";

fn not_set_up() -> (StatusCode, String) {
    err(
        StatusCode::NOT_FOUND,
        "Hack Club sign-in isn't set up on this server",
    )
}

/// Send the browser to Hack Club to sign in.
async fn login(State(s): State<AppState>) -> ApiResult {
    let hc = s.hackclub.as_ref().ok_or_else(not_set_up)?;
    let state = random_hex(16)?;
    s.states.add(state.clone(), now());
    let secure = if s.public_url.starts_with("https://") {
        "; Secure"
    } else {
        ""
    };
    // The cookie ties the callback to this browser, so nobody can finish a
    // sign-in they started and land you in their account.
    let cookie =
        format!("{STATE_COOKIE}={state}; Path=/auth; Max-Age=600; HttpOnly; SameSite=Lax{secure}");
    Ok((
        StatusCode::FOUND,
        [
            (header::LOCATION, hc.authorize_url(&state)),
            (header::SET_COOKIE, cookie),
        ],
    )
        .into_response())
}

#[derive(Deserialize)]
struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v)
}

/// Hack Club sends the browser back here with a code.
async fn callback(
    State(s): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<CallbackQuery>,
) -> ApiResult {
    let hc = s.hackclub.clone().ok_or_else(not_set_up)?;
    if q.error.is_some() {
        return Err(err(StatusCode::BAD_REQUEST, "Sign-in was cancelled."));
    }
    let (Some(code), Some(state)) = (q.code, q.state) else {
        return Err(err(StatusCode::BAD_REQUEST, "missing code or state"));
    };
    let from_this_browser = cookie(&headers, STATE_COOKIE) == Some(state.as_str());
    if !from_this_browser || !s.states.take(&state, now()) {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "This sign-in link expired or didn't start here. Try signing in again.",
        ));
    }
    let identity = tokio::task::spawn_blocking(move || hc.identity(&code))
        .await
        .map_err(internal)?
        .map_err(|m| err(StatusCode::BAD_GATEWAY, m))?;
    if identity.id.is_empty() || identity.id.len() > 200 {
        return Err(err(
            StatusCode::BAD_GATEWAY,
            "Hack Club sent no identity id",
        ));
    }

    let token = random_hex(32)?;
    let conn = s.conn.lock().map_err(internal)?;
    let (username, is_new) = match db::user_for_hc(&conn, &identity.id).map_err(internal)? {
        Some((user, username)) => {
            db::set_token(&conn, user, &token).map_err(internal)?;
            (username, false)
        }
        None => {
            let base = auth::base_username(&identity);
            let username = std::iter::once(base.clone())
                .chain((2..1000).map(|n| format!("{base}-{n}")))
                .find(|u| matches!(db::user_id(&conn, u), Ok(None)))
                .ok_or_else(|| internal("no free username"))?;
            db::create_hc_user(&conn, &username, &identity.id, &token, now()).map_err(internal)?;
            (username, true)
        }
    };
    drop(conn);

    let name = escape(&username);
    let command = escape(&format!(
        "ember login --server {} --token {token}",
        s.public_url
    ));
    let intro = if is_new {
        format!("Welcome, <strong>{name}</strong>. Your Ember account is ready.")
    } else {
        format!(
            "Signed in as <strong>{name}</strong>. This is a new token: the old one stops working."
        )
    };
    let page = format!(
        "<!doctype html><html lang=en><meta charset=utf-8>\
         <meta name=viewport content='width=device-width,initial-scale=1'>\
         <title>Signed in to Ember</title>\
         <style>body{{font:16px system-ui,sans-serif;max-width:640px;margin:2rem auto;padding:0 16px;color:#111;background:#fff}}\
         pre{{white-space:pre-wrap;word-break:break-all;background:#f3f3f3;padding:12px;border-radius:6px}}\
         @media(prefers-color-scheme:dark){{body{{color:#eee;background:#111}}pre{{background:#222}}}}</style>\
         <h1>You're in</h1><p>{intro}</p>\
         <p>Run this once on each computer you code on. Keep the token private: it's your password for syncing.</p>\
         <pre>{command}</pre>\
         <p>Your public profile: <a href='/u/{name}'>/u/{name}</a></p>"
    );
    Ok((
        [
            (header::CACHE_CONTROL, "no-store".to_string()),
            (
                header::SET_COOKIE,
                format!("{STATE_COOKIE}=; Path=/auth; Max-Age=0"),
            ),
        ],
        Html(page),
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    fn app() -> Router {
        router(AppState::new(db::open(":memory:").unwrap(), true))
    }

    async fn call(
        app: &Router,
        method: &str,
        uri: &str,
        token: Option<&str>,
        body: serde_json::Value,
    ) -> (StatusCode, String) {
        let mut req = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json");
        if let Some(t) = token {
            req = req.header("authorization", format!("Bearer {t}"));
        }
        let body = if method == "GET" {
            Body::empty()
        } else {
            Body::from(body.to_string())
        };
        let res = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    fn today() -> String {
        ember_core::utc_date(now())
    }

    fn day(project: &str, credited: i64) -> serde_json::Value {
        json!({"date": today(), "project": project, "credited_secs": credited, "inferred_secs": 0,
               "agent_alone_secs": 600, "prompts": 3, "generic_prompts": 0})
    }

    const HEAD: &str = "9e6cc4d7dfb19749be3808b07b230d2e67781686b1ac0dec606dc7f33739461c";

    async fn signup_token(app: &Router, name: &str) -> String {
        let (code, body) = call(app, "POST", "/api/signup", None, json!({"username": name})).await;
        assert_eq!(code, StatusCode::CREATED, "{body}");
        serde_json::from_str::<serde_json::Value>(&body).unwrap()["token"]
            .as_str()
            .unwrap()
            .to_string()
    }

    #[tokio::test]
    async fn signup_sync_and_public_profile() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let (code, body) = call(&app, "POST", "/api/sync", Some(&token),
            json!({"ledger_entries": 10, "ledger_head": HEAD, "days": [day("my-game", 3600), day("site", 600)]})).await;
        assert_eq!(code, StatusCode::OK, "{body}");

        let (code, body) = call(&app, "GET", "/api/users/luke", None, json!(null)).await;
        assert_eq!(code, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["total_credited_secs"], 4200);
        assert_eq!(v["projects"][0]["project"], "my-game");

        // Syncing the same day again replaces, never doubles.
        call(
            &app,
            "POST",
            "/api/sync",
            Some(&token),
            json!({"ledger_entries": 12, "ledger_head": HEAD, "days": [day("my-game", 4000)]}),
        )
        .await;
        let (_, body) = call(&app, "GET", "/api/users/luke", None, json!(null)).await;
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["total_credited_secs"], 4600);

        let (code, html) = call(&app, "GET", "/u/luke", None, json!(null)).await;
        assert_eq!(code, StatusCode::OK);
        assert!(html.contains("1h 16m"));
    }

    #[tokio::test]
    async fn bad_tokens_and_closed_signup() {
        let app = app();
        let (code, _) = call(
            &app,
            "POST",
            "/api/sync",
            Some("nope"),
            json!({"ledger_entries": 1, "ledger_head": HEAD, "days": []}),
        )
        .await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);
        let closed = router(AppState::new(db::open(":memory:").unwrap(), false));
        let (code, _) = call(
            &closed,
            "POST",
            "/api/signup",
            None,
            json!({"username": "luke"}),
        )
        .await;
        assert_eq!(code, StatusCode::FORBIDDEN);
        let (code, _) = call(
            &app,
            "POST",
            "/api/signup",
            None,
            json!({"username": "<script>"}),
        )
        .await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn impossible_numbers_and_shrinking_logs_are_rejected() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let sync = |entries: i64, days: serde_json::Value| json!({"ledger_entries": entries, "ledger_head": HEAD, "days": days});
        let (code, _) = call(
            &app,
            "POST",
            "/api/sync",
            Some(&token),
            sync(5, json!([day("a", 50_000), day("b", 50_000)])),
        )
        .await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "more than 24h in one day");
        let mut future = day("a", 60);
        future["date"] = json!("2999-01-01");
        let (code, _) = call(
            &app,
            "POST",
            "/api/sync",
            Some(&token),
            sync(5, json!([future])),
        )
        .await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
        let (code, _) = call(
            &app,
            "POST",
            "/api/sync",
            Some(&token),
            sync(5, json!([day("a", 60)])),
        )
        .await;
        assert_eq!(code, StatusCode::OK);
        let (code, body) = call(
            &app,
            "POST",
            "/api/sync",
            Some(&token),
            sync(3, json!([day("a", 60)])),
        )
        .await;
        assert_eq!(code, StatusCode::CONFLICT, "{body}");
    }

    #[tokio::test]
    async fn profile_html_escapes_project_names() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        call(&app, "POST", "/api/sync", Some(&token),
            json!({"ledger_entries": 1, "ledger_head": HEAD, "days": [day("<img src=x onerror=alert(1)>", 60)]})).await;
        let (_, html) = call(&app, "GET", "/u/luke", None, json!(null)).await;
        assert!(!html.contains("<img"));
        assert!(html.contains("&lt;img"));
    }

    #[tokio::test]
    async fn unknown_profile_is_404() {
        let (code, _) = call(&app(), "GET", "/api/users/nobody", None, json!(null)).await;
        assert_eq!(code, StatusCode::NOT_FOUND);
    }

    fn receipt_json() -> (serde_json::Value, Vec<ember_core::Entry>) {
        use ember_core::event::PromptStats;
        use ember_core::{Entry, Event, EventKind};
        let ev = |ts, project: &str, kind| Event {
            ts,
            project: project.into(),
            tool: "t".into(),
            kind,
        };
        let prompt = || {
            EventKind::Prompt(PromptStats {
                chars: 30,
                words: 6,
                generic: false,
            })
        };
        let events = vec![
            ev(1_000, "game", prompt()),
            ev(1_060, "<b>secret</b>", EventKind::HumanEdit),
            ev(1_200, "game", EventKind::AgentStop),
            ev(1_260, "game", EventKind::HumanEdit),
            ev(1_300, "game", prompt()),
        ];
        let mut ledger: Vec<Entry> = Vec::new();
        for e in events {
            let next = Entry::next(ledger.last(), e);
            ledger.push(next);
        }
        let r = receipt::build(&ledger, "game", 1_000, 1_400, vec![]);
        (serde_json::to_value(&r).unwrap(), ledger)
    }

    #[tokio::test]
    async fn receipts_are_rechecked_and_shown() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let (mut r, _) = receipt_json();
        let claimed = r["claimed_secs"].as_i64().unwrap();
        assert!(claimed > 0);
        r["claimed_secs"] = json!(claimed + 7_200);
        let (code, body) = call(&app, "POST", "/api/submissions", Some(&token), r).await;
        assert_eq!(code, StatusCode::CREATED, "{body}");
        let reply: serde_json::Value = serde_json::from_str(&body).unwrap();
        let flags = reply["review"]["flags"].to_string();
        assert!(flags.contains("Claims"), "{flags}");
        let id = reply["id"].as_str().unwrap();

        let (code, body) = call(
            &app,
            "GET",
            &format!("/api/submissions/{id}"),
            None,
            json!(null),
        )
        .await;
        assert_eq!(code, StatusCode::OK);
        assert!(!body.contains("secret"), "other projects must stay hidden");
        let (code, html) = call(&app, "GET", &format!("/s/{id}"), None, json!(null)).await;
        assert_eq!(code, StatusCode::OK);
        assert!(html.contains("Claims"));
        assert!(!html.contains("<b>"));

        let (code, _) = call(&app, "GET", "/s/nope", None, json!(null)).await;
        assert_eq!(code, StatusCode::NOT_FOUND);
        let (code, _) = call(&app, "POST", "/api/submissions", None, receipt_json().0).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn rewritten_logs_dont_match_earlier_syncs() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let (r, ledger) = receipt_json();
        // Sync the real head of entry 2, then submit a receipt from a rebuilt log.
        let head = ledger[2].hash.clone();
        let (code, body) = call(
            &app,
            "POST",
            "/api/sync",
            Some(&token),
            json!({"ledger_entries": 3, "ledger_head": head, "days": []}),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{body}");

        let (code, body) = call(&app, "POST", "/api/submissions", Some(&token), r.clone()).await;
        assert_eq!(code, StatusCode::CREATED);
        let reply: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(reply["anchored_heads"], 1);
        assert_eq!(reply["review"]["flags"], json!([]));

        let mut forged = r;
        forged["entries"][2]["hash"] = json!("f".repeat(64));
        let (_, body) = call(&app, "POST", "/api/submissions", Some(&token), forged).await;
        let reply: serde_json::Value = serde_json::from_str(&body).unwrap();
        let flags = reply["review"]["flags"].to_string();
        assert!(flags.contains("rewritten"), "{flags}");
    }

    #[test]
    fn faked_clocks_are_flagged() {
        let (r, _) = receipt_json();
        let r: Receipt = serde_json::from_value(r).unwrap();
        // The server saw 3 entries at t=1100, but entry 2 claims t=1200.
        let heads = vec![db::SyncHead {
            entries: 3,
            head: r.entries[2].hash().to_string(),
            at: 600,
        }];
        let (matched, flags) = anchor_flags(&r.entries, &heads, 10_000);
        assert_eq!(matched, 1);
        assert!(
            flags.iter().any(|f| f.contains("clock was changed")),
            "{flags:?}"
        );
        let (_, flags) = anchor_flags(&r.entries, &[], 500);
        assert!(flags.iter().any(|f| f.contains("future")), "{flags:?}");
        let (_, flags) = anchor_flags(&r.entries, &[], 10_000);
        assert!(flags.is_empty(), "{flags:?}");
    }

    #[tokio::test]
    async fn profile_shows_today_and_a_chart() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        call(
            &app,
            "POST",
            "/api/sync",
            Some(&token),
            json!({"ledger_entries": 1, "ledger_head": HEAD, "days": [day("game", 5_400)]}),
        )
        .await;
        let (_, body) = call(&app, "GET", "/api/users/luke", None, json!(null)).await;
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["today_credited_secs"], 5_400);
        assert!(v["last_sync_at"].as_i64().is_some());
        let (_, html) = call(&app, "GET", "/u/luke", None, json!(null)).await;
        assert!(html.contains("1h 30m"), "{html}");
        assert!(html.contains("<svg"));
        assert!(html.contains("http-equiv=refresh"));
        assert!(html.contains("just now"));
    }

    #[test]
    fn chart_has_one_slot_per_day() {
        let now = 1_700_000_000;
        let data = json!({"daily": [
            {"date": ember_core::utc_date(now), "credited_secs": 3600, "agent_alone_secs": 7200},
            {"date": "<script>", "credited_secs": 1, "agent_alone_secs": 0}
        ]});
        let svg = day_chart(&data, 7, now);
        assert_eq!(svg.matches("class=bar").count(), 1);
        assert_eq!(svg.matches("class=alone").count(), 1);
        assert!(!svg.contains("<script>"));
    }

    struct FakeHackClub;

    impl auth::Provider for FakeHackClub {
        fn authorize_url(&self, state: &str) -> String {
            format!("https://auth.example/authorize?state={state}")
        }
        fn identity(&self, code: &str) -> Result<auth::Identity, String> {
            match code {
                "bad" => Err("Hack Club didn't accept the sign-in".into()),
                _ => Ok(auth::Identity {
                    id: format!("ident!{code}"),
                    first_name: Some("Luke".into()),
                    slack_id: None,
                }),
            }
        }
    }

    fn hc_app() -> Router {
        router(
            AppState::new(db::open(":memory:").unwrap(), false)
                .with_hackclub(Arc::new(FakeHackClub), "https://ember.example/"),
        )
    }

    /// Start a sign-in; returns the state and the cookie header to send back.
    async fn start_login(app: &Router) -> (String, String) {
        let res = app
            .clone()
            .oneshot(Request::get("/auth/login").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::FOUND);
        let loc = res.headers()[header::LOCATION]
            .to_str()
            .unwrap()
            .to_string();
        let state = loc.split("state=").nth(1).unwrap().to_string();
        let set = res.headers()[header::SET_COOKIE].to_str().unwrap();
        assert!(set.contains("HttpOnly") && set.contains("Secure"), "{set}");
        let cookie = set.split(';').next().unwrap().to_string();
        (state, cookie)
    }

    async fn finish_login(app: &Router, uri: &str, cookie: &str) -> (StatusCode, String) {
        let res = app
            .clone()
            .oneshot(
                Request::get(uri)
                    .header(header::COOKIE, cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    fn token_from(page: &str) -> String {
        page.split("--token ").nth(1).unwrap()[..64].to_string()
    }

    #[tokio::test]
    async fn hack_club_sign_in_creates_then_reuses_an_account() {
        let app = hc_app();
        let (state, cookie) = start_login(&app).await;
        let (code, page) = finish_login(
            &app,
            &format!("/auth/callback?code=c1&state={state}"),
            &cookie,
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{page}");
        assert!(page.contains("Welcome, <strong>luke</strong>"));
        assert!(page.contains("ember login --server https://ember.example --token"));
        let first = token_from(&page);
        let (code, _) = call(
            &app,
            "POST",
            "/api/sync",
            Some(&first),
            json!({"ledger_entries": 1, "ledger_head": HEAD, "days": []}),
        )
        .await;
        assert_eq!(code, StatusCode::OK);

        // Signing in again finds the same account and rotates the token.
        let (state, cookie) = start_login(&app).await;
        let (_, page) = finish_login(
            &app,
            &format!("/auth/callback?code=c1&state={state}"),
            &cookie,
        )
        .await;
        assert!(
            page.contains("Signed in as <strong>luke</strong>"),
            "{page}"
        );
        let second = token_from(&page);
        assert_ne!(first, second);
        let (code, _) = call(
            &app,
            "POST",
            "/api/sync",
            Some(&first),
            json!({"ledger_entries": 1, "ledger_head": HEAD, "days": []}),
        )
        .await;
        assert_eq!(
            code,
            StatusCode::UNAUTHORIZED,
            "old token must stop working"
        );

        // A different person with the same first name gets their own account.
        let (state, cookie) = start_login(&app).await;
        let (_, page) = finish_login(
            &app,
            &format!("/auth/callback?code=c2&state={state}"),
            &cookie,
        )
        .await;
        assert!(page.contains("Welcome, <strong>luke-2</strong>"), "{page}");
    }

    #[tokio::test]
    async fn forged_or_replayed_callbacks_are_refused() {
        let app = hc_app();
        let (state, _cookie) = start_login(&app).await;
        let uri = format!("/auth/callback?code=c1&state={state}");
        // Wrong browser (no matching cookie).
        let (code, _) = finish_login(&app, &uri, "ember_state=someone-else").await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
        // A state the server never issued.
        let (code, _) =
            finish_login(&app, "/auth/callback?code=c1&state=abc", "ember_state=abc").await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
        // Hack Club refusing the code.
        let (state, cookie) = start_login(&app).await;
        let (code, _) = finish_login(
            &app,
            &format!("/auth/callback?code=bad&state={state}"),
            &cookie,
        )
        .await;
        assert_eq!(code, StatusCode::BAD_GATEWAY);
        // Used once: a replay fails.
        let (state, cookie) = start_login(&app).await;
        let uri = format!("/auth/callback?code=c1&state={state}");
        assert_eq!(finish_login(&app, &uri, &cookie).await.0, StatusCode::OK);
        assert_eq!(
            finish_login(&app, &uri, &cookie).await.0,
            StatusCode::BAD_REQUEST
        );
    }

    #[tokio::test]
    async fn sign_in_is_off_unless_configured() {
        let (code, _) = call(&app(), "GET", "/auth/login", None, json!(null)).await;
        assert_eq!(code, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn sign_in_and_sync_are_rate_limited() {
        let app = app();
        let mut codes = Vec::new();
        for i in 0..12 {
            let (code, _) = call(
                &app,
                "POST",
                "/api/signup",
                None,
                json!({"username": format!("u{i}")}),
            )
            .await;
            codes.push(code);
        }
        assert_eq!(
            codes.iter().filter(|c| **c == StatusCode::CREATED).count(),
            10
        );
        assert_eq!(codes[11], StatusCode::TOO_MANY_REQUESTS);

        // Syncs count per account, so one busy account doesn't block another.
        let app = super::tests::app();
        let a = signup_token(&app, "aaa").await;
        let b = signup_token(&app, "bbb").await;
        let body = json!({"ledger_entries": 1, "ledger_head": HEAD, "days": []});
        for _ in 0..30 {
            assert_eq!(
                call(&app, "POST", "/api/sync", Some(&a), body.clone())
                    .await
                    .0,
                StatusCode::OK
            );
        }
        assert_eq!(
            call(&app, "POST", "/api/sync", Some(&a), body.clone())
                .await
                .0,
            StatusCode::TOO_MANY_REQUESTS
        );
        assert_eq!(
            call(&app, "POST", "/api/sync", Some(&b), body).await.0,
            StatusCode::OK
        );
    }

    #[tokio::test]
    async fn the_daily_cap_holds_across_syncs_and_old_days_are_refused() {
        let app = app();
        let t = signup_token(&app, "luke").await;
        let sync = |days: serde_json::Value| json!({"ledger_entries": 1, "ledger_head": HEAD, "days": days});
        let (code, _) = call(
            &app,
            "POST",
            "/api/sync",
            Some(&t),
            sync(json!([day("a", 50_000)])),
        )
        .await;
        assert_eq!(code, StatusCode::OK);
        // A second sync for another project can't push the day past 24 h...
        let (code, body) = call(
            &app,
            "POST",
            "/api/sync",
            Some(&t),
            sync(json!([day("b", 50_000)])),
        )
        .await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{body}");
        // ...but replacing the same project's row is fine.
        let (code, _) = call(
            &app,
            "POST",
            "/api/sync",
            Some(&t),
            sync(json!([day("a", 60_000)])),
        )
        .await;
        assert_eq!(code, StatusCode::OK);
        // Days from before the account existed are refused.
        let mut old = day("a", 600);
        old["date"] = json!("2020-01-01");
        let (code, body) = call(&app, "POST", "/api/sync", Some(&t), sync(json!([old]))).await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
        assert!(body.contains("too far back"), "{body}");
    }

    #[tokio::test]
    async fn only_clean_receipts_count_as_verified_and_overlaps_count_once() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let (r, _) = receipt_json();
        let claimed = r["claimed_secs"].as_i64().unwrap();
        for _ in 0..2 {
            let (code, _) = call(&app, "POST", "/api/submissions", Some(&token), r.clone()).await;
            assert_eq!(code, StatusCode::CREATED);
        }
        let mut inflated = r.clone();
        inflated["claimed_secs"] = json!(claimed + 7_200);
        inflated["from"] = json!(5_000);
        inflated["to"] = json!(6_000);
        call(&app, "POST", "/api/submissions", Some(&token), inflated).await;
        let (_, body) = call(&app, "GET", "/api/users/luke", None, json!(null)).await;
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["verified_secs"], claimed, "{v}");
        let (_, html) = call(&app, "GET", "/u/luke", None, json!(null)).await;
        assert!(html.contains("backed by receipts"));
    }

    #[tokio::test]
    async fn healthz_answers() {
        let (code, body) = call(&app(), "GET", "/healthz", None, json!(null)).await;
        assert_eq!((code, body.as_str()), (StatusCode::OK, "ok"));
    }

    const ODD: &str = "my game <script>alert(1)</script> & co";

    async fn synced_odd_project() -> (Router, String) {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let body = json!({"ledger_entries": 3, "ledger_head": HEAD, "days": [day(ODD, 1800), day("site", 600)]});
        let (code, text) = call(&app, "POST", "/api/sync", Some(&token), body).await;
        assert_eq!(code, StatusCode::OK, "{text}");
        (app, token)
    }

    async fn get_json(app: &Router, uri: &str) -> serde_json::Value {
        let (code, text) = call(app, "GET", uri, None, json!(null)).await;
        assert_eq!(code, StatusCode::OK, "{text}");
        serde_json::from_str(&text).unwrap()
    }

    #[tokio::test]
    async fn project_page_json_and_html() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let body = json!({"ledger_entries": 3, "ledger_head": HEAD, "days": [day("game", 1800), day("site", 600)]});
        call(&app, "POST", "/api/sync", Some(&token), body).await;
        let (mut r, _) = receipt_json();
        r["claimed_secs"] = json!(r["claimed_secs"].as_i64().unwrap() + 7_200);
        let (code, text) = call(&app, "POST", "/api/submissions", Some(&token), r).await;
        assert_eq!(code, StatusCode::CREATED, "{text}");
        let id = serde_json::from_str::<serde_json::Value>(&text).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();

        let v = get_json(&app, "/api/users/luke/projects/game").await;
        assert_eq!(v["total_credited_secs"], 1800, "other projects stay out");
        assert_eq!(v["today_credited_secs"], 1800);
        assert_eq!(v["daily"].as_array().unwrap().len(), 1);
        assert_eq!(v["repo_url"], json!(null));
        assert_eq!(v["receipts"][0]["id"], id.as_str());
        assert!(
            v["receipts"][0]["claimed_secs"].as_i64() > v["receipts"][0]["supported_secs"].as_i64()
        );
        assert_eq!(v["verified_secs"], 0, "an inflated claim is not verified");

        let (code, html) = call(&app, "GET", "/u/luke/game", None, json!(null)).await;
        assert_eq!(code, StatusCode::OK);
        assert!(html.contains("<h1>game</h1>"));
        assert!(html.contains(&format!("href='/s/{id}'")));
        assert!(html.contains("claimed") && html.contains("log supports"));
        assert!(html.contains("id=today") && html.contains("id=synced"));
        assert!(html.contains("<svg"));
        assert!(html.contains("data-json='/api/users/luke/projects/game?days=7'"));
        assert!(html.contains("<noscript><meta http-equiv=refresh"));
        assert!(html.contains("setInterval") && html.contains("30000"));

        let (code, _) = call(&app, "GET", "/u/luke/nothing", None, json!(null)).await;
        assert_eq!(code, StatusCode::NOT_FOUND);
        let (code, _) = call(&app, "GET", "/u/nobody/game", None, json!(null)).await;
        assert_eq!(code, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn verified_time_is_counted_per_project() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let (r, _) = receipt_json();
        let (code, _) = call(&app, "POST", "/api/submissions", Some(&token), r).await;
        assert_eq!(code, StatusCode::CREATED);
        let mine = get_json(&app, "/api/users/luke").await["verified_secs"].clone();
        assert!(mine.as_i64().unwrap() > 0, "an honest receipt is verified");
        let v = get_json(&app, "/api/users/luke/projects/game").await;
        assert_eq!(v["verified_secs"], mine);
        assert_eq!(v["receipts"][0]["verified_secs"], mine);
    }

    #[tokio::test]
    async fn project_names_with_spaces_and_html_are_safe() {
        let (app, _) = synced_odd_project().await;
        let enc = ember_core::encode(ODD);
        let (code, html) = call(&app, "GET", &format!("/u/luke/{enc}"), None, json!(null)).await;
        assert_eq!(code, StatusCode::OK, "{html}");
        assert!(!html.contains("<script>alert"), "name must be escaped");
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt; &amp; co"));
        assert!(html.contains(&format!(
            "data-json='/api/users/luke/projects/{enc}?days=7'"
        )));

        let v = get_json(&app, &format!("/api/users/luke/projects/{enc}")).await;
        assert_eq!(v["project"], ODD);

        // The profile links to it with an encoded address and an escaped name.
        let (_, profile) = call(&app, "GET", "/u/luke", None, json!(null)).await;
        assert!(profile.contains(&format!("<a href='/u/luke/{enc}'>")));
        assert!(!profile.contains("<script>alert"));
        assert!(profile.contains("<a href='/u/luke/site'>site</a>"));
    }

    #[tokio::test]
    async fn linking_a_repo_needs_a_token_and_a_github_url() {
        let (app, token) = synced_odd_project().await;
        let enc = ember_core::encode(ODD);
        let uri = format!("/api/projects/{enc}");
        let json_uri = format!("/api/users/luke/projects/{enc}");
        let url = json!({"repo_url": "https://github.com/hackclub/ember"});
        let (code, _) = call(&app, "PUT", &uri, None, url.clone()).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);
        let (code, _) = call(&app, "PUT", &uri, Some("wrong"), url.clone()).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);

        for bad in [
            "https://gitlab.com/o/r",
            "http://github.com/o/r",
            "https://github.com/o/r?x=1",
            "https://github.com/o/r/tree/main",
            "https://github.com/o",
            "javascript:alert(1)",
            "https://github.com/o/r'onmouseover='x",
        ] {
            let (code, _) = call(&app, "PUT", &uri, Some(&token), json!({"repo_url": bad})).await;
            assert_eq!(code, StatusCode::BAD_REQUEST, "{bad}");
        }
        let v = get_json(&app, &json_uri).await;
        assert_eq!(v["repo_url"], json!(null), "nothing was stored");

        let (code, text) = call(&app, "PUT", &uri, Some(&token), url).await;
        assert_eq!(code, StatusCode::OK, "{text}");
        let v = get_json(&app, &json_uri).await;
        assert_eq!(v["repo_url"], "https://github.com/hackclub/ember");
        let (_, html) = call(&app, "GET", &format!("/u/luke/{enc}"), None, json!(null)).await;
        assert!(html.contains("href='https://github.com/hackclub/ember'"));

        // Links are per user: someone else's project of the same name is untouched.
        let other = signup_token(&app, "ana").await;
        let body = json!({"ledger_entries": 1, "ledger_head": HEAD, "days": [day(ODD, 60)]});
        call(&app, "POST", "/api/sync", Some(&other), body).await;
        let v = get_json(&app, &format!("/api/users/ana/projects/{enc}")).await;
        assert_eq!(v["repo_url"], json!(null));
    }

    #[tokio::test]
    async fn commits_link_to_the_repo_only_when_linked_and_hex() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let (mut r, _) = receipt_json();
        let good = "0123456789abcdef0123456789abcdef01234567";
        r["commits"] = json!([
            {"hash": good, "time": 1_100, "subject": "add jumping"},
            {"hash": "zz'><script>x</script>", "time": 1_200, "subject": "sneaky"},
        ]);
        let (_, text) = call(&app, "POST", "/api/submissions", Some(&token), r).await;
        let id = serde_json::from_str::<serde_json::Value>(&text).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();

        let (_, html) = call(&app, "GET", &format!("/s/{id}"), None, json!(null)).await;
        assert!(!html.contains("/commit/"), "no repo linked yet");
        assert!(html.contains("<code>01234567</code>"));

        let url = json!({"repo_url": "https://github.com/hackclub/ember"});
        let (code, _) = call(&app, "PUT", "/api/projects/game", Some(&token), url).await;
        assert_eq!(code, StatusCode::OK);
        let (_, html) = call(&app, "GET", &format!("/s/{id}"), None, json!(null)).await;
        assert!(html.contains(&format!(
            "<a href='https://github.com/hackclub/ember/commit/{good}' rel=noopener><code>01234567</code></a>"
        )));
        assert_eq!(
            html.matches("/commit/").count(),
            1,
            "non-hex hash is not linked"
        );
        assert!(!html.contains("<script>x"));
        assert!(html.contains("href='/u/luke/game'"));
    }

    #[test]
    fn new_routes_are_rate_limited() {
        assert_eq!(rates_for("/api/projects/game").0, "link");
        assert!(rates_for("/api/projects/game").2.is_some());
        assert_eq!(rates_for("/u/luke/game").0, "project");
        assert_eq!(rates_for("/api/users/luke/projects/game").0, "project");
        assert_eq!(rates_for("/u/luke").0, "read");
    }

    #[tokio::test]
    async fn linking_is_throttled_per_account() {
        let (app, token) = synced_odd_project().await;
        let url = json!({"repo_url": "https://github.com/o/r"});
        let mut codes = Vec::new();
        for _ in 0..12 {
            let (code, _) = call(&app, "PUT", "/api/projects/x", Some(&token), url.clone()).await;
            codes.push(code);
        }
        assert_eq!(codes[0], StatusCode::OK);
        assert_eq!(codes[11], StatusCode::TOO_MANY_REQUESTS);
    }
}
