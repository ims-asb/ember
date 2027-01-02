// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `/programs`: an organizer asks for a program, someone who runs the server
//! says yes with one button, and the organizer makes the program's key.
//!
//! A program key reads the exact times of anyone on this server, so nobody
//! gets one just by asking. The people who may say yes are named by Slack id in
//! `EMBER_PROGRAM_APPROVERS`; with nobody named, the page takes no requests.
//! An approver never sees the key: it is shown once, to the organizer.
//!
//! Signing in here is a normal Hack Club sign-in that makes no Ember account
//! and leaves the person's `ember login` token alone. The cookie holds a random
//! session id; the server keeps its hash. Plain HTML forms, no scripts.

use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{AppendHeaders, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, Router};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;

use crate::api::{escape, now, AppState};
use crate::auth::Identity;
use crate::program_ui::{notice_html, page, same};
use crate::{db, programs, sign_in};

/// How the state of a sign-in that started here begins, so the callback knows.
pub(crate) const STATE_PREFIX: &str = "programs-";
const COOKIE: &str = "ember_programs";
const SESSION_SECS: i64 = 3600;
/// Working keys one program may have at once.
const MAX_KEYS: i64 = 5;
/// Requests one person may make in 30 days, whatever was decided.
const MAX_REQUESTS: i64 = 5;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/programs", get(home))
        .route("/programs/request", post(request))
        .route("/programs/cancel", post(cancel))
        .route("/programs/decide", post(decide))
        .route("/programs/key", post(make_key))
        .route("/programs/revoke", post(revoke))
        .route("/programs/logout", post(logout))
}

pub(crate) fn init(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS program_requests (
             id         INTEGER PRIMARY KEY AUTOINCREMENT,
             slug       TEXT NOT NULL,
             name       TEXT NOT NULL,
             url        TEXT NOT NULL,
             about      TEXT NOT NULL,
             hc_id      TEXT NOT NULL,
             slack_id   TEXT NOT NULL,
             -- waiting, approved, declined, or off (approved, then turned off)
             status     TEXT NOT NULL,
             created_at INTEGER NOT NULL,
             decided_at INTEGER,
             decided_by TEXT
         );
         CREATE TABLE IF NOT EXISTS organizer_sessions (
             id_hash    TEXT PRIMARY KEY,
             hc_id      TEXT NOT NULL,
             slack_id   TEXT NOT NULL,
             csrf       TEXT NOT NULL,
             expires_at INTEGER NOT NULL
         );",
    )
}

/// Forget what a deleted account asked for. A program that was approved stays:
/// its reviewers and its members' approved hours don't belong to one person.
pub(crate) fn forget(conn: &Connection, hc_id: &str) -> rusqlite::Result<usize> {
    Ok(conn.execute(
        "DELETE FROM organizer_sessions WHERE hc_id = ?1",
        params![hc_id],
    )? + conn.execute(
        "DELETE FROM program_requests WHERE hc_id = ?1 AND status IN ('waiting', 'declined')",
        params![hc_id],
    )?)
}

/// What a person asked for, for their data export.
pub(crate) fn export(conn: &Connection, hc_id: &str) -> rusqlite::Result<Vec<serde_json::Value>> {
    Ok(requests(conn, "hc_id = ?1", hc_id)?
        .into_iter()
        .map(|r| {
            serde_json::json!({
                "slug": r.slug, "name": r.name, "url": r.url, "about": r.about,
                "status": r.status, "created_at": r.created_at,
            })
        })
        .collect())
}

/// The Slack ids in `EMBER_PROGRAM_APPROVERS`, separated by commas.
pub fn parse_approvers(raw: Option<&str>) -> Result<Vec<String>, String> {
    raw.unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(|id| {
            let ok = id.len() >= 2
                && id.starts_with(['U', 'W'])
                && id
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit());
            ok.then(|| id.to_string()).ok_or(format!(
                "EMBER_PROGRAM_APPROVERS: `{id}` is not a Slack member id (like U012ABCDEF)"
            ))
        })
        .collect()
}

fn is_open(s: &AppState) -> bool {
    s.hackclub.is_some() && !s.approvers.is_empty()
}

// ---- signing in ----------------------------------------------------------------

struct Session {
    hc_id: String,
    slack_id: String,
    csrf: String,
    approver: bool,
}

