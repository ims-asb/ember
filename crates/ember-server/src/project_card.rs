// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! One project's share card (`/u/{user}/{project}/card.png`), and the list of
//! verified projects on a profile.
//!
//! Both use only what the project's own page shows. A private project has
//! neither: its card answers 404, like its page.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use rusqlite::{params, Connection};

use crate::api::{escape, hours, now, AppState};
use crate::graphics::{self, CardError, FONT, INK, ORANGE};
use crate::{brand, db};

/// The most projects a profile lists as verified.
const MAX_SHOWN: i64 = 5;
/// The most and fewest days a card draws.
const MAX_DAYS: i64 = 60;
const MIN_DAYS: i64 = 14;

pub fn routes() -> Router<AppState> {
    Router::new().route("/u/{username}/{project}/card.png", get(card_png))
}

/// Finished project cards: account, UTC day and project.
pub(crate) type Cache = graphics::Cache<(i64, i64, String)>;

/// The days a project has logged time on: how many, the first and the last
/// (days since 1970).
pub fn span(
    conn: &Connection,
    user: i64,
    project: &str,
) -> rusqlite::Result<Option<(i64, i64, i64)>> {
    let (n, first, last): (i64, Option<String>, Option<String>) = conn.query_row(
        "SELECT COUNT(*), MIN(date), MAX(date) FROM days
         WHERE user_id = ?1 AND project = ?2 AND credited_secs > 0",
        params![user, project],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let day = |d: Option<String>| crate::live::day_number(&d?);
    Ok(day(first).zip(day(last)).map(|(a, b)| (n, a, b)))
}

pub fn date(day: i64) -> String {
    brand::short_date(&ember_core::utc_date(day * 86_400))
}

/// `14 days`, `1 day`.
pub fn days(n: i64) -> String {
    format!("{n} {}", if n == 1 { "day" } else { "days" })
}

struct Card<'a> {
    username: &'a str,
    project: &'a str,
    repo: Option<&'a str>,
    verified_secs: i64,
    /// Days with time, first and last.
    span: Option<(i64, i64, i64)>,
    /// Day number and logged seconds.
    daily: Vec<(i64, i64)>,
}

/// About how wide a character of the card's bold font is, in ems. Errs wide.
fn char_width(c: char) -> f64 {
    match c {
        'M' | 'W' | 'm' | 'w' | '@' | '%' => 0.98,
        'i' | 'j' | 'l' | 'I' | ' ' | '.' | ',' | ':' | ';' | '|' | '!' | '\'' => 0.32,
        'f' | 'r' | 't' | '-' | '(' | ')' | '[' | ']' | '/' => 0.45,
        'A'..='Z' | '&' | '#' => 0.76,
        _ => 0.62,
    }
}

/// The name as the card can draw it: its text and font size. The card's font
/// only has printable ASCII, so any other name is left out.
fn drawable(name: &str) -> Option<(String, f64)> {
    if name.trim().is_empty() || !name.chars().all(|c| c == ' ' || c.is_ascii_graphic()) {
        return None;
    }
    // Room for the name, beside the total.
    const ROOM: f64 = 690.0;
    let wide = |s: &str| s.chars().map(char_width).sum::<f64>();
    let size = (ROOM / wide(name)).clamp(38.0, 68.0);
    let mut text = name.to_string();
    if wide(name) * size > ROOM {
        while wide(&text) * size > ROOM - 45.0 {
            text.pop();
        }
        text = format!("{}...", text.trim_end());
    }
    Some((text, size))
}

