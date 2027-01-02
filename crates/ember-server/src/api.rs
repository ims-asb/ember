// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! HTTP routes.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::{ConnectInfo, DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::json;

use crate::auth;
use crate::brand::{self, HEADER};
use crate::db::{self, DayRow};
use crate::heartbeats::{self, Verdict};
use crate::limit::{self, Rate};
use crate::seal;
use crate::share::Shared;
use ember_core::intervals;
use ember_core::ledger::SegmentEntry;
use ember_core::receipt::{self, Receipt, Seal};

#[derive(Clone)]
pub struct AppState {
    pub(crate) conn: Arc<Mutex<Connection>>,
    /// Open live-dashboard streams, woken when an account syncs.
    pub(crate) hub: Arc<crate::live::Hub>,
    open_signup: bool,
    /// Hack Club sign-in, when the server is configured for it.
    pub(crate) hackclub: Option<Arc<dyn auth::Provider>>,
    states: Arc<auth::States>,
    /// `ember login --browser` pairings in flight.
    pub(crate) devices: Arc<crate::device::Devices>,
    /// This server's own address, shown in the `ember login` command.
    pub(crate) public_url: String,
    limiter: Arc<limit::Limiter>,
    /// Where the visitor's address comes from: the connection, Fly's header, or
    /// `X-Forwarded-For` from trusted proxies.
    client_addr: crate::proxy::ClientAddr,
    /// Whether the "a proxy seems to be in front" hint has been printed.
    proxy_hint: Arc<std::sync::atomic::AtomicBool>,
    /// Secret that signs seals.
    seal_key: Arc<Vec<u8>>,
    /// The most active computers one account may sync from.
    max_devices: i64,
    /// Finished share cards, kept per server so tests never share them.
    pub(crate) cards: Arc<crate::graphics::Cache>,
    pub(crate) project_cards: Arc<crate::project_card::Cache>,
    /// `/.well-known/trackertracker.json`: when it was worked out, and the body.
    pub(crate) totals: Arc<Mutex<Option<(i64, serde_json::Value)>>>,
    /// How much each account has stored lately, in bytes.
    stored: Arc<crate::limit::Limiter>,
    /// Where the database is, and how much free disk uploads must leave there.
    pub(crate) data_dir: Option<std::path::PathBuf>,
    pub(crate) min_free: u64,
    /// Secret that lets a reviewer read the audit log. Unset: the log is closed.
    pub(crate) reviewer_token: Option<String>,
    /// Slack ids of who may approve a program. Empty: no requests are taken.
    pub(crate) approvers: Arc<Vec<String>>,
    /// Videos behind `ember kindle share` links. Off unless given room.
    pub(crate) timelapses: Arc<crate::timelapse::Store>,
}

/// The default cap on active computers per account (`EMBER_MAX_DEVICES`).
pub const DEFAULT_MAX_DEVICES: i64 = 10;

impl AppState {
    pub fn new(conn: Connection, open_signup: bool) -> Self {
        let seal_key = seal::load_key(&conn, None).expect("seal key can be stored");
        crate::live::init(&conn).expect("goals table can be created");
        let data_dir = conn.path().and_then(crate::storage::dir_of);
        AppState {
            stored: Arc::default(),
            timelapses: Arc::new(crate::timelapse::Store::new(data_dir.as_deref(), 0)),
            data_dir,
            min_free: crate::storage::MIN_FREE,
            conn: Arc::new(Mutex::new(conn)),
            hub: Arc::new(crate::live::Hub::new()),
            open_signup,
            hackclub: None,
            states: Arc::default(),
            devices: Arc::default(),
            public_url: String::new(),
            limiter: Arc::default(),
            client_addr: crate::proxy::ClientAddr::Direct,
            proxy_hint: Arc::default(),
            seal_key: Arc::new(seal_key),
            max_devices: DEFAULT_MAX_DEVICES,
            cards: Arc::default(),
            project_cards: Arc::default(),
            totals: Arc::default(),
            reviewer_token: None,
            approvers: Arc::default(),
        }
    }

    pub fn with_program_approvers(mut self, slack_ids: Vec<String>) -> Self {
        self.approvers = Arc::new(slack_ids);
        self
    }

    pub fn with_reviewer_token(mut self, token: Option<String>) -> Self {
        self.reviewer_token = token;
        self
    }

    /// Change the per-account cap on active computers.
    pub fn with_max_devices(mut self, max: i64) -> Self {
        self.max_devices = max.max(1);
        self
    }

    /// Turn timelapse links on, with this much disk for all videos (0: off).
    pub fn with_timelapse_room(mut self, bytes: u64) -> Self {
        let store = crate::timelapse::Store::new(self.data_dir.as_deref(), bytes);
        self.timelapses = Arc::new(store);
        self
    }

    /// Change how much free disk uploads must leave.
    pub fn with_min_free(mut self, bytes: u64) -> Self {
        self.min_free = bytes;
        self
    }

    /// Refuse when this account has stored too much in the last day. `bytes` is
    /// about what this request will add.
    fn charge_storage(&self, user: i64, bytes: usize) -> Result<(), (StatusCode, String)> {
        let ok = self.stored.take(
            &user.to_string(),
            bytes as f64,
            crate::storage::PER_ACCOUNT,
            now() as f64,
        );
        if ok {
            return Ok(());
        }
        Err(err(
            StatusCode::TOO_MANY_REQUESTS,
            "this account has sent more data than one account can store in a day; try again tomorrow",
        ))
    }

    pub fn with_seal_key(mut self, key: Vec<u8>) -> Self {
        self.seal_key = Arc::new(key);
        self
    }

    pub fn with_client_addr(mut self, how: crate::proxy::ClientAddr) -> Self {
        self.client_addr = how;
        self
    }

    pub fn with_hackclub(mut self, provider: Arc<dyn auth::Provider>, public_url: &str) -> Self {
        self.hackclub = Some(provider);
        self.public_url = public_url.trim_end_matches('/').to_string();
        self
    }
}

/// AGPL-3.0 section 13: every user of this server can reach its source.
pub(crate) const SOURCE_FOOTER: &str = concat!(
    "</main><footer><p class=muted><a href='",
    crate::source_url!(),
    "'>Source code</a> (AGPL-3.0)</p></footer>"
);

/// The home page is the marketing page from `site/index.html`, with a sign-in
/// link in its nav (the static copy has no server to sign in to).
async fn landing() -> Html<String> {
    Html(include_str!("../../../site/index.html").replace(
        "<!--signin-->",
        "<a href=\"/auth/login\">Sign in with Hack Club</a>",
    ))
}

/// WakaTime plugins add `/users/current/heartbeats[.bulk]` to their `api_url`,
/// so the routes live under both the Hackatime and the plain WakaTime prefix.
fn heartbeat_routes(mut router: Router<AppState>) -> Router<AppState> {
    for prefix in ["/api/hackatime/v1", "/api/v1"] {
        router = router
            .route(
                &format!("{prefix}/users/{{id}}/heartbeats"),
                post(heartbeat_one).layer(DefaultBodyLimit::max(HEARTBEAT_BODY_LIMIT)),
            )
            .route(
                &format!("{prefix}/users/{{id}}/heartbeats.bulk"),
                post(heartbeat_bulk).layer(DefaultBodyLimit::max(HEARTBEAT_BODY_LIMIT)),
            )
            .route(
                &format!("{prefix}/users/{{id}}/statusbar/today"),
                get(statusbar_today),
            );
    }
    router
}

pub fn router(state: AppState) -> Router {
    heartbeat_routes(Router::new())
        .route("/", get(landing))
        .merge(crate::storage::routes())
        .route("/openapi.yaml", get(openapi_yaml))
        .route("/api/signup", post(signup))
        // Blocks make a sync bigger than the usual body limit allows.
        .route(
            "/api/sync",
            post(sync).layer(DefaultBodyLimit::max(SYNC_BODY_LIMIT)),
        )
        .route("/api/me", get(me).delete(delete_me))
        .route("/api/me/export", get(export_me))
        .route("/api/devices", get(devices))
        .route("/api/devices/{prefix}", delete(retire_device))
        .route(
            "/api/external/hackatime",
            put(put_external_hackatime).delete(delete_external_hackatime),
        )
        .route("/api/token/rotate", post(rotate_token))
        .route("/api/token", delete(revoke_token))
        .route("/api/projects/{project}/visibility", put(set_visibility))
        .route("/api/users/{username}", get(profile_json))
        .route("/api/users/{username}/blocks", get(crate::blocks::list))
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
        .route("/api/submitted", get(submitted))
        .route("/s/{id}", get(submission_html))
        .route("/auth/login", get(login))
        .route("/auth/login/device", post(login_device))
        .route("/auth/callback", get(callback))
        .merge(crate::brand::routes())
        .merge(crate::device::routes())
        .merge(crate::graphics::routes())
        .merge(crate::project_card::routes())
        .merge(crate::badge::routes())
        .merge(crate::program::routes())
        .merge(crate::programs::routes())
        .merge(crate::program_ui::routes())
        .merge(crate::program_requests::routes())
        .merge(crate::review_queue::routes())
        .merge(crate::live::routes())
        .merge(crate::leaderboard::routes())
        .merge(crate::program_board::routes())
        .merge(crate::recap::routes())
        .merge(crate::trackertracker::routes())
        .merge(crate::blue::routes())
        .merge(crate::hackatime::routes())
        .merge(crate::hackatime_send::routes())
        .merge(crate::timelapse::routes())
        .layer(DefaultBodyLimit::max(256 * 1024))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            crate::storage::refuse_when_full,
        ))
        .layer(middleware::from_fn_with_state(state.clone(), rate_limit))
        .layer(middleware::from_fn(crate::fault::contain))
        .layer(middleware::from_fn(brand::error_pages))
        .layer(middleware::from_fn(security_headers))
        .with_state(state)
}

/// Every response says not to guess its type. HTML pages also get a strict
/// policy: no framing, no other origins, scripts only from this server (plus
/// small inline ones).
async fn security_headers(req: Request, next: Next) -> Response {
    let mut res = next.run(req).await;
    let headers = res.headers_mut();
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    let is_html = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/html"));
    if is_html {
        headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
        headers.insert(
            header::REFERRER_POLICY,
            HeaderValue::from_static("same-origin"),
        );
        headers.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(CSP),
        );
    }
    res
}

const CSP: &str =
    "default-src 'none'; style-src 'unsafe-inline'; img-src 'self'; font-src 'self'; \
    script-src 'self' 'unsafe-inline'; connect-src 'self'; form-action 'self'; \
    base-uri 'none'; frame-ancestors 'none'; media-src 'self'";

/// The hand-written OpenAPI description of the read API and heartbeats.
async fn openapi_yaml() -> Response {
    (
        [(header::CONTENT_TYPE, "application/yaml; charset=utf-8")],
        include_str!("../../../docs/openapi.yaml"),
    )
        .into_response()
}

/// How fast a client address may call each kind of route, and (for routes that
/// take a token) how fast one account may. Both must allow a request. The
/// address limit always applies, so making up new tokens doesn't help.
pub(crate) fn rates_for(path: &str) -> (&'static str, Rate, Option<Rate>) {
    match path {
        "/api/signup" | "/api/token/rotate" | "/api/token" | "/api/me/export" => {
            ("signin", Rate::per_minute(10), None)
        }
        // One person signing in asks for about five of these. A club or a
        // whole event signs up at the same moment from one address, and nothing
        // here can be guessed: Hack Club does the signing in.
        "/auth/login" | "/auth/login/device" | "/auth/callback" | "/api/me" => {
            ("browser-signin", Rate::per_minute(600), None)
        }
        "/api/device/start" => ("device-start", Rate::per_minute(200), None),
        // Each waiting terminal polls every 2 seconds for up to 10 minutes, so
        // this allows 200 people on one address to be signing in at once. A
        // poll only looks up a 64-character secret in memory.
        "/api/device/poll" => ("device-poll", Rate::per_minute(6_000), None),
        p if p.starts_with("/p/") && p.ends_with("/login") => {
            ("signin", Rate::per_minute(10), None)
        }
        // Every one of these needs a sign-in; the page itself is a plain read.
        p if p.starts_with("/programs/") => ("program-setup", Rate::per_minute(30), None),
        // Hooks sync every 5 minutes at most. A school network can put many
        // people behind one address, so the address limit is generous.
        "/api/sync" => ("sync", Rate::per_minute(300), Some(Rate::per_minute(30))),
        // Totals another tracker reports. An address limit like sync's, since a
        // school network puts many people behind one address.
        p if p.starts_with("/api/external/")
            || p == "/api/hackatime"
            || p == "/api/hackatime/pauses" =>
        {
            (
                "external",
                Rate::per_minute(300),
                Some(Rate::per_minute(10)),
            )
        }
        // Three requests an hour from each computer, and two to turn it on.
        p if p.starts_with("/api/hackatime/send") => (
            "hackatime-send",
            Rate::per_minute(300),
            Some(Rate::per_minute(30)),
        ),
        "/api/submitted" => (
            "submitted",
            Rate::per_minute(60),
            Some(Rate::per_minute(20)),
        ),
        "/api/goals" => ("goals", Rate::per_minute(30), Some(Rate::per_minute(10))),
        // A club submits together at a deadline; each account is still held
        // to 10 a minute.
        "/api/submissions" => ("submit", Rate::per_minute(120), Some(Rate::per_minute(10))),
        // Plugins send a heartbeat every time you type after a pause, and
        // queue them up when offline, so this is looser than sync. One
        // account is still held to 120 requests a minute.
        p if is_heartbeat_path(p) => (
            "heartbeat",
            Rate::per_minute(600),
            Some(Rate::per_minute(120)),
        ),
        // Editors ask for the status bar about once a minute.
        p if is_statusbar_path(p) => (
            "statusbar",
            Rate::per_minute(600),
            Some(Rate::per_minute(60)),
        ),
        // The Hackatime-shaped API. A program key gets its own limit, so one
        // busy program can't use up everyone's.
        p if p.starts_with("/api/v1/")
            || p.starts_with("/api/hackatime/v1/")
            || p == "/api/summary" =>
        {
            (
                "hackatime",
                Rate::per_minute(240),
                Some(Rate::per_minute(120)),
            )
        }
        // Program tools (rosters, reviews, totals), for one program key.
        p if p.starts_with("/api/programs/") => (
            "programs",
            Rate::per_minute(240),
            Some(Rate::per_minute(120)),
        ),
        p if p.starts_with("/api/timelapses") => (
            "timelapse",
            Rate::per_minute(60),
            Some(Rate::per_minute(20)),
        ),
        // A player asks for a video in pieces, again each time someone skips.
        p if p.starts_with("/t/") => ("timelapse-view", Rate::per_minute(120), None),
        p if p.starts_with("/api/projects/") => {
            ("link", Rate::per_minute(30), Some(Rate::per_minute(10)))
        }
        // Drawing the card reads a week of blocks, so it is held tighter.
        p if p.starts_with("/u/")
            && (p.ends_with("/fingerprint.svg")
                || p.ends_with("/fingerprint.png")
                || p.ends_with("/card.png")) =>
        {
            ("fingerprint", Rate::per_minute(60), None)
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
    let peer = req
        .extensions()
        .get::<ConnectInfo<std::net::SocketAddr>>()
        .map(|c| c.0.ip());
    let ip = s.client_addr.limit_key(peer, req.headers());
    if s.client_addr.is_direct() && req.headers().contains_key("x-forwarded-for") {
        // Every visitor will share one allowance until the proxy is trusted.
        if let Some(p) = peer.filter(|_| !s.proxy_hint.swap(true, Ordering::Relaxed)) {
            println!(
                "A request with X-Forwarded-For came from {p}. If {p} is your reverse proxy, \
                 set EMBER_TRUSTED_PROXY={p} so each visitor gets their own rate limit."
            );
        }
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    let mut ok = s.limiter.allow(&format!("{class}|ip:{ip}"), ip_rate, now);
    if let (true, Some(rate), Some(token)) = (ok, token_rate, api_token(req.headers())) {
        let key = format!("{class}|t:{}", db::hash_token(&token));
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

pub(crate) type ApiResult = Result<Response, (StatusCode, String)>;

pub(crate) fn err(code: StatusCode, msg: impl Into<String>) -> (StatusCode, String) {
    (code, msg.into())
}

pub(crate) fn internal(e: impl std::fmt::Display) -> (StatusCode, String) {
    err(StatusCode::INTERNAL_SERVER_ERROR, crate::fault::log(e))
}

// Tests run on a frozen clock (13:30 UTC today), so none of them depends on
// how far into the day they happen to run. At that time it is also at least
// an hour into the day anywhere from UTC-12 to UTC+14.
#[cfg(test)]
thread_local! {
    pub(crate) static CLOCK: std::cell::Cell<i64> = std::cell::Cell::new(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64 / 86_400 * 86_400 + 13 * 3_600 + 1_800)
            .unwrap_or(0),
    );
}

pub(crate) fn now() -> i64 {
    #[cfg(test)]
    return CLOCK.with(|c| c.get());
    #[cfg(not(test))]
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// What a suspended account's token is told when it tries to write.
const SUSPENDED_WRITE: &str = "This account is suspended, so it can't send new data. \
    Contact whoever runs this server.";

/// The account behind a token, for routes that write. A suspended account gets 403.
pub(crate) fn writer(
    conn: &Connection,
    token: &str,
) -> Result<(i64, String), (StatusCode, String)> {
    let (user, name) = db::user_for_token(conn, token)
        .map_err(internal)?
        .ok_or(err(StatusCode::UNAUTHORIZED, "unknown token"))?;
    if db::is_suspended(conn, user).map_err(internal)? {
        return Err(err(StatusCode::FORBIDDEN, SUSPENDED_WRITE));
    }
    Ok((user, name))
}

/// The JSON that stands in for a suspended account's pages: no numbers.
pub(crate) fn suspended_json(username: &str) -> serde_json::Value {
    json!({ "username": username, "suspended": true, "message": SUSPENDED_PAGE })
}

const SUSPENDED_PAGE: &str = "This account is suspended";

/// The page that stands in for a suspended account's pages: no numbers.
pub(crate) fn suspended_html(username: &str) -> Response {
    Html(format!(
        "{head}{HEADER}<h1>{}</h1><p>{SUSPENDED_PAGE}.</p>\
         <p class=muted>Its time, projects and receipts are hidden.</p></main>",
        escape(username),
        head = brand::head("Account suspended")
    ))
    .into_response()
}

pub(crate) fn valid_username(name: &str) -> bool {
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
    let conn = db::lock(&s.conn);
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

/// The account behind the request's bearer token.
fn bearer_user(s: &AppState, headers: &HeaderMap) -> Result<i64, (StatusCode, String)> {
    let token = bearer(headers).ok_or(err(StatusCode::UNAUTHORIZED, "missing token"))?;
    let conn = db::lock(&s.conn);
    db::user_for_token(&conn, token)
        .map_err(internal)?
        .map(|(user, _)| user)
        .ok_or(err(StatusCode::UNAUTHORIZED, "unknown token"))
}

/// Issue a new token. The one in the request stops working.
async fn rotate_token(State(s): State<AppState>, headers: HeaderMap) -> ApiResult {
    let user = bearer_user(&s, &headers)?;
    let token = random_hex(32)?;
    db::set_token(&db::lock(&s.conn), user, &token).map_err(internal)?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({ "token": token })),
    )
        .into_response())
}

#[derive(Deserialize)]
struct RevokeQuery {
    force: Option<String>,
}

/// Turn the token off. Signing in with Hack Club makes a new one, so an
/// account without a Hack Club identity is only revoked with `?force=1`:
/// otherwise it would be locked out for good.
async fn revoke_token(
    State(s): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<RevokeQuery>,
) -> ApiResult {
    let user = bearer_user(&s, &headers)?;
    let conn = db::lock(&s.conn);
    if !db::has_hc(&conn, user).map_err(internal)? && q.force.as_deref() != Some("1") {
        return Err(err(
            StatusCode::CONFLICT,
            "this account has no Hack Club sign-in, so revoking its token locks you out for good. \
             Add ?force=1 to do it anyway, or rotate the token instead.",
        ));
    }
    db::revoke_token(&conn, user).map_err(internal)?;
    Ok(Json(json!({ "revoked": true })).into_response())
}

#[derive(Deserialize)]
struct SyncBody {
    ledger_entries: i64,
    ledger_head: String,
    days: Vec<DayRow>,
    /// Session blocks for the window the sync covers. Old clients leave both
    /// out, and then the stored blocks stay as they are.
    #[serde(default)]
    blocks: Option<Vec<crate::blocks::BlockIn>>,
    /// Unix time the window starts at; the server replaces blocks from here on.
    #[serde(default)]
    blocks_from: Option<i64>,
    /// Minutes east of UTC. Days in `days` are cut at this offset's midnight.
    /// Older clients don't send it, which means UTC.
    #[serde(default)]
    utc_offset_minutes: Option<i32>,
    /// Unix time the window of days begins (the user's midnight).
    #[serde(default)]
    window_from: Option<i64>,
    /// Which computer this is (a random id its CLI made). Older clients send
    /// none, which means the "default" device.
    #[serde(default)]
    device: Option<String>,
}

const DEFAULT_DEVICE: &str = "default";

/// A device id is 1-64 characters of a-z, A-Z, 0-9, `-` or `_`.
fn device_name(sent: Option<&str>) -> Result<String, (StatusCode, String)> {
    let name = match sent {
        None | Some("") => return Ok(DEFAULT_DEVICE.into()),
        Some(n) => n,
    };
    let ok = name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if ok {
        Ok(name.to_string())
    } else {
        Err(err(
            StatusCode::BAD_REQUEST,
            "device must be 1-64 characters: a-z, 0-9, - or _",
        ))
    }
}

/// -12:00 (Baker Island) to +14:00 (Kiribati) are the real extremes.
const MIN_OFFSET: i32 = -720;
const MAX_OFFSET: i32 = 840;

/// `YYYY-MM-DD` for a unix time on the user's clock.
fn local_date(ts: i64, offset_minutes: i32) -> String {
    ember_core::utc_date(ts + i64::from(offset_minutes) * 60)
}

/// Unix milliseconds where the user's day containing `ts` starts and ends.
fn local_day_ms(ts: i64, offset_minutes: i32) -> (i64, i64) {
    let off = i64::from(offset_minutes) * 60;
    let start = (ts + off).div_euclid(86_400) * 86_400 - off;
    (start * 1000, (start + 86_400) * 1000)
}

/// "UTC", "UTC+10" or "UTC-3:30".
pub(crate) fn zone_label(offset_minutes: i64) -> String {
    if offset_minutes == 0 {
        return "UTC".into();
    }
    let sign = if offset_minutes < 0 { '-' } else { '+' };
    let (h, m) = (offset_minutes.abs() / 60, offset_minutes.abs() % 60);
    if m == 0 {
        format!("UTC{sign}{h}")
    } else {
        format!("UTC{sign}{h}:{m:02}")
    }
}

/// A sync with 5000 blocks is about half a megabyte.
const SYNC_BODY_LIMIT: usize = 1024 * 1024;

pub(crate) fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get("authorization")?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
        .map(str::trim)
}

/// `YYYY-MM-DD` and a real day: 2026-02-31 and 0000-00-00 are refused.
/// The token a request carries: `Bearer`, or the `Basic` form WakaTime
/// plugins use.
pub(crate) fn api_token(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    crate::heartbeats::token_from_authorization(value)
}

fn is_heartbeat_path(path: &str) -> bool {
    path.starts_with("/api/")
        && (path.ends_with("/heartbeats") || path.ends_with("/heartbeats.bulk"))
}

fn is_statusbar_path(path: &str) -> bool {
    path.starts_with("/api/") && path.ends_with("/statusbar/today")
}

fn valid_date(d: &str) -> bool {
    let b = d.as_bytes();
    let shaped = b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit());
    // A fake day doesn't survive going to a timestamp and back.
    shaped
        && ember_core::parse_rfc3339(&format!("{d}T00:00:00Z"))
            .is_some_and(|t| ember_core::utc_date(t) == d)
}

/// The most project-days one sync may carry (a year or so of one project).
const MAX_DAY_ROWS: usize = 400;

/// The most prompts one project-day row may claim: one a second, all day. No
/// real day comes near it; it keeps the stored numbers far from overflowing
/// when they are summed.
const MAX_DAY_PROMPTS: i64 = 86_400;

/// How much time a day row can honestly hold. The client's numbers are not
/// believed: a date can't hold more seconds than have passed since that local
/// midnight, so today is capped at the time so far and tomorrow holds nothing.
/// Time from before the account existed (less one day, the same slack sync
/// allows) isn't counted either, so a new account can't claim more than the
/// day that has gone by since it was made.
struct DayLimits {
    offset_minutes: i32,
    created: i64,
    now: i64,
}

impl DayLimits {
    /// The first date the server takes: nothing from before the account
    /// existed (one day of slack) or from over a month back.
    fn earliest_date(&self) -> String {
        ember_core::utc_date(self.created.max(self.now - 31 * 86_400) - 86_400)
    }

    /// The latest date a row may have: the user's today, with `SLACK` for
    /// clocks that run a little ahead.
    fn latest_date(&self) -> String {
        local_date(self.now + SLACK, self.offset_minutes)
    }

    /// One project can't hold more than `allowed` on a date. All projects
    /// together can hold twice that: two computers with their own logs can
    /// honestly overlap in time, but no more than two are assumed.
    fn allowed_total(&self, date: &str) -> i64 {
        2 * self.allowed(date)
    }

    /// Seconds of local date `date` that fall between the earliest moment the
    /// server takes time from and now.
    fn allowed(&self, date: &str) -> i64 {
        let Some(midnight) = ember_core::parse_rfc3339(&format!("{date}T00:00:00Z")) else {
            return 0;
        };
        let start = midnight - i64::from(self.offset_minutes) * 60;
        let from = start.max(self.created - 86_400);
        let to = (start + 86_400).min(self.now + SLACK);
        (to - from).max(0)
    }
}

/// Reject numbers that can't be real. Day rows are the client's word, so this
/// holds each date to the time that could have passed (see `DayLimits`);
/// submitted hours get their own audit.
///
/// Each project appears at most once a day: the server stores one row per
/// project and day, so a second one would overwrite the first after only the
/// sum of the two had been checked. Every number is bounded on its own before
/// anything is added up, so no sum here (or later in SQL) can overflow.
fn check_rows(rows: &[DayRow], limits: &DayLimits) -> Result<(), String> {
    if rows.len() > MAX_DAY_ROWS {
        return Err(format!("too many rows: at most {MAX_DAY_ROWS} per sync"));
    }
    let mut per_date: HashMap<&str, i64> = HashMap::new();
    let mut seen: HashSet<(&str, &str)> = HashSet::new();
    for r in rows {
        if !valid_date(&r.date) {
            return Err(format!("bad date `{}`", r.date));
        }
        if r.date > limits.latest_date() {
            return Err(format!("date {} is in the future", r.date));
        }
        let earliest = limits.earliest_date();
        if r.date < earliest {
            return Err(format!(
                "{} is too far back: this server takes days from {earliest} on",
                r.date
            ));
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
        if !seen.insert((r.date.as_str(), r.project.as_str())) {
            return Err(format!(
                "{} appears twice on {}: send one row per project and day",
                r.project, r.date
            ));
        }
        if r.prompts > MAX_DAY_PROMPTS {
            return Err(format!(
                "too many prompts for {} on {}: at most {MAX_DAY_PROMPTS} a day",
                r.project, r.date
            ));
        }
        // Each row is held to the day on its own first, so the running total
        // below stays small (at most `MAX_DAY_ROWS` rows of about a day each).
        let too_much = || {
            Err(format!(
                "more time than has passed on {}: a day can't hold more than the time since its midnight",
                r.date
            ))
        };
        if r.credited_secs > limits.allowed(&r.date) || r.agent_alone_secs > 86_400 {
            return too_much();
        }
        let day = per_date.entry(r.date.as_str()).or_default();
        *day = day.saturating_add(r.credited_secs);
        if *day > limits.allowed_total(&r.date) {
            return too_much();
        }
    }
    Ok(())
}

/// Who a token belongs to. `ember doctor` uses this to check a token is accepted.
async fn me(State(s): State<AppState>, headers: HeaderMap) -> ApiResult {
    let token = bearer(&headers).ok_or(err(StatusCode::UNAUTHORIZED, "missing token"))?;
    let conn = db::lock(&s.conn);
    let (_, username) = db::user_for_token(&conn, token)
        .map_err(internal)?
        .ok_or(err(StatusCode::UNAUTHORIZED, "unknown token"))?;
    Ok(Json(json!({ "username": username })).into_response())
}

/// The computers this account syncs from. Only for the owner: ids never
/// appear on public pages.
async fn devices(State(s): State<AppState>, headers: HeaderMap) -> ApiResult {
    let token = bearer(&headers).ok_or(err(StatusCode::UNAUTHORIZED, "missing token"))?;
    let conn = db::lock(&s.conn);
    let (user, _) = db::user_for_token(&conn, token)
        .map_err(internal)?
        .ok_or(err(StatusCode::UNAUTHORIZED, "unknown token"))?;
    let list = db::list_devices(&conn, user).map_err(internal)?;
    Ok(Json(json!({ "devices": list })).into_response())
}

/// `GET /api/submitted`: which windows this account already has receipts for,
/// so `ember move` can leave that time alone. Only for the owner.
async fn submitted(State(s): State<AppState>, headers: HeaderMap) -> ApiResult {
    let token = bearer(&headers).ok_or(err(StatusCode::UNAUTHORIZED, "missing token"))?;
    let conn = db::lock(&s.conn);
    let (user, _) = db::user_for_token(&conn, token)
        .map_err(internal)?
        .ok_or(err(StatusCode::UNAUTHORIZED, "unknown token"))?;
    let list = db::submitted_windows(&conn, user).map_err(internal)?;
    Ok(Json(json!({ "submitted": list })).into_response())
}

/// `DELETE /api/devices/{prefix}`: retire one computer. Its counted time stays.
async fn retire_device(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(prefix): Path<String>,
) -> ApiResult {
    let token = bearer(&headers).ok_or(err(StatusCode::UNAUTHORIZED, "missing token"))?;
    let conn = db::lock(&s.conn);
    let (user, _) = writer(&conn, token)?;
    if prefix.len() < 4 && prefix != "default" {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "give at least the first 4 characters of the id",
        ));
    }
    match db::retire_device(&conn, user, &prefix).map_err(internal)? {
        db::Retired::Done(id) => Ok(Json(json!({ "retired": id })).into_response()),
        db::Retired::NoMatch => Err(err(StatusCode::NOT_FOUND, "no active computer has that id")),
        db::Retired::Ambiguous(n) => Err(err(
            StatusCode::CONFLICT,
            format!("{n} computers start with that; give more of the id"),
        )),
    }
}

/// Everything the server holds about the account, as one JSON file.
async fn export_me(State(s): State<AppState>, headers: HeaderMap) -> ApiResult {
    let token = bearer(&headers).ok_or(err(StatusCode::UNAUTHORIZED, "missing token"))?;
    let conn = db::lock(&s.conn);
    let (user, username) = db::user_for_token(&conn, token)
        .map_err(internal)?
        .ok_or(err(StatusCode::UNAUTHORIZED, "unknown token"))?;
    let data = db::export_account(&conn, user).map_err(internal)?;
    let name: String = username
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    let disposition = format!("attachment; filename=\"ember-export-{name}.json\"");
    Ok(([(header::CONTENT_DISPOSITION, disposition)], Json(data)).into_response())
}

#[derive(Deserialize)]
struct DeleteBody {
    confirm: String,
}

/// Delete the account and everything tied to it. The body must repeat the
/// username, so a stray request can't do it.
async fn delete_me(
    State(s): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<DeleteBody>,
) -> ApiResult {
    let token = bearer(&headers).ok_or(err(StatusCode::UNAUTHORIZED, "missing token"))?;
    let mut conn = db::lock(&s.conn);
    let (user, username) = db::user_for_token(&conn, token)
        .map_err(internal)?
        .ok_or(err(StatusCode::UNAUTHORIZED, "unknown token"))?;
    if body.confirm != username {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "confirm must be your exact username",
        ));
    }
    let videos = crate::timelapse::files_of(&conn, user).map_err(internal)?;
    db::delete_account(&mut conn, user).map_err(internal)?;
    crate::timelapse::remove_files(&s, &videos);
    Ok(Json(json!({ "deleted": true })).into_response())
}

