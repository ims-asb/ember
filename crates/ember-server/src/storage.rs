// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Keeping the disk from filling up, and telling a monitor how the server is.
//!
//! - One account can store about 100 MB a day (`PER_ACCOUNT`).
//! - When the disk is nearly full, uploads get 507. Pages, sign-in and account
//!   deletion keep working, and SQLite never meets a full disk.
//! - `GET /version` says which commit is running, when the deploy sets it.
//! - `GET /healthz` says the server can read its database. `GET /healthz/full`
//!   also looks at the disk and the newest backup, for the uptime check.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use axum::extract::{Request, State};
use axum::http::{Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::json;

use crate::api::AppState;
use crate::limit::Rate;

/// Uploads stop when less than this is free (`EMBER_MIN_FREE_MB`).
pub const MIN_FREE: u64 = 500 << 20;

/// What one account can store: 100 MB at once, and 100 MB more each day. A
/// receipt is at most 16 MB.
pub const PER_ACCOUNT: Rate = Rate {
    burst: 100e6,
    per_sec: 100e6 / 86_400.0,
};

/// What one heartbeat counts for: 100,000 a day is far more than anyone types.
pub const HEARTBEAT_COST: usize = 1_000;

/// About what a new row takes, with its indexes and the longest name allowed.
pub const DAY_ROW_COST: usize = 1_000;
pub const BLOCK_COST: usize = 500;
pub const EXTERNAL_ROW_COST: usize = 300;

/// Backups run every 6 hours; older than this, one was missed.
const BACKUP_MAX_AGE: Duration = Duration::from_secs(13 * 3_600);

const HEALTH_TIMEOUT: Duration = Duration::from_secs(5);

/// The folder a database file is in. `None` for a database in memory.
pub fn dir_of(db_path: &str) -> Option<PathBuf> {
    let path = Path::new(db_path);
    if !path.is_file() {
        return None;
    }
    std::path::absolute(path).ok()?.parent().map(Path::to_owned)
}

/// Free bytes on the disk that holds `dir`. `None` where that can't be read.
#[cfg(unix)]
pub fn free_bytes(dir: &Path) -> Option<u64> {
    let s = rustix::fs::statvfs(dir).ok()?;
    Some(s.f_bavail.saturating_mul(s.f_frsize))
}

#[cfg(not(unix))]
pub fn free_bytes(_: &Path) -> Option<u64> {
    None
}

fn disk_low(s: &AppState) -> bool {
    s.data_dir
        .as_deref()
        .and_then(free_bytes)
        .is_some_and(|free| free < s.min_free)
}

/// Requests that add data people can send again later.
fn is_upload(method: &Method, path: &str) -> bool {
    matches!(*method, Method::POST | Method::PUT)
        && (matches!(path, "/api/sync" | "/api/submissions")
            || path.starts_with("/api/external/")
            || path.ends_with("/heartbeats")
            || path.ends_with("/heartbeats.bulk"))
}

pub async fn refuse_when_full(State(s): State<AppState>, req: Request, next: Next) -> Response {
    if is_upload(req.method(), req.uri().path()) && disk_low(&s) {
        return (
            StatusCode::INSUFFICIENT_STORAGE,
            "This server is out of disk space, so it can't take new data right now. \
             Your time is safe on your computer: it syncs once there is room.",
        )
            .into_response();
    }
    next.run(req).await
}

/// Whether the database answers. It waits for the one connection, so it also
/// notices a server that is up but stuck.
async fn database_ok(s: &AppState) -> bool {
    let conn = std::sync::Arc::clone(&s.conn);
    let read = tokio::task::spawn_blocking(move || {
        crate::db::lock(&conn)
            .query_row("SELECT COUNT(*) FROM settings", [], |r| r.get::<_, i64>(0))
            .is_ok()
    });
    matches!(
        tokio::time::timeout(HEALTH_TIMEOUT, read).await,
        Ok(Ok(true))
    )
}

/// "ok", "old" or "none" for `<data folder>/backups`. `None` when there is no
/// such folder: backups are not set up that way here.
fn backups(dir: &Path) -> Option<&'static str> {
    let list = crate::backup::list(&dir.join("backups")).ok()?;
    let newest = list.iter().map(|b| b.modified).max();
    Some(match newest {
        None => "none",
        Some(t) => match SystemTime::now().duration_since(t) {
            Ok(age) if age > BACKUP_MAX_AGE => "old",
            _ => "ok",
        },
    })
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/version", get(version))
        .route("/healthz/full", get(healthz_full))
}

