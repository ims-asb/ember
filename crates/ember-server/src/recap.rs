// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `/recap/{username}`: one Monday-to-Sunday week on the user's own dates.
//!
//! Privacy: it only regroups what the profile already makes public (logged time per
//! day and per project). Verified time for a week is not public, so it is not
//! shown. Private projects are added together
//! under [`PRIVATE_NAME`] and have no link.

use std::collections::BTreeMap;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse};
use axum::routing::get;
use axum::Router;
use rusqlite::Connection;
use serde::Deserialize;

use crate::api::{self, escape, hours, internal, now, ApiResult, AppState, PRIVATE_NAME};
use crate::brand::{self, HEADER};
use crate::db;
use crate::graphics::local_day;

const DAY: i64 = 86_400;
/// How far back `date=` may reach, in days.
const MAX_AGE_DAYS: i64 = 400;
const DAY_NAMES: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

const CSS: &str = "<style>\
.recap td:first-child{width:6.5rem;white-space:nowrap}.recap td:last-child{width:5rem;text-align:right}\
.recap .track{background:var(--track);border-radius:4px;height:14px}\
.recap .fill{background:var(--bar);border-radius:4px;height:14px}\
nav.weeks{display:flex;flex-wrap:wrap;gap:16px;margin:1.5rem 0}</style>";

pub fn routes() -> Router<AppState> {
    Router::new().route("/recap/{username}", get(page))
}

#[derive(Deserialize)]
struct RecapQuery {
    /// Any `YYYY-MM-DD` inside the week to show.
    date: Option<String>,
}

/// The Monday of the week holding day number `day` (1970-01-01 was a Thursday).
fn monday_of(day: i64) -> i64 {
    day - (day + 3).rem_euclid(7)
}

fn date(day: i64) -> String {
    ember_core::utc_date(day * DAY)
}

#[derive(Debug, Default)]
struct Week {
    /// Your own time and the AI's time alone, Monday first.
    days: [(i64, i64); 7],
    /// Name and your own time, most first.
    projects: Vec<(String, i64)>,
}

impl Week {
    fn own(&self) -> i64 {
        self.days.iter().map(|d| d.0).sum()
    }
}

fn load(conn: &Connection, user: i64, monday: i64) -> rusqlite::Result<Week> {
    let (from, to) = (date(monday), date(monday + 6));
    let by_date: BTreeMap<String, (i64, i64)> = db::daily(conn, user, &from)?
        .into_iter()
        .filter(|d| d.date <= to)
        .map(|d| (d.date, (d.credited_secs, d.agent_alone_secs)))
        .collect();
    let mut week = Week::default();
    for (i, slot) in week.days.iter_mut().enumerate() {
        *slot = by_date
            .get(&date(monday + i as i64))
            .copied()
            .unwrap_or_default();
    }
    let private = db::private_projects(conn, user)?;
    let mut projects: BTreeMap<String, i64> = BTreeMap::new();
    for (name, secs) in db::project_secs_between(conn, user, &from, &to, &[])? {
        let name = if private.contains(&name) {
            PRIVATE_NAME.to_string()
        } else {
            name
        };
        *projects.entry(name).or_insert(0) += secs;
    }
    week.projects = projects.into_iter().filter(|p| p.1 > 0).collect();
    week.projects
        .sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    Ok(week)
}

fn compared(this: i64, before: i64) -> String {
    match this - before {
        _ if before == 0 => "Nothing the week before.".into(),
        d if d.abs() < 60 => "About the same as the week before.".into(),
        d if d > 0 => format!("{} more than the week before.", hours(d)),
        d => format!("{} less than the week before.", hours(-d)),
    }
}

