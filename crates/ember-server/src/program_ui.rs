//! A small web page for reviewers, so nobody has to use curl.
//!
//! A reviewer signs in at `/p/<slug>/login` with the program key and a name.
//! The key is checked once and never stored in the browser: the cookie holds
//! a random session id, and the server keeps only its hash (with an 8-hour
//! expiry and the reviewer's name). Every POST carries a per-session CSRF
//! token and goes through the same code as the JSON API in `programs.rs`.
//! Plain HTML forms, no scripts. The waiting list, the page for one receipt
//! and the decided list are in `review_queue.rs`; sign-in, totals and hardware
//! hours are here.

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
use crate::programs::{self, ManualBody, Program, Week};

const COOKIE: &str = "ember_review";
/// How long a sign-in lasts.
const SESSION_SECS: i64 = 8 * 3600;

const EXTRA_CSS: &str = "form{margin:.5rem 0}\
    button,.btn{min-height:44px;margin-top:.4rem}.quiet{background:none;color:var(--fg);border:2px solid var(--fg)}.quiet:hover{background:var(--track)}\
    .err{color:#b00020;font-weight:600}.good{color:#070;font-weight:600}\
    .scroll{overflow-x:auto}.scroll table{min-width:29rem}\
    .scroll td:first-child{min-width:7rem;overflow-wrap:anywhere}details{margin:.8rem 0}summary{cursor:pointer;font-weight:600}\
    @media(max-width:480px){.scroll table{min-width:0;font-size:.8rem}.scroll td,.scroll th{padding-left:7px}.scroll th{font-size:.7rem}.scroll td:first-child{min-width:4.4rem}}\
    @media(prefers-color-scheme:dark){.err{color:#ff8a80}.good{color:#6d6}}";

/// Rules for the list and the receipt page, which use a wide screen's width.
const WIDE_CSS: &str = "body{max-width:1040px}\
    .find{display:flex;flex-wrap:wrap;gap:0 14px;align-items:flex-end;margin:1rem 0}.find .grow{flex:1 1 14rem;min-width:0}.find input,.find select{height:46px}\
    .find .go{display:flex;align-items:center;gap:14px}.find details{flex-basis:100%;margin:.6rem 0 0}.find .fields{display:flex;flex-wrap:wrap;gap:0 14px}.find .fields>div{flex:1 1 9rem}\
    .queue{list-style:none;padding:0;margin:.6rem 0;border-top:2px solid var(--fg)}\
    .queue li{display:flex;gap:18px;align-items:flex-start;margin:0;padding:12px 0;border-bottom:1px solid var(--line)}\
    .queue p{margin:0}.queue .who{flex:1;min-width:0}.queue .num{width:9.5rem;text-align:right;font-variant-numeric:tabular-nums}.queue .num b,.queue .num span{display:block}\
    .queue .mark{width:9rem}.queue input{width:24px;height:24px;margin:2px 0 0;flex:none;accent-color:var(--red)}\
    .why{overflow:hidden;text-overflow:ellipsis;white-space:nowrap;font-size:.9rem}\
    .heldmark{color:#b00020}\
    .many{max-width:34rem;margin-top:1.4rem}\
    .split{display:grid;grid-template-columns:minmax(0,1fr) 19rem;grid-template-rows:auto 1fr;gap:0 48px;align-items:start}\
    .split>.sum{grid-area:1/1;min-width:0}.split>.rest{grid-area:2/1;min-width:0}\
    .split h2{font-size:1.15rem;margin:1.5rem 0 .4rem}.split aside{grid-area:1/2/3/3;position:sticky;top:12px;border-top:2px solid var(--fg)}.split aside h2{margin-top:.8rem}\
    .acts{display:flex;gap:10px}.acts button{flex:1 1 auto;padding-left:10px;padding-right:10px;white-space:nowrap}\
    .decide:has(#hrs:not(:placeholder-shown)) .amt{display:none}\
    .bars{margin:1.2rem 0}.bars div{display:grid;grid-template-columns:12.5rem 1fr 4.5rem;gap:12px;align-items:center;margin:.35rem 0}.bars b{text-align:right;font-variant-numeric:tabular-nums}\
    .bars i{display:block;height:14px;background:var(--track)}.bars u{display:block;height:14px}.bars .own{background:var(--bar)}.bars .ai{background:#338eda}\
    .decided td:nth-child(6){white-space:normal;text-align:left;min-width:12rem}.decided th:nth-child(6){text-align:left}\
    @media(max-width:760px){.split{display:block}.split aside{position:static;margin-top:1.5rem}\
    .queue li{flex-wrap:wrap;gap:4px 14px}.queue .who{flex:1 1 55%}.queue .num,.queue .mark{width:auto;text-align:left}.queue .num b,.queue .num span{display:inline}\
    .queue .num b::after{content:' '}.queue .mark:empty{display:none}.find .grow{flex:1 1 0}\
    .bars div{grid-template-columns:1fr auto;gap:2px 12px}.bars i{grid-row:2;grid-column:1/3}}\
    @media(prefers-color-scheme:dark){.heldmark{color:#ff8a80}}";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/p/{slug}/login", get(login_form).post(login_post))
        .route("/p/{slug}/logout", get(logout_form).post(logout_post))
        .route("/p/{slug}/totals", get(totals_page))
        .route("/p/{slug}/hardware", get(hardware_page).post(hardware_post))
}