/// The commit this server was built from, as `deploy/nest/setup.sh` noted it.
async fn version() -> String {
    std::env::var("EMBER_COMMIT").unwrap_or_else(|_| "unknown".to_string())
}

async fn healthz(State(s): State<AppState>) -> Response {
    if database_ok(&s).await {
        "ok".into_response()
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, "database not answering").into_response()
    }
}

/// Words only: how big or full the server is isn't for strangers.
async fn healthz_full(State(s): State<AppState>) -> Response {
    let database = database_ok(&s).await;
    let low = disk_low(&s);
    let backups = s.data_dir.as_deref().and_then(backups);
    let good = database && !low && matches!(backups, None | Some("ok"));
    let code = if good {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    let body = json!({
        "ok": good,
        "database": if database { "ok" } else { "not answering" },
        "disk": if low { "low" } else { "ok" },
        "backup": backups.unwrap_or("not set up"),
    });
    (code, Json(body)).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ember-storage-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn state(dir: &Path) -> AppState {
        let path = dir.join("ember.db");
        AppState::new(crate::db::open(path.to_str().unwrap()).unwrap(), true)
    }

    async fn ask(s: &AppState, method: &str, path: &str) -> (StatusCode, String) {
        let req = Request::builder().method(method).uri(path);
        let req = req.header("content-type", "application/json");
        let res = crate::api::router(s.clone())
            .oneshot(req.body(Body::from("{}")).unwrap())
            .await
            .unwrap();
        let code = res.status();
        let body = res.into_body().collect().await.unwrap().to_bytes();
        (code, String::from_utf8_lossy(&body).into())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_full_disk_stops_uploads_and_nothing_else() {
        let s = state(&tmp("full"));
        assert_eq!(
            ask(&s, "POST", "/api/sync").await.0,
            StatusCode::UNPROCESSABLE_ENTITY,
            "with room, the request reaches the route"
        );
        let s = s.with_min_free(u64::MAX);
        for path in [
            "/api/sync",
            "/api/submissions",
            "/api/v1/users/current/heartbeats",
            "/api/hackatime/v1/users/current/heartbeats.bulk",
        ] {
            let (code, text) = ask(&s, "POST", path).await;
            assert_eq!(code, StatusCode::INSUFFICIENT_STORAGE, "{path}");
            assert!(text.contains("safe on your computer"), "{text}");
        }
        assert_eq!(ask(&s, "GET", "/").await.0, StatusCode::OK);
        assert_eq!(ask(&s, "GET", "/healthz").await.0, StatusCode::OK);
        // Deleting an account must stay possible: 401, not 507.
        assert_eq!(
            ask(&s, "DELETE", "/api/external/hackatime").await.0,
            StatusCode::UNAUTHORIZED
        );
        let (code, text) = ask(&s, "GET", "/healthz/full").await;
        assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE);
        assert!(text.contains(r#""disk":"low""#), "{text}");
    }

    #[tokio::test]
    async fn the_full_check_notices_missing_and_old_backups() {
        let dir = tmp("backups");
        let s = state(&dir);
        let (code, text) = ask(&s, "GET", "/healthz/full").await;
        assert_eq!(code, StatusCode::OK, "{text}");
        assert!(text.contains("not set up"), "{text}");

        let folder = dir.join("backups");
        std::fs::create_dir(&folder).unwrap();
        let (code, text) = ask(&s, "GET", "/healthz/full").await;
        assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE);
        assert!(text.contains(r#""backup":"none""#), "{text}");

        let file = std::fs::File::create(folder.join("ember-x.db")).unwrap();
        assert_eq!(ask(&s, "GET", "/healthz/full").await.0, StatusCode::OK);
        file.set_modified(SystemTime::now() - Duration::from_secs(14 * 3_600))
            .unwrap();
        let (code, text) = ask(&s, "GET", "/healthz/full").await;
        assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE);
        assert!(text.contains(r#""backup":"old""#), "{text}");
    }

    #[tokio::test]
    async fn a_stuck_database_is_not_healthy() {
        let s = state(&tmp("stuck"));
        let conn = std::sync::Arc::clone(&s.conn);
        let (locked, wait) = std::sync::mpsc::channel();
        let (release, hold) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            let _guard = crate::db::lock(&conn);
            locked.send(()).unwrap();
            let _ = hold.recv();
        });
        wait.recv().unwrap();
        let (code, _) = ask(&s, "GET", "/healthz").await;
        release.send(()).unwrap();
        assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE);
    }
}
