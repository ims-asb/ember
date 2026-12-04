//! HTTP routes.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::{ConnectInfo, DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::json;

use crate::auth;
use crate::db::{self, DayRow};
use crate::limit::{self, Rate};
use crate::seal;
use ember_core::ledger::SegmentEntry;
use ember_core::receipt::{self, Receipt, Seal};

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
    /// Secret that signs seals.
    seal_key: Arc<Vec<u8>>,
}

impl AppState {
    pub fn new(conn: Connection, open_signup: bool) -> Self {
        let seal_key = seal::load_key(&conn, None).expect("seal key can be stored");
        AppState {
            conn: Arc::new(Mutex::new(conn)),
            open_signup,
            hackclub: None,
            states: Arc::default(),
            public_url: String::new(),
            limiter: Arc::default(),
            trust_fly_ip: false,
            seal_key: Arc::new(seal_key),
        }
    }

    pub fn with_seal_key(mut self, key: Vec<u8>) -> Self {
        self.seal_key = Arc::new(key);
        self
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

    let at = now();
    db::save_sync(
        &mut conn,
        user,
        &body.days,
        body.ledger_entries,
        &body.ledger_head,
        at,
    )
    .map_err(internal)?;
    // The seal says: this server saw exactly this log state at this time.
    let seal = seal::make(
        &s.seal_key,
        user,
        body.ledger_entries,
        &body.ledger_head,
        at,
    );
    Ok(Json(json!({ "saved": body.days.len(), "seal": seal })).into_response())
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

async fn profile_html(
    State(s): State<AppState>,
    Path(username): Path<String>,
    Query(q): Query<ProfileQuery>,
) -> ApiResult {
    let days = q.days.unwrap_or(7);
    let data = profile_data(&s, &username, days)?;
    let mut rows = String::new();
    for p in data["projects"].as_array().into_iter().flatten() {
        rows.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            escape(p["project"].as_str().unwrap_or("")),
            hours(p["credited_secs"].as_i64().unwrap_or(0)),
            hours(p["agent_alone_secs"].as_i64().unwrap_or(0)),
            escape(p["last_active"].as_str().unwrap_or("")),
        ));
    }
    let name = escape(&username);
    let chart = day_chart(&data, days.clamp(1, 60), now());
    let synced = match data["last_sync_at"].as_i64() {
        Some(t) => format!("Last synced {}.", ago(now() - t)),
        None => "Not synced yet.".to_string(),
    };
    let page = format!(
        "<!doctype html><html lang=en><meta charset=utf-8>\
         <meta name=viewport content='width=device-width,initial-scale=1'>\
         <meta http-equiv=refresh content=60>\
         <title>{name} on Ember</title>\
         <style>body{{font:16px system-ui,sans-serif;max-width:640px;margin:2rem auto;padding:0 16px;color:#111;background:#fff}}\
         table{{width:100%;border-collapse:collapse}}td,th{{text-align:left;padding:6px;border-bottom:1px solid #ddd}}\
         .today{{font-size:2.5rem;font-weight:700;margin:.5rem 0 0}}.muted{{color:#666;font-size:.9rem}}\
         svg{{width:100%;height:auto;margin:1rem 0}}.lbl{{font-size:12px;fill:#666}}.bar{{fill:#e8590c}}.alone{{fill:#ccc}}\
         @media(prefers-color-scheme:dark){{body{{color:#eee;background:#111}}td,th{{border-color:#333}}.muted{{color:#999}}.alone{{fill:#444}}.lbl{{fill:#999}}}}</style>\
         <h1>{name}</h1>\
         <p class=today>{today}</p><p class=muted>of their own work today (UTC). {synced} This page refreshes every minute.</p>\
         {chart}\
         <p><strong>{}</strong> of their own work in the last {days} days. \
         Time the AI ran alone (grey) is shown but never counted.</p>\
         <p class=muted>Logged time comes from their own computer. <strong>{verified}</strong> of it is \
         backed by receipts the server checked.</p>\
         <table><tr><th>Project</th><th>Their time</th><th>AI alone</th><th>Last active</th></tr>{rows}</table>",
        hours(data["total_credited_secs"].as_i64().unwrap_or(0)),
        today = hours(data["today_credited_secs"].as_i64().unwrap_or(0)),
        verified = hours(data["verified_secs"].as_i64().unwrap_or(0)),
    );
    Ok(Html(page).into_response())
}

