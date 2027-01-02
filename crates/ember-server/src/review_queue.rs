//! The reviewer's waiting list and the page for one receipt.
//!
//! `/p/<slug>` lists every receipt still waiting for a decision, whatever week
//! it is from, with filters, search and sorting. Each opens on a page of its
//! own (`/p/<slug>/review/<id>`) with the facts on one side and the decision on
//! the other. Deciding goes straight to the next receipt in the same list, so
//! the list's filters travel in the address. Receipts with no holds and no
//! notes can also be ticked and approved together.
//!
//! Like the rest of the review pages: plain HTML forms, no scripts, and every
//! change goes through the same code as the JSON API in `programs.rs`.

use std::collections::HashMap;

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, Router};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::Value;

use crate::api::{ago, escape, hours, now, AppState};
use crate::brand;
use crate::db;
use crate::program_ui::{
    csrf_refused, error_text, guard, nav, notice_html, page, program_of, same, week_links,
    week_or_400, wide_page, Session,
};
use crate::programs::{self, ReleaseBody, ReviewBody, Span, Week};
use crate::receipt_page::review_list;
use crate::release::Releases;
use ember_core::receipt::{Receipt, MANY_HOURS_NOTE};

/// Receipts on one page of the list.
const PER_PAGE: usize = 50;
/// The note stored when a receipt with nothing to read is approved as offered
/// and the reviewer typed none.
const PLAIN_NOTE: &str = "No holds or notes.";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/p/{slug}", get(waiting_page))
        .route("/p/{slug}/decided", get(decided_page))
        .route("/p/{slug}/person/{username}", get(person_page))
        .route("/p/{slug}/approved.csv", get(approved_csv))
        .route("/p/{slug}/approve", post(approve_many))
        .route("/p/{slug}/review/{id}", get(receipt_page).post(review_post))
        .route("/p/{slug}/release/{id}", post(release_post))
        .route("/p/{slug}/release/{id}/undo", post(undo_post))
}

/// The lists look receipts up by person and decisions by receipt.
pub fn init(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS submissions_user ON submissions(user_id, project, win_to);
         CREATE INDEX IF NOT EXISTS approvals_submission ON approvals(program, submission_id);",
    )
}

// ---- which receipts, in what order -------------------------------------------------

/// What the address asks for. Everything is text, so a blank form field is
/// the same as a missing one.
#[derive(Deserialize, Default, Clone)]
#[serde(default)]
struct Filter {
    /// `ready` (no holds or notes), `notes`, `held`, or all.
    show: String,
    q: String,
    crew: String,
    week: String,
    /// `crew`, `most`, or oldest first.
    sort: String,
    page: String,
    /// `all`: tick every box on the page.
    tick: String,
    /// The receipt just decided, for the message at the top.
    done: String,
    /// `release` or `undo`: what was just done to this receipt's hold.
    did: String,
}

impl Filter {
    /// The part that travels from page to page, as `k=v&k=v`.
    fn query(&self) -> String {
        [
            ("show", &self.show),
            ("q", &self.q),
            ("crew", &self.crew),
            ("week", &self.week),
            ("sort", &self.sort),
        ]
        .iter()
        .filter(|(_, v)| !v.trim().is_empty())
        .map(|(k, v)| format!("{k}={}", ember_core::encode(v.trim())))
        .collect::<Vec<_>>()
        .join("&")
    }

    /// `path` with the filters, and `extra` (already encoded) after them.
    fn link(&self, path: &str, extra: &str) -> String {
        let q = [self.query().as_str(), extra]
            .iter()
            .filter(|s| !s.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join("&");
        if q.is_empty() {
            path.to_string()
        } else {
            format!("{path}?{q}")
        }
    }

    fn showing(&self, show: &str) -> Filter {
        Filter {
            show: show.into(),
            ..self.clone()
        }
    }

    fn narrowed(&self) -> bool {
        [&self.q, &self.crew, &self.week]
            .iter()
            .any(|v| !v.trim().is_empty())
    }
}

/// Which filter a waiting receipt falls under.
fn kind(sub: &Value) -> &'static str {
    if sub["held"] == true {
        "held"
    } else if count(&sub["flags"]) + count(&sub["notes"]) > 0 || secs(sub, "verified_secs") <= 0 {
        "notes"
    } else {
        "ready"
    }
}

/// The waiting receipts the filters let through, in order, before `show`.
fn waiting(conn: &Connection, slug: &str, f: &Filter) -> Result<Vec<Value>, Response> {
    let refuse = |e: (StatusCode, axum::Json<Value>)| {
        page(
            "Review",
            e.0,
            &format!("<p class=err role=alert>{}</p>", escape(&error_text(&e))),
        )
    };
    let week = match f.week.trim() {
        "" => None,
        w => Some(week_or_400(Some(w))?),
    };
    let span = week.as_ref().map_or(Span::Waiting, Span::Week);
    let crew = f.crew.trim().parse::<i64>().ok();
    let mut subs = programs::queue(conn, slug, span, crew, Some("pending")).map_err(refuse)?;
    let q = f.q.trim().to_lowercase();
    if !q.is_empty() {
        subs.retain(|s| {
            ["username", "project", "crew"]
                .iter()
                .any(|k| text(s, k).to_lowercase().contains(&q))
        });
    }
    // Sorts are stable, so equal rows stay oldest first.
    subs.sort_by_key(|s| secs(s, "created_at"));
    match f.sort.as_str() {
        "most" => subs.sort_by_key(|s| std::cmp::Reverse(secs(s, "claimed_secs"))),
        "crew" => {
            subs.sort_by_cached_key(|s| (text(s, "team").to_string(), text(s, "crew").to_string()))
        }
        _ => {}
    }
    Ok(subs)
}

fn shown(subs: Vec<Value>, show: &str) -> Vec<Value> {
    match show {
        "ready" | "notes" | "held" => subs.into_iter().filter(|s| kind(s) == show).collect(),
        _ => subs,
    }
}

fn secs(v: &Value, key: &str) -> i64 {
    v[key].as_i64().unwrap_or(0)
}

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("")
}

