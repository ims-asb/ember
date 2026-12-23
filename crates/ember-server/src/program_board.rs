// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! A weekly board for each program.
//!
//! Privacy: a program's roster is private (see `programs`), so being on it
//! shows nothing. A person appears on a program's board only after joining
//! that program's board (`PUT /api/leaderboard/programs/{slug}`), which is
//! separate from the site-wide boards. The page does not exist until somebody
//! has joined. It shows a username, a rank and the number of days, never
//! hours, crews, teams or project names. Suspended accounts are left off.
//!
//! It ranks days, not hours: a day counts once it has
//! [`live::STREAK_MIN_SECS`] of the person's own time on the project the
//! program counts, so running longer earns nothing.

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::json;

use crate::api::{self, bearer, err, escape, internal, ApiResult, AppState};
use crate::brand::{self, HEADER};
use crate::{db, leaderboard, live};

/// Created when the database opens (see `db::open`).
pub const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS program_board_optin (
        user_id INTEGER NOT NULL REFERENCES users(id),
        program TEXT NOT NULL REFERENCES programs(slug),
        since   INTEGER NOT NULL,
        PRIMARY KEY (user_id, program)
    );";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/leaderboard/programs/{slug}",
            get(board_json).put(set_membership),
        )
        .route("/api/leaderboard/programs/{slug}/me", get(my_state))
        .route("/leaderboard/{slug}", get(board_html))
}

#[derive(Deserialize)]
struct BoardQuery {
    /// Any `YYYY-MM-DD` inside the week to show. Default: this week (UTC).
    date: Option<String>,
}

#[derive(Deserialize)]
struct JoinBody {
    joined: bool,
}

struct Row {
    rank: i64,
    username: String,
    days: i64,
}

struct Board {
    name: String,
    from: String,
    to: String,
    rows: Vec<Row>,
}

/// Is `user` in one of the program's crews?
fn on_roster(conn: &Connection, slug: &str, user: i64) -> rusqlite::Result<bool> {
    conn.prepare(
        "SELECT 1 FROM crew_members m JOIN crews c ON c.id = m.crew_id
         WHERE c.program = ?1 AND m.user_id = ?2",
    )?
    .exists(params![slug, user])
}

/// The program's name, if it has a board: at least one person on its roster
/// has joined. An unknown program and one without a board look the same.
fn board_name(conn: &Connection, slug: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT p.name FROM programs p WHERE p.slug = ?1 AND EXISTS (
             SELECT 1 FROM program_board_optin o
             JOIN crew_members m ON m.user_id = o.user_id
             JOIN crews c ON c.id = m.crew_id AND c.program = o.program
             JOIN users u ON u.id = o.user_id
             WHERE o.program = p.slug AND u.suspended_at IS NULL)",
        params![slug],
        |r| r.get(0),
    )
    .optional()
}

