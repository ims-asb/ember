// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Public profile and project pages, and the same numbers as JSON.

use std::collections::HashMap;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse};
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;

use crate::api::{
    ago, err, escape, hours, internal, local_date, local_day_ms, now, suspended_html,
    suspended_json, zone_label, ApiResult, AppState, PRIVATE_NAME, SOURCE_FOOTER,
};
use crate::brand::{self, HEADER};
use crate::db;
use crate::share::Shared;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/users/{username}", get(profile_json))
        .route("/u/{username}", get(profile_html))
        .route(
            "/api/users/{username}/projects/{project}",
            get(project_json),
        )
        .route("/u/{username}/{project}", get(project_html))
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