fn count(v: &Value) -> usize {
    v.as_array().map_or(0, Vec::len)
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Hours as a number for a form field: up to 4 decimals, no trailing zeros.
fn hours_field(secs: i64) -> String {
    let h = format!("{:.4}", secs as f64 / 3600.0);
    h.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn root(slug: &str) -> String {
    format!("/p/{}", ember_core::encode(slug))
}

/// The page with everything about one member.
pub(crate) fn person_path(slug: &str, username: &str) -> String {
    format!("{}/person/{}", root(slug), ember_core::encode(username))
}

fn receipt_path(slug: &str, id: &str) -> String {
    format!("{}/review/{}", root(slug), ember_core::encode(id))
}

fn dates(from: i64, to: i64) -> String {
    let (a, b) = (
        brand::short_date(&ember_core::utc_date(from)),
        brand::short_date(&ember_core::utc_date(to)),
    );
    if a == b {
        a
    } else {
        format!("{a} to {b}")
    }
}

/// "1 held", "2 notes", or nothing: a receipt with nothing to read has no mark.
fn marks(sub: &Value) -> String {
    let (flags, notes) = (count(&sub["flags"]), count(&sub["notes"]));
    let mut out = Vec::new();
    if sub["held"] == true {
        out.push(format!("<b class=heldmark>{} held</b>", flags.max(1)));
    } else if flags > 0 {
        out.push(format!("{flags} released"));
    }
    if notes > 0 {
        out.push(plural(notes, "note", "notes"));
    }
    if out.is_empty() && secs(sub, "verified_secs") <= 0 {
        out.push("Nothing verified".into());
    }
    out.join(", ")
}

// ---- the list ------------------------------------------------------------------------

fn message(conn: &Connection, slug: &str, f: &Filter) -> String {
    if f.done.is_empty() {
        return String::new();
    }
    // Read back from the table, so the address can't make the page say
    // something that didn't happen.
    let Ok(sub) = programs::queue_item(conn, slug, &f.done) else {
        return String::new();
    };
    let what = match text(&sub["decision"], "decision") {
        "approved" => format!(
            "Approved {} for {}.",
            hours(secs(&sub["decision"], "approved_secs")),
            text(&sub, "username")
        ),
        "rejected" => format!("Rejected the receipt from {}.", text(&sub, "username")),
        _ => return String::new(),
    };
    format!(
        "<p class=good role=status>{} <a href='{}'>Change it</a></p>",
        escape(&what),
        escape(&f.link(&receipt_path(slug, &f.done), ""))
    )
}

fn filter_form(conn: &Connection, slug: &str, f: &Filter) -> String {
    let crews = programs::crew_names(conn, slug).unwrap_or_default();
    let option = |value: &str, label: &str, now: &str| {
        format!(
            "<option value='{}'{}>{}</option>",
            escape(value),
            if value == now { " selected" } else { "" },
            escape(label)
        )
    };
    let crew_options: String = crews
        .iter()
        .map(|(id, name)| option(&id.to_string(), name, f.crew.trim()))
        .collect();
    let sorts: String = [
        ("", "Oldest first"),
        ("most", "Most hours first"),
        ("crew", "By crew"),
    ]
    .iter()
    .map(|(v, l)| option(v, l, &f.sort))
    .collect();
    let clear = if f.narrowed() {
        let cleared = Filter {
            show: f.show.clone(),
            sort: f.sort.clone(),
            ..Filter::default()
        };
        format!(
            "<a href='{}'>Clear</a>",
            escape(&cleared.link(&root(slug), ""))
        )
    } else {
        String::new()
    };
    let used = [&f.crew, &f.week, &f.sort]
        .iter()
        .any(|v| !v.trim().is_empty());
    format!(
        "<form method=get action='{action}' class=find role=search>\
         <input type=hidden name=show value='{show}'>\
         <div class=grow><label for=f-q>Search</label>\
         <input id=f-q name=q type=search placeholder='Name, project or crew' value='{q}'></div>\
         <div class=go><button type=submit class=quiet>Apply</button>{clear}</div>\
         <details{open}><summary>Crew, week and sort</summary><div class=fields>\
         <div><label for=f-c>Crew</label><select id=f-c name=crew>{all}{crew_options}</select></div>\
         <div><label for=f-w>Week of</label><input id=f-w name=week type=date value='{week}'></div>\
         <div><label for=f-s>Sort</label><select id=f-s name=sort>{sorts}</select></div>\
         </div></details></form>",
        open = if used { " open" } else { "" },
        action = escape(&root(slug)),
        show = escape(&f.show),
        q = escape(&f.q),
        all = option("", "All crews", f.crew.trim()),
        week = escape(f.week.trim()),
    )
}

/// The line under a row that says what to look at: the first hold, or the
/// many-hours note, or the first note.
fn first_reason(sub: &Value) -> &str {
    let notes = review_list(sub, "notes");
    review_list(sub, "flags")
        .first()
        .copied()
        .or_else(|| {
            notes
                .iter()
                .find(|n| n.starts_with(MANY_HOURS_NOTE))
                .or(notes.first())
                .copied()
        })
        .unwrap_or("")
}

fn row(conn: &Connection, slug: &str, f: &Filter, sub: &Value, ticks: bool) -> String {
    let id = text(sub, "id");
    let eid = escape(&ember_core::encode(id));
    let tick = if ticks {
        // The box carries the hours shown, so a receipt that changed since is
        // left alone.
        format!(
            "<input type=checkbox name='r-{eid}' value='{}' aria-label='Approve {} for {}'{}>",
            secs(sub, "verified_secs"),
            hours(secs(sub, "verified_secs")),
            escape(text(sub, "username")),
            if f.tick == "all" { " checked" } else { "" }
        )
    } else {
        String::new()
    };
    let repo = programs::public_repo(conn, id)
        .ok()
        .flatten()
        .map(|r| {
            format!(
                " · <a href='{}' rel='noopener noreferrer' target=_blank>Repo</a>",
                escape(&r)
            )
        })
        .unwrap_or_default();
    let reason = first_reason(sub);
    let reason = if reason.is_empty() {
        String::new()
    } else {
        format!("<p class=why>{}</p>", escape(reason))
    };
    let (verified, claimed) = (
        hours(secs(sub, "verified_secs")),
        hours(secs(sub, "claimed_secs")),
    );
    // Only say what was claimed when it isn't what counts.
    let claimed = if claimed == verified {
        String::new()
    } else {
        format!("<span class=muted>of {claimed} claimed</span>")
    };
    format!(
        "<li>{tick}<div class=who><a href='{href}'><b>{user}</b> {project}</a>\
         <p class=muted>{crew} · {when} · sent {ago}{repo}</p>{reason}</div>\
         <div class=num><b>{verified}</b>{claimed}</div>\
         <div class=mark>{marks}</div></li>",
        href = escape(&f.link(&receipt_path(slug, id), "")),
        user = escape(text(sub, "username")),
        project = escape(text(sub, "project")),
        crew = escape(text(sub, "crew")),
        when = escape(&dates(secs(sub, "window_from"), secs(sub, "window_to"))),
        ago = ago(now() - secs(sub, "created_at")),
        marks = marks(sub),
    )
}

fn waiting_view(
    conn: &Connection,
    slug: &str,
    sess: &Session,
    f: &Filter,
    notice: &str,
    note: &str,
    status: StatusCode,
) -> Response {
    let all = match waiting(conn, slug, f) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let n = |k: &str| all.iter().filter(|s| kind(s) == k).count();
    let base = root(slug);
    let tabs: String = [
        ("", "All", all.len()),
        ("ready", "No holds or notes", n("ready")),
        ("notes", "Notes", n("notes")),
        ("held", "Held", n("held")),
    ]
    .iter()
    .map(|(show, label, n)| {
        if f.show == *show {
            format!("<b aria-current=true>{label} {n}</b>")
        } else {
            format!(
                "<a href='{}'>{label} {n}</a>",
                escape(&f.showing(show).link(&base, ""))
            )
        }
    })
    .collect();
    let total = all.len();
    let ready = n("ready");
    let list = shown(all, &f.show);
    let pages = list.len().div_ceil(PER_PAGE).max(1);
    let at = f.page.trim().parse::<usize>().unwrap_or(1).clamp(1, pages);
    let ticks = f.show == "ready" && !list.is_empty();
    let rows: String = list
        .iter()
        .skip((at - 1) * PER_PAGE)
        .take(PER_PAGE)
        .map(|s| row(conn, slug, f, s, ticks))
        .collect();
    let mut body = nav(slug, sess, "waiting", "Waiting for review");
    body += notice;
    body += &filter_form(conn, slug, f);
    body += &format!("<p class=tabs>{tabs}</p>");
    if f.show.is_empty() && ready > 1 {
        body += &format!(
            "<p><a class='btn quiet' href='{}'>Tick {} with no holds or notes</a></p>",
            escape(&f.showing("ready").link(&base, "tick=all")),
            if ready > PER_PAGE {
                format!("the first {PER_PAGE}")
            } else {
                format!("all {ready}")
            },
        );
    }
    if list.is_empty() {
        body += if total == 0 && !f.narrowed() {
            "<p>Nothing is waiting.</p>"
        } else {
            "<p>Nothing in this list.</p>"
        };
    } else if ticks {
        let page_arg = format!("page={at}");
        let tick_link = if f.tick == "all" {
            format!(
                "<a href='{}'>Untick all</a>",
                escape(&f.link(&base, &page_arg))
            )
        } else {
            format!(
                "<a href='{}'>Tick all on this page</a>",
                escape(&f.link(&base, &format!("{page_arg}&tick=all")))
            )
        };
        let approve = format!(
            "<div class=many><label for=n-all>Note (optional)</label>\
             <input id=n-all name=note type=text maxlength=1000 list=notes value='{}'>{}\
             <p><button type=submit>Approve ticked at verified hours</button></p></div>",
            escape(note),
            notes_list(conn, slug, sess),
        );
        // With everything already ticked, the button comes first: no scrolling.
        let (above, below) = if f.tick == "all" {
            (approve, String::new())
        } else {
            (String::new(), approve)
        };
        body += &format!(
            "<form method=post action='{action}'>\
             <input type=hidden name=csrf value='{csrf}'>\
             {above}<p>{tick_link}</p><ol class=queue>{rows}</ol>{below}</form>",
            action = escape(&f.link(&format!("{base}/approve"), &page_arg)),
            csrf = escape(&sess.csrf),
        );
    } else {
        body += &format!("<ol class=queue>{rows}</ol>");
    }
    if pages > 1 {
        let link = |p: usize, label: &str| {
            format!(
                "<a href='{}'>{label}</a>",
                escape(&f.link(&base, &format!("page={p}")))
            )
        };
        body += "<p class=tabs>";
        if at > 1 {
            body += &link(at - 1, "&larr; Previous");
        }
        body += &format!("<span>Page {at} of {pages}</span>");
        if at < pages {
            body += &link(at + 1, "Next &rarr;");
        }
        body += "</p>";
    }
    wide_page("Waiting for review", status, &body)
}

/// This reviewer's last notes, offered while typing a new one.
fn notes_list(conn: &Connection, slug: &str, sess: &Session) -> String {
    let options: String = programs::recent_notes(conn, slug, &sess.reviewer)
        .unwrap_or_default()
        .iter()
        .map(|n| format!("<option value='{}'>", escape(n)))
        .collect();
    format!("<datalist id=notes>{options}</datalist>")
}

async fn waiting_page(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Query(f): Query<Filter>,
) -> Response {
    let conn = db::lock(&s.conn);
    let sess = match guard(&conn, &headers, &slug) {
        Ok(x) => x,
        Err(r) => return r,
    };
    let notice = message(&conn, &slug, &f);
    waiting_view(&conn, &slug, &sess, &f, &notice, "", StatusCode::OK)
}

// ---- approving several at once -------------------------------------------------------

async fn approve_many(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Query(f): Query<Filter>,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let conn = db::lock(&s.conn);
    let sess = match guard(&conn, &headers, &slug) {
        Ok(x) => x,
        Err(r) => return r,
    };
    if !same(form.get("csrf").map_or("", |c| c), &sess.csrf) {
        return csrf_refused(&slug);
    }
    let note = form.get("note").map_or("", |n| n.trim());
    let ticked: HashMap<&str, i64> = form
        .iter()
        .filter_map(|(k, v)| Some((k.strip_prefix("r-")?, v.parse().ok()?)))
        .collect();
    let refuse = |status: StatusCode, msg: &str| {
        let notice = notice_html(&Some((false, msg.into())));
        waiting_view(&conn, &slug, &sess, &f, &notice, note, status)
    };
    if ticked.is_empty() {
        return refuse(StatusCode::BAD_REQUEST, "Tick at least one receipt.");
    }
    if ticked.len() > PER_PAGE {
        return refuse(StatusCode::BAD_REQUEST, "Too many receipts at once.");
    }
    let Some(prog) = program_of(&conn, &slug) else {
        return refuse(StatusCode::NOT_FOUND, "No such program.");
    };
    // Look again at what is waiting now: a receipt may have been decided, held
    // or changed since the page was loaded.
    let anywhere = Filter::default();
    let subs = match waiting(&conn, &slug, &anywhere) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Ok(tx) = conn.unchecked_transaction() else {
        return refuse(StatusCode::INTERNAL_SERVER_ERROR, "Could not save.");
    };
    let (mut done, mut total) = (0, 0);
    let mut left: Vec<String> = Vec::new();
    for sub in &subs {
        let id = text(sub, "id");
        let Some(seen) = ticked.get(id) else {
            continue;
        };
        let who = format!("{}, {}", text(sub, "username"), text(sub, "project"));
        if kind(sub) != "ready" || secs(sub, "verified_secs") != *seen {
            left.push(format!("{who}: it changed since you opened the list."));
            continue;
        }
        let body = ReviewBody {
            decision: "approve".into(),
            approved_secs: Some(*seen),
            note: if note.is_empty() { PLAIN_NOTE } else { note }.into(),
            reviewer: sess.reviewer.clone(),
            override_reason: None,
        };
        match programs::decide(&tx, &slug, &prog, id, &body) {
            Ok(_) => {
                done += 1;
                total += seen;
            }
            Err(e) => left.push(format!("{who}: {}.", error_text(&e))),
        }
    }
    let gone = ticked
        .keys()
        .filter(|id| !subs.iter().any(|s| s["id"] == **id))
        .count();
    if gone > 0 {
        left.push(format!(
            "{} already decided or no longer on the roster.",
            plural(gone, "receipt was", "receipts were")
        ));
    }
    if tx.commit().is_err() {
        return refuse(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not save. Nothing was approved.",
        );
    }
    let mut notice = String::new();
    if done > 0 {
        notice += &notice_html(&Some((
            true,
            format!(
                "Approved {}, {} in all.",
                plural(done, "receipt", "receipts"),
                hours(total)
            ),
        )));
    }
    if !left.is_empty() {
        let items: String = left
            .iter()
            .map(|l| format!("<li>{}</li>", escape(l)))
            .collect();
        notice += &format!("<div class=err role=alert><p>Not approved:</p><ul>{items}</ul></div>");
    }
    let status = if done == 0 {
        StatusCode::CONFLICT
    } else {
        StatusCode::OK
    };
    // The ticks were for the receipts that just went.
    let f = Filter {
        tick: String::new(),
        ..f
    };
    let kept = if left.is_empty() { "" } else { note };
    waiting_view(&conn, &slug, &sess, &f, &notice, kept, status)
}

// ---- one receipt -----------------------------------------------------------------------

/// What the reviewer typed, to put back when a decision is refused.
#[derive(Deserialize, Default, Clone)]
#[serde(default)]
struct ReviewForm {
    csrf: String,
    /// The latest decision when the form was opened.
    seen: String,
    decision: String,
    approved_hours: Option<String>,
    note: String,
    override_reason: String,
    /// The seconds the Approve button named.
    offer: String,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
struct ReleaseForm {
    csrf: String,
    reason: String,
}

/// Holds and notes, open, with the many-hours note bold.
fn reasons_html(sub: &Value) -> String {
    let list = |key: &str| -> String {
        review_list(sub, key)
            .iter()
            .map(|f| {
                if f.starts_with(MANY_HOURS_NOTE) {
                    format!("<li><strong>{}</strong></li>", escape(f))
                } else {
                    format!("<li>{}</li>", escape(f))
                }
            })
            .collect()
    };
    let (flags, notes) = (list("flags"), list("notes"));
    let mut out = String::new();
    if !flags.is_empty() {
        let word = if sub["released_at"].is_i64() {
            "Released holds"
        } else {
            "Held"
        };
        out += &format!("<h2>{word}</h2><ul>{flags}</ul>");
    }
    if !notes.is_empty() {
        out += &format!("<h2>Notes</h2><ul>{notes}</ul>");
    }
    if out.is_empty() {
        out += "<p>No holds. No notes.</p>";
    }
    out
}

/// What this program last did about the hold, and the form to release it or
/// to undo that, or why it can't be released.
fn release_html(slug: &str, f: &Filter, csrf: &str, sub: &Value, typed: &str) -> String {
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
            escape(text(last, "reviewer")),
            escape(text(last, "reason"))
        );
    }
    let form = |path: &str, label: &str, button: &str| {
        let action = format!(
            "{}/release/{}{path}",
            root(slug),
            ember_core::encode(text(sub, "id"))
        );
        format!(
            "<form method=post action='{}'><input type=hidden name=csrf value='{}'>\
             <label for=why>{label} (logged with your name)</label>\
             <input id=why name=reason type=text maxlength=1000 value='{}' required>\
             <p><button type=submit class=quiet>{button}</button></p></form>",
            escape(&f.link(&action, "")),
            escape(csrf),
            escape(typed)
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

/// Their time next to the time the AI ran alone, as two bars.
fn bars_html(stored: &Value) -> String {
    let (own, alone) = (
        secs(&stored["review"], "recomputed_secs").max(0),
        secs(&stored["review"], "agent_alone_secs").max(0),
    );
    let most = own.max(alone);
    if alone == 0 {
        return String::new();
    }
    let bar = |label: &str, value: i64, class: &str| {
        format!(
            "<div><span>{label}</span><i><u class={class} style='width:{:.1}%'></u></i><b>{}</b></div>",
            value as f64 / most as f64 * 100.0,
            hours(value)
        )
    };
    format!(
        "<div class=bars>{}{}</div>",
        bar("Their time in the log", own, "own"),
        bar("AI ran alone, not counted", alone, "ai")
    )
}

fn others_html(conn: &Connection, slug: &str, f: &Filter, sub: &Value) -> String {
    let list = programs::other_receipts(conn, slug, text(sub, "id"), 8).unwrap_or_default();
    if list.is_empty() {
        return String::new();
    }
    let rows: String = list
        .iter()
        .map(|o| {
            let d = &o["decision"];
            let (word, time) = match text(d, "decision") {
                "" => ("Waiting", String::new()),
                "approved" => ("Approved", hours(secs(d, "approved_secs"))),
                _ => ("Rejected", String::new()),
            };
            format!(
                "<tr><td><a href='{}'>{}</a></td><td>{word}</td><td>{time}</td><td>{}</td></tr>",
                escape(&f.link(&receipt_path(slug, text(o, "id")), "")),
                escape(&dates(secs(o, "window_from"), secs(o, "window_to"))),
                escape(text(d, "reviewer"))
            )
        })
        .collect();
    format!(
        "<h2>Other receipts for this project</h2><div class=scroll><table>\
         <tr><th>Dates</th><th>Decision</th><th>Hours</th><th>By</th></tr>{rows}</table></div>"
    )
}

fn decision_html(
    conn: &Connection,
    slug: &str,
    f: &Filter,
    sess: &Session,
    sub: &Value,
    typed: Option<&ReviewForm>,
) -> String {
    let id = text(sub, "id");
    let user = escape(text(sub, "username"));
    let verified = secs(sub, "verified_secs");
    let mut out = String::from("<h2>Decision</h2>");
    let d = &sub["decision"];
    if d.is_object() {
        out += &format!(
            "<p>{} by {} on {}: {}</p>",
            if d["decision"] == "approved" {
                format!("<b>Approved {}</b>", hours(secs(d, "approved_secs")))
            } else {
                "<b>Rejected</b>".to_string()
            },
            escape(text(d, "reviewer")),
            brand::short_date(&ember_core::utc_date(secs(d, "at"))),
            escape(text(d, "note"))
        );
        if let Some(why) = d["override_reason"].as_str() {
            out += &format!("<p class=muted>More than verified: {}</p>", escape(why));
        }
    }
    let cap = program_of(conn, slug).and_then(|p| p.weekly_cap_secs);
    // What Approve records unless other hours are typed: the verified time, or
    // as much of it as the weekly cap still allows.
    let mut offer = verified.max(0);
    if let Ok((already, week)) = programs::approved_beside(conn, slug, id) {
        let week = format!(
            "{} to {}",
            brand::short_date(&week.start_date()),
            brand::short_date(&week.end_date())
        );
        if let Some(cap) = cap {
            let left = (cap - already).max(0);
            offer = offer.min(left);
            out += &format!(
                "<p class=muted>{} left of the {} weekly cap for {user}, {week}.</p>",
                hours(left),
                hours(cap),
            );
        } else if already > 0 {
            out += &format!(
                "<p class=muted>{} already approved for {user}, {week}.</p>",
                hours(already)
            );
        }
    }
    if verified <= 0 {
        out += "<p class=muted>Nothing is verified, so type the hours you accept, or reject.</p>";
    }
    let typed_hours = typed
        .and_then(|t| t.approved_hours.as_deref())
        .unwrap_or("");
    let over = typed.map_or("", |t| &t.override_reason);
    // Nothing to read and nothing decided yet: approving needs no typing.
    let plain = kind(sub) == "ready" && sub["state"] == "pending";
    let (name_amount, hidden_offer) = if offer > 0 {
        (
            format!("<span class=amt> {}</span>", hours(offer)),
            format!("<input type=hidden name=offer value='{offer}'>"),
        )
    } else {
        (String::new(), String::new())
    };
    out += &format!(
        "<form method=post action='{action}' class=decide>\
         <input type=hidden name=csrf value='{csrf}'>\
         <input type=hidden name=seen value='{seen}'>{hidden_offer}\
         <label for=note>{note_label}</label>\
         <input id=note name=note type=text maxlength=1000 list=notes autocomplete=off value='{note}'{required}>{notes}\
         <details{open}><summary>{summary}</summary>\
         <label for=hrs>Hours to approve</label>\
         <input id=hrs name=approved_hours type=number step=any min=0 inputmode=decimal placeholder='{placeholder}' value='{typed_hours}'>\
         <label for=over>Reason, if more than the {verified} verified</label>\
         <input id=over name=override_reason type=text maxlength=500 value='{over}'></details>\
         <p class=acts><button type=submit name=decision value=approve>Approve{name_amount}</button>\
         <button type=submit name=decision value=reject class=quiet>Reject</button></p></form>\
         <p class=muted><a href='{hardware}'>Add hardware hours for {user}</a></p>",
        action = escape(&f.link(&receipt_path(slug, id), "")),
        csrf = escape(&sess.csrf),
        seen = programs::last_decision(conn, slug, id).unwrap_or(0),
        note_label = if plain {
            "Note (needed to reject or change the hours)"
        } else {
            "Note"
        },
        required = if plain { "" } else { " required" },
        open = if offer <= 0 || !typed_hours.is_empty() || !over.is_empty() {
            " open"
        } else {
            ""
        },
        summary = if offer > 0 {
            "Approve different hours"
        } else {
            "Hours to accept"
        },
        // Never empty: the style sheet tells a typed number from this.
        placeholder = if offer > 0 {
            hours_field(offer)
        } else {
            " ".into()
        },
        typed_hours = escape(typed_hours),
        verified = hours(verified),
        over = escape(over),
        note = escape(typed.map_or("", |t| &t.note)),
        notes = notes_list(conn, slug, sess),
        hardware = escape(&format!(
            "{}/hardware?who={}&week={}",
            root(slug),
            ember_core::encode(text(sub, "username")),
            ember_core::utc_date(secs(sub, "window_to"))
        )),
    );
    out
}

/// Where a receipt sits in the list it was opened from.
fn place_html(conn: &Connection, slug: &str, f: &Filter, id: &str) -> String {
    let back = format!(
        "<a href='{}'>&larr; Back to the list</a>",
        escape(&f.link(&root(slug), ""))
    );
    let list = waiting(conn, slug, f)
        .map(|v| shown(v, &f.show))
        .unwrap_or_default();
    let link = |s: &Value, label: &str| {
        format!(
            "<a href='{}'>{label}</a>",
            escape(&f.link(&receipt_path(slug, text(s, "id")), ""))
        )
    };
    let mut out = back;
    match list.iter().position(|s| text(s, "id") == id) {
        Some(at) => {
            out += &format!("<span>{} of {}</span>", at + 1, list.len());
            if at > 0 {
                out += &link(&list[at - 1], "Previous");
            }
            if let Some(next) = list.get(at + 1) {
                out += &link(next, "Next");
            }
        }
        None => {
            if let Some(next) = list.first() {
                out += &link(next, "Next waiting");
            }
        }
    }
    format!("<p class=tabs>{out}</p>")
}

#[derive(Default)]
struct Typed<'a> {
    review: Option<&'a ReviewForm>,
    release: &'a str,
}

#[allow(clippy::too_many_arguments)]
fn receipt_view(
    public_url: &str,
    conn: &Connection,
    slug: &str,
    sess: &Session,
    f: &Filter,
    id: &str,
    notice: &str,
    typed: Typed,
    status: StatusCode,
) -> Response {
    let sub = match programs::queue_item(conn, slug, id) {
        Ok(v) => v,
        Err(e) => {
            return page(
                "Receipt",
                e.0,
                &format!(
                    "{}<p class=err role=alert>{}</p>",
                    nav(slug, sess, "", "Receipt"),
                    escape(&error_text(&e))
                ),
            )
        }
    };
    let Ok(Some(mut l)) = crate::card::load(conn, id) else {
        return page(
            "Receipt",
            StatusCode::NOT_FOUND,
            "<p class=err role=alert>No such receipt.</p>",
        );
    };
    // The card as this program sees it: with its own releases.
    if let Ok(releases) = Releases::load(conn, slug, l.sub.user) {
        releases.apply(id, &mut l.stored);
    }
    l.sub.verified_secs = secs(&sub, "verified_secs");
    let bars = bars_html(&l.stored);
    let card = crate::card::details_html(&l.input(public_url), &sub["decision"]);
    let strip = crate::graphics::receipt_strip(conn, l.sub.user, &l.sub.project, l.sub.win_to)
        .unwrap_or_default();
    let work = serde_json::from_str::<Receipt>(&l.sub.receipt)
        .map(|r| {
            let checked = l.stored["review"]["recomputed_secs"].as_i64();
            crate::receipt_page::work_html(&r, l.private, l.repo.as_deref(), checked)
        })
        .unwrap_or_default();
    let user = text(&sub, "username");
    let mut links = vec![format!(
        "<a href='/s/{}' target=_blank>Public receipt</a>",
        escape(&ember_core::encode(id))
    )];
    if let Some(repo) = &l.repo {
        links.push(format!(
            "<a href='{}' rel='noopener noreferrer' target=_blank>Repo</a>",
            escape(repo)
        ));
    }
    links.push(format!(
        "<a href='/u/{}' target=_blank>Profile</a>",
        escape(&ember_core::encode(user))
    ));
    let title = format!("{user}: {}", text(&sub, "project"));
    links.push(format!(
        "<a href='{}'>All of {}'s hours</a>",
        escape(&person_path(slug, user)),
        escape(user)
    ));
    let (verified, claimed, supported) = (
        hours(secs(&sub, "verified_secs")),
        hours(secs(&sub, "claimed_secs")),
        hours(secs(&sub, "supported_secs")),
    );
    let mut counts = String::from("verified");
    if claimed != verified {
        counts += &format!(" of {claimed} claimed");
    }
    if supported != claimed {
        counts += &format!(". The log supports {supported}");
    }
    let marks = marks(&sub);
    if !marks.is_empty() {
        counts += &format!(". {marks}");
    }
    // On a phone the three parts stack in this order, so the decision comes
    // before the long evidence.
    let body = format!(
        "{nav}{place}{notice}\
         <p class=muted>{crew} ({team}) · {when} (UTC) · sent {ago}</p>\
         <p class=tabs>{links}</p>\
         <div class=split><div class=sum>\
         <p class=today>{verified}</p><p class=muted>{counts}</p>\
         {bars}{reasons}{release}</div>\
         <aside>{decision}</aside>\
         <div class=rest>{strip}{card}{work}{others}</div></div>",
        nav = nav(slug, sess, "", &title),
        place = place_html(conn, slug, f, id),
        crew = escape(text(&sub, "crew")),
        team = escape(text(&sub, "team")),
        when = escape(&dates(secs(&sub, "window_from"), secs(&sub, "window_to"))),
        ago = ago(now() - secs(&sub, "created_at")),
        links = links.join(""),
        reasons = reasons_html(&sub),
        release = release_html(slug, f, &sess.csrf, &sub, typed.release),
        others = others_html(conn, slug, f, &sub),
        decision = decision_html(conn, slug, f, sess, &sub, typed.review),
    );
    wide_page(&title, status, &body)
}

/// The message after a release or an undo, read back from what is stored.
fn release_message(conn: &Connection, slug: &str, id: &str, did: &str) -> String {
    let Ok(sub) = programs::queue_item(conn, slug, id) else {
        return String::new();
    };
    if text(&sub["release"], "action") != did {
        return String::new();
    }
    let who = text(&sub, "username");
    let approved = secs(&sub["decision"], "approved_secs");
    let msg = if did == "release" {
        format!(
            "Released the hold for {who}. The receipt now verifies {} in this program.",
            hours(secs(&sub, "verified_secs"))
        )
    } else if approved > 0 {
        format!(
            "Undid the release for {who}. {} is still approved: decide again to change that.",
            hours(approved)
        )
    } else {
        format!("Undid the release for {who}. The receipt is held again.")
    };
    notice_html(&Some((true, msg)))
}

async fn receipt_page(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path((slug, id)): Path<(String, String)>,
    Query(f): Query<Filter>,
) -> Response {
    let conn = db::lock(&s.conn);
    let sess = match guard(&conn, &headers, &slug) {
        Ok(x) => x,
        Err(r) => return r,
    };
    let notice = match f.did.as_str() {
        "" => message(&conn, &slug, &f),
        did => release_message(&conn, &slug, &id, did),
    };
    receipt_view(
        &s.public_url,
        &conn,
        &slug,
        &sess,
        &f,
        &id,
        &notice,
        Typed::default(),
        StatusCode::OK,
    )
}

/// The hours to approve, or what is wrong with them, in the page's own words.
fn wanted_secs(f: &ReviewForm, sub: &Value) -> Result<i64, String> {
    let verified = secs(sub, "verified_secs");
    let raw = f.approved_hours.as_deref().unwrap_or("").trim();
    let wanted = if raw.is_empty() {
        // The button's amount is lower than verified when the weekly cap is.
        f.offer
            .parse::<i64>()
            .ok()
            .filter(|o| (1..=verified).contains(o))
            .unwrap_or(verified)
    } else {
        match raw.parse::<f64>() {
            Ok(h) if h.is_finite() && (0.0..=200.0).contains(&h) => {
                let s = (h * 3600.0).round() as i64;
                // The prefilled value is rounded for display; don't let that
                // look like a tiny override.
                if (s - verified).abs() <= 1 {
                    verified
                } else {
                    s
                }
            }
            _ => return Err("Approved hours must be a number from 0 to 200.".into()),
        }
    };
    if wanted <= 0 {
        return Err(if sub["can_release"] == true {
            "Nothing is verified while this receipt is held. Release the hold, \
             or type the hours you accept and a reason."
        } else {
            "Type the hours you accept, with a reason if that is more than verified. \
             To accept none, reject it."
        }
        .into());
    }
    if wanted > verified && f.override_reason.trim().is_empty() {
        return Err(format!(
            "{} is more than the {} verified. Give a reason.",
            hours(wanted),
            hours(verified)
        ));
    }
    Ok(wanted)
}

async fn review_post(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path((slug, id)): Path<(String, String)>,
    Query(f): Query<Filter>,
    Form(form): Form<ReviewForm>,
) -> Response {
    let conn = db::lock(&s.conn);
    let sess = match guard(&conn, &headers, &slug) {
        Ok(x) => x,
        Err(r) => return r,
    };
    if !same(&form.csrf, &sess.csrf) {
        return csrf_refused(&slug);
    }
    let refuse = |status: StatusCode, msg: String| {
        receipt_view(
            &s.public_url,
            &conn,
            &slug,
            &sess,
            &f,
            &id,
            &notice_html(&Some((false, msg))),
            Typed {
                review: Some(&form),
                release: "",
            },
            status,
        )
    };
    let sub = match programs::queue_item(&conn, &slug, &id) {
        Ok(v) => v,
        Err(e) => return refuse(e.0, error_text(&e)),
    };
    let Some(prog) = program_of(&conn, &slug) else {
        return refuse(StatusCode::NOT_FOUND, "No such program.".into());
    };
    let latest = programs::last_decision(&conn, &slug, &id).unwrap_or(0);
    if form.seen.parse::<i64>().is_ok_and(|seen| seen != latest) {
        return refuse(
            StatusCode::CONFLICT,
            format!(
                "{} decided this receipt after you opened it, so yours was not saved. \
                 Their decision is shown with the form. Send yours again to replace it.",
                text(&sub["decision"], "reviewer")
            ),
        );
    }
    let approved_secs = if form.decision == "approve" {
        match wanted_secs(&form, &sub) {
            Ok(v) => Some(v),
            Err(msg) => return refuse(StatusCode::BAD_REQUEST, msg),
        }
    } else {
        None
    };
    let mut note = form.note.clone();
    if note.trim().is_empty() {
        let as_offered = form.decision == "approve"
            && form
                .approved_hours
                .as_deref()
                .unwrap_or("")
                .trim()
                .is_empty()
            && sub["state"] == "pending"
            && kind(&sub) == "ready";
        if !as_offered {
            return refuse(StatusCode::BAD_REQUEST, "Write a note.".into());
        }
        note = PLAIN_NOTE.into();
    }
    // The one after this in the list, found while this one is still in it.
    let was_waiting = sub["state"] == "pending";
    let next = waiting(&conn, &slug, &f)
        .map(|v| shown(v, &f.show))
        .ok()
        .and_then(|list| {
            let at = list.iter().position(|s| text(s, "id") == id);
            let after = at.and_then(|at| list.get(at + 1));
            after
                .or(list.first())
                .map(|s| text(s, "id").to_string())
                .filter(|next| *next != id)
        });
    let body = ReviewBody {
        decision: form.decision.clone(),
        approved_secs,
        note,
        reviewer: sess.reviewer.clone(),
        override_reason: Some(form.override_reason.clone()).filter(|r| !r.trim().is_empty()),
    };
    if let Err(e) = programs::decide(&conn, &slug, &prog, &id, &body) {
        return refuse(e.0, error_text(&e));
    }
    // A changed decision stays on its receipt; a new one moves on.
    let to = match next {
        _ if !was_waiting => receipt_path(&slug, &id),
        Some(next) => receipt_path(&slug, &next),
        None => root(&slug),
    };
    let done = format!("done={}", ember_core::encode(&id));
    Redirect::to(&f.link(&to, &done)).into_response()
}

async fn release_post(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path((slug, id)): Path<(String, String)>,
    Query(f): Query<Filter>,
    Form(form): Form<ReleaseForm>,
) -> Response {
    release_or_undo(&s, &headers, &slug, &id, &f, form, false)
}

async fn undo_post(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path((slug, id)): Path<(String, String)>,
    Query(f): Query<Filter>,
    Form(form): Form<ReleaseForm>,
) -> Response {
    release_or_undo(&s, &headers, &slug, &id, &f, form, true)
}

fn release_or_undo(
    s: &AppState,
    headers: &HeaderMap,
    slug: &str,
    id: &str,
    f: &Filter,
    form: ReleaseForm,
    undo: bool,
) -> Response {
    let conn = db::lock(&s.conn);
    let sess = match guard(&conn, headers, slug) {
        Ok(x) => x,
        Err(r) => return r,
    };
    if !same(&form.csrf, &sess.csrf) {
        return csrf_refused(slug);
    }
    let body = ReleaseBody {
        reason: form.reason,
        reviewer: sess.reviewer.clone(),
    };
    match programs::release_hold(&conn, slug, id, &body, undo) {
        Ok(_) => {
            let did = if undo { "did=undo" } else { "did=release" };
            Redirect::to(&f.link(&receipt_path(slug, id), did)).into_response()
        }
        Err(e) => receipt_view(
            &s.public_url,
            &conn,
            slug,
            &sess,
            f,
            id,
            &notice_html(&Some((false, error_text(&e)))),
            Typed {
                review: None,
                release: &body.reason,
            },
            e.0,
        ),
    }
}

// ---- decided ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct WeekParam {
    week: Option<String>,
}

/// The week's decided receipts, latest decision first.
fn decided(conn: &Connection, slug: &str, week: &Week) -> Result<Vec<Value>, Response> {
    let mut subs = programs::queue(conn, slug, Span::Week(week), None, None).map_err(|e| {
        page(
            "Decided",
            e.0,
            &format!("<p class=err role=alert>{}</p>", escape(&error_text(&e))),
        )
    })?;
    subs.retain(|s| s["state"] != "pending");
    subs.sort_by_key(|s| std::cmp::Reverse(secs(&s["decision"], "at")));
    Ok(subs)
}

async fn decided_page(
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
    let mut week = match week_or_400(q.week.as_deref()) {
        Ok(w) => w,
        Err(r) => return r,
    };
    let mut subs = match decided(&conn, &slug, &week) {
        Ok(v) => v,
        Err(r) => return r,
    };
    // Reviewing is mostly of earlier weeks, so with none asked for, don't open
    // on an empty one.
    if subs.is_empty() && q.week.is_none() {
        if let Ok(Some(last)) = programs::last_decided_week(&conn, &slug) {
            if let Ok(w) = week_or_400(Some(&last)) {
                week = w;
                subs = match decided(&conn, &slug, &week) {
                    Ok(v) => v,
                    Err(r) => return r,
                };
            }
        }
    }
    let path = format!("{}/decided", root(&slug));
    let mut body = nav(&slug, &sess, "decided", "Decided");
    body += &week_links(&path, &week);
    body += "<p class=muted>A receipt belongs to the week its dates end in.</p>";
    if subs.is_empty() {
        body += "<p>Nothing decided for this week.</p>";
        return wide_page("Decided", StatusCode::OK, &body);
    }
    let approved: Vec<&Value> = subs.iter().filter(|s| s["state"] == "approved").collect();
    let total: i64 = approved
        .iter()
        .map(|s| secs(&s["decision"], "approved_secs"))
        .sum();
    body += &format!(
        "<p>{} approved, {} in all. {} rejected.</p>",
        approved.len(),
        hours(total),
        subs.len() - approved.len()
    );
    if !approved.is_empty() {
        body += &format!(
            "<p><a class='btn quiet' href='{}/approved.csv?week={}'>Download approved (CSV)</a></p>",
            escape(&root(&slug)),
            week.start_date()
        );
    }
    body += "<div class=scroll><table class=decided><tr><th>Who</th><th>Crew</th><th>Decision</th>\
             <th>Hours</th><th>By</th><th>Note</th></tr>";
    for s in &subs {
        let d = &s["decision"];
        let ok = s["state"] == "approved";
        body += &format!(
            "<tr><td><a href='{}'><b>{}</b> {}</a></td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            escape(&receipt_path(&slug, text(s, "id"))),
            escape(text(s, "username")),
            escape(text(s, "project")),
            escape(text(s, "crew")),
            if ok { "Approved" } else { "Rejected" },
            if ok { hours(secs(d, "approved_secs")) } else { String::new() },
            escape(text(d, "reviewer")),
            escape(text(d, "note")),
        );
    }
    body += "</table></div>";
    wide_page("Decided", StatusCode::OK, &body)
}

// ---- one person ----------------------------------------------------------------------

async fn person_page(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path((slug, username)): Path<(String, String)>,
) -> Response {
    let conn = db::lock(&s.conn);
    let sess = match guard(&conn, &headers, &slug) {
        Ok(x) => x,
        Err(r) => return r,
    };
    let refuse = |status: StatusCode, msg: &str| {
        let body = format!(
            "{}<p class=err role=alert>{}</p>",
            nav(&slug, &sess, "", "Member"),
            escape(msg)
        );
        page("Member", status, &body)
    };
    let p = match programs::person(&conn, &slug, &username) {
        Ok(Some(p)) => p,
        Ok(None) => {
            return refuse(
                StatusCode::NOT_FOUND,
                "Nobody by that name is in this program.",
            )
        }
        Err(_) => return refuse(StatusCode::INTERNAL_SERVER_ERROR, "Could not load."),
    };
    let mut body = nav(&slug, &sess, "", &p.username);
    body += &format!(
        "<p class=muted>{} ({}) · {}</p><p class=tabs><a href='/u/{}' target=_blank>Profile</a>\
         <a href='{}'>Add hardware hours</a></p>",
        escape(&p.crew),
        escape(&p.team),
        match &p.project {
            Some(project) => format!("project {}", escape(project)),
            None => "no project linked, so no Ember time counts".to_string(),
        },
        escape(&ember_core::encode(&p.username)),
        escape(&format!(
            "{}/hardware?who={}",
            root(&slug),
            ember_core::encode(&p.username)
        )),
    );
    if p.suspended {
        body += "<p class=err>This account is suspended, so it is left out of every number.</p>";
        return wide_page(&p.username, StatusCode::OK, &body);
    }
    body += "<h2>By week</h2><p class=muted>Counted by Ember, then backed by a receipt, then \
             approved by a reviewer. Hardware hours are added by hand.</p>\
             <div class=scroll><table><tr><th>Week of</th><th>Counted</th><th>Verified</th>\
             <th>Approved</th><th>Hardware</th></tr>";
    for (week, n) in &p.weeks {
        body += &format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            brand::short_date(&week.start_date()),
            hours(secs(n, "credited_secs")),
            hours(secs(n, "verified_secs")),
            hours(secs(n, "approved_secs")),
            hours(secs(n, "manual_secs")),
        );
    }
    body += "</table></div><h2>Receipts</h2>";
    if p.receipts.is_empty() {
        body += "<p>None sent yet.</p>";
    } else {
        body += "<ol class=queue>";
        for r in &p.receipts {
            let d = &r["decision"];
            let state = match text(r, "state") {
                "approved" => format!(
                    "Approved {} by {}",
                    hours(secs(d, "approved_secs")),
                    text(d, "reviewer")
                ),
                "rejected" => format!("Rejected by {}", text(d, "reviewer")),
                _ => "Waiting".to_string(),
            };
            let marks = marks(r);
            body += &format!(
                "<li><div class=who><a href='{}'><b>{}</b></a><p class=muted>sent {}</p></div>\
                 <div class=num><b>{}</b><span class=muted>verified</span></div>\
                 <div class=mark>{}{}{marks}</div></li>",
                escape(&receipt_path(&slug, text(r, "id"))),
                escape(&dates(secs(r, "window_from"), secs(r, "window_to"))),
                ago(now() - secs(r, "created_at")),
                hours(secs(r, "verified_secs")),
                escape(&state),
                if marks.is_empty() { "" } else { "<br>" },
            );
        }
        body += "</ol>";
    }
    wide_page(&p.username, StatusCode::OK, &body)
}

/// One CSV cell. Text a spreadsheet would run as a formula gets a leading
/// apostrophe: names and notes come from other people.
pub(crate) fn cell(raw: &str) -> String {
    let guard = if raw.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        "'"
    } else {
        ""
    };
    format!("\"{guard}{}\"", raw.replace('"', "\"\""))
}

