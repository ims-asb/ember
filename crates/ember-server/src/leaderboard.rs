// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Daily and weekly leaderboards.
//!
//! Privacy: nobody is on a board until they join (`PUT /api/leaderboard/me`).
//! A board shows a username, a rank and credited hours. It never shows project
//! names (private or not), prompts, or the AI's time. Suspended accounts are
//! left off.
//!
//! Anti-cheat: a board is only as honest as the daily totals behind it, which
//! the client reports (see the red-team notes). So the board (1) counts a user's
//! day at most [`DAY_CAP_SECS`], (2) leaves out suspended accounts, so an
//! operator can remove a cheater in one command, and (3) says on the page that
//! hours are as synced, not reviewed. Reviewed hours come from receipts.

use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use rusqlite::{params, Connection};
use serde::Deserialize;
use serde_json::json;

use crate::api::{self, bearer, err, escape, hours, internal, now, ApiResult, AppState};
use crate::brand::{self, HEADER};
use crate::db;

/// Created when the database opens (see `db::open`).
pub const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS leaderboard_optin (
        user_id INTEGER PRIMARY KEY REFERENCES users(id),
        since   INTEGER NOT NULL
    );
    -- Holds all a board reads from `days`, so it never visits the table: a
    -- week's board over a full month took 0.3 s without, with every other
    -- request waiting.
    CREATE INDEX IF NOT EXISTS days_board ON days(date, user_id, credited_secs);
    DROP INDEX IF EXISTS days_date;";

/// No one earns more than this from one day on a board (the red-team report
/// recommends 14 hours).
pub const DAY_CAP_SECS: i64 = 14 * 3_600;

const DEFAULT_LIMIT: i64 = 50;
const MAX_LIMIT: i64 = 100;
/// How far back `date=` may reach, in days.
const MAX_AGE_DAYS: i64 = 400;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/leaderboard", get(board_json))
        .route("/api/leaderboard/me", get(my_state).put(set_membership))
        .route("/leaderboard", get(board_html))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Period {
    Day,
    Week,
}