fn body(username: &str, week: &Week, before: i64, monday: i64, today: i64, offset: i32) -> String {
    let name = escape(username);
    let link = ember_core::encode(username);
    let own = week.own();
    let alone: i64 = week.days.iter().map(|d| d.1).sum();
    let active = week.days.iter().filter(|d| d.0 > 0).count();
    let max = week.days.iter().map(|d| d.0).max().unwrap_or(0).max(1);
    let mut days = String::new();
    for (i, (secs, _)) in week.days.iter().enumerate() {
        let day = monday + i as i64;
        if day > today {
            break;
        }
        days.push_str(&format!(
            "<tr><td>{} {}</td><td><div class=track><div class=fill style='width:{}%'></div></div></td><td>{}</td></tr>",
            DAY_NAMES[i],
            &date(day)[5..],
            secs * 100 / max,
            hours(*secs),
        ));
    }
    let projects: String = week
        .projects
        .iter()
        .map(|(project, secs)| {
            let label = if project == PRIVATE_NAME {
                escape(project)
            } else {
                format!(
                    "<a href='/u/{link}/{}'>{}</a>",
                    escape(&ember_core::encode(project)),
                    escape(project)
                )
            };
            format!("<tr><td>{label}</td><td>{}</td></tr>", hours(*secs))
        })
        .collect();
    let detail = if own == 0 && alone == 0 {
        format!(
            "<p>Nothing synced for this week.</p>\
             <table class=recap aria-label='Time per day'>{days}</table>\
             <p class=muted>Time shows here after <code>ember sync</code>.</p>"
        )
    } else {
        format!(
            "<p>{active} active {}. The AI ran alone for {} (not counted).</p>\
             <table class=recap aria-label='Time per day'>{days}</table>\
             <h2>Projects</h2><table><tr><th>Project</th><th>Their time</th></tr>{projects}</table>",
            if active == 1 { "day" } else { "days" },
            hours(alone),
        )
    };
    let mut nav = String::new();
    if monday - 7 >= monday_of(today - MAX_AGE_DAYS) {
        nav.push_str(&format!(
            "<a href='/recap/{link}?date={}'>Week before</a>",
            date(monday - 7)
        ));
    }
    if monday + 7 <= today {
        nav.push_str(&format!(
            "<a href='/recap/{link}?date={}'>Week after</a>",
            date(monday + 7)
        ));
    }
    let so_far = if monday + 6 >= today { ", so far" } else { "" };
    format!(
        "<h1>{name}&#39;s week</h1>\
         <p class=muted>{} to {}{so_far} ({})</p>\
         <p class=today>{}</p><p class=muted>of their own work. {}</p>\
         <p class=muted>Logged time comes from their own computer. This total is not the verified time.</p>\
         {detail}<nav class=weeks>{nav}<a href='/u/{link}'>Profile</a></nav>",
        date(monday),
        date(monday + 6),
        api::zone_label(i64::from(offset)),
        hours(own),
        compared(own, before),
    )
}

/// The page's body, or `None` for a suspended account. With no `asked` date it
/// shows last week, or this week when last week is empty.
fn render(
    conn: &Connection,
    username: &str,
    asked: Option<i64>,
    at: i64,
) -> Result<Option<String>, (StatusCode, String)> {
    let user = db::user_id(conn, username)
        .map_err(internal)?
        .ok_or(api::err(StatusCode::NOT_FOUND, "no such user"))?;
    if db::is_suspended(conn, user).map_err(internal)? {
        return Ok(None);
    }
    let offset = db::user_offset(conn, user).map_err(internal)?;
    let today = local_day(at, offset);
    let load = |monday| load(conn, user, monday).map_err(internal);
    let monday = match asked {
        Some(d) if d > today || d < today - MAX_AGE_DAYS => {
            return Err(api::err(
                StatusCode::BAD_REQUEST,
                "date must be today or up to 400 days back",
            ))
        }
        Some(d) => monday_of(d),
        None => {
            let last = monday_of(today) - 7;
            if load(last)?.own() > 0 {
                last
            } else {
                monday_of(today)
            }
        }
    };
    let week = load(monday)?;
    let before = load(monday - 7)?.own();
    Ok(Some(body(username, &week, before, monday, today, offset)))
}

