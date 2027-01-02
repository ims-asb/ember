// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! When something goes wrong inside the server: the details go to the server's
//! own log, the visitor gets a plain sentence, and nobody else notices.

use std::panic::AssertUnwindSafe;

use axum::extract::Request;
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use futures_util::FutureExt;

/// What a visitor is told. The reason could name files or tables.
const SORRY: &str = "server error: something broke on the server. Try again in a minute.";

/// Write the reason to the log, and get what to tell the visitor.
pub fn log(reason: impl std::fmt::Display) -> String {
    eprintln!("server error: {reason}");
    SORRY.into()
}

/// A crash while answering one request is that request's problem only: it gets a
/// 500, and every other request goes on. Rust has printed the reason by then.
/// Needs a build that unwinds (the `server` profile, not plain `--release`).
pub async fn contain(req: Request, next: Next) -> Response {
    let path = req.uri().path().to_owned();
    // Nothing of a crashed request is used again, and `db::lock` says why the
    // database is fine.
    match AssertUnwindSafe(next.run(req)).catch_unwind().await {
        Ok(res) => res,
        Err(_) => {
            let sorry = log(format_args!("a request for {path} crashed"));
            (StatusCode::INTERNAL_SERVER_ERROR, sorry).into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::routing::get;
    use axum::Router;
    use std::sync::Mutex;
    use tower::ServiceExt;

    static SHARED: Mutex<u32> = Mutex::new(7);

    async fn crash() -> StatusCode {
        let _held = crate::db::lock(&SHARED);
        panic!("a bug")
    }

    #[tokio::test]
    async fn one_crash_does_not_stop_the_others() {
        let app = Router::new()
            .route("/crash", get(crash))
            .route(
                "/fine",
                get(|| async { crate::db::lock(&SHARED).to_string() }),
            )
            .layer(axum::middleware::from_fn(contain));
        let ask = |uri: &str| {
            let req = Request::builder().uri(uri).body(Body::empty()).unwrap();
            app.clone().oneshot(req)
        };
        let crashed = ask("/crash").await.unwrap();
        assert_eq!(crashed.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let text = axum::body::to_bytes(crashed.into_body(), 1024).await;
        assert_eq!(text.unwrap(), SORRY, "no details");
        assert_eq!(ask("/fine").await.unwrap().status(), StatusCode::OK);
    }

    #[test]
    fn every_way_to_build_the_server_survives_a_crash() {
        let has = |text: &str| text.contains("--profile server --locked -p ember-server");
        assert!(has(include_str!("../../../deploy/nest/setup.sh")));
        assert!(has(include_str!("../../../Dockerfile")));
        assert!(has(include_str!("../../../docs/hosting.md")));
    }
}
