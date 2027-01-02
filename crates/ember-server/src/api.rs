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

#[derive(Clone)]
pub struct AppState {
    pub(crate) conn: Arc<Mutex<Connection>>,
    /// Open live-dashboard streams, woken when an account syncs.
    pub(crate) hub: Arc<crate::live::Hub>,
    open_signup: bool,
    /// Hack Club sign-in, when the server is configured for it.
    pub(crate) hackclub: Option<Arc<dyn auth::Provider>>,
    pub(crate) states: Arc<auth::States>,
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
    pub(crate) seal_key: Arc<Vec<u8>>,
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
    pub(crate) fn charge_storage(
        &self,
        user: i64,
        bytes: usize,
    ) -> Result<(), (StatusCode, String)> {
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
        .route("/api/users/{username}/blocks", get(crate::blocks::list))
        .route("/api/projects/{project}", put(link_repo))
        .route("/api/submitted", get(submitted))
        .merge(crate::profile::routes())
        .merge(crate::submit::routes())
        .merge(crate::receipt_page::routes())
        .merge(crate::sign_in::routes())
        .merge(crate::brand::routes())
        .merge(crate::device::routes())
        .merge(crate::graphics::routes())
        .merge(crate::project_card::routes())
        .merge(crate::badge::routes())
        .merge(crate::program::routes())
        .merge(crate::programs::routes())
        .merge(crate::add_members::routes())
        .merge(crate::program_ui::routes())
        .merge(crate::program_requests::routes())
        .merge(crate::review_queue::routes())
        .merge(crate::live::routes())
        .merge(crate::missing::routes())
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
pub(crate) fn device_name(sent: Option<&str>) -> Result<String, (StatusCode, String)> {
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

/// Five minutes of slack for ordinary clock drift.
pub(crate) const SLACK: i64 = 300;

/// -12:00 (Baker Island) to +14:00 (Kiribati) are the real extremes.
const MIN_OFFSET: i32 = -720;
const MAX_OFFSET: i32 = 840;

/// `YYYY-MM-DD` for a unix time on the user's clock.
pub(crate) fn local_date(ts: i64, offset_minutes: i32) -> String {
    ember_core::utc_date(ts + i64::from(offset_minutes) * 60)
}

/// Unix milliseconds where the user's day containing `ts` starts and ends.
pub(crate) fn local_day_ms(ts: i64, offset_minutes: i32) -> (i64, i64) {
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

pub(crate) fn random_hex(bytes: usize) -> Result<String, (StatusCode, String)> {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).map_err(internal)?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
#[path = "api_tests.rs"]
pub(crate) mod tests;