fn suspended(conn: &Connection, hc_id: &str) -> rusqlite::Result<bool> {
    match db::user_for_hc(conn, hc_id)? {
        Some((user, _)) => db::is_suspended(conn, user),
        None => Ok(false),
    }
}

fn say(status: StatusCode, title: &str, text: &str) -> Response {
    page(
        title,
        status,
        &format!(
            "<h1>{}</h1><p>{}</p><p><a href='/programs'>Back to programs</a></p>",
            escape(title),
            escape(text)
        ),
    )
}

fn broke(e: impl std::fmt::Display) -> Response {
    eprintln!("programs page: {e}");
    say(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Something broke on the server",
        "Nothing was changed. Try again in a minute.",
    )
}

/// Hack Club said who this is: start a session and go to the page.
pub(crate) fn signed_in(s: &AppState, who: &Identity) -> Response {
    if !is_open(s) {
        return Redirect::to("/programs").into_response();
    }
    let Some(slack) = who.slack_id.as_deref().filter(|v| !v.is_empty()) else {
        return say(
            StatusCode::FORBIDDEN,
            "Link your Slack account first",
            "Your Hack Club account has no Slack account on it, so whoever approves programs \
             couldn't tell who is asking. Link it at auth.hackclub.com and sign in again.",
        );
    };
    let conn = db::lock(&s.conn);
    let start = || -> rusqlite::Result<Option<String>> {
        if suspended(&conn, &who.id)? {
            return Ok(None);
        }
        let at = now();
        conn.execute(
            "DELETE FROM organizer_sessions WHERE expires_at <= ?1",
            params![at],
        )?;
        let sid = crate::program_ui::random_hex(32);
        conn.execute(
            "INSERT INTO organizer_sessions (id_hash, hc_id, slack_id, csrf, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                db::hash_token(&sid),
                who.id,
                slack,
                crate::program_ui::random_hex(16),
                at + SESSION_SECS
            ],
        )?;
        Ok(Some(sid))
    };
    match start() {
        Ok(Some(sid)) => (
            StatusCode::SEE_OTHER,
            AppendHeaders([
                (header::LOCATION, "/programs".to_string()),
                (header::SET_COOKIE, session_cookie(s, &sid, SESSION_SECS)),
                (header::SET_COOKIE, sign_in::clear_state_cookie()),
                (header::CACHE_CONTROL, "no-store".to_string()),
            ]),
        )
            .into_response(),
        Ok(None) => say(
            StatusCode::FORBIDDEN,
            "This account is suspended",
            "A suspended Ember account can't run a program.",
        ),
        Err(e) => broke(e),
    }
}

/// `Lax`, not `Strict`: an approver arrives from a link in Slack. Every change
/// is a POST, which `Lax` keeps the cookie off when it comes from another site,
/// and carries the session's own token as well.
fn session_cookie(s: &AppState, sid: &str, max_age: i64) -> String {
    format!(
        "{COOKIE}={sid}; Path=/programs; Max-Age={max_age}; HttpOnly; SameSite=Lax{}",
        sign_in::cookie_flags(s)
    )
}

fn session(s: &AppState, conn: &Connection, headers: &HeaderMap) -> Option<Session> {
    if !is_open(s) {
        return None;
    }
    let sid = sign_in::cookie(headers, COOKIE)?;
    let found = conn
        .query_row(
            "SELECT hc_id, slack_id, csrf FROM organizer_sessions
             WHERE id_hash = ?1 AND expires_at > ?2",
            params![db::hash_token(sid), now()],
            |r| {
                Ok(Session {
                    hc_id: r.get(0)?,
                    slack_id: r.get(1)?,
                    csrf: r.get(2)?,
                    approver: false,
                })
            },
        )
        .optional()
        .ok()??;
    // Suspending someone also ends what they can do here.
    if suspended(conn, &found.hc_id).unwrap_or(true) {
        return None;
    }
    Some(Session {
        approver: s.approvers.contains(&found.slack_id),
        ..found
    })
}

/// The session behind a form, if the form's token is that session's.
#[allow(clippy::result_large_err)]
fn posted(
    s: &AppState,
    conn: &Connection,
    headers: &HeaderMap,
    csrf: &str,
) -> Result<Session, Response> {
    let sess =
        session(s, conn, headers).ok_or_else(|| Redirect::to("/programs").into_response())?;
    if !same(csrf, &sess.csrf) {
        return Err(say(
            StatusCode::FORBIDDEN,
            "That form didn't check out",
            "It was missing its security token or was sent from another site. Nothing was changed.",
        ));
    }
    Ok(sess)
}

