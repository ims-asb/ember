// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `/.well-known/trackertracker.json`: three totals for all public accounts
//! together, for the tracker race board.
//!
//! Privacy: only sums. No username, id, project or per-user row. Only accounts
//! that chose to go public (the opt-in asked at `ember login`, the same as
//! `ember leaderboard join`) count. Suspended accounts are left out.
//!
//! Anti-cheat: day totals are the client's word, so each user's day counts at
//! most [`crate::leaderboard::DAY_CAP_SECS`], like the leaderboards. Editor time
//! and hardware hours are never added, and nothing here is approved hours.

use axum::extract::State;
use axum::http::header;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{json, Value};

use crate::api::{internal, now, ApiResult, AppState};
use crate::db;

/// The numbers are worked out at most once in this many seconds.
pub const CACHE_SECS: i64 = 600;

pub fn routes() -> Router<AppState> {
    Router::new().route("/.well-known/trackertracker.json", get(totals))
}

/// Seconds as hours with one decimal.
fn tenths(secs: i64) -> f64 {
    (secs as f64 / 360.0).round() / 10.0
}

async fn totals(State(s): State<AppState>) -> ApiResult {
    let at = now();
    let cached = s.totals.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let body = match cached {
        Some((computed_at, body)) if at - computed_at < CACHE_SECS => body,
        _ => {
            let week_from = ember_core::utc_date(at - 6 * 86_400);
            let (total, week, users) = {
                let conn = db::lock(&s.conn);
                // On an error nothing is cached: zeros would look like real numbers.
                db::public_totals(&conn, &week_from, crate::leaderboard::DAY_CAP_SECS)
                    .map_err(internal)?
            };
            let body: Value = json!({
                "trackertracker": 1,
                "hours_total": tenths(total),
                "hours_week": tenths(week),
                "users": users,
                "updated_at": ember_core::utc_rfc3339(at),
            });
            *s.totals.lock().unwrap_or_else(|e| e.into_inner()) = Some((at, body.clone()));
            body
        }
    };
    Ok((
        [
            (header::CACHE_CONTROL, "public, max-age=600"),
            (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
        ],
        Json(body),
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use http_body_util::BodyExt;
    use rusqlite::{params, Connection};
    use tower::ServiceExt;

    fn setup() -> (AppState, Router) {
        let state = AppState::new(db::open(":memory:").unwrap(), true);
        let app = crate::api::router(state.clone());
        (state, app)
    }

    /// An account that chose to go public.
    fn user(c: &Connection, name: &str) -> i64 {
        let id = private_user(c, name);
        c.execute(
            "INSERT INTO leaderboard_optin (user_id, since) VALUES (?1, 0)",
            params![id],
        )
        .unwrap();
        id
    }

    /// An account that never opted in.
    fn private_user(c: &Connection, name: &str) -> i64 {
        c.execute(
            "INSERT INTO users (username, token_hash, created_at) VALUES (?1, ?1, 0)",
            params![name],
        )
        .unwrap();
        c.last_insert_rowid()
    }

    fn add(c: &Connection, user: i64, project: &str, date: &str, secs: i64) {
        c.execute(
            "INSERT INTO days VALUES (?1, ?2, ?3, ?4, 0, 0, 0, 0)",
            params![user, project, date, secs],
        )
        .unwrap();
    }

    fn date(days_ago: i64) -> String {
        ember_core::utc_date(now() - days_ago * 86_400)
    }

    async fn get(app: &Router) -> (StatusCode, axum::http::HeaderMap, Value) {
        let req = Request::builder()
            .uri("/.well-known/trackertracker.json")
            .body(Body::empty())
            .unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        let (status, headers) = (res.status(), res.headers().clone());
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, headers, serde_json::from_slice(&bytes).unwrap())
    }

    #[tokio::test]
    async fn no_data_gives_zeros_and_exactly_five_keys() {
        let (_, app) = setup();
        let (code, headers, body) = get(&app).await;
        assert_eq!(code, StatusCode::OK);
        assert!(headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("application/json"));
        assert_eq!(headers[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");
        assert_eq!(headers[header::CACHE_CONTROL], "public, max-age=600");
        assert_eq!(body["trackertracker"].as_i64(), Some(1));
        assert_eq!(body["hours_total"].as_f64(), Some(0.0));
        assert_eq!(body["hours_week"].as_f64(), Some(0.0));
        assert_eq!(body["users"].as_i64(), Some(0));
        let mut keys: Vec<&str> = body
            .as_object()
            .unwrap()
            .keys()
            .map(|k| k.as_str())
            .collect();
        keys.sort();
        assert_eq!(
            keys,
            vec![
                "hours_total",
                "hours_week",
                "trackertracker",
                "updated_at",
                "users"
            ]
        );
        assert!(body.get("wp_approved").is_none());
        assert!(body.get("ysws_programs").is_none());
        let updated = body["updated_at"].as_str().unwrap();
        assert!(updated.ends_with('Z'));
        assert_eq!(ember_core::parse_rfc3339(updated), Some(now()));
    }

    #[tokio::test]
    async fn caps_days_leaves_out_suspended_and_other_hours() {
        let (state, app) = setup();
        {
            let c = db::lock(&state.conn);
            let ann = user(&c, "ann");
            let bob = user(&c, "bob");
            let cy = user(&c, "cy");
            let dee = user(&c, "dee");
            // 20 hours in one day over two projects counts as 14.
            add(&c, ann, "a", &date(1), 12 * 3_600);
            add(&c, ann, "b", &date(1), 8 * 3_600);
            // 6 days ago is in the week; 7 days ago is not.
            add(&c, bob, "p", &date(6), 3_600);
            add(&c, bob, "p", &date(7), 1_800);
            // Agent-alone time only: not a user.
            c.execute(
                "INSERT INTO days VALUES (?1, 'p', ?2, 0, 0, 5000, 3, 0)",
                params![cy, date(2)],
            )
            .unwrap();
            // Never opted in: counts nowhere.
            let eve = private_user(&c, "eve");
            add(&c, eve, "p", &date(1), 7 * 3_600);
            // Suspended: counts nowhere.
            add(&c, dee, "p", &date(1), 5 * 3_600);
            crate::users::run(&c, &["suspend".into(), "dee".into()], now()).unwrap();
            // Editor time and hardware hours change nothing.
            c.execute(
                "INSERT INTO editor_days VALUES (?1, 'a', ?2, 9000)",
                params![ann, date(1)],
            )
            .unwrap();
            c.execute(
                "INSERT INTO manual_hours (program, user_id, week, secs, evidence_url, note, reviewer, at)
                 VALUES ('x', ?1, '2026-11-30', 36000, 'https://e', 'n', 'r', 0)",
                params![bob],
            )
            .unwrap();
        }
        let (_, _, body) = get(&app).await;
        assert_eq!(body["hours_total"].as_f64(), Some(15.5), "{body}");
        assert_eq!(body["hours_week"].as_f64(), Some(15.0), "{body}");
        assert_eq!(body["users"].as_i64(), Some(2), "{body}");
        let text = body.to_string();
        for name in ["ann", "bob", "cy", "dee", "eve"] {
            assert!(!text.contains(name), "{name} in {text}");
        }
    }

    #[tokio::test]
    async fn numbers_are_cached_for_ten_minutes() {
        let (state, app) = setup();
        let ann = user(&db::lock(&state.conn), "ann");
        let (_, _, first) = get(&app).await;
        add(&db::lock(&state.conn), ann, "p", &date(0), 4_000);
        let (_, _, again) = get(&app).await;
        assert_eq!(first, again, "same body and updated_at");
        crate::api::CLOCK.with(|c| c.set(c.get() + CACHE_SECS));
        let (_, _, fresh) = get(&app).await;
        assert_eq!(fresh["hours_total"].as_f64(), Some(1.1));
        assert_eq!(fresh["users"].as_i64(), Some(1));
        assert_ne!(fresh["updated_at"], first["updated_at"]);
    }

    #[test]
    fn hours_have_one_decimal() {
        assert_eq!(tenths(0), 0.0);
        assert_eq!(tenths(4_000), 1.1);
        assert_eq!(tenths(3_600 * 14), 14.0);
        assert_eq!(tenths(5_399), 1.5);
        for secs in [1, 59, 361, 12_345, 987_654] {
            let h = tenths(secs);
            assert_eq!((h * 10.0).round() / 10.0, h);
        }
    }
}
