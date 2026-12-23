//! A small web page for reviewers, so nobody has to use curl.
//!
//! A reviewer signs in at `/p/<slug>/login` with the program key and a name.
//! The key is checked once and never stored in the browser: the cookie holds
//! a random session id, and the server keeps only its hash (with an 8-hour
//! expiry and the reviewer's name). Every POST carries a per-session CSRF
//! token and goes through the same code as the JSON API in `programs.rs`.
//! Plain HTML forms, no scripts.

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::{Form, Router};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::Value;

use crate::api::{escape, hours, now, AppState};
use crate::brand::{self, HEADER};
use crate::db;
use crate::programs::{self, ManualBody, Program, ReleaseBody, ReviewBody, Week};
use crate::release::Releases;

const COOKIE: &str = "ember_review";
/// How long a sign-in lasts.
const SESSION_SECS: i64 = 8 * 3600;

const EXTRA_CSS: &str = "form{margin:.5rem 0}\
    button{min-height:44px;margin-top:.4rem}.quiet{background:none;color:var(--fg);border:2px solid var(--fg)}.quiet:hover{background:var(--track)}\
    .card{border-top:2px solid var(--fg);padding:1rem 0 1.4rem}.card h4{font-size:1.05rem;margin:0 0 .3rem}summary{cursor:pointer;font-weight:600}\
    .pair{display:grid;grid-template-columns:minmax(0,1fr) minmax(0,2fr);gap:0 14px}.pair label{white-space:nowrap}\
    @media(max-width:480px){.pair{grid-template-columns:minmax(0,1fr)}}\
    .err{color:#b00020;font-weight:600}.good{color:#070;font-weight:600}\
    .scroll{overflow-x:auto}.scroll table{min-width:29rem}\
    .scroll td:first-child{min-width:7rem;overflow-wrap:anywhere}details{margin:.3rem 0}\
    @media(max-width:480px){.scroll table{min-width:0;font-size:.8rem}.scroll td,.scroll th{padding-left:7px}.scroll th{font-size:.7rem}.scroll td:first-child{min-width:4.4rem}}\
    @media(prefers-color-scheme:dark){.err{color:#ff8a80}.good{color:#6d6}}";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/p/{slug}", get(queue_page))
        .route("/p/{slug}/login", get(login_form).post(login_post))
        .route("/p/{slug}/logout", get(logout_form).post(logout_post))
        .route("/p/{slug}/totals", get(totals_page))
        .route("/p/{slug}/review/{id}", axum::routing::post(review_post))
        .route("/p/{slug}/release/{id}", axum::routing::post(release_post))
        .route(
            "/p/{slug}/release/{id}/undo",
            axum::routing::post(undo_post),
        )
        .route("/p/{slug}/hardware", axum::routing::post(hardware_post))
}

// ---- pages ---------------------------------------------------------------------

fn page(title: &str, status: StatusCode, body: &str) -> Response {
    let html = format!(
        "{head}<style>{EXTRA_CSS}</style><body>{HEADER}{body}</main>",
        head = brand::head(&escape(title))
    );
    (status, [(header::CACHE_CONTROL, "no-store")], Html(html)).into_response()
}

fn notice_html(notice: &Option<(bool, String)>) -> String {
    match notice {
        Some((true, m)) => format!("<p class=good role=status>{}</p>", escape(m)),
        Some((false, m)) => format!("<p class=err role=alert>{}</p>", escape(m)),
        None => String::new(),
    }
}

fn error_text(e: &(StatusCode, axum::Json<Value>)) -> String {
    e.1 .0["error"]
        .as_str()
        .unwrap_or("something went wrong")
        .to_string()
}

// ---- sessions -------------------------------------------------------------------

struct Session {
    reviewer: String,
    csrf: String,
}

fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).expect("the system has a random number source");
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

fn cookie_value(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == COOKIE)
        .map(|(_, v)| v)
}

/// Make a session for `reviewer`, remembering which key opened it so that
/// revoking the key ends the session. Returns the cookie value.
fn create_session(
    conn: &Connection,
    slug: &str,
    reviewer: &str,
    key: &str,
) -> rusqlite::Result<(String, String)> {
    let at = now();
    conn.execute(
        "DELETE FROM program_sessions WHERE expires_at <= ?1",
        params![at],
    )?;
    let sid = random_hex(32);
    let csrf = random_hex(16);
    conn.execute(
        "INSERT INTO program_sessions (id_hash, program, reviewer, csrf, key_hash, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            db::hash_token(&sid),
            slug,
            reviewer,
            csrf,
            db::hash_token(key),
            at + SESSION_SECS
        ],
    )?;
    Ok((sid, csrf))
}

/// The live session behind the request's cookie, for this program.
fn session(conn: &Connection, headers: &HeaderMap, slug: &str) -> Option<Session> {
    let sid = cookie_value(headers)?;
    conn.query_row(
        "SELECT s.reviewer, s.csrf FROM program_sessions s
         JOIN program_keys k ON k.key_hash = s.key_hash AND k.revoked = 0
         WHERE s.id_hash = ?1 AND s.program = ?2 AND s.expires_at > ?3",
        params![db::hash_token(sid), slug, now()],
        |r| {
            Ok(Session {
                reviewer: r.get(0)?,
                csrf: r.get(1)?,
            })
        },
    )
    .optional()
    .ok()
    .flatten()
}

fn session_cookie(sid: &str, max_age: i64) -> String {
    format!("{COOKIE}={sid}; Path=/p; Max-Age={max_age}; HttpOnly; Secure; SameSite=Strict")
}

fn to_login(slug: &str) -> Response {
    Redirect::to(&format!("/p/{}/login", ember_core::encode(slug))).into_response()
}

/// Compare without stopping at the first difference.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

fn csrf_refused(slug: &str) -> Response {
    page(
        "Form expired",
        StatusCode::FORBIDDEN,
        &format!(
            "<h1>That form didn't check out</h1>\
             <p>It was missing its security token or was sent from another site. \
             Nothing was changed. <a href='/p/{}'>Go back and try again</a>.</p>",
            escape(&ember_core::encode(slug))
        ),
    )
}

// ---- sign in and out ----------------------------------------------------------------

fn login_html(slug: &str, error: Option<&str>) -> String {
    let notice = error.map(|e| (false, e.to_string()));
    format!(
        "<h1>Review: {slug}</h1>{notice}\
         <p>Sign in with this program's key and your name. The key is checked once and \
         isn't kept in your browser.</p>\
         <form method=post action='/p/{slug}/login'>\
         <label for=key>Program key</label>\
         <input id=key name=key type=password autocomplete=off required>\
         <label for=reviewer>Your name (shown on what you decide)</label>\
         <input id=reviewer name=reviewer type=text maxlength=60 required>\
         <p><button type=submit>Sign in</button></p></form>",
        slug = escape(slug),
        notice = notice_html(&notice),
    )
}

async fn login_form(Path(slug): Path<String>) -> Response {
    page("Reviewer sign-in", StatusCode::OK, &login_html(&slug, None))
}

#[derive(Deserialize)]
struct LoginForm {
    key: String,
    reviewer: String,
}