// ---- requests --------------------------------------------------------------------

struct Request {
    id: i64,
    slug: String,
    name: String,
    url: String,
    about: String,
    hc_id: String,
    slack_id: String,
    status: String,
    created_at: i64,
}

/// Requests that match `filter`, a fixed piece of SQL about `?1`, newest first.
fn requests(conn: &Connection, filter: &str, value: &str) -> rusqlite::Result<Vec<Request>> {
    conn.prepare(&format!(
        "SELECT id, slug, name, url, about, hc_id, slack_id, status, created_at
         FROM program_requests WHERE {filter} ORDER BY id DESC"
    ))?
    .query_map(params![value], |r| {
        Ok(Request {
            id: r.get(0)?,
            slug: r.get(1)?,
            name: r.get(2)?,
            url: r.get(3)?,
            about: r.get(4)?,
            hc_id: r.get(5)?,
            slack_id: r.get(6)?,
            status: r.get(7)?,
            created_at: r.get(8)?,
        })
    })?
    .collect()
}

/// One of this person's own programs, if it is approved.
fn own_program(conn: &Connection, sess: &Session, id: i64) -> rusqlite::Result<Option<Request>> {
    Ok(requests(conn, "id = ?1", &id.to_string())?
        .into_iter()
        .find(|r| r.hc_id == sess.hc_id && r.status == "approved"))
}

/// Names of a program's working keys, oldest first.
fn working_keys(conn: &Connection, slug: &str) -> rusqlite::Result<Vec<(String, i64)>> {
    conn.prepare(
        "SELECT name, created_at FROM program_keys
         WHERE program_slug = ?1 AND revoked = 0 ORDER BY id",
    )?
    .query_map(params![slug], |r| Ok((r.get(0)?, r.get(1)?)))?
    .collect()
}

/// Text an approver decides on must read as it was typed: no line breaks and
/// none of the invisible marks that reorder what comes after them.
fn plain(text: &str, max: usize) -> bool {
    (1..=max).contains(&text.chars().count())
        && !text.chars().any(|c| {
            c.is_control()
                || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
        })
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RequestForm {
    csrf: String,
    slug: String,
    name: String,
    url: String,
    about: String,
}

/// Why this can't be asked for, or nothing if it can.
fn problem(
    conn: &Connection,
    sess: &Session,
    f: &RequestForm,
) -> rusqlite::Result<Option<&'static str>> {
    if !plain(&f.name, 60) {
        return Ok(Some("Program name: 1 to 60 characters, on one line."));
    }
    if !programs::valid_slug(&f.slug) {
        return Ok(Some(
            "Short name: 2 to 40 characters, only a-z, 0-9 and -, like after-glow.",
        ));
    }
    let site = f.url.strip_prefix("https://").unwrap_or("");
    if site.is_empty() || f.url.len() > 200 || !f.url.chars().all(|c| c.is_ascii_graphic()) {
        return Ok(Some(
            "Link: a page about your program, starting with https://.",
        ));
    }
    if !plain(&f.about, 500) {
        return Ok(Some(
            "What you'll use it for: 1 to 500 characters, in one paragraph.",
        ));
    }
    let (waiting, recent): (i64, i64) = conn.query_row(
        "SELECT COALESCE(SUM(status = 'waiting'), 0), COALESCE(SUM(created_at > ?2), 0)
         FROM program_requests WHERE hc_id = ?1",
        params![sess.hc_id, now() - 30 * 86_400],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if waiting > 0 {
        return Ok(Some("You already have a request waiting."));
    }
    if recent >= MAX_REQUESTS {
        return Ok(Some(
            "That's a lot of requests this month. Ask the people who run this server.",
        ));
    }
    let taken: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM programs WHERE slug = ?1)
             OR EXISTS (SELECT 1 FROM program_requests WHERE slug = ?1 AND status = 'waiting')",
        params![f.slug],
        |r| r.get(0),
    )?;
    Ok(taken.then_some("That short name is taken. Pick another."))
}