/// The week's approved receipts, with the Airtable fields filled in.
async fn approved_csv(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Query(q): Query<WeekParam>,
) -> Response {
    let conn = db::lock(&s.conn);
    if let Err(r) = guard(&conn, &headers, &slug) {
        return r;
    }
    let week = match week_or_400(q.week.as_deref()) {
        Ok(w) => w,
        Err(r) => return r,
    };
    let subs = match decided(&conn, &slug, &week) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let mut out = [
        "Username",
        "Crew",
        "Team",
        "Project",
        "From (UTC)",
        "To (UTC)",
        "Verified hours",
        crate::card::HOURS_FIELD,
        crate::card::JUSTIFICATION_FIELD,
        "Reason for more than verified",
        "Note",
        "Reviewer",
        "Decided (UTC)",
        "Receipt",
        "Repo",
    ]
    .map(cell)
    .join(",");
    out += "\r\n";
    for sub in subs.iter().filter(|s| s["state"] == "approved") {
        let id = text(sub, "id");
        let Ok(Some(l)) = crate::programs::loaded_for(&conn, &slug, id) else {
            continue;
        };
        let input = l.input(&s.public_url);
        let d = &sub["decision"];
        let dec = |s: i64| format!("{:.2}", s as f64 / 3_600.0);
        out += &[
            text(sub, "username"),
            text(sub, "crew"),
            text(sub, "team"),
            // The sheet may travel further than this page, so a private
            // project keeps its name out of it.
            if l.private {
                crate::api::PRIVATE_NAME
            } else {
                text(sub, "project")
            },
            &ember_core::utc_date(secs(sub, "window_from")),
            &ember_core::utc_date(secs(sub, "window_to")),
            &dec(secs(sub, "verified_secs")),
            &dec(secs(d, "approved_secs")),
            &crate::card::program_text(&input, d).unwrap_or_default(),
            text(d, "override_reason"),
            text(d, "note"),
            text(d, "reviewer"),
            &ember_core::utc_date(secs(d, "at")),
            &format!("{}/s/{id}", s.public_url),
            l.repo.as_deref().unwrap_or(""),
        ]
        .map(cell)
        .join(",");
        out += "\r\n";
    }
    let name = format!("{slug}-approved-{}.csv", week.start_date());
    // Program slugs are plain, but a header must never carry anything else.
    let name: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "-_.".contains(*c))
        .collect();
    (
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{name}\""),
            ),
            (header::CACHE_CONTROL, "no-store".to_string()),
        ],
        out,
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::program_ui::tests::{args, csrf_for, enc, rig, Rig, WEEK};
    use rusqlite::params;

    const FORM: &str = "note=looked+at+the+repo";

    fn location(h: &HeaderMap) -> &str {
        h[header::LOCATION].to_str().unwrap()
    }

    fn approvals(r: &Rig) -> i64 {
        db::lock(&r.conn)
            .query_row("SELECT COUNT(*) FROM approvals", [], |x| x.get(0))
            .unwrap()
    }

    /// Replace a receipt's holds and notes.
    fn mark(r: &Rig, id: &str, flags: &[&str], notes: &[&str]) {
        let review = serde_json::json!({
            "review": {"chain_ok": true, "recomputed_secs": 3_600, "flags": flags, "notes": notes},
            "held": !flags.is_empty(),
        });
        db::lock(&r.conn)
            .execute(
                "UPDATE submissions SET review = ?1 WHERE id = ?2",
                params![review.to_string(), id],
            )
            .unwrap();
    }

    async fn get(r: &Rig, sid: &str, uri: &str) -> String {
        let (code, _, html) = r.send("GET", uri, Some(sid), None).await;
        assert_eq!(code, StatusCode::OK, "{uri}: {html}");
        html
    }

    #[test]
    fn a_receipt_is_ready_only_with_nothing_to_read_and_time_to_approve() {
        let sub = |flags: &[&str], notes: &[&str], held: bool, verified: i64| serde_json::json!({"flags": flags, "notes": notes, "held": held, "verified_secs": verified});
        assert_eq!(kind(&sub(&[], &[], false, 60)), "ready");
        assert_eq!(kind(&sub(&[], &[], false, 0)), "notes");
        assert_eq!(kind(&sub(&[], &["n"], false, 60)), "notes");
        assert_eq!(kind(&sub(&["h"], &[], true, 0)), "held");
        // A released hold is still something to read.
        assert_eq!(kind(&sub(&["h"], &[], false, 60)), "notes");
        assert_eq!(marks(&sub(&["h"], &["n"], false, 60)), "1 released, 1 note");
        let many = format!("{MANY_HOURS_NOTE} 240 min");
        assert_eq!(first_reason(&sub(&[], &["n", &many], false, 60)), many);
    }

    #[test]
    fn hours_fill_in_without_noise() {
        assert_eq!(hours_field(3_600), "1");
        assert_eq!(hours_field(5_400), "1.5");
        assert_eq!(hours_field(3_601), "1.0003");
        assert_eq!(hours_field(0), "0");
    }

    #[test]
    fn cells_cannot_run_as_formulas() {
        assert_eq!(cell("a \"b\", c"), "\"a \"\"b\"\", c\"");
        for bad in ["=1+1", "+1", "-1", "@x", "\t=1"] {
            assert_eq!(cell(bad), format!("\"'{bad}\""));
        }
    }

    #[tokio::test]
    async fn the_list_shows_every_week_and_escapes_everything() {
        let r = rig();
        // Weeks before the others, and never decided.
        r.submission("old", "ada", 1_800, 1_800);
        db::lock(&r.conn)
            .execute(
                "UPDATE submissions SET win_to = win_to - 2000000, created_at = 5 WHERE id = 'old'",
                [],
            )
            .unwrap();
        let sid = r.login("<script>alert(1)</script>").await;
        let html = get(&r, &sid, "/p/afterglow").await;
        assert!(html.contains("All 3"), "{html}");
        let at = |id: &str| html.find(&format!("/p/afterglow/review/{id}'")).unwrap();
        assert!(at("old") < at("a1"), "oldest first");
        assert!(html.contains("&lt;b&gt;Owls&lt;/b&gt; &amp; co"));
        assert!(!html.contains("<b>Owls") && !html.contains("<script"));
        assert!(html.contains("&lt;script&gt;alert(1)"));

        let week = get(&r, &sid, &format!("/p/afterglow?week={WEEK}")).await;
        assert!(week.contains("All 2") && !week.contains("review/old"));
        // Filters travel to the receipt.
        let found = get(&r, &sid, "/p/afterglow?q=GRACE&crew=&sort=most").await;
        assert!(found.contains("All 1") && found.contains("review/g1?q=GRACE&amp;sort=most'"));
        let none = get(&r, &sid, "/p/afterglow?crew=99").await;
        assert!(none.contains("All 0"));
        let evil = get(&r, &sid, "/p/afterglow?q=%27%3E%3Cb%3E&show=%27%3E%3Cb%3E").await;
        assert!(!evil.contains("'><b>"), "{evil}");
        let (code, _, _) = r
            .send("GET", "/p/afterglow?week=soon", Some(&sid), None)
            .await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn deciding_goes_to_the_next_receipt_and_matches_the_api() {
        let r = rig();
        let sid = r.login("Mara").await;
        let csrf = csrf_for(&r, &sid).await;
        let html = get(&r, &sid, "/p/afterglow/review/a1?sort=most").await;
        assert!(
            html.contains("Approve<span class=amt> 1h 00m</span>"),
            "ada's 3600 s verified"
        );
        assert!(html.contains("2 of 2"), "{html}");
        let form = format!("csrf={csrf}&seen=0&decision=approve&approved_hours=1&{FORM}");
        let (code, headers, _) = r
            .send(
                "POST",
                "/p/afterglow/review/a1?sort=most",
                Some(&sid),
                Some(&form),
            )
            .await;
        assert_eq!(code, StatusCode::SEE_OTHER);
        assert_eq!(
            location(&headers),
            "/p/afterglow/review/g1?sort=most&done=a1"
        );
        let html = get(&r, &sid, location(&headers)).await;
        assert!(html.contains("Approved 1h 00m for ada."), "{html}");
        // The note is offered again.
        assert!(html.contains("<option value='looked at the repo'>"));
        let row: (String, i64, String) = db::lock(&r.conn)
            .query_row(
                "SELECT reviewer, approved_secs, note FROM approvals WHERE submission_id = 'a1'",
                [],
                |x| Ok((x.get(0)?, x.get(1)?, x.get(2)?)),
            )
            .unwrap();
        assert_eq!(row, ("Mara".into(), 3_600, "looked at the repo".into()));

        // The last one leads back to the list.
        let form = format!("csrf={csrf}&decision=reject&note=wrong+repo");
        let (code, headers, _) = r
            .send("POST", "/p/afterglow/review/g1", Some(&sid), Some(&form))
            .await;
        assert_eq!(code, StatusCode::SEE_OTHER);
        assert_eq!(location(&headers), "/p/afterglow?done=g1");
        let html = get(&r, &sid, location(&headers)).await;
        assert!(html.contains("Rejected the receipt from grace.") && html.contains("All 0"));
        let html = get(&r, &sid, &format!("/p/afterglow/decided?week={WEEK}")).await;
        assert!(
            html.contains("1 approved, 1h 00m in all. 1 rejected."),
            "{html}"
        );
        // The address can't claim a decision that wasn't made.
        r.submission("new", "ada", 60, 60);
        let html = get(&r, &sid, "/p/afterglow?done=new").await;
        assert!(!html.contains("role=status"));
    }

    #[tokio::test]
    async fn a_refused_decision_says_why_and_keeps_what_was_typed() {
        let r = rig();
        programs::run(&db::lock(&r.conn), &args(&["cap", "afterglow", "3"]), 0).unwrap();
        let sid = r.login("Mara").await;
        let csrf = csrf_for(&r, &sid).await;
        let send = |body: String| {
            let form = format!("csrf={csrf}&{body}");
            let (r, sid) = (&r, &sid);
            async move {
                let (code, _, html) = r
                    .send("POST", "/p/afterglow/review/g1", Some(sid), Some(&form))
                    .await;
                (code, html)
            }
        };
        let (code, html) =
            send("decision=approve&approved_hours=2.5&note=%27typed%27".into()).await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
        assert!(html.contains("2h 30m is more than the 2h 00m verified. Give a reason."));
        assert!(html.contains("value='2.5'") && html.contains("value='&#39;typed&#39;'"));
        for bad in ["lots", "-1", "NaN", "201", "0"] {
            let (code, _) = send(format!("decision=approve&approved_hours={bad}&note=x")).await;
            assert_eq!(code, StatusCode::BAD_REQUEST, "{bad}");
        }
        let (code, html) = send("decision=reject&note=+".into()).await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
        assert!(html.contains("Write a note."));
        let (code, _) = send("decision=maybe&note=x".into()).await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
        let (code, html) =
            send("decision=approve&approved_hours=3.5&override_reason=video&note=x".into()).await;
        assert_eq!(code, StatusCode::CONFLICT);
        assert!(html.contains("caps approved time"), "{html}");
        assert_eq!(approvals(&r), 0);
        let (code, _) =
            send("decision=approve&approved_hours=2.5&override_reason=video&note=x".into()).await;
        assert_eq!(code, StatusCode::SEE_OTHER);
        assert_eq!(approvals(&r), 1);
    }

    #[tokio::test]
    async fn a_decision_made_meanwhile_is_not_replaced_unseen() {
        let r = rig();
        let (mara, sam) = (r.login("Mara").await, r.login("Sam").await);
        let form =
            |csrf: &str, seen: &str| format!("csrf={csrf}&seen={seen}&decision=reject&{FORM}");
        let uri = "/p/afterglow/review/a1";
        let csrf = csrf_for(&r, &sam).await;
        let (code, _, _) = r
            .send("POST", uri, Some(&sam), Some(&form(&csrf, "0")))
            .await;
        assert_eq!(code, StatusCode::SEE_OTHER);
        let csrf = csrf_for(&r, &mara).await;
        let (code, _, html) = r
            .send("POST", uri, Some(&mara), Some(&form(&csrf, "0")))
            .await;
        assert_eq!(code, StatusCode::CONFLICT);
        assert!(html.contains("Sam decided this receipt after you opened it"));
        assert_eq!(approvals(&r), 1);
        // The page that says so carries the newer decision, so sending again works
        // and stays on the receipt.
        assert!(html.contains("name=seen value='1'"), "{html}");
        let (code, headers, _) = r
            .send("POST", uri, Some(&mara), Some(&form(&csrf, "1")))
            .await;
        assert_eq!(code, StatusCode::SEE_OTHER);
        assert_eq!(location(&headers), "/p/afterglow/review/a1?done=a1");
    }

    #[tokio::test]
    async fn several_are_approved_together_only_if_nothing_changed() {
        let r = rig();
        for (id, user) in [("a2", "ada"), ("g2", "grace")] {
            r.submission(id, user, 1_800, 1_800);
        }
        for id in ["a1", "g1", "a2"] {
            mark(&r, id, &[], &[]);
        }
        let sid = r.login("Mara").await;
        let csrf = csrf_for(&r, &sid).await;
        let html = get(&r, &sid, "/p/afterglow?show=ready").await;
        assert!(html.contains("name='r-a1' value='3600'") && !html.contains(" checked"));
        assert!(!html.contains("name='r-g2'"), "it has a note");
        let ticked = get(&r, &sid, "/p/afterglow?show=ready&tick=all").await;
        assert_eq!(ticked.matches(" checked>").count(), 3);
        assert!(!get(&r, &sid, "/p/afterglow")
            .await
            .contains("type=checkbox"));

        let uri = "/p/afterglow/approve?show=ready";
        let all = "r-a1=3600&r-g1=7200&r-a2=1800&r-g2=1800&r-gone=5";
        for (form, code) in [
            (format!("{all}&{FORM}"), StatusCode::FORBIDDEN),
            (format!("csrf={csrf}&{FORM}"), StatusCode::BAD_REQUEST),
        ] {
            let (got, _, _) = r.send("POST", uri, Some(&sid), Some(&form)).await;
            assert_eq!(got, code, "{form}");
        }
        assert_eq!(approvals(&r), 0);
        // g1 is held after the page was loaded; a2's hours are not what was shown.
        mark(&r, "g1", &["this looks scripted"], &[]);
        let form = format!("csrf={csrf}&{}&{FORM}", all.replace("a2=1800", "a2=9999"));
        let (code, _, html) = r.send("POST", uri, Some(&sid), Some(&form)).await;
        assert_eq!(code, StatusCode::OK, "{html}");
        assert!(
            html.contains("Approved 1 receipt, 1h 00m in all."),
            "{html}"
        );
        assert_eq!(
            html.matches("it changed since you opened the list").count(),
            3
        );
        assert!(html.contains("1 receipt was already decided"));
        assert_eq!(approvals(&r), 1);
        // Sending the same page again approves nothing twice.
        let (code, _, _) = r.send("POST", uri, Some(&sid), Some(&form)).await;
        assert_eq!(code, StatusCode::CONFLICT);
        assert_eq!(approvals(&r), 1);
    }

    #[tokio::test]
    async fn a_clean_receipt_is_approved_without_typing() {
        let r = rig();
        mark(&r, "a1", &[], &[]);
        let sid = r.login("Mara").await;
        let csrf = csrf_for(&r, &sid).await;
        let send = |id: &str, rest: &str| {
            let uri = format!("/p/afterglow/review/{id}");
            let form = format!("csrf={csrf}&seen=0&note=&approved_hours=&{rest}");
            let (r, sid) = (&r, &sid);
            async move { r.send("POST", &uri, Some(sid), Some(&form)).await.0 }
        };
        // A rejection, other hours, or anything to read still needs a note.
        for (id, rest) in [
            ("a1", "decision=reject"),
            ("a1", "decision=approve&approved_hours=0.5"),
            ("g1", "decision=approve"),
        ] {
            let uri = format!("/p/afterglow/review/{id}");
            let form = format!("csrf={csrf}&seen=0&note=&{rest}");
            let (code, _, _) = r.send("POST", &uri, Some(&sid), Some(&form)).await;
            assert_eq!(code, StatusCode::BAD_REQUEST, "{id} {rest}");
        }
        assert_eq!(approvals(&r), 0);
        assert_eq!(
            send("a1", "decision=approve&offer=3600").await,
            StatusCode::SEE_OTHER
        );
        let row: (i64, String) = db::lock(&r.conn)
            .query_row("SELECT approved_secs, note FROM approvals", [], |x| {
                Ok((x.get(0)?, x.get(1)?))
            })
            .unwrap();
        assert_eq!(row, (3_600, PLAIN_NOTE.into()));
        // Changing a decision is not the plain case any more.
        let form = format!("csrf={csrf}&note=&decision=approve");
        let (code, _, _) = r
            .send("POST", "/p/afterglow/review/a1", Some(&sid), Some(&form))
            .await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn the_button_offers_what_the_weekly_cap_still_allows() {
        let r = rig();
        programs::run(&db::lock(&r.conn), &args(&["cap", "afterglow", "1.5"]), 0).unwrap();
        r.submission("a2", "ada", 3_600, 3_600);
        mark(&r, "a1", &[], &[]);
        mark(&r, "a2", &[], &[]);
        let sid = r.login("Mara").await;
        let csrf = csrf_for(&r, &sid).await;
        let form = format!("csrf={csrf}&note=&offer=3600&decision=approve");
        let (code, _, _) = r
            .send("POST", "/p/afterglow/review/a1", Some(&sid), Some(&form))
            .await;
        assert_eq!(code, StatusCode::SEE_OTHER);
        let html = get(&r, &sid, "/p/afterglow/review/a2").await;
        assert!(html.contains("name=offer value='1800'"), "{html}");
        assert!(html.contains("Approve<span class=amt> 30m</span>"));
        let form = format!("csrf={csrf}&note=&offer=1800&decision=approve");
        let (code, _, _) = r
            .send("POST", "/p/afterglow/review/a2", Some(&sid), Some(&form))
            .await;
        assert_eq!(code, StatusCode::SEE_OTHER);
        let total: i64 = db::lock(&r.conn)
            .query_row("SELECT SUM(approved_secs) FROM approvals", [], |x| x.get(0))
            .unwrap();
        assert_eq!(total, 5_400);
    }

    #[tokio::test]
    async fn one_members_weeks_and_receipts_are_on_one_page() {
        let r = rig();
        let sid = r.login("Mara").await;
        let csrf = csrf_for(&r, &sid).await;
        let form = format!("csrf={csrf}&decision=approve&{FORM}");
        r.send("POST", "/p/afterglow/review/a1", Some(&sid), Some(&form))
            .await;
        let html = get(&r, &sid, "/p/afterglow/person/ada").await;
        assert!(html.contains("project robot"), "{html}");
        assert!(html.contains("Approved 1h 00m by Mara"), "{html}");
        assert!(html.contains("/p/afterglow/review/a1'"));
        assert!(!html.contains("/p/afterglow/review/g1"), "grace's");
        assert!(!html.contains("<b>Owls"));
        // Only people on this program's roster have a page.
        db::create_user(&db::lock(&r.conn), "zed", "token-zed", 0).unwrap();
        for who in ["zed", "nobody"] {
            let uri = format!("/p/afterglow/person/{who}");
            let (code, _, _) = r.send("GET", &uri, Some(&sid), None).await;
            assert_eq!(code, StatusCode::NOT_FOUND, "{who}");
        }
        let (code, _, _) = r.send("GET", "/p/afterglow/person/ada", None, None).await;
        assert_eq!(code, StatusCode::SEE_OTHER);
        db::lock(&r.conn)
            .execute(
                "UPDATE users SET suspended_at = 1 WHERE username = 'ada'",
                [],
            )
            .unwrap();
        let html = get(&r, &sid, "/p/afterglow/person/ada").await;
        assert!(html.contains("suspended") && !html.contains("review/a1"));
    }

    #[tokio::test]
    async fn decided_opens_on_the_week_of_the_latest_decision() {
        let r = rig();
        let sid = r.login("Mara").await;
        let csrf = csrf_for(&r, &sid).await;
        assert!(get(&r, &sid, "/p/afterglow/decided")
            .await
            .contains("Nothing decided"));
        // The receipts end in a week that isn't this one.
        db::lock(&r.conn)
            .execute("UPDATE submissions SET win_to = win_to - 6000000", [])
            .unwrap();
        let form = format!("csrf={csrf}&decision=approve&{FORM}");
        r.send("POST", "/p/afterglow/review/a1", Some(&sid), Some(&form))
            .await;
        let html = get(&r, &sid, "/p/afterglow/decided").await;
        assert!(html.contains("1 approved, 1h 00m in all."), "{html}");
        // A week that was asked for is shown as it is.
        let html = get(&r, &sid, &format!("/p/afterglow/decided?week={WEEK}")).await;
        assert!(html.contains("Nothing decided"), "{html}");
    }

    #[tokio::test]
    async fn several_together_still_stop_at_the_weekly_cap() {
        let r = rig();
        programs::run(&db::lock(&r.conn), &args(&["cap", "afterglow", "1"]), 0).unwrap();
        r.submission("a2", "ada", 1_800, 1_800);
        mark(&r, "a1", &[], &[]);
        mark(&r, "a2", &[], &[]);
        let sid = r.login("Mara").await;
        let csrf = csrf_for(&r, &sid).await;
        let form = format!("csrf={csrf}&r-a1=3600&r-a2=1800&{FORM}");
        let (_, _, html) = r
            .send("POST", "/p/afterglow/approve", Some(&sid), Some(&form))
            .await;
        assert!(html.contains("Approved 1 receipt"), "{html}");
        assert!(html.contains("caps approved time"));
        assert_eq!(approvals(&r), 1);
    }

    #[tokio::test]
    async fn the_csv_has_approved_receipts_and_hides_private_names() {
        let r = rig();
        let sid = r.login("Mara").await;
        let csrf = csrf_for(&r, &sid).await;
        {
            let c = db::lock(&r.conn);
            let ada = db::user_id(&c, "ada").unwrap().unwrap();
            db::set_private(&c, ada, "robot", true).unwrap();
        }
        for (id, how) in [("a1", "approve"), ("g1", "reject")] {
            let form = format!(
                "csrf={csrf}&decision={how}&note={}",
                enc("=HYPERLINK(\"x\")")
            );
            let uri = format!("/p/afterglow/review/{id}");
            let (code, _, _) = r.send("POST", &uri, Some(&sid), Some(&form)).await;
            assert_eq!(code, StatusCode::SEE_OTHER);
        }
        let uri = format!("/p/afterglow/approved.csv?week={WEEK}");
        let (code, headers, csv) = r.send("GET", &uri, Some(&sid), None).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(headers[header::CONTENT_TYPE], "text/csv; charset=utf-8");
        assert_eq!(
            headers[header::CONTENT_DISPOSITION],
            "attachment; filename=\"afterglow-approved-2026-11-30.csv\""
        );
        assert!(csv.contains("\"Optional - Override Hours Spent\""));
        assert!(
            csv.contains("\"ada\"") && csv.contains("\"1.00\",\"1.00\""),
            "{csv}"
        );
        assert!(csv.contains("\"'=HYPERLINK(\"\"x\"\")\""));
        assert!(
            csv.contains("Private project") && !csv.contains("robot"),
            "{csv}"
        );
        assert!(!csv.contains("grace"), "rejected");
    }

    #[tokio::test]
    async fn a_receipt_from_outside_the_program_does_not_open() {
        let r = rig();
        let sid = r.login("Mara").await;
        {
            let c = db::lock(&r.conn);
            db::create_user(&c, "zed", "token-zed", 0).unwrap();
        }
        r.submission("z1", "zed", 3_600, 3_600);
        for id in ["z1", "nope"] {
            let uri = format!("/p/afterglow/review/{id}");
            let (code, _, html) = r.send("GET", &uri, Some(&sid), None).await;
            assert_eq!(code, StatusCode::NOT_FOUND);
            assert!(!html.contains("zed"));
        }
    }
}