// Five minutes of slack for ordinary clock drift.
const SLACK: i64 = 300;
/// An entry only counts as witnessed if the server first saw it within this
/// long after its timestamp.
const WITNESS_WINDOW: i64 = 6 * 3_600;
/// 2020-01-01 UTC. No honest event is older than this.
const EARLIEST_TS: i64 = 1_577_836_800;
/// More seals than this in one receipt is not a real log.
const MAX_SEALS: usize = 1_000;

/// When the server first saw each part of a log, from the syncs it recorded
/// and the seals it signed.
struct Witnesses {
    /// Entry counts, ascending.
    counts: Vec<i64>,
    /// `earliest[i]` is the earliest time among points `i..`, so the first
    /// sighting of an entry is one binary search away.
    earliest: Vec<i64>,
}

impl Witnesses {
    fn new(points: &[&db::SyncHead]) -> Self {
        let mut points: Vec<(i64, i64)> = points.iter().map(|p| (p.entries, p.at)).collect();
        points.sort();
        let mut earliest = vec![0; points.len()];
        let mut min = i64::MAX;
        for (i, (_, at)) in points.iter().enumerate().rev() {
            min = min.min(*at);
            earliest[i] = min;
        }
        Witnesses {
            counts: points.iter().map(|p| p.0).collect(),
            earliest,
        }
    }

    /// The first time the server saw a log long enough to hold entry `seq`.
    fn first_seen(&self, seq: u64) -> Option<i64> {
        let seq = i64::try_from(seq).ok()?;
        let i = self.counts.partition_point(|n| *n <= seq);
        self.earliest.get(i).copied()
    }
}

/// What the anchor checks found.
#[derive(Default)]
struct Anchors {
    /// Synced heads that matched an entry in the receipt.
    matched: usize,
    /// Problems: a verified total can't rest on a receipt with these.
    flags: Vec<String>,
    /// Things for a reviewer to judge. They don't cancel the receipt, but the
    /// entries they count (`unwitnessed`) are left out of the verified total.
    notes: Vec<String>,
    unwitnessed: HashSet<u64>,
}

/// Compare a log's hash at one entry with what the server recorded.
fn match_points(
    by_seq: &HashMap<i64, &SegmentEntry>,
    points: &[db::SyncHead],
    flags: &mut Vec<String>,
) -> usize {
    let mut matched = 0;
    for h in points {
        let seq = h.entries - 1;
        let Some(e) = by_seq.get(&seq) else { continue };
        if e.hash() == h.head {
            matched += 1;
        } else {
            flags.push(format!(
                "Entry {seq} differs from the one this account synced earlier: the log was rewritten."
            ));
        }
    }
    matched
}

/// Check a receipt against what the server recorded for this account, using
/// the server's own clock and hashes:
/// - a synced (or sealed) head pins the hash of one entry; a different hash
///   there means the log was rebuilt after the fact;
/// - an entry the server had already counted at sync time can't carry a
///   timestamp later than that sync, or the clock was faked;
/// - an entry counts as witnessed only if the first sync that covered it came
///   within 6 hours of its timestamp. Late ones (and ones no sync covered yet)
///   are listed as unwitnessed. Codex events get their own softer wording,
///   because Ember reads Codex's logs after the fact.
fn anchor_flags(
    entries: &[SegmentEntry],
    heads: &[db::SyncHead],
    sealed: &[db::SyncHead],
    now: i64,
) -> Anchors {
    let by_seq: HashMap<i64, &SegmentEntry> = entries.iter().map(|e| (e.seq() as i64, e)).collect();
    let mut a = Anchors::default();
    a.matched = match_points(&by_seq, heads, &mut a.flags);
    match_points(&by_seq, sealed, &mut a.flags);

    let seen = Witnesses::new(&heads.iter().chain(sealed).collect::<Vec<_>>());
    let (mut late, mut codex_late, mut unsynced) = (0, 0, 0);
    for e in entries {
        let Some(ev) = e.event() else { continue };
        if ev.ts > now.saturating_add(SLACK) {
            a.flags
                .push("Some entries are timestamped in the future.".into());
        }
        if ev.ts < EARLIEST_TS {
            a.flags
                .push("Some entries are timestamped before 2020.".into());
        }
        let Some(at) = seen.first_seen(e.seq()) else {
            unsynced += 1;
            a.unwitnessed.insert(e.seq());
            continue;
        };
        if ev.ts > at.saturating_add(SLACK) {
            a.flags.push(
                "Some entries are timestamped after the server had already received them: the clock was changed."
                    .into(),
            );
        } else if at.saturating_sub(ev.ts) > WITNESS_WINDOW {
            a.unwitnessed.insert(e.seq());
            if ev.tool == "codex" {
                codex_late += 1;
            } else {
                late += 1;
            }
        }
    }
    if late > 0 {
        a.notes.push(format!(
            "{late} entries were first seen by the server more than 6 hours after their timestamps: they are unwitnessed and not counted as verified time."
        ));
    }
    if codex_late > 0 {
        a.notes.push(format!(
            "{codex_late} Codex events were imported more than 6 hours after they happened: they are unwitnessed and not counted as verified time. Codex logs are read after the fact, so a reviewer can judge whether this is normal."
        ));
    }
    if unsynced > 0 {
        a.notes.push(format!(
            "{unsynced} entries had not been synced to the server when this receipt was submitted: they are unwitnessed and not counted as verified time."
        ));
    }
    a.flags.sort();
    a.flags.dedup();
    a
}