fn card_svg(c: &Card) -> String {
    let by = format!("by {}", c.username);
    let (title, size, by) = match drawable(c.project) {
        Some((name, size)) => (name, size, by),
        None => (format!("Built {by}"), 56.0, String::new()),
    };
    let mut s = graphics::card_frame(&format!("{title} on Ember"));
    let mut text = |x: f64, y: f64, size: f64, weight: i64, opacity: f64, anchor: &str, t: &str| {
        s.push_str(&format!(
            "<text x='{x}' y='{y}' font-size='{size}' font-weight='{weight}' text-anchor='{anchor}' \
             fill='{INK}' fill-opacity='{opacity}' font-family=\"{FONT}\">{}</text>",
            escape(t)
        ))
    };
    text(60.0, 198.0, size, 800, 1.0, "start", &title);
    let repo = c
        .repo
        .map(|r| r.trim_start_matches("https://"))
        .filter(|r| r.len() <= 60);
    let line = match repo {
        Some(r) if by.is_empty() => r.to_string(),
        Some(r) => format!("{by}, {r}"),
        None => by,
    };
    text(60.0, 240.0, 24.0, 700, 0.7, "start", &line);
    let n = c.span.map_or(0, |s| s.0);
    // Hours only when the server checked them.
    if c.verified_secs >= 60 {
        text(
            1140.0,
            198.0,
            68.0,
            800,
            1.0,
            "end",
            &hours(c.verified_secs),
        );
        text(1140.0, 240.0, 24.0, 700, 0.7, "end", "verified");
    } else if n > 0 {
        text(1140.0, 198.0, 68.0, 800, 1.0, "end", &days(n));
        text(1140.0, 240.0, 24.0, 700, 0.7, "end", "with time logged");
    }
    if let Some((_, first, last)) = c.span {
        let shown = (last - first + 1).clamp(MIN_DAYS, MAX_DAYS);
        let from = last - shown + 1;
        let (left, width, base, height) = (60.0, 1080.0, 520.0, 220.0);
        let slot = width / shown as f64;
        let top = c
            .daily
            .iter()
            .filter(|(d, _)| *d >= from)
            .map(|(_, secs)| *secs)
            .max()
            .unwrap_or(0)
            .max(1);
        text(left, 550.0, 18.0, 700, 0.6, "start", &date(from));
        text(left + width, 550.0, 18.0, 700, 0.6, "end", &date(last));
        text(
            left + width / 2.0,
            550.0,
            18.0,
            700,
            0.6,
            "middle",
            &format!("Logged time per day, {} in all", days(n)),
        );
        s.push_str(&format!(
            "<rect x='{left}' y='{base}' width='{width}' height='2' fill='{INK}'/>"
        ));
        for (day, secs) in c.daily.iter().filter(|(d, secs)| *d >= from && *secs > 0) {
            let h = (*secs as f64 / top as f64 * height).max(4.0);
            s.push_str(&format!(
                "<rect x='{:.1}' y='{:.1}' width='{:.1}' height='{h:.1}' fill='{ORANGE}'/>",
                left + (day - from) as f64 * slot + slot * 0.1,
                base - h,
                slot * 0.8,
            ));
        }
    }
    s.push_str(&graphics::card_tagline());
    s
}

/// The project's card, or `NotFound` when its page would be a 404 too.
fn load(
    conn: &Connection,
    user: i64,
    username: &str,
    project: &str,
) -> rusqlite::Result<Option<String>> {
    if db::project_total(conn, user, project)?.is_none() {
        return Ok(None);
    }
    let span = span(conn, user, project)?;
    let since = span.map_or(0, |(_, _, last)| last - MAX_DAYS + 1);
    let daily = db::project_daily(
        conn,
        user,
        project,
        &ember_core::utc_date(since.max(0) * 86_400),
    )?
    .into_iter()
    .filter_map(|d| Some((crate::live::day_number(&d.date)?, d.credited_secs)))
    .collect();
    Ok(Some(card_svg(&Card {
        username,
        project,
        repo: db::repo_for(conn, user, project)?.as_deref(),
        verified_secs: db::project_verified_secs(conn, user, project)?,
        span,
        daily,
    })))
}