// ---- pages ---------------------------------------------------------------------

pub(crate) fn page(title: &str, status: StatusCode, body: &str) -> Response {
    styled_page(title, "", status, body)
}

/// A page that uses a wide screen's width: the list and one receipt.
pub(crate) fn wide_page(title: &str, status: StatusCode, body: &str) -> Response {
    styled_page(title, WIDE_CSS, status, body)
}

fn styled_page(title: &str, css: &str, status: StatusCode, body: &str) -> Response {
    let html = format!(
        "{head}<style>{EXTRA_CSS}{css}</style><body>{HEADER}{body}</main>",
        head = brand::head(&escape(title))
    );
    (status, [(header::CACHE_CONTROL, "no-store")], Html(html)).into_response()
}

pub(crate) fn notice_html(notice: &Option<(bool, String)>) -> String {
    match notice {
        Some((true, m)) => format!("<p class=good role=status>{}</p>", escape(m)),
        Some((false, m)) => format!("<p class=err role=alert>{}</p>", escape(m)),
        None => String::new(),
    }
}

pub(crate) fn error_text(e: &(StatusCode, axum::Json<Value>)) -> String {
    e.1 .0["error"]
        .as_str()
        .unwrap_or("something went wrong")
        .to_string()
}

// ---- sessions -------------------------------------------------------------------

pub(crate) struct Session {
    pub(crate) reviewer: String,
    pub(crate) csrf: String,
}