#[derive(Debug, Deserialize)]
struct BoardQuery {
    period: Option<String>,
    /// Any `YYYY-MM-DD` inside the day or week to show. Default: today (UTC).
    date: Option<String>,
    limit: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct JoinBody {
    joined: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Row {
    rank: i64,
    username: String,
    credited_secs: i64,
}

#[derive(Debug, PartialEq, Eq)]
struct Board {
    period: Period,
    from: String,
    to: String,
    /// People on the board with any time (not just the rows returned).
    people: i64,
    rows: Vec<Row>,
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Days since 1970-01-01 for a real `YYYY-MM-DD`, else `None` (2026-02-31 is no day).
pub(crate) fn parse_day(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let num = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let days = days_from_civil(num(0..4)?, num(5..7)?, num(8..10)?);
    (ember_core::utc_date(days * 86_400) == s).then_some(days)
}

/// First and last date (UTC) of the day or the Monday-to-Sunday week that holds `day`.
fn span(period: Period, day: i64) -> (String, String) {
    let (a, b) = match period {
        Period::Day => (day, day),
        // 1970-01-01 was a Thursday, so Monday is day % 7 == 4.
        Period::Week => {
            let monday = day - (day + 3).rem_euclid(7);
            (monday, monday + 6)
        }
    };
    (
        ember_core::utc_date(a * 86_400),
        ember_core::utc_date(b * 86_400),
    )
}

/// The Monday-to-Sunday week that holds `date` (this week when `None`), as
/// its first and last date. Refuses the same dates the site-wide board does.
pub(crate) fn week_of(date: Option<&str>) -> Result<(String, String), (StatusCode, String)> {
    Ok(span(Period::Week, day_asked(date)?))
}

/// `date` as days since 1970, or today. Not the future, not over 400 days back.
fn day_asked(date: Option<&str>) -> Result<i64, (StatusCode, String)> {
    let today = now().div_euclid(86_400);
    let day = match date {
        None => today,
        Some(d) => parse_day(d).ok_or(err(
            StatusCode::BAD_REQUEST,
            "date must be a real YYYY-MM-DD",
        ))?,
    };
    if day > today || day < today - MAX_AGE_DAYS {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "date must be today or up to 400 days back",
        ));
    }
    Ok(day)
}

/// Everyone who joined, ranked by credited time between `from` and `to`
/// (inclusive dates). Equal time shares a rank (1, 2, 2, 4).
fn rank(
    conn: &Connection,
    period: Period,
    from: &str,
    to: &str,
    limit: i64,
) -> rusqlite::Result<Board> {
    let mut stmt = conn.prepare(
        "SELECT u.username, SUM(MIN(d.secs, ?3)) AS total
         FROM (SELECT user_id, date, SUM(credited_secs) AS secs
               FROM days WHERE date BETWEEN ?1 AND ?2 GROUP BY user_id, date) d
         JOIN users u ON u.id = d.user_id
         JOIN leaderboard_optin o ON o.user_id = u.id
         WHERE u.suspended_at IS NULL
         GROUP BY u.id
         HAVING total > 0
         ORDER BY total DESC, u.username ASC",
    )?;
    let all = stmt
        .query_map(params![from, to, DAY_CAP_SECS], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let people = all.len() as i64;
    let mut rows: Vec<Row> = Vec::new();
    for (i, (username, secs)) in all.into_iter().enumerate() {
        if i as i64 >= limit {
            break;
        }
        let rank = match rows.last() {
            Some(prev) if prev.credited_secs == secs => prev.rank,
            _ => i as i64 + 1,
        };
        rows.push(Row {
            rank,
            username,
            credited_secs: secs,
        });
    }
    Ok(Board {
        period,
        from: from.into(),
        to: to.into(),
        people,
        rows,
    })
}

fn build(s: &AppState, q: &BoardQuery) -> Result<Board, (StatusCode, String)> {
    let period = match q.period.as_deref() {
        None | Some("day") => Period::Day,
        Some("week") => Period::Week,
        Some(_) => return Err(err(StatusCode::BAD_REQUEST, "period must be day or week")),
    };
    let day = day_asked(q.date.as_deref())?;
    let limit = q.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let (from, to) = span(period, day);
    let conn = db::lock(&s.conn);
    rank(&conn, period, &from, &to, limit).map_err(internal)
}

impl Period {
    fn name(self) -> &'static str {
        match self {
            Period::Day => "day",
            Period::Week => "week",
        }
    }
}

fn board_value(b: &Board) -> serde_json::Value {
    json!({
        "period": b.period.name(),
        "from": b.from,
        "to": b.to,
        "day_cap_secs": DAY_CAP_SECS,
        "people": b.people,
        "entries": b.rows.iter().map(|r| json!({
            "rank": r.rank,
            "username": r.username,
            "credited_secs": r.credited_secs,
        })).collect::<Vec<_>>(),
    })
}

/// Boards change at most when someone syncs; a minute of caching is plenty.
fn cached(mut res: Response) -> Response {
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=60"),
    );
    res
}

async fn board_json(State(s): State<AppState>, Query(q): Query<BoardQuery>) -> ApiResult {
    let board = build(&s, &q)?;
    Ok(cached(Json(board_value(&board)).into_response()))
}

async fn board_html(State(s): State<AppState>, Query(q): Query<BoardQuery>) -> ApiResult {
    let b = build(&s, &q)?;
    let tab = |p: Period, label: &str| {
        if p == b.period {
            format!("<b>{label}</b>")
        } else {
            format!("<a href='/leaderboard?period={}'>{label}</a>", p.name())
        }
    };
    let when = if b.from == b.to {
        escape(&brand::short_date(&b.from))
    } else {
        format!(
            "{} to {}",
            escape(&brand::short_date(&b.from)),
            escape(&brand::short_date(&b.to))
        )
    };
    let places: Vec<_> = b
        .rows
        .iter()
        .map(|r| brand::Place {
            rank: r.rank,
            username: &r.username,
            shown: hours(r.credited_secs),
            size: r.credited_secs,
        })
        .collect();
    let count = if b.rows.is_empty() {
        "Nobody has time on this board yet.".to_string()
    } else {
        format!("{} on this board.", b.people)
    };
    let body = format!(
        "{}<p class=muted>{count}</p>",
        brand::board("Time", &places)
    );
    let page = format!(
        "{head}{HEADER}<h1>Leaderboard</h1>\
         <p class=tabs>{}{}<span class=muted>{when} (UTC)</span></p>{body}\
         <p class=muted>Only people who joined are listed. Synced time, not reviewed, at most {} hours a day.</p>\
         <h2>Get on it</h2><p>Sign in with <code>{login}</code>, then run <code>ember leaderboard join</code>.</p>{}",
        tab(Period::Day, "Today"),
        tab(Period::Week, "This week"),
        DAY_CAP_SECS / 3_600,
        api::SOURCE_FOOTER,
        head = brand::head("Ember leaderboard"),
        login = login_command(&s.public_url),
    );
    Ok(cached(Html(page).into_response()))
}

