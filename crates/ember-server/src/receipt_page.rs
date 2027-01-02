// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! A receipt that was sent in, as a page for reviewers (`/s/ID`) and as JSON.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::json;

use crate::api::{
    err, escape, hours, internal, suspended_html, suspended_json, ApiResult, AppState,
    PRIVATE_NAME, SOURCE_FOOTER,
};
use crate::brand::{self, HEADER};
use crate::db;
use crate::profile::project_path;
use ember_core::receipt::{self, Receipt};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/submissions/{id}", get(submission_json))
        .route("/s/{id}", get(submission_html))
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

/// The read check, when the submitter added one: two numbers, and what they
/// can't say. None of it changes the hours.
fn read_check_html(receipt: &Receipt) -> String {
    let Some(c) = receipt.read_check.filter(|c| c.is_plausible()) else {
        return String::new();
    };
    format!(
        "<h2>Read check (reported by the submitter, not checked)</h2>\
         <p>{c}, before they were committed.</p>\
         <p class=muted>\"AI lines\" are new lines the submitter didn't type in VS Code. That can include \
         lines they pasted or typed in another editor. It can't tell whether they read a line, or what they \
         read in an AI tool's own window. It doesn't change any hours.</p>"
    )
}

/// What the submitter's terminal noted, when they added it. None of it changes
/// the hours.
fn tries_html(receipt: &Receipt) -> String {
    let Some(t) = receipt.tries.filter(|t| t.is_plausible()) else {
        return String::new();
    };
    format!(
        "<h2>Terminal tries (reported by the submitter, not checked)</h2>\
         <p>{t}.</p>\
         <p class=muted>Runs of their program, its tests, a build or a board flash in their own terminal. Runs by \
         an AI tool or in an editor's terminal are left out, and the commands weren't sent. It doesn't change any hours.</p>"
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

/// What a receipt says was done: time by tool, the timelapse summary, the read
/// check, terminal tries and the commits. A private project's commits are counted,
/// not shown.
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
        "{}{}{}{}<h2>Commits</h2>\
         <p class=muted>Reported by the submitter, not checked: the server can't see the repository.</p>{commits}",
        tools_html(receipt, checked),
        timelapse_html(receipt),
        read_check_html(receipt),
        tries_html(receipt)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::tests::{parse, receipt_by_tools};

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

    #[test]
    fn the_tool_table_says_when_the_counting_rules_have_changed() {
        let r = parse(receipt_by_tools(&["cursor", "cursor", "git"]));
        let now = receipt::recompute(&r).credited;
        let changed = "counting rules have changed";
        assert!(!tools_html(&r, Some(now)).contains(changed));
        assert!(!tools_html(&r, None).contains(changed));
        assert!(tools_html(&r, Some(now - 60)).contains(changed));
    }
}