pub(crate) fn random_hex(bytes: usize) -> String {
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
pub(crate) fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

pub(crate) fn csrf_refused(slug: &str) -> Response {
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
         <p><button type=submit>Sign in</button></p></form>\
         <p>No key yet? <a href='/programs'>Get one for your program</a>.</p>",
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
             <p><a href='/p/{slug}'>Back to the list</a></p>",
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

// ---- what every page opens with -------------------------------------------------------

#[derive(Deserialize)]
struct WeekParam {
    week: Option<String>,
}

/// The title and the links between the review pages. `here` is the page's own
/// link, or empty for a page that has none.
pub(crate) fn nav(slug: &str, sess: &Session, here: &str, title: &str) -> String {
    let slug = escape(&ember_core::encode(slug));
    let links: String = [
        ("waiting", "", "Waiting"),
        ("decided", "/decided", "Decided"),
        ("totals", "/totals", "Totals"),
        ("hardware", "/hardware", "Hardware hours"),
    ]
    .iter()
    .map(|(key, path, label)| {
        if *key == here {
            format!("<b aria-current=page>{label}</b>")
        } else {
            format!("<a href='/p/{slug}{path}'>{label}</a>")
        }
    })
    .collect();
    format!(
        "<nav class=tabs aria-label=Review style='margin-top:1rem'>{links}\
         <a href='/p/{slug}/logout'>Sign out {who}</a></nav><h1>{title}</h1>",
        who = escape(&sess.reviewer),
        title = escape(title),
    )
}

/// The week a page shows, and links to the ones beside it. `path` is encoded.
pub(crate) fn week_links(path: &str, week: &Week) -> String {
    let path = escape(path);
    format!(
        "<p class=muted>Week {start} to {end} (Monday to Sunday, UTC).</p>\
         <p class=tabs><a href='{path}?week={prev}'>&larr; Previous week</a>\
         <a href='{path}?week={next}'>Next week &rarr;</a></p>",
        start = week.start_date(),
        end = week.end_date(),
        prev = week.shifted(-1),
        next = week.shifted(1),
    )
}

/// Sign-in check shared by every page: a live session for this program, or a
/// redirect to the sign-in form.
pub(crate) fn guard(
    conn: &Connection,
    headers: &HeaderMap,
    slug: &str,
) -> Result<Session, Response> {
    session(conn, headers, slug).ok_or_else(|| to_login(slug))
}

pub(crate) fn week_or_400(raw: Option<&str>) -> Result<Week, Response> {
    Week::parse(raw).map_err(|e| {
        page(
            "Review",
            e.0,
            &format!("<p class=err role=alert>{}</p>", escape(&error_text(&e))),
        )
    })
}

pub(crate) fn program_of(conn: &Connection, slug: &str) -> Option<Program> {
    programs::program_settings(conn, slug).ok().flatten()
}

// ---- hardware hours -------------------------------------------------------------------

/// What the form holds: from the address at first, then what was typed.
#[derive(Deserialize, Default)]
#[serde(default)]
struct HardwareForm {
    csrf: String,
    #[serde(alias = "who")]
    username: String,
    week: String,
    hours: String,
    evidence_url: String,
    note: String,
}

fn hardware_view(
    conn: &Connection,
    slug: &str,
    sess: &Session,
    f: &HardwareForm,
    notice: Option<(bool, String)>,
    status: StatusCode,
) -> Response {
    let options: String = programs::roster_usernames(conn, slug)
        .unwrap_or_default()
        .iter()
        .map(|p| {
            let now = if *p == f.username { " selected" } else { "" };
            format!("<option{now}>{}</option>", escape(p))
        })
        .collect();
    let week = if f.week.is_empty() {
        ember_core::utc_date(now())
    } else {
        f.week.clone()
    };
    let body = format!(
        "{nav}{notice}\
         <p class=muted>For work Ember can't see, like soldering or CAD.</p>\
         <form method=post action='/p/{slug}/hardware'>\
         <input type=hidden name=csrf value='{csrf}'>\
         <label for=hu>Member</label><select id=hu name=username required>{options}</select>\
         <label for=hw>Any date in the week</label>\
         <input id=hw name=week type=date value='{week}' required>\
         <label for=hh>Hours</label>\
         <input id=hh name=hours type=number step=any min=0 max=80 value='{hours}' required>\
         <label for=he>Evidence link (https)</label>\
         <input id=he name=evidence_url type=url placeholder='https://lapse.hackclub.com/...' value='{url}' required>\
         <label for=hn>Note</label>\
         <textarea id=hn name=note rows=2 maxlength=1000 required>{note}</textarea>\
         <p><button type=submit>Add hours</button></p></form>",
        nav = nav(slug, sess, "hardware", "Hardware hours"),
        notice = notice_html(&notice),
        slug = escape(&ember_core::encode(slug)),
        csrf = escape(&sess.csrf),
        week = escape(&week),
        hours = escape(&f.hours),
        url = escape(&f.evidence_url),
        note = escape(&f.note),
    );
    page("Hardware hours", status, &body)
}

async fn hardware_page(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Query(f): Query<HardwareForm>,
) -> Response {
    let conn = db::lock(&s.conn);
    let sess = match guard(&conn, &headers, &slug) {
        Ok(x) => x,
        Err(r) => return r,
    };
    hardware_view(&conn, &slug, &sess, &f, None, StatusCode::OK)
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
    let refuse = |status: StatusCode, msg: String| {
        hardware_view(&conn, &slug, &sess, &f, Some((false, msg)), status)
    };
    let Some(prog) = program_of(&conn, &slug) else {
        return refuse(StatusCode::NOT_FOUND, "No such program.".into());
    };
    let Ok(hours_value) = f.hours.trim().parse::<f64>() else {
        return refuse(StatusCode::BAD_REQUEST, "Hours must be a number.".into());
    };
    let body = ManualBody {
        username: f.username.clone(),
        week: f.week.clone(),
        hours: hours_value,
        evidence_url: f.evidence_url.clone(),
        note: f.note.clone(),
        reviewer: sess.reviewer.clone(),
    };
    match programs::add_hours(&conn, &slug, &prog, &body) {
        Ok(v) => {
            let msg = format!(
                "Added {} of manual (hardware) time for {}.",
                hours(v["manual_secs"].as_i64().unwrap_or(0)),
                v["username"].as_str().unwrap_or("")
            );
            // Keep the week for the next entry; the rest starts blank.
            let next = HardwareForm {
                week: f.week.clone(),
                ..HardwareForm::default()
            };
            hardware_view(
                &conn,
                &slug,
                &sess,
                &next,
                Some((true, msg)),
                StatusCode::OK,
            )
        }
        Err(e) => refuse(e.0, error_text(&e)),
    }
}

// ---- totals ---------------------------------------------------------------------------------------

fn totals_row(label: &str, link: Option<&str>, v: &Value) -> String {
    let h = |k: &str| hours(v[k].as_i64().unwrap_or(0));
    let label = match link {
        Some(to) => format!("<a href='{}'>{}</a>", escape(to), escape(label)),
        None => escape(label),
    };
    format!(
        "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
        label,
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
    let mut body = nav(&slug, &sess, "totals", "Weekly totals");
    body += &week_links(&format!("/p/{}/totals", ember_core::encode(&slug)), &week);
    body.push_str(
        "<p class=muted>Credited: counted by Ember. Verified: backed by a receipt. \
         Approved: signed off by a reviewer. Manual (hardware): added by hand. \
         Total: approved plus manual.</p>",
    );
    body.push_str("<h2>Teams</h2>");
    body.push_str(TOTALS_HEAD);
    for t in data["teams"].as_array().into_iter().flatten() {
        body.push_str(&totals_row(t["team"].as_str().unwrap_or(""), None, t));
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
        body.push_str(&totals_row("Crew", None, c));
        for m in c["members"].as_array().into_iter().flatten() {
            let name = m["username"].as_str().unwrap_or("");
            let to = crate::review_queue::person_path(&slug, name);
            body.push_str(&totals_row(name, Some(&to), m));
        }
        body.push_str("</table></div>");
        if c["excluded_suspended"].as_i64().unwrap_or(0) > 0 {
            body.push_str("<p class=muted>Suspended accounts are left out.</p>");
        }
    }
    page("Weekly totals", StatusCode::OK, &body)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    use crate::api::{router, AppState};

    /// 2026-12-02 12:00 UTC, a Wednesday. The week is 2026-11-30 to 2026-12-06.
    pub(crate) const WED: i64 = 1_796_212_800;
    pub(crate) const WEEK: &str = "2026-12-02";

    pub(crate) struct Rig {
        pub(crate) app: Router,
        pub(crate) conn: std::sync::Arc<std::sync::Mutex<Connection>>,
        pub(crate) key: String,
    }

    pub(crate) fn args(a: &[&str]) -> Vec<String> {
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
    pub(crate) fn rig() -> Rig {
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

    impl Rig {
        pub(crate) fn submission(&self, id: &str, user: &str, claimed: i64, verified: i64) {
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

        pub(crate) async fn send(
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
        pub(crate) async fn login(&self, name: &str) -> String {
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

    pub(crate) fn csrf_in(html: &str) -> String {
        let at = html.find("name=csrf value='").expect("a csrf field") + "name=csrf value='".len();
        html[at..].split('\'').next().unwrap().to_string()
    }

    pub(crate) fn enc(s: &str) -> String {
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
        for uri in [
            "/p/afterglow",
            "/p/afterglow/totals",
            "/p/afterglow/logout",
            "/p/afterglow/decided",
            "/p/afterglow/hardware",
            "/p/afterglow/approved.csv",
            "/p/afterglow/review/a1",
        ] {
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

    pub(crate) async fn csrf_for(r: &Rig, sid: &str) -> String {
        let (_, _, html) = r
            .send("GET", "/p/afterglow/hardware", Some(sid), None)
            .await;
        csrf_in(&html)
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
        assert!(html.contains("<td><a href='/p/afterglow/person/ada'>ada</a></td>"));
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
        // Not the same allowance: this one takes a key someone could guess.
        let (class, ..) = crate::api::rates_for("/auth/login");
        assert_eq!(class, "browser-signin");
        let (class, ..) = crate::api::rates_for("/p/afterglow");
        assert_ne!(class, "signin");
    }

    #[test]
    fn tokens_match_only_when_equal() {
        assert!(same("abc", "abc") && !same("abc", "abd") && !same("abc", "ab"));
    }
}