async fn card_bytes(
    s: &AppState,
    username: &str,
    project: &str,
) -> Result<Arc<Vec<u8>>, CardError> {
    let username = username.to_lowercase();
    let at = now();
    let failed = |_| CardError::Failed;
    // Who may see it is checked every time, before the cache.
    let user = {
        let conn = db::lock(&s.conn);
        let user = graphics::visible_user(&conn, &username)
            .map_err(failed)?
            .ok_or(CardError::NotFound)?;
        if db::is_private(&conn, user, project).map_err(failed)? {
            return Err(CardError::NotFound);
        }
        user
    };
    let key = (user, at.div_euclid(86_400), project.to_string());
    if let Some(hit) = graphics::cache_get(&s.project_cards, &key, at) {
        return Ok(hit);
    }
    let svg = {
        let conn = db::lock(&s.conn);
        load(&conn, user, &username, project).map_err(failed)?
    }
    .ok_or(CardError::NotFound)?;
    let png = Arc::new(graphics::draw(svg).await?);
    graphics::cache_put(&s.project_cards, key, at, png.clone());
    Ok(png)
}

async fn card_png(
    State(s): State<AppState>,
    Path((username, project)): Path<(String, String)>,
) -> Response {
    match card_bytes(&s, &username, &project).await {
        Ok(png) => (
            [
                (header::CONTENT_TYPE, "image/png"),
                (header::CACHE_CONTROL, "public, max-age=300"),
            ],
            png.to_vec(),
        )
            .into_response(),
        Err(CardError::NotFound) => (StatusCode::NOT_FOUND, "no such project").into_response(),
        Err(CardError::Failed) => {
            (StatusCode::INTERNAL_SERVER_ERROR, "could not draw the card").into_response()
        }
    }
}

/// A public project with verified time.
pub struct Verified {
    pub project: String,
    pub secs: i64,
    pub repo: Option<String>,
}

/// The account's public projects with the most verified time, most first.
pub fn verified(conn: &Connection, user: i64) -> rusqlite::Result<Vec<Verified>> {
    let mut stmt = conn.prepare(
        "SELECT project FROM submissions
         WHERE user_id = ?1 AND verified_secs > 0 AND project NOT IN
               (SELECT project FROM private_projects WHERE user_id = ?1)
         GROUP BY project ORDER BY SUM(verified_secs) DESC, project LIMIT ?2",
    )?;
    let names: Vec<String> = stmt
        .query_map(params![user, MAX_SHOWN], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let mut out = Vec::new();
    for project in names {
        // Receipts can cover the same time twice; this counts it once.
        let secs = db::project_verified_secs(conn, user, &project)?;
        let repo = db::repo_for(conn, user, &project)?;
        out.push(Verified {
            project,
            secs,
            repo,
        });
    }
    out.sort_by(|a, b| b.secs.cmp(&a.secs).then(a.project.cmp(&b.project)));
    Ok(out)
}

/// The section for a profile page. Empty when nothing is verified.
pub fn verified_html(username: &str, projects: &[Verified]) -> String {
    let most = projects.iter().map(|p| p.secs).max().unwrap_or(0).max(1);
    if projects.is_empty() {
        return String::new();
    }
    let rows: String = projects
        .iter()
        .map(|p| {
            let repo = p.repo.as_deref().map_or(String::new(), |url| {
                format!(
                    " <a class=muted href='{}' rel=noopener>{}</a>",
                    escape(url),
                    escape(url.trim_start_matches("https://"))
                )
            });
            format!(
                "<li><div><span><a href='{}'>{}</a>{repo}</span><b>{}</b></div>\
                 <i style='width:{:.1}%'></i></li>",
                escape(&crate::profile::project_path(username, &p.project)),
                escape(&p.project),
                hours(p.secs),
                (p.secs as f64 / most as f64 * 100.0).max(1.0),
            )
        })
        .collect();
    format!("<style>{CSS}</style><h2>Verified projects</h2><ul class=proved>{rows}</ul>")
}

const CSS: &str = ".proved{list-style:none;padding:0;display:grid;gap:14px}.proved li{margin:0}\
    .proved div{display:flex;justify-content:space-between;align-items:baseline;gap:16px;margin-bottom:4px}\
    .proved span{min-width:0}.proved span a:first-child{font-weight:700;margin-right:6px}\
    .proved span a+a{display:inline-block}\
    .proved b{white-space:nowrap;font-variant-numeric:tabular-nums}\
    .proved i{display:block;height:10px;border-radius:3px;background:var(--bar)}";

#[cfg(test)]
#[path = "project_card_tests.rs"]
mod tests;