async fn sync(
    State(s): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<SyncBody>,
) -> ApiResult {
    let token = bearer(&headers).ok_or(err(StatusCode::UNAUTHORIZED, "missing token"))?;
    let mut conn = db::lock(&s.conn);
    let (user, _) = writer(&conn, token)?;

    let device = device_name(body.device.as_deref())?;
    if db::would_add_device(&conn, user, &device).map_err(internal)?
        && db::active_devices(&conn, user).map_err(internal)? >= s.max_devices
    {
        return Err(err(
            StatusCode::CONFLICT,
            format!(
                "this account already has {} computers syncing (the most allowed); retire one with `ember devices remove <id>` on any computer, then sync again",
                s.max_devices
            ),
        ));
    }
    let last = db::last_ledger_entries(&conn, user, &device).map_err(internal)?;
    if body.ledger_entries < last {
        return Err(err(
            StatusCode::CONFLICT,
            format!(
                "your log has {} entries but an earlier sync from this computer had {last}; logs only grow",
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
    let zone = match body.utc_offset_minutes {
        Some(m) if !(MIN_OFFSET..=MAX_OFFSET).contains(&m) => {
            return Err(err(
                StatusCode::BAD_REQUEST,
                "utc_offset_minutes must be between -720 and 840",
            ));
        }
        Some(m) => Some(db::Zone {
            offset_minutes: m,
            window_from: body
                .window_from
                .filter(|w| (0..=now() + 86_400).contains(w)),
        }),
        None => None,
    };
    let created = db::user_created_at(&conn, user).map_err(internal)?;
    // Days are the user's own, cut at the offset this sync reports (or the one
    // on file).
    let offset_minutes = match &zone {
        Some(z) => z.offset_minutes,
        None => db::user_offset(&conn, user).map_err(internal)?,
    };
    let limits = DayLimits {
        offset_minutes,
        created,
        now: now(),
    };
    check_rows(&body.days, &limits).map_err(|m| err(StatusCode::BAD_REQUEST, m))?;
    // The 24-hour cap holds across syncs too: rows replace the same project
    // and day, so add what's already stored for the day's other projects.
    let mut per_date: HashMap<&str, (i64, Vec<&str>)> = HashMap::new();
    for r in &body.days {
        let e = per_date.entry(r.date.as_str()).or_default();
        e.0 += r.credited_secs;
        e.1.push(r.project.as_str());
    }
    // A sync that changes the offset, or the first from this computer since it
    // changed, replaces the stored days from its window on.
    let reset = db::reset_from(&conn, user, &device, zone.as_ref()).map_err(internal)?;
    for (date, (secs, projects)) in per_date {
        let replaced = reset.as_deref().is_some_and(|from| date >= from);
        // An offset change deletes only this device's rows, so the other
        // devices' time still counts toward the cap.
        let others =
            db::credited_on(&conn, user, date, &projects, &device, replaced).map_err(internal)?;
        if secs.saturating_add(others) > limits.allowed_total(date) {
            return Err(err(
                StatusCode::BAD_REQUEST,
                format!("more time than has passed on {date}"),
            ));
        }
    }

    // Blocks follow the same limits as the days. Checked before anything is saved.
    let blocks = match &body.blocks {
        Some(list) => {
            let earliest_ts = created.max(now() - 31 * 86_400) - 86_400;
            let checked = crate::blocks::check(list, body.blocks_from, now(), earliest_ts)
                .map_err(|m| err(StatusCode::BAD_REQUEST, m))?;
            Some(checked)
        }
        None => None,
    };
    let blocks = blocks.as_deref().zip(body.blocks_from).map(|(b, f)| (f, b));

    // Sending the same days again costs nothing: only what's new takes room.
    let days = db::new_day_rows(&conn, user, &device, &body.days).map_err(internal)?;
    let added = match blocks {
        Some((from, list)) => {
            crate::blocks::added(&conn, user, &device, from, list.len()).map_err(internal)?
        }
        None => 0,
    };
    s.charge_storage(
        user,
        days * crate::storage::DAY_ROW_COST + added * crate::storage::BLOCK_COST,
    )?;

    let at = now();
    // This log state now belongs to this account. A receipt from another
    // account that carries the same hash is a copy (see `submit`).
    db::record_claims(&conn, user, "", std::slice::from_ref(&body.ledger_head))
        .map_err(internal)?;
    db::save_sync(
        &mut conn,
        user,
        &device,
        &body.days,
        body.ledger_entries,
        &body.ledger_head,
        at,
        zone.as_ref(),
        blocks,
    )
    .map_err(internal)?;
    // The sync is saved. A failed clean-up must not fail the request.
    if let Err(e) = db::prune_syncs(&mut conn, at) {
        eprintln!("could not prune old syncs: {e}");
    }
    // Wake anyone watching this profile live.
    s.hub.notify(user);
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

/// What public pages show instead of a private project's name.
pub(crate) const PRIVATE_NAME: &str = "Private project";

#[derive(Deserialize)]
struct VisibilityBody {
    private: bool,
}

/// Hide (or show again) a project's name on public pages. Needs the token.
async fn set_visibility(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(project): Path<String>,
    Json(body): Json<VisibilityBody>,
) -> ApiResult {
    let token = bearer(&headers).ok_or(err(StatusCode::UNAUTHORIZED, "missing token"))?;
    if project.is_empty() || project.len() > 100 {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "project names must be 1-100 bytes",
        ));
    }
    let conn = db::lock(&s.conn);
    let (user, _) = writer(&conn, token)?;
    db::set_private(&conn, user, &project, body.private).map_err(internal)?;
    Ok(Json(json!({ "project": project, "private": body.private })).into_response())
}

#[derive(Deserialize)]
struct ExternalBody {
    account: String,
    from: String,
    to: String,
    days: Vec<ExternalRow>,
}

#[derive(Deserialize)]
struct ExternalRow {
    date: String,
    project: String,
    secs: i64,
}

/// Hackatime's totals started long after this day.
const EXTERNAL_EARLIEST: &str = "2020-01-01";
const EXTERNAL_MAX_DAYS: i64 = 366;

fn day_index(d: &str) -> Option<i64> {
    ember_core::parse_rfc3339(&format!("{d}T00:00:00Z")).map(|t| t.div_euclid(86_400))
}

/// Check a Hackatime totals upload. The numbers are reported by the person's
/// computer and can't be checked here, so only their shape is.
fn check_external(b: &ExternalBody, today: &str) -> Result<(), String> {
    if b.account.is_empty()
        || b.account.len() > 20
        || !b.account.bytes().all(|c| c.is_ascii_digit())
    {
        return Err("account must be 1 to 20 digits".into());
    }
    if !valid_date(&b.from) || !valid_date(&b.to) {
        return Err("from and to must be days like 2026-12-06".into());
    }
    let (Some(a), Some(z)) = (day_index(&b.from), day_index(&b.to)) else {
        return Err("from and to must be days like 2026-12-06".into());
    };
    if z < a {
        return Err("from must not be after to".into());
    }
    if z - a + 1 > EXTERNAL_MAX_DAYS {
        return Err("at most 366 days at a time".into());
    }
    if b.from.as_str() < EXTERNAL_EARLIEST {
        return Err(format!("nothing before {EXTERNAL_EARLIEST}"));
    }
    let limit = day_index(today).map_or(i64::MAX, |t| t + 1);
    if z > limit {
        return Err("to is too far in the future".into());
    }
    if b.days.len() > MAX_DAY_ROWS {
        return Err(format!("too many rows: at most {MAX_DAY_ROWS} per upload"));
    }
    let mut per_day: std::collections::HashMap<&str, i64> = std::collections::HashMap::new();
    let mut seen = std::collections::HashSet::new();
    for r in &b.days {
        if !valid_date(&r.date) || r.date < b.from || r.date > b.to {
            return Err("a row is outside the from..to window".into());
        }
        if r.project.is_empty() || r.project.len() > 100 || r.project.chars().any(char::is_control)
        {
            return Err("project names must be 1-100 bytes with no control characters".into());
        }
        if r.secs < 0 {
            return Err("secs must not be negative".into());
        }
        if !seen.insert((r.date.as_str(), r.project.as_str())) {
            return Err("a project appears twice on one day".into());
        }
        let day = per_day.entry(r.date.as_str()).or_insert(0);
        *day = day.saturating_add(r.secs);
        if *day > 86_400 {
            return Err("a day can't hold more than 86400 seconds".into());
        }
    }
    Ok(())
}

/// `PUT /api/external/hackatime`: this computer reports its Hackatime totals.
/// They are shown apart, labelled as unchecked, and never added to a total.
async fn put_external_hackatime(
    State(s): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<ExternalBody>,
) -> ApiResult {
    let token = bearer(&headers).ok_or(err(StatusCode::UNAUTHORIZED, "missing token"))?;
    let mut conn = db::lock(&s.conn);
    let (user, _) = writer(&conn, token)?;
    check_external(&body, &ember_core::utc_date(now()))
        .map_err(|m| err(StatusCode::BAD_REQUEST, m))?;
    let rows: Vec<(String, String, i64)> = body
        .days
        .iter()
        .filter(|r| r.secs > 0)
        .map(|r| (r.date.clone(), r.project.clone(), r.secs))
        .collect();
    s.charge_storage(user, rows.len() * crate::storage::EXTERNAL_ROW_COST)?;
    db::put_external(
        &mut conn,
        user,
        "hackatime",
        &body.account,
        (&body.from, &body.to),
        &rows,
        now(),
    )
    .map_err(|e| match e {
        db::ExternalError::OtherAccount => err(
            StatusCode::CONFLICT,
            "this Ember account already reads a different Hackatime account. \
             Run `ember auto off hackatime` first.",
        ),
        db::ExternalError::Db(m) => internal(m),
    })?;
    Ok(Json(json!({ "stored": rows.len() })).into_response())
}

/// `DELETE /api/external/hackatime`: remove what was reported, and forget the account.
async fn delete_external_hackatime(State(s): State<AppState>, headers: HeaderMap) -> ApiResult {
    let token = bearer(&headers).ok_or(err(StatusCode::UNAUTHORIZED, "missing token"))?;
    let mut conn = db::lock(&s.conn);
    let (user, _) = writer(&conn, token)?;
    let n = db::delete_external(&mut conn, user, "hackatime").map_err(internal)?;
    Ok(Json(json!({ "removed": n })).into_response())
}

/// A thousand heartbeats with long file paths can pass the default limit.
const HEARTBEAT_BODY_LIMIT: usize = 2 * 1024 * 1024;

async fn heartbeat_one(
    State(s): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult {
    take_heartbeats(&s, &headers, &body, false)
}

async fn heartbeat_bulk(
    State(s): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult {
    take_heartbeats(&s, &headers, &body, true)
}

/// What a plugin gets back for one stored (or skipped) heartbeat.
fn heartbeat_reply(v: &Verdict) -> serde_json::Value {
    match v {
        Verdict::Keep(b) => json!({"data": {
            "id": format!("{}-{}", b.time_ms, b.project),
            "time": b.time_ms as f64 / 1000.0,
            "project": b.project,
            "category": b.category,
        }}),
        _ => json!({"data": {"id": "skipped"}}),
    }
}

/// Answers like Hackatime: one heartbeat gets `202`; a bulk request gets `201`
/// with a `[body, status]` pair per heartbeat, in order. wakatime-cli treats
/// 201 and 202 as saved and 400 as "bad data, don't retry", so skipped (AI)
/// heartbeats are answered as saved.
fn take_heartbeats(s: &AppState, headers: &HeaderMap, body: &[u8], bulk: bool) -> ApiResult {
    let token = api_token(headers).ok_or(err(StatusCode::UNAUTHORIZED, "missing token"))?;
    let mut conn = db::lock(&s.conn);
    let (user, _) = writer(&conn, &token)?;
    let items = heartbeats::parse_body(body).map_err(|m| err(StatusCode::BAD_REQUEST, m))?;
    s.charge_storage(user, items.len() * crate::storage::HEARTBEAT_COST)?;

    // Like sync: nothing from before the account existed (one day of slack) or
    // from over a month back. A little slack for clocks running ahead.
    let created = db::user_created_at(&conn, user).map_err(internal)?;
    let earliest = created.max(now() - 31 * 86_400) - 86_400;
    let latest = now() + 300;
    let mut last_project = None;
    let verdicts: Vec<Verdict> = items
        .iter()
        .map(|h| heartbeats::judge(h, earliest, latest, &mut last_project))
        .collect();
    let beats: Vec<_> = verdicts
        .iter()
        .filter_map(|v| match v {
            Verdict::Keep(b) => Some(b.clone()),
            _ => None,
        })
        .collect();
    db::save_heartbeats(&mut conn, user, &beats).map_err(internal)?;
    // The heartbeats are saved. A failed clean-up must not fail the request.
    if let Err(e) = db::prune_heartbeats(&mut conn, now()) {
        eprintln!("could not prune old heartbeats: {e}");
    }

    let answer = |v: &Verdict| match v {
        Verdict::Refused(m) => (json!({"error": m}), 400),
        v => (heartbeat_reply(v), 201),
    };
    if bulk {
        let responses: Vec<_> = verdicts
            .iter()
            .map(|v| {
                let (body, code) = answer(v);
                json!([body, code])
            })
            .collect();
        return Ok((StatusCode::CREATED, Json(json!({"responses": responses}))).into_response());
    }
    match &verdicts[0] {
        Verdict::Refused(m) => Err(err(StatusCode::BAD_REQUEST, m.clone())),
        v => Ok((StatusCode::ACCEPTED, Json(heartbeat_reply(v))).into_response()),
    }
}

/// The text an editor shows in its status bar: ledger time and editor time
/// side by side. They overlap, so they are never added.
fn statusbar_text(ledger: i64, editor: i64) -> String {
    let mut parts = Vec::new();
    if ledger > 0 {
        parts.push(format!("{} AI-assisted", hours(ledger)));
    }
    if editor > 0 {
        parts.push(format!("{} editor", hours(editor)));
    }
    if parts.is_empty() {
        return "0m".into();
    }
    parts.join(" \u{b7} ")
}

/// Same shape as WakaTime and Hackatime: `data.grand_total.text` is what the
/// plugin shows. `total_seconds` is the larger of the two kinds of time.
async fn statusbar_today(State(s): State<AppState>, headers: HeaderMap) -> ApiResult {
    let token = api_token(&headers).ok_or(err(StatusCode::UNAUTHORIZED, "missing token"))?;
    let conn = db::lock(&s.conn);
    let (user, _) = db::user_for_token(&conn, &token)
        .map_err(internal)?
        .ok_or(err(StatusCode::UNAUTHORIZED, "unknown token"))?;
    let offset = db::user_offset(&conn, user).map_err(internal)?;
    let today = local_date(now(), offset);
    let ledger = db::daily(&conn, user, &today)
        .map_err(internal)?
        .iter()
        .find(|d| d.date == today)
        .map_or(0, |d| d.credited_secs);
    let (from_ms, to_ms) = local_day_ms(now(), offset);
    let editor = db::editor_between(&conn, user, from_ms, to_ms).map_err(internal)?;
    Ok(Json(json!({"data": {"grand_total": {
        "text": statusbar_text(ledger, editor),
        "total_seconds": ledger.max(editor),
    }}}))
    .into_response())
}

#[derive(Deserialize)]
struct ProfileQuery {
    days: Option<i64>,
}

/// The first date of "the last `days` days", today included: the dates the
/// chart draws.
fn first_day(days: i64, offset_minutes: i32) -> String {
    local_date(now() - (days.clamp(1, 3650) - 1) * 86_400, offset_minutes)
}

fn profile_data(
    s: &AppState,
    username: &str,
    days: i64,
) -> Result<serde_json::Value, (StatusCode, String)> {
    let conn = db::lock(&s.conn);
    let user = db::user_id(&conn, username)
        .map_err(internal)?
        .ok_or(err(StatusCode::NOT_FOUND, "no such user"))?;
    if db::is_suspended(&conn, user).map_err(internal)? {
        return Ok(suspended_json(username));
    }
    // "Today" and the day lines are the user's own (UTC until they sync an offset).
    let offset = db::user_offset(&conn, user).map_err(internal)?;
    let since = first_day(days, offset);
    let mut projects = db::projects(&conn, user, &since).map_err(internal)?;
    // Private projects keep their hours (and count in the total) but not their name.
    let private = db::private_projects(&conn, user).map_err(internal)?;
    for p in &mut projects {
        if private.contains(&p.project) {
            p.project = PRIVATE_NAME.to_string();
        }
    }
    let total: i64 = projects.iter().map(|p| p.credited_secs).sum();
    let daily = db::daily(&conn, user, &since).map_err(internal)?;
    let today = local_date(now(), offset);
    let today_secs = daily
        .iter()
        .find(|d| d.date == today)
        .map(|d| d.credited_secs)
        .unwrap_or(0);
    let last_sync = db::last_sync_at(&conn, user).map_err(internal)?;
    let verified = db::verified_secs(&conn, user).map_err(internal)?;
    // Editor time stays its own number. It is never added to the ledger time.
    let editor = db::editor_projects(&conn, user, &since).map_err(internal)?;
    let editor_secs: i64 = editor.iter().map(|(_, secs)| secs).sum();
    let editor_projects: Vec<_> = editor
        .iter()
        .map(|(project, secs)| {
            let name = if private.contains(project) {
                PRIVATE_NAME
            } else {
                project
            };
            json!({"project": name, "secs": secs})
        })
        .collect();
    // Ember's total plus the Hackatime time Ember didn't see. Kept apart from
    // the numbers above, which stay Ember's own.
    let combined = crate::hackatime::profile_json(&conn, user, (&since, &today), total, |p| {
        if private.contains(p) {
            PRIVATE_NAME.to_string()
        } else {
            p.to_string()
        }
    })
    .map_err(internal)?;
    // Totals the person's computer reported from Hackatime. Not checked, and
    // never added to anything above.
    let (ext, ext_last) =
        db::external_projects(&conn, user, "hackatime", &since).map_err(internal)?;
    let external = if ext.is_empty() {
        json!({})
    } else {
        let secs: i64 = ext.iter().map(|(_, s)| s).sum();
        let projects: Vec<_> = ext
            .iter()
            .map(|(project, secs)| {
                let name = if private.contains(project) {
                    PRIVATE_NAME
                } else {
                    project
                };
                json!({"project": name, "secs": secs})
            })
            .collect();
        json!({"hackatime": {
            "secs": secs,
            "projects": projects,
            "last_received_at": ext_last,
            "reported_by": "user's computer",
            "checked": false,
        }})
    };
    // Worked out from the heartbeats, so it follows the user's midnight. The
    // per-day totals above stay on UTC days.
    let (from_ms, to_ms) = local_day_ms(now(), offset);
    let editor_today = db::editor_between(&conn, user, from_ms, to_ms).map_err(internal)?;
    Ok(json!({
        "username": username,
        "days": days,
        "utc_offset_minutes": offset,
        "total_credited_secs": total,
        "today_credited_secs": today_secs,
        "last_sync_at": last_sync,
        "verified_secs": verified,
        "editor_secs": editor_secs,
        "editor_today_secs": editor_today,
        "editor_projects": editor_projects,
        "external": external,
        "combined": combined,
        "projects": projects,
        "daily": daily,
    }))
}

async fn profile_json(
    State(s): State<AppState>,
    Path(username): Path<String>,
    Query(q): Query<ProfileQuery>,
) -> ApiResult {
    let username = username.to_lowercase();
    Ok(Json(profile_data(&s, &username, q.days.unwrap_or(7))?).into_response())
}

pub(crate) fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

pub(crate) fn hours(secs: i64) -> String {
    let m = secs / 60;
    if m >= 60 {
        format!("{}h {:02}m", m / 60, m % 60)
    } else {
        format!("{m}m")
    }
}

pub(crate) fn ago(secs: i64) -> String {
    match secs.max(0) {
        s if s < 90 => "just now".into(),
        s if s < 5_400 => format!("{} min ago", s / 60),
        s if s < 172_800 => format!("{} h ago", s / 3_600),
        s => format!("{} days ago", s / 86_400),
    }
}

/// Now on the clock of whoever the page is about, so the chart's last bar is
/// their today.
fn local_now(data: &serde_json::Value) -> i64 {
    now() + data["utc_offset_minutes"].as_i64().unwrap_or(0) * 60
}

/// A bar per day for the last `days` days (the user's own days): your time in colour, the AI's
/// time alone in blue on top. Plain SVG, no scripts.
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
        .map(|d| by_date.get(d.as_str()).map_or(0, |(c, a)| c + a))
        .max()
        .unwrap_or(0)
        .max(3_600);
    let (w, h) = (600.0, 120.0);
    let slot = w / days as f64;
    // Only a few date labels fit, counted back from today.
    let step = if dates.len() <= 7 {
        1
    } else {
        dates.len().div_ceil(5)
    };
    let mut bars = String::new();
    for (i, date) in dates.iter().enumerate() {
        let (credited, alone) = by_date.get(date.as_str()).copied().unwrap_or((0, 0));
        let x = i as f64 * slot + slot * 0.15;
        let bw = slot * 0.7;
        if (dates.len() - 1 - i).is_multiple_of(step) && (days <= 7 || i > 0) {
            // Today's thin bar is at the edge: centred, its label would be cut off.
            let at_edge = days > 7 && i + 1 == dates.len();
            bars.push_str(&format!(
                "<text class=lbl x='{:.1}' y='{}' text-anchor={}>{}</text>",
                if at_edge { x + bw } else { x + bw / 2.0 },
                h + 20.0,
                if at_edge { "end" } else { "middle" },
                escape(&brand::short_date(date))
            ));
        }
        let mut top = h;
        for (secs, class) in [(credited, "bar"), (alone, "alone")] {
            let bh = secs as f64 / max as f64 * h;
            if bh > 0.0 {
                top -= bh;
                bars.push_str(&format!(
                    "<rect class={class} x='{x:.1}' y='{:.1}' width='{bw:.1}' height='{bh:.1}'><title>{} {}: {}</title></rect>",
                    top,
                    escape(date),
                    if class == "bar" { "you" } else { "AI alone" },
                    hours(secs)
                ));
            }
        }
    }
    format!(
        "<svg class=chart viewBox='0 0 {w} {}' role=img aria-label='Time per day, last {days} days'>{bars}</svg>",
        h + 26.0
    )
}

/// What the two colours in [`day_chart`] mean.
const CHART_KEY: &str = "<p class=key><span><i style='background:var(--bar)'></i>Time</span>\
    <span><i style='background:#338eda'></i>AI alone, not counted</span></p>";

/// Every 30 seconds, ask the JSON route for fresh numbers and update the
/// "today" total and the "last synced" text. The page's own address for the
/// JSON is in `data-json` on the body. Without scripts, the page falls back to
/// a meta refresh (inside <noscript>, so it never fires when this runs).
const LIVE_JS: &str = "(function(){var b=document.body;\
function hm(s){var m=Math.floor(s/60);return m>=60?Math.floor(m/60)+'h '+('0'+m%60).slice(-2)+'m':m+'m'}\
function ago(s){s=Math.max(0,s);return s<90?'just now':s<5400?Math.floor(s/60)+' min ago':s<172800?Math.floor(s/3600)+' h ago':Math.floor(s/86400)+' days ago'}\
setInterval(function(){if(b.dataset.live)return;fetch(b.dataset.json,{cache:'no-store'}).then(function(r){return r.json()}).then(function(d){\
document.getElementById('today').textContent=hm(d.today_credited_secs);\
document.getElementById('synced').textContent=d.last_sync_at?'Last synced '+ago(Date.now()/1000-d.last_sync_at)+'.':'Not synced yet.';\
}).catch(function(){})},30000)})()";

/// One page: shared style, the no-JS refresh fallback and the live script.
/// `title` and `json_url` must already be escaped.
fn live_page(title: &str, json_url: &str, body: &str) -> String {
    format!(
        "{head}<noscript><meta http-equiv=refresh content=60></noscript>\
         <body data-json='{json_url}'>{HEADER}{body}{close}<script>{LIVE_JS}</script>",
        head = brand::head(title),
        // Pages that end with the source footer have already closed <main>.
        close = if body.contains("</main>") {
            ""
        } else {
            "</main>"
        },
    )
}

fn synced_text(last_sync_at: Option<i64>) -> String {
    match last_sync_at {
        Some(t) => format!("Last synced {}.", ago(now() - t)),
        None => "Not synced yet.".to_string(),
    }
}

/// `/u/{user}/{project}` with both parts percent-encoded.
pub(crate) fn project_path(username: &str, project: &str) -> String {
    format!(
        "/u/{}/{}",
        ember_core::encode(username),
        ember_core::encode(project)
    )
}

/// The editor time line and its projects. Empty when there is none. It is a
/// separate count from the ledger time above, and the two are never added up.
fn editor_html(data: &serde_json::Value, days: i64) -> String {
    let total = data["editor_secs"].as_i64().unwrap_or(0);
    if total == 0 {
        return String::new();
    }
    let mut rows = String::new();
    for p in data["editor_projects"].as_array().into_iter().flatten() {
        rows.push_str(&format!(
            "<tr><td>{}</td><td>{}</td></tr>",
            escape(p["project"].as_str().unwrap_or("")),
            hours(p["secs"].as_i64().unwrap_or(0)),
        ));
    }
    format!(
        "<h2>Editor time</h2><p><strong>Editor time from WakaTime plugins:</strong> {} in the last {days} days. \
         Not part of the time above.</p>\
         <table><tr><th>Project</th><th>Editor time</th></tr>{rows}</table>",
        hours(total)
    )
}

fn external_html(data: &serde_json::Value, days: i64) -> String {
    // The combined total already has this time, read from Hackatime itself.
    if !data["combined"].is_null() {
        return String::new();
    }
    let h = &data["external"]["hackatime"];
    let total = h["secs"].as_i64().unwrap_or(0);
    if total == 0 {
        return String::new();
    }
    let mut rows = String::new();
    for p in h["projects"].as_array().into_iter().flatten() {
        rows.push_str(&format!(
            "<tr><td>{}</td><td>{}</td></tr>",
            escape(p["project"].as_str().unwrap_or("")),
            hours(p["secs"].as_i64().unwrap_or(0)),
        ));
    }
    format!(
        "<h2>Hackatime</h2><p><strong>From Hackatime:</strong> {} in the last {days} days, as Hackatime counts it. \
         Reported by this person's computer. Not checked by Ember. Not in any Ember total.</p>\
         <table><tr><th>Project</th><th>From Hackatime</th></tr>{rows}</table>",
        hours(total)
    )
}

async fn profile_html(
    State(s): State<AppState>,
    Path(username): Path<String>,
    Query(q): Query<ProfileQuery>,
) -> ApiResult {
    let username = username.to_lowercase();
    let days = q.days.unwrap_or(7);
    let data = profile_data(&s, &username, days)?;
    if data["suspended"] == true {
        return Ok(suspended_html(&username));
    }
    let mut rows = String::new();
    for p in data["projects"].as_array().into_iter().flatten() {
        let name = p["project"].as_str().unwrap_or("");
        // A private project has no page to link to.
        let label = if name == PRIVATE_NAME {
            escape(name)
        } else {
            format!(
                "<a href='{}'>{}</a>",
                escape(&project_path(&username, name)),
                escape(name)
            )
        };
        rows.push_str(&format!(
            "<tr><td>{label}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            hours(p["credited_secs"].as_i64().unwrap_or(0)),
            hours(p["agent_alone_secs"].as_i64().unwrap_or(0)),
            escape(&brand::short_date(p["last_active"].as_str().unwrap_or(""))),
        ));
    }
    let editor = editor_html(&data, days);
    let external = external_html(&data, days);
    let combined = crate::hackatime::profile_html(&data, days);
    let name = escape(&username);
    // The week above already has a bar for each of the last few days.
    let chart = if days > 7 {
        day_chart(&data, days.clamp(1, 60), local_now(&data)) + CHART_KEY
    } else {
        String::new()
    };
    let table = if rows.is_empty() {
        format!("<p>No time in the last {days} days.</p>")
    } else {
        format!(
            "<table><tr><th>Project</th><th>Time</th><th>AI alone</th><th>Last active</th></tr>{rows}</table>\
             <p class=muted>AI alone is not counted.</p>"
        )
    };
    let tab = |n: i64| {
        if n == days {
            format!("<b>{n} days</b>")
        } else {
            format!("<a href='?days={n}#projects'>{n} days</a>")
        }
    };
    let stats = crate::live::stats_for(&s, &username)?;
    let (week, badges, year, proved, days_building, logged) = {
        let conn = db::lock(&s.conn);
        match db::user_id(&conn, &username).map_err(internal)? {
            Some(user) => {
                let today = local_now(&data).div_euclid(86_400);
                (
                    crate::graphics::profile_week(&conn, user, now()).map_err(internal)?,
                    crate::badges::earned(&conn, user, today).map_err(internal)?,
                    crate::heatmap::profile_heatmap(&conn, user, now()).map_err(internal)?,
                    crate::project_card::verified(&conn, user).map_err(internal)?,
                    crate::live::qualifying_dates(&conn, user)
                        .map_err(internal)?
                        .len() as i64,
                    db::logged_secs(&conn, user).map_err(internal)?,
                )
            }
            None => Default::default(),
        }
    };
    let verified = data["verified_secs"].as_i64().unwrap_or(0);
    let link = ember_core::encode(&username);
    let shared = Shared {
        title: format!("{username} on Ember"),
        description: crate::share::describe(
            verified,
            stats["streak"]["current"].as_i64().unwrap_or(0),
            days_building,
        ),
        page: format!("/u/{link}"),
        image: format!("/u/{link}/fingerprint.png"),
        badge: format!("/badge/{link}.svg"),
        file: format!("ember-{username}.png"),
    };
    // A blank card is not worth passing on.
    let share = if verified + logged > 0 {
        crate::share::panel(&s.public_url, &shared)
    } else {
        String::new()
    };
    let body = format!(
        "<h1>{name}</h1>{badges}{lead}{facts}\
         {share}{week}{proved}{year}{live}\
         <h2 id=projects>Projects</h2><p class=tabs>{}{}{}</p>\
         {total}<p><a href='/recap/{link}'>Weekly recap</a></p>\
         {chart}{table}{combined}\
         {editor}{external}{JOIN}<script>{script}</script><script>{share_script}</script>{SOURCE_FOOTER}",
        tab(7),
        tab(30),
        tab(60),
        total = if rows.is_empty() {
            // The line under this already says there is no time.
            String::new()
        } else {
            format!(
                "<p><strong>{}</strong> in the last {days} days.</p>",
                hours(data["total_credited_secs"].as_i64().unwrap_or(0))
            )
        },
        lead = lead(verified, logged),
        facts = crate::live::facts(
            &stats,
            days_building,
            &synced_text(data["last_sync_at"].as_i64()),
        ),
        badges = crate::badges::html(&badges),
        proved = crate::project_card::verified_html(&username, &proved),
        live = crate::live::panel(&stats),
        script = crate::live::SCRIPT,
        share_script = crate::share::SCRIPT,
    );
    let json_url = escape(&format!("/api/users/{link}?days={days}"));
    Ok(Html(shared_page(&s, &shared, &json_url, &body)).into_response())
}

/// The big number at the top of a profile or project: verified time, or, until
/// there is some, the time logged. Always says which.
fn lead(verified: i64, logged: i64) -> String {
    let (secs, what) = match (verified, logged) {
        (1.., _) => (verified, "backed by receipts the server checked, all time."),
        (_, 1..) => (logged, "logged, all time. None of it is verified yet."),
        _ => return "<p>No time logged yet.</p>".into(),
    };
    format!(
        "<p class=today>{}</p><p class=muted>{what}</p>",
        hours(secs)
    )
}

/// For a visitor who doesn't use Ember.
const JOIN: &str =
    "<p style='margin-top:2.5rem'><a href='/'>Track your own time with Ember</a></p>";

/// A live page with the tags that make its link preview as its card.
fn shared_page(s: &AppState, shared: &Shared, json_url: &str, body: &str) -> String {
    live_page(&escape(&shared.title), json_url, body).replacen(
        "<title>",
        &format!("{}<title>", crate::share::og_tags(&s.public_url, shared)),
        1,
    )
}

pub(crate) fn project_json_for(
    s: &AppState,
    username: &str,
    project: &str,
) -> Result<serde_json::Value, (StatusCode, String)> {
    project_data(s, username, project, 7)
}

fn project_data(
    s: &AppState,
    username: &str,
    project: &str,
    days: i64,
) -> Result<serde_json::Value, (StatusCode, String)> {
    let conn = db::lock(&s.conn);
    let user = db::user_id(&conn, username)
        .map_err(internal)?
        .ok_or(err(StatusCode::NOT_FOUND, "no such user"))?;
    if db::is_suspended(&conn, user).map_err(internal)? {
        return Ok(suspended_json(username));
    }
    // A private project looks the same as one that doesn't exist.
    if db::is_private(&conn, user, project).map_err(internal)? {
        return Err(err(StatusCode::NOT_FOUND, "no such project"));
    }
    let total = db::project_total(&conn, user, project)
        .map_err(internal)?
        .ok_or(err(StatusCode::NOT_FOUND, "no such project"))?;
    let offset = db::user_offset(&conn, user).map_err(internal)?;
    let since = first_day(days, offset);
    let daily = db::project_daily(&conn, user, project, &since).map_err(internal)?;
    let today = local_date(now(), offset);
    let today_secs = daily
        .iter()
        .find(|d| d.date == today)
        .map_or(0, |d| d.credited_secs);
    // Added by Hackatime, all the time that was read. Not in the total.
    let hackatime_secs: i64 =
        crate::hackatime::by_project(&conn, user, "2020-01-01", &today, &[project.to_string()])
            .map_err(internal)?
            .iter()
            .map(|r| r.1)
            .sum();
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
        "utc_offset_minutes": offset,
        "total_credited_secs": total,
        "today_credited_secs": today_secs,
        "verified_secs": db::project_verified_secs(&conn, user, project).map_err(internal)?,
        "hackatime_secs": hackatime_secs,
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
    let username = username.to_lowercase();
    Ok(Json(project_data(&s, &username, &project, q.days.unwrap_or(7))?).into_response())
}

fn receipt_list(data: &serde_json::Value) -> String {
    let rows: String = data["receipts"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| {
            let created = ember_core::utc_date(r["created_at"].as_i64().unwrap_or(0));
            format!(
                "<tr><td><a href='{}'>{}</a></td><td>{}</td><td>{}</td><td>{}</td></tr>",
                escape(r["url"].as_str().unwrap_or("")),
                escape(&brand::short_date(&created)),
                hours(r["claimed_secs"].as_i64().unwrap_or(0)),
                hours(r["supported_secs"].as_i64().unwrap_or(0)),
                hours(r["verified_secs"].as_i64().unwrap_or(0)),
            )
        })
        .collect();
    if rows.is_empty() {
        "<p class=muted>None yet.</p>".to_string()
    } else {
        format!(
            "<table><tr><th>Submitted</th><th>Claimed</th><th>Log supports</th><th>Verified</th></tr>{rows}</table>"
        )
    }
}

async fn project_html(
    State(s): State<AppState>,
    Path((username, project)): Path<(String, String)>,
    Query(q): Query<ProfileQuery>,
) -> ApiResult {
    let username = username.to_lowercase();
    let days = q.days.unwrap_or(30);
    let data = project_data(&s, &username, &project, days)?;
    if data["suspended"] == true {
        return Ok(suspended_html(&username));
    }
    let span = {
        let conn = db::lock(&s.conn);
        match db::user_id(&conn, &username).map_err(internal)? {
            Some(user) => crate::project_card::span(&conn, user, &project).map_err(internal)?,
            None => None,
        }
    };
    let secs = |k: &str| data[k].as_i64().unwrap_or(0);
    let (verified, logged) = (secs("verified_secs"), secs("total_credited_secs"));
    let repo = match data["repo_url"].as_str() {
        Some(url) => format!(
            "<p><a href='{u}' rel=noopener>{}</a></p>",
            escape(url.trim_start_matches("https://")),
            u = escape(url)
        ),
        None => String::new(),
    };
    let user_enc = ember_core::encode(&username);
    let page = project_path(&username, &project);
    let days_on_it = span.map_or(0, |s| s.0);
    let shared = Shared {
        title: format!("{project} by {username} on Ember"),
        description: crate::share::describe(verified, 0, days_on_it),
        image: format!("{page}/card.png"),
        badge: format!("/badge{}.svg", &page[2..]),
        file: "ember-project.png".into(),
        page,
    };
    let share = if verified + logged > 0 {
        crate::share::panel(&s.public_url, &shared)
    } else {
        String::new()
    };
    let when = match span {
        Some((_, first, last)) if first < last => format!(
            "{} to {}. ",
            crate::project_card::date(first),
            crate::project_card::date(last)
        ),
        _ => String::new(),
    };
    let body = format!(
        "<h1>{name}</h1><p>by <a href='/u/{user_enc}'>{user}</a></p>{repo}{lead}\
         <div class=facts><p><b>{logged}</b> logged</p>\
         <p><b>{days_on_it}</b> {day_word}</p>\
         <p><b id=today>{today}</b> today ({zone})</p></div>\
         <p class=muted>{when}<span id=synced>{synced}</span></p>{share}\
         <h2>Last {shown} days</h2>{chart}{CHART_KEY}{hackatime}\
         <h2>Receipts</h2>{receipts}{JOIN}<script>{share_script}</script>{SOURCE_FOOTER}",
        user_enc = escape(&user_enc),
        user = escape(&username),
        name = escape(&project),
        lead = lead(verified, logged),
        logged = hours(logged),
        day_word = if days_on_it == 1 { "day" } else { "days" },
        today = hours(secs("today_credited_secs")),
        synced = synced_text(data["last_sync_at"].as_i64()),
        shown = days.clamp(1, 60),
        chart = day_chart(&data, days.clamp(1, 60), local_now(&data)),
        zone = zone_label(secs("utc_offset_minutes")),
        hackatime = match data["hackatime_secs"].as_i64().unwrap_or(0) {
            0 => String::new(),
            more => format!(
                "<p><strong>{}</strong> more from Hackatime, that Ember didn't see.</p>",
                hours(more)
            ),
        },
        receipts = receipt_list(&data),
        share_script = crate::share::SCRIPT,
    );
    let json_url = escape(&format!(
        "/api/users/{user_enc}/projects/{}?days={days}",
        ember_core::encode(&project)
    ));
    Ok(Html(shared_page(&s, &shared, &json_url, &body)).into_response())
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
    let conn = db::lock(&s.conn);
    let (user, _) = writer(&conn, token)?;
    if db::is_private(&conn, user, &project).map_err(internal)? {
        return Err(err(
            StatusCode::NOT_FOUND,
            "that project is private: make it public before linking a repo",
        ));
    }
    db::set_repo(&conn, user, &project, url).map_err(internal)?;
    Ok(Json(json!({ "project": project, "repo_url": url })).into_response())
}

// Five minutes of slack for ordinary clock drift.
const SLACK: i64 = 300;
/// For the account that came second: its log was already synced elsewhere first.
const COPIED_CHAIN_FLAG: &str = "Another account synced this same log first (it shares entries with this one): this looks copied. Held out of verified time.";
/// When neither account's syncs ever covered the shared entries (say, two
/// forged receipts), there is no owner to prefer.
const SHARED_CHAIN_FLAG: &str = "Another account presented the same log and neither account's syncs covered it: one of them is a copy. Held out of verified time.";

/// When the server first saw this receipt's log from `heads`: the earliest
/// sync whose last entry is one of the receipt's entries, with a matching
/// hash. Syncs of some other log don't count.
/// Two syncs in the same second are ordered by when they were recorded.
fn first_cover(
    conn: &rusqlite::Connection,
    user: i64,
    heads: &[db::SyncHead],
    entries: &[SegmentEntry],
) -> Option<(i64, i64)> {
    let by_seq: HashMap<i64, &SegmentEntry> = entries.iter().map(|e| (e.seq() as i64, e)).collect();
    heads
        .iter()
        .filter(|h| {
            by_seq
                .get(&(h.entries - 1))
                .is_some_and(|e| e.hash() == h.head)
        })
        .map(|h| {
            let order = db::sync_claim_order(conn, user, &h.head).ok().flatten();
            (h.at, order.unwrap_or(i64::MAX))
        })
        .min()
}

#[derive(Debug, PartialEq)]
enum Owner {
    Me,
    Them,
    Neither,
}

/// Whose log this is, by who synced it first. A tie counts as neither.
fn owner(mine: Option<(i64, i64)>, theirs: Option<(i64, i64)>) -> Owner {
    match (mine, theirs) {
        (Some(a), Some(b)) if a < b => Owner::Me,
        (Some(a), Some(b)) if b < a => Owner::Them,
        (Some(_), None) => Owner::Me,
        (None, Some(_)) => Owner::Them,
        _ => Owner::Neither,
    }
}
/// An entry only counts as witnessed if the server first saw it within this
/// long after its timestamp.
const WITNESS_WINDOW: i64 = 6 * 3_600;
/// 2020-01-01 UTC. No honest event is older than this.
const EARLIEST_TS: i64 = 1_577_836_800;
/// More seals than this in one receipt is not a real log.
const MAX_SEALS: usize = 1_000;
/// The most log entries one receipt may carry. The 16 MB body limit already
/// caps full entries at roughly this many; redacted entries are smaller, so
/// this bounds them too. Far more than any real window of work produces.
const MAX_RECEIPT_ENTRIES: usize = 100_000;

/// When the server first saw each part of a log, from a set of syncs and seals.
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
    /// Entries that count, first seen [`LATE_SYNC`] or more after their time.
    late: HashSet<u64>,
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
///   within 6 hours of its timestamp. Only a sync whose last entry is in the
///   receipt, with the same hash, covers anything: an entry count alone doesn't
///   say which log was synced. Late ones (and ones no sync covered yet)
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

    let points = || heads.iter().chain(sealed);
    // Every sync tells how long the log was by then; only one that matches
    // this log vouches for its entries.
    let counted = Witnesses::new(&points().collect::<Vec<_>>());
    let matching = |h: &&db::SyncHead| {
        by_seq
            .get(&(h.entries - 1))
            .is_some_and(|e| e.hash() == h.head)
    };
    let vouched = Witnesses::new(&points().filter(matching).collect::<Vec<_>>());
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
        if counted
            .first_seen(e.seq())
            .is_some_and(|at| ev.ts > at.saturating_add(SLACK))
        {
            a.flags.push(
                "Some entries are timestamped after the server had already received them: the clock was changed."
                    .into(),
            );
        }
        let Some(at) = vouched.first_seen(e.seq()) else {
            unsynced += 1;
            a.unwitnessed.insert(e.seq());
            continue;
        };
        if at.saturating_sub(ev.ts) > WITNESS_WINDOW {
            a.unwitnessed.insert(e.seq());
            if ember_core::base_tool(&ev.tool) == "codex" {
                codex_late += 1;
            } else {
                late += 1;
            }
        } else if at.saturating_sub(ev.ts) >= LATE_SYNC {
            a.late.insert(e.seq());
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
            "{unsynced} entries had not been synced to the server when this receipt was submitted, or no sync in the receipt covers them: they are unwitnessed and not counted as verified time."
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

/// Re-submitting a project whose window overlaps an earlier receipt is only a
/// note: overlapping time counts once (see `check_receipt`).
fn overlap_notes(project: &str, earlier: &[(String, i64, i64)]) -> Vec<String> {
    if earlier.iter().any(|(p, _, _)| p == project) {
        vec!["Overlaps an earlier submission for this project; the overlap counts once.".into()]
    } else {
        Vec::new()
    }
}

/// The note about time that an earlier receipt for another project already
/// has. That time counts once, for the earlier receipt.
fn other_project_note(overlap_secs: i64) -> Option<String> {
    (overlap_secs > 0).then(|| {
        format!(
            "{} min overlap an earlier receipt for another project: that time is already counted there, so it is not counted again here.",
            (overlap_secs + 59) / 60
        )
    })
}

/// Everything the server works out about a receipt.
struct Checked {
    review: receipt::Review,
    anchored: usize,
    sealed: usize,
    witnessed_secs: i64,
    verified_secs: i64,
    /// True when the time is held (any hold in `review.flags`).
    held: bool,
    /// Counts for the reviewer card.
    card: receipt::CardFacts,
    /// The stretches of the clock this receipt's credit covers.
    intervals: Vec<(i64, i64)>,
    /// The part of them that counts as verified, after leaving out time an
    /// earlier receipt (any project) already has.
    verified_intervals: Vec<(i64, i64)>,
    /// What a held receipt would count without its holds, before leaving out
    /// other receipts' time. Empty when it is not held.
    held_intervals: Vec<(i64, i64)>,
}

/// The most other receipts (and bytes of them) read to judge a new one. Nobody
/// honest sends this many in a day or two.
const MAX_NEARBY: usize = 200;
const MAX_NEARBY_BYTES: usize = 32 * 1024 * 1024;

/// What else is on file that bears on a new receipt.
#[derive(Default)]
struct Around {
    /// The account's other receipts from around the same time, as stored, and
    /// whether each is held.
    receipts: Vec<(String, bool)>,
    /// There were more than the server reads.
    too_many: bool,
    /// Entries (by number) approved under an account that was deleted.
    paid: HashSet<u64>,
}

impl Around {
    fn load(
        conn: &rusqlite::Connection,
        user: i64,
        r: &Receipt,
        span: Option<(i64, i64)>,
    ) -> rusqlite::Result<Around> {
        let (receipts, too_many) = match span {
            Some((first, last)) => db::receipts_between(
                conn,
                user,
                first.saturating_sub(receipt::NEARBY_SECS),
                last.saturating_add(receipt::NEARBY_SECS),
                MAX_NEARBY,
                MAX_NEARBY_BYTES,
            )?,
            None => (Vec::new(), false),
        };
        Ok(Around {
            receipts,
            too_many,
            paid: db::paid_entries(conn, &r.entries)?,
        })
    }

    /// What the account's other receipts say about `r`. `heads` are the syncs
    /// of the computer `r` came from.
    fn nearby(
        &self,
        r: &Receipt,
        user: i64,
        key: &[u8],
        heads: &[db::SyncHead],
        earlier_verified: &[db::EarlierVerified],
        now: i64,
    ) -> (receipt::Nearby, usize) {
        // Only what counts here. Another project's entries are in this receipt
        // too, as bare links, and must still be judged with it.
        let mut seen: HashSet<String> = receipt::counted_events(r)
            .into_iter()
            .map(|(hash, _)| hash)
            .collect();
        let mut nearby = receipt::Nearby {
            events: Vec::new(),
            verified: intervals::merge(
                earlier_verified
                    .iter()
                    .flat_map(|(_, v)| v.iter().copied())
                    .collect(),
            ),
            typing: Vec::new(),
            active: Vec::new(),
            ai: Vec::new(),
            art: Vec::new(),
            held_elsewhere: Vec::new(),
        };
        let others: Vec<(Receipt, bool)> = self
            .receipts
            .iter()
            .filter_map(|(text, held)| Some((serde_json::from_str(text).ok()?, *held)))
            .collect();
        for (other, held) in &others {
            // Ember looks at the keyboard and mouse of the computer the AI ran on.
            if !held && other.device == r.device {
                nearby.ai.extend(witnessed_ai(other, user, key, heads, now));
            }
        }
        for (other, held) in &others {
            if *held && receipt::other_log(r, other) {
                nearby
                    .held_elsewhere
                    .extend(receipt::credited_intervals(other));
            }
            // Which AI use excuses another computer's time isn't known here.
            let ai: &[i64] = if other.device == r.device {
                &nearby.ai
            } else {
                &[]
            };
            nearby.active.extend(receipt::doubted(other, ai));
            nearby.typing.extend(receipt::typing_only(other));
            nearby.art.extend(receipt::art_time(other));
            for (hash, event) in receipt::counted_events(other) {
                if seen.insert(hash) {
                    nearby.events.push(event);
                }
            }
        }
        let hidden = hidden_own(r, &others);
        (nearby, hidden)
    }
}

/// How many entries `r` hides as another project's that the account's other
/// receipts show to be its own. Ember never leaves those out, so the receipt was
/// changed by hand, for example to take out what a check would have caught.
fn hidden_own(r: &Receipt, others: &[(Receipt, bool)]) -> usize {
    let own: HashSet<&str> = others
        .iter()
        .filter(|(other, _)| other.project == r.project)
        .flat_map(|(other, _)| receipt::shown_own(other))
        .filter(|(_, e)| (r.from..=r.to).contains(&e.ts))
        .map(|(hash, _)| hash)
        .collect();
    r.entries
        .iter()
        .filter(|e| e.event().is_none() && own.contains(e.hash()))
        .count()
}

/// The note when more than this much credit, and over half of it, reached the
/// server [`LATE_SYNC`] or more after it happened.
const LATE_NOTE_SECS: i64 = 30 * 60;
/// Ember syncs every few minutes while you work.
const LATE_SYNC: i64 = 3_600;

/// A log first seen hours after the work can be honest or made up in one go, and
/// only the person can say which.
fn late_note(witnessed: &Receipt, late: &HashSet<u64>, secs: i64) -> Option<String> {
    let mut on_time = witnessed.clone();
    hide(&mut on_time, late);
    let came_late = secs - receipt::recompute(&on_time).credited;
    (came_late > LATE_NOTE_SECS && came_late > secs / 2).then(|| {
        format!(
            "{} min of {} reached the server over an hour after they happened, so it did not see that work as it went on. That happens offline, before signing in, and with tools whose logs Ember reads later. Reviewers can ask which.",
            came_late / 60,
            secs / 60
        )
    })
}

/// Take entries out of a receipt, keeping their links. A move carries no time of
/// its own: the entries it moves are checked one by one. Dropping it would give
/// their time back to the project it left.
fn hide(r: &mut Receipt, seqs: &HashSet<u64>) {
    for e in &mut r.entries {
        if let SegmentEntry::Full(full) = e {
            if seqs.contains(&full.seq) && !full.event.kind.is_move() {
                *e = SegmentEntry::redact_bare(full);
            }
        }
    }
}

/// When `other` shows an AI tool in use, by entries the server saw at the time
/// in a log that checks out. Anything less could be made up afterwards to excuse
/// another receipt.
fn witnessed_ai(
    other: &Receipt,
    user: i64,
    key: &[u8],
    heads: &[db::SyncHead],
    now: i64,
) -> Vec<i64> {
    let (valid, _) = check_seals(key, user, &other.seals);
    let anchors = anchor_flags(&other.entries, heads, &valid, now);
    if !anchors.flags.is_empty() || ember_core::verify_segment(&other.entries).is_err() {
        return Vec::new();
    }
    receipt::ai_times(other)
        .filter(|(seq, _)| !anchors.unwitnessed.contains(seq))
        .map(|(_, ts)| ts)
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn check_receipt(
    r: &Receipt,
    user: i64,
    key: &[u8],
    heads: &[db::SyncHead],
    earlier: &[(String, i64, i64)],
    earlier_verified: &[db::EarlierVerified],
    around: &Around,
    now: i64,
) -> Checked {
    let (nearby, hidden) = around.nearby(r, user, key, heads, earlier_verified, now);
    let mut review = receipt::review_beside(r, &nearby.ai);
    let (valid, mut seal_flags) = check_seals(key, user, &r.seals);
    let mut anchors = anchor_flags(&r.entries, heads, &valid, now);
    let overlap_notes = overlap_notes(&r.project, earlier);

    review.flags.extend(receipt::nearby_holds(r, &nearby));
    if hidden > 0 {
        review.flags.push(format!(
            "{hidden} entries of this project are hidden here, though another receipt shows them: the receipt was changed after it was made."
        ));
    }
    if around.too_many {
        review.flags.push(receipt::TOO_MANY_HOLD.into());
    }
    let paid = around.paid.len();
    if paid > 0 {
        anchors.notes.push(format!(
            "{paid} entries were in a receipt approved under an account that has since been deleted: they are not counted again."
        ));
        anchors.unwitnessed.extend(&around.paid);
    }
    review.flags.extend(anchors.flags);
    review.flags.append(&mut seal_flags);
    // `review.flags` holds the holds and `review.notes` the notes. For a new
    // submission the time is held exactly when `review.flags` is not empty (a
    // broken chain always adds one). Later holds (a copied chain, or
    // `db::flag_submission`) also write to `flags` and zero the time.
    let clean = review.chain_ok && review.flags.is_empty();
    review.notes.extend(anchors.notes);
    review.notes.extend(overlap_notes);

    // Time is counted once across all of an account's receipts and projects.
    // Earlier receipts keep the minutes they already have; this one gets the rest.
    let intervals = receipt::credited_intervals(r);
    let merged = |keep: &dyn Fn(&str) -> bool| {
        let all = earlier_verified
            .iter()
            .filter(|(p, _)| keep(p))
            .flat_map(|(_, v)| v.iter().copied())
            .collect();
        intervals::merge(all)
    };
    let before_all = merged(&|_| true);
    let before_other = merged(&|p| p != r.project);
    review.notes.extend(other_project_note(intervals::overlap(
        &intervals,
        &before_other,
    )));
    if anchors.matched == 0 && valid.is_empty() {
        review
            .notes
            .push("Nothing in this receipt was seen by the server before it was submitted.".into());
    }

    // Verified time comes only from witnessed entries: take the others out of
    // the log (keeping their links) and run the credit rules again.
    let mut witnessed = r.clone();
    hide(&mut witnessed, &anchors.unwitnessed);
    let witnessed_secs = receipt::recompute(&witnessed).credited;
    review
        .notes
        .extend(late_note(&witnessed, &anchors.late, witnessed_secs));
    let seen = receipt::credited_intervals(&witnessed);
    let (verified_intervals, held_intervals) = if clean {
        let fresh = intervals::subtract(&seen, &before_all);
        let cap = r.claimed_secs.min(review.recomputed_secs);
        (intervals::trim_to(&fresh, cap), Vec::new())
    } else {
        (Vec::new(), seen)
    };
    Checked {
        review,
        anchored: anchors.matched,
        sealed: valid.len(),
        witnessed_secs,
        verified_secs: intervals::total(&verified_intervals),
        held: !clean,
        card: receipt::card_facts(r),
        intervals,
        verified_intervals,
        held_intervals,
    }
}

async fn submit(
    State(s): State<AppState>,
    headers: HeaderMap,
    Json(r): Json<Receipt>,
) -> ApiResult {
    let token = bearer(&headers).ok_or(err(StatusCode::UNAUTHORIZED, "missing token"))?;
    if !(receipt::MIN_VERSION..=receipt::VERSION).contains(&r.version) {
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
    // A guard well above any honest receipt: it bounds the work one request can
    // ask for (re-running the credit rules, and the public JSON this receipt is
    // later served as) so a single huge upload can't tie the server up.
    if r.entries.len() > MAX_RECEIPT_ENTRIES {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "too many log entries in one receipt: make a receipt for a shorter window",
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
    if r.timelapse.as_ref().is_some_and(|t| !t.is_plausible()) {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "the receipt's timelapse summary doesn't add up",
        ));
    }
    let span = r.event_span();
    let receipt_text = serde_json::to_string(&r).map_err(internal)?;
    let (user, username, heads, earlier, earlier_verified, around) = {
        let conn = db::lock(&s.conn);
        let (user, username) = writer(&conn, token)?;
        // Same rule as sync: the server only vouches for time it could have
        // seen arrive, so a window can't start before the account existed
        // (less one day of slack).
        let created = db::user_created_at(&conn, user).map_err(internal)?;
        if r.from < created - 86_400 {
            let most = (now() - created) / 3_600 + 24;
            return Err(err(
                StatusCode::BAD_REQUEST,
                format!("the receipt's window starts more than a day before this account existed. The longest one you can send now is `--hours {most}`"),
            ));
        }
        let device = device_name(Some(&r.device))?;
        s.charge_storage(user, receipt_text.len())?;
        let heads = db::sync_heads_for(&conn, user, &device).map_err(internal)?;
        let earlier = match span {
            Some((first, last)) => db::overlapping(&conn, user, first, last).map_err(internal)?,
            None => Vec::new(),
        };
        let earlier_verified = db::verified_intervals(&conn, user).map_err(internal)?;
        let around = Around::load(&conn, user, &r, span).map_err(internal)?;
        (user, username, heads, earlier, earlier_verified, around)
    };
    // The server never trusts the client's own review: it re-runs it, without
    // holding the database, so a big receipt can't stall everyone else.
    let r = Arc::new(r);
    // Blue-team analysis: scores each hour and compares against earlier
    // submissions. Hints for a reviewer; it never changes credit.
    let prior_rows = crate::blue::recent_receipts(&s)?;
    let analysis = crate::blue::analyze_blocking(Arc::clone(&r), prior_rows, user, now()).await?;
    let my_heads = heads.clone();
    let seen_verified = earlier_verified.clone();
    let (rr, key, at) = (Arc::clone(&r), Arc::clone(&s.seal_key), now());
    let checked = tokio::task::spawn_blocking(move || {
        check_receipt(
            &rr,
            user,
            &key,
            &heads,
            &earlier,
            &earlier_verified,
            &around,
            at,
        )
    })
    .await
    .map_err(internal)?;
    let id = random_hex(16)?;
    let conn = db::lock(&s.conn);
    // Another receipt from this account may have been saved while this one was
    // checked without the lock. Its verified time would then be counted twice,
    // so check again against what is saved now. The lock is held from here to
    // the save, so nothing else can slip in.
    let now_verified = db::verified_intervals(&conn, user).map_err(internal)?;
    let checked = if now_verified == seen_verified {
        checked
    } else {
        let earlier = match span {
            Some((first, last)) => db::overlapping(&conn, user, first, last).map_err(internal)?,
            None => Vec::new(),
        };
        let around = Around::load(&conn, user, &r, span).map_err(internal)?;
        check_receipt(
            &r,
            user,
            &s.seal_key,
            &my_heads,
            &earlier,
            &now_verified,
            &around,
            at,
        )
    };
    let Checked {
        mut review,
        anchored,
        sealed,
        witnessed_secs,
        mut verified_secs,
        mut held,
        card,
        intervals,
        mut verified_intervals,
        held_intervals,
    } = checked;
    // One chain, one account. If another account already presented any entry
    // of this chain (in a receipt or as a synced head), one of them is a copy.
    // The account whose sync first covered the log owns it: only the other one
    // is flagged and zeroed. Copying someone's public receipt can't hurt them.
    // With no synced owner (two forgeries), both are flagged.
    let hashes: Vec<String> = r.entries.iter().map(|e| e.hash().to_string()).collect();
    let clashes = db::claim_conflicts(&conn, user, &hashes).map_err(internal)?;
    let mine = first_cover(&conn, user, &my_heads, &r.entries);
    let mut others: Vec<i64> = clashes.iter().map(|c| c.0).collect();
    others.dedup();
    for other in others {
        let heads = db::sync_heads(&conn, other).map_err(internal)?;
        let who = owner(mine, first_cover(&conn, other, &heads, &r.entries));
        let flag = if who == Owner::Neither {
            SHARED_CHAIN_FLAG
        } else {
            COPIED_CHAIN_FLAG
        };
        if who != Owner::Me {
            if !review.flags.iter().any(|f| f == flag) {
                review.flags.push(flag.into());
            }
            verified_secs = 0;
            held = true;
            // A copied chain verifies nothing, so it holds no time either.
            verified_intervals.clear();
        }
        if who != Owner::Them {
            for (_, submission) in clashes
                .iter()
                .filter(|(u, sub)| *u == other && !sub.is_empty())
            {
                db::flag_submission(&conn, submission, flag).map_err(internal)?;
            }
        }
    }
    // Time can't be submitted for one project and then again, moved, for
    // another. `ember move` refuses to; this catches a client that doesn't.
    let sources: Vec<String> = receipt::moves(&r)
        .into_iter()
        .filter_map(|m| m.from)
        .collect();
    if !sources.is_empty() {
        let before =
            db::submitted_elsewhere(&conn, user, &r.project, &sources).map_err(internal)?;
        let again = intervals::overlap(&receipt::moved_in_intervals(&r), &before);
        if again > 0 {
            review.flags.push(format!(
                "{} min of the time moved here from another project was already submitted on an earlier receipt.",
                (again + 59) / 60
            ));
            verified_secs = 0;
            held = true;
            verified_intervals.clear();
        }
    }
    db::record_claims(&conn, user, &id, &hashes).map_err(internal)?;
    let review_json = json!({
        "review": review,
        "held": held,
        "anchored_heads": anchored,
        "sealed": sealed,
        "witnessed_secs": witnessed_secs,
        "card": card,
        "analysis": analysis,
    });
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
        intervals: Some(&intervals),
        verified_intervals: Some(&verified_intervals),
    };
    db::save_submission(&conn, &new, now()).map_err(internal)?;
    if held {
        crate::release::remember(&conn, &id, &held_intervals).map_err(internal)?;
    }
    crate::blue::audit_submission(&conn, &id, &analysis, r.claimed_secs, verified_secs);
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "id": id,
            "url": format!("/s/{id}"),
            "username": username,
            "review": review,
            "held": held,
            "anchored_heads": anchored,
            "sealed": sealed,
            "witnessed_secs": witnessed_secs,
            "verified_secs": verified_secs,
        })),
    )
        .into_response())
}