async fn request(
    State(s): State<AppState>,
    headers: HeaderMap,
    Form(mut f): Form<RequestForm>,
) -> Response {
    let conn = db::lock(&s.conn);
    let sess = match posted(&s, &conn, &headers, &f.csrf) {
        Ok(sess) => sess,
        Err(res) => return res,
    };
    for field in [&mut f.slug, &mut f.name, &mut f.url, &mut f.about] {
        *field = field.trim().to_string();
    }
    match problem(&conn, &sess, &f) {
        Ok(None) => {}
        Ok(Some(why)) => {
            return home_page(&s, &conn, &sess, StatusCode::BAD_REQUEST, Some(why), &f)
        }
        Err(e) => return broke(e),
    }
    let saved = conn.execute(
        "INSERT INTO program_requests (slug, name, url, about, hc_id, slack_id, status, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'waiting', ?7)",
        params![
            f.slug,
            f.name,
            f.url,
            f.about,
            sess.hc_id,
            sess.slack_id,
            now()
        ],
    );
    match saved {
        Ok(_) => Redirect::to("/programs").into_response(),
        Err(e) => broke(e),
    }
}

#[derive(Deserialize)]
struct IdForm {
    #[serde(default)]
    csrf: String,
    id: i64,
}

/// Take back a request nobody has decided yet.
async fn cancel(State(s): State<AppState>, headers: HeaderMap, Form(f): Form<IdForm>) -> Response {
    let conn = db::lock(&s.conn);
    let sess = match posted(&s, &conn, &headers, &f.csrf) {
        Ok(sess) => sess,
        Err(res) => return res,
    };
    match conn.execute(
        "DELETE FROM program_requests WHERE id = ?1 AND hc_id = ?2 AND status = 'waiting'",
        params![f.id, sess.hc_id],
    ) {
        Ok(_) => Redirect::to("/programs").into_response(),
        Err(e) => broke(e),
    }
}

#[derive(Deserialize)]
struct DecideForm {
    #[serde(default)]
    csrf: String,
    id: i64,
    decision: String,
}

/// An approver's button: approve or decline a waiting request, or turn an
/// approved program off (every key stops working) and on again.
async fn decide(
    State(s): State<AppState>,
    headers: HeaderMap,
    Form(f): Form<DecideForm>,
) -> Response {
    let conn = db::lock(&s.conn);
    let sess = match posted(&s, &conn, &headers, &f.csrf) {
        Ok(sess) => sess,
        Err(res) => return res,
    };
    if !sess.approver {
        return say(
            StatusCode::FORBIDDEN,
            "That's not yours to decide",
            "Only the people who run this server approve programs.",
        );
    }
    let (from, to, action) = match f.decision.as_str() {
        "approve" => ("waiting", "approved", "program-approve"),
        "decline" => ("waiting", "declined", "program-decline"),
        "off" => ("approved", "off", "program-off"),
        "on" => ("off", "approved", "program-on"),
        _ => return say(StatusCode::BAD_REQUEST, "Unknown decision", ""),
    };
    let apply = || -> rusqlite::Result<Result<(), &'static str>> {
        let tx = conn.unchecked_transaction()?;
        let Some(r) = requests(&tx, "id = ?1", &f.id.to_string())?
            .into_iter()
            .find(|r| r.status == from)
        else {
            return Ok(Err(
                "Someone decided it first, or the organizer took it back.",
            ));
        };
        if f.decision == "approve" {
            // `ember-server programs create` may have taken the name meanwhile.
            let made = tx.execute(
                "INSERT OR IGNORE INTO programs (slug, name, created_at) VALUES (?1, ?2, ?3)",
                params![r.slug, r.name, now()],
            )?;
            if made == 0 {
                return Ok(Err("A program with that short name exists by now."));
            }
        }
        if f.decision == "off" {
            tx.execute(
                "UPDATE program_keys SET revoked = 1 WHERE program_slug = ?1",
                params![r.slug],
            )?;
        }
        tx.execute(
            "UPDATE program_requests SET status = ?1, decided_at = ?2, decided_by = ?3
             WHERE id = ?4",
            params![to, now(), sess.slack_id, r.id],
        )?;
        db::log_admin(&tx, now(), action, &r.slug, &format!("request {}", r.id))?;
        tx.commit()?;
        Ok(Ok(()))
    };
    match apply() {
        Ok(Ok(())) => Redirect::to("/programs").into_response(),
        Ok(Err(why)) => say(StatusCode::CONFLICT, "Nothing was changed", why),
        Err(e) => broke(e),
    }
}