/// Days counted per person between `from` and `to`, most first. Equal numbers
/// share a rank (1, 2, 2, 4).
fn rank(conn: &Connection, slug: &str, from: &str, to: &str) -> rusqlite::Result<Vec<Row>> {
    let mut stmt = conn.prepare(
        "SELECT u.username, COUNT(*) AS n
         FROM (SELECT d.user_id, d.date
               FROM program_board_optin o
               JOIN crew_members m ON m.user_id = o.user_id
               JOIN crews c ON c.id = m.crew_id AND c.program = o.program
               JOIN days d ON d.user_id = m.user_id AND d.project = m.project
               WHERE o.program = ?1 AND d.date BETWEEN ?2 AND ?3
               GROUP BY d.user_id, d.date
               HAVING SUM(d.credited_secs) >= ?4) x
         JOIN users u ON u.id = x.user_id
         WHERE u.suspended_at IS NULL
         GROUP BY u.id
         ORDER BY n DESC, u.username ASC",
    )?;
    let found = stmt
        .query_map(params![slug, from, to, live::STREAK_MIN_SECS], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut rows: Vec<Row> = Vec::new();
    for (i, (username, days)) in found.into_iter().enumerate() {
        let rank = match rows.last() {
            Some(prev) if prev.days == days => prev.rank,
            _ => i as i64 + 1,
        };
        rows.push(Row {
            rank,
            username,
            days,
        });
    }
    Ok(rows)
}

fn build(s: &AppState, slug: &str, q: &BoardQuery) -> Result<Board, (StatusCode, String)> {
    let (from, to) = leaderboard::week_of(q.date.as_deref())?;
    let conn = db::lock(&s.conn);
    let name = board_name(&conn, slug)
        .map_err(internal)?
        .ok_or(err(StatusCode::NOT_FOUND, "no board here"))?;
    let rows = rank(&conn, slug, &from, &to).map_err(internal)?;
    Ok(Board {
        name,
        from,
        to,
        rows,
    })
}

async fn board_json(
    State(s): State<AppState>,
    Path(slug): Path<String>,
    Query(q): Query<BoardQuery>,
) -> ApiResult {
    let b = build(&s, &slug, &q)?;
    Ok(cached(
        Json(json!({
            "program": slug,
            "name": b.name,
            "from": b.from,
            "to": b.to,
            "day_min_secs": live::STREAK_MIN_SECS,
            "entries": b.rows.iter().map(|r| json!({
                "rank": r.rank,
                "username": r.username,
                "days": r.days,
            })).collect::<Vec<_>>(),
        }))
        .into_response(),
    ))
}

async fn board_html(
    State(s): State<AppState>,
    Path(slug): Path<String>,
    Query(q): Query<BoardQuery>,
) -> ApiResult {
    let b = build(&s, &slug, &q)?;
    let mut table = String::new();
    for r in &b.rows {
        table.push_str(&format!(
            "<tr><td>{}</td><td><a href='/u/{u}'>{u}</a></td><td>{}</td></tr>",
            r.rank,
            r.days,
            u = escape(&r.username),
        ));
    }
    let body = if b.rows.is_empty() {
        "<p>Nobody has a day on this board yet.</p>".to_string()
    } else {
        format!("<table class=board><tr><th>#</th><th>Who</th><th>Days</th></tr>{table}</table>")
    };
    let page = format!(
        "{head}{HEADER}<h1>{name} this week</h1><p class=muted>{from} to {to} (UTC)</p>{body}\
         <p class=muted>Only people who joined are listed. A day counts with {min} minutes \
         of your own time on your program project; more time than that doesn't move you up. \
         Days are as synced, not reviewed. Join: <code>ember leaderboard join {slug}</code></p>{}",
        api::SOURCE_FOOTER,
        head = brand::head(&format!("{} on Ember", escape(&b.name))),
        name = escape(&b.name),
        from = escape(&brand::short_date(&b.from)),
        to = escape(&brand::short_date(&b.to)),
        min = live::STREAK_MIN_SECS / 60,
        slug = escape(&slug),
    );
    Ok(cached(Html(page).into_response()))
}

/// Short, so that leaving the board takes effect quickly.
fn cached(mut res: Response) -> Response {
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        "public, max-age=60".parse().expect("valid header"),
    );
    res
}

async fn my_state(
    State(s): State<AppState>,
    Path(slug): Path<String>,
    headers: HeaderMap,
) -> ApiResult {
    let token = bearer(&headers).ok_or(err(StatusCode::UNAUTHORIZED, "missing token"))?;
    let conn = db::lock(&s.conn);
    let (user, _) = db::user_for_token(&conn, token)
        .map_err(internal)?
        .ok_or(err(StatusCode::UNAUTHORIZED, "unknown token"))?;
    let joined = conn
        .prepare("SELECT 1 FROM program_board_optin WHERE user_id = ?1 AND program = ?2")
        .and_then(|mut st| st.exists(params![user, slug]))
        .map_err(internal)?;
    Ok(Json(json!({ "joined": joined })).into_response())
}

