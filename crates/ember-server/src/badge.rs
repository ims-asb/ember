//! README badges: a small SVG a project puts in its README, like a build badge,
//! saying how many hours of the owner's own work Ember has *verified* (backed by
//! receipts the server checked). Only the total shows. It follows the same
//! visibility rules as the profile and project pages, and a suspended account
//! has no badge.

use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;

use crate::api::{escape, hours, AppState};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/badge/{username}", get(user_badge))
        .route("/badge/{username}/{project}", get(project_badge))
}

/// Rough text width in px for 11px Verdana-style type.
fn text_w(s: &str) -> usize {
    s.chars().count() * 7 + 2
}

/// A flat two-part badge: ink label on the left, orange value on the right.
pub fn badge_svg(label: &str, value: &str) -> String {
    let lw = text_w(label) + 14;
    let vw = text_w(value) + 14;
    let w = lw + vw;
    let (l, v) = (escape(label), escape(value));
    format!(
        "<svg xmlns='http://www.w3.org/2000/svg' width='{w}' height='20' role='img' \
         aria-label='{l}: {v}'><title>{l}: {v}</title>\
         <clipPath id='r'><rect width='{w}' height='20' rx='3'/></clipPath>\
         <g clip-path='url(#r)'><rect width='{lw}' height='20' fill='#17171D'/>\
         <rect x='{lw}' width='{vw}' height='20' fill='#FF8C37'/></g>\
         <g font-family='Verdana,Geneva,sans-serif' font-size='11' font-weight='700'>\
         <text x='{lx}' y='14' fill='#FFF6EB' text-anchor='middle'>{l}</text>\
         <text x='{vx}' y='14' fill='#17171D' text-anchor='middle'>{v}</text></g></svg>",
        lx = lw / 2,
        vx = lw + vw / 2,
    )
}

fn svg_response(svg: String) -> Response {
    (
        [
            (header::CONTENT_TYPE, "image/svg+xml; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=300"),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; style-src 'unsafe-inline'; sandbox",
            ),
        ],
        svg,
    )
        .into_response()
}

fn value_of(data: &serde_json::Value) -> Option<String> {
    if data["suspended"] == true {
        return None;
    }
    let secs = data["verified_secs"].as_i64().unwrap_or(0);
    Some(if secs <= 0 {
        "no verified time yet".to_string()
    } else {
        format!("{} verified", hours(secs))
    })
}

async fn user_badge(State(s): State<AppState>, Path(username): Path<String>) -> Response {
    let username = username.trim_end_matches(".svg").to_lowercase();
    let data = {
        let conn = crate::db::lock(&s.conn);
        let user = match crate::db::user_id(&conn, &username) {
            Ok(Some(u)) => u,
            Ok(None) => return (StatusCode::NOT_FOUND, "no such user").into_response(),
            Err(_) => return (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response(),
        };
        match (
            crate::db::is_suspended(&conn, user),
            crate::db::verified_secs(&conn, user),
        ) {
            (Ok(sus), Ok(secs)) => serde_json::json!({"suspended": sus, "verified_secs": secs}),
            _ => return (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response(),
        }
    };
    match value_of(&data) {
        Some(v) => svg_response(badge_svg("ember", &v)),
        None => (StatusCode::NOT_FOUND, "no such user").into_response(),
    }
}

async fn project_badge(
    State(s): State<AppState>,
    Path((username, project)): Path<(String, String)>,
) -> Response {
    let username = username.to_lowercase();
    let project = project.trim_end_matches(".svg").to_string();
    match crate::profile::project_json_for(&s, &username, &project) {
        Ok(data) => match value_of(&data) {
            Some(v) => svg_response(badge_svg("ember", &v)),
            None => (StatusCode::NOT_FOUND, "no such user").into_response(),
        },
        Err((code, msg)) => (code, msg).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn badge_escapes_and_sizes() {
        let svg = badge_svg("ember", "<b>&");
        assert!(svg.contains("&lt;b&gt;&amp;"));
        assert!(!svg.contains("<b>"));
        assert!(svg.starts_with("<svg"));
    }

    #[test]
    fn zero_and_suspended() {
        let zero = serde_json::json!({"verified_secs": 0});
        assert_eq!(value_of(&zero).unwrap(), "no verified time yet");
        let some = serde_json::json!({"verified_secs": 5400});
        assert_eq!(value_of(&some).unwrap(), "1h 30m verified");
        let sus = serde_json::json!({"suspended": true});
        assert!(value_of(&sus).is_none());
    }
}

#[cfg(test)]
mod route_tests {
    use crate::api::{now, AppState};
    use crate::db;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    async fn get(app: &axum::Router, uri: &str) -> (StatusCode, String) {
        let res = app
            .clone()
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let st = res.status();
        let b = res.into_body().collect().await.unwrap().to_bytes();
        (st, String::from_utf8_lossy(&b).into_owned())
    }

    #[tokio::test]
    async fn user_badge_serves_svg_and_unknown_is_404() {
        let conn = db::open(":memory:").unwrap();
        db::create_user(&conn, "luke", "tok", now()).unwrap();
        let app = crate::api::router(AppState::new(conn, true));
        let (st, body) = get(&app, "/badge/luke.svg").await;
        assert_eq!(st, StatusCode::OK);
        assert!(body.contains("ember"), "{body}");
        assert!(body.contains("no verified time yet"));
        let (st, body) = get(&app, "/badge/Luke").await;
        assert_eq!(st, StatusCode::OK);
        assert!(body.contains("ember"));
        assert_eq!(get(&app, "/badge/nobody").await.0, StatusCode::NOT_FOUND);
        assert_eq!(
            get(&app, "/badge/luke/nope.svg").await.0,
            StatusCode::NOT_FOUND
        );
    }
}