// ---- keys --------------------------------------------------------------------------

async fn make_key(
    State(s): State<AppState>,
    headers: HeaderMap,
    Form(f): Form<IdForm>,
) -> Response {
    let conn = db::lock(&s.conn);
    let sess = match posted(&s, &conn, &headers, &f.csrf) {
        Ok(sess) => sess,
        Err(res) => return res,
    };
    let r = match own_program(&conn, &sess, f.id) {
        Ok(Some(r)) => r,
        Ok(None) => return not_yours(),
        Err(e) => return broke(e),
    };
    match working_keys(&conn, &r.slug) {
        Ok(keys) if keys.len() as i64 >= MAX_KEYS => return say(
            StatusCode::CONFLICT,
            "Too many keys",
            "This program has five working keys. Revoke one you don't use, then make a new one.",
        ),
        Ok(_) => {}
        Err(e) => return broke(e),
    }
    let (name, key) = match programs::new_program_key(&conn, &r.slug, now()) {
        Ok(made) => made,
        Err(e) => return broke(e),
    };
    page(
        "Your program key",
        StatusCode::OK,
        &format!(
            "<h1>Key for {program}</h1>\
             <p><strong>Copy it now. It isn't shown again.</strong></p><pre>{key}</pre>\
             <p>It reads the exact times people worked, and it approves hours. Give it only to \
             your reviewers, and never put it in a web page, a repo or a public channel. If it \
             gets out, revoke <code>{name}</code> on the programs page.</p>\
             <p><a class=btn href='/p/{slug}/login'>Open your review pages</a></p>\
             <p><a href='https://github.com/ims-asb/ember/blob/main/docs/programs.md'>How to add \
             your crews and members</a></p>\
             <p><a href='/programs'>Back to programs</a></p>",
            program = escape(&r.name),
            slug = escape(&r.slug),
        ),
    )
}

fn not_yours() -> Response {
    say(
        StatusCode::NOT_FOUND,
        "No such program",
        "It isn't yours, or it isn't approved.",
    )
}

#[derive(Deserialize)]
struct RevokeForm {
    #[serde(default)]
    csrf: String,
    id: i64,
    key: String,
}

async fn revoke(
    State(s): State<AppState>,
    headers: HeaderMap,
    Form(f): Form<RevokeForm>,
) -> Response {
    let conn = db::lock(&s.conn);
    let sess = match posted(&s, &conn, &headers, &f.csrf) {
        Ok(sess) => sess,
        Err(res) => return res,
    };
    let done = || -> rusqlite::Result<bool> {
        let Some(r) = own_program(&conn, &sess, f.id)? else {
            return Ok(false);
        };
        let n = conn.execute(
            "UPDATE program_keys SET revoked = 1
             WHERE name = ?1 AND program_slug = ?2 AND revoked = 0",
            params![f.key, r.slug],
        )?;
        if n > 0 {
            db::log_admin(&conn, now(), "program-key-revoke", &r.slug, &f.key)?;
        }
        Ok(true)
    };
    match done() {
        Ok(true) => Redirect::to("/programs").into_response(),
        Ok(false) => not_yours(),
        Err(e) => broke(e),
    }
}

async fn logout(
    State(s): State<AppState>,
    headers: HeaderMap,
    Form(f): Form<std::collections::HashMap<String, String>>,
) -> Response {
    let conn = db::lock(&s.conn);
    let csrf = f.get("csrf").map_or("", String::as_str);
    if let Err(res) = posted(&s, &conn, &headers, csrf) {
        return res;
    }
    if let Some(sid) = sign_in::cookie(&headers, COOKIE) {
        let _ = conn.execute(
            "DELETE FROM organizer_sessions WHERE id_hash = ?1",
            params![db::hash_token(sid)],
        );
    }
    (
        [(header::SET_COOKIE, session_cookie(&s, "", 0))],
        Redirect::to("/programs"),
    )
        .into_response()
}

// ---- the page ----------------------------------------------------------------------

const INTRO: &str = "<h1>Run your program on Ember</h1>\
    <p>For people who organize a YSWS or another Hack Club program. A program key lets you \
    keep a roster, review receipts and add up the hours you approved.</p>";