/// Join (`{"joined": true}`) or leave one program's board. Needs the token.
/// Joining needs a place on the roster; leaving always works.
async fn set_membership(
    State(s): State<AppState>,
    Path(slug): Path<String>,
    headers: HeaderMap,
    Json(body): Json<JoinBody>,
) -> ApiResult {
    let token = bearer(&headers).ok_or(err(StatusCode::UNAUTHORIZED, "missing token"))?;
    let conn = db::lock(&s.conn);
    let (user, _) = api::writer(&conn, token)?;
    if body.joined {
        if !on_roster(&conn, &slug, user).map_err(internal)? {
            return Err(err(
                StatusCode::FORBIDDEN,
                "you are not on that program's roster",
            ));
        }
        conn.execute(
            "INSERT OR IGNORE INTO program_board_optin (user_id, program, since)
             VALUES (?1, ?2, ?3)",
            params![user, slug, api::now()],
        )
    } else {
        conn.execute(
            "DELETE FROM program_board_optin WHERE user_id = ?1 AND program = ?2",
            params![user, slug],
        )
    }
    .map_err(internal)?;
    Ok(Json(json!({ "joined": body.joined })).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use std::sync::{Arc, Mutex};
    use tower::ServiceExt;

    async fn call(
        app: &Router,
        method: &str,
        uri: &str,
        token: Option<&str>,
        body: serde_json::Value,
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
        let code = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (code, String::from_utf8_lossy(&bytes).into_owned())
    }

    /// ada and bob are in `after`; eve is not. ada has 2 counted days this
    /// week (and a short one, and a side project); bob has 1 very long one.
    async fn setup() -> (Router, Arc<Mutex<Connection>>, [String; 3]) {
        let state = AppState::new(db::open(":memory:").unwrap(), true);
        let conn = state.conn.clone();
        let app = api::router(state);
        let mut tokens = Vec::new();
        for name in ["ada", "bob", "eve"] {
            let (code, text) =
                call(&app, "POST", "/api/signup", None, json!({"username": name})).await;
            assert_eq!(code, StatusCode::CREATED, "{text}");
            let v: serde_json::Value = serde_json::from_str(&text).unwrap();
            tokens.push(v["token"].as_str().unwrap().to_string());
        }
        {
            let c = db::lock(&conn);
            c.execute_batch(
                "INSERT INTO programs VALUES ('after', 'Afterglow', NULL, 0);
                 INSERT INTO crews VALUES (1, 'after', 'Owls', 'Moon', 0);
                 INSERT INTO crew_members VALUES (1, 1, 'arm', 0);
                 INSERT INTO crew_members VALUES (1, 2, 'game', 0);",
            )
            .unwrap();
            let monday = {
                let (from, _) = leaderboard::week_of(None).unwrap();
                from
            };
            let tuesday = next_day(&monday);
            for (user, project, date, secs) in [
                (1, "arm", &monday, 700),
                (1, "arm", &tuesday, 700),
                (1, "other", &tuesday, 9_000),
                (2, "game", &monday, 40_000),
                (2, "game", &tuesday, 60),
                (3, "arm", &monday, 9_000),
            ] {
                c.execute(
                    "INSERT INTO days (user_id, project, date, credited_secs, inferred_secs,
                         agent_alone_secs, prompts, generic_prompts)
                     VALUES (?1, ?2, ?3, ?4, 0, 0, 0, 0)",
                    params![user, project, date, secs],
                )
                .unwrap();
            }
        }
        let t: [String; 3] = tokens.try_into().unwrap();
        (app, conn, t)
    }

    fn next_day(date: &str) -> String {
        let day = leaderboard::parse_day(date).unwrap();
        ember_core::utc_date((day + 1) * 86_400)
    }

    const URI: &str = "/api/leaderboard/programs/after";

    #[tokio::test]
    async fn nothing_shows_until_someone_joins_and_only_joiners_show() {
        let (app, _, [ada, bob, eve]) = setup().await;
        for uri in [URI, "/leaderboard/after", "/leaderboard/nope"] {
            let (code, text) = call(&app, "GET", uri, None, json!(null)).await;
            assert_eq!(code, StatusCode::NOT_FOUND, "{uri}: {text}");
            assert!(
                !text.contains("Afterglow") && !text.contains("ada"),
                "{text}"
            );
        }
        let join = json!({"joined": true});
        let (code, _) = call(&app, "PUT", URI, Some(&eve), join.clone()).await;
        assert_eq!(code, StatusCode::FORBIDDEN, "not on the roster");
        let (code, _) = call(&app, "PUT", URI, None, join.clone()).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);

        let (code, _) = call(&app, "PUT", URI, Some(&ada), join.clone()).await;
        assert_eq!(code, StatusCode::OK);
        let (_, page) = call(&app, "GET", "/leaderboard/after", None, json!(null)).await;
        assert!(page.contains("Afterglow") && page.contains("ada"));
        assert!(!page.contains("bob"), "bob has not joined");
        assert!(!page.contains("Owls") && !page.contains("arm<"));

        // Two days beat one very long one.
        call(&app, "PUT", URI, Some(&bob), join).await;
        let (_, text) = call(&app, "GET", URI, None, json!(null)).await;
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["entries"][0]["username"], "ada");
        assert_eq!(v["entries"][0]["days"], 2);
        assert_eq!(v["entries"][1]["username"], "bob");
        assert_eq!(v["entries"][1]["days"], 1);
        assert!(!text.contains("secs\":7"), "no hours: {text}");
    }

    #[tokio::test]
    async fn leaving_the_board_the_roster_or_being_suspended_takes_you_off() {
        let (app, conn, [ada, bob, _]) = setup().await;
        let join = json!({"joined": true});
        call(&app, "PUT", URI, Some(&ada), join.clone()).await;
        call(&app, "PUT", URI, Some(&bob), join).await;
        let me = format!("{URI}/me");
        let (_, text) = call(&app, "GET", &me, Some(&ada), json!(null)).await;
        assert!(text.contains("true"), "{text}");

        call(&app, "PUT", URI, Some(&ada), json!({"joined": false})).await;
        let (_, text) = call(&app, "GET", URI, None, json!(null)).await;
        assert!(!text.contains("ada") && text.contains("bob"), "{text}");

        db::lock(&conn)
            .execute(
                "UPDATE users SET suspended_at = 1 WHERE username = 'bob'",
                [],
            )
            .unwrap();
        let (code, _) = call(&app, "GET", URI, None, json!(null)).await;
        assert_eq!(code, StatusCode::NOT_FOUND);
        db::lock(&conn)
            .execute_batch(
                "UPDATE users SET suspended_at = NULL;
                 DELETE FROM crew_members WHERE user_id = 2;",
            )
            .unwrap();
        let (code, _) = call(&app, "GET", URI, None, json!(null)).await;
        assert_eq!(code, StatusCode::NOT_FOUND);
    }
}
