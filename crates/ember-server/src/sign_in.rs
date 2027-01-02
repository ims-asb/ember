// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Signing in with Hack Club: `/auth/login` and where it comes back to.

use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use serde::Deserialize;

use crate::api::{err, escape, internal, now, random_hex, ApiResult, AppState, SOURCE_FOOTER};
use crate::auth;
use crate::brand::{self, HEADER};
use crate::db;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/auth/login", get(login))
        .route("/auth/login/device", post(login_device))
        .route("/auth/callback", get(callback))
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
}