/// The sign-in command for this server, escaped. A bare `ember login` doesn't
/// know the address.
fn login_command(public_url: &str) -> String {
    if public_url.is_empty() {
        "ember login --browser".into()
    } else {
        escape(&format!("ember login --server {public_url} --browser"))
    }
}

fn joined(conn: &Connection, user: i64) -> rusqlite::Result<bool> {
    conn.prepare("SELECT 1 FROM leaderboard_optin WHERE user_id = ?1")?
        .exists(params![user])
}

async fn my_state(State(s): State<AppState>, headers: HeaderMap) -> ApiResult {
    let token = bearer(&headers).ok_or(err(StatusCode::UNAUTHORIZED, "missing token"))?;
    let conn = db::lock(&s.conn);
    let (user, _) = db::user_for_token(&conn, token)
        .map_err(internal)?
        .ok_or(err(StatusCode::UNAUTHORIZED, "unknown token"))?;
    let joined = joined(&conn, user).map_err(internal)?;
    Ok(Json(json!({ "joined": joined })).into_response())
}

/// Join (`{"joined": true}`) or leave (`false`) the boards. Needs the token.
async fn set_membership(
    State(s): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<JoinBody>,
) -> ApiResult {
    let token = bearer(&headers).ok_or(err(StatusCode::UNAUTHORIZED, "missing token"))?;
    let conn = db::lock(&s.conn);
    let (user, _) = api::writer(&conn, token)?;
    if body.joined {
        conn.execute(
            "INSERT OR IGNORE INTO leaderboard_optin (user_id, since) VALUES (?1, ?2)",
            params![user, now()],
        )
    } else {
        conn.execute(
            "DELETE FROM leaderboard_optin WHERE user_id = ?1",
            params![user],
        )
    }
    .map_err(internal)?;
    Ok(Json(json!({ "joined": body.joined })).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> Connection {
        db::open(":memory:").unwrap()
    }

    #[test]
    fn a_board_reads_the_index_and_not_the_table() {
        let plan: Vec<String> = conn()
            .prepare(
                "EXPLAIN QUERY PLAN SELECT user_id, date, SUM(credited_secs) FROM days
                 WHERE date BETWEEN '2026-12-01' AND '2026-12-07' GROUP BY user_id, date",
            )
            .unwrap()
            .query_map([], |r| r.get(3))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert!(
            plan.iter()
                .any(|step| step.contains("COVERING INDEX days_board")),
            "{plan:?}"
        );
    }

    fn user(c: &Connection, name: &str, joined: bool) -> i64 {
        c.execute(
            "INSERT INTO users (username, token_hash, created_at) VALUES (?1, ?1, 0)",
            params![name],
        )
        .unwrap();
        let id = c.last_insert_rowid();
        if joined {
            c.execute(
                "INSERT INTO leaderboard_optin (user_id, since) VALUES (?1, 0)",
                params![id],
            )
            .unwrap();
        }
        id
    }

    fn add(c: &Connection, user: i64, project: &str, date: &str, secs: i64) {
        c.execute(
            "INSERT INTO days VALUES (?1, ?2, ?3, ?4, 0, 0, 0, 0)",
            params![user, project, date, secs],
        )
        .unwrap();
    }

    fn names(b: &Board) -> Vec<(i64, &str, i64)> {
        b.rows
            .iter()
            .map(|r| (r.rank, r.username.as_str(), r.credited_secs))
            .collect()
    }

    #[test]
    fn dates_parse_only_when_real() {
        assert_eq!(parse_day("1970-01-01"), Some(0));
        assert!(parse_day("2026-12-04").is_some());
        for bad in [
            "2026-02-31",
            "2026-13-01",
            "nope",
            "2026-1-01",
            "2026-12-04x",
            "",
        ] {
            assert_eq!(parse_day(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_week_runs_monday_to_sunday() {
        // 2026-12-04 is a Friday.
        let (from, to) = span(Period::Week, parse_day("2026-12-04").unwrap());
        assert_eq!((from.as_str(), to.as_str()), ("2026-11-30", "2026-12-06"));
        let (from, to) = span(Period::Week, parse_day("2026-11-30").unwrap());
        assert_eq!((from.as_str(), to.as_str()), ("2026-11-30", "2026-12-06"));
        let (from, to) = span(Period::Week, parse_day("2026-12-06").unwrap());
        assert_eq!((from.as_str(), to.as_str()), ("2026-11-30", "2026-12-06"));
        let (from, to) = span(Period::Day, parse_day("2026-12-04").unwrap());
        assert_eq!(from, to);
    }

    #[test]
    fn only_people_who_joined_are_ranked() {
        let c = conn();
        let a = user(&c, "ann", true);
        let b = user(&c, "bob", false);
        add(&c, a, "p", "2026-12-04", 600);
        add(&c, b, "p", "2026-12-04", 9_000);
        let board = rank(&c, Period::Day, "2026-12-04", "2026-12-04", 50).unwrap();
        assert_eq!(names(&board), vec![(1, "ann", 600)]);
        assert_eq!(board.people, 1);
    }

    #[test]
    fn projects_add_up_ties_share_a_rank_and_the_limit_cuts_rows_not_people() {
        let c = conn();
        let a = user(&c, "ann", true);
        let b = user(&c, "bob", true);
        let z = user(&c, "zed", true);
        let q = user(&c, "quinn", true);
        add(&c, a, "one", "2026-12-04", 600);
        add(&c, a, "two", "2026-12-04", 600);
        add(&c, b, "x", "2026-12-04", 1_200);
        add(&c, z, "x", "2026-12-04", 100);
        add(&c, q, "x", "2026-12-04", 0);
        let board = rank(&c, Period::Day, "2026-12-04", "2026-12-04", 50).unwrap();
        assert_eq!(
            names(&board),
            vec![(1, "ann", 1_200), (1, "bob", 1_200), (3, "zed", 100)]
        );
        let cut = rank(&c, Period::Day, "2026-12-04", "2026-12-04", 1).unwrap();
        assert_eq!(cut.rows.len(), 1);
        assert_eq!(cut.people, 3);
    }

    #[test]
    fn a_day_counts_at_most_the_cap_and_a_week_adds_days() {
        let c = conn();
        let a = user(&c, "ann", true);
        // Two projects, 20 hours on one day: capped. Plus 1 hour another day.
        add(&c, a, "p", "2026-12-01", 10 * 3_600);
        add(&c, a, "q", "2026-12-01", 10 * 3_600);
        add(&c, a, "p", "2026-12-02", 3_600);
        add(&c, a, "p", "2026-11-29", 3_600); // the week before
        let week = rank(&c, Period::Week, "2026-11-30", "2026-12-06", 50).unwrap();
        assert_eq!(names(&week), vec![(1, "ann", DAY_CAP_SECS + 3_600)]);
        let day = rank(&c, Period::Day, "2026-12-01", "2026-12-01", 50).unwrap();
        assert_eq!(names(&day), vec![(1, "ann", DAY_CAP_SECS)]);
    }

    #[test]
    fn suspended_accounts_are_left_off() {
        let c = conn();
        let a = user(&c, "ann", true);
        let b = user(&c, "bob", true);
        add(&c, a, "p", "2026-12-04", 600);
        add(&c, b, "p", "2026-12-04", 900);
        db::set_suspended(&c, b, Some((1, "cheating"))).unwrap();
        let board = rank(&c, Period::Day, "2026-12-04", "2026-12-04", 50).unwrap();
        assert_eq!(names(&board), vec![(1, "ann", 600)]);
    }

    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    async fn call(
        app: &Router,
        method: &str,
        uri: &str,
        token: Option<&str>,
        body: &str,
    ) -> (StatusCode, String) {
        let mut req = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json");
        if let Some(t) = token {
            req = req.header("authorization", format!("Bearer {t}"));
        }
        let res = app
            .clone()
            .oneshot(req.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    #[tokio::test]
    async fn joining_and_reading_boards_over_http() {
        let state = AppState::new(db::open(":memory:").unwrap(), true);
        let app = api::router(state.clone());
        let (code, body) = call(&app, "POST", "/api/signup", None, r#"{"username":"ann"}"#).await;
        assert_eq!(code, StatusCode::CREATED, "{body}");
        let token = serde_json::from_str::<serde_json::Value>(&body).unwrap()["token"]
            .as_str()
            .unwrap()
            .to_string();
        let today = ember_core::utc_date(now());
        {
            let conn = db::lock(&state.conn);
            let id = db::user_id(&conn, "ann").unwrap().unwrap();
            add(&conn, id, "secret-project", &today, 1_800);
        }

        // Not joined: not listed.
        let (code, body) = call(&app, "GET", "/api/leaderboard", None, "").await;
        assert_eq!(code, StatusCode::OK, "{body}");
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["entries"].as_array().unwrap().len(), 0);

        // Joining needs a token.
        let (code, _) = call(
            &app,
            "PUT",
            "/api/leaderboard/me",
            None,
            r#"{"joined":true}"#,
        )
        .await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);
        let (code, _) = call(
            &app,
            "PUT",
            "/api/leaderboard/me",
            Some(&token),
            r#"{"joined":true}"#,
        )
        .await;
        assert_eq!(code, StatusCode::OK);
        let (_, body) = call(&app, "GET", "/api/leaderboard/me", Some(&token), "").await;
        assert!(body.contains("\"joined\":true"), "{body}");

        for uri in [
            "/api/leaderboard?period=day",
            "/api/leaderboard?period=week&limit=5",
        ] {
            let (code, body) = call(&app, "GET", uri, None, "").await;
            assert_eq!(code, StatusCode::OK, "{body}");
            let v: serde_json::Value = serde_json::from_str(&body).unwrap();
            assert_eq!(v["entries"][0]["username"], "ann");
            assert_eq!(v["entries"][0]["rank"], 1);
            assert_eq!(v["entries"][0]["credited_secs"], 1_800);
            // Only a name, a rank and time: no project names.
            assert!(!body.contains("secret-project"), "{body}");
        }
        let (code, page) = call(&app, "GET", "/leaderboard?period=week", None, "").await;
        assert_eq!(code, StatusCode::OK);
        assert!(page.contains("ann") && page.contains("30m") && !page.contains("secret-project"));
        assert!(
            page.contains("<code>ember login --browser</code>"),
            "{page}"
        );

        // Leaving takes you off.
        call(
            &app,
            "PUT",
            "/api/leaderboard/me",
            Some(&token),
            r#"{"joined":false}"#,
        )
        .await;
        let (_, body) = call(&app, "GET", "/api/leaderboard", None, "").await;
        assert!(body.contains("\"entries\":[]"), "{body}");
    }

    #[tokio::test]
    async fn bad_queries_are_refused() {
        let app = api::router(AppState::new(db::open(":memory:").unwrap(), true));
        for uri in [
            "/api/leaderboard?period=month",
            "/api/leaderboard?date=2026-02-31",
            "/api/leaderboard?date=2999-01-01",
            "/api/leaderboard?date=2001-01-01",
        ] {
            let (code, _) = call(&app, "GET", uri, None, "").await;
            assert_eq!(code, StatusCode::BAD_REQUEST, "{uri}");
        }
    }
}

#[cfg(test)]
mod board_tests {
    use super::login_command;
    use crate::brand::{board, Place};

    #[test]
    fn sign_in_command_names_this_server() {
        assert_eq!(
            login_command("https://ember.example"),
            "ember login --server https://ember.example --browser"
        );
        assert_eq!(login_command(""), "ember login --browser");
        assert!(!login_command("https://a<b").contains('<'));
    }

    #[test]
    fn open_places_fill_a_new_board_without_names() {
        let empty = board("Time", &[]);
        assert_eq!(empty.matches("<tr class=open>").count(), 7);
        assert!(empty.contains("Open place") && !empty.contains("/u/"));

        let one = board(
            "Time",
            &[Place {
                rank: 1,
                username: "ann",
                shown: "30m".into(),
                size: 1_800,
            }],
        );
        assert_eq!(one.matches("<tr class=open>").count(), 6);
        assert!(one.contains("href='/u/ann'") && one.contains("width:100%"));
    }
}