/// Check each seal: only this server can make a valid one, and only for the
/// account it was issued to. Returns the valid ones (as points in time the
/// server saw the log) and a flag if any failed.
fn check_seals(key: &[u8], user: i64, seals: &[Seal]) -> (Vec<db::SyncHead>, Vec<String>) {
    let mut seen = HashSet::new();
    let mut valid = Vec::new();
    let mut bad = 0;
    for s in seals {
        if !seen.insert(s.mac.as_str()) {
            continue;
        }
        if seal::verify(key, user, s) {
            valid.push(db::SyncHead {
                entries: s.entries,
                head: s.head.clone(),
                at: s.time,
            });
        } else {
            bad += 1;
        }
    }
    let mut flags = Vec::new();
    if bad > 0 {
        flags.push(format!(
            "{bad} seals did not verify: they were not issued by this server for this account."
        ));
    }
    (valid, flags)
}

/// Overlap with earlier submissions from the same account. The same hours
/// claimed for two projects is a problem; re-submitting a project is only a
/// note, since overlapping time already counts once.
fn overlap_flags(project: &str, earlier: &[(String, i64, i64)]) -> (Vec<String>, Vec<String>) {
    let mut other: Vec<&str> = earlier
        .iter()
        .filter(|(p, _, _)| p != project)
        .map(|(p, _, _)| p.as_str())
        .collect();
    other.sort();
    other.dedup();
    let flags = other
        .iter()
        .map(|p| format!("Overlaps an earlier submission from this account for another project (`{p}`): the same hours may be claimed twice."))
        .collect();
    let notes = if earlier.iter().any(|(p, _, _)| p == project) {
        vec!["Overlaps an earlier submission for this project; the overlap counts once.".into()]
    } else {
        Vec::new()
    };
    (flags, notes)
}

/// Everything the server works out about a receipt.
struct Checked {
    review: receipt::Review,
    anchored: usize,
    sealed: usize,
    witnessed_secs: i64,
    verified_secs: i64,
}

fn check_receipt(
    r: &Receipt,
    user: i64,
    key: &[u8],
    heads: &[db::SyncHead],
    earlier: &[(String, i64, i64)],
    now: i64,
) -> Checked {
    let mut review = receipt::review(r);
    let (valid, mut seal_flags) = check_seals(key, user, &r.seals);
    let anchors = anchor_flags(&r.entries, heads, &valid, now);
    let (mut overlap, overlap_notes) = overlap_flags(&r.project, earlier);

    review.flags.extend(anchors.flags);
    review.flags.append(&mut seal_flags);
    review.flags.append(&mut overlap);
    let clean = review.chain_ok && review.flags.is_empty();
    review.flags.extend(anchors.notes);
    review.flags.extend(overlap_notes);
    if anchors.matched == 0 && valid.is_empty() {
        review
            .flags
            .push("Nothing in this receipt was seen by the server before it was submitted.".into());
    }

    // Verified time comes only from witnessed entries: take the others out of
    // the log (keeping their links) and run the credit rules again.
    let mut witnessed = r.clone();
    for e in &mut witnessed.entries {
        if let SegmentEntry::Full(full) = e {
            if anchors.unwitnessed.contains(&full.seq) {
                *e = SegmentEntry::redact(full);
            }
        }
    }
    let witnessed_secs = receipt::recompute(&witnessed).credited;
    let verified_secs = if clean {
        witnessed_secs
            .min(r.claimed_secs)
            .min(review.recomputed_secs)
    } else {
        0
    };
    Checked {
        review,
        anchored: anchors.matched,
        sealed: valid.len(),
        witnessed_secs,
        verified_secs,
    }
}