async fn page(
    State(s): State<AppState>,
    Path(username): Path<String>,
    Query(q): Query<RecapQuery>,
) -> ApiResult {
    let username = username.to_lowercase();
    let asked = match &q.date {
        None => None,
        Some(d) => Some(crate::leaderboard::parse_day(d).ok_or(api::err(
            StatusCode::BAD_REQUEST,
            "date must be a real YYYY-MM-DD",
        ))?),
    };
    let body = {
        let conn = db::lock(&s.conn);
        render(&conn, &username, asked, now())?
    };
    Ok(match body {
        Some(body) => Html(format!(
            "{}{CSS}<body>{HEADER}{body}{}",
            brand::head(&format!("{}&#39;s week on Ember", escape(&username))),
            api::SOURCE_FOOTER
        ))
        .into_response(),
        None => api::suspended_html(&username),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-23, a Wednesday. Its week starts on the 21st.
    const TODAY: i64 = 20_810;
    const AT: i64 = TODAY * DAY + 43_200;

    fn conn() -> Connection {
        let conn = db::open(":memory:").unwrap();
        db::create_user(&conn, "luke", "t", 1).unwrap();
        for (project, date, secs) in [
            ("game", "2026-12-15", 3_600),
            ("secret-a", "2026-12-15", 600),
            ("secret-b", "2026-12-16", 600),
            ("game", "2026-12-08", 1_800),
            ("game", "2026-12-22", 7_200),
        ] {
            conn.execute(
                "INSERT INTO days VALUES (1, ?1, ?2, ?3, 0, 60, 1, 0)",
                rusqlite::params![project, date, secs],
            )
            .unwrap();
        }
        for project in ["secret-a", "secret-b"] {
            db::set_private(&conn, 1, project, true).unwrap();
        }
        conn
    }

    #[test]
    fn shows_last_week_and_hides_private_names() {
        let html = render(&conn(), "luke", None, AT).unwrap().unwrap();
        assert!(html.contains("2026-12-14 to 2026-12-20"), "{html}");
        assert!(html.contains("<p class=today>1h 20m</p>"), "{html}");
        assert!(html.contains("50m more than the week before."), "{html}");
        assert!(
            html.contains("<td>Private project</td><td>20m</td>"),
            "{html}"
        );
        assert!(!html.contains("secret"), "{html}");
        assert!(html.contains("Week before") && html.contains("Week after"));
    }

    #[test]
    fn says_the_total_is_logged_and_not_verified() {
        let html = render(&conn(), "luke", None, AT).unwrap().unwrap();
        assert!(
            html.contains(
                "Logged time comes from their own computer. This total is not the verified time."
            ),
            "{html}"
        );
    }

    #[test]
    fn this_week_stops_at_today() {
        let html = render(&conn(), "luke", Some(TODAY), AT).unwrap().unwrap();
        assert!(html.contains(", so far"), "{html}");
        assert!(html.contains("Wed 12-23") && !html.contains("Thu 12-24"));
        assert!(!html.contains("Week after"));
    }

    #[test]
    fn an_empty_last_week_gives_way_to_this_one() {
        let html = render(&conn(), "luke", None, AT + 14 * DAY)
            .unwrap()
            .unwrap();
        assert!(html.contains("2027-01-04 to 2027-01-10"), "{html}");
        assert!(html.contains("Nothing synced for this week."));
    }

    #[test]
    fn refuses_bad_dates_and_hides_suspended_accounts() {
        let conn = conn();
        for d in [TODAY + 1, TODAY - 401] {
            assert_eq!(
                render(&conn, "luke", Some(d), AT).unwrap_err().0,
                StatusCode::BAD_REQUEST
            );
        }
        assert_eq!(
            render(&conn, "nobody", None, AT).unwrap_err().0,
            StatusCode::NOT_FOUND
        );
        db::set_suspended(&conn, 1, Some((AT, "test"))).unwrap();
        assert_eq!(render(&conn, "luke", None, AT).unwrap(), None);
    }
}
