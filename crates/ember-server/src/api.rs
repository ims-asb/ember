//! HTTP routes.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::json;

use crate::db::{self, DayRow};

#[derive(Clone)]
pub struct AppState {
    conn: Arc<Mutex<Connection>>,
    open_signup: bool,
}

impl AppState {
    pub fn new(conn: Connection, open_signup: bool) -> Self {
        AppState {
            conn: Arc::new(Mutex::new(conn)),
            open_signup,
        }
    }
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/signup", post(signup))
        .route("/api/sync", post(sync))
        .route("/api/users/{username}", get(profile_json))
        .route("/u/{username}", get(profile_html))
        .with_state(state)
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
    Ok(json!({
        "username": username,
        "days": days,
        "total_credited_secs": total,
        "projects": projects,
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
    let page = format!(
        "<!doctype html><html lang=en><meta charset=utf-8>\
         <meta name=viewport content='width=device-width,initial-scale=1'>\
         <title>{name} on Ember</title>\
         <style>body{{font:16px system-ui,sans-serif;max-width:640px;margin:2rem auto;padding:0 16px;color:#111;background:#fff}}\
         table{{width:100%;border-collapse:collapse}}td,th{{text-align:left;padding:6px;border-bottom:1px solid #ddd}}\
         @media(prefers-color-scheme:dark){{body{{color:#eee;background:#111}}td,th{{border-color:#333}}}}</style>\
         <h1>{name}</h1><p><strong>{}</strong> of their own work in the last {days} days. \
         Time the AI ran alone is shown but never counted.</p>\
         <table><tr><th>Project</th><th>Their time</th><th>AI alone</th><th>Last active</th></tr>{rows}</table>",
        hours(data["total_credited_secs"].as_i64().unwrap_or(0)),
    );
    Ok(Html(page).into_response())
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
}