async fn login_post(
    State(s): State<AppState>,
    Path(slug): Path<String>,
    Form(f): Form<LoginForm>,
) -> Response {
    let conn = db::lock(&s.conn);
    let reviewer = f.reviewer.trim();
    if reviewer.is_empty() || reviewer.chars().count() > 60 {
        return page(
            "Reviewer sign-in",
            StatusCode::BAD_REQUEST,
            &login_html(&slug, Some("Your name: 1-60 characters.")),
        );
    }
    if let Err(e) = programs::authorize_key(&conn, f.key.trim(), &slug) {
        return page(
            "Reviewer sign-in",
            e.0,
            &login_html(&slug, Some(&error_text(&e))),
        );
    }
    let Ok((sid, _)) = create_session(&conn, &slug, reviewer, f.key.trim()) else {
        return page(
            "Reviewer sign-in",
            StatusCode::INTERNAL_SERVER_ERROR,
            &login_html(&slug, Some("Could not start a session.")),
        );
    };
    (
        StatusCode::SEE_OTHER,
        [
            (
                header::LOCATION,
                format!("/p/{}", ember_core::encode(&slug)),
            ),
            (header::SET_COOKIE, session_cookie(&sid, SESSION_SECS)),
            (header::CACHE_CONTROL, "no-store".to_string()),
        ],
    )
        .into_response()
}

async fn logout_form(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
) -> Response {
    let conn = db::lock(&s.conn);
    let Some(sess) = session(&conn, &headers, &slug) else {
        return to_login(&slug);
    };
    page(
        "Sign out",
        StatusCode::OK,
        &format!(
            "<h1>Sign out?</h1><p>You are signed in as {}.</p>\
             <form method=post action='/p/{slug}/logout'>\
             <input type=hidden name=csrf value='{}'>\
             <button type=submit>Sign out</button></form>\
             <p><a href='/p/{slug}'>Back to the queue</a></p>",
            escape(&sess.reviewer),
            escape(&sess.csrf),
            slug = escape(&ember_core::encode(&slug)),
        ),
    )
}

#[derive(Deserialize)]
struct CsrfOnly {
    #[serde(default)]
    csrf: String,
}

async fn logout_post(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Form(f): Form<CsrfOnly>,
) -> Response {
    let conn = db::lock(&s.conn);
    let Some(sess) = session(&conn, &headers, &slug) else {
        return to_login(&slug);
    };
    if !same(&f.csrf, &sess.csrf) {
        return csrf_refused(&slug);
    }
    if let Some(sid) = cookie_value(&headers) {
        let _ = conn.execute(
            "DELETE FROM program_sessions WHERE id_hash = ?1",
            params![db::hash_token(sid)],
        );
    }
    (
        StatusCode::SEE_OTHER,
        [
            (
                header::LOCATION,
                format!("/p/{}/login", ember_core::encode(&slug)),
            ),
            (header::SET_COOKIE, session_cookie("", 0)),
        ],
    )
        .into_response()
}

// ---- the queue ------------------------------------------------------------------------

#[derive(Deserialize)]
struct WeekParam {
    week: Option<String>,
}

fn head_nav(slug: &str, week: &Week, sess: &Session, here: &str) -> String {
    let slug = escape(&ember_core::encode(slug));
    let (start, prev, next) = (week.start_date(), week.shifted(-1), week.shifted(1));
    format!(
        "<h1>{name}</h1>\
         <p class=muted>Week {start} to {end} (Monday to Sunday, UTC). Signed in as {who}.</p>\
         <p class=tabs>{queue}{totals}<a href='/p/{slug}/logout'>Sign out</a></p>\
         <p class=tabs><a href='{path}?week={prev}'>&larr; Previous week</a>\
         <a href='{path}?week={next}'>Next week &rarr;</a></p>",
        path = if here == "totals" {
            format!("/p/{slug}/totals")
        } else {
            format!("/p/{slug}")
        },
        name = escape(&week_title(here)),
        end = week.end_date(),
        who = escape(&sess.reviewer),
        queue = nav_link(&format!("/p/{slug}?week={start}"), "Queue", here == "queue"),
        totals = nav_link(
            &format!("/p/{slug}/totals?week={start}"),
            "Totals",
            here == "totals"
        ),
    )
}

fn nav_link(href: &str, label: &str, current: bool) -> String {
    if current {
        format!("<b aria-current=page>{label}</b>")
    } else {
        format!("<a href='{href}'>{label}</a>")
    }
}

fn week_title(here: &str) -> String {
    if here == "totals" {
        "Weekly totals".into()
    } else {
        "Review queue".into()
    }
}

/// `1 note`, `2 notes`; `held` and `released` stay as they are.
fn counted(n: usize, word: &str) -> String {
    let s = if n != 1 && word == "note" { "s" } else { "" };
    format!("{n} {word}{s}")
}

fn count(v: &Value) -> usize {
    v.as_array().map_or(0, Vec::len)
}