pub(crate) fn load_submission(
    s: &AppState,
    id: &str,
) -> Result<db::Submission, (StatusCode, String)> {
    if id.len() != 32 || !id.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(err(StatusCode::NOT_FOUND, "no such submission"));
    }
    let conn = db::lock(&s.conn);
    db::submission(&conn, id)
        .map_err(internal)?
        .ok_or(err(StatusCode::NOT_FOUND, "no such submission"))
}

fn owner_suspended(s: &AppState, sub: &db::Submission) -> Result<bool, (StatusCode, String)> {
    db::is_suspended(&db::lock(&s.conn), sub.user).map_err(internal)
}

/// Hackatime time for a receipt's project and window that Ember didn't see.
fn hackatime_on_receipt(
    conn: &rusqlite::Connection,
    id: &str,
    sub: &db::Submission,
) -> Result<i64, (StatusCode, String)> {
    let window = (sub.win_from, sub.win_to);
    crate::hackatime::on_receipt(conn, id, sub.user, &sub.project, window).map_err(internal)
}

async fn submission_json(State(s): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let sub = load_submission(&s, &id)?;
    if owner_suspended(&s, &sub)? {
        let mut body = suspended_json(&sub.username);
        body["id"] = json!(id);
        return Ok(Json(body).into_response());
    }
    let mut receipt: Receipt = serde_json::from_str(&sub.receipt).map_err(internal)?;
    // A computer's id never goes on a public page or API.
    receipt.device = Default::default();
    let review: serde_json::Value = serde_json::from_str(&sub.review).map_err(internal)?;
    let justification = {
        let conn = db::lock(&s.conn);
        crate::card::load(&conn, &id)
            .map_err(internal)?
            .and_then(|l| crate::card::paste_text(&l.input(&s.public_url)))
    };
    let (private, private_source, hackatime_secs) = {
        let conn = db::lock(&s.conn);
        let mut private_source = false;
        for from in receipt::other_projects(&receipt) {
            private_source |= db::is_private(&conn, sub.user, from).map_err(internal)?;
        }
        let private = db::is_private(&conn, sub.user, &sub.project).map_err(internal)?;
        let hackatime_secs = hackatime_on_receipt(&conn, &id, &sub)?;
        (private, private_source, hackatime_secs)
    };
    // A private project's name, commit subjects and raw events (which carry the
    // name) stay off the public JSON, like the HTML page. The review still shows.
    let (project, receipt_json) = if private {
        (PRIVATE_NAME.to_string(), serde_json::Value::Null)
    } else if private_source {
        // Its raw events name a private project that time was moved from.
        (sub.project.clone(), serde_json::Value::Null)
    } else {
        (sub.project.clone(), json!(receipt))
    };
    Ok(Json(json!({
        "id": id,
        "username": sub.username,
        "project": project,
        "private": private,
        "created_at": sub.created_at,
        "review": review["review"],
        "held": db::review_held(&review),
        "verified_secs": sub.verified_secs,
        "witnessed_secs": review["witnessed_secs"],
        // Counted by Hackatime, not by this receipt, and in none of its hours.
        "hackatime_secs": hackatime_secs,
        "card": crate::card::public_card(&review, private),
        "justification": justification,
        "anchored_heads": review["anchored_heads"],
        "sealed": review["sealed"],
        "tools": tools_json(&receipt),
        "receipt": receipt_json,
    }))
    .into_response())
}

/// Credited seconds per tool, and whether the server knows the tool's name.
fn tools_json(receipt: &Receipt) -> serde_json::Value {
    receipt::tool_secs(receipt)
        .into_iter()
        .map(|(tool, secs)| {
            json!({ "tool": tool, "secs": secs, "known": ember_core::is_known_tool(&tool) })
        })
        .collect()
}

/// Most tools shown on a receipt page, and the longest name shown in full.
const MAX_TOOL_ROWS: usize = 20;
const MAX_TOOL_NAME: usize = 40;

/// A small table of credited time per tool. Tool names come from the client,
/// so they are escaped, cut short, and any the server doesn't know is called out.
/// `checked`: what the log supported when the receipt was submitted. The table
/// is worked out now, so after the counting rules change it can add up to
/// something else, and the page says why.
fn tools_html(receipt: &Receipt, checked: Option<i64>) -> String {
    let rows = receipt::tool_secs(receipt);
    if rows.is_empty() {
        return String::new();
    }
    let mut body: String = rows
        .iter()
        .take(MAX_TOOL_ROWS)
        .map(|(tool, secs)| {
            let shown: String = tool.chars().take(MAX_TOOL_NAME).collect();
            let cut = if shown.len() < tool.len() { "…" } else { "" };
            let note = if ember_core::is_known_tool(tool) {
                ""
            } else {
                " <span class=flags>unknown tool, reported by the client</span>"
            };
            format!(
                "<tr><td><code>{}{cut}</code>{note}</td><td>{}</td></tr>",
                escape(&shown),
                hours(*secs)
            )
        })
        .collect();
    if rows.len() > MAX_TOOL_ROWS {
        body.push_str(&format!(
            "<tr><td colspan=2>and {} more</td></tr>",
            rows.len() - MAX_TOOL_ROWS
        ));
    }
    let total: i64 = rows.iter().map(|(_, secs)| secs).sum();
    let changed = if checked.is_some_and(|c| c != total) {
        " The counting rules have changed since this receipt was checked, so this \
         table does not add up to the number checked then, which still stands."
    } else {
        ""
    };
    format!(
        "<h2>Credited time by tool</h2>\
         <p class=muted>Tool names come from the submitter's computer.{changed}</p>\
         <table><tr><th>Tool</th><th>Credited</th></tr>{body}</table>"
    )
}

/// The Kindle summary, when the submitter added one. Every value is a number or
/// checked hex, and none of it changes the hours.
fn timelapse_html(receipt: &Receipt) -> String {
    let Some(t) = receipt.timelapse.as_ref().filter(|t| t.is_plausible()) else {
        return String::new();
    };
    let frozen = if t.looks_frozen {
        "<p class=flags>Most pictures were the same as the one before: the screen may have been frozen or looped.</p>"
    } else {
        ""
    };
    format!(
        "<h2>Kindle timelapse (reported by the submitter, not checked)</h2>\
         <p class=muted>Only this summary was sent with the receipt, no pictures. Ask the submitter for the video, or a link to it, if you want to see it.</p>\
         <dl><dt>From</dt><dd>{from}</dd><dt>To</dt><dd>{to}</dd><dt>Pictures</dt><dd>{frames} ({cams} with camera)</dd>\
         <dt>Active time</dt><dd>{active}</dd><dt>Pauses</dt><dd>{pauses}</dd><dt>Repeated pictures</dt><dd>{repeated}</dd>\
         <dt>Head hash</dt><dd><code>{head}</code></dd></dl>{frozen}",
        from = ember_core::utc_minute(t.from),
        to = ember_core::utc_minute(t.to),
        frames = t.frames,
        cams = t.camera_frames,
        active = hours(t.active_secs),
        pauses = t.pauses,
        repeated = t.repeated,
        head = escape(&t.head),
    )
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

/// The texts in one list of a stored review (`flags` or `notes`).
pub(crate) fn review_list<'a>(review: &'a serde_json::Value, key: &str) -> Vec<&'a str> {
    review[key]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| f.as_str())
        .collect()
}

/// The receipt page's held and notes block, from a stored review's inner
/// `review` object. Labels and facts only.
pub(crate) fn holds_and_notes_html(r: &serde_json::Value) -> String {
    let holds = review_list(r, "flags");
    let notes = review_list(r, "notes");
    let list = |items: &[&str]| -> String {
        items
            .iter()
            .map(|f| format!("<li>{}</li>", escape(f)))
            .collect()
    };
    let mut out = String::new();
    if !holds.is_empty() {
        out += &format!(
            "<p><strong>Held</strong></p><ul class=flags>{}</ul>",
            list(&holds)
        );
    }
    match (holds.is_empty(), notes.is_empty()) {
        (true, true) => out += "<p class=ok>No holds. No notes.</p>",
        (true, false) => out += "<p class=ok>No holds.</p>",
        _ => {}
    }
    if !notes.is_empty() {
        // The many-hours note comes first and stands out: it is a note, not a
        // hold, but the reviewer should not miss it.
        let items: String = notes
            .iter()
            .map(|f| {
                if f.starts_with(receipt::MANY_HOURS_NOTE) {
                    format!("<li><strong>{}</strong></li>", escape(f))
                } else {
                    format!("<li>{}</li>", escape(f))
                }
            })
            .collect();
        out += &format!("<p><strong>Notes</strong></p><ul>{items}</ul>");
    }
    out
}

/// What a receipt says was done: time by tool, the timelapse summary and the
/// commits. A private project's commits are counted, not shown.
pub(crate) fn work_html(
    receipt: &Receipt,
    private: bool,
    repo: Option<&str>,
    checked: Option<i64>,
) -> String {
    let commits: String = receipt
        .commits
        .iter()
        .filter(|_| !private)
        .map(|c| {
            format!(
                "<li>{} {}</li>",
                commit_hash(repo, &c.hash),
                escape(&c.subject)
            )
        })
        .collect();
    let commits = if private && !receipt.commits.is_empty() {
        format!(
            "<p>{} hidden: this is a private project.</p>",
            receipt.commits.len()
        )
    } else if commits.is_empty() {
        "<p>None in this window.</p>".to_string()
    } else {
        format!("<ul>{commits}</ul>")
    };
    format!(
        "{}{}<h2>Commits</h2>\
         <p class=muted>Reported by the submitter, not checked: the server can't see the repository.</p>{commits}",
        tools_html(receipt, checked),
        timelapse_html(receipt)
    )
}

async fn submission_html(State(s): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let sub = load_submission(&s, &id)?;
    if owner_suspended(&s, &sub)? {
        return Ok(suspended_html(&sub.username));
    }
    let review: serde_json::Value = serde_json::from_str(&sub.review).map_err(internal)?;
    let receipt: Receipt = serde_json::from_str(&sub.receipt).map_err(internal)?;
    // A private project's name, page and repo stay off the receipt page.
    let (private, repo) = {
        let conn = db::lock(&s.conn);
        let private = db::is_private(&conn, sub.user, &sub.project).map_err(internal)?;
        let repo = if private {
            None
        } else {
            db::repo_for(&conn, sub.user, &sub.project).map_err(internal)?
        };
        (private, repo)
    };
    // When in the day the work happened (grey, with no name, if private).
    let (strip, hackatime) = {
        let conn = db::lock(&s.conn);
        let strip = crate::graphics::receipt_strip(&conn, sub.user, &sub.project, receipt.to)
            .map_err(internal)?;
        let secs = hackatime_on_receipt(&conn, &id, &sub)?;
        (strip, crate::hackatime::receipt_html(secs))
    };
    let heading = if private {
        escape(PRIVATE_NAME)
    } else {
        format!(
            "<a href='{}'>{}</a>",
            escape(&project_path(&sub.username, &sub.project)),
            escape(&sub.project)
        )
    };
    let card = crate::card::card_html(&crate::card::Input {
        id: &id,
        project: &sub.project,
        private,
        from: sub.win_from,
        to: sub.win_to,
        stored: &review,
        verified_secs: sub.verified_secs,
        repo: repo.as_deref(),
        public_url: &s.public_url,
    });
    let claimed = review["review"]["claimed_secs"].as_i64().unwrap_or(0);
    let page = format!(
        "{head}<style>.flags li,span.flags{{color:#a40}}.ok{{color:#070}}\
         @media(prefers-color-scheme:dark){{.flags li,span.flags{{color:#fb6}}.ok{{color:#6d6}}}}</style>\
         {HEADER}<h1>{heading}</h1><p>by <a href='/u/{user_enc}'>{user}</a>, {from} to {to} (UTC)</p>\
         <p class=today>{verified}</p><p class=muted>{state} The server re-ran the credit rules on this log.</p>\
         {strip}{card}\
         {hackatime}{work}{SOURCE_FOOTER}",
        verified = hours(sub.verified_secs),
        state = if db::review_held(&review) {
            format!("verified of {} claimed. Held.", hours(claimed))
        } else {
            format!("verified of {} claimed.", hours(claimed))
        },
        from = brand::short_date(&ember_core::utc_date(sub.win_from)),
        to = brand::short_date(&ember_core::utc_date(sub.win_to)),
        head = brand::head("Ember receipt"),
        work = work_html(
            &receipt,
            private,
            repo.as_deref(),
            review["review"]["recomputed_secs"].as_i64(),
        ),
        strip = strip,
        user_enc = escape(&ember_core::encode(&sub.username)),
        user = escape(&sub.username),
    );
    Ok(Html(page).into_response())
}

pub(crate) fn random_hex(bytes: usize) -> Result<String, (StatusCode, String)> {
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

#[derive(Deserialize)]
struct LoginQuery {
    /// The code `ember login --browser` shows, when the sign-in is for a terminal.
    device: Option<String>,
    /// Set on the redirect from another address of this server.
    moved: Option<String>,
    /// `programs` when the sign-in is for `/programs`, not for a token.
    #[serde(rename = "for")]
    purpose: Option<String>,
}

/// Where to send a sign-in that started on another address of this server (an
/// old domain, say). Hack Club returns to the public address, which never sees a
/// cookie set elsewhere. `moved` stops a loop behind a proxy that rewrites Host.
fn sign_in_elsewhere(s: &AppState, headers: &HeaderMap, q: &LoginQuery) -> Option<String> {
    s.hackclub.as_ref()?;
    let host = headers.get(header::HOST)?.to_str().ok()?;
    let (_, public_host) = s.public_url.split_once("://")?;
    if q.moved.is_some() || host.eq_ignore_ascii_case(public_host) {
        return None;
    }
    let mut to = format!("{}/auth/login?moved=1", s.public_url);
    if let Some(code) = &q.device {
        to = format!("{to}&device={}", ember_core::encode(code));
    }
    if let Some(purpose) = &q.purpose {
        to = format!("{to}&for={}", ember_core::encode(purpose));
    }
    Some(to)
}

const DEVICE_COOKIE: &str = "ember_device";

pub(crate) fn cookie_flags(s: &AppState) -> &'static str {
    if s.public_url.starts_with("https://") {
        "; Secure"
    } else {
        ""
    }
}