async fn submit(
    State(s): State<AppState>,
    headers: HeaderMap,
    Json(r): Json<Receipt>,
) -> ApiResult {
    let token = bearer(&headers).ok_or(err(StatusCode::UNAUTHORIZED, "missing token"))?;
    if r.version != receipt::VERSION {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "unsupported receipt version: update ember and make the receipt again",
        ));
    }
    if r.project.is_empty() || r.project.len() > 100 || r.from > r.to || r.entries.is_empty() {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "receipt is empty or malformed",
        ));
    }
    if r.from < EARLIEST_TS || r.to > now().saturating_add(SLACK) {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "the receipt's time window must be between 2020 and now",
        ));
    }
    if r.seals.len() > MAX_SEALS {
        return Err(err(StatusCode::BAD_REQUEST, "too many seals"));
    }
    let span = r.event_span();
    let (user, username, heads, earlier) = {
        let conn = s.conn.lock().map_err(internal)?;
        let (user, username) = db::user_for_token(&conn, token)
            .map_err(internal)?
            .ok_or(err(StatusCode::UNAUTHORIZED, "unknown token"))?;
        let heads = db::sync_heads(&conn, user).map_err(internal)?;
        let earlier = match span {
            Some((first, last)) => db::overlapping(&conn, user, first, last).map_err(internal)?,
            None => Vec::new(),
        };
        (user, username, heads, earlier)
    };
    // The server never trusts the client's own review: it re-runs it, without
    // holding the database, so a big receipt can't stall everyone else.
    let r = Arc::new(r);
    let (rr, key) = (Arc::clone(&r), Arc::clone(&s.seal_key));
    let checked = tokio::task::spawn_blocking(move || {
        check_receipt(&rr, user, &key, &heads, &earlier, now())
    })
    .await
    .map_err(internal)?;
    let Checked {
        review,
        anchored,
        sealed,
        witnessed_secs,
        verified_secs,
    } = checked;
    let id = random_hex(16)?;
    let review_json = json!({
        "review": review,
        "anchored_heads": anchored,
        "sealed": sealed,
        "witnessed_secs": witnessed_secs,
    });
    let receipt_text = serde_json::to_string(&*r).map_err(internal)?;
    let review_text = review_json.to_string();
    let new = db::NewSubmission {
        id: &id,
        user,
        project: &r.project,
        claimed_secs: r.claimed_secs,
        receipt: &receipt_text,
        review: &review_text,
        from: r.from,
        to: r.to,
        verified_secs,
        first_ts: span.map_or(0, |s| s.0),
        last_ts: span.map_or(0, |s| s.1),
    };
    let conn = s.conn.lock().map_err(internal)?;
    db::save_submission(&conn, &new, now()).map_err(internal)?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "id": id,
            "url": format!("/s/{id}"),
            "username": username,
            "review": review,
            "anchored_heads": anchored,
            "sealed": sealed,
            "witnessed_secs": witnessed_secs,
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
        "sealed": review["sealed"],
        "receipt": receipt,
    }))
    .into_response())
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
    let commits: String = receipt
        .commits
        .iter()
        .map(|c| {
            format!(
                "<li><code>{}</code> {}</li>",
                escape(&c.hash.chars().take(8).collect::<String>()),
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
         .flags li{{color:#a40}}.ok{{color:#070}}\
         @media(prefers-color-scheme:dark){{body{{color:#eee;background:#111}}dt{{color:#aaa}}.flags li{{color:#fb6}}.ok{{color:#6d6}}}}</style>\
         <h1>{project}</h1><p>Submitted by <a href='/u/{user}'>{user}</a>. \
         The server re-ran the credit rules on this log.</p>\
         <dl><dt>Claimed</dt><dd>{claimed}</dd><dt>Log supports</dt><dd>{credited}</dd>\
         <dt>AI ran alone</dt><dd>{alone} (not counted)</dd>\
         <dt>Prompts</dt><dd>{prompts} ({generic} generic)</dd>\
         <dt>Log chain</dt><dd>{chain}</dd><dt>Matches earlier syncs</dt><dd>{anchored}</dd>\
         <dt>Sealed checkpoints</dt><dd>{sealed}</dd>\
         <dt>Seen by the server in time</dt><dd>{witnessed}</dd></dl>\
         <h2>For the reviewer</h2>{flag_html}<h2>Commits</h2>{commits}",
        project = escape(&sub.project),
        user = escape(&sub.username),
        claimed = hours(n("claimed_secs")),
        credited = hours(n("recomputed_secs")),
        alone = hours(n("agent_alone_secs")),
        prompts = n("prompts"),
        generic = n("generic_prompts"),
        anchored = review["anchored_heads"].as_i64().unwrap_or(0),
        sealed = review["sealed"].as_i64().unwrap_or(0),
        witnessed = hours(review["witnessed_secs"].as_i64().unwrap_or(0)),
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

    /// A receipt for "game" built from a small ledger whose events start at
    /// `base`: five entries, one of them another project's.
    fn receipt_at(base: i64) -> (serde_json::Value, Vec<ember_core::Entry>) {
        use ember_core::event::PromptStats;
        use ember_core::{Entry, Event, EventKind};
        let ev = |ts, project: &str, kind| Event {
            ts: base + ts,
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
            ev(0, "game", prompt()),
            ev(60, "<b>secret</b>", EventKind::HumanEdit),
            ev(200, "game", EventKind::AgentStop),
            ev(260, "game", EventKind::HumanEdit),
            ev(300, "game", prompt()),
        ];
        let mut ledger: Vec<Entry> = Vec::new();
        for e in events {
            let next = Entry::next(ledger.last(), e);
            ledger.push(next);
        }
        let r = receipt::build(&ledger, "game", base, base + 400, vec![]);
        (serde_json::to_value(&r).unwrap(), ledger)
    }

    /// The same, an hour ago by the real clock, so it is recent but over.
    fn receipt_json() -> (serde_json::Value, Vec<ember_core::Entry>) {
        receipt_at(now() - 3_600)
    }

    /// Sync the whole ledger and return the server's seal.
    async fn sync_ledger(
        app: &Router,
        token: &str,
        ledger: &[ember_core::Entry],
    ) -> serde_json::Value {
        let head = ledger.last().unwrap().hash.clone();
        let (code, body) = call(
            app,
            "POST",
            "/api/sync",
            Some(token),
            json!({"ledger_entries": ledger.len(), "ledger_head": head, "days": []}),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{body}");
        serde_json::from_str::<serde_json::Value>(&body).unwrap()["seal"].clone()
    }

    fn reply(body: &str) -> serde_json::Value {
        serde_json::from_str(body).unwrap()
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
        let reply = reply(&body);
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
        assert!(!body.contains("event_sha256"));
        let (code, html) = call(&app, "GET", &format!("/s/{id}"), None, json!(null)).await;
        assert_eq!(code, StatusCode::OK);
        assert!(html.contains("Claims"));
        assert!(html.contains("Sealed checkpoints"));
        assert!(!html.contains("<b>"));

        let (code, _) = call(&app, "GET", "/s/nope", None, json!(null)).await;
        assert_eq!(code, StatusCode::NOT_FOUND);
        let (code, _) = call(&app, "POST", "/api/submissions", None, receipt_json().0).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn an_honest_receipt_has_no_flags_and_counts_as_verified() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let (r, ledger) = receipt_json();
        let claimed = r["claimed_secs"].as_i64().unwrap();
        let seal = sync_ledger(&app, &token, &ledger).await;
        // An old receipt (no `seals` field) still parses; a new one carries its seal.
        let mut with_seal = r.clone();
        with_seal["seals"] = json!([seal]);
        let mut without = r;
        without.as_object_mut().unwrap().remove("seals");
        let (code, body) = call(&app, "POST", "/api/submissions", Some(&token), without).await;
        assert_eq!(code, StatusCode::CREATED, "{body}");
        let first = reply(&body);
        assert_eq!(first["review"]["flags"], json!([]));
        assert_eq!(first["anchored_heads"], 1);
        assert_eq!(first["witnessed_secs"], claimed);

        // The second repeats the first one's hours: only a note says so.
        let (_, body) = call(&app, "POST", "/api/submissions", Some(&token), with_seal).await;
        let second = reply(&body);
        assert_eq!(second["sealed"], 1);
        let flags = second["review"]["flags"].to_string();
        assert!(flags.contains("overlap counts once"), "{flags}");
        assert!(!flags.contains("did not verify"), "{flags}");
        let (_, body) = call(&app, "GET", "/api/users/luke", None, json!(null)).await;
        assert_eq!(reply(&body)["verified_secs"], claimed);
    }

    #[tokio::test]
    async fn a_first_honest_receipt_produces_no_flags_at_all() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let (r, ledger) = receipt_json();
        sync_ledger(&app, &token, &ledger).await;
        let (_, body) = call(&app, "POST", "/api/submissions", Some(&token), r).await;
        assert_eq!(reply(&body)["review"]["flags"], json!([]));
    }

    #[tokio::test]
    async fn rewritten_logs_dont_match_earlier_syncs() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let (r, ledger) = receipt_json();
        sync_ledger(&app, &token, &ledger).await;

        let mut forged = r;
        forged["entries"][4]["hash"] = json!("f".repeat(64));
        let (_, body) = call(&app, "POST", "/api/submissions", Some(&token), forged).await;
        let flags = reply(&body)["review"]["flags"].to_string();
        assert!(flags.contains("rewritten"), "{flags}");
    }

    #[tokio::test]
    async fn the_sync_reply_carries_a_seal_the_receipt_can_present() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let (r, ledger) = receipt_json();
        let seal = sync_ledger(&app, &token, &ledger).await;
        assert_eq!(seal["entries"], 5);
        assert_eq!(seal["head"], ledger[4].hash);

        let mut good = r.clone();
        good["seals"] = json!([seal.clone(), seal.clone()]);
        let (_, body) = call(&app, "POST", "/api/submissions", Some(&token), good).await;
        let reply_good = reply(&body);
        assert_eq!(reply_good["sealed"], 1, "a repeated seal counts once");
        let flags = reply_good["review"]["flags"].to_string();
        assert!(!flags.contains("did not verify"), "{flags}");

        // Changing anything the seal covers makes it fail.
        let mut bent = seal.clone();
        bent["time"] = json!(seal["time"].as_i64().unwrap() - 7_200);
        let mut bad = r.clone();
        bad["seals"] = json!([bent]);
        let (_, body) = call(&app, "POST", "/api/submissions", Some(&token), bad).await;
        let reply_bad = reply(&body);
        assert_eq!(reply_bad["sealed"], 0);
        let flags = reply_bad["review"]["flags"].to_string();
        assert!(flags.contains("1 seals did not verify"), "{flags}");
        let id = reply_bad["id"].as_str().unwrap();
        let (_, html) = call(&app, "GET", &format!("/s/{id}"), None, json!(null)).await;
        assert!(html.contains("did not verify"));

        // Another account can't present it as its own.
        let other = signup_token(&app, "mallory").await;
        let mut stolen = r;
        stolen["seals"] = json!([seal]);
        let (_, body) = call(&app, "POST", "/api/submissions", Some(&other), stolen).await;
        let flags = reply(&body)["review"]["flags"].to_string();
        assert!(flags.contains("did not verify"), "{flags}");
    }

    #[tokio::test]
    async fn bad_receipts_are_refused() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let (r, _) = receipt_json();
        let mut v1 = r.clone();
        v1["version"] = json!(1);
        let (code, _) = call(&app, "POST", "/api/submissions", Some(&token), v1).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "version 1 is retired");

        let (old, _) = receipt_at(1_000);
        let (code, _) = call(&app, "POST", "/api/submissions", Some(&token), old).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "before 2020");

        let (future, _) = receipt_at(now() + 86_400);
        let (code, _) = call(&app, "POST", "/api/submissions", Some(&token), future).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "in the future");
    }

    #[tokio::test]
    async fn the_same_hours_claimed_for_two_projects_are_flagged() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let (r, ledger) = receipt_json();
        sync_ledger(&app, &token, &ledger).await;
        let (_, body) = call(&app, "POST", "/api/submissions", Some(&token), r.clone()).await;
        assert_eq!(reply(&body)["review"]["flags"], json!([]));

        // The same events, now submitted under another project name.
        let mut other = r;
        other["project"] = json!("secret-twin");
        for e in other["entries"].as_array_mut().unwrap() {
            if e["event"]["project"] == "game" {
                e["event"]["project"] = json!("secret-twin");
            }
        }
        let (code, body) = call(&app, "POST", "/api/submissions", Some(&token), other).await;
        assert_eq!(code, StatusCode::CREATED, "{body}");
        let reply = reply(&body);
        let flags = reply["review"]["flags"].to_string();
        assert!(flags.contains("for another project (`game`)"), "{flags}");
    }

    const BASE: i64 = 1_700_000_000;

    fn point(entries: i64, hash: &str, at: i64) -> db::SyncHead {
        db::SyncHead {
            entries,
            head: hash.to_string(),
            at,
        }
    }

    fn parse(r: serde_json::Value) -> Receipt {
        serde_json::from_value(r).unwrap()
    }

    #[test]
    fn faked_clocks_are_flagged() {
        let r = parse(receipt_at(BASE).0);
        // The server saw 3 entries long before entry 2's timestamp.
        let heads = [point(3, r.entries[2].hash(), BASE - 600)];
        let a = anchor_flags(&r.entries, &heads, &[], BASE + 10_000);
        assert_eq!(a.matched, 1);
        assert!(
            a.flags.iter().any(|f| f.contains("clock was changed")),
            "{:?}",
            a.flags
        );
        let a = anchor_flags(&r.entries, &[], &[], BASE - 500);
        assert!(
            a.flags.iter().any(|f| f.contains("future")),
            "{:?}",
            a.flags
        );
        let a = anchor_flags(&r.entries, &[], &[], BASE + 10_000);
        assert!(a.flags.is_empty(), "{:?}", a.flags);
    }

    #[test]
    fn timestamps_before_2020_are_flagged() {
        let r = parse(receipt_at(1_000).0);
        let a = anchor_flags(&r.entries, &[], &[], BASE);
        assert!(a.flags.iter().any(|f| f.contains("before 2020")));
    }

    #[test]
    fn entries_first_seen_long_after_their_time_are_unwitnessed() {
        let r = parse(receipt_at(BASE).0);
        let day_later = BASE + 86_400;
        let heads = [point(5, r.entries[4].hash(), day_later)];
        let a = anchor_flags(&r.entries, &heads, &[], day_later + 60);
        assert!(a.flags.is_empty(), "{:?}", a.flags);
        assert!(
            a.notes.iter().any(|n| n.contains("more than 6 hours")),
            "{:?}",
            a.notes
        );
        assert_eq!(a.unwitnessed.len(), 4, "the other project's is redacted");

        // Within six hours is fine.
        let heads = [point(5, r.entries[4].hash(), BASE + 3_600)];
        let a = anchor_flags(&r.entries, &heads, &[], BASE + 4_000);
        assert!(a.notes.is_empty() && a.unwitnessed.is_empty());
    }

    #[test]
    fn the_first_sync_that_covers_an_entry_is_the_one_that_counts() {
        let r = parse(receipt_at(BASE).0);
        // Entries 0..3 were seen at once; entries 3 and 4 only a day later.
        let heads = [
            point(3, r.entries[2].hash(), BASE + 600),
            point(5, r.entries[4].hash(), BASE + 86_400),
        ];
        let a = anchor_flags(&r.entries, &heads, &[], BASE + 90_000);
        assert_eq!(a.matched, 2);
        let mut late: Vec<u64> = a.unwitnessed.iter().copied().collect();
        late.sort();
        // Entries 3 and 4 are late; entry 1 is another project's (redacted).
        assert_eq!(late, vec![3, 4]);
    }

    #[test]
    fn codex_events_imported_late_get_the_softer_note() {
        let (mut json, _) = receipt_at(BASE);
        for e in json["entries"].as_array_mut().unwrap() {
            if e["event"]["project"] == "game" {
                e["event"]["tool"] = json!("codex");
            }
        }
        let r = parse(json);
        let day_later = BASE + 86_400;
        let heads = [point(5, r.entries[4].hash(), day_later)];
        let a = anchor_flags(&r.entries, &heads, &[], day_later + 60);
        assert!(a.flags.is_empty(), "no accusation: {:?}", a.flags);
        assert!(
            a.notes.iter().any(|n| n
                .starts_with("4 Codex events were imported more than 6 hours after they happened")),
            "{:?}",
            a.notes
        );
        assert!(
            !a.notes
                .iter()
                .any(|n| n.contains("entries were first seen")),
            "codex isn't also counted as ordinary lateness"
        );
        assert_eq!(a.unwitnessed.len(), 4, "still not counted as verified");
    }

    #[test]
    fn entries_after_the_last_sync_are_unwitnessed() {
        let r = parse(receipt_at(BASE).0);
        let heads = [point(3, r.entries[2].hash(), BASE + 300)];
        let a = anchor_flags(&r.entries, &heads, &[], BASE + 400);
        assert!(
            a.notes
                .iter()
                .any(|n| n.starts_with("2 entries had not been synced")),
            "{:?}",
            a.notes
        );
        let mut late: Vec<u64> = a.unwitnessed.iter().copied().collect();
        late.sort();
        assert_eq!(late, vec![3, 4]);
    }

    #[test]
    fn verified_time_leaves_out_unwitnessed_entries() {
        let r = parse(receipt_at(BASE).0);
        let key = b"test key";
        // Everything seen in time: all of it counts.
        let all = [point(5, r.entries[4].hash(), BASE + 400)];
        let full = check_receipt(&r, 1, key, &all, &[], BASE + 500);
        assert_eq!(full.review.flags, Vec::<String>::new());
        assert_eq!(full.verified_secs, r.claimed_secs);
        assert!(full.verified_secs > 0);
        // Only the first three entries were seen: less counts, and nothing is
        // called a problem.
        let some = [point(3, r.entries[2].hash(), BASE + 300)];
        let part = check_receipt(&r, 1, key, &some, &[], BASE + 500);
        assert!(part.verified_secs < full.verified_secs);
        assert!(part.review.chain_ok);
        // Nothing seen: a neutral note, and nothing verified.
        let none = check_receipt(&r, 1, key, &[], &[], BASE + 500);
        assert_eq!(none.verified_secs, 0);
        assert!(none.review.flags.contains(
            &"Nothing in this receipt was seen by the server before it was submitted.".to_string()
        ));
        assert!(!full
            .review
            .flags
            .iter()
            .any(|f| f.contains("Nothing in this")));
    }

    #[test]
    fn seals_count_when_valid_and_flag_when_not() {
        let mut r = parse(receipt_at(BASE).0);
        let key = b"test key";
        let good = seal::make(key, 1, 5, r.entries[4].hash(), BASE + 400);
        r.seals = vec![good.clone()];
        let c = check_receipt(&r, 1, key, &[], &[], BASE + 500);
        assert_eq!(c.sealed, 1);
        assert_eq!(
            c.review.flags,
            Vec::<String>::new(),
            "a seal alone anchors it"
        );
        assert_eq!(c.verified_secs, r.claimed_secs);

        let mut tampered = good.clone();
        tampered.entries = 4;
        r.seals = vec![tampered];
        let c = check_receipt(&r, 1, key, &[], &[], BASE + 500);
        assert_eq!(c.sealed, 0);
        assert!(c
            .review
            .flags
            .iter()
            .any(|f| f.contains("1 seals did not verify")));
        assert_eq!(c.verified_secs, 0);

        // A genuine seal for a different log than the receipt shows.
        r.seals = vec![seal::make(key, 1, 5, &"e".repeat(64), BASE + 400)];
        let c = check_receipt(&r, 1, key, &[], &[], BASE + 500);
        assert!(c.review.flags.iter().any(|f| f.contains("rewritten")));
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
        let (r, ledger) = receipt_json();
        let claimed = r["claimed_secs"].as_i64().unwrap();
        sync_ledger(&app, &token, &ledger).await;
        for _ in 0..2 {
            let (code, _) = call(&app, "POST", "/api/submissions", Some(&token), r.clone()).await;
            assert_eq!(code, StatusCode::CREATED);
        }
        let mut inflated = r.clone();
        inflated["claimed_secs"] = json!(claimed + 7_200);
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
}