/// Hours as a number for a form field: up to 4 decimals, no trailing zeros.
fn hours_field(secs: i64) -> String {
    let h = format!("{:.4}", secs as f64 / 3600.0);
    h.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn submission_card(slug: &str, week: &str, csrf: &str, sub: &Value, card: &str) -> String {
    let id = sub["id"].as_str().unwrap_or("");
    let verified = sub["verified_secs"].as_i64().unwrap_or(0);
    let block = |key: &str, label: &str| -> String {
        let items: String = sub[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|f| {
                if f.starts_with(ember_core::receipt::MANY_HOURS_NOTE) {
                    format!("<li><strong>{}</strong></li>", escape(f))
                } else {
                    format!("<li>{}</li>", escape(f))
                }
            })
            .collect();
        if items.is_empty() {
            String::new()
        } else {
            format!(
                "<details><summary>{}</summary><ul>{items}</ul></details>",
                counted(count(&sub[key]), label)
            )
        }
    };
    // The many-hours note is shown open, not folded, so a reviewer sees it.
    let obvious: String = sub["notes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|n| n.starts_with(ember_core::receipt::MANY_HOURS_NOTE))
        .map(|n| format!("<p><strong>{}</strong></p>", escape(n)))
        .collect();
    let released = sub["released_at"].is_i64();
    let hold_word = if released { "released" } else { "held" };
    let flags = obvious + &block("flags", hold_word) + &block("notes", "note") + card;
    let action = format!(
        "/p/{}/review/{}",
        escape(&ember_core::encode(slug)),
        escape(&ember_core::encode(id))
    );
    let hidden = format!(
        "<input type=hidden name=csrf value='{}'><input type=hidden name=week value='{}'>",
        escape(csrf),
        escape(week)
    );
    let decided = match sub["decision"]["decision"].as_str() {
        Some(d) => format!(
            "<p class=muted>Last decision: {} ({}) by {}: {}</p>",
            escape(d),
            hours(sub["decision"]["approved_secs"].as_i64().unwrap_or(0)),
            escape(sub["decision"]["reviewer"].as_str().unwrap_or("")),
            escape(sub["decision"]["note"].as_str().unwrap_or(""))
        ),
        None => String::new(),
    };
    let release = release_html(slug, id, &hidden, sub);
    format!(
        "<div class=card><h4>{user}: <a href='/s/{eid}'>{project}</a></h4>\
         <p>Claimed {claimed} · log supports {supported} · verified {verified_h} · {nflags} {hold_word} · {nnotes}</p>\
         {flags}{release}{decided}\
         <form method=post action='{action}'>{hidden}<input type=hidden name=decision value=approve>\
         <div class=pair><div><label for=h-{eid}>Approved hours</label>\
         <input id=h-{eid} name=approved_hours type=number step=any min=0 value='{field}'></div>\
         <div><label for=o-{eid}>Reason, if more than verified</label>\
         <input id=o-{eid} name=override_reason type=text maxlength=500></div></div>\
         <label for=n-{eid}>Note</label>\
         <textarea id=n-{eid} name=note rows=2 maxlength=1000 required></textarea>\
         <p><button type=submit>Approve</button></p></form>\
         <details><summary>Reject instead</summary>\
         <form method=post action='{action}'>{hidden}<input type=hidden name=decision value=reject>\
         <label for=r-{eid}>Why reject</label>\
         <textarea id=r-{eid} name=note rows=2 maxlength=1000 required></textarea>\
         <p><button type=submit class=quiet>Reject</button></p></form></details></div>",
        user = escape(sub["username"].as_str().unwrap_or("")),
        project = escape(sub["project"].as_str().unwrap_or("")),
        eid = escape(&ember_core::encode(id)),
        claimed = hours(sub["claimed_secs"].as_i64().unwrap_or(0)),
        supported = hours(sub["supported_secs"].as_i64().unwrap_or(0)),
        verified_h = hours(verified),
        nflags = count(&sub["flags"]),
        nnotes = counted(count(&sub["notes"]), "note"),
        field = hours_field(verified),
    )
}

/// What this program last did about the hold, and the form to release it or
/// to undo that, or why it can't be released.
fn release_html(slug: &str, id: &str, hidden: &str, sub: &Value) -> String {
    let eid = escape(&ember_core::encode(id));
    let last = &sub["release"];
    let mut out = String::new();
    if let Some(at) = last["at"].as_i64() {
        out = format!(
            "<p class=muted>{} on {} (UTC) by {}: {}</p>",
            if last["action"] == "undo" {
                "Release undone"
            } else {
                "Hold released"
            },
            ember_core::utc_date(at),
            escape(last["reviewer"].as_str().unwrap_or("")),
            escape(last["reason"].as_str().unwrap_or(""))
        );
    }
    let form = |path: &str, label: &str, button: &str| {
        format!(
            "<form method=post action='/p/{slug}/release/{eid}{path}'>{hidden}\
             <label for=l-{eid}>{label} (logged with your name)</label>\
             <textarea id=l-{eid} name=reason rows=2 maxlength=1000 required></textarea>\
             <p><button type=submit class=quiet>{button}</button></p></form>",
            slug = escape(&ember_core::encode(slug)),
        )
    };
    if sub["released_at"].is_i64() {
        out += &form("/undo", "Why undo the release", "Undo release");
    } else if sub["can_release"] == true {
        out += &form("", "Why release the hold for this program", "Release hold");
    } else if sub["held"] == true {
        out += "<p class=muted>This hold can't be released: the log or a clock failed a check, \
                or another account has the same log.</p>";
    }
    out
}

fn hardware_form(slug: &str, week: &Week, csrf: &str, people: &[String]) -> String {
    let options: String = people
        .iter()
        .map(|p| format!("<option>{}</option>", escape(p)))
        .collect();
    format!(
        "<h2>Add hardware hours</h2>\
         <p class=muted>For work Ember can't see, like soldering or CAD.</p>\
         <form method=post action='/p/{slug}/hardware'>\
         <input type=hidden name=csrf value='{csrf}'>\
         <label for=hu>Member</label><select id=hu name=username required>{options}</select>\
         <label for=hw>Any date in the week</label>\
         <input id=hw name=week type=date value='{start}' required>\
         <label for=hh>Hours</label>\
         <input id=hh name=hours type=number step=any min=0 max=80 required>\
         <label for=he>Evidence link (https)</label>\
         <input id=he name=evidence_url type=url placeholder='https://lapse.hackclub.com/...' required>\
         <label for=hn>Note</label>\
         <textarea id=hn name=note rows=2 maxlength=1000 required></textarea>\
         <p><button type=submit>Add hours</button></p></form>",
        slug = escape(&ember_core::encode(slug)),
        csrf = escape(csrf),
        start = week.start_date(),
    )
}

/// The folded reviewer card, as this program sees it: with its own releases.
fn reviewer_card(public_url: &str, conn: &Connection, slug: &str, id: &str) -> String {
    let Ok(Some(mut l)) = crate::card::load(conn, id) else {
        return String::new();
    };
    let Ok(releases) = Releases::load(conn, slug, l.sub.user) else {
        return String::new();
    };
    releases.apply(id, &mut l.stored);
    l.sub.verified_secs = releases.verified(conn, id).unwrap_or(l.sub.verified_secs);
    crate::card::details_html(&l.input(public_url))
}

fn queue_view(
    public_url: &str,
    conn: &Connection,
    slug: &str,
    sess: &Session,
    week: &Week,
    notice: Option<(bool, String)>,
    status: StatusCode,
) -> Response {
    let data = match programs::queue(conn, slug, week, None, None) {
        Ok(d) => d,
        Err(e) => {
            return page(
                "Review queue",
                e.0,
                &format!("<p class=err>{}</p>", escape(&error_text(&e))),
            )
        }
    };
    let subs = data["submissions"].as_array().cloned().unwrap_or_default();
    let mut crews: Vec<(String, String)> = Vec::new();
    for s in &subs {
        let key = (
            s["team"].as_str().unwrap_or("").to_string(),
            s["crew"].as_str().unwrap_or("").to_string(),
        );
        if !crews.contains(&key) {
            crews.push(key);
        }
    }
    let start = week.start_date();
    let mut body = head_nav(slug, week, sess, "queue");
    body.push_str(&notice_html(&notice));
    let pending: Vec<&Value> = subs.iter().filter(|s| s["state"] == "pending").collect();
    body.push_str(&format!(
        "<h2>Waiting for a decision ({})</h2>",
        pending.len()
    ));
    if pending.is_empty() {
        body.push_str("<p>Nothing is waiting this week.</p>");
    }
    for (team, crew) in &crews {
        let mine: Vec<&&Value> = pending
            .iter()
            .filter(|s| s["crew"] == crew.as_str() && s["team"] == team.as_str())
            .collect();
        if mine.is_empty() {
            continue;
        }
        body.push_str(&format!(
            "<h3>{} <span class=muted>({})</span></h3>",
            escape(crew),
            escape(team)
        ));
        for s in mine {
            let id = s["id"].as_str().unwrap_or("");
            let card = reviewer_card(public_url, conn, slug, id);
            body.push_str(&submission_card(slug, &start, &sess.csrf, s, &card));
        }
    }
    let done: Vec<&Value> = subs.iter().filter(|s| s["state"] != "pending").collect();
    if !done.is_empty() {
        body.push_str(
            "<h2>Already decided</h2><div class=scroll><table>\
                       <tr><th>Who</th><th>Crew</th><th>Decision</th><th>Hours</th></tr>",
        );
        for s in done {
            body.push_str(&format!(
                "<tr><td><a href='/s/{}'>{}</a></td><td>{}</td><td>{}</td><td>{}</td></tr>",
                escape(&ember_core::encode(s["id"].as_str().unwrap_or(""))),
                escape(s["username"].as_str().unwrap_or("")),
                escape(s["crew"].as_str().unwrap_or("")),
                escape(s["state"].as_str().unwrap_or("")),
                hours(s["decision"]["approved_secs"].as_i64().unwrap_or(0)),
            ));
        }
        body.push_str("</table></div>");
        // A decided receipt whose hold was released keeps its forms, so the
        // release can be undone and the decision changed.
        for s in subs
            .iter()
            .filter(|s| s["state"] != "pending" && s["release"].is_object())
        {
            let card = reviewer_card(public_url, conn, slug, s["id"].as_str().unwrap_or(""));
            body.push_str(&submission_card(slug, &start, &sess.csrf, s, &card));
        }
    }
    let people = programs::roster_usernames(conn, slug).unwrap_or_default();
    body.push_str(&hardware_form(slug, week, &sess.csrf, &people));
    page("Review queue", status, &body)
}

/// Sign-in check shared by every page: a live session for this program, or a
/// redirect to the sign-in form.
fn guard(conn: &Connection, headers: &HeaderMap, slug: &str) -> Result<Session, Response> {
    session(conn, headers, slug).ok_or_else(|| to_login(slug))
}

fn week_or_400(raw: Option<&str>) -> Result<Week, Response> {
    Week::parse(raw).map_err(|e| {
        page(
            "Review queue",
            e.0,
            &format!("<p class=err>{}</p>", escape(&error_text(&e))),
        )
    })
}

async fn queue_page(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Query(q): Query<WeekParam>,
) -> Response {
    let conn = db::lock(&s.conn);
    let sess = match guard(&conn, &headers, &slug) {
        Ok(x) => x,
        Err(r) => return r,
    };
    let week = match week_or_400(q.week.as_deref()) {
        Ok(w) => w,
        Err(r) => return r,
    };
    queue_view(
        &s.public_url,
        &conn,
        &slug,
        &sess,
        &week,
        None,
        StatusCode::OK,
    )
}

// ---- deciding --------------------------------------------------------------------------------

#[derive(Deserialize)]
struct ReviewForm {
    #[serde(default)]
    csrf: String,
    #[serde(default)]
    week: String,
    decision: String,
    #[serde(default)]
    approved_hours: String,
    #[serde(default)]
    note: String,
    #[serde(default)]
    override_reason: String,
}

fn program_of(conn: &Connection, slug: &str) -> Option<Program> {
    programs::program_settings(conn, slug).ok().flatten()
}

async fn review_post(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path((slug, id)): Path<(String, String)>,
    Form(f): Form<ReviewForm>,
) -> Response {
    let conn = db::lock(&s.conn);
    let sess = match guard(&conn, &headers, &slug) {
        Ok(x) => x,
        Err(r) => return r,
    };
    if !same(&f.csrf, &sess.csrf) {
        return csrf_refused(&slug);
    }
    let week = Week::parse(Some(&f.week))
        .or_else(|_| Week::parse(None))
        .expect("this week parses");
    let Some(prog) = program_of(&conn, &slug) else {
        return page(
            "Review queue",
            StatusCode::NOT_FOUND,
            "<p class=err>No such program.</p>",
        );
    };
    // Blank hours means "what the receipt verified".
    let approved_secs = match f.approved_hours.trim() {
        "" => None,
        h if f.decision == "approve" => match h.parse::<f64>() {
            Ok(v) if v.is_finite() && v > 0.0 && v <= 200.0 => {
                let secs = (v * 3600.0).round() as i64;
                // The prefilled value is rounded for display; don't let that
                // look like a tiny override.
                let verified = programs::verified_here(&conn, &slug, &id).unwrap_or(0);
                Some(if (secs - verified).abs() <= 1 {
                    verified
                } else {
                    secs
                })
            }
            _ => {
                return queue_view(
                    &s.public_url,
                    &conn,
                    &slug,
                    &sess,
                    &week,
                    Some((false, "Approved hours must be a number more than 0.".into())),
                    StatusCode::BAD_REQUEST,
                )
            }
        },
        _ => None,
    };
    let body = ReviewBody {
        decision: f.decision.clone(),
        approved_secs,
        note: f.note.clone(),
        reviewer: sess.reviewer.clone(),
        override_reason: Some(f.override_reason.clone()).filter(|r| !r.trim().is_empty()),
    };
    match programs::decide(&conn, &slug, &prog, &id, &body) {
        Ok(v) => {
            let msg = if v["decision"] == "approved" {
                format!(
                    "Approved {} for {}.",
                    hours(v["approved_secs"].as_i64().unwrap_or(0)),
                    v["username"].as_str().unwrap_or("")
                )
            } else {
                format!(
                    "Rejected the submission from {}.",
                    v["username"].as_str().unwrap_or("")
                )
            };
            queue_view(
                &s.public_url,
                &conn,
                &slug,
                &sess,
                &week,
                Some((true, msg)),
                StatusCode::OK,
            )
        }
        Err(e) => queue_view(
            &s.public_url,
            &conn,
            &slug,
            &sess,
            &week,
            Some((false, error_text(&e))),
            e.0,
        ),
    }
}

#[derive(Deserialize)]
struct ReleaseForm {
    #[serde(default)]
    csrf: String,
    #[serde(default)]
    week: String,
    #[serde(default)]
    reason: String,
}

async fn release_post(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path((slug, id)): Path<(String, String)>,
    Form(f): Form<ReleaseForm>,
) -> Response {
    release_or_undo(&s, &headers, &slug, &id, f, false)
}

async fn undo_post(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path((slug, id)): Path<(String, String)>,
    Form(f): Form<ReleaseForm>,
) -> Response {
    release_or_undo(&s, &headers, &slug, &id, f, true)
}

fn release_or_undo(
    s: &AppState,
    headers: &HeaderMap,
    slug: &str,
    id: &str,
    f: ReleaseForm,
    undo: bool,
) -> Response {
    let conn = db::lock(&s.conn);
    let sess = match guard(&conn, headers, slug) {
        Ok(x) => x,
        Err(r) => return r,
    };
    if !same(&f.csrf, &sess.csrf) {
        return csrf_refused(slug);
    }
    let week = Week::parse(Some(&f.week))
        .or_else(|_| Week::parse(None))
        .expect("this week parses");
    let body = ReleaseBody {
        reason: f.reason,
        reviewer: sess.reviewer.clone(),
    };
    let (notice, status) = match programs::release_hold(&conn, slug, id, &body, undo) {
        Ok(v) => {
            let who = v["username"].as_str().unwrap_or("");
            let approved = v["approved_secs"].as_i64().unwrap_or(0);
            let msg = if !undo {
                format!(
                    "Released the hold for {who}. The receipt now verifies {} in this program.",
                    hours(v["verified_secs"].as_i64().unwrap_or(0))
                )
            } else if approved > 0 {
                format!(
                    "Undid the release for {who}. {} is still approved: decide again below to change that.",
                    hours(approved)
                )
            } else {
                format!("Undid the release for {who}. The receipt is held again.")
            };
            ((true, msg), StatusCode::OK)
        }
        Err(e) => ((false, error_text(&e)), e.0),
    };
    queue_view(
        &s.public_url,
        &conn,
        slug,
        &sess,
        &week,
        Some(notice),
        status,
    )
}

#[derive(Deserialize)]
struct HardwareForm {
    #[serde(default)]
    csrf: String,
    username: String,
    week: String,
    hours: String,
    evidence_url: String,
    #[serde(default)]
    note: String,
}

async fn hardware_post(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Form(f): Form<HardwareForm>,
) -> Response {
    let conn = db::lock(&s.conn);
    let sess = match guard(&conn, &headers, &slug) {
        Ok(x) => x,
        Err(r) => return r,
    };
    if !same(&f.csrf, &sess.csrf) {
        return csrf_refused(&slug);
    }
    let week = Week::parse(Some(&f.week))
        .or_else(|_| Week::parse(None))
        .expect("this week parses");
    let Some(prog) = program_of(&conn, &slug) else {
        return page(
            "Review queue",
            StatusCode::NOT_FOUND,
            "<p class=err>No such program.</p>",
        );
    };
    let Ok(hours_value) = f.hours.trim().parse::<f64>() else {
        return queue_view(
            &s.public_url,
            &conn,
            &slug,
            &sess,
            &week,
            Some((false, "Hours must be a number.".into())),
            StatusCode::BAD_REQUEST,
        );
    };
    let body = ManualBody {
        username: f.username,
        week: f.week,
        hours: hours_value,
        evidence_url: f.evidence_url,
        note: f.note,
        reviewer: sess.reviewer.clone(),
    };
    match programs::add_hours(&conn, &slug, &prog, &body) {
        Ok(v) => {
            let msg = format!(
                "Added {} of manual (hardware) time for {}.",
                hours(v["manual_secs"].as_i64().unwrap_or(0)),
                v["username"].as_str().unwrap_or("")
            );
            queue_view(
                &s.public_url,
                &conn,
                &slug,
                &sess,
                &week,
                Some((true, msg)),
                StatusCode::OK,
            )
        }
        Err(e) => queue_view(
            &s.public_url,
            &conn,
            &slug,
            &sess,
            &week,
            Some((false, error_text(&e))),
            e.0,
        ),
    }
}

// ---- totals ---------------------------------------------------------------------------------------

fn totals_row(label: &str, v: &Value) -> String {
    let h = |k: &str| hours(v[k].as_i64().unwrap_or(0));
    format!(
        "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
        escape(label),
        h("credited_secs"),
        h("verified_secs"),
        h("approved_secs"),
        h("manual_secs"),
        h("approved_total_secs"),
    )
}

const TOTALS_HEAD: &str =
    "<div class=scroll><table><tr><th></th><th>Credited</th><th>Verified</th>\
    <th>Approved</th><th>Manual</th><th>Total</th></tr>";

async fn totals_page(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Query(q): Query<WeekParam>,
) -> Response {
    let conn = db::lock(&s.conn);
    let sess = match guard(&conn, &headers, &slug) {
        Ok(x) => x,
        Err(r) => return r,
    };
    let week = match week_or_400(q.week.as_deref()) {
        Ok(w) => w,
        Err(r) => return r,
    };
    let Some(prog) = program_of(&conn, &slug) else {
        return page(
            "Totals",
            StatusCode::NOT_FOUND,
            "<p class=err>No such program.</p>",
        );
    };
    let data = match programs::week_totals(&conn, &slug, &prog, &week) {
        Ok(d) => d,
        Err(e) => {
            return page(
                "Totals",
                e.0,
                &format!("<p class=err>{}</p>", escape(&error_text(&e))),
            )
        }
    };
    let mut body = head_nav(&slug, &week, &sess, "totals");
    body.push_str(
        "<p class=muted>Credited: counted by Ember. Verified: backed by a receipt. \
         Approved: signed off by a reviewer. Manual (hardware): added by hand. \
         Total: approved plus manual.</p>",
    );
    body.push_str("<h2>Teams</h2>");
    body.push_str(TOTALS_HEAD);
    for t in data["teams"].as_array().into_iter().flatten() {
        body.push_str(&totals_row(t["team"].as_str().unwrap_or(""), t));
    }
    body.push_str("</table></div>");
    for t in data["teams"].as_array().into_iter().flatten() {
        let avg = &t["average_per_crew"];
        body.push_str(&format!(
            "<p class=muted>{}: {} active {}. Average per crew: total {}, credited {}.</p>",
            escape(t["team"].as_str().unwrap_or("")),
            t["active_crews"].as_i64().unwrap_or(0),
            if t["active_crews"] == 1 {
                "crew"
            } else {
                "crews"
            },
            hours(avg["approved_total_secs"].as_f64().unwrap_or(0.0).round() as i64),
            hours(avg["credited_secs"].as_f64().unwrap_or(0.0).round() as i64),
        ));
    }
    body.push_str("<h2>Crews</h2>");
    for c in data["crews"].as_array().into_iter().flatten() {
        body.push_str(&format!(
            "<h3>{} <span class=muted>({})</span></h3>",
            escape(c["name"].as_str().unwrap_or("")),
            escape(c["team"].as_str().unwrap_or(""))
        ));
        body.push_str(TOTALS_HEAD);
        body.push_str(&totals_row("Crew", c));
        for m in c["members"].as_array().into_iter().flatten() {
            body.push_str(&totals_row(m["username"].as_str().unwrap_or(""), m));
        }
        body.push_str("</table></div>");
        if c["excluded_suspended"].as_i64().unwrap_or(0) > 0 {
            body.push_str("<p class=muted>Suspended accounts are left out.</p>");
        }
    }
    page("Weekly totals", StatusCode::OK, &body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    use crate::api::{router, AppState};

    /// 2026-12-02 12:00 UTC, a Wednesday. The week is 2026-11-30 to 2026-12-06.
    const WED: i64 = 1_796_212_800;
    const WEEK: &str = "2026-12-02";

    struct Rig {
        app: Router,
        conn: std::sync::Arc<std::sync::Mutex<Connection>>,
        key: String,
    }

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    fn key_in(out: &str) -> String {
        out.lines()
            .find(|l| l.starts_with("ember_pk_"))
            .unwrap()
            .to_string()
    }

    /// Program `afterglow` with a key, one crew (with an unfriendly name) and
    /// two members, and receipts for this week.
    fn rig() -> Rig {
        let state = AppState::new(db::open(":memory:").unwrap(), false);
        let conn = state.conn.clone();
        let key = {
            let c = db::lock(&conn);
            programs::run(&c, &args(&["create", "afterglow", "Afterglow"]), 1).unwrap();
            let out = programs::run(&c, &args(&["key", "afterglow"]), 2).unwrap();
            for (n, project) in [("ada", "robot"), ("grace", "robot")] {
                db::create_user(&c, n, &format!("token-{n}"), 0).unwrap();
                let uid = db::user_id(&c, n).unwrap().unwrap();
                if n == "ada" {
                    c.execute(
                        "INSERT INTO crews (program, name, team, created_at)
                         VALUES ('afterglow', '<b>Owls</b> & co', 'Moon', 0)",
                        [],
                    )
                    .unwrap();
                }
                c.execute(
                    "INSERT INTO crew_members (crew_id, user_id, project, added_at) VALUES (1, ?1, ?2, 0)",
                    params![uid, project],
                )
                .unwrap();
            }
            key_in(&out)
        };
        let r = Rig {
            app: router(state),
            conn,
            key,
        };
        r.submission("a1", "ada", 4_000, 3_600);
        r.submission("g1", "grace", 7_200, 7_200);
        r
    }

    #[test]
    fn the_card_counts_holds_and_notes_apart() {
        let sub = serde_json::json!({
            "id": "a1", "username": "ada", "project": "game",
            "claimed_secs": 3_600, "supported_secs": 3_600, "verified_secs": 0,
            "flags": ["Activity is unusually regular. Held out of verified time."],
            "notes": [], "held": true,
        });
        let html = submission_card("afterglow", WEEK, "x", &sub, "");
        assert!(html.contains("1 held · 0 notes"), "{html}");
        assert!(html.contains("<summary>1 held</summary>"));
        assert!(!html.contains("<summary>0 notes"));
        assert!(html.contains("Activity is unusually regular"));
        assert!(!html.contains("Many hours"));
        let note = format!(
            "{} 240 min of credit. The 1 commits show 3 changed lines in 1 files (from the submitter's git). Over 10 min of credit a line.",
            ember_core::receipt::MANY_HOURS_NOTE
        );
        let sub = serde_json::json!({
            "id": "a1", "username": "ada", "project": "game",
            "verified_secs": 14_400, "flags": [], "notes": [note], "held": false,
        });
        let html = submission_card("afterglow", WEEK, "x", &sub, "");
        assert!(html.contains("0 held · 1 note"), "{html}");
        let open = html
            .find(&format!("<p><strong>{}</strong></p>", escape(&note)))
            .unwrap();
        assert!(
            open < html.find("<details>").unwrap(),
            "shown before the folds"
        );
    }

    impl Rig {
        fn submission(&self, id: &str, user: &str, claimed: i64, verified: i64) {
            let c = db::lock(&self.conn);
            let uid = db::user_id(&c, user).unwrap().unwrap();
            let review = serde_json::json!({"review": {"recomputed_secs": claimed,
                "flags": [],
                "notes": ["Over an hour of time with no commits in the window."]}});
            db::save_submission(
                &c,
                &db::NewSubmission {
                    id,
                    user: uid,
                    project: "robot",
                    claimed_secs: claimed,
                    receipt: "{}",
                    review: &review.to_string(),
                    from: WED - 3_600,
                    to: WED,
                    verified_secs: verified,
                    first_ts: WED - 3_600,
                    last_ts: WED,
                    intervals: None,
                    verified_intervals: None,
                },
                WED,
            )
            .unwrap();
        }

        async fn send(
            &self,
            method: &str,
            uri: &str,
            cookie: Option<&str>,
            form: Option<&str>,
        ) -> (StatusCode, HeaderMap, String) {
            let mut req = Request::builder().method(method).uri(uri);
            if let Some(c) = cookie {
                req = req.header("cookie", format!("{COOKIE}={c}"));
            }
            let body = match form {
                Some(f) => {
                    req = req.header("content-type", "application/x-www-form-urlencoded");
                    Body::from(f.to_string())
                }
                None => Body::empty(),
            };
            let res = self
                .app
                .clone()
                .oneshot(req.body(body).unwrap())
                .await
                .unwrap();
            let (status, headers) = (res.status(), res.headers().clone());
            let bytes = res.into_body().collect().await.unwrap().to_bytes();
            (
                status,
                headers,
                String::from_utf8_lossy(&bytes).into_owned(),
            )
        }

        /// Sign in and return the cookie value.
        async fn login(&self, name: &str) -> String {
            let form = format!("key={}&reviewer={}", self.key, ember_core::encode(name));
            let (code, headers, _) = self
                .send("POST", "/p/afterglow/login", None, Some(&form))
                .await;
            assert_eq!(code, StatusCode::SEE_OTHER);
            let set = headers[header::SET_COOKIE].to_str().unwrap();
            set.strip_prefix(&format!("{COOKIE}="))
                .unwrap()
                .split(';')
                .next()
                .unwrap()
                .to_string()
        }
    }

    fn csrf_in(html: &str) -> String {
        let at = html.find("name=csrf value='").expect("a csrf field") + "name=csrf value='".len();
        html[at..].split('\'').next().unwrap().to_string()
    }

    fn enc(s: &str) -> String {
        ember_core::encode(s)
    }

    #[tokio::test]
    async fn signing_in_sets_a_locked_down_cookie_and_keeps_only_a_hash() {
        let r = rig();
        let form = format!("key={}&reviewer=Mara", r.key);
        let (code, headers, _) = r
            .send("POST", "/p/afterglow/login", None, Some(&form))
            .await;
        assert_eq!(code, StatusCode::SEE_OTHER);
        assert_eq!(headers[header::LOCATION], "/p/afterglow");
        let set = headers[header::SET_COOKIE].to_str().unwrap();
        for part in [
            "HttpOnly",
            "Secure",
            "SameSite=Strict",
            "Path=/p",
            "Max-Age=28800",
        ] {
            assert!(set.contains(part), "{part} missing in {set}");
        }
        assert!(!set.contains(&r.key), "the key is never put in the cookie");
        let sid = set
            .strip_prefix("ember_review=")
            .unwrap()
            .split(';')
            .next()
            .unwrap();
        assert_eq!(sid.len(), 64);
        let (stored, reviewer, expires): (String, String, i64) = db::lock(&r.conn)
            .query_row(
                "SELECT id_hash, reviewer, expires_at FROM program_sessions",
                [],
                |x| Ok((x.get(0)?, x.get(1)?, x.get(2)?)),
            )
            .unwrap();
        assert_ne!(stored, sid, "only a hash of the session id is stored");
        assert_eq!(stored, db::hash_token(sid));
        assert_eq!(reviewer, "Mara");
        assert!((expires - now() - 28_800).abs() < 5);
    }

    #[tokio::test]
    async fn the_wrong_key_does_not_sign_in() {
        let r = rig();
        {
            let c = db::lock(&r.conn);
            programs::run(&c, &args(&["create", "other", "Other"]), 0).unwrap();
            db::create_program_key(&c, "old", "ember_pk_old", 0).unwrap();
        }
        let other =
            key_in(&programs::run(&db::lock(&r.conn), &args(&["key", "other"]), 0).unwrap());
        for key in [other.as_str(), "ember_pk_old", "token-ada", "nonsense", ""] {
            let form = format!("key={key}&reviewer=Mara");
            let (code, headers, html) = r
                .send("POST", "/p/afterglow/login", None, Some(&form))
                .await;
            assert!(code.is_client_error(), "{key}: {code}");
            assert!(headers.get(header::SET_COOKIE).is_none(), "{key}");
            assert!(html.contains("class=err"), "{key}");
        }
        let n: i64 = db::lock(&r.conn)
            .query_row("SELECT COUNT(*) FROM program_sessions", [], |x| x.get(0))
            .unwrap();
        assert_eq!(n, 0);
        // A program that doesn't exist gets nowhere either.
        let form = format!("key={other}&reviewer=Mara");
        let (code, _, _) = r.send("POST", "/p/ghost/login", None, Some(&form)).await;
        assert!(code.is_client_error());
    }

    #[tokio::test]
    async fn pages_need_a_session_for_this_program() {
        let r = rig();
        for uri in ["/p/afterglow", "/p/afterglow/totals", "/p/afterglow/logout"] {
            let (code, headers, _) = r.send("GET", uri, None, None).await;
            assert_eq!(code, StatusCode::SEE_OTHER, "{uri}");
            assert_eq!(headers[header::LOCATION], "/p/afterglow/login");
        }
        let (code, _, html) = r.send("GET", "/p/afterglow/login", None, None).await;
        assert_eq!(code, StatusCode::OK);
        assert!(html.contains("type=password"));
        // A made-up cookie is no better.
        let (code, _, _) = r.send("GET", "/p/afterglow", Some("deadbeef"), None).await;
        assert_eq!(code, StatusCode::SEE_OTHER);
        // A session for one program is not good for another.
        let sid = r.login("Mara").await;
        let (code, _, _) = r.send("GET", "/p/other", Some(&sid), None).await;
        assert_eq!(code, StatusCode::SEE_OTHER);
    }

    #[tokio::test]
    async fn the_queue_lists_pending_receipts_by_crew_and_escapes_everything() {
        let r = rig();
        let sid = r.login("<script>alert(1)</script>").await;
        let (code, headers, html) = r
            .send(
                "GET",
                &format!("/p/afterglow?week={WEEK}"),
                Some(&sid),
                None,
            )
            .await;
        assert_eq!(code, StatusCode::OK);
        assert!(headers[header::CACHE_CONTROL]
            .to_str()
            .unwrap()
            .contains("no-store"));
        assert!(html.contains("Week 2026-11-30 to 2026-12-06"));
        assert!(
            html.contains("&lt;b&gt;Owls&lt;/b&gt; &amp; co"),
            "crew names are escaped"
        );
        assert!(!html.contains("<b>Owls"), "{html}");
        assert!(
            !html.contains("<script>alert"),
            "the reviewer name is escaped"
        );
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(html.contains("href='/s/a1'") && html.contains("href='/s/g1'"));
        assert!(html.contains("0 held · 1 note"), "{html}");
        assert!(html.contains("<summary>1 note</summary>"));
        assert!(!html.contains("<summary>0 held"));
        assert!(html.contains("Waiting for a decision (2)"));
        // Approved hours are prefilled with the verified time.
        assert!(html.contains("value='1'"), "ada's 3600 s verified");
        assert!(html.contains("value='2'"), "grace's 7200 s verified");
        assert!(html.contains("Add hardware hours") && html.contains("<option>ada</option>"));
        assert!(!html.contains("<script"), "no scripts on the page");
        let (code, _, _) = r
            .send("GET", "/p/afterglow?week=soon", Some(&sid), None)
            .await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn a_post_without_the_csrf_token_is_refused() {
        let r = rig();
        let sid = r.login("Mara").await;
        let uri = "/p/afterglow/review/a1";
        for form in [
            "decision=approve&note=ok".to_string(),
            "csrf=&decision=approve&note=ok".to_string(),
            "csrf=wrong&decision=approve&note=ok".to_string(),
        ] {
            let (code, _, html) = r.send("POST", uri, Some(&sid), Some(&form)).await;
            assert_eq!(code, StatusCode::FORBIDDEN, "{form}");
            assert!(html.contains("didn't check out"));
        }
        let hw =
            "username=ada&week=2026-12-02&hours=1&evidence_url=https%3A%2F%2Fa.example%2Fx&note=n";
        let (code, _, _) = r
            .send("POST", "/p/afterglow/hardware", Some(&sid), Some(hw))
            .await;
        assert_eq!(code, StatusCode::FORBIDDEN);
        let (code, _, _) = r
            .send("POST", "/p/afterglow/logout", Some(&sid), Some("csrf=nope"))
            .await;
        assert_eq!(code, StatusCode::FORBIDDEN);
        // Without a session the answer is the sign-in page, never a change.
        let (code, _, _) = r
            .send("POST", uri, None, Some("decision=approve&note=ok"))
            .await;
        assert_eq!(code, StatusCode::SEE_OTHER);
        let n: i64 = db::lock(&r.conn)
            .query_row("SELECT COUNT(*) FROM approvals", [], |x| x.get(0))
            .unwrap();
        assert_eq!(n, 0, "nothing was decided");
        let m: i64 = db::lock(&r.conn)
            .query_row("SELECT COUNT(*) FROM manual_hours", [], |x| x.get(0))
            .unwrap();
        assert_eq!(m, 0);
    }

    async fn csrf_for(r: &Rig, sid: &str) -> String {
        let (_, _, html) = r
            .send("GET", &format!("/p/afterglow?week={WEEK}"), Some(sid), None)
            .await;
        csrf_in(&html)
    }

    #[tokio::test]
    async fn approving_in_the_page_matches_the_json_api() {
        let r = rig();
        let sid = r.login("Mara").await;
        let csrf = csrf_for(&r, &sid).await;
        // The prefilled value goes back as it came.
        let form = format!(
            "csrf={csrf}&week={WEEK}&decision=approve&approved_hours=1&override_reason=&note={}",
            enc("commits match the devlog")
        );
        let (code, _, html) = r
            .send("POST", "/p/afterglow/review/a1", Some(&sid), Some(&form))
            .await;
        assert_eq!(code, StatusCode::OK, "{html}");
        assert!(html.contains("Approved 1h 00m for ada."), "{html}");
        assert!(html.contains("Waiting for a decision (1)"));

        let (reviewer, secs, note): (String, i64, String) = db::lock(&r.conn)
            .query_row(
                "SELECT reviewer, approved_secs, note FROM approvals WHERE submission_id = 'a1'",
                [],
                |x| Ok((x.get(0)?, x.get(1)?, x.get(2)?)),
            )
            .unwrap();
        assert_eq!(
            (reviewer.as_str(), secs, note.as_str()),
            ("Mara", 3_600, "commits match the devlog"),
            "the reviewer's name comes from the session"
        );
        // The JSON API sees the same decision.
        let req = Request::builder()
            .uri(format!(
                "/api/programs/afterglow/submissions?week={WEEK}&status=approved"
            ))
            .header("authorization", format!("Bearer {}", r.key))
            .body(Body::empty())
            .unwrap();
        let res = r.app.clone().oneshot(req).await.unwrap();
        let v: Value =
            serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
        assert_eq!(v["submissions"][0]["id"], "a1");
        assert_eq!(v["submissions"][0]["decision"]["reviewer"], "Mara");

        // More than verified needs a reason, and the page says so.
        let over = format!("csrf={csrf}&week={WEEK}&decision=approve&approved_hours=3&note=ok");
        let (code, _, html) = r
            .send("POST", "/p/afterglow/review/g1", Some(&sid), Some(&over))
            .await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
        assert!(html.contains("override_reason"), "{html}");
        let with_reason = format!("{over}&override_reason={}", enc("hardware part, see video"));
        let (code, _, html) = r
            .send(
                "POST",
                "/p/afterglow/review/g1",
                Some(&sid),
                Some(&with_reason),
            )
            .await;
        assert_eq!(code, StatusCode::OK, "{html}");
        assert!(html.contains("Approved 3h 00m for grace."));

        // Rejecting needs a note; a bad number is refused politely.
        let (code, _, _) = r
            .send(
                "POST",
                "/p/afterglow/review/a1",
                Some(&sid),
                Some(&format!("csrf={csrf}&week={WEEK}&decision=reject&note=")),
            )
            .await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
        let (code, _, html) = r
            .send(
                "POST",
                "/p/afterglow/review/a1",
                Some(&sid),
                Some(&format!(
                    "csrf={csrf}&week={WEEK}&decision=approve&approved_hours=lots&note=x"
                )),
            )
            .await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
        assert!(html.contains("must be a number"));
        let (code, _, html) = r
            .send(
                "POST",
                "/p/afterglow/review/a1",
                Some(&sid),
                Some(&format!(
                    "csrf={csrf}&week={WEEK}&decision=reject&note={}",
                    enc("receipt is for another repo")
                )),
            )
            .await;
        assert_eq!(code, StatusCode::OK);
        assert!(html.contains("Rejected the submission from ada."));
        assert!(html.contains("Already decided"));
    }

    #[tokio::test]
    async fn the_weekly_cap_error_shows_in_the_page() {
        let r = rig();
        programs::run(&db::lock(&r.conn), &args(&["cap", "afterglow", "2"]), 0).unwrap();
        let sid = r.login("Mara").await;
        let csrf = csrf_for(&r, &sid).await;
        let form = format!(
            "csrf={csrf}&week={WEEK}&decision=approve&approved_hours=2.5&override_reason=x&note=ok"
        );
        let (code, _, html) = r
            .send("POST", "/p/afterglow/review/g1", Some(&sid), Some(&form))
            .await;
        assert_eq!(code, StatusCode::CONFLICT);
        assert!(html.contains("caps approved time"), "{html}");
        assert!(html.contains("class=err"));
        let n: i64 = db::lock(&r.conn)
            .query_row("SELECT COUNT(*) FROM approvals", [], |x| x.get(0))
            .unwrap();
        assert_eq!(n, 0);
    }

    #[tokio::test]
    async fn hardware_hours_through_the_page_and_on_the_totals_page() {
        let r = rig();
        let sid = r.login("Mara").await;
        let csrf = csrf_for(&r, &sid).await;
        let url = enc("https://lapse.hackclub.com/timelapse/abc");
        let form = format!(
            "csrf={csrf}&username=ada&week={WEEK}&hours=2.5&evidence_url={url}&note={}",
            enc("soldering, watched it")
        );
        let (code, _, html) = r
            .send("POST", "/p/afterglow/hardware", Some(&sid), Some(&form))
            .await;
        assert_eq!(code, StatusCode::OK, "{html}");
        assert!(
            html.contains("Added 2h 30m of manual (hardware) time for ada."),
            "{html}"
        );
        let reviewer: String = db::lock(&r.conn)
            .query_row("SELECT reviewer FROM manual_hours", [], |x| x.get(0))
            .unwrap();
        assert_eq!(reviewer, "Mara");

        // A link that isn't https is refused, with the reason in the page.
        let bad = form.replace(&url, &enc("http://lapse.hackclub.com/x"));
        let (code, _, html) = r
            .send("POST", "/p/afterglow/hardware", Some(&sid), Some(&bad))
            .await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
        assert!(html.contains("https link"));
        let (code, _, _) = r
            .send(
                "POST",
                "/p/afterglow/hardware",
                Some(&sid),
                Some(&form.replace("hours=2.5", "hours=many")),
            )
            .await;
        assert_eq!(code, StatusCode::BAD_REQUEST);

        let (code, _, html) = r
            .send(
                "GET",
                &format!("/p/afterglow/totals?week={WEEK}"),
                Some(&sid),
                None,
            )
            .await;
        assert_eq!(code, StatusCode::OK);
        assert!(html.contains("Manual (hardware)"));
        assert!(html.contains("&lt;b&gt;Owls&lt;/b&gt; &amp; co"));
        assert!(html.contains("<td>ada</td>"));
        assert!(html.contains("2h 30m"), "{html}");
        assert!(html.contains("<td>Moon</td>"));
        assert!(html.contains("Average per crew"));
        let (code, _, _) = r
            .send("GET", "/p/afterglow/totals?week=x", Some(&sid), None)
            .await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn sessions_end_by_expiry_logout_or_a_revoked_key() {
        let r = rig();
        // Expiry.
        let sid = r.login("Mara").await;
        let (code, _, _) = r.send("GET", "/p/afterglow", Some(&sid), None).await;
        assert_eq!(code, StatusCode::OK);
        db::lock(&r.conn)
            .execute(
                "UPDATE program_sessions SET expires_at = ?1",
                params![now() - 1],
            )
            .unwrap();
        let (code, headers, _) = r.send("GET", "/p/afterglow", Some(&sid), None).await;
        assert_eq!(code, StatusCode::SEE_OTHER);
        assert_eq!(headers[header::LOCATION], "/p/afterglow/login");
        // An expired session can't post either.
        let (code, _, _) = r
            .send(
                "POST",
                "/p/afterglow/review/a1",
                Some(&sid),
                Some("csrf=x&decision=reject&note=x"),
            )
            .await;
        assert_eq!(code, StatusCode::SEE_OTHER);
        let n: i64 = db::lock(&r.conn)
            .query_row("SELECT COUNT(*) FROM approvals", [], |x| x.get(0))
            .unwrap();
        assert_eq!(n, 0);

        // Logout.
        let sid = r.login("Mara").await;
        let (_, _, html) = r.send("GET", "/p/afterglow/logout", Some(&sid), None).await;
        let csrf = csrf_in(&html);
        let (code, headers, _) = r
            .send(
                "POST",
                "/p/afterglow/logout",
                Some(&sid),
                Some(&format!("csrf={csrf}")),
            )
            .await;
        assert_eq!(code, StatusCode::SEE_OTHER);
        assert!(headers[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .contains("Max-Age=0"));
        let (code, _, _) = r.send("GET", "/p/afterglow", Some(&sid), None).await;
        assert_eq!(code, StatusCode::SEE_OTHER, "the old cookie is dead");

        // Revoking the key ends sessions it opened.
        let sid = r.login("Mara").await;
        crate::keys::run(&db::lock(&r.conn), &args(&["revoke", "afterglow-key-1"]), 0).unwrap();
        let (code, _, _) = r.send("GET", "/p/afterglow", Some(&sid), None).await;
        assert_eq!(code, StatusCode::SEE_OTHER);
    }

    #[tokio::test]
    async fn the_pages_keep_the_site_policy() {
        let r = rig();
        let sid = r.login("Mara").await;
        let (_, headers, _) = r.send("GET", "/p/afterglow", Some(&sid), None).await;
        let csp = headers[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
        assert!(
            csp.contains("form-action 'self'") && csp.contains("frame-ancestors 'none'"),
            "{csp}"
        );
        assert_eq!(headers[header::X_FRAME_OPTIONS], "DENY");
    }

    #[test]
    fn sign_in_is_rate_limited_like_other_sign_ins() {
        let (class, ..) = crate::api::rates_for("/p/afterglow/login");
        assert_eq!(class, "signin");
        let (class, ..) = crate::api::rates_for("/auth/login");
        assert_eq!(class, "signin");
        let (class, ..) = crate::api::rates_for("/p/afterglow");
        assert_ne!(class, "signin");
    }

    #[test]
    fn hours_fill_in_without_noise() {
        assert_eq!(hours_field(3_600), "1");
        assert_eq!(hours_field(5_400), "1.5");
        assert_eq!(hours_field(3_601), "1.0003");
        assert_eq!(hours_field(0), "0");
        assert!(same("abc", "abc") && !same("abc", "abd") && !same("abc", "ab"));
    }
}