/// Send the browser to Hack Club to sign in. For a terminal sign-in
/// (`?device=CODE`) it first asks the person to check the code, so a link
/// someone else made can't sign you in to their terminal without you looking.
async fn login(
    State(s): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<LoginQuery>,
) -> ApiResult {
    if let Some(to) = sign_in_elsewhere(&s, &headers, &q) {
        return Ok((StatusCode::FOUND, [(header::LOCATION, to)]).into_response());
    }
    let Some(code) = q.device.as_deref() else {
        let prefix = match q.purpose.as_deref() {
            Some("programs") => crate::program_requests::STATE_PREFIX,
            _ => "",
        };
        return begin_signin(&s, None, prefix);
    };
    if !s.devices.is_waiting(code, now()) {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "This terminal sign-in expired. Run `ember login --browser` again.",
        ));
    }
    let nonce = random_hex(16)?;
    let html = format!(
        "{head}<style>.code{{font:700 2rem ui-monospace,SFMono-Regular,Menlo,monospace;letter-spacing:.1em;margin:1rem 0}}</style>\
         {HEADER}<h1>Sign in from your terminal</h1>\
         <p>Check that your terminal shows this code:</p>\
         <p class=code>{code}</p>\
         <p>If it does, continue. If you didn't just run <code>ember login --browser</code>, \
         or the code is different, close this tab.</p>\
         <form method=post action='/auth/login/device'>\
         <input type=hidden name=code value='{code}'>\
         <input type=hidden name=nonce value='{nonce}'>\
         <button>Continue with Hack Club</button></form>{SOURCE_FOOTER}",
        code = escape(code),
        nonce = nonce,
        head = brand::head("Sign in to your terminal"),
    );
    let cookie = format!(
        "{DEVICE_COOKIE}={nonce}; Path=/auth; Max-Age=600; HttpOnly; SameSite=Strict{}",
        cookie_flags(&s)
    );
    Ok((
        [
            (header::CACHE_CONTROL, "no-store".to_string()),
            (header::SET_COOKIE, cookie),
        ],
        Html(html),
    )
        .into_response())
}

#[derive(Deserialize)]
struct DeviceConfirm {
    code: String,
    nonce: String,
}

/// The confirm page's button. The cookie and the hidden field must match, and
/// the cookie is `SameSite=Strict`, so another site can't submit this for you.
async fn login_device(
    State(s): State<AppState>,
    headers: HeaderMap,
    axum::Form(f): axum::Form<DeviceConfirm>,
) -> ApiResult {
    if f.nonce.is_empty() || cookie(&headers, DEVICE_COOKIE) != Some(f.nonce.as_str()) {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "Open the sign-in link from your terminal again.",
        ));
    }
    Ok(move_on_by_page(begin_signin(&s, Some(&f.code), "")?))
}

/// Turn a redirect into a page that goes there by itself. Our `form-action
/// 'self'` also covers where a form's redirects lead, so Chrome and Edge
/// silently blocked a redirect from the confirm button to Hack Club. A page
/// that moves on is a new navigation, however many hosts Hack Club uses.
fn move_on_by_page(mut res: Response) -> Response {
    let Some(to) = res.headers_mut().remove(header::LOCATION) else {
        return res;
    };
    let to = escape(to.to_str().unwrap_or_default());
    let html = format!(
        "{head}<meta http-equiv=refresh content=\"0;url={to}\">{HEADER}<h1>Going to Hack Club</h1>\
         <p><a href=\"{to}\">Continue</a> if nothing happens.</p>{SOURCE_FOOTER}",
        head = brand::head("Going to Hack Club"),
    );
    *res.status_mut() = StatusCode::OK;
    let headers = res.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    *res.body_mut() = axum::body::Body::from(html);
    res
}

/// `prefix` marks what the sign-in is for. It is part of the state, which only
/// this server makes and takes once, so nobody can add or drop it.
fn begin_signin(s: &AppState, device: Option<&str>, prefix: &str) -> ApiResult {
    let hc = s.hackclub.as_ref().ok_or_else(not_set_up)?;
    let state = format!("{prefix}{}", random_hex(16)?);
    s.states.add(state.clone(), now());
    if let Some(code) = device {
        if !s.devices.bind(&state, code, now()) {
            return Err(err(
                StatusCode::BAD_REQUEST,
                "This terminal sign-in expired. Run `ember login --browser` again.",
            ));
        }
    }
    let secure = cookie_flags(s);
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

pub(crate) fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v)
}

/// `base`, else `base-2` to `base-99`, else `base` with random letters. Many
/// people share a first name, and everyone whose name isn't in Latin letters
/// is "hacker", so the numbers can run out in a big program.
fn free_username(conn: &rusqlite::Connection, base: &str) -> Result<String, (StatusCode, String)> {
    let free = |u: &str| db::user_id(conn, u).map(|id| id.is_none());
    for n in 1..100 {
        let name = match n {
            1 => base.to_string(),
            _ => format!("{base}-{n}"),
        };
        if free(&name).map_err(internal)? {
            return Ok(name);
        }
    }
    for _ in 0..10 {
        let name = format!("{base}-{}", random_hex(3)?);
        if free(&name).map_err(internal)? {
            return Ok(name);
        }
    }
    Err(internal("no free username"))
}