async fn home(State(s): State<AppState>, headers: HeaderMap) -> Response {
    if !is_open(&s) {
        return page(
            "Programs",
            StatusCode::OK,
            &format!(
                "{INTRO}<p>This server doesn't take requests here. Ask the people who run it \
                 for a program key.</p>"
            ),
        );
    }
    let conn = db::lock(&s.conn);
    match session(&s, &conn, &headers) {
        Some(sess) => home_page(
            &s,
            &conn,
            &sess,
            StatusCode::OK,
            None,
            &RequestForm::default(),
        ),
        None => page(
            "Programs",
            StatusCode::OK,
            &format!(
                "{INTRO}<ol><li>Sign in and say what your program is.</li>\
                 <li>Someone who runs this server checks that it's a real program.</li>\
                 <li>Come back here and make your key.</li></ol>\
                 <p><a class=btn href='/auth/login?for=programs'>Sign in with Hack Club</a></p>\
                 <p class=muted>If you use Ember yourself, this doesn't change your token.</p>"
            ),
        ),
    }
}

fn slack_link(id: &str) -> String {
    let id = escape(id);
    format!("<a href='https://hackclub.slack.com/team/{id}' rel=noopener>{id}</a>")
}

/// A one-button form. `fields` are fixed names and escaped here.
fn button(sess: &Session, to: &str, fields: &[(&str, &str)], label: &str, quiet: bool) -> String {
    let fields: String = fields
        .iter()
        .map(|(k, v)| format!("<input type=hidden name={k} value='{}'>", escape(v)))
        .collect();
    format!(
        "<form method=post action='/programs/{to}' style='display:inline-block;margin-right:10px'>\
         <input type=hidden name=csrf value='{}'>{fields}<button{}>{label}</button></form>",
        escape(&sess.csrf),
        if quiet { " class=quiet" } else { "" },
    )
}

fn home_page(
    s: &AppState,
    conn: &Connection,
    sess: &Session,
    status: StatusCode,
    error: Option<&str>,
    typed: &RequestForm,
) -> Response {
    let notice = notice_html(&error.map(|e| (false, e.to_string())));
    let body = || -> rusqlite::Result<String> {
        let mut out = String::new();
        if sess.approver {
            out.push_str(&approver_html(conn, sess)?);
        } else {
            out.push_str(INTRO);
        }
        let mine = requests(conn, "hc_id = ?1", &sess.hc_id)?;
        for r in &mine {
            out.push_str(&mine_html(s, conn, sess, r)?);
        }
        if !mine.iter().any(|r| r.status == "waiting") {
            out.push_str(&form_html(
                sess,
                &notice,
                typed,
                mine.is_empty() && !sess.approver,
            ));
        } else {
            out.push_str(&notice);
        }
        out.push_str(&button(sess, "logout", &[], "Sign out", true));
        Ok(out)
    };
    match body() {
        Ok(html) => page("Programs", status, &html),
        Err(e) => broke(e),
    }
}

fn mine_html(
    s: &AppState,
    conn: &Connection,
    sess: &Session,
    r: &Request,
) -> rusqlite::Result<String> {
    let id = r.id.to_string();
    let title = format!("<h2>{}</h2>", escape(&r.name));
    Ok(match r.status.as_str() {
        "waiting" => {
            let who: Vec<String> = s.approvers.iter().map(|a| slack_link(a)).collect();
            format!(
                "{title}<p><strong>Waiting for a yes.</strong> Nobody gets a message about this, \
                 so send this link on Slack to {who}:</p><pre>{url}/programs</pre>{cancel}",
                who = who.join(" or "),
                url = escape(&s.public_url),
                cancel = button(sess, "cancel", &[("id", &id)], "Take it back", true),
            )
        }
        "approved" => {
            let keys = working_keys(conn, &r.slug)?;
            let rows: String = keys
                .iter()
                .map(|(name, at)| {
                    format!(
                        "<tr><td>{}</td><td>made {}</td><td>{}</td></tr>",
                        escape(name),
                        crate::brand::short_date(&ember_core::utc_date(*at)),
                        button(
                            sess,
                            "revoke",
                            &[("id", &id), ("key", name)],
                            "Revoke",
                            true
                        ),
                    )
                })
                .collect();
            let (list, label) = if keys.is_empty() {
                (String::new(), "Make your key")
            } else {
                (format!("<table>{rows}</table>"), "Make another key")
            };
            format!(
                "{title}<p>Approved. Your review pages are at \
                 <a href='/p/{slug}/login'>/p/{slug}</a>.</p>{list}{make}",
                slug = escape(&r.slug),
                make = button(sess, "key", &[("id", &id)], label, !keys.is_empty()),
            )
        }
        "off" => format!(
            "{title}<p>The people who run this server turned this program off. Its keys don't work.</p>"
        ),
        _ => format!("{title}<p>Not approved.</p>"),
    })
}