/// The sign-in is over: forget its state.
pub(crate) fn clear_state_cookie() -> String {
    format!("{STATE_COOKIE}=; Path=/auth; Max-Age=0")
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
    if state.starts_with(crate::program_requests::STATE_PREFIX) {
        return Ok(crate::program_requests::signed_in(&s, &identity));
    }

    let token = random_hex(32)?;
    let conn = db::lock(&s.conn);
    let (username, is_new) = match db::user_for_hc(&conn, &identity.id).map_err(internal)? {
        Some((user, username)) => {
            db::set_token(&conn, user, &token).map_err(internal)?;
            db::set_slack_id(&conn, user, identity.slack_id.as_deref()).map_err(internal)?;
            (username, false)
        }
        None => {
            let base = auth::base_username(&identity);
            let username = free_username(&conn, &base)?;
            let slack = identity.slack_id.as_deref();
            db::create_hc_user(&conn, &username, &identity.id, slack, &token, now())
                .map_err(internal)?;
            (username, true)
        }
    };
    drop(conn);

    if s.devices.complete(&state, &token, now()) {
        let name = escape(&username);
        let head = brand::head("Signed in to Ember");
        let page = format!(
            "{head}{HEADER}<h1>Signed in as {name}</h1>\
             <p>Go back to your terminal. You can close this tab.</p>\
             <p>This is a new token: any older one stops working.</p>{SOURCE_FOOTER}"
        );
        return Ok((
            [
                (header::CACHE_CONTROL, "no-store".to_string()),
                (header::SET_COOKIE, clear_state_cookie()),
            ],
            Html(page),
        )
            .into_response());
    }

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
    let head = brand::head("Signed in to Ember");
    let page = format!(
        "{head}{HEADER}<h1>You're in</h1><p>{intro}</p>\
         <p>Run this once on each computer you code on. Keep the token private: it's your password for syncing.</p>\
         <pre>{command}</pre>\
         <p>No <code>ember</code> command yet? <a href='https://github.com/ims-asb/ember#install'>Install it</a> first, \
         then run <code>ember setup all --write</code>.</p>\
         <p>Your public profile: <a href='/u/{name}'>/u/{name}</a></p>{SOURCE_FOOTER}"
    );
    Ok((
        [
            (header::CACHE_CONTROL, "no-store".to_string()),
            (header::SET_COOKIE, clear_state_cookie()),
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

    /// Sign-up from `peer`, with an optional `X-Forwarded-For`.
    async fn signup_from(app: &Router, peer: &str, xff: Option<&str>, name: &str) -> StatusCode {
        let mut req = Request::builder()
            .method("POST")
            .uri("/api/signup")
            .header("content-type", "application/json");
        if let Some(x) = xff {
            req = req.header("x-forwarded-for", x);
        }
        let mut req = req
            .body(Body::from(json!({"username": name}).to_string()))
            .unwrap();
        let addr = std::net::SocketAddr::new(peer.parse().unwrap(), 4000);
        req.extensions_mut().insert(ConnectInfo(addr));
        app.clone().oneshot(req).await.unwrap().status()
    }

    fn app_trusting(list: Option<&str>) -> Router {
        let how = crate::proxy::ClientAddr::from_settings(false, list).unwrap();
        router(AppState::new(db::open(":memory:").unwrap(), true).with_client_addr(how))
    }

    #[tokio::test]
    async fn visitors_behind_one_proxy_get_separate_limits() {
        let app = app_trusting(Some("10.0.0.1"));
        // Visitor A uses up the 10 sign-ups per minute, then is held.
        for i in 0..10 {
            let s = signup_from(&app, "10.0.0.1", Some("198.51.100.1"), &format!("a{i}")).await;
            assert_eq!(s, StatusCode::CREATED);
        }
        let held = signup_from(&app, "10.0.0.1", Some("198.51.100.1"), "a10").await;
        assert_eq!(held, StatusCode::TOO_MANY_REQUESTS);
        // Visitor B, same proxy, still has a full allowance.
        let b = signup_from(&app, "10.0.0.1", Some("198.51.100.2"), "bob").await;
        assert_eq!(b, StatusCode::CREATED);
    }

    #[tokio::test]
    async fn a_visitor_cannot_pick_their_limit_bucket() {
        // Untrusted peer: the header is ignored, so changing it gains nothing.
        let app = app_trusting(Some("10.0.0.1"));
        for i in 0..10 {
            let x = format!("198.51.100.{i}");
            let s = signup_from(&app, "203.0.113.9", Some(&x), &format!("u{i}")).await;
            assert_eq!(s, StatusCode::CREATED);
        }
        let s = signup_from(&app, "203.0.113.9", Some("198.51.100.99"), "more").await;
        assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
        // With nothing trusted, the same holds for a would-be proxy.
        let app = app_trusting(None);
        for i in 0..10 {
            let x = format!("198.51.100.{i}");
            signup_from(&app, "10.0.0.1", Some(&x), &format!("u{i}")).await;
        }
        let s = signup_from(&app, "10.0.0.1", Some("198.51.100.99"), "more").await;
        assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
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
    async fn export_returns_the_accounts_data_and_needs_a_token() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let other = signup_token(&app, "sam").await;
        let (code, body) = call(&app, "GET", "/api/me/export", Some(&token), json!({})).await;
        assert_eq!(code, StatusCode::OK, "{body}");
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["account"]["username"], "luke");
        assert!(v["days"].is_array() && v["syncs"].is_array() && v["submissions"].is_array());
        assert!(!body.contains(&token) && !body.contains("token_hash"));
        assert!(!body.contains("sam") && !body.contains(&other));
        let (code, _) = call(&app, "GET", "/api/me/export", None, json!({})).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);
        let (code, _) = call(&app, "GET", "/api/me/export", Some("nope"), json!({})).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn delete_needs_the_username_and_removes_the_account() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let other = signup_token(&app, "sam").await;

        let (code, _) = call(
            &app,
            "DELETE",
            "/api/me",
            Some(&token),
            json!({"confirm": "sam"}),
        )
        .await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
        let (code, _) = call(&app, "DELETE", "/api/me", Some(&token), json!({})).await;
        assert!(code.is_client_error());
        let (code, _) = call(&app, "DELETE", "/api/me", None, json!({"confirm": "luke"})).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);
        let (code, _) = call(&app, "GET", "/api/me", Some(&token), json!({})).await;
        assert_eq!(code, StatusCode::OK, "still there after refused deletes");

        let (code, body) = call(
            &app,
            "DELETE",
            "/api/me",
            Some(&token),
            json!({"confirm": "luke"}),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{body}");
        let (code, _) = call(&app, "GET", "/api/me", Some(&token), json!({})).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED, "token no longer works");
        let (code, _) = call(&app, "GET", "/api/users/luke", None, json!({})).await;
        assert_eq!(code, StatusCode::NOT_FOUND, "profile is gone");
        let (code, _) = call(&app, "GET", "/api/me", Some(&other), json!({})).await;
        assert_eq!(code, StatusCode::OK, "other accounts untouched");
        // The name can be signed up for again.
        let (code, _) = call(
            &app,
            "POST",
            "/api/signup",
            None,
            json!({"username": "luke"}),
        )
        .await;
        assert_eq!(code, StatusCode::CREATED);
    }

    #[test]
    fn account_routes_use_the_signin_rate_class() {
        assert_eq!(rates_for("/api/me").0, "browser-signin");
        assert_eq!(rates_for("/api/me/export").0, "signin");
    }

    #[test]
    fn a_club_can_sign_in_together_from_one_address() {
        let l = limit::Limiter::default();
        for _person in 0..20 {
            for path in [
                "/api/device/start",
                "/auth/login",
                "/auth/login/device",
                "/auth/callback",
                "/api/me",
            ] {
                let (class, rate, _) = rates_for(path);
                assert!(l.allow(class, rate, 0.0), "{path}");
            }
        }
    }

    #[tokio::test]
    async fn only_new_rows_in_a_sync_count_toward_what_an_account_stores() {
        use crate::storage::{BLOCK_COST, DAY_ROW_COST};
        let s = AppState::new(db::open(":memory:").unwrap(), true);
        let app = router(s.clone());
        let token = signup_token(&app, "ann").await;
        let (user, _) = db::user_for_token(&db::lock(&s.conn), &token)
            .unwrap()
            .unwrap();
        let today = ember_core::utc_date(now());
        // Empty rows with made-up names take room too.
        let body = |name: &str, blocks: i64| {
            let days: Vec<_> = (0..100)
                .map(|i| {
                    json!({"project": format!("{name}{i}"), "date": today, "credited_secs": 0,
                           "inferred_secs": 0, "agent_alone_secs": 0, "prompts": 0,
                           "generic_prompts": 0})
                })
                .collect();
            let from = now() - 3_600;
            let blocks: Vec<_> = (0..blocks)
                .map(|i| {
                    json!({"start": from + i * 60, "end": from + i * 60 + 30, "project": "p",
                           "tool": "codex", "kind": "agent"})
                })
                .collect();
            json!({"ledger_entries": 1, "ledger_head": HEAD, "days": days,
                   "blocks_from": from, "blocks": blocks})
        };
        // Room for exactly one sync like this.
        let cost = 100 * DAY_ROW_COST + 20 * BLOCK_COST;
        s.charge_storage(user, 100_000_000 - cost).unwrap();
        let send = |b| call(&app, "POST", "/api/sync", Some(&token), b);
        for _ in 0..5 {
            let (code, text) = send(body("a", 20)).await;
            assert_eq!(code, StatusCode::OK, "{text}");
        }
        for more in [body("b", 20), body("a", 21)] {
            let (code, text) = send(more).await;
            assert_eq!(code, StatusCode::TOO_MANY_REQUESTS, "{text}");
        }
    }

    #[tokio::test]
    async fn one_account_can_only_store_so_much_a_day() {
        let s = AppState::new(db::open(":memory:").unwrap(), true);
        let app = router(s.clone());
        let a = signup_token(&app, "hoarder").await;
        let b = signup_token(&app, "calm").await;
        let (user, _) = db::user_for_token(&db::lock(&s.conn), &a).unwrap().unwrap();
        s.charge_storage(user, 99_998_500).unwrap();
        let url = "/api/v1/users/current/heartbeats";
        let beat = json!({"time": now(), "project": "p"});
        let (code, text) = call(&app, "POST", url, Some(&a), beat.clone()).await;
        assert_eq!(code, StatusCode::ACCEPTED, "{text}");
        let (code, text) = call(&app, "POST", url, Some(&a), beat.clone()).await;
        assert_eq!(code, StatusCode::TOO_MANY_REQUESTS);
        assert!(text.contains("try again tomorrow"), "{text}");
        let (code, text) = call(&app, "POST", url, Some(&b), beat).await;
        assert_eq!(code, StatusCode::ACCEPTED, "{text}");
    }

    #[tokio::test]
    async fn me_says_who_a_token_belongs_to() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let (code, body) = call(&app, "GET", "/api/me", Some(&token), json!({})).await;
        assert_eq!(code, StatusCode::OK, "{body}");
        assert!(body.contains("\"username\":\"luke\""));
        let (code, _) = call(&app, "GET", "/api/me", Some("nope"), json!({})).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);
        let (code, _) = call(&app, "GET", "/api/me", None, json!({})).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);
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
        // The page has one picture of its own: the share card.
        assert!(!html.contains("<img src=x"));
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
            diff: None,
            session: None,
        };
        let prompt = || {
            EventKind::Prompt(PromptStats {
                chars: 30,
                words: 6,
                generic: false,
                sim: None,
                bag: None,
                headless: false,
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

    /// Words the receipt page never uses about a receipt.
    fn assert_no_verdict_words(html: &str) {
        let lower = html.to_lowercase();
        for w in [
            "approved",
            "safe",
            "clean",
            "trusted",
            "verified human",
            "not fraud",
        ] {
            assert!(!lower.contains(w), "{w} in {html}");
        }
    }

    #[test]
    fn holds_and_notes_are_shown_apart() {
        let both = json!({"flags": ["<b>hold</b>"], "notes": ["a note"]});
        let html = holds_and_notes_html(&both);
        assert_eq!(
            html,
            "<p><strong>Held</strong></p><ul class=flags><li>&lt;b&gt;hold&lt;/b&gt;</li></ul>\
             <p><strong>Notes</strong></p><ul><li>a note</li></ul>"
        );
        let holds = holds_and_notes_html(&json!({"flags": ["h"], "notes": []}));
        assert!(holds.contains("Held") && !holds.contains("Notes") && !holds.contains("No holds"));
        let many = format!("{} 300 min of credit.", receipt::MANY_HOURS_NOTE);
        let html = holds_and_notes_html(&json!({"flags": [], "notes": [many, "x"]}));
        assert!(
            html.contains(&format!("<li><strong>{many}</strong></li><li>x</li>")),
            "{html}"
        );
        let old = holds_and_notes_html(&json!({"flags": []}));
        assert_eq!(old, "<p class=ok>No holds. No notes.</p>");
    }

    #[tokio::test]
    async fn the_reviewer_card_is_stored_shown_first_and_matches_the_json() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let (r, ledger) = receipt_json();
        sync_ledger(&app, &token, &ledger).await;
        let first = submit_ok(&app, &token, r.clone()).await;
        let id = first["id"].as_str().unwrap();
        let (_, body) = call(
            &app,
            "GET",
            &format!("/api/submissions/{id}"),
            None,
            json!(null),
        )
        .await;
        let v = reply(&body);
        let want = receipt::card_facts(&parse(r));
        assert_eq!(v["card"], serde_json::to_value(&want).unwrap());
        assert_eq!(v["card"]["prompts"], 2);
        assert_eq!(v["card"]["hand_edits"], 1);
        assert_eq!(v["verified_secs"], v["review"]["claimed_secs"]);
        assert_eq!(v["witnessed_secs"], v["review"]["claimed_secs"]);
        assert!(!body.contains("secret"), "{body}");
        let (_, html) = call(&app, "GET", &format!("/s/{id}"), None, json!(null)).await;
        assert!(!html.contains("secret"), "other projects stay hidden");
        let card = html.find("<h2>For the reviewer</h2>").unwrap();
        assert!(card < html.find("Credited time by tool").unwrap());
        assert!(html.contains("Optional - Override Hours Spent Justification"));
        assert!(
            html.contains(&format!("Receipt id: {id}")),
            "no address set"
        );
        assert!(html.contains("<dt>Server address</dt><dd>not set</dd>"));
        assert!(html.contains("not checked (3 actions, needs 21)"), "{html}");
        assert_no_verdict_words(&html);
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
        assert_eq!(reply["held"], true);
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
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&body).unwrap()["held"],
            true
        );
        let (code, html) = call(&app, "GET", &format!("/s/{id}"), None, json!(null)).await;
        assert_eq!(code, StatusCode::OK);
        assert!(html.contains("<strong>Held</strong>"), "{html}");
        assert!(html.contains("Claims"));
        assert_no_verdict_words(&html);
        assert!(html.contains("Sealed checkpoints"));
        assert!(!html.contains("<b>"));

        let (code, _) = call(&app, "GET", "/s/nope", None, json!(null)).await;
        assert_eq!(code, StatusCode::NOT_FOUND);
        let (code, _) = call(&app, "POST", "/api/submissions", None, receipt_json().0).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn a_public_receipt_never_shows_the_device_id() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let id = "0123456789abcdef0123456789abcdef";
        let (mut r, _) = receipt_json();
        r["device"] = json!(id);
        let (code, body) = call(&app, "POST", "/api/submissions", Some(&token), r).await;
        assert_eq!(code, StatusCode::CREATED, "{body}");
        let sub = reply(&body)["id"].as_str().unwrap().to_string();

        let uri = format!("/api/submissions/{sub}");
        let (code, text) = call(&app, "GET", &uri, None, json!(null)).await;
        assert_eq!(code, StatusCode::OK, "{text}");
        assert!(
            reply(&text)["receipt"].is_object(),
            "a public receipt: {text}"
        );
        assert!(!text.contains(id), "{uri} shows a device id");
        let uri = format!("/s/{sub}");
        let (code, html) = call(&app, "GET", &uri, None, json!(null)).await;
        assert_eq!(code, StatusCode::OK);
        assert!(!html.contains(id), "{uri} shows a device id");
    }

    /// An app plus its database, so a test can act as the operator.
    fn app_and_conn() -> (Router, Arc<Mutex<Connection>>) {
        let state = AppState::new(db::open(":memory:").unwrap(), true);
        let conn = state.conn.clone();
        (router(state), conn)
    }

    fn admin(conn: &Arc<Mutex<Connection>>, args: &[&str]) -> Result<String, String> {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        crate::users::run(&db::lock(conn), &args, now())
    }

    #[tokio::test]
    async fn a_suspended_token_gets_403_on_every_write() {
        let (app, conn) = app_and_conn();
        let token = signup_token(&app, "luke").await;
        admin(&conn, &["suspend", "luke", "--reason", "fake hours"]).unwrap();

        let sync_body =
            json!({"ledger_entries": 1, "ledger_head": HEAD, "days": [day("game", 600)]});
        let hb = format!("Basic {}", base64_of(&token));
        let writes = [
            ("POST", "/api/sync", sync_body.clone()),
            (
                "PUT",
                "/api/projects/game/visibility",
                json!({"private": true}),
            ),
            (
                "PUT",
                "/api/projects/game",
                json!({"repo_url": "https://github.com/a/b"}),
            ),
            ("POST", "/api/submissions", receipt_json().0),
        ];
        for (method, uri, body) in writes {
            let (code, text) = call(&app, method, uri, Some(&token), body).await;
            assert_eq!(code, StatusCode::FORBIDDEN, "{method} {uri}: {text}");
            assert!(text.contains("suspended"), "{uri}: {text}");
        }
        let (code, v) = post_hb(
            &app,
            "/api/hackatime/v1/users/current/heartbeats",
            Some(&hb),
            beat(0.0, "game"),
        )
        .await;
        assert_eq!(code, StatusCode::FORBIDDEN, "{v}");
        let (code, _) = post_hb(
            &app,
            "/api/hackatime/v1/users/current/heartbeats.bulk",
            Some(&hb),
            json!([beat(0.0, "game")]),
        )
        .await;
        assert_eq!(code, StatusCode::FORBIDDEN);

        // A wrong token is still 401, not 403: nothing is revealed about accounts.
        let (code, _) = call(&app, "POST", "/api/sync", Some("nope"), sync_body.clone()).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);

        // Lifting the suspension gives the same token its writes back.
        admin(&conn, &["unsuspend", "luke"]).unwrap();
        let (code, text) = call(&app, "POST", "/api/sync", Some(&token), sync_body).await;
        assert_eq!(code, StatusCode::OK, "{text}");
    }

    fn base64_of(token: &str) -> String {
        basic(token).trim_start_matches("Basic ").to_string()
    }

    #[tokio::test]
    async fn suspended_pages_show_no_numbers_and_nothing_is_deleted() {
        let (app, conn) = app_and_conn();
        let token = signup_token(&app, "luke").await;
        let (code, _) = call(
            &app,
            "POST",
            "/api/sync",
            Some(&token),
            json!({"ledger_entries": 1, "ledger_head": HEAD, "days": [day("game", 5_400)]}),
        )
        .await;
        assert_eq!(code, StatusCode::OK);
        let (r, _) = receipt_json();
        let (code, body) = call(&app, "POST", "/api/submissions", Some(&token), r).await;
        assert_eq!(code, StatusCode::CREATED, "{body}");
        let id = reply(&body)["id"].as_str().unwrap().to_string();
        let pages = [
            "/u/luke".to_string(),
            "/u/luke/game".to_string(),
            "/api/users/luke".to_string(),
            "/api/users/luke/projects/game".to_string(),
            "/api/users/luke/projects/nonexistent".to_string(),
            format!("/s/{id}"),
            format!("/api/submissions/{id}"),
        ];
        // Before: numbers are there.
        let (_, before) = call(&app, "GET", "/u/luke", None, json!(null)).await;
        assert!(before.contains("1h 30m"), "{before}");
        let counts = |c: &Arc<Mutex<Connection>>| -> (i64, i64) {
            let c = db::lock(c);
            let n = |t: &str| {
                c.query_row(&format!("SELECT COUNT(*) FROM {t}"), [], |r| r.get(0))
                    .unwrap()
            };
            (n("days"), n("submissions"))
        };
        let before_counts = counts(&conn);

        admin(&conn, &["suspend", "luke"]).unwrap();
        for uri in &pages {
            let (code, text) = call(&app, "GET", uri, None, json!(null)).await;
            assert_eq!(code, StatusCode::OK, "{uri}");
            assert!(text.contains("This account is suspended"), "{uri}: {text}");
            // The random submission id can contain digits like "5400" by chance.
            let text = text.replace(&id, "");
            for number in [
                "1h 30m", "5400", "credited", "claimed", "Claimed", "game", "verified",
            ] {
                assert!(!text.contains(number), "{uri} leaks `{number}`: {text}");
            }
        }
        assert_eq!(counts(&conn), before_counts, "nothing is deleted");

        admin(&conn, &["unsuspend", "luke"]).unwrap();
        let (_, after) = call(&app, "GET", "/u/luke", None, json!(null)).await;
        assert!(after.contains("1h 30m"));
        let (_, after) = call(&app, "GET", &format!("/s/{id}"), None, json!(null)).await;
        assert!(after.contains("Claimed"));
    }

    #[tokio::test]
    async fn a_renamed_account_keeps_its_token_and_data() {
        let (app, conn) = app_and_conn();
        let token = signup_token(&app, "squatter").await;
        let (code, _) = call(
            &app,
            "POST",
            "/api/sync",
            Some(&token),
            json!({"ledger_entries": 1, "ledger_head": HEAD, "days": [day("game", 600)]}),
        )
        .await;
        assert_eq!(code, StatusCode::OK);
        admin(&conn, &["rename", "squatter", "luke-2"]).unwrap();
        assert_eq!(
            call(&app, "GET", "/u/squatter", None, json!(null)).await.0,
            StatusCode::NOT_FOUND
        );
        let (code, body) = call(&app, "GET", "/api/users/luke-2", None, json!(null)).await;
        assert_eq!(code, StatusCode::OK);
        assert!(body.contains("600"));
        let (code, _) = call(
            &app,
            "PUT",
            "/api/projects/game/visibility",
            Some(&token),
            json!({"private": false}),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "the token still works");
    }

    /// A receipt whose events were reported by the given tools, 60 seconds apart.
    fn receipt_by_tools(tools: &[&str]) -> serde_json::Value {
        use ember_core::{Entry, Event, EventKind};
        let base = now() - 3_600;
        let mut ledger: Vec<Entry> = Vec::new();
        for (i, tool) in tools.iter().enumerate() {
            let e = Event {
                ts: base + 60 * i as i64,
                project: "game".into(),
                tool: tool.to_string(),
                kind: EventKind::HumanEdit,
                diff: None,
                session: None,
            };
            let next = Entry::next(ledger.last(), e);
            ledger.push(next);
        }
        let r = receipt::build(&ledger, "game", base, base + 600, vec![]);
        serde_json::to_value(&r).unwrap()
    }

    #[test]
    fn the_tool_table_says_when_the_counting_rules_have_changed() {
        let r = parse(receipt_by_tools(&["cursor", "cursor", "git"]));
        let now = receipt::recompute(&r).credited;
        let changed = "counting rules have changed";
        assert!(!tools_html(&r, Some(now)).contains(changed));
        assert!(!tools_html(&r, None).contains(changed));
        assert!(tools_html(&r, Some(now - 60)).contains(changed));
    }

    #[tokio::test]
    async fn the_receipt_page_lists_time_per_tool_and_calls_out_unknown_ones() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let evil = "<img src=x onerror=alert(1)>";
        let long = "x".repeat(100);
        let r = receipt_by_tools(&["cursor", "cursor", "cursor", "git", evil, &long]);
        let (code, body) = call(&app, "POST", "/api/submissions", Some(&token), r).await;
        assert_eq!(code, StatusCode::CREATED, "{body}");
        let id = reply(&body)["id"].as_str().unwrap().to_string();

        let (_, html) = call(&app, "GET", &format!("/s/{id}"), None, json!(null)).await;
        assert!(html.contains("Credited time by tool"));
        assert!(html.contains("<code>cursor</code>"), "{html}");
        assert!(html.contains("<code>git</code>"));
        assert_eq!(
            html.matches("unknown tool, reported by the client").count(),
            2,
            "{html}"
        );
        assert!(!html.contains("<img"), "tool names must be escaped");
        assert!(html.contains("&lt;img"));
        assert!(!html.contains(&long), "long names are cut short");
        assert!(!html.contains("counting rules have changed"), "{html}");

        let (_, json_body) = call(
            &app,
            "GET",
            &format!("/api/submissions/{id}"),
            None,
            json!(null),
        )
        .await;
        let v: serde_json::Value = serde_json::from_str(&json_body).unwrap();
        let tools = v["tools"].as_array().unwrap();
        assert_eq!(tools[0]["tool"], "cursor");
        assert_eq!(tools[0]["secs"], 120);
        assert_eq!(tools[0]["known"], true);
        let evil_row = tools.iter().find(|t| t["tool"] == evil).unwrap();
        assert_eq!(evil_row["known"], false);
        let total: i64 = tools.iter().map(|t| t["secs"].as_i64().unwrap()).sum();
        assert_eq!(total, v["review"]["recomputed_secs"].as_i64().unwrap());
    }

    #[tokio::test]
    async fn the_receipt_page_keeps_its_policy_and_adds_no_script() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let r = receipt_by_tools(&["cursor", "cursor"]);
        let (_, body) = call(&app, "POST", "/api/submissions", Some(&token), r).await;
        let id = reply(&body)["id"].as_str().unwrap().to_string();
        let res = raw_get(&app, &format!("/s/{id}")).await;
        assert_eq!(res.headers()["content-security-policy"], CSP);
        let (_, html) = call(&app, "GET", &format!("/s/{id}"), None, json!(null)).await;
        assert!(!html.contains("<script"));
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
        assert_eq!(first["review"]["notes"], json!([]));
        assert_eq!(first["held"], false);
        assert_eq!(first["anchored_heads"], 1);
        assert_eq!(first["witnessed_secs"], claimed);
        let page = format!("/s/{}", first["id"].as_str().unwrap());
        let (_, html) = call(&app, "GET", &page, None, json!(null)).await;
        assert!(
            html.contains("<p class=ok>No holds. No notes.</p>"),
            "{html}"
        );
        assert!(!html.contains("<strong>Held</strong>"));
        assert_no_verdict_words(&html);

        // The second repeats the first one's hours: only a note says so.
        let (_, body) = call(&app, "POST", "/api/submissions", Some(&token), with_seal).await;
        let second = reply(&body);
        assert_eq!(second["sealed"], 1);
        let notes = second["review"]["notes"].to_string();
        assert!(notes.contains("overlap counts once"), "{notes}");
        let flags = second["review"]["flags"].to_string();
        assert!(!flags.contains("overlap"), "{flags}");
        assert!(!flags.contains("did not verify"), "{flags}");
        assert_eq!(second["held"], false);
        let page = format!("/s/{}", second["id"].as_str().unwrap());
        let (_, html) = call(&app, "GET", &page, None, json!(null)).await;
        assert!(html.contains("<p class=ok>No holds.</p>"), "{html}");
        assert!(html.contains("<strong>Notes</strong>"));
        assert!(html.contains("overlap counts once"));
        assert!(!html.contains("<strong>Held</strong>"));
        assert_no_verdict_words(&html);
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

    /// A ledger of human edits: each `(project, offset)` is one event, `offset`
    /// seconds after an hour ago. Events must be given in time order, at least
    /// 30 s apart per project. Every edit but each project's first and last is
    /// nudged (the same for every project at that offset) by up to 22 s, so the rhythm looks like a person's (a perfectly
    /// even one is held as scripted) while the credited span stays the same.
    fn edits_ledger(events: &[(&str, i64)]) -> (i64, Vec<ember_core::Entry>) {
        use ember_core::{Entry, Event, EventKind};
        let base = now() - 3_600;
        // Offsets where some project starts or stops stay put, so every
        // project's credited span is exactly what the test says.
        let mut ends: HashMap<&str, (i64, i64)> = HashMap::new();
        for (project, offset) in events {
            let e = ends.entry(project).or_insert((*offset, *offset));
            *e = (e.0.min(*offset), e.1.max(*offset));
        }
        let fixed: HashSet<i64> = ends.values().flat_map(|(a, b)| [*a, *b]).collect();
        let mut ledger: Vec<Entry> = Vec::new();
        for (project, offset) in events {
            let nudge = if fixed.contains(offset) {
                0
            } else {
                let k = offset / 30;
                (k * k * 7 + 3 * k) % 23
            };
            let e = Event {
                session: None,
                ts: base + offset + nudge,
                project: project.to_string(),
                tool: "cursor".into(),
                kind: EventKind::HumanEdit,
                // A real change, so the "no diffstat" cap doesn't apply.
                diff: Some(ember_core::DiffStat {
                    // Varied, since identical diffstats are a scripting flag.
                    added: 3 + (offset % 7) as u32,
                    removed: (offset % 3) as u32,
                    bytes: 80 + (offset % 53) as u64,
                    ..Default::default()
                }),
            };
            let next = Entry::next(ledger.last(), e);
            ledger.push(next);
        }
        (base, ledger)
    }

    fn receipt_for(
        ledger: &[ember_core::Entry],
        project: &str,
        from: i64,
        to: i64,
    ) -> serde_json::Value {
        serde_json::to_value(receipt::build(ledger, project, from, to, vec![])).unwrap()
    }

    /// A receipt that keeps other projects' times to itself (as older clients
    /// did), so only the server's cross-receipt check stops double counting.
    fn receipt_without_hints(
        ledger: &[ember_core::Entry],
        project: &str,
        from: i64,
        to: i64,
    ) -> serde_json::Value {
        let mut r = receipt::build(ledger, project, from, to, vec![]);
        for e in &mut r.entries {
            if let ember_core::SegmentEntry::Redacted { ts, human, .. } = e {
                *ts = None;
                *human = None;
            }
        }
        r.claimed_secs = receipt::recompute(&r).credited;
        serde_json::to_value(r).unwrap()
    }

    async fn submit_ok(app: &Router, token: &str, r: serde_json::Value) -> serde_json::Value {
        let (code, body) = call(app, "POST", "/api/submissions", Some(token), r).await;
        assert_eq!(code, StatusCode::CREATED, "{body}");
        reply(&body)
    }

    async fn verified_of(app: &Router, uri: &str) -> i64 {
        let (code, body) = call(app, "GET", uri, None, json!(null)).await;
        assert_eq!(code, StatusCode::OK, "{body}");
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        v["verified_secs"]
            .as_i64()
            .or_else(|| v["data"]["verified_secs"].as_i64())
            .unwrap()
    }

    #[tokio::test]
    async fn the_same_half_hour_under_five_project_names_counts_once() {
        // RT-13: one real half hour, claimed as five projects. Each receipt is
        // honest-looking on its own (the other four are redacted), but the
        // clock only had 30 minutes in it.
        let app = app();
        let token = signup_token(&app, "luke").await;
        let names = ["p1", "p2", "p3", "p4", "p5"];
        let mut events = Vec::new();
        for minute in 0..=30 {
            for n in names {
                events.push((n, minute * 60));
            }
        }
        let (base, ledger) = edits_ledger(&events);
        sync_ledger(&app, &token, &ledger).await;
        let mut replies = Vec::new();
        for n in names {
            let r = receipt_without_hints(&ledger, n, base, base + 1_800);
            assert_eq!(r["claimed_secs"], 1_800, "each claims the whole half hour");
            replies.push(submit_ok(&app, &token, r).await);
        }
        let verified: Vec<_> = replies.iter().map(|r| &r["verified_secs"]).collect();
        assert_eq!(json!(verified), json!([1_800, 0, 0, 0, 0]));
        assert_eq!(verified_of(&app, "/api/users/luke").await, 1_800);
        assert_eq!(
            verified_of(&app, "/api/users/luke/projects/p1").await,
            1_800
        );
        for n in &names[1..] {
            assert_eq!(
                verified_of(&app, &format!("/api/users/luke/projects/{n}")).await,
                0
            );
        }
        assert_eq!(verified_of(&app, "/api/v1/users/luke/stats").await, 1_800);
        // The later receipts say why.
        let note = replies[4]["review"]["notes"].to_string();
        assert!(
            note.contains("30 min overlap an earlier receipt for another project"),
            "{note}"
        );
        assert!(!replies[4]["review"]["flags"]
            .to_string()
            .contains("overlap"));
        assert!(!replies[0]["review"]["notes"]
            .to_string()
            .contains("overlap"));
    }

    #[tokio::test]
    async fn alternating_projects_every_minute_cannot_double_an_hour() {
        // RT-07: one hour, minute by minute in project a, then b, then a...
        let app = app();
        let token = signup_token(&app, "luke").await;
        let events: Vec<(&str, i64)> = (0..60)
            .map(|m| (if m % 2 == 0 { "a" } else { "b" }, m * 60))
            .collect();
        let (base, ledger) = edits_ledger(&events);
        sync_ledger(&app, &token, &ledger).await;
        for n in ["a", "b"] {
            submit_ok(&app, &token, receipt_for(&ledger, n, base, base + 3_600)).await;
        }
        let total = verified_of(&app, "/api/users/luke").await;
        assert!(
            total > 0 && total <= 3_600,
            "an hour of clock, not two: {total}"
        );
        let (a, b) = (
            verified_of(&app, "/api/users/luke/projects/a").await,
            verified_of(&app, "/api/users/luke/projects/b").await,
        );
        assert_eq!(a + b, total);
        assert!(
            a > 1_000 && b > 1_000,
            "both still keep their own time: {a} {b}"
        );
    }

    #[tokio::test]
    async fn program_totals_count_a_resubmitted_receipts_new_time() {
        // Two `ember receipt --submit` runs on one day: the second 24-hour
        // window overlaps the first. The account's verified time is the whole
        // 30 minutes; the program's verified column should be too.
        let state = AppState::new(db::open(":memory:").unwrap(), true);
        let conn = state.conn.clone();
        let app = router(state);
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        crate::programs::run(&db::lock(&conn), &args(&["create", "glow", "Glow"]), 1).unwrap();
        let out = crate::programs::run(&db::lock(&conn), &args(&["key", "glow"]), 2).unwrap();
        let key = out
            .lines()
            .find(|l| l.starts_with("ember_pk_"))
            .unwrap()
            .to_string();
        let token = signup_token(&app, "luke").await;
        let events: Vec<(&str, i64)> = (0..=30).map(|m| ("p", m * 60)).collect();
        let (base, ledger) = edits_ledger(&events);
        // Each receipt right after its own sync, as `ember receipt --submit` does.
        let first = &ledger[..21];
        sync_ledger(&app, &token, first).await;
        submit_ok(&app, &token, receipt_for(first, "p", base, base + 1_230)).await;
        let after_first = verified_of(&app, "/api/users/luke/projects/p").await;
        sync_ledger(&app, &token, &ledger).await;
        submit_ok(&app, &token, receipt_for(&ledger, "p", base, base + 1_800)).await;
        let after_second = verified_of(&app, "/api/users/luke/projects/p").await;
        assert!(
            after_first > 1_000 && after_second > after_first + 500,
            "{after_first} {after_second}"
        );

        let (code, body) = call(
            &app,
            "POST",
            "/api/programs/glow/crews",
            Some(&key),
            json!({"name": "Owls", "team": "Sun"}),
        )
        .await;
        assert_eq!(code, StatusCode::CREATED, "{body}");
        let crew = reply(&body)["id"].as_i64().unwrap();
        let (code, body) = call(
            &app,
            "PUT",
            &format!("/api/programs/glow/crews/{crew}/members/luke"),
            Some(&key),
            json!({"project": "p"}),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{body}");
        let week = ember_core::utc_date(base + 1_800);
        // The two receipts end ten minutes apart. If a week starts between
        // them they fall in different weeks and this check means nothing.
        let monday = |t: i64| (t.div_euclid(86_400) + 3).div_euclid(7);
        if monday(base + 1_200) != monday(base + 1_800) {
            return;
        }
        let (code, body) = call(
            &app,
            "GET",
            &format!("/api/programs/glow/totals?week={week}"),
            Some(&key),
            json!(null),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{body}");
        let t = reply(&body);
        assert_eq!(
            t["crews"][0]["members"][0]["verified_secs"], after_second,
            "{t}"
        );
    }

    #[tokio::test]
    async fn partly_overlapping_receipts_get_only_the_remainder() {
        // a covers minutes 0-20, b covers 10-30: b keeps its last ten minutes.
        let app = app();
        let token = signup_token(&app, "luke").await;
        let mut events = Vec::new();
        for minute in 0..=30 {
            if minute <= 20 {
                events.push(("a", minute * 60));
            }
            if minute >= 10 {
                events.push(("b", minute * 60));
            }
        }
        let (base, ledger) = edits_ledger(&events);
        sync_ledger(&app, &token, &ledger).await;
        let receipt = |p| receipt_without_hints(&ledger, p, base, base + 1_800);
        submit_ok(&app, &token, receipt("a")).await;
        let second = submit_ok(&app, &token, receipt("b")).await;
        assert!(second["review"]["notes"]
            .to_string()
            .contains("10 min overlap an earlier receipt"));
        assert!(!second["review"]["flags"].to_string().contains("overlap"));
        assert_eq!(verified_of(&app, "/api/users/luke/projects/a").await, 1_200);
        assert_eq!(verified_of(&app, "/api/users/luke/projects/b").await, 600);
        assert_eq!(verified_of(&app, "/api/users/luke").await, 1_800);
    }

    #[tokio::test]
    async fn an_old_style_receipt_is_still_accepted_and_still_counted_once() {
        // Version 2: redacted entries have only their links. Stripping the
        // hints from a version 3 receipt gives exactly that.
        let app = app();
        let token = signup_token(&app, "luke").await;
        let events: Vec<(&str, i64)> = (0..30)
            .flat_map(|m| [("a", m * 60), ("b", m * 60)])
            .collect();
        let (base, ledger) = edits_ledger(&events);
        sync_ledger(&app, &token, &ledger).await;
        let old_style = |project: &str| {
            let mut r = receipt_for(&ledger, project, base, base + 1_800);
            r["version"] = json!(2);
            for e in r["entries"].as_array_mut().unwrap() {
                if let Some(o) = e.as_object_mut() {
                    o.remove("ts");
                    o.remove("human");
                }
            }
            r
        };
        for n in ["a", "b"] {
            submit_ok(&app, &token, old_style(n)).await;
        }
        let total = verified_of(&app, "/api/users/luke").await;
        assert!(total > 1_000 && total <= 1_800, "{total}");
    }

    /// Add a move of everything logged under `from` to the end of a log.
    fn move_all(ledger: &mut Vec<ember_core::Entry>, from: &str, to: &str, at: i64) {
        let id = ledger.len() as u64;
        let secs = ember_core::moves::plan(ledger, from, 0, at).secs;
        for e in ember_core::moves::move_events(id, at, (from, to), (0, at), secs) {
            let next = ember_core::Entry::next(ledger.last(), e);
            ledger.push(next);
        }
    }

    #[tokio::test]
    async fn moved_time_is_verified_once_for_its_new_project() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let mut events: Vec<(&str, i64)> = (0..=20).map(|m| ("wrong", m * 60)).collect();
        events.extend((40..=50).map(|m| ("right", m * 60)));
        let (base, mut ledger) = edits_ledger(&events);
        sync_ledger(&app, &token, &ledger).await;
        move_all(&mut ledger, "wrong", "right", base + 3_100);
        sync_ledger(&app, &token, &ledger).await;

        let r = receipt_for(&ledger, "right", base, base + 3_200);
        let claimed = r["claimed_secs"].as_i64().unwrap();
        let v = submit_ok(&app, &token, r).await;
        assert_eq!(v["held"], json!(false), "{v}");
        assert!(v["review"]["notes"].to_string().contains("moved here"));
        assert_eq!(verified_of(&app, "/api/users/luke").await, claimed);
        // The old project has nothing left to claim.
        let r = receipt_for(&ledger, "wrong", base, base + 3_200);
        assert_eq!(r["claimed_secs"], 0);
    }

    #[tokio::test]
    async fn a_move_the_server_saw_late_still_takes_its_time_away() {
        // The log was synced as it was written; the move never was. The old
        // project must not get the moved time back as "witnessed".
        let app = app();
        let token = signup_token(&app, "luke").await;
        let events: Vec<(&str, i64)> = (0..=20).map(|m| ("wrong", m * 60)).collect();
        let (base, mut ledger) = edits_ledger(&events);
        sync_ledger(&app, &token, &ledger).await;
        move_all(&mut ledger, "wrong", "right", base + 1_300);
        let v = submit_ok(
            &app,
            &token,
            receipt_for(&ledger, "wrong", base, base + 1_400),
        )
        .await;
        assert_eq!(v["witnessed_secs"], 0, "{v}");
        assert_eq!(verified_of(&app, "/api/users/luke").await, 0);
    }

    #[tokio::test]
    async fn submitted_time_can_not_be_moved_and_submitted_again() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let events: Vec<(&str, i64)> = (0..=20).map(|m| ("wrong", m * 60)).collect();
        let (base, mut ledger) = edits_ledger(&events);
        sync_ledger(&app, &token, &ledger).await;
        let first = submit_ok(
            &app,
            &token,
            receipt_for(&ledger, "wrong", base, base + 1_300),
        )
        .await;
        assert_eq!(first["held"], json!(false));
        // The CLI would refuse this move; a changed client might not.
        move_all(&mut ledger, "wrong", "right", base + 1_400);
        sync_ledger(&app, &token, &ledger).await;
        let r = receipt_for(&ledger, "right", base, base + 1_500);
        let v = submit_ok(&app, &token, r).await;
        assert_eq!(v["held"], json!(true));
        let holds = v["review"]["flags"].to_string();
        assert!(holds.contains("20 min of the time moved here"), "{holds}");
        assert_eq!(verified_of(&app, "/api/users/luke/projects/right").await, 0);
        assert_eq!(verified_of(&app, "/api/users/luke").await, 1_200);
    }

    #[tokio::test]
    async fn the_owner_can_list_submitted_windows() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let events: Vec<(&str, i64)> = (0..=10).map(|m| ("game", m * 60)).collect();
        let (base, ledger) = edits_ledger(&events);
        let mut r = receipt_for(&ledger, "game", base, base + 700);
        r["device"] = json!("laptop01");
        submit_ok(&app, &token, r).await;
        let (code, _) = call(&app, "GET", "/api/submitted", None, json!(null)).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);
        let (code, body) = call(&app, "GET", "/api/submitted", Some(&token), json!(null)).await;
        assert_eq!(code, StatusCode::OK, "{body}");
        let v = reply(&body);
        let s = &v["submitted"][0];
        assert_eq!(s["project"], "game");
        assert_eq!((&s["from"], &s["to"]), (&json!(base), &json!(base + 700)));
        assert_eq!(s["device"], "laptop01");
        let other = signup_token(&app, "ann").await;
        let (_, body) = call(&app, "GET", "/api/submitted", Some(&other), json!(null)).await;
        assert_eq!(reply(&body)["submitted"], json!([]));
    }

    #[tokio::test]
    async fn a_private_project_time_was_moved_from_is_never_named() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let events: Vec<(&str, i64)> = (0..=20).map(|m| ("hushhush", m * 60)).collect();
        let (base, mut ledger) = edits_ledger(&events);
        move_all(&mut ledger, "hushhush", "right", base + 1_300);
        let r = receipt_for(&ledger, "right", base, base + 1_400);
        let id = submit_ok(&app, &token, r).await["id"]
            .as_str()
            .unwrap()
            .to_string();
        let json_uri = format!("/api/submissions/{id}");
        let (_, body) = call(&app, "GET", &json_uri, None, json!(null)).await;
        assert!(body.contains("hushhush"), "public projects are in the data");
        let (code, _) = call(
            &app,
            "PUT",
            "/api/projects/hushhush/visibility",
            Some(&token),
            json!({ "private": true }),
        )
        .await;
        assert_eq!(code, StatusCode::OK);
        for uri in [json_uri, format!("/s/{id}")] {
            let (code, body) = call(&app, "GET", &uri, None, json!(null)).await;
            assert_eq!(code, StatusCode::OK);
            assert!(!body.contains("hushhush"), "{uri}: {body}");
            assert!(body.contains("moved here"), "{uri} still shows the move");
        }
    }

    #[tokio::test]
    async fn moves_that_hold_nothing_do_not_leak_a_private_name() {
        // Ember leaves undone moves off a receipt. A client that doesn't, or
        // one with more moves than the server reads, still names the source.
        for copies in [1, 501] {
            let app = app();
            let token = signup_token(&app, "luke").await;
            let events: Vec<(&str, i64)> = (0..=10).map(|m| ("right", m * 60)).collect();
            let (base, mut ledger) = edits_ledger(&events);
            let at = base + 700;
            for id in 0..copies {
                let pair = ("hushhush", "right");
                let mut both = ember_core::moves::move_events(id, at, pair, (0, at), 0);
                if copies == 1 {
                    let undo = ember_core::EventKind::MoveUndone { id };
                    both.push(ember_core::Event {
                        kind: undo,
                        ..both[1].clone()
                    });
                }
                for e in both {
                    let next = ember_core::Entry::next(ledger.last(), e);
                    ledger.push(next);
                }
            }
            let mut r = receipt::build(&ledger, "right", base, at, vec![]);
            r.version = receipt::VERSION;
            for (shown, e) in r.entries.iter_mut().zip(&ledger) {
                if e.event.project == "right" {
                    *shown = SegmentEntry::Full(e.clone());
                }
            }
            assert!(receipt::moves(&r).is_empty());
            let v = submit_ok(&app, &token, json!(r)).await;
            let uri = format!("/api/submissions/{}", v["id"].as_str().unwrap());
            let (_, body) = call(&app, "GET", &uri, None, json!(null)).await;
            assert!(body.contains("hushhush"), "named while it is public");
            let hide = json!({ "private": true });
            let path = "/api/projects/hushhush/visibility";
            let (code, _) = call(&app, "PUT", path, Some(&token), hide).await;
            assert_eq!(code, StatusCode::OK);
            let (_, body) = call(&app, "GET", &uri, None, json!(null)).await;
            assert!(!body.contains("hushhush"), "{copies} moves: {body}");
        }
    }

    #[tokio::test]
    async fn receipt_versions_outside_the_supported_range_are_refused() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        for version in [0, 1, receipt::VERSION + 1] {
            let mut r = receipt_json().0;
            r["version"] = json!(version);
            let (code, body) = call(&app, "POST", "/api/submissions", Some(&token), r).await;
            assert_eq!(code, StatusCode::BAD_REQUEST, "version {version}: {body}");
        }
    }

    #[tokio::test]
    async fn a_failed_receipt_does_not_use_up_the_time() {
        // A receipt with nothing seen by the server verifies 0, so it must not
        // hold the minutes: the same hours can be submitted again after syncing.
        let app = app();
        let token = signup_token(&app, "luke").await;
        let events: Vec<(&str, i64)> = (0..=10).map(|m| ("a", m * 60)).collect();
        let (base, ledger) = edits_ledger(&events);
        submit_ok(&app, &token, receipt_for(&ledger, "a", base, base + 600)).await;
        assert_eq!(verified_of(&app, "/api/users/luke").await, 0);
        sync_ledger(&app, &token, &ledger).await;
        submit_ok(&app, &token, receipt_for(&ledger, "a", base, base + 600)).await;
        assert_eq!(verified_of(&app, "/api/users/luke").await, 600);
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
        let full = check_receipt(&r, 1, key, &all, &[], &[], &Around::default(), BASE + 500);
        assert_eq!(full.review.flags, Vec::<String>::new());
        assert_eq!(full.verified_secs, r.claimed_secs);
        assert!(full.verified_secs > 0);
        // Only the first three entries were seen: less counts, and nothing is
        // called a problem.
        let some = [point(3, r.entries[2].hash(), BASE + 300)];
        let part = check_receipt(&r, 1, key, &some, &[], &[], &Around::default(), BASE + 500);
        assert!(part.verified_secs < full.verified_secs);
        assert!(part.review.chain_ok);
        // Nothing seen: a neutral note, and nothing verified.
        let none = check_receipt(&r, 1, key, &[], &[], &[], &Around::default(), BASE + 500);
        assert_eq!(none.verified_secs, 0);
        assert!(none.review.notes.contains(
            &"Nothing in this receipt was seen by the server before it was submitted.".to_string()
        ));
        assert!(!none
            .review
            .flags
            .iter()
            .any(|f| f.contains("Nothing in this")));
        assert!(!none.held, "a note never holds");
        assert!(!full.held);
        assert!(!full
            .review
            .notes
            .iter()
            .any(|f| f.contains("Nothing in this")));
    }

    #[test]
    fn a_scripted_looking_receipt_is_held_out_of_verified_time() {
        use ember_core::{Entry, Event, EventKind};
        let mut ledger: Vec<Entry> = Vec::new();
        for i in 0..25 {
            let event = Event {
                ts: BASE + i * 119,
                project: "game".into(),
                tool: "t".into(),
                kind: EventKind::HumanEdit,
                diff: None,
                session: None,
            };
            let next = Entry::next(ledger.last(), event);
            ledger.push(next);
        }
        let r = receipt::build(&ledger, "game", BASE, BASE + 3_100, vec![]);
        let head = ledger.last().unwrap().hash.clone();
        let heads = [point(25, &head, BASE + 3_000)];
        let c = check_receipt(
            &r,
            1,
            b"k",
            &heads,
            &[],
            &[],
            &Around::default(),
            BASE + 3_100,
        );
        assert!(
            c.review.flags.iter().any(|f| f.contains("looks scripted")),
            "{:?}",
            c.review.flags
        );
        assert_eq!(c.verified_secs, 0, "scripted-looking time is held");
        assert!(c.verified_intervals.is_empty());
        assert!(c.held);
    }

    #[test]
    fn a_terminal_only_receipt_is_noted_not_held() {
        use ember_core::event::PromptStats;
        use ember_core::{Entry, Event, EventKind};
        // Prompts through an AI tool, no hand edits, one commit: uneven gaps
        // and prompt lengths, like a person.
        let mut events = Vec::new();
        let mut t = BASE;
        for i in 0..24i64 {
            let gap = 140 + (i * 37) % 90;
            events.push(Event {
                ts: t,
                project: "game".into(),
                tool: "claude-code".into(),
                kind: EventKind::Prompt(PromptStats {
                    chars: 20 + ((i * 53) % 170) as u32,
                    words: 4 + ((i * 7) % 30) as u32,
                    generic: false,
                    sim: None,
                    bag: None,
                    headless: false,
                }),
                diff: None,
                session: None,
            });
            events.push(Event {
                ts: t + gap / 2,
                project: "game".into(),
                tool: "claude-code".into(),
                kind: EventKind::AgentStop,
                diff: None,
                session: None,
            });
            t += gap;
        }
        events.push(Event {
            ts: t,
            project: "game".into(),
            tool: "git".into(),
            kind: EventKind::Commit,
            diff: None,
            session: None,
        });
        let mut ledger: Vec<Entry> = Vec::new();
        for e in events {
            let next = Entry::next(ledger.last(), e);
            ledger.push(next);
        }
        let commits = vec![receipt::Commit {
            hash: "abc".into(),
            time: t,
            subject: "Add jump".into(),
            stat: None,
        }];
        let r = receipt::build(&ledger, "game", BASE, t + 1, commits);
        let heads = [point(
            ledger.len() as i64,
            ledger.last().unwrap().hash.as_str(),
            t + 60,
        )];
        let c = check_receipt(&r, 1, b"k", &heads, &[], &[], &Around::default(), t + 120);
        assert!(c.review.flags.is_empty(), "{:?}", c.review.flags);
        assert!(
            c.review.notes.iter().any(|n| n == "No hand edits logged."),
            "{:?}",
            c.review.notes
        );
        assert!(c.verified_secs > 0);
        assert!(!c.held);
    }

    #[test]
    fn seals_count_when_valid_and_flag_when_not() {
        let mut r = parse(receipt_at(BASE).0);
        let key = b"test key";
        let good = seal::make(key, 1, 5, r.entries[4].hash(), BASE + 400);
        r.seals = vec![good.clone()];
        let c = check_receipt(&r, 1, key, &[], &[], &[], &Around::default(), BASE + 500);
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
        let c = check_receipt(&r, 1, key, &[], &[], &[], &Around::default(), BASE + 500);
        assert_eq!(c.sealed, 0);
        assert!(c
            .review
            .flags
            .iter()
            .any(|f| f.contains("1 seals did not verify")));
        assert_eq!(c.verified_secs, 0);

        // A genuine seal for a different log than the receipt shows.
        r.seals = vec![seal::make(key, 1, 5, &"e".repeat(64), BASE + 400)];
        let c = check_receipt(&r, 1, key, &[], &[], &[], &Around::default(), BASE + 500);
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
                    slack_id: (code != "noslack").then(|| format!("U{}", code.to_uppercase())),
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

    #[test]
    fn usernames_do_not_run_out() {
        let conn = db::open(":memory:").unwrap();
        for n in 1..=150 {
            let name = free_username(&conn, "hacker").unwrap();
            match n {
                1 => assert_eq!(name, "hacker"),
                99 => assert_eq!(name, "hacker-99"),
                100.. => assert_eq!(name.len(), "hacker-".len() + 6, "{name}"),
                _ => {}
            }
            db::create_user(&conn, &name, &format!("t{n}"), 1).unwrap();
        }
    }

    #[tokio::test]
    async fn a_sign_in_on_an_old_address_moves_to_the_public_one() {
        let app = hc_app();
        let go = |uri: &'static str, host: &'static str| {
            let app = app.clone();
            async move {
                let req = Request::get(uri).header(header::HOST, host);
                let res = app.oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
                let loc = res.headers()[header::LOCATION]
                    .to_str()
                    .unwrap()
                    .to_string();
                (loc, res.headers().contains_key(header::SET_COOKIE))
            }
        };
        let (loc, cookie) = go("/auth/login", "old.example").await;
        assert_eq!(loc, "https://ember.example/auth/login?moved=1");
        assert!(!cookie);
        let (loc, _) = go("/auth/login?device=AB-CD", "old.example").await;
        assert_eq!(loc, "https://ember.example/auth/login?moved=1&device=AB-CD");
        // On the public address, or already moved once, sign-in starts.
        for (uri, host) in [
            ("/auth/login", "ember.example"),
            ("/auth/login?moved=1", "old.example"),
        ] {
            let (loc, cookie) = go(uri, host).await;
            assert!(
                !loc.starts_with("https://ember.example/auth/login"),
                "{loc}"
            );
            assert!(cookie);
        }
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

    async fn post_json(
        app: &Router,
        uri: &str,
        body: serde_json::Value,
    ) -> (StatusCode, serde_json::Value) {
        let res = app
            .clone()
            .oneshot(
                Request::post(uri)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
        )
    }

    #[tokio::test]
    async fn terminal_sign_in_hands_the_token_to_the_terminal_once() {
        let app = hc_app();
        let (st, v) = post_json(&app, "/api/device/start", serde_json::json!({})).await;
        assert_eq!(st, StatusCode::OK);
        let dc = v["device_code"].as_str().unwrap().to_string();
        let uc = v["user_code"].as_str().unwrap().to_string();
        assert!(v["verification_url"]
            .as_str()
            .unwrap()
            .ends_with(&format!("device={uc}")));

        let poll = serde_json::json!({ "device_code": dc });
        assert_eq!(
            post_json(&app, "/api/device/poll", poll.clone()).await.0,
            StatusCode::ACCEPTED
        );

        // The browser opens the link: it gets a page to check the code on,
        // not a redirect to Hack Club.
        let res = app
            .clone()
            .oneshot(
                Request::get(format!("/auth/login?device={uc}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let confirm_cookie = res.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        let html = String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec())
            .unwrap();
        assert!(html.contains(&uc));
        let nonce = html
            .split("name=nonce value='")
            .nth(1)
            .unwrap()
            .split('\'')
            .next()
            .unwrap()
            .to_string();

        let post_confirm = |cookie: Option<String>, nonce: String| {
            let app = app.clone();
            let uc = uc.clone();
            async move {
                let mut req = Request::post("/auth/login/device")
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
                if let Some(c) = cookie {
                    req = req.header(header::COOKIE, c);
                }
                app.oneshot(
                    req.body(Body::from(format!("code={uc}&nonce={nonce}")))
                        .unwrap(),
                )
                .await
                .unwrap()
            }
        };
        // No cookie (a form posted from another site) or a wrong nonce: refused.
        assert_eq!(
            post_confirm(None, nonce.clone()).await.status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            post_confirm(Some(confirm_cookie.clone()), "wrong".into())
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );
        let res = post_confirm(Some(confirm_cookie), nonce).await;
        // A page that moves on, not a redirect: `form-action 'self'` would
        // block a redirect from this form to Hack Club.
        assert_eq!(res.status(), StatusCode::OK);
        assert!(res.headers().get(header::LOCATION).is_none());
        assert_eq!(res.headers()["content-security-policy"], CSP);
        let cookie = res.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        let page = String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec())
            .unwrap();
        let refresh = "content=\"0;url=https://auth.example/authorize?state=";
        let state = page.split(refresh).nth(1).unwrap();
        let state = state.split('"').next().unwrap().to_string();
        let (status, page) = finish_login(
            &app,
            &format!("/auth/callback?code=c1&state={state}"),
            &cookie,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            !page.contains("--token"),
            "token must not be shown in the browser"
        );

        let (st, v) = post_json(&app, "/api/device/poll", poll.clone()).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(v["token"].as_str().unwrap().len(), 64);
        // Handed over once.
        assert_eq!(
            post_json(&app, "/api/device/poll", poll).await.0,
            StatusCode::GONE
        );
    }

    #[tokio::test]
    async fn terminal_sign_in_rejects_unknown_codes() {
        let app = hc_app();
        let res = app
            .clone()
            .oneshot(
                Request::get("/auth/login?device=NOPE-NOPE")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        let (st, _) = post_json(
            &app,
            "/api/device/poll",
            serde_json::json!({"device_code": "x"}),
        )
        .await;
        assert_eq!(st, StatusCode::GONE);
    }

    #[tokio::test]
    async fn sign_in_stores_the_slack_id_and_keeps_it() {
        let state = AppState::new(db::open(":memory:").unwrap(), false)
            .with_hackclub(Arc::new(FakeHackClub), "https://ember.example/");
        let app = router(state.clone());
        let (st, cookie) = start_login(&app).await;
        let uri = format!("/auth/callback?code=c1&state={st}");
        assert_eq!(finish_login(&app, &uri, &cookie).await.0, StatusCode::OK);
        let found = {
            let conn = db::lock(&state.conn);
            db::user_by_identifier(&conn, "UC1").unwrap()
        };
        assert_eq!(found.map(|f| f.1).as_deref(), Some("luke"));

        // An account made before Slack ids were stored gets one at its next sign-in.
        {
            let conn = db::lock(&state.conn);
            conn.execute("UPDATE users SET slack_id = NULL", [])
                .unwrap();
            assert!(db::user_for_slack(&conn, "UC1").unwrap().is_none());
        }
        let (st, cookie) = start_login(&app).await;
        let uri = format!("/auth/callback?code=c1&state={st}");
        finish_login(&app, &uri, &cookie).await;
        let conn = db::lock(&state.conn);
        assert!(db::user_for_slack(&conn, "UC1").unwrap().is_some());
        // A sign-in with no Slack id never erases the stored one.
        db::set_slack_id(&conn, 1, None).unwrap();
        assert!(db::user_for_slack(&conn, "UC1").unwrap().is_some());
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
            sync(json!([day("a", 40_000)])),
        )
        .await;
        assert_eq!(code, StatusCode::OK);
        // A second computer's project may overlap the first, up to twice what
        // has passed today in all, but a third can't push past that...
        let (code, body) = call(
            &app,
            "POST",
            "/api/sync",
            Some(&t),
            sync(json!([day("b", 40_000)])),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{body}");
        let (code, body) = call(
            &app,
            "POST",
            "/api/sync",
            Some(&t),
            sync(json!([day("c", 40_000)])),
        )
        .await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{body}");
        // ...but replacing the same project's row is fine.
        let (code, _) = call(
            &app,
            "POST",
            "/api/sync",
            Some(&t),
            sync(json!([day("a", 45_000)])),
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

    const HB: &str = "/api/hackatime/v1/users/current/heartbeats";
    const HB_BULK: &str = "/api/hackatime/v1/users/current/heartbeats.bulk";

    /// POST with an exact `Authorization` header value.
    async fn post_hb(
        app: &Router,
        uri: &str,
        auth: Option<&str>,
        body: serde_json::Value,
    ) -> (StatusCode, serde_json::Value) {
        let mut req = Request::builder()
            .method("POST")
            .uri(uri)
            .header("content-type", "application/json");
        if let Some(a) = auth {
            req = req.header("authorization", a);
        }
        let res = app
            .clone()
            .oneshot(req.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        let v = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| json!(String::from_utf8_lossy(&bytes)));
        (status, v)
    }

    fn basic(token: &str) -> String {
        format!("Basic {}", heartbeats::base64_encode(token.as_bytes()))
    }

    /// 23:00 UTC yesterday: after the account was made (with its day of
    /// slack) and a long way from midnight for the next 50 minutes.
    fn base_time() -> f64 {
        ((now() / 86_400) * 86_400 - 3_600) as f64
    }

    fn beat(offset: f64, project: &str) -> serde_json::Value {
        json!({"time": base_time() + offset, "project": project, "category": "coding",
               "entity": "/home/luke/secret/main.rs", "type": "file", "is_write": true,
               "lineno": 7, "branch": "feature-x"})
    }

    async fn editor_secs(app: &Router, name: &str) -> i64 {
        let (_, body) = call(
            app,
            "GET",
            &format!("/api/users/{name}?days=3"),
            None,
            json!(null),
        )
        .await;
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        v["editor_secs"].as_i64().unwrap()
    }

    #[tokio::test]
    async fn heartbeats_take_basic_and_bearer_and_refuse_bad_keys() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let (code, v) = post_hb(&app, HB, Some(&basic(&token)), beat(0.0, "game")).await;
        assert_eq!(code, StatusCode::ACCEPTED, "{v}");
        assert_eq!(v["data"]["project"], "game");
        let (code, _) = post_hb(
            &app,
            HB,
            Some(&format!("Bearer {token}")),
            beat(30.0, "game"),
        )
        .await;
        assert_eq!(code, StatusCode::ACCEPTED);
        // The plain WakaTime path works too.
        let (code, _) = post_hb(
            &app,
            "/api/v1/users/current/heartbeats",
            Some(&basic(&token)),
            beat(60.0, "game"),
        )
        .await;
        assert_eq!(code, StatusCode::ACCEPTED);
        for auth in [
            Some(basic("wrong").as_str()),
            Some("Bearer wrong"),
            Some("Basic !!"),
            None,
        ] {
            let (code, _) = post_hb(&app, HB, auth, beat(0.0, "game")).await;
            assert_eq!(code, StatusCode::UNAUTHORIZED, "{auth:?}");
        }
        let (code, _) = post_hb(
            &app,
            HB_BULK,
            Some(&basic("wrong")),
            json!([beat(0.0, "game")]),
        )
        .await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn bulk_heartbeats_answer_one_pair_each_and_roll_up() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let beats = json!([beat(0.0, "game"), beat(60.0, "game"), beat(120.0, "site")]);
        let (code, v) = post_hb(&app, HB_BULK, Some(&basic(&token)), beats).await;
        assert_eq!(code, StatusCode::CREATED, "{v}");
        let responses = v["responses"].as_array().unwrap();
        assert_eq!(responses.len(), 3);
        assert!(responses.iter().all(|r| r[1] == 201));
        // game: 60 + 60. site is the newest beat, so it is worth nothing yet.
        assert_eq!(editor_secs(&app, "luke").await, 120);
        let (_, body) = call(&app, "GET", "/api/users/luke?days=3", None, json!(null)).await;
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(
            v["editor_projects"][0],
            json!({"project": "game", "secs": 120})
        );
        assert_eq!(v["total_credited_secs"], 0, "ledger time is separate");
    }

    #[tokio::test]
    async fn bulk_over_a_thousand_is_refused() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let many: Vec<_> = (0..1001).map(|i| beat(i as f64, "game")).collect();
        let (code, _) = post_hb(&app, HB_BULK, Some(&basic(&token)), json!(many)).await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
        let (code, _) = post_hb(&app, HB_BULK, Some(&basic(&token)), json!([])).await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
        let many: Vec<_> = (0..1000).map(|i| beat(i as f64, "game")).collect();
        let (code, _) = post_hb(&app, HB_BULK, Some(&basic(&token)), json!(many)).await;
        assert_eq!(code, StatusCode::CREATED);
    }

    #[tokio::test]
    async fn resent_heartbeats_are_not_counted_twice() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let beats = json!([beat(0.0, "game"), beat(60.0, "game"), beat(100.0, "game")]);
        for _ in 0..3 {
            let (code, _) = post_hb(&app, HB_BULK, Some(&basic(&token)), beats.clone()).await;
            assert_eq!(code, StatusCode::CREATED);
        }
        assert_eq!(editor_secs(&app, "luke").await, 100);
        // Same time in another project is a different heartbeat.
        post_hb(&app, HB, Some(&basic(&token)), beat(100.0, "other")).await;
        assert_eq!(editor_secs(&app, "luke").await, 100);
    }

    #[tokio::test]
    async fn two_minute_rule_and_late_arrivals() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        // Offsets 0, 60, 120 are close together; 1000 is after a long break.
        let beats = json!([
            beat(0.0, "a"),
            beat(60.0, "a"),
            beat(120.0, "a"),
            beat(1000.0, "a")
        ]);
        post_hb(&app, HB_BULK, Some(&basic(&token)), beats).await;
        assert_eq!(editor_secs(&app, "luke").await, 60 + 60 + 120);
        // A beat that arrives late, from the middle of the break, splits it.
        post_hb(&app, HB, Some(&basic(&token)), beat(200.0, "a")).await;
        assert_eq!(editor_secs(&app, "luke").await, 60 + 60 + 80 + 120);
    }

    #[tokio::test]
    async fn ai_heartbeats_are_not_counted() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let mut ai = beat(0.0, "game");
        ai["category"] = json!("ai coding");
        let mut ai_two = beat(60.0, "game");
        ai_two["category"] = json!("ai coding");
        ai_two["ai_model"] = json!("claude");
        let (code, v) = post_hb(
            &app,
            HB_BULK,
            Some(&basic(&token)),
            json!([ai, ai_two, beat(600.0, "game")]),
        )
        .await;
        assert_eq!(code, StatusCode::CREATED);
        // Answered as saved, so plugins don't retry.
        assert!(v["responses"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r[1] == 201));
        assert_eq!(editor_secs(&app, "luke").await, 0);
        let (code, _) = post_hb(&app, HB, Some(&basic(&token)), ai).await;
        assert_eq!(code, StatusCode::ACCEPTED);
    }

    #[tokio::test]
    async fn entity_lineno_and_branch_are_never_stored() {
        let state = AppState::new(db::open(":memory:").unwrap(), true);
        let app = router(state.clone());
        let token = signup_token(&app, "luke").await;
        post_hb(
            &app,
            HB_BULK,
            Some(&basic(&token)),
            json!([beat(0.0, "game"), beat(60.0, "game")]),
        )
        .await;
        let conn = state.conn.lock().unwrap();
        let columns: Vec<String> = conn
            .prepare("SELECT name FROM pragma_table_info('heartbeats')")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(
            columns,
            ["user_id", "time_ms", "project", "category", "is_write"]
        );
        let rows: Vec<String> = conn
            .prepare("SELECT project || category || time_ms || is_write FROM heartbeats")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(rows.len(), 2);
        let all = rows.join(" ");
        for secret in ["secret", "main.rs", "feature-x", "/home"] {
            assert!(!all.contains(secret), "{secret} was stored");
        }
    }

    #[tokio::test]
    async fn future_and_too_old_times_are_refused() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let at = |t: i64| json!({"time": t, "project": "game", "category": "coding"});
        let (new, old) = (now(), 0);
        for t in [new + 3_600, new + 86_400, old, new - 10 * 86_400] {
            let (code, _) = post_hb(&app, HB, Some(&basic(&token)), at(t)).await;
            assert_eq!(code, StatusCode::BAD_REQUEST, "{t}");
        }
        // In bulk, the bad ones are answered 400 and the good one is kept.
        let (code, v) = post_hb(
            &app,
            HB_BULK,
            Some(&basic(&token)),
            json!([at(new + 3_600), at(new - 60), at(new - 3 * 86_400)]),
        )
        .await;
        assert_eq!(code, StatusCode::CREATED);
        let codes: Vec<_> = v["responses"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r[1].clone())
            .collect();
        assert_eq!(codes, [400, 201, 400]);
        // Five minutes ahead (clock drift) and just under a day before the
        // account existed are fine.
        let (code, _) = post_hb(&app, HB, Some(&basic(&token)), at(new + 240)).await;
        assert_eq!(code, StatusCode::ACCEPTED);
        let (code, _) = post_hb(&app, HB, Some(&basic(&token)), at(new - 86_000)).await;
        assert_eq!(code, StatusCode::ACCEPTED);
    }

    #[tokio::test]
    async fn heartbeats_have_their_own_rate_limit() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let mut codes = Vec::new();
        for i in 0..125 {
            let (code, _) = post_hb(&app, HB, Some(&basic(&token)), beat(i as f64, "game")).await;
            codes.push(code);
        }
        assert_eq!(codes[119], StatusCode::ACCEPTED);
        assert_eq!(codes[124], StatusCode::TOO_MANY_REQUESTS);
    }

    #[tokio::test]
    async fn profile_page_shows_editor_time_on_its_own_line() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let (_, html) = call(&app, "GET", "/u/luke", None, json!(null)).await;
        assert!(!html.contains("Editor time from WakaTime plugins"));
        let beats = json!([
            beat(0.0, "my<game>"),
            beat(60.0, "my<game>"),
            beat(100.0, "my<game>")
        ]);
        post_hb(&app, HB_BULK, Some(&basic(&token)), beats).await;
        let (_, html) = call(&app, "GET", "/u/luke?days=3", None, json!(null)).await;
        assert!(
            html.contains("Editor time from WakaTime plugins:</strong> 1m"),
            "{html}"
        );
        assert!(html.contains("my&lt;game&gt;"));
    }

    const BAR: &str = "/api/hackatime/v1/users/current/statusbar/today";

    async fn get_bar(
        app: &Router,
        uri: &str,
        auth: Option<&str>,
    ) -> (StatusCode, serde_json::Value) {
        let mut req = Request::builder().method("GET").uri(uri);
        if let Some(a) = auth {
            req = req.header("authorization", a);
        }
        let res = app
            .clone()
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(json!(null)),
        )
    }

    /// Editor time today without going through the request window: `minutes`
    /// of heartbeats a minute apart, from the start of today (UTC).
    fn add_editor_minutes(state: &AppState, name: &str, minutes: i64) {
        let mut conn = db::lock(&state.conn);
        let user = db::user_id(&conn, name).unwrap().unwrap();
        let start = (now() / 86_400) * 86_400 * 1000;
        let beats: Vec<_> = (0..=minutes)
            .map(|i| heartbeats::Beat {
                time_ms: start + i * 60_000,
                project: "game".into(),
                category: "coding".into(),
                is_write: false,
            })
            .collect();
        db::save_heartbeats(&mut conn, user, &beats).unwrap();
    }

    #[tokio::test]
    async fn statusbar_shows_both_times_and_total_is_the_larger() {
        let state = AppState::new(db::open(":memory:").unwrap(), true);
        let app = router(state.clone());
        let token = signup_token(&app, "luke").await;
        let (code, v) = get_bar(&app, BAR, Some(&basic(&token))).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(
            v["data"]["grand_total"],
            json!({"text": "0m", "total_seconds": 0})
        );

        add_editor_minutes(&state, "luke", 45);
        let (_, v) = get_bar(&app, BAR, Some(&basic(&token))).await;
        assert_eq!(
            v["data"]["grand_total"],
            json!({"text": "45m editor", "total_seconds": 2700})
        );

        let (code, _) = call(
            &app,
            "POST",
            "/api/sync",
            Some(&token),
            json!({"ledger_entries": 1, "ledger_head": HEAD, "days": [day("game", 4800)]}),
        )
        .await;
        assert_eq!(code, StatusCode::OK);
        let bearer = format!("Bearer {token}");
        for uri in [BAR, "/api/v1/users/current/statusbar/today"] {
            let (code, v) = get_bar(&app, uri, Some(&bearer)).await;
            assert_eq!(code, StatusCode::OK, "{uri}");
            assert_eq!(
                v["data"]["grand_total"],
                json!({"text": "1h 20m AI-assisted \u{b7} 45m editor", "total_seconds": 4800}),
                "the larger of the two, never the sum"
            );
        }
        // Editor time bigger than ledger time wins.
        add_editor_minutes(&state, "luke", 120);
        let (_, v) = get_bar(&app, BAR, Some(&basic(&token))).await;
        assert_eq!(v["data"]["grand_total"]["total_seconds"], 7200);
    }

    #[tokio::test]
    async fn statusbar_needs_a_good_key() {
        let app = app();
        signup_token(&app, "luke").await;
        for auth in [Some(basic("wrong")), Some("Bearer wrong".to_string()), None] {
            let (code, _) = get_bar(&app, BAR, auth.as_deref()).await;
            assert_eq!(code, StatusCode::UNAUTHORIZED, "{auth:?}");
        }
    }

    #[tokio::test]
    async fn statusbar_has_its_own_rate_limit() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let mut codes = Vec::new();
        for _ in 0..65 {
            codes.push(get_bar(&app, BAR, Some(&basic(&token))).await.0);
        }
        assert_eq!(codes[59], StatusCode::OK);
        assert_eq!(codes[64], StatusCode::TOO_MANY_REQUESTS);
        // Heartbeats are counted separately.
        let (code, _) = post_hb(&app, HB, Some(&basic(&token)), beat(0.0, "game")).await;
        assert_eq!(code, StatusCode::ACCEPTED);
    }

    #[tokio::test]
    async fn a_heartbeat_request_prunes_old_rows_but_keeps_editor_days() {
        let state = AppState::new(db::open(":memory:").unwrap(), true);
        let app = router(state.clone());
        let token = signup_token(&app, "luke").await;
        let old_ms = (now() - 60 * 86_400) * 1000;
        {
            let conn = db::lock(&state.conn);
            conn.execute(
                "INSERT INTO heartbeats VALUES (1, ?1, 'old', 'coding', 0)",
                [old_ms],
            )
            .unwrap();
            // The editor time the old heartbeat earned on its day.
            conn.execute(
                "INSERT INTO editor_days VALUES (1, 'old', ?1, 600)",
                [ember_core::utc_date(old_ms / 1000)],
            )
            .unwrap();
        }
        let (code, _) = post_hb(&app, HB, Some(&basic(&token)), beat(0.0, "game")).await;
        assert_eq!(code, StatusCode::ACCEPTED);
        let conn = db::lock(&state.conn);
        let count = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(
            count("SELECT COUNT(*) FROM heartbeats WHERE project = 'old'"),
            0
        );
        assert_eq!(
            count("SELECT COUNT(*) FROM heartbeats WHERE project = 'game'"),
            1
        );
        // Saving a heartbeat re-counts the day of the one before it, so the
        // number can change, but the day must stay.
        assert_eq!(
            count("SELECT COUNT(*) FROM editor_days WHERE project = 'old'"),
            1
        );
    }

    /// Sync one row on `date` (and an offset, when given).
    async fn sync_day(
        app: &Router,
        token: &str,
        date: &str,
        project: &str,
        secs: i64,
        zone: Option<(i32, i64)>,
    ) -> StatusCode {
        let mut row = day(project, secs);
        row["date"] = json!(date);
        let mut body = json!({"ledger_entries": 1, "ledger_head": HEAD, "days": [row]});
        if let Some((minutes, from)) = zone {
            body["utc_offset_minutes"] = json!(minutes);
            body["window_from"] = json!(from);
        }
        call(app, "POST", "/api/sync", Some(token), body).await.0
    }

    async fn profile(app: &Router, name: &str) -> serde_json::Value {
        let (_, body) = call(
            app,
            "GET",
            &format!("/api/users/{name}?days=3"),
            None,
            json!(null),
        )
        .await;
        serde_json::from_str(&body).unwrap()
    }

    #[tokio::test]
    async fn the_last_seven_days_are_the_seven_the_chart_draws() {
        let (app, conn) = app_and_conn();
        let token = signup_token(&app, "luke").await;
        db::lock(&conn)
            .execute(
                "UPDATE users SET created_at = ?1",
                rusqlite::params![now() - 20 * 86_400],
            )
            .unwrap();
        let hour_on = |days_ago: i64| {
            let mut row = day("game", 3_600);
            row["date"] = json!(ember_core::utc_date(now() - days_ago * 86_400));
            row
        };
        // An hour on each of the last ten days.
        let rows: Vec<_> = (0..10).map(hour_on).collect();
        let body = json!({"ledger_entries": 1, "ledger_head": HEAD, "days": rows});
        let (code, body) = call(&app, "POST", "/api/sync", Some(&token), body).await;
        assert_eq!(code, StatusCode::OK, "{body}");
        let (_, html) = call(&app, "GET", "/u/luke", None, json!(null)).await;
        assert!(
            html.contains("<strong>7h 00m</strong> in the last 7 days"),
            "{html}"
        );
        for days in [1, 7, 9] {
            let uri = format!("/api/users/luke?days={days}");
            let (_, body) = call(&app, "GET", &uri, None, json!(null)).await;
            let v: serde_json::Value = serde_json::from_str(&body).unwrap();
            assert_eq!(v["total_credited_secs"], days * 3_600, "{days} days");
            let uri = format!("/api/users/luke/projects/game?days={days}");
            let (_, body) = call(&app, "GET", &uri, None, json!(null)).await;
            let v: serde_json::Value = serde_json::from_str(&body).unwrap();
            assert_eq!(v["daily"].as_array().unwrap().len() as i64, days);
        }
    }

    #[test]
    fn local_days_at_the_edges_of_the_world() {
        let ts = 1_796_360_508; // 2026-12-04 05:01 UTC
        assert_eq!(local_date(ts, 0), "2026-12-04");
        assert_eq!(local_date(ts, 14 * 60), "2026-12-04"); // 19:01 there
        assert_eq!(local_date(ts, -12 * 60), "2026-12-03"); // 17:01 the day before
        let (from, to) = local_day_ms(ts, 14 * 60);
        assert_eq!(to - from, 86_400_000);
        assert_eq!(from / 1000, 1_796_342_400 - 14 * 3600); // 00:00 at +14:00
        let (from, _) = local_day_ms(ts, -12 * 60);
        assert_eq!(from / 1000, 1_796_256_000 + 12 * 3600); // 00:00 on the 3rd at -12:00
        assert_eq!(zone_label(0), "UTC");
        assert_eq!(zone_label(840), "UTC+14");
        assert_eq!(zone_label(-720), "UTC-12");
        assert_eq!(zone_label(330), "UTC+5:30");
        assert_eq!(zone_label(-210), "UTC-3:30");
    }

    #[tokio::test]
    async fn today_is_the_users_own_day() {
        let app = app();
        let utc_today = ember_core::utc_date(now());
        let mut differing = 0;
        for (name, minutes) in [("kiri", 840), ("baker", -720), ("plain", 0)] {
            let token = signup_token(&app, name).await;
            let local = local_date(now(), minutes);
            // A row for the user's own today counts as today. A row for UTC's
            // today only does when the two days are the same day.
            assert_eq!(
                sync_day(&app, &token, &local, "game", 600, Some((minutes, 0))).await,
                StatusCode::OK
            );
            let v = profile(&app, name).await;
            assert_eq!(v["utc_offset_minutes"], minutes);
            assert_eq!(v["today_credited_secs"], 600, "{name}");
            if local != utc_today {
                differing += 1;
            }
        }
        // +14 and -12 are 26 hours apart: at least one is on another date than UTC.
        assert!(differing >= 1);
    }

    #[tokio::test]
    async fn without_an_offset_today_is_utc() {
        let app = app();
        let token = signup_token(&app, "old").await;
        // An older client sends no offset at all.
        assert_eq!(
            sync_day(&app, &token, &today(), "game", 600, None).await,
            StatusCode::OK
        );
        let v = profile(&app, "old").await;
        assert_eq!(v["utc_offset_minutes"], 0);
        assert_eq!(v["today_credited_secs"], 600);
        let (_, html) = call(&app, "GET", "/u/old", None, json!(null)).await;
        assert!(html.contains("today (UTC)"), "{html}");
    }

    #[tokio::test]
    async fn offsets_outside_the_real_range_are_refused() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        for bad in [841, -721, 5000] {
            let code = sync_day(&app, &token, &today(), "game", 60, Some((bad, 0))).await;
            assert_eq!(code, StatusCode::BAD_REQUEST, "{bad}");
        }
        for ok in [840, -720] {
            let local = local_date(now(), ok);
            let code = sync_day(&app, &token, &local, "game", 60, Some((ok, 0))).await;
            assert_eq!(code, StatusCode::OK, "{ok}");
        }
    }

    #[tokio::test]
    async fn project_page_and_html_use_the_users_day() {
        let app = app();
        let token = signup_token(&app, "kiri").await;
        let local = local_date(now(), 840);
        sync_day(&app, &token, &local, "game", 900, Some((840, 0))).await;
        let (code, body) = call(
            &app,
            "GET",
            "/api/users/kiri/projects/game",
            None,
            json!(null),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{body}");
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["today_credited_secs"], 900);
        assert_eq!(v["utc_offset_minutes"], 840);
        let (_, html) = call(&app, "GET", "/u/kiri/game", None, json!(null)).await;
        assert!(html.contains("today (UTC+14)"), "{html}");
        let (_, html) = call(&app, "GET", "/u/kiri", None, json!(null)).await;
        assert!(html.contains("today (UTC+14)"), "{html}");
    }

    #[tokio::test]
    async fn statusbar_uses_the_users_day_for_both_kinds_of_time() {
        for minutes in [840, -720] {
            let state = AppState::new(db::open(":memory:").unwrap(), true);
            let app = router(state.clone());
            let token = signup_token(&app, "luke").await;
            let local = local_date(now(), minutes);
            sync_day(&app, &token, &local, "game", 3000, Some((minutes, 0))).await;
            {
                // Eleven heartbeats a minute apart, starting at the user's midnight.
                let mut conn = db::lock(&state.conn);
                let user = db::user_id(&conn, "luke").unwrap().unwrap();
                let start = local_day_ms(now(), minutes).0;
                let beats: Vec<_> = (0..=10)
                    .map(|i| heartbeats::Beat {
                        time_ms: start + i * 60_000,
                        project: "game".into(),
                        category: "coding".into(),
                        is_write: false,
                    })
                    .collect();
                db::save_heartbeats(&mut conn, user, &beats).unwrap();
            }
            let (code, v) = get_bar(&app, BAR, Some(&basic(&token))).await;
            assert_eq!(code, StatusCode::OK);
            assert_eq!(
                v["data"]["grand_total"],
                json!({"text": "50m AI-assisted \u{b7} 10m editor", "total_seconds": 3000}),
                "{minutes}"
            );
            assert_eq!(profile(&app, "luke").await["editor_today_secs"], 600);
        }
    }

    #[tokio::test]
    async fn changing_offset_replaces_the_window_instead_of_doubling_it() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        // Old client: UTC days.
        assert_eq!(
            sync_day(&app, &token, &today(), "game", 600, None).await,
            StatusCode::OK
        );
        // New client at an offset whose date differs from UTC's.
        let minutes = if local_date(now(), 840) != today() {
            840
        } else {
            -720
        };
        let local = local_date(now(), minutes);
        assert_ne!(local, today());
        let from = (now() / 86_400) * 86_400 - 86_400;
        assert_eq!(
            sync_day(&app, &token, &local, "game", 600, Some((minutes, from))).await,
            StatusCode::OK
        );
        let v = profile(&app, "luke").await;
        assert_eq!(v["total_credited_secs"], 600, "same time, counted once");
        assert_eq!(v["today_credited_secs"], 600);
        // Same offset again: ordinary replace, nothing is deleted.
        assert_eq!(
            sync_day(&app, &token, &local, "other", 300, Some((minutes, from))).await,
            StatusCode::OK
        );
        assert_eq!(profile(&app, "luke").await["total_credited_secs"], 900);
    }

    #[tokio::test]
    async fn a_username_in_any_case_finds_every_public_page() {
        let app = app();
        let token = signup_token(&app, "Luke").await; // stored as "luke"
        sync_day(&app, &token, &today(), "Game", 600, None).await;
        for page in [
            "/u/Luke",
            "/u/LUKE/Game",
            "/recap/Luke",
            "/api/users/Luke",
            "/api/users/Luke/stats",
            "/api/users/Luke/blocks",
            "/api/users/Luke/live",
            "/api/users/Luke/projects/Game",
        ] {
            let req = Request::get(page).body(Body::empty()).unwrap();
            let code = app.clone().oneshot(req).await.unwrap().status();
            assert_eq!(code, StatusCode::OK, "{page}");
        }
        // The page shows and links the name as it is stored.
        let (_, html) = call(&app, "GET", "/u/Luke", None, json!(null)).await;
        assert!(html.contains("/u/luke/Game"), "{html}");
        // A project's name keeps its case: "game" is another project.
        let (code, _) = call(&app, "GET", "/u/luke/game", None, json!(null)).await;
        let (nope, _) = call(&app, "GET", "/u/luke/nothing", None, json!(null)).await;
        assert_eq!(code, nope);
    }

    // ---- RT-09: day rows are the client's word ----

    fn limits(offset_minutes: i32, created_ago: i64) -> DayLimits {
        DayLimits {
            offset_minutes,
            created: now() - created_ago,
            now: now(),
        }
    }

    #[test]
    fn a_date_holds_only_the_time_that_has_passed() {
        // The test clock reads 13:30 UTC.
        let l = limits(0, 0);
        assert_eq!(l.allowed(&today()), 13 * 3600 + 1800 + SLACK);
        // Yesterday: only from one day before the account existed (13:30).
        let yesterday = ember_core::utc_date(now() - 86_400);
        assert_eq!(l.allowed(&yesterday), 86_400 - (13 * 3600 + 1800));
        // Older days and tomorrow hold nothing.
        assert_eq!(l.allowed(&ember_core::utc_date(now() - 2 * 86_400)), 0);
        assert_eq!(l.allowed(&ember_core::utc_date(now() + 86_400)), 0);
        // An older account has whole past days.
        assert_eq!(limits(0, 30 * 86_400).allowed(&yesterday), 86_400);
        // At +14:00 it is 03:30 the next morning; the date is the UTC tomorrow.
        let east = limits(840, 0);
        let tomorrow = ember_core::utc_date(now() + 86_400);
        assert_eq!(east.latest_date(), tomorrow);
        assert_eq!(east.allowed(&tomorrow), 3 * 3600 + 1800 + SLACK);
        // At -12:00 it is 01:30 on the same date, and UTC's tomorrow is refused.
        let west = limits(-720, 0);
        assert_eq!(west.latest_date(), today());
        assert_eq!(west.allowed(&today()), 3600 + 1800 + SLACK);
    }

    #[tokio::test]
    async fn a_fresh_account_cannot_store_more_than_a_day_in_one_request() {
        let app = app();
        let token = signup_token(&app, "mallory").await;
        let date = |back: i64| ember_core::utc_date(now() - back * 86_400);
        let row = |back: i64, secs: i64| {
            let mut r = day("p", secs);
            r["date"] = json!(date(back));
            r
        };
        let send = |days: serde_json::Value| json!({"ledger_entries": 1, "ledger_head": HEAD, "days": days});
        // 24 h on each of three days: refused.
        let (code, _) = call(
            &app,
            "POST",
            "/api/sync",
            Some(&token),
            send(json!([row(2, 86_400), row(1, 86_400), row(0, 86_400)])),
        )
        .await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
        // One second more than today holds: refused. Exactly what it holds: fine.
        let today_max = 13 * 3600 + 1800 + SLACK;
        let (code, _) = call(
            &app,
            "POST",
            "/api/sync",
            Some(&token),
            send(json!([row(0, today_max + 1)])),
        )
        .await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
        let yesterday_max = 86_400 - (13 * 3600 + 1800);
        let (code, body) = call(
            &app,
            "POST",
            "/api/sync",
            Some(&token),
            send(json!([row(0, today_max), row(1, yesterday_max)])),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{body}");
        let (_, body) = call(&app, "GET", "/api/users/mallory?days=3", None, json!(null)).await;
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        // Together that is a day and five minutes of slack, never 72 h.
        assert_eq!(v["total_credited_secs"], today_max + yesterday_max);
        assert!(today_max + yesterday_max <= 86_400 + SLACK);
        // A second project (a second computer) can overlap, but nothing past
        // twice the time that has passed: a date is never more than two devices'
        // worth.
        let mut other = day("q", today_max);
        other["date"] = json!(today());
        let (code, _) = call(
            &app,
            "POST",
            "/api/sync",
            Some(&token),
            send(json!([other])),
        )
        .await;
        assert_eq!(code, StatusCode::OK);
        let mut third = day("r", 1);
        third["date"] = json!(today());
        let (code, _) = call(
            &app,
            "POST",
            "/api/sync",
            Some(&token),
            send(json!([third])),
        )
        .await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn tomorrow_is_only_allowed_where_it_is_tomorrow() {
        let app = app();
        let tomorrow = ember_core::utc_date(now() + 86_400);
        for (name, minutes, ok) in [
            ("utc", 0, false),
            ("baker", -720, false),
            ("kiri", 840, true),
        ] {
            let token = signup_token(&app, name).await;
            let mut row = day("p", 60);
            row["date"] = json!(tomorrow);
            let (code, body) = call(
                &app,
                "POST",
                "/api/sync",
                Some(&token),
                json!({"ledger_entries": 1, "ledger_head": HEAD, "utc_offset_minutes": minutes,
                       "days": [row]}),
            )
            .await;
            let want = if ok {
                StatusCode::OK
            } else {
                StatusCode::BAD_REQUEST
            };
            assert_eq!(code, want, "{name}: {body}");
        }
    }

    #[tokio::test]
    async fn a_receipt_window_before_the_account_existed_is_refused() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let (mut r, _) = receipt_json();
        r["from"] = json!(now() - 3 * 86_400);
        r["to"] = json!(now() - 2 * 86_400);
        let (code, body) = call(&app, "POST", "/api/submissions", Some(&token), r).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{body}");
        assert!(body.contains("before this account existed"), "{body}");
    }

    /// Who owns a log: whoever synced it first. Same-second syncs are ordered.
    #[test]
    fn the_first_account_to_sync_a_log_owns_it() {
        assert_eq!(owner(Some((5, 1)), Some((9, 2))), Owner::Me);
        assert_eq!(owner(Some((9, 2)), Some((5, 1))), Owner::Them);
        assert_eq!(owner(Some((5, 2)), Some((5, 1))), Owner::Them);
        assert_eq!(owner(Some((5, 1)), Some((5, 2))), Owner::Me);
        assert_eq!(owner(Some((5, 1)), None), Owner::Me);
        assert_eq!(owner(None, Some((5, 1))), Owner::Them);
        assert_eq!(owner(None, None), Owner::Neither);
        assert_eq!(owner(Some((5, 1)), Some((5, 1))), Owner::Neither);
    }

    /// An honest user with two computers, each with its own log and project:
    /// both can sync a busy day without being refused, and neither's log is
    /// treated as a copy of the other's (their chains share no hashes).
    #[tokio::test]
    async fn two_computers_with_their_own_logs_are_not_refused() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        // Laptop: 11 h so far today, in project `laptop`.
        let (code, body) = call(
            &app,
            "POST",
            "/api/sync",
            Some(&token),
            json!({"ledger_entries": 50, "ledger_head": HEAD, "days": [day("laptop", 40_000)]}),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{body}");
        // Desktop (a different log, a different head), working in parallel.
        let other = "1".repeat(64);
        let (code, body) = call(
            &app,
            "POST",
            "/api/sync",
            Some(&token),
            json!({"ledger_entries": 60, "ledger_head": other, "days": [day("desktop", 30_000)]}),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{body}");
        // Together they pass the time that has passed (13.5 h), but not twice it.
        let (_, body) = call(&app, "GET", "/api/users/luke?days=3", None, json!(null)).await;
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["total_credited_secs"], 70_000);
    }

    // ---- per-device sync ----

    /// A log of `n` human edits a minute apart from `base`, made by `tool`
    /// (so two computers' logs share times but not hashes).
    fn edits_log(base: i64, n: i64, tool: &str) -> Vec<ember_core::Entry> {
        use ember_core::{Entry, Event, EventKind};
        let mut ledger: Vec<Entry> = Vec::new();
        let mut ts = base;
        for i in 0..n {
            // 60 to 119 seconds apart, not evenly (even gaps look scripted).
            ts += if i == 0 { 0 } else { 60 + (i * 37) % 60 };
            let e = Event {
                session: None,
                ts,
                project: "game".into(),
                tool: tool.into(),
                kind: EventKind::HumanEdit,
                // Real edits differ in size (identical diffstats are flagged).
                diff: Some(ember_core::event::DiffStat {
                    added: 1 + (i as u32 * 7) % 9,
                    removed: (i as u32 * 3) % 5,
                    bytes: 80 + i as u64 * 13 + (i as u64 * 5) % 11,
                    files: 0,
                    secs: 0,
                }),
            };
            let next = Entry::next(ledger.last(), e);
            ledger.push(next);
        }
        ledger
    }

    async fn sync_device(
        app: &Router,
        token: &str,
        device: Option<&str>,
        ledger: &[ember_core::Entry],
        days: Vec<serde_json::Value>,
    ) -> (StatusCode, String) {
        let mut body = json!({
            "ledger_entries": ledger.len(),
            "ledger_head": ledger.last().unwrap().hash,
            "days": days,
        });
        if let Some(d) = device {
            body["device"] = json!(d);
        }
        call(app, "POST", "/api/sync", Some(token), body).await
    }

    #[tokio::test]
    async fn a_shorter_log_from_a_second_computer_is_accepted() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let base = now() - 7_200;
        let long = edits_log(base, 20, "laptop-tool");
        let short = edits_log(base, 5, "desktop-tool");
        let (code, body) = sync_device(&app, &token, Some("laptop"), &long, vec![]).await;
        assert_eq!(code, StatusCode::OK, "{body}");
        // Fewer entries than the laptop has, but it is another computer.
        let (code, body) = sync_device(&app, &token, Some("desktop"), &short, vec![]).await;
        assert_eq!(code, StatusCode::OK, "{body}");
        // Each computer's own log still can't shrink.
        let (code, _) = sync_device(&app, &token, Some("laptop"), &long[..10], vec![]).await;
        assert_eq!(code, StatusCode::CONFLICT);
        let (code, _) = sync_device(&app, &token, Some("desktop"), &short[..2], vec![]).await;
        assert_eq!(code, StatusCode::CONFLICT);
        // And each can grow.
        let (code, body) = sync_device(
            &app,
            &token,
            Some("desktop"),
            &edits_log(base, 8, "desktop-tool"),
            vec![],
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{body}");
    }

    #[tokio::test]
    async fn each_computer_replaces_only_its_own_day_rows() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let base = now() - 7_200;
        let a = edits_log(base, 3, "a");
        let b = edits_log(base, 4, "b");
        sync_device(&app, &token, Some("a"), &a, vec![day("game", 600)]).await;
        sync_device(&app, &token, Some("b"), &b, vec![day("game", 900)]).await;
        let (_, body) = call(&app, "GET", "/api/users/luke?days=3", None, json!(null)).await;
        assert_eq!(reply(&body)["total_credited_secs"], 1_500, "{body}");
        // Computer `a` syncs again with a new total: only its share changes.
        let a2 = edits_log(base, 6, "a");
        let (code, body) = sync_device(&app, &token, Some("a"), &a2, vec![day("game", 700)]).await;
        assert_eq!(code, StatusCode::OK, "{body}");
        let (_, body) = call(&app, "GET", "/api/users/luke?days=3", None, json!(null)).await;
        assert_eq!(reply(&body)["total_credited_secs"], 1_600, "{body}");
    }

    /// The same half hour worked on two computers (say a remote session
    /// open on both) counts as 30 minutes, not 60.
    #[tokio::test]
    async fn the_same_half_hour_on_two_computers_counts_once() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let base = now() - 7_200;
        let laptop = edits_log(base, 21, "laptop-tool");
        let desktop = edits_log(base, 21, "desktop-tool");
        assert_ne!(laptop[0].hash, desktop[0].hash);

        let mut verified = Vec::new();
        for (device, ledger) in [("laptop", &laptop), ("desktop", &desktop)] {
            let (code, body) = sync_device(&app, &token, Some(device), ledger, vec![]).await;
            assert_eq!(code, StatusCode::OK, "{body}");
            let mut r = receipt::build(ledger, "game", base, base + 3_000, vec![]);
            r.device = device.to_string();
            let seal: receipt::Seal = serde_json::from_value(reply(&body)["seal"].clone()).unwrap();
            r.attach_seals(&[seal]);
            let (code, text) = call(
                &app,
                "POST",
                "/api/submissions",
                Some(&token),
                serde_json::to_value(&r).unwrap(),
            )
            .await;
            assert_eq!(code, StatusCode::CREATED, "{text}");
            assert!(
                !reply(&text)["review"]["flags"]
                    .to_string()
                    .contains("Held out"),
                "an honest receipt is not held: {text}"
            );
            assert!(
                reply(&text)["review"]["notes"]
                    .to_string()
                    .contains("overlap")
                    == (device == "desktop")
            );
            assert!(!reply(&text)["review"]["flags"]
                .to_string()
                .contains("overlap"));
            let (_, profile) = call(&app, "GET", "/api/users/luke", None, json!(null)).await;
            verified.push(reply(&profile)["verified_secs"].as_i64().unwrap());
        }
        let alone = receipt::build(&laptop, "game", base, base + 3_000, vec![]).claimed_secs;
        assert!(
            (1_500..=2_100).contains(&alone),
            "about 30 minutes: {alone}"
        );
        assert_eq!(verified[0], alone, "the first computer counts in full");
        assert_eq!(
            verified[1], alone,
            "the second adds nothing for the same time"
        );
    }

    #[tokio::test]
    async fn a_client_with_no_device_is_the_default_device() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let base = now() - 7_200;
        let log = edits_log(base, 10, "t");
        // An old client sends no device; naming "default" is the same computer.
        let (code, body) = sync_device(&app, &token, None, &log, vec![]).await;
        assert_eq!(code, StatusCode::OK, "{body}");
        let (code, _) = sync_device(&app, &token, Some("default"), &log[..5], vec![]).await;
        assert_eq!(
            code,
            StatusCode::CONFLICT,
            "same device, so it can't shrink"
        );
        let (code, _) = sync_device(&app, &token, Some(""), &log[..5], vec![]).await;
        assert_eq!(code, StatusCode::CONFLICT, "an empty id is the default too");
        let (_, body) = call(&app, "GET", "/api/devices", Some(&token), json!(null)).await;
        let list = reply(&body)["devices"].as_array().unwrap().clone();
        assert_eq!(list.len(), 1, "{body}");
        assert_eq!(list[0]["device"], "default");
        assert_eq!(list[0]["entries"], 10);
    }

    #[tokio::test]
    async fn device_ids_must_be_plain_words() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let log = edits_log(now() - 7_200, 3, "t");
        for bad in ["a b", "x/y", "<b>", &"z".repeat(65), "é"] {
            let (code, _) = sync_device(&app, &token, Some(bad), &log, vec![]).await;
            assert_eq!(code, StatusCode::BAD_REQUEST, "{bad}");
        }
        let (code, body) = sync_device(&app, &token, Some(&"z".repeat(64)), &log, vec![]).await;
        assert_eq!(code, StatusCode::OK, "{body}");
    }

    #[tokio::test]
    async fn device_ids_are_private_and_in_the_export() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let other = signup_token(&app, "sam").await;
        let id = "0123456789abcdef0123456789abcdef";
        let log = edits_log(now() - 7_200, 4, "t");
        let (code, body) = sync_device(&app, &token, Some(id), &log, vec![day("game", 600)]).await;
        assert_eq!(code, StatusCode::OK, "{body}");
        assert!(!body.contains(id), "the sync reply doesn't echo it");

        // Nothing public shows it.
        for uri in [
            "/api/users/luke",
            "/api/users/luke/projects/game",
            "/api/users/luke/blocks",
            "/u/luke",
            "/u/luke/game",
            "/leaderboard",
            "/api/users",
        ] {
            let (_, text) = call(&app, "GET", uri, None, json!(null)).await;
            assert!(!text.contains(id), "{uri} shows a device id");
        }
        // The list needs the account's own token.
        let (code, _) = call(&app, "GET", "/api/devices", None, json!(null)).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);
        let (_, text) = call(&app, "GET", "/api/devices", Some(&other), json!(null)).await;
        assert!(!text.contains(id), "another account can't see it");
        let (code, text) = call(&app, "GET", "/api/devices", Some(&token), json!(null)).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(reply(&text)["devices"][0]["device"], id);

        // The account export has it, for the owner only.
        let (_, text) = call(&app, "GET", "/api/me/export", Some(&token), json!(null)).await;
        assert!(text.contains(id), "export lists the device");
        let v = reply(&text);
        assert_eq!(v["syncs"][0]["device"], id);
        assert_eq!(v["devices"][0]["device"], id);
        let (_, text) = call(&app, "GET", "/api/me/export", Some(&other), json!(null)).await;
        assert!(!text.contains(id));
    }

    // ---- device limits ----

    fn app_with_cap(cap: i64) -> Router {
        router(AppState::new(db::open(":memory:").unwrap(), true).with_max_devices(cap))
    }

    #[tokio::test]
    async fn the_default_cap_is_ten_computers() {
        assert_eq!(DEFAULT_MAX_DEVICES, 10);
        let app = app();
        let token = signup_token(&app, "luke").await;
        let base = now() - 7_200;
        for i in 0..10 {
            let log = edits_log(base, 3, &format!("t{i}"));
            let (code, body) =
                sync_device(&app, &token, Some(&format!("pc{i}")), &log, vec![]).await;
            assert_eq!(code, StatusCode::OK, "pc{i}: {body}");
        }
        // An 11th is refused, clearly.
        let log = edits_log(base, 3, "t10");
        let (code, body) = sync_device(&app, &token, Some("pc10"), &log, vec![]).await;
        assert_eq!(code, StatusCode::CONFLICT, "{body}");
        assert!(
            body.contains("10 computers") && body.contains("ember devices remove"),
            "{body}"
        );
        // The ten already there keep syncing.
        let log = edits_log(base, 5, "t3");
        let (code, body) = sync_device(&app, &token, Some("pc3"), &log, vec![]).await;
        assert_eq!(code, StatusCode::OK, "{body}");
    }

    #[tokio::test]
    async fn the_cap_is_per_account_and_configurable() {
        let app = app_with_cap(2);
        let a = signup_token(&app, "luke").await;
        let b = signup_token(&app, "sam").await;
        let log = edits_log(now() - 7_200, 3, "t");
        for (token, dev) in [(&a, "x1"), (&a, "x2"), (&b, "y1"), (&b, "y2")] {
            let (code, body) = sync_device(&app, token, Some(dev), &log, vec![]).await;
            assert_eq!(code, StatusCode::OK, "{dev}: {body}");
        }
        let (code, body) = sync_device(&app, &a, Some("x3"), &log, vec![]).await;
        assert_eq!(code, StatusCode::CONFLICT, "{body}");
        assert!(body.contains("2 computers"), "{body}");
    }

    #[tokio::test]
    async fn retiring_a_computer_frees_a_slot_and_keeps_its_time() {
        let app = app_with_cap(2);
        let token = signup_token(&app, "luke").await;
        let base = now() - 7_200;
        let (code, _) = sync_device(
            &app,
            &token,
            Some("laptop-1111"),
            &edits_log(base, 3, "a"),
            vec![day("game", 600)],
        )
        .await;
        assert_eq!(code, StatusCode::OK);
        let (code, _) = sync_device(
            &app,
            &token,
            Some("desktop-2222"),
            &edits_log(base, 3, "b"),
            vec![day("game", 900)],
        )
        .await;
        assert_eq!(code, StatusCode::OK);
        let (code, _) = sync_device(
            &app,
            &token,
            Some("third-3333"),
            &edits_log(base, 3, "c"),
            vec![],
        )
        .await;
        assert_eq!(code, StatusCode::CONFLICT);

        // Retire the laptop by a prefix.
        let (code, body) = call(
            &app,
            "DELETE",
            "/api/devices/lapt",
            Some(&token),
            json!(null),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{body}");
        assert_eq!(reply(&body)["retired"], "laptop-1111");
        let (_, body) = call(&app, "GET", "/api/devices", Some(&token), json!(null)).await;
        let list = reply(&body)["devices"].as_array().unwrap().clone();
        assert_eq!(list.len(), 1, "{body}");
        assert_eq!(list[0]["device"], "desktop-2222");

        // Its counted time is still there.
        let (_, body) = call(&app, "GET", "/api/users/luke?days=3", None, json!(null)).await;
        assert_eq!(reply(&body)["total_credited_secs"], 1_500, "{body}");
        // And the freed slot can be used.
        let (code, body) = sync_device(
            &app,
            &token,
            Some("third-3333"),
            &edits_log(base, 3, "c"),
            vec![day("game", 100)],
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{body}");
        let (_, body) = call(&app, "GET", "/api/users/luke?days=3", None, json!(null)).await;
        assert_eq!(reply(&body)["total_credited_secs"], 1_600, "{body}");
        // The export still shows the retired computer.
        let (_, text) = call(&app, "GET", "/api/me/export", Some(&token), json!(null)).await;
        assert!(text.contains("laptop-1111"));
    }

    #[tokio::test]
    async fn a_retired_computer_that_syncs_again_needs_a_free_slot() {
        let app = app_with_cap(1);
        let token = signup_token(&app, "luke").await;
        let base = now() - 7_200;
        sync_device(
            &app,
            &token,
            Some("old-aaaa"),
            &edits_log(base, 3, "a"),
            vec![],
        )
        .await;
        let (code, _) = call(
            &app,
            "DELETE",
            "/api/devices/old-aaaa",
            Some(&token),
            json!(null),
        )
        .await;
        assert_eq!(code, StatusCode::OK);
        sync_device(
            &app,
            &token,
            Some("new-bbbb"),
            &edits_log(base, 3, "b"),
            vec![],
        )
        .await;
        // The slot is taken, so the old one can't come back.
        let (code, _) = sync_device(
            &app,
            &token,
            Some("old-aaaa"),
            &edits_log(base, 4, "a"),
            vec![],
        )
        .await;
        assert_eq!(code, StatusCode::CONFLICT);
        call(
            &app,
            "DELETE",
            "/api/devices/new-bbbb",
            Some(&token),
            json!(null),
        )
        .await;
        let (code, _) = sync_device(
            &app,
            &token,
            Some("old-aaaa"),
            &edits_log(base, 4, "a"),
            vec![],
        )
        .await;
        assert_eq!(code, StatusCode::OK);
        let (_, body) = call(&app, "GET", "/api/devices", Some(&token), json!(null)).await;
        assert_eq!(reply(&body)["devices"][0]["device"], "old-aaaa");
    }

    #[tokio::test]
    async fn retiring_needs_the_owner_a_real_prefix_and_one_match() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let other = signup_token(&app, "sam").await;
        let log = edits_log(now() - 7_200, 3, "t");
        sync_device(&app, &token, Some("abcd1111"), &log, vec![]).await;
        sync_device(&app, &token, Some("abcd2222"), &log, vec![]).await;
        let (code, _) = call(&app, "DELETE", "/api/devices/abcd1111", None, json!(null)).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);
        let (code, _) = call(
            &app,
            "DELETE",
            "/api/devices/abcd1111",
            Some(&other),
            json!(null),
        )
        .await;
        assert_eq!(code, StatusCode::NOT_FOUND, "another account's computer");
        let (code, _) = call(&app, "DELETE", "/api/devices/ab", Some(&token), json!(null)).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "too short a prefix");
        let (code, body) = call(
            &app,
            "DELETE",
            "/api/devices/abcd",
            Some(&token),
            json!(null),
        )
        .await;
        assert_eq!(code, StatusCode::CONFLICT, "{body}");
        assert!(body.contains("2 computers start with that"), "{body}");
        let (code, _) = call(
            &app,
            "DELETE",
            "/api/devices/zzzz",
            Some(&token),
            json!(null),
        )
        .await;
        assert_eq!(code, StatusCode::NOT_FOUND);
        // Nothing was retired by the failures.
        let (_, body) = call(&app, "GET", "/api/devices", Some(&token), json!(null)).await;
        assert_eq!(reply(&body)["devices"].as_array().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn healthz_answers() {
        let (code, body) = call(&app(), "GET", "/healthz", None, json!(null)).await;
        assert_eq!((code, body.as_str()), (StatusCode::OK, "ok"));
    }

    #[tokio::test]
    async fn landing_page_links_to_source() {
        let (code, body) = call(&app(), "GET", "/", None, json!(null)).await;
        assert_eq!(code, StatusCode::OK);
        assert!(body.contains("https://github.com/ims-asb/ember"));
    }

    #[tokio::test]
    async fn landing_page_has_the_sign_in_link() {
        let (code, body) = call(&app(), "GET", "/", None, json!(null)).await;
        assert_eq!(code, StatusCode::OK);
        // The marker in site/index.html must be swapped for the link, so a
        // rename of the marker can't silently drop sign-in from the home page.
        assert!(body.contains("<a href=\"/auth/login\">Sign in with Hack Club</a>"));
        assert!(!body.contains("<!--signin-->"));
        // Its relative asset paths resolve to routes this server has.
        assert!(body.contains("href=\"favicon.svg\""));
        assert!(body.contains("url(fonts/figtree-latin.woff2)"));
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
        assert!(html.contains("Claimed") && html.contains("Log supports"));
        assert!(html.contains("id=today") && html.contains("id=synced"));
        assert!(html.contains("<svg"));
        assert!(html.contains("data-json='/api/users/luke/projects/game?days=30'"));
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
        let (r, ledger) = receipt_json();
        sync_ledger(&app, &token, &ledger).await;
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
            "data-json='/api/users/luke/projects/{enc}?days=30'"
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

    #[tokio::test]
    async fn rotating_a_token_replaces_it() {
        let app = app();
        let old = signup_token(&app, "luke").await;
        let (code, body) = call(&app, "POST", "/api/token/rotate", Some(&old), json!(null)).await;
        assert_eq!(code, StatusCode::OK, "{body}");
        let new = serde_json::from_str::<serde_json::Value>(&body).unwrap()["token"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(new.len(), 64);
        assert_ne!(new, old);

        let uri = "/api/projects/game/visibility";
        let body = json!({"private": true});
        let (code, _) = call(&app, "PUT", uri, Some(&old), body.clone()).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);
        let (code, _) = call(&app, "PUT", uri, Some(&new), body).await;
        assert_ne!(code, StatusCode::UNAUTHORIZED);
        // The old token can't rotate again, and only a hash is stored.
        let (code, _) = call(&app, "POST", "/api/token/rotate", Some(&old), json!(null)).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn revoking_a_token_ends_it_for_good() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let (code, _) = call(
            &app,
            "DELETE",
            "/api/token?force=1",
            Some(&token),
            json!(null),
        )
        .await;
        assert_eq!(code, StatusCode::OK);
        for (method, uri) in [("DELETE", "/api/token"), ("POST", "/api/token/rotate")] {
            let (code, _) = call(&app, method, uri, Some(&token), json!(null)).await;
            assert_eq!(code, StatusCode::UNAUTHORIZED, "{method} {uri}");
        }
        let uri = "/api/projects/game/visibility";
        let (code, _) = call(&app, "PUT", uri, Some(&token), json!({"private": true})).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn token_routes_need_a_token_and_hold_only_hashes() {
        let state = AppState::new(db::open(":memory:").unwrap(), true);
        let conn = state.conn.clone();
        let app = router(state);
        for method in ["POST", "DELETE"] {
            let uri = if method == "POST" {
                "/api/token/rotate"
            } else {
                "/api/token"
            };
            let (code, _) = call(&app, method, uri, None, json!(null)).await;
            assert_eq!(code, StatusCode::UNAUTHORIZED);
            let (code, _) = call(&app, method, uri, Some("nope"), json!(null)).await;
            assert_eq!(code, StatusCode::UNAUTHORIZED);
        }
        let old = signup_token(&app, "luke").await;
        let (_, body) = call(&app, "POST", "/api/token/rotate", Some(&old), json!(null)).await;
        let new = serde_json::from_str::<serde_json::Value>(&body).unwrap()["token"]
            .as_str()
            .unwrap()
            .to_string();
        let stored: String = db::lock(&conn)
            .query_row("SELECT token_hash FROM users", [], |r| r.get(0))
            .unwrap();
        assert_eq!(stored, db::hash_token(&new));
        assert_ne!(stored, new);
        let (code, _) = call(
            &app,
            "DELETE",
            "/api/token?force=1",
            Some(&new),
            json!(null),
        )
        .await;
        assert_eq!(code, StatusCode::OK);
        let stored: String = db::lock(&conn)
            .query_row("SELECT token_hash FROM users", [], |r| r.get(0))
            .unwrap();
        assert!(stored.starts_with("revoked:"));
    }

    #[tokio::test]
    async fn revoking_needs_force_unless_hack_club_can_sign_you_back_in() {
        let state = AppState::new(db::open(":memory:").unwrap(), true);
        let conn = state.conn.clone();
        let app = router(state);
        let plain = signup_token(&app, "plain").await;
        db::create_hc_user(&db::lock(&conn), "hc", "hc-id-1", None, "hc-token", now()).unwrap();

        // Plain sign-up account: refused with a clear 409, token still works.
        let (code, body) = call(&app, "DELETE", "/api/token", Some(&plain), json!(null)).await;
        assert_eq!(code, StatusCode::CONFLICT);
        assert!(body.contains("locks you out for good") && body.contains("force=1"));
        let (code, _) = call(
            &app,
            "DELETE",
            "/api/token?force=0",
            Some(&plain),
            json!(null),
        )
        .await;
        assert_eq!(code, StatusCode::CONFLICT);
        let (code, _) = call(&app, "POST", "/api/token/rotate", Some(&plain), json!(null)).await;
        assert_eq!(code, StatusCode::OK, "rotate is always allowed");

        // Hack Club account: revoked without force.
        let (code, _) = call(&app, "DELETE", "/api/token", Some("hc-token"), json!(null)).await;
        assert_eq!(code, StatusCode::OK);
        let (code, _) = call(&app, "DELETE", "/api/token", Some("hc-token"), json!(null)).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);
    }

    #[test]
    fn token_routes_use_the_signin_rate_limit() {
        assert_eq!(rates_for("/api/token/rotate").0, "signin");
        assert_eq!(rates_for("/api/token").0, "signin");
        assert!(rates_for("/api/token").2.is_none());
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

    #[test]
    fn dates_must_be_real_days() {
        assert!(valid_date("2026-02-28"));
        assert!(valid_date("2028-02-29"));
        for bad in [
            "2026-02-31",
            "2026-02-29",
            "0000-00-00",
            "2026-13-01",
            "2026-00-10",
            "2026-1-01",
            "2026-11-1x",
        ] {
            assert!(!valid_date(bad), "{bad}");
        }
    }

    #[tokio::test]
    async fn fake_dates_and_huge_syncs_are_refused() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let mut fake = day("a", 60);
        fake["date"] = json!("2026-02-31");
        let (code, _) = call(
            &app,
            "POST",
            "/api/sync",
            Some(&token),
            json!({"ledger_entries": 1, "ledger_head": HEAD, "days": [fake]}),
        )
        .await;
        assert_eq!(code, StatusCode::BAD_REQUEST);

        let many = |n: usize| vec![day("a", 1); n];
        let (code, body) = call(
            &app,
            "POST",
            "/api/sync",
            Some(&token),
            json!({"ledger_entries": 1, "ledger_head": HEAD, "days": many(401)}),
        )
        .await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{body}");
        assert!(body.contains("too many rows"), "{body}");
        let limits = DayLimits {
            offset_minutes: 0,
            created: now(),
            now: now(),
        };
        assert!(check_rows(&[], &limits).is_ok());
    }

    async fn sync_rows(
        app: &Router,
        token: &str,
        days: Vec<serde_json::Value>,
    ) -> (StatusCode, String) {
        let body = json!({"ledger_entries": 1, "ledger_head": HEAD, "days": days});
        call(app, "POST", "/api/sync", Some(token), body).await
    }

    #[tokio::test]
    async fn a_project_twice_in_one_day_cant_overflow_the_totals() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let joined = json!({"joined": true});
        let (code, body) = call(&app, "PUT", "/api/leaderboard/me", Some(&token), joined).await;
        assert_eq!(code, StatusCode::OK, "{body}");

        // The second row would wrap the day's sum around to a negative number
        // that passes the cap, then overwrite the first and be stored whole.
        let rows = vec![day("a", 60), day("a", i64::MAX - 30)];
        let (code, body) = sync_rows(&app, &token, rows).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{body}");
        assert!(body.contains("twice"), "{body}");
        // A plain repeat is refused too: only one of the two could be stored.
        let (code, body) = sync_rows(&app, &token, vec![day("a", 60), day("a", 60)]).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{body}");
        // A huge number for another project is refused, not added up.
        let rows = vec![day("a", 60), day("b", i64::MAX)];
        let (code, body) = sync_rows(&app, &token, rows).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{body}");
        // Prompts are held to a day's worth too.
        let mut loud = day("a", 60);
        loud["prompts"] = json!(i64::MAX);
        let (code, body) = sync_rows(&app, &token, vec![loud]).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{body}");
        assert!(body.contains("too many prompts"), "{body}");

        // Nothing was stored, and an honest sync and every board still work.
        let (code, body) = sync_rows(&app, &token, vec![day("a", 60), day("b", 120)]).await;
        assert_eq!(code, StatusCode::OK, "{body}");
        for uri in [
            "/api/leaderboard",
            "/api/leaderboard?period=day",
            "/leaderboard",
            "/api/users/luke",
        ] {
            let (code, body) = call(&app, "GET", uri, None, json!(null)).await;
            assert_eq!(code, StatusCode::OK, "{uri}: {body}");
        }
        let (_, body) = call(&app, "GET", "/api/leaderboard", None, json!(null)).await;
        let v = reply(&body);
        assert_eq!(v["entries"][0]["username"], "luke", "{body}");
        assert_eq!(v["entries"][0]["credited_secs"], 180, "{body}");
    }

    #[test]
    fn day_rows_are_bounded_before_they_are_summed() {
        let limits = DayLimits {
            offset_minutes: 0,
            created: now() - 10 * 86_400,
            now: now(),
        };
        let row = |project: &str, secs: i64| DayRow {
            date: ember_core::utc_date(now()),
            project: project.into(),
            credited_secs: secs,
            inferred_secs: 0,
            agent_alone_secs: 0,
            prompts: 0,
            generic_prompts: 0,
        };
        assert!(check_rows(&[row("a", 60), row("b", 60)], &limits).is_ok());
        for rows in [
            vec![row("a", 60), row("a", i64::MAX - 30)],
            vec![row("a", 60), row("b", i64::MAX)],
            vec![row("a", i64::MAX), row("b", i64::MAX)],
        ] {
            assert!(check_rows(&rows, &limits).is_err());
        }
    }

    #[test]
    fn a_poisoned_lock_is_recovered() {
        let state = AppState::new(db::open(":memory:").unwrap(), true);
        let conn = Arc::clone(&state.conn);
        let _ = std::thread::spawn(move || {
            let _guard = conn.lock().unwrap();
            panic!("poison it");
        })
        .join();
        assert!(state.conn.is_poisoned());
        let conn = db::lock(&state.conn);
        assert!(db::user_id(&conn, "nobody").unwrap().is_none());
    }

    #[tokio::test]
    async fn a_poisoned_lock_doesnt_break_the_routes() {
        let state = AppState::new(db::open(":memory:").unwrap(), true);
        let conn = Arc::clone(&state.conn);
        let _ = std::thread::spawn(move || {
            let _guard = conn.lock().unwrap();
            panic!("poison it");
        })
        .join();
        let app = router(state);
        let (code, _) = call(
            &app,
            "POST",
            "/api/signup",
            None,
            json!({"username": "luke"}),
        )
        .await;
        assert_eq!(code, StatusCode::CREATED);
    }

    #[tokio::test]
    async fn syncs_with_the_same_head_add_no_rows() {
        let state = AppState::new(db::open(":memory:").unwrap(), true);
        let conn = Arc::clone(&state.conn);
        let app = router(state);
        let token = signup_token(&app, "luke").await;
        let other = "a".repeat(64);
        let sync = |entries: i64, head: &str| json!({"ledger_entries": entries, "ledger_head": head, "days": [day("a", 60)]});
        for (entries, head) in [
            (5, HEAD),
            (5, HEAD),
            (5, HEAD),
            (6, other.as_str()),
            (6, other.as_str()),
        ] {
            let (code, body) =
                call(&app, "POST", "/api/sync", Some(&token), sync(entries, head)).await;
            assert_eq!(code, StatusCode::OK, "{body}");
        }
        let conn = db::lock(&conn);
        let user = db::user_id(&conn, "luke").unwrap().unwrap();
        let heads = db::sync_heads(&conn, user).unwrap();
        assert_eq!(heads.len(), 2, "one row per head");
        assert_eq!(
            heads.iter().map(|h| h.head.as_str()).collect::<Vec<_>>(),
            [HEAD, other.as_str()]
        );
        assert!(db::last_sync_at(&conn, user).unwrap().is_some());
    }

    async fn raw_get(app: &Router, uri: &str) -> axum::http::Response<Body> {
        let req = Request::builder().uri(uri).body(Body::empty()).unwrap();
        app.clone().oneshot(req).await.unwrap()
    }

    #[tokio::test]
    async fn html_pages_get_security_headers_and_json_gets_nosniff() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        call(
            &app,
            "POST",
            "/api/sync",
            Some(&token),
            json!({"ledger_entries": 1, "ledger_head": HEAD, "days": [day("a", 60)]}),
        )
        .await;
        let res = raw_get(&app, "/u/luke").await;
        let h = res.headers();
        assert_eq!(h["x-content-type-options"], "nosniff");
        assert_eq!(h["x-frame-options"], "DENY");
        assert_eq!(h["referrer-policy"], "same-origin");
        assert_eq!(h["content-security-policy"], CSP);
        let csp = h["content-security-policy"].to_str().unwrap();
        assert!(csp.starts_with("default-src 'none'; style-src 'unsafe-inline'; img-src 'self'; font-src 'self'; script-src 'self' 'unsafe-inline'; connect-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'"), "{csp}");

        let res = raw_get(&app, "/api/users/luke").await;
        assert_eq!(res.headers()["x-content-type-options"], "nosniff");
        assert!(res.headers().get("content-security-policy").is_none());
        assert!(res.headers().get("x-frame-options").is_none());
        let res = raw_get(&app, "/healthz").await;
        assert_eq!(res.headers()["x-content-type-options"], "nosniff");
    }

    #[tokio::test]
    async fn private_receipts_hide_name_commits_and_events() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let (r, _) = receipt_json();
        let project = r["project"].as_str().unwrap().to_string();
        let subjects: Vec<String> = r["commits"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| c["subject"].as_str().map(String::from))
            .collect();
        let (_, body) = call(&app, "POST", "/api/submissions", Some(&token), r).await;
        let id = reply(&body)["id"].as_str().unwrap().to_string();
        let uri = format!("/api/projects/{}/visibility", ember_core::encode(&project));
        let (code, _) = call(&app, "PUT", &uri, Some(&token), json!({"private": true})).await;
        assert!(code.is_success());

        let (_, body) = call(
            &app,
            "GET",
            &format!("/api/submissions/{id}"),
            None,
            json!(null),
        )
        .await;
        let j = reply(&body);
        assert_eq!(j["project"], PRIVATE_NAME);
        assert_eq!(j["private"], true);
        assert!(j["receipt"].is_null());
        assert!(!body.contains(&project), "{body}");
        let (_, html) = call(&app, "GET", &format!("/s/{id}"), None, json!(null)).await;
        assert!(!html.contains(&project));
        for s in &subjects {
            assert!(!html.contains(s.as_str()), "{s}");
            assert!(!body.contains(s.as_str()), "{s}");
        }
    }

    #[tokio::test]
    async fn receipt_page_says_commits_are_unchecked() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let (r, _) = receipt_json();
        let (_, body) = call(&app, "POST", "/api/submissions", Some(&token), r).await;
        let id = serde_json::from_str::<serde_json::Value>(&body).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        let (_, html) = call(&app, "GET", &format!("/s/{id}"), None, json!(null)).await;
        assert!(html.contains("Commits (reported by the submitter, not checked)"));
        assert!(html.contains("can't see the repository"));
    }

    #[tokio::test]
    async fn a_timelapse_summary_is_shown_as_unchecked_and_bad_ones_are_refused() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let (mut r, _) = receipt_json();
        let good = json!({"from": 100, "to": 700, "frames": 61, "active_secs": 600,
            "pauses": 0, "repeated": 3, "camera_frames": 0, "looks_frozen": false,
            "head": "a".repeat(64)});
        for (key, value) in [("head", json!("<script>")), ("active_secs", json!(9000))] {
            r["timelapse"] = good.clone();
            r["timelapse"][key] = value;
            let (code, body) =
                call(&app, "POST", "/api/submissions", Some(&token), r.clone()).await;
            assert_eq!(code, StatusCode::BAD_REQUEST, "{body}");
        }
        r["timelapse"] = good;
        let (_, body) = call(&app, "POST", "/api/submissions", Some(&token), r).await;
        let id = serde_json::from_str::<serde_json::Value>(&body).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        let (_, html) = call(&app, "GET", &format!("/s/{id}"), None, json!(null)).await;
        assert!(html.contains("Kindle timelapse (reported by the submitter, not checked)"));
        assert!(html.contains("61 (0 with camera)"));
    }

    #[tokio::test]
    async fn private_projects_are_hidden_but_counted() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        call(&app, "POST", "/api/sync", Some(&token),
            json!({"ledger_entries": 1, "ledger_head": HEAD, "days": [day("secret-game", 3600), day("site", 600)]})).await;

        // Needs a token, and a real body.
        let uri = "/api/projects/secret-game/visibility";
        let (code, _) = call(&app, "PUT", uri, None, json!({"private": true})).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);
        let (code, _) = call(&app, "PUT", uri, Some("nope"), json!({"private": true})).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);
        let (code, _) = call(&app, "PUT", uri, Some(&token), json!({"hidden": 1})).await;
        assert!(code.is_client_error());

        // Public by default.
        let (_, body) = call(&app, "GET", "/api/users/luke", None, json!(null)).await;
        assert!(body.contains("secret-game"));

        let (code, body) = call(&app, "PUT", uri, Some(&token), json!({"private": true})).await;
        assert_eq!(code, StatusCode::OK, "{body}");
        let (_, body) = call(&app, "GET", "/api/users/luke", None, json!(null)).await;
        assert!(!body.contains("secret-game"), "{body}");
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["projects"][0]["project"], "Private project");
        assert_eq!(v["projects"][0]["credited_secs"], 3600);
        assert_eq!(v["projects"][1]["project"], "site");
        assert_eq!(v["total_credited_secs"], 4200, "still counted");
        let (_, html) = call(&app, "GET", "/u/luke", None, json!(null)).await;
        assert!(!html.contains("secret-game"));
        assert!(html.contains("Private project"));

        // Other people's projects with the same name aren't affected.
        let other = signup_token(&app, "ann").await;
        call(
            &app,
            "POST",
            "/api/sync",
            Some(&other),
            json!({"ledger_entries": 1, "ledger_head": HEAD, "days": [day("secret-game", 60)]}),
        )
        .await;
        let (_, body) = call(&app, "GET", "/api/users/ann", None, json!(null)).await;
        assert!(body.contains("secret-game"));

        // And it can be turned back off.
        call(&app, "PUT", uri, Some(&token), json!({"private": false})).await;
        let (_, body) = call(&app, "GET", "/api/users/luke", None, json!(null)).await;
        assert!(body.contains("secret-game"));
    }

    #[test]
    fn is_private_helper_works_per_user() {
        let conn = db::open(":memory:").unwrap();
        db::create_user(&conn, "luke", "t1", 0).unwrap();
        db::create_user(&conn, "ann", "t2", 0).unwrap();
        let (luke, ann) = (
            db::user_id(&conn, "luke").unwrap().unwrap(),
            db::user_id(&conn, "ann").unwrap().unwrap(),
        );
        assert!(!db::is_private(&conn, luke, "p").unwrap());
        db::set_private(&conn, luke, "p", true).unwrap();
        db::set_private(&conn, luke, "p", true).unwrap();
        assert!(db::is_private(&conn, luke, "p").unwrap());
        assert!(!db::is_private(&conn, ann, "p").unwrap());
        db::set_private(&conn, luke, "p", false).unwrap();
        assert!(!db::is_private(&conn, luke, "p").unwrap());
    }

    #[tokio::test]
    async fn private_projects_have_no_public_page_json_or_link() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let body = json!({"ledger_entries": 1, "ledger_head": HEAD, "days": [day("secret-game", 3600), day("site", 600)]});
        call(&app, "POST", "/api/sync", Some(&token), body).await;
        let (mut r, _) = receipt_json();
        r["commits"] = json!([{"hash": "abc1234", "time": 1_100, "subject": "x"}]);
        let (_, text) = call(&app, "POST", "/api/submissions", Some(&token), r).await;
        let id = serde_json::from_str::<serde_json::Value>(&text).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        let url = json!({"repo_url": "https://github.com/o/r"});
        // Public: the page works, and a repo can be linked.
        for p in ["secret-game", "game"] {
            let (code, _) = call(&app, "GET", &format!("/u/luke/{p}"), None, json!(null)).await;
            assert_eq!(code, StatusCode::OK, "{p}");
        }
        let (code, _) = call(&app, "PUT", "/api/projects/game", Some(&token), url.clone()).await;
        assert_eq!(code, StatusCode::OK);
        let (_, html) = call(&app, "GET", &format!("/s/{id}"), None, json!(null)).await;
        assert!(html.contains("/commit/abc1234"));

        for p in ["secret-game", "game"] {
            let uri = format!("/api/projects/{p}/visibility");
            call(&app, "PUT", &uri, Some(&token), json!({"private": true})).await;
        }
        for uri in [
            "/u/luke/secret-game",
            "/api/users/luke/projects/secret-game",
        ] {
            let (code, body) = call(&app, "GET", uri, None, json!(null)).await;
            assert_eq!(code, StatusCode::NOT_FOUND, "{uri}");
            assert!(!body.contains("3600") && !body.contains("1h"), "{uri}");
        }
        let (code, _) = call(&app, "PUT", "/api/projects/secret-game", Some(&token), url).await;
        assert_eq!(
            code,
            StatusCode::NOT_FOUND,
            "no linking on a private project"
        );

        // The profile shows no link to it, and the receipt page hides the
        // name, the project link and the commit links.
        let (_, html) = call(&app, "GET", "/u/luke", None, json!(null)).await;
        assert!(!html.contains("secret-game"));
        assert!(!html.contains("/u/luke/Private"), "nothing to link to");
        assert!(html.contains("Private project"));
        assert!(html.contains("<a href='/u/luke/site'>site</a>"));
        let (_, html) = call(&app, "GET", &format!("/s/{id}"), None, json!(null)).await;
        assert!(html.contains("<h1>Private project</h1>"), "{html}");
        assert!(!html.contains("/commit/") && !html.contains("/u/luke/game"));
        assert!(!html.contains("abc1234"), "commits are hidden too");
        assert!(html.contains("hidden: this is a private project"));

        // Public again: the page is back.
        let uri = "/api/projects/secret-game/visibility";
        call(&app, "PUT", uri, Some(&token), json!({"private": false})).await;
        let (code, _) = call(&app, "GET", "/u/luke/secret-game", None, json!(null)).await;
        assert_eq!(code, StatusCode::OK);
    }

    #[tokio::test]
    async fn private_names_are_hidden_in_editor_projects() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let beats = json!([
            beat(0.0, "secret-editor"),
            beat(60.0, "secret-editor"),
            beat(120.0, "site")
        ]);
        let (code, _) = post_hb(&app, HB_BULK, Some(&basic(&token)), beats).await;
        assert_eq!(code, StatusCode::CREATED);
        let uri = "/api/projects/secret-editor/visibility";
        call(&app, "PUT", uri, Some(&token), json!({"private": true})).await;
        let (_, body) = call(&app, "GET", "/api/users/luke?days=3", None, json!(null)).await;
        assert!(!body.contains("secret-editor"), "{body}");
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(
            v["editor_projects"][0],
            json!({"project": "Private project", "secs": 120})
        );
        assert_eq!(v["editor_secs"], 120, "still counted");
        let (_, html) = call(&app, "GET", "/u/luke?days=3", None, json!(null)).await;
        assert!(!html.contains("secret-editor"));
    }

    const EXT: &str = "/api/external/hackatime";

    fn day_ago(n: i64) -> String {
        ember_core::utc_date(now() - n * 86_400)
    }

    fn ext_body(
        account: &str,
        from: &str,
        to: &str,
        rows: &[(&str, &str, i64)],
    ) -> serde_json::Value {
        let days: Vec<_> = rows
            .iter()
            .map(|(d, p, s)| json!({"date": d, "project": p, "secs": s}))
            .collect();
        json!({"account": account, "from": from, "to": to, "days": days})
    }

    #[tokio::test]
    async fn external_totals_show_labelled_and_change_no_total() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let before = profile(&app, "luke").await;
        let summaries = "/api/hackatime/v1/users/current/summaries?start=2026-01-01&end=2026-12-31";
        let (_, sum_before) = call(&app, "GET", summaries, Some(&token), json!(null)).await;
        let (d1, d2) = (day_ago(1), day_ago(0));
        let body = ext_body(
            "12345",
            &d1,
            &d2,
            &[(&d2, "game", 4800), (&d1, "site", 600)],
        );
        let (code, v) = call(&app, "PUT", EXT, Some(&token), body).await;
        assert_eq!(code, StatusCode::OK, "{v}");
        let after = profile(&app, "luke").await;
        let h = &after["external"]["hackatime"];
        assert_eq!(h["secs"], 5400);
        assert_eq!(h["reported_by"], "user's computer");
        assert_eq!(h["checked"], false);
        assert_eq!(h["projects"][0], json!({"project": "game", "secs": 4800}));
        assert_eq!(before["external"], json!({}));
        for k in [
            "total_credited_secs",
            "verified_secs",
            "today_credited_secs",
            "editor_secs",
        ] {
            assert_eq!(before[k], after[k], "{k}");
        }
        let (_, sum_after) = call(&app, "GET", summaries, Some(&token), json!(null)).await;
        assert_eq!(sum_before, sum_after, "the Hackatime-shaped API ignores it");
        let (_, html) = call(&app, "GET", "/u/luke?days=7", None, json!(null)).await;
        assert!(html.contains("From Hackatime") && html.contains("Not checked by Ember"));
    }

    #[tokio::test]
    async fn external_window_replace_drops_old_rows() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let (d1, d2) = (day_ago(1), day_ago(0));
        let first = ext_body("1", &d1, &d2, &[(&d1, "game", 60), (&d1, "site", 60)]);
        call(&app, "PUT", EXT, Some(&token), first).await;
        let second = ext_body("1", &d1, &d2, &[(&d1, "game", 90)]);
        call(&app, "PUT", EXT, Some(&token), second).await;
        let p = profile(&app, "luke").await;
        assert_eq!(
            p["external"]["hackatime"]["projects"],
            json!([{"project": "game", "secs": 90}])
        );
    }

    #[tokio::test]
    async fn external_refuses_bad_uploads() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let (d1, d2) = (day_ago(1), day_ago(0));
        let ok_row = [(d1.as_str(), "game", 60)];
        let many: Vec<(String, String, i64)> =
            (0..401).map(|i| (d1.clone(), format!("p{i}"), 1)).collect();
        let many_rows: Vec<_> = many
            .iter()
            .map(|(d, p, s)| (d.as_str(), p.as_str(), *s))
            .collect();
        let long = "x".repeat(101);
        let cases: Vec<(&str, serde_json::Value)> = vec![
            ("2019", ext_body("1", "2019-12-30", "2019-12-31", &[])),
            (
                "two days ahead",
                ext_body("1", &d2, &ember_core::utc_date(now() + 2 * 86_400), &[]),
            ),
            ("outside window", ext_body("1", &d2, &d2, &ok_row)),
            ("401 rows", ext_body("1", &d1, &d2, &many_rows)),
            (
                "101 byte project",
                ext_body("1", &d1, &d2, &[(&d1, &long, 1)]),
            ),
            ("negative", ext_body("1", &d1, &d2, &[(&d1, "g", -1)])),
            (
                "over a day",
                ext_body("1", &d1, &d2, &[(&d1, "a", 50_000), (&d1, "b", 40_000)]),
            ),
            ("367 days", ext_body("1", &day_ago(366), &d2, &[])),
            ("letters", ext_body("12a", &d1, &d2, &[])),
            ("from after to", ext_body("1", &d2, &d1, &[])),
        ];
        for (what, body) in cases {
            let (code, v) = call(&app, "PUT", EXT, Some(&token), body).await;
            assert_eq!(code, StatusCode::BAD_REQUEST, "{what}: {v}");
        }
        let (code, _) = call(&app, "PUT", EXT, None, ext_body("1", &d1, &d2, &[])).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);
        assert_eq!(profile(&app, "luke").await["external"], json!({}));
    }

    #[tokio::test]
    async fn external_second_account_is_refused_until_delete() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let (d1, d2) = (day_ago(1), day_ago(0));
        let rows = [(d1.as_str(), "game", 60)];
        let (code, _) = call(
            &app,
            "PUT",
            EXT,
            Some(&token),
            ext_body("1", &d1, &d2, &rows),
        )
        .await;
        assert_eq!(code, StatusCode::OK);
        let (code, _) = call(
            &app,
            "PUT",
            EXT,
            Some(&token),
            ext_body("2", &d1, &d2, &rows),
        )
        .await;
        assert_eq!(code, StatusCode::CONFLICT);
        let (code, v) = call(&app, "DELETE", EXT, Some(&token), json!(null)).await;
        assert_eq!(code, StatusCode::OK);
        assert!(v.contains("\"removed\":1"), "{v}");
        let (code, _) = call(&app, "DELETE", EXT, Some(&token), json!(null)).await;
        assert_eq!(code, StatusCode::OK, "also when there is nothing");
        let (code, _) = call(
            &app,
            "PUT",
            EXT,
            Some(&token),
            ext_body("2", &d1, &d2, &rows),
        )
        .await;
        assert_eq!(code, StatusCode::OK);
    }

    #[tokio::test]
    async fn external_private_names_are_hidden() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let (d1, d2) = (day_ago(1), day_ago(0));
        call(
            &app,
            "PUT",
            "/api/projects/secret-ht/visibility",
            Some(&token),
            json!({"private": true}),
        )
        .await;
        call(
            &app,
            "PUT",
            EXT,
            Some(&token),
            ext_body("1", &d1, &d2, &[(&d1, "secret-ht", 60)]),
        )
        .await;
        let (_, body) = call(&app, "GET", "/api/users/luke?days=7", None, json!(null)).await;
        assert!(!body.contains("secret-ht"), "{body}");
        assert!(body.contains("Private project"));
        let (_, html) = call(&app, "GET", "/u/luke?days=7", None, json!(null)).await;
        assert!(!html.contains("secret-ht"));
    }

    #[test]
    fn external_routes_have_their_own_rate_class() {
        assert_eq!(rates_for(EXT).0, "external");
    }

    fn block(start: i64, end: i64, project: &str) -> serde_json::Value {
        json!({"start": start, "end": end, "project": project, "tool": "vscode", "kind": "human"})
    }

    async fn sync_blocks(
        app: &Router,
        token: &str,
        from: i64,
        blocks: Vec<serde_json::Value>,
    ) -> (StatusCode, String) {
        let body = json!({
            "ledger_entries": 1, "ledger_head": "a".repeat(64), "days": [],
            "blocks_from": from, "blocks": blocks,
        });
        call(app, "POST", "/api/sync", Some(token), body).await
    }

    #[tokio::test]
    async fn review_core_a_long_agent_wait_makes_a_block_the_sync_refuses() {
        use ember_core::{Event, EventKind, PromptStats};
        let state = AppState::new(db::open(":memory:").unwrap(), true);
        let app = router(state.clone());
        let token = signup_token(&app, "luke").await;
        // An account that has existed for a week.
        db::lock(&state.conn)
            .execute("UPDATE users SET created_at = created_at - 7 * 86400", [])
            .unwrap();
        let t = now();
        // Prompt 26 h ago; the agent waits on a permission prompt overnight
        // and its turn ends (Stop) 10 minutes ago. Nothing else logged.
        let ev = |ts: i64, kind: EventKind| Event {
            ts,
            project: "game".into(),
            tool: "claude-code".into(),
            kind,
            diff: None,
            session: None,
        };
        let stats = PromptStats {
            chars: 60,
            words: 10,
            ..Default::default()
        };
        let events = vec![
            ev(t - 26 * 3_600, EventKind::Prompt(stats)),
            ev(t - 600, EventKind::AgentStop),
        ];
        let blocks = ember_core::blocks(&events, ember_core::Rules::default());
        assert_eq!(blocks.len(), 1);
        let longest = blocks.iter().map(|b| b.end - b.start).max().unwrap();
        eprintln!("core made a block of {longest} s");
        let blocks: Vec<serde_json::Value> = blocks
            .iter()
            .map(|b| serde_json::to_value(b).unwrap())
            .collect();
        let from = t - 2 * 86_400;
        let (code, body) = sync_blocks(&app, &token, from, blocks).await;
        assert_eq!(code, StatusCode::OK, "{body}");
    }

    async fn blocks_of(app: &Router, uri: &str) -> serde_json::Value {
        blocks_for(app, uri, None).await
    }

    async fn blocks_for(app: &Router, uri: &str, token: Option<&str>) -> serde_json::Value {
        let (code, body) = call(app, "GET", uri, token, json!({})).await;
        assert_eq!(code, StatusCode::OK, "{body}");
        serde_json::from_str(&body).unwrap()
    }

    #[tokio::test]
    async fn synced_blocks_are_public_and_a_resync_replaces_them() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let t = now();
        let from = t - 7_200;
        let first = vec![
            block(t - 3_000, t - 2_900, "web"),
            block(t - 2_000, t - 1_900, "web"),
        ];
        let (code, body) = sync_blocks(&app, &token, from, first).await;
        assert_eq!(code, StatusCode::OK, "{body}");
        let got = blocks_for(&app, "/api/users/luke/blocks", Some(&token)).await;
        assert_eq!(got["blocks"].as_array().unwrap().len(), 2);
        assert_eq!(got["blocks"][0]["project"], "web");
        assert_eq!(got["blocks"][0]["kind"], "human");
        assert_eq!(got["blocks"][0]["tool"], "vscode");
        assert_eq!(got["truncated"], false);

        // The same window again, with one block moved: no duplicates.
        let second = vec![
            block(t - 3_000, t - 2_900, "web"),
            block(t - 1_000, t - 900, "web"),
        ];
        sync_blocks(&app, &token, from, second).await;
        let got = blocks_for(&app, "/api/users/luke/blocks", Some(&token)).await;
        let starts: Vec<i64> = got["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b["start"].as_i64().unwrap())
            .collect();
        assert_eq!(starts, vec![t - 3_000, t - 1_000]);

        // An empty list clears the window.
        sync_blocks(&app, &token, from, vec![]).await;
        let got = blocks_for(&app, "/api/users/luke/blocks", Some(&token)).await;
        assert!(got["blocks"].as_array().unwrap().is_empty());
    }

    #[tokio::test]
    async fn blocks_before_the_window_are_kept() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let t = now();
        sync_blocks(
            &app,
            &token,
            t - 10_000,
            vec![block(t - 9_000, t - 8_900, "old")],
        )
        .await;
        sync_blocks(
            &app,
            &token,
            t - 5_000,
            vec![block(t - 4_000, t - 3_900, "new")],
        )
        .await;
        let got = blocks_of(&app, "/api/users/luke/blocks").await;
        assert_eq!(got["blocks"].as_array().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn old_clients_without_blocks_still_sync_and_keep_blocks() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let t = now();
        sync_blocks(
            &app,
            &token,
            t - 7_200,
            vec![block(t - 3_000, t - 2_900, "web")],
        )
        .await;
        let old = json!({"ledger_entries": 2, "ledger_head": "b".repeat(64), "days": []});
        let (code, body) = call(&app, "POST", "/api/sync", Some(&token), old).await;
        assert_eq!(code, StatusCode::OK, "{body}");
        let got = blocks_of(&app, "/api/users/luke/blocks").await;
        assert_eq!(got["blocks"].as_array().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn bad_blocks_are_refused_and_nothing_is_stored() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let t = now();
        let from = t - 7_200;
        sync_blocks(
            &app,
            &token,
            from,
            vec![block(t - 3_000, t - 2_900, "keep")],
        )
        .await;
        let overlap = vec![
            block(t - 2_000, t - 1_500, "a"),
            block(t - 1_600, t - 1_000, "b"),
        ];
        let future = vec![block(t, t + 7_200, "a")];
        let early = vec![block(from - 10, from + 10, "a")];
        let backwards = vec![block(t - 100, t - 200, "a")];
        for bad in [overlap, future, early, backwards] {
            let (code, body) = sync_blocks(&app, &token, from, bad).await;
            assert_eq!(code, StatusCode::BAD_REQUEST, "{body}");
        }
        // blocks_from is needed, and no block can come from before the account
        // existed (one day of slack) or from more than 31 days back.
        let body = json!({"ledger_entries": 1, "ledger_head": "a".repeat(64), "days": [],
                          "blocks": [block(t - 100, t - 50, "a")]});
        let (code, _) = call(&app, "POST", "/api/sync", Some(&token), body).await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
        let early = vec![block(t - 3 * 86_400, t - 3 * 86_400 + 60, "a")];
        let (code, body) = sync_blocks(&app, &token, t - 3 * 86_400, early).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{body}");
        assert!(body.contains("too far back"), "{body}");
        let got = blocks_of(&app, "/api/users/luke/blocks").await;
        assert_eq!(
            got["blocks"].as_array().unwrap().len(),
            1,
            "earlier blocks survive"
        );
    }

    #[tokio::test]
    async fn the_block_cap_and_a_big_request_body() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let t = now();
        let from = t - 80_000;
        let make = |n: i64| -> Vec<serde_json::Value> {
            (0..n)
                .map(|i| {
                    block(
                        from + i * 10,
                        from + i * 10 + 5,
                        "a-fairly-long-project-name",
                    )
                })
                .collect()
        };
        // 5000 blocks is more than the usual 256 KB body, and is accepted.
        let big = make(5000);
        assert!(json!(big).to_string().len() > 256 * 1024);
        let (code, body) = sync_blocks(&app, &token, from, big).await;
        assert_eq!(code, StatusCode::OK, "{body}");
        let (code, body) = sync_blocks(&app, &token, from, make(5001)).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{body}");
        assert!(body.contains("too many blocks"), "{body}");
        // A read returns at most 5000 rows, and says so when it cut some.
        let day = ember_core::utc_date(t);
        let (_, _) = sync_blocks(&app, &token, from, make(5000)).await;
        let uri = format!("/api/users/luke/blocks?from={day}&to={day}");
        let got = blocks_of(&app, &uri).await;
        assert!(got["blocks"].as_array().unwrap().len() <= 5000);
    }

    #[tokio::test]
    async fn blocks_of_private_projects_show_the_generic_name() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let t = now();
        let blocks = vec![
            block(t - 3_000, t - 2_900, "secret"),
            block(t - 2_000, t - 1_900, "open"),
        ];
        sync_blocks(&app, &token, t - 7_200, blocks).await;
        let uri = "/api/projects/secret/visibility";
        call(&app, "PUT", uri, Some(&token), json!({"private": true})).await;
        let (code, text) = call(&app, "GET", "/api/users/luke/blocks", None, json!({})).await;
        assert_eq!(code, StatusCode::OK);
        assert!(!text.contains("secret"), "{text}");
        let got: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(got["blocks"][0]["project"], "Private project");
        assert_eq!(got["blocks"][1]["project"], "open");
        // Shown again once it is public.
        call(&app, "PUT", uri, Some(&token), json!({"private": false})).await;
        let got = blocks_of(&app, "/api/users/luke/blocks").await;
        assert_eq!(got["blocks"][0]["project"], "secret");
    }

    #[tokio::test]
    async fn the_blocks_route_filters_by_day_and_refuses_bad_asks() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let t = now();
        sync_blocks(
            &app,
            &token,
            t - 7_200,
            vec![block(t - 3_000, t - 2_900, "web")],
        )
        .await;
        let day = ember_core::utc_date(t - 3_000);
        let uri = format!("/api/users/luke/blocks?from={day}&to={day}");
        assert_eq!(
            blocks_of(&app, &uri).await["blocks"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let other = ember_core::utc_date(t - 10 * 86_400);
        let uri = format!("/api/users/luke/blocks?from={other}&to={other}");
        assert!(blocks_of(&app, &uri).await["blocks"]
            .as_array()
            .unwrap()
            .is_empty());
        for bad in [
            "/api/users/luke/blocks?from=nope",
            "/api/users/luke/blocks?from=2026-12-02&to=2026-12-01",
            "/api/users/luke/blocks?from=2025-01-01&to=2026-12-01",
        ] {
            let (code, _) = call(&app, "GET", bad, None, json!({})).await;
            assert_eq!(code, StatusCode::BAD_REQUEST, "{bad}");
        }
        let (code, _) = call(&app, "GET", "/api/users/nobody/blocks", None, json!({})).await;
        assert_eq!(code, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn each_user_has_their_own_blocks() {
        let app = app();
        let luke = signup_token(&app, "luke").await;
        let ann = signup_token(&app, "ann").await;
        let t = now();
        sync_blocks(
            &app,
            &luke,
            t - 7_200,
            vec![block(t - 3_000, t - 2_900, "web")],
        )
        .await;
        sync_blocks(&app, &ann, t - 7_200, vec![]).await;
        assert_eq!(
            blocks_of(&app, "/api/users/luke/blocks").await["blocks"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert!(blocks_of(&app, "/api/users/ann/blocks").await["blocks"]
            .as_array()
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn reading_blocks_stops_at_the_cap_and_says_so() {
        let state = AppState::new(db::open(":memory:").unwrap(), true);
        let app = router(state.clone());
        let token = signup_token(&app, "luke").await;
        let t = now();
        let rows: Vec<_> = (0..5001)
            .map(|i| crate::blocks::Checked {
                start: t - 80_000 + i * 10,
                end: t - 80_000 + i * 10 + 5,
                project: "p".into(),
                tool: "vscode".into(),
                kind: ember_core::BlockKind::Human,
            })
            .collect();
        {
            let mut conn = db::lock(&state.conn);
            let user = db::user_id(&conn, "luke").unwrap().unwrap();
            crate::blocks::replace(&mut conn, user, 0, &rows).unwrap();
        }
        let from = ember_core::utc_date(t - 86_400);
        let to = ember_core::utc_date(t);
        let uri = format!("/api/users/luke/blocks?from={from}&to={to}");
        // The cap applies before blurring; the owner sees every row it kept.
        let got = blocks_for(&app, &uri, Some(&token)).await;
        assert_eq!(got["blocks"].as_array().unwrap().len(), 5000);
        assert_eq!(got["truncated"], true);
    }

    #[tokio::test]
    async fn blocks_days_follow_the_users_utc_offset() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let t = now();
        let body = json!({
            "ledger_entries": 1, "ledger_head": "a".repeat(64), "days": [],
            "utc_offset_minutes": 600, "blocks_from": t - 7_200,
            "blocks": [block(t - 3_000, t - 2_900, "web")],
        });
        let (code, text) = call(&app, "POST", "/api/sync", Some(&token), body).await;
        assert_eq!(code, StatusCode::OK, "{text}");
        let got = blocks_of(&app, "/api/users/luke/blocks").await;
        assert_eq!(got["utc_offset_minutes"], 600);
        assert_eq!(got["to"], local_date(t, 600));
        assert_eq!(got["blocks"].as_array().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn public_blocks_are_rounded_merged_and_have_no_tool() {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let t = now() / 900 * 900 - 3_600; // a quarter-hour boundary an hour ago
        let blocks = vec![
            block(t + 100, t + 200, "web"),
            block(t + 700, t + 1_000, "web"),
            block(t + 5_000, t + 5_100, "web"),
        ];
        sync_blocks(&app, &token, t - 600, blocks).await;
        let got = blocks_of(&app, "/api/users/luke/blocks").await;
        assert_eq!(got["precision"], "15min");
        let list = got["blocks"].as_array().unwrap();
        assert_eq!(list.len(), 2, "the first two touch after rounding");
        assert_eq!(list[0]["start"], t);
        assert_eq!(list[0]["end"], t + 1_800);
        assert_eq!(list[1]["start"], t + 4_500);
        assert_eq!(list[1]["end"], t + 5_400);
        for b in list {
            assert!(b.get("tool").is_none(), "{b}");
            assert_eq!(b["start"].as_i64().unwrap() % 900, 0);
            assert_eq!(b["end"].as_i64().unwrap() % 900, 0);
        }
        // Someone else's token and a made-up one don't help.
        let ann = signup_token(&app, "ann").await;
        for who in [Some(ann.as_str()), Some("nope")] {
            let got = blocks_for(&app, "/api/users/luke/blocks", who).await;
            assert_eq!(got["precision"], "15min");
        }
    }

    #[tokio::test]
    async fn the_owner_and_program_keys_get_exact_blocks() {
        let state = AppState::new(db::open(":memory:").unwrap(), true);
        let app = router(state.clone());
        let token = signup_token(&app, "luke").await;
        let t = now();
        sync_blocks(
            &app,
            &token,
            t - 7_200,
            vec![block(t - 3_001, t - 2_903, "web")],
        )
        .await;
        let key = {
            let conn = db::lock(&state.conn);
            crate::keys::run(&conn, &["create".into(), "prog".into()], now()).unwrap()
        };
        let key = key
            .split_whitespace()
            .find(|w| w.starts_with("ember_pk_"))
            .expect("the create command prints the key")
            .to_string();
        for who in [token.as_str(), key.as_str()] {
            let got = blocks_for(&app, "/api/users/luke/blocks", Some(who)).await;
            assert_eq!(got["precision"], "exact");
            assert_eq!(got["blocks"][0]["start"], t - 3_001);
            assert_eq!(got["blocks"][0]["end"], t - 2_903);
            assert_eq!(got["blocks"][0]["tool"], "vscode");
        }
    }

    #[tokio::test]
    async fn blocks_and_days_are_saved_together_or_not_at_all() {
        let state = AppState::new(db::open(":memory:").unwrap(), true);
        let app = router(state.clone());
        let token = signup_token(&app, "luke").await;
        let t = now();
        let day = DayRow {
            date: ember_core::utc_date(t),
            project: "web".into(),
            credited_secs: 600,
            inferred_secs: 0,
            agent_alone_secs: 0,
            prompts: 0,
            generic_prompts: 0,
        };
        let good = crate::blocks::Checked {
            start: t - 200,
            end: t - 100,
            project: "web".into(),
            tool: "vscode".into(),
            kind: ember_core::BlockKind::Human,
        };
        let mut conn = db::lock(&state.conn);
        let user = db::user_id(&conn, "luke").unwrap().unwrap();
        // Make the block insert fail: a table that refuses rows.
        conn.execute_batch(
            "CREATE TRIGGER no_blocks BEFORE INSERT ON blocks
             BEGIN SELECT RAISE(ABORT, 'no'); END;",
        )
        .unwrap();
        let head = "c".repeat(64);
        let list = [good.clone()];
        let blocks = Some((t - 600, &list[..]));
        let r = db::save_sync(
            &mut conn,
            user,
            "default",
            std::slice::from_ref(&day),
            5,
            &head,
            t,
            None,
            blocks,
        );
        assert!(r.is_err());
        let days: i64 = conn
            .query_row("SELECT COUNT(*) FROM days", [], |r| r.get(0))
            .unwrap();
        let syncs: i64 = conn
            .query_row("SELECT COUNT(*) FROM syncs", [], |r| r.get(0))
            .unwrap();
        assert_eq!((days, syncs), (0, 0), "the days were rolled back too");
        // Without the trigger both are saved.
        conn.execute_batch("DROP TRIGGER no_blocks").unwrap();
        db::save_sync(
            &mut conn,
            user,
            "default",
            &[day],
            5,
            &head,
            t,
            None,
            blocks,
        )
        .unwrap();
        let days: i64 = conn
            .query_row("SELECT COUNT(*) FROM days", [], |r| r.get(0))
            .unwrap();
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM blocks", [], |r| r.get(0))
            .unwrap();
        assert_eq!((days, n), (1, 1));
        let _ = token;
    }

    /// The blocks and stats JSON behind a profile keep a suspended account's
    /// hours and project names to themselves, whoever asks: a stranger, the
    /// account's own token or a program key. Unsuspending brings them back.
    #[tokio::test]
    async fn suspended_blocks_and_stats_show_no_numbers_or_names() {
        let state = AppState::new(db::open(":memory:").unwrap(), true);
        let conn = state.conn.clone();
        let app = router(state);
        let token = signup_token(&app, "luke").await;
        let t = now();
        let (code, body) = sync_blocks(
            &app,
            &token,
            t - 7_200,
            vec![block(t - 3_000, t - 2_100, "secretgame")],
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{body}");
        let (code, body) = call(
            &app,
            "POST",
            "/api/sync",
            Some(&token),
            json!({"ledger_entries": 2, "ledger_head": HEAD,
                   "days": [day("secretgame", 5_400)]}),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{body}");
        let key = {
            let c = db::lock(&conn);
            crate::keys::run(&c, &["create".into(), "prog".into()], now()).unwrap()
        };
        let key = key
            .split_whitespace()
            .find(|w| w.starts_with("ember_pk_"))
            .expect("the create command prints the key")
            .to_string();
        let uris = ["/api/users/luke/blocks", "/api/users/luke/stats"];

        // Before: the project name and the hours are there.
        for uri in uris {
            let (code, text) = call(&app, "GET", uri, None, json!(null)).await;
            assert_eq!(code, StatusCode::OK, "{uri}: {text}");
            assert!(
                text.contains("secretgame") || text.contains("5400"),
                "{uri}: {text}"
            );
        }

        admin(&conn, &["suspend", "luke", "--reason", "fake hours"]).unwrap();
        for uri in uris {
            for who in [None, Some(token.as_str()), Some(key.as_str())] {
                let (code, text) = call(&app, "GET", uri, who, json!(null)).await;
                assert_eq!(code, StatusCode::OK, "{uri}");
                let v: serde_json::Value = serde_json::from_str(&text).unwrap();
                assert_eq!(v["suspended"], true, "{uri}: {text}");
                assert_eq!(v["message"], "This account is suspended", "{uri}");
                for leak in [
                    "secretgame",
                    "5400",
                    "blocks\"",
                    "today_secs",
                    "week_secs",
                    "streak",
                    "fake hours",
                ] {
                    assert!(!text.contains(leak), "{uri} leaks `{leak}`: {text}");
                }
            }
        }

        admin(&conn, &["unsuspend", "luke"]).unwrap();
        let got = blocks_of(&app, "/api/users/luke/blocks").await;
        assert_eq!(got["blocks"][0]["project"], "secretgame");
        let (_, text) = call(&app, "GET", "/api/users/luke/stats", None, json!(null)).await;
        assert!(text.contains("\"today_secs\":5400"), "{text}");
    }

    // ---- review repros ----

    async fn sync_dev(
        app: &Router,
        token: &str,
        device: &str,
        offset: i32,
        rows: serde_json::Value,
    ) -> (StatusCode, String) {
        let body = json!({"ledger_entries": 1, "ledger_head": HEAD, "device": device,
            "utc_offset_minutes": offset, "window_from": now() - 3 * 86_400, "days": rows});
        call(app, "POST", "/api/sync", Some(token), body).await
    }

    #[tokio::test]
    async fn offset_change_keeps_the_day_before_the_window() {
        let (app, conn) = app_and_conn();
        let t = signup_token(&app, "luke").await;
        db::lock(&conn)
            .execute(
                "UPDATE users SET created_at = ?1",
                rusqlite::params![now() - 20 * 86_400],
            )
            .unwrap();
        // What the client sends (cli.rs window_start and credit_by_day_at).
        let window_start =
            |days: i64, off: i64| (now() + off - days * 86_400).div_euclid(86_400) * 86_400 - off;
        let sync_at = |minutes: i32, days: i64| {
            let off = i64::from(minutes) * 60;
            let from = window_start(days, off);
            let rows: Vec<_> = (0..=days)
                .map(|i| {
                    json!({"date": ember_core::utc_date(from + off + i * 86_400),
                           "project": "game", "credited_secs": 60, "inferred_secs": 0,
                           "agent_alone_secs": 0, "prompts": 1, "generic_prompts": 0})
                })
                .collect();
            json!({"ledger_entries": 1, "ledger_head": HEAD, "device": "aaaa",
                   "utc_offset_minutes": minutes, "window_from": from, "days": rows})
        };
        let stored = |date: &str| -> i64 {
            db::lock(&conn)
                .query_row(
                    "SELECT COALESCE(SUM(credited_secs), 0) FROM days WHERE date = ?1",
                    rusqlite::params![date],
                    |r| r.get(0),
                )
                .unwrap()
        };
        // East of UTC (UTC+8): a week of days synced.
        let (c, b) = call(&app, "POST", "/api/sync", Some(&t), sync_at(480, 6)).await;
        assert_eq!(c, StatusCode::OK, "{b}");
        // The offset moves an hour (travel, or summer time), and the usual
        // automatic sync (`--days 2`) runs.
        let new_off = 540 * 60;
        let from = window_start(2, new_off);
        let before_window = ember_core::utc_date(from + new_off - 86_400);
        assert_eq!(stored(&before_window), 60);
        let (c, b) = call(&app, "POST", "/api/sync", Some(&t), sync_at(540, 2)).await;
        assert_eq!(c, StatusCode::OK, "{b}");
        assert_eq!(
            stored(&before_window),
            60,
            "{before_window} is outside the new sync's window but was deleted"
        );
    }

    #[tokio::test]
    async fn a_new_offset_counts_each_computers_time_once() {
        let (app, conn) = app_and_conn();
        let t = signup_token(&app, "luke").await;
        db::lock(&conn)
            .execute(
                "UPDATE users SET created_at = ?1",
                rusqlite::params![now() - 20 * 86_400],
            )
            .unwrap();
        let hour_on = |days_ago: i64| {
            json!([{"date": ember_core::utc_date(now() - days_ago * 86_400), "project": "game",
                    "credited_secs": 3_600, "inferred_secs": 0, "agent_alone_secs": 0,
                    "prompts": 1, "generic_prompts": 0}])
        };
        // Two computers at UTC+8, each with an hour just after midnight.
        for device in ["aaaa", "bbbb"] {
            let (c, b) = sync_dev(&app, &t, device, 480, hour_on(1)).await;
            assert_eq!(c, StatusCode::OK, "{b}");
        }
        // Both move to UTC, where the same hours fall on the day before.
        for device in ["aaaa", "bbbb"] {
            let (c, b) = sync_dev(&app, &t, device, 0, hour_on(2)).await;
            assert_eq!(c, StatusCode::OK, "{b}");
        }
        let total: i64 = db::lock(&conn)
            .query_row("SELECT SUM(credited_secs) FROM days", [], |r| r.get(0))
            .unwrap();
        assert_eq!(total, 2 * 3_600, "an hour counted on two dates");
    }

    #[tokio::test]
    async fn repro_offset_change_skips_other_devices_in_the_daily_cap() {
        let (app, conn) = app_and_conn();
        let t = signup_token(&app, "luke").await;
        db::lock(&conn)
            .execute(
                "UPDATE users SET created_at = ?1",
                rusqlite::params![now() - 20 * 86_400],
            )
            .unwrap();
        let yesterday = ember_core::utc_date(now() - 86_400);
        let row = |p: &str| {
            json!({"date": yesterday, "project": p, "credited_secs": 86_400, "inferred_secs": 0,
                   "agent_alone_secs": 0, "prompts": 1, "generic_prompts": 0})
        };
        // Computer A fills the doubled cap for yesterday (2 x 24 h).
        let (c, b) = sync_dev(&app, &t, "aaaa", 0, json!([row("p1"), row("p2")])).await;
        assert_eq!(c, StatusCode::OK, "{b}");
        // A third project from A is refused: the cap is full.
        let (c, _) = sync_dev(
            &app,
            &t,
            "aaaa",
            0,
            json!([row("p1"), row("p2"), row("p3")]),
        )
        .await;
        assert_eq!(c, StatusCode::BAD_REQUEST);
        // Computer B reports a different offset and is let through anyway.
        let (c, b) = sync_dev(&app, &t, "bbbb", 60, json!([row("p3"), row("p4")])).await;
        let total: i64 = db::lock(&conn)
            .query_row(
                "SELECT SUM(credited_secs) FROM days WHERE date = ?1",
                rusqlite::params![yesterday],
                |r| r.get(0),
            )
            .unwrap();
        eprintln!("B's sync: {c} {b}; stored for {yesterday}: {total} s");
        assert!(
            total <= 2 * 86_400,
            "one date now holds {total} s, past the documented 2 x 86400 cap"
        );
    }

    #[test]
    fn repro_check_external_day_sum_overflows() {
        let today = ember_core::utc_date(now());
        let b = ExternalBody {
            account: "1".into(),
            from: today.clone(),
            to: today.clone(),
            days: vec![
                ExternalRow {
                    date: today.clone(),
                    project: "a".into(),
                    secs: 1,
                },
                ExternalRow {
                    date: today.clone(),
                    project: "b".into(),
                    secs: i64::MAX,
                },
            ],
        };
        // The rule is "a day can't hold more than 86400 seconds".
        assert!(
            check_external(&b, &today).is_err(),
            "accepted i64::MAX seconds on one day"
        );
    }

    #[tokio::test]
    async fn repro_external_overflow_end_to_end() {
        let app = app();
        let t = signup_token(&app, "luke").await;
        let d1 = ember_core::utc_date(now() - 86_400);
        let d2 = today();
        let row = |d: &str, p: &str, secs: i64| json!({"date": d, "project": p, "secs": secs});
        let body = json!({"account": "1", "from": d1, "to": d2, "days": [
            row(&d1, "a", 1), row(&d1, "b", i64::MAX),
            row(&d2, "a", 1), row(&d2, "b", i64::MAX)]});
        let (code, b) = call(&app, "PUT", "/api/external/hackatime", Some(&t), body).await;
        eprintln!("upload: {code} {b}");
        let (code, b) = call(&app, "GET", "/api/users/luke", None, json!(null)).await;
        eprintln!("public profile: {code} {b}");
        let (code, _) = call(&app, "GET", "/u/luke", None, json!(null)).await;
        eprintln!("profile page: {code}");
        assert_eq!(code, StatusCode::OK);
    }

    #[tokio::test]
    async fn two_receipts_at_once_verify_the_same_half_hour_once() {
        // Same setup as the_same_half_hour_under_five_project_names_counts_once,
        // but the two receipts arrive together instead of one after the other.
        let app = app();
        let token = signup_token(&app, "luke").await;
        let names = ["p1", "p2"];
        let mut events = Vec::new();
        for minute in 0..=30 {
            for n in names {
                events.push((n, minute * 60));
            }
        }
        let (base, ledger) = edits_ledger(&events);
        sync_ledger(&app, &token, &ledger).await;
        let r1 = receipt_for(&ledger, "p1", base, base + 1_800);
        let r2 = receipt_for(&ledger, "p2", base, base + 1_800);
        let (a, b) = tokio::join!(
            call(&app, "POST", "/api/submissions", Some(&token), r1),
            call(&app, "POST", "/api/submissions", Some(&token), r2),
        );
        assert_eq!(a.0, StatusCode::CREATED, "{}", a.1);
        assert_eq!(b.0, StatusCode::CREATED, "{}", b.1);
        let p1 = verified_of(&app, "/api/users/luke/projects/p1").await;
        let p2 = verified_of(&app, "/api/users/luke/projects/p2").await;
        let total = verified_of(&app, "/api/users/luke").await;
        assert!(
            p1 + p2 <= 1_800,
            "one half hour of clock is verified under both projects: p1 {p1} + p2 {p2}"
        );
        assert_eq!(p1 + p2, total);
    }

    #[tokio::test]
    async fn analysis_report_copy_detection_and_audit_log() {
        let state = AppState::new(db::open(":memory:").unwrap(), true)
            .with_reviewer_token(Some("rev-secret".into()));
        let app = router(state);
        let alice = signup_token(&app, "alice").await;
        let bob = signup_token(&app, "bob").await;
        let (r, _) = receipt_json();

        let (code, body) = call(&app, "POST", "/api/submissions", Some(&alice), r.clone()).await;
        assert_eq!(code, StatusCode::CREATED, "{body}");
        let first: serde_json::Value = serde_json::from_str(&body).unwrap();
        let id1 = first["id"].as_str().unwrap().to_string();

        // Bob submits Alice's receipt as his own: copied entries, high score.
        let (code, body) = call(&app, "POST", "/api/submissions", Some(&bob), r).await;
        assert_eq!(code, StatusCode::CREATED, "{body}");
        let second: serde_json::Value = serde_json::from_str(&body).unwrap();
        let id2 = second["id"].as_str().unwrap().to_string();
        // The submitter is not told the analysis: it would be an oracle to tune against.
        assert!(first.get("analysis").is_none() && second.get("analysis").is_none());
        assert!(second.get("report_url").is_none());

        // Both read routes need the reviewer token.
        let report = format!("/s/{id2}/report");
        let api = format!("/api/submissions/{id2}/analysis");
        for path in [&report, &api] {
            for who in [None, Some(alice.as_str()), Some("wrong")] {
                let (code, _) = call(&app, "GET", path, who, json!(null)).await;
                assert_eq!(code, StatusCode::UNAUTHORIZED, "{path}");
            }
        }
        let (code, html) = call(&app, "GET", &report, Some("rev-secret"), json!(null)).await;
        assert_eq!(code, StatusCode::OK);
        assert!(html.contains("different account"), "{html}");
        assert!(html.contains(&id1));
        assert!(!html.contains("secret"));
        let (code, body) = call(&app, "GET", &api, Some("rev-secret"), json!(null)).await;
        assert_eq!(code, StatusCode::OK, "{body}");
        let a: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(a["verdict"], "suspicious", "{a}");
        assert!(a["receipt_findings"].to_string().contains("copied_entries"));
        let (code, _) = call(
            &app,
            "GET",
            "/s/nope/report",
            Some("rev-secret"),
            json!(null),
        )
        .await;
        assert_eq!(code, StatusCode::NOT_FOUND);

        // The audit log needs the reviewer token and has a working chain.
        let (code, _) = call(&app, "GET", "/api/audit", None, json!(null)).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);
        let (code, _) = call(&app, "GET", "/api/audit", Some(&alice), json!(null)).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);
        let (code, body) = call(&app, "GET", "/api/audit", Some("rev-secret"), json!(null)).await;
        assert_eq!(code, StatusCode::OK, "{body}");
        let log: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(log["chain_ok"], true);
        assert_eq!(log["entries"].as_array().unwrap().len(), 4);
        assert!(log["entries"].to_string().contains("copied_entries"));
        assert!(!log["entries"].to_string().contains("secret"));
    }

    #[tokio::test]
    async fn audit_log_is_off_without_a_reviewer_token() {
        let app = app();
        let (code, _) = call(&app, "GET", "/s/nope/report", Some("x"), json!(null)).await;
        assert_eq!(code, StatusCode::NOT_FOUND);
        let (code, _) = call(
            &app,
            "GET",
            "/api/submissions/nope/analysis",
            Some("x"),
            json!(null),
        )
        .await;
        assert_eq!(code, StatusCode::NOT_FOUND);
        let (code, _) = call(&app, "GET", "/api/audit", Some("anything"), json!(null)).await;
        assert_eq!(code, StatusCode::NOT_FOUND);
    }

    #[test]
    fn tampering_with_the_stored_audit_log_is_detected() {
        let conn = db::open(":memory:").unwrap();
        for i in 0..3 {
            crate::blue::audit_append(
                &conn,
                i,
                "system",
                ember_core::audit::Action::Received,
                "s1",
                "",
            )
            .unwrap();
        }
        assert_eq!(
            ember_core::audit::verify(&crate::blue::audit_all(&conn, None).unwrap()),
            Ok(())
        );
        conn.execute("UPDATE audit_log SET detail = 'edited' WHERE seq = 1", [])
            .unwrap();
        assert_eq!(
            ember_core::audit::verify(&crate::blue::audit_all(&conn, None).unwrap()),
            Err(1)
        );
    }
}