fn form_html(sess: &Session, notice: &str, f: &RequestForm, first: bool) -> String {
    format!(
        "{open}{notice}\
         <form method=post action='/programs/request'>\
         <input type=hidden name=csrf value='{csrf}'>\
         <label for=name>Program name</label>\
         <input id=name name=name maxlength=60 required value='{name}'>\
         <label for=slug>Short name, for its address (a-z, 0-9 and -)</label>\
         <input id=slug name=slug maxlength=40 pattern='[a-z0-9][a-z0-9\\-]+' autocapitalize=none required value='{slug}'>\
         <label for=url>A page about it</label>\
         <input id=url name=url type=url maxlength=200 placeholder='https://' required value='{url}'>\
         <label for=about>Who it's for, and what you'll use the key for</label>\
         <input id=about name=about maxlength=500 required value='{about}'>\
         <p><button>Ask for approval</button></p></form>{close}",
        close = if first { "" } else { "</details>" },
        // Out of the way for someone who came for something else.
        open = match (first, notice.is_empty()) {
            (true, _) => "<h2>Ask for a program</h2>",
            (false, true) => "<details><summary>Ask for a new program</summary>",
            (false, false) => "<details open><summary>Ask for a new program</summary>",
        },
        csrf = escape(&sess.csrf),
        name = escape(&f.name),
        slug = escape(&f.slug),
        url = escape(&f.url),
        about = escape(&f.about),
    )
}

fn approver_html(conn: &Connection, sess: &Session) -> rusqlite::Result<String> {
    let facts = |r: &Request| -> rusqlite::Result<String> {
        let account = match db::user_for_hc(conn, &r.hc_id)? {
            Some((_, name)) => format!(
                ", <a href='/u/{name}'>{name}</a> on Ember",
                name = escape(&name)
            ),
            None => String::new(),
        };
        Ok(format!(
            "<h3>{name}</h3><p>{about}</p>\
             <p>Page: <a href='{url}' rel='noopener nofollow'>{url}</a><br>\
             Asked by: {slack}{account}<br>Address: /p/{slug}</p>",
            name = escape(&r.name),
            about = escape(&r.about),
            url = escape(&r.url),
            slack = slack_link(&r.slack_id),
            slug = escape(&r.slug),
        ))
    };
    let mut waiting = String::new();
    // Oldest first: they have waited longest.
    for r in requests(conn, "status = ?1", "waiting")?.iter().rev() {
        let id = r.id.to_string();
        waiting.push_str(&facts(r)?);
        for (decision, label, quiet) in
            [("approve", "Approve", false), ("decline", "Decline", true)]
        {
            waiting.push_str(&button(
                sess,
                "decide",
                &[("id", &id), ("decision", decision)],
                label,
                quiet,
            ));
        }
    }
    let mut out = if waiting.is_empty() {
        "<h1>Program requests</h1><p>None waiting.</p>".to_string()
    } else {
        format!(
            "<h1>Program requests</h1>\
             <p>A yes lets this person make keys that read the exact times <strong>anyone</strong> \
             on this server worked. Check on Slack that they really run the program.</p>{waiting}"
        )
    };
    let mut running = String::new();
    for (status, decision, label) in [("approved", "off", "Turn off"), ("off", "on", "Turn on")] {
        for r in requests(conn, "status = ?1", status)? {
            let id = r.id.to_string();
            running.push_str(&format!(
                "{}<p>{} working keys</p>{}",
                facts(&r)?,
                working_keys(conn, &r.slug)?.len(),
                button(
                    sess,
                    "decide",
                    &[("id", &id), ("decision", decision)],
                    label,
                    true
                )
            ));
        }
    }
    if !running.is_empty() {
        out.push_str(&format!(
            "<details><summary>Approved programs</summary><p>Turning one off stops all its keys \
             at once. Turned on again, it needs new keys.</p>{running}</details>"
        ));
    }
    Ok(out)
}

#[cfg(test)]
#[path = "program_requests_tests.rs"]
mod tests;
