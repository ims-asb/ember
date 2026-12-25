// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Timelapse links: `ember kindle share` sends one video here, and whoever has
//! the link can watch it until it expires or its owner deletes it.
//!
//! A screen recording can show anything, so:
//!
//! - It is off until whoever runs the server gives it disk space
//!   (`EMBER_TIMELAPSE_MB`). Switching it off again kills every link at once.
//! - A link has 256 random bits, and only its hash is stored. An expired,
//!   deleted, hidden or made-up link all get the same answer.
//! - Videos are files in `timelapses/` beside the database, never in it, so
//!   they are never in Ember's backups, and deleting one really removes it.
//! - A link is dead the second it expires. The file goes within ten minutes,
//!   whether or not anybody visits (see [`start`]).
//! - Only a silent H.264 video gets in (see `mp4.rs`), and it is served with
//!   headers that stop a browser treating it as anything else.

use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use axum::body::{Body, Bytes};
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{delete, get};
use axum::{Json, Router};
use futures_util::StreamExt;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::sync::Semaphore;

use crate::api::{bearer, err, escape, internal, random_hex, writer, ApiResult, AppState};
use crate::limit::Rate;
use crate::{brand, db, mp4, storage};

/// The biggest video. `ember kindle share` makes them small enough: eight hours
/// of pictures, one every 10 seconds, is two minutes of video.
pub const MAX_BYTES: u64 = 50 << 20;
/// Links one account can have at a time, so 250 MB at most.
pub const MAX_LINKS: usize = 5;
/// How long a link lives unless its owner picks another number of days.
pub const DEFAULT_DAYS: i64 = 14;
pub const MAX_DAYS: i64 = 30;
/// Uploads one account can start: 20 at once, and 20 more each day.
const UPLOADS: Rate = Rate {
    burst: 20.0,
    per_sec: 20.0 / 86_400.0,
};
/// An upload that sends nothing for this long is dropped.
const UPLOAD_SILENCE: Duration = Duration::from_secs(30);
/// And one that isn't done after this long.
const UPLOAD_TIME: Duration = Duration::from_secs(15 * 60);
/// Videos being sent out at once, over the whole server.
const MAX_VIEWERS: usize = 64;
/// A viewer that takes nothing for this long is let go.
const VIEW_SILENCE: Duration = Duration::from_secs(60);
/// How often expired videos are removed.
const SWEEP_EVERY: Duration = Duration::from_secs(10 * 60);
const PIECE: usize = 64 << 10;

pub fn init(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS timelapses (
             id         TEXT PRIMARY KEY,
             link_hash  TEXT NOT NULL UNIQUE,
             user_id    INTEGER NOT NULL REFERENCES users(id),
             bytes      INTEGER NOT NULL,
             secs       INTEGER NOT NULL,
             width      INTEGER NOT NULL,
             height     INTEGER NOT NULL,
             sha256     TEXT NOT NULL,
             created_at INTEGER NOT NULL,
             expires_at INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS timelapses_user ON timelapses(user_id);",
    )
}

/// What the server keeps in memory about timelapses.
pub struct Store {
    /// Where the videos are. `None` when the database is in memory.
    dir: Option<PathBuf>,
    /// Disk all videos may take together. 0: the feature is off.
    room: u64,
    /// Uploads under way: whose, and how big they said they are.
    arriving: Mutex<HashMap<i64, u64>>,
    uploads: crate::limit::Limiter,
    viewers: Arc<Semaphore>,
}

impl Store {
    pub fn new(data_dir: Option<&Path>, room: u64) -> Store {
        Store {
            dir: data_dir.map(folder),
            room,
            arriving: Mutex::default(),
            uploads: crate::limit::Limiter::default(),
            viewers: Arc::new(Semaphore::new(MAX_VIEWERS)),
        }
    }

    /// The videos' folder, when links are on.
    fn on(&self) -> Option<&Path> {
        self.dir.as_deref().filter(|_| self.room > 0)
    }
}

fn folder(data_dir: &Path) -> PathBuf {
    data_dir.join("timelapses")
}

fn file_of(dir: &Path, link_hash: &str) -> PathBuf {
    dir.join(format!("{link_hash}.mp4"))
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/timelapses", get(mine).post(upload))
        .route("/api/timelapses/{id}", delete(remove))
        .route("/t/{link}", get(page))
        .route("/t/{link}/video", get(video))
}

// ---- the owner's side -----------------------------------------------------

/// The account behind the token. Unlike `writer`, a suspended account passes:
/// it can still see and delete what it shared.
fn owner(conn: &Connection, headers: &HeaderMap) -> Result<(i64, String), (StatusCode, String)> {
    let token = bearer(headers).ok_or(err(StatusCode::UNAUTHORIZED, "missing token"))?;
    db::user_for_token(conn, token)
        .map_err(internal)?
        .ok_or(err(StatusCode::UNAUTHORIZED, "unknown token"))
}

/// The limits, and the account's own links. Links themselves can't be shown
/// again: the server only knows their hashes.
async fn mine(State(s): State<AppState>, headers: HeaderMap) -> ApiResult {
    let conn = db::lock(&s.conn);
    let (user, username) = owner(&conn, &headers)?;
    let mut stmt = conn
        .prepare(
            "SELECT id, bytes, secs, sha256, created_at, expires_at FROM timelapses
             WHERE user_id = ?1 AND expires_at > ?2 ORDER BY created_at, id",
        )
        .map_err(internal)?;
    let links = stmt
        .query_map(params![user, crate::api::now()], |r| {
            Ok(json!({
                "id": r.get::<_, String>(0)?,
                "bytes": r.get::<_, i64>(1)?,
                "secs": r.get::<_, i64>(2)?,
                "sha256": r.get::<_, String>(3)?,
                "created_at": r.get::<_, i64>(4)?,
                "expires_at": r.get::<_, i64>(5)?,
            }))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
        .map_err(internal)?;
    Ok(Json(json!({
        "enabled": s.timelapses.on().is_some(),
        "username": username,
        "max_bytes": MAX_BYTES,
        "max_links": MAX_LINKS,
        "default_days": DEFAULT_DAYS,
        "max_days": MAX_DAYS,
        "links": links,
    }))
    .into_response())
}

#[derive(Deserialize)]
struct UploadQuery {
    days: Option<i64>,
    /// SHA-256 of the whole file, so half an upload can't pass for all of it.
    sha256: String,
}

fn is_hash(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Space set aside for one upload, and its half-written file. Both are given
/// back when this goes, also when the sender hangs up in the middle.
struct Arriving {
    store: Arc<Store>,
    user: i64,
    part: PathBuf,
}

impl Drop for Arriving {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.part);
        db::lock(&self.store.arriving).remove(&self.user);
    }
}

fn mb(bytes: u64) -> u64 {
    bytes >> 20
}

/// Set space aside, or say why not.
fn reserve(
    s: &AppState,
    conn: &Connection,
    dir: &Path,
    user: i64,
    size: u64,
    part: PathBuf,
) -> Result<Arriving, (StatusCode, String)> {
    let live: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM timelapses WHERE user_id = ?1 AND expires_at > ?2",
            params![user, crate::api::now()],
            |r| r.get(0),
        )
        .map_err(internal)?;
    if live as usize >= MAX_LINKS {
        return Err(err(
            StatusCode::CONFLICT,
            format!("you already have {MAX_LINKS} timelapse links; delete one first"),
        ));
    }
    // Expired rows count too: their files may still be on the disk.
    let kept: i64 = conn
        .query_row("SELECT COALESCE(SUM(bytes), 0) FROM timelapses", [], |r| {
            r.get(0)
        })
        .map_err(internal)?;
    let mut arriving = db::lock(&s.timelapses.arriving);
    if arriving.contains_key(&user) {
        return Err(err(
            StatusCode::CONFLICT,
            "another timelapse of yours is still uploading; wait for it to finish",
        ));
    }
    let coming: u64 = arriving.values().sum::<u64>() + size;
    let full = kept as u64 + coming > s.timelapses.room
        || storage::free_bytes(dir).is_some_and(|free| free < s.min_free.saturating_add(coming));
    if full {
        return Err(err(
            StatusCode::INSUFFICIENT_STORAGE,
            "this server has no room for another timelapse right now; try again in a few days",
        ));
    }
    arriving.insert(user, size);
    Ok(Arriving {
        store: Arc::clone(&s.timelapses),
        user,
        part,
    })
}

/// A folder only the server's own user can open.
fn make_private_dir(dir: &Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(dir)
}

fn create_private(path: &Path) -> std::io::Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.read(true).write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(path)
}

const OFF: &str = "timelapse links are turned off on this server";
const CUT_OFF: &str = "the upload was cut off, so nothing was kept; try again";

/// Take one video. Nothing of it stays unless all of it arrives and passes.
async fn upload(
    State(s): State<AppState>,
    Query(q): Query<UploadQuery>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult {
    let token = bearer(&headers).ok_or(err(StatusCode::UNAUTHORIZED, "missing token"))?;
    let days = q.days.unwrap_or(DEFAULT_DAYS);
    let text = |name| headers.get(name).and_then(|v| v.to_str().ok());
    let size = text(header::CONTENT_LENGTH).and_then(|v| v.parse::<u64>().ok());
    // One random name for the link, its hash, and the file.
    let link = random_hex(32)?;
    let hash = db::hash_token(&link);
    let (dir, size, arriving) = {
        let conn = db::lock(&s.conn);
        let (user, _) = writer(&conn, token)?;
        let dir = s.timelapses.on().ok_or(err(StatusCode::FORBIDDEN, OFF))?;
        if !(1..=MAX_DAYS).contains(&days) {
            return Err(err(
                StatusCode::BAD_REQUEST,
                format!("days must be from 1 to {MAX_DAYS}"),
            ));
        }
        if !is_hash(&q.sha256) {
            return Err(err(
                StatusCode::BAD_REQUEST,
                "sha256 must be the file's SHA-256 in lowercase hex",
            ));
        }
        if text(header::CONTENT_TYPE) != Some("video/mp4") {
            return Err(err(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "send the video as video/mp4",
            ));
        }
        let size = size.ok_or(err(
            StatusCode::LENGTH_REQUIRED,
            "say how big the video is (Content-Length)",
        ))?;
        if size > MAX_BYTES {
            return Err(err(
                StatusCode::PAYLOAD_TOO_LARGE,
                format!("the video is too big: {} MB at most", mb(MAX_BYTES)),
            ));
        }
        let at = crate::api::now() as f64;
        if !s.timelapses.uploads.allow(&user.to_string(), UPLOADS, at) {
            return Err(err(
                StatusCode::TOO_MANY_REQUESTS,
                "too many timelapses for one day; try again tomorrow",
            ));
        }
        make_private_dir(dir).map_err(internal)?;
        let part = dir.join(format!("{hash}.part"));
        let arriving = reserve(&s, &conn, dir, user, size, part)?;
        (dir.to_owned(), size, arriving)
    };

    let file = create_private(&arriving.part).map_err(internal)?;
    let file = receive(file, body, size, &q.sha256).await?;
    let checked = tokio::task::spawn_blocking(move || mp4::check(&mut { file }, size));
    let video = checked
        .await
        .map_err(internal)?
        .map_err(|why| err(StatusCode::UNPROCESSABLE_ENTITY, why))?;

    // From here to the end nothing waits, so nothing can stop it half way.
    let conn = db::lock(&s.conn);
    // The account may be gone, suspended or signed out since the upload began.
    let (user, _) = writer(&conn, token)?;
    let id = random_hex(4)?;
    let at = crate::api::now();
    let expires_at = at + days * 86_400;
    let path = file_of(&dir, &hash);
    std::fs::rename(&arriving.part, &path).map_err(internal)?;
    let saved = conn.execute(
        "INSERT INTO timelapses
         (id, link_hash, user_id, bytes, secs, width, height, sha256, created_at, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            id,
            hash,
            user,
            size as i64,
            video.secs,
            video.width,
            video.height,
            q.sha256,
            at,
            expires_at
        ],
    );
    if let Err(e) = saved {
        let _ = std::fs::remove_file(&path);
        return Err(internal(e));
    }
    Ok((
        StatusCode::CREATED,
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({ "id": id, "url": format!("/t/{link}"), "expires_at": expires_at })),
    )
        .into_response())
}

/// Write the body to `file`: exactly `size` bytes with this SHA-256.
async fn receive(
    file: std::fs::File,
    body: Body,
    size: u64,
    sha256: &str,
) -> Result<std::fs::File, (StatusCode, String)> {
    let cut = || err(StatusCode::BAD_REQUEST, CUT_OFF);
    let mut file = tokio::fs::File::from_std(file);
    let mut hasher = Sha256::new();
    let mut got = 0u64;
    let mut body = body.into_data_stream();
    let all = async {
        loop {
            let next = tokio::time::timeout(UPLOAD_SILENCE, body.next())
                .await
                .map_err(|_| err(StatusCode::REQUEST_TIMEOUT, CUT_OFF))?;
            let Some(piece) = next else { break };
            let piece = piece.map_err(|_| cut())?;
            got += piece.len() as u64;
            if got > size {
                return Err(cut());
            }
            hasher.update(&piece);
            file.write_all(&piece).await.map_err(internal)?;
        }
        // Waits for the last write, and for the disk to have it.
        file.sync_all().await.map_err(internal)
    };
    tokio::time::timeout(UPLOAD_TIME, all)
        .await
        .map_err(|_| err(StatusCode::REQUEST_TIMEOUT, CUT_OFF))??;
    let sum: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if got != size || sum != sha256 {
        return Err(cut());
    }
    Ok(file.into_std().await)
}

/// Delete one of your own, by its id or by the link itself.
async fn remove(
    State(s): State<AppState>,
    UrlPath(which): UrlPath<String>,
    headers: HeaderMap,
) -> ApiResult {
    let conn = db::lock(&s.conn);
    let (user, _) = owner(&conn, &headers)?;
    let hash: Option<String> = conn
        .query_row(
            "SELECT link_hash FROM timelapses
             WHERE user_id = ?1 AND (id = ?2 OR link_hash = ?3)",
            params![user, which, db::hash_token(&which)],
            |r| r.get(0),
        )
        .optional()
        .map_err(internal)?;
    let hash = hash.ok_or(err(
        StatusCode::NOT_FOUND,
        "you have no timelapse link like that",
    ))?;
    erase(&conn, s.timelapses.dir.as_deref(), &hash)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "deleted": true })).into_response())
}

/// Forget a video and remove its file. The link dies first, so whatever goes
/// wrong with the disk, nobody can watch it any more.
fn erase(conn: &Connection, dir: Option<&Path>, link_hash: &str) -> Result<(), String> {
    conn.execute(
        "DELETE FROM timelapses WHERE link_hash = ?1",
        params![link_hash],
    )
    .map_err(|e| format!("server error: {e}"))?;
    let Some(dir) = dir else { return Ok(()) };
    match std::fs::remove_file(file_of(dir, link_hash)) {
        Err(e) if e.kind() != ErrorKind::NotFound => {
            eprintln!("could not delete a timelapse file, will try again: {e}");
            Err(
                "the link is dead, but the server could not delete the file yet; \
                 it keeps trying"
                    .into(),
            )
        }
        _ => Ok(()),
    }
}

/// Everything one account shared, for when the account goes. Call before the
/// rows are deleted, then hand the result to [`remove_files`].
pub fn files_of(conn: &Connection, user: i64) -> rusqlite::Result<Vec<String>> {
    conn.prepare("SELECT link_hash FROM timelapses WHERE user_id = ?1")?
        .query_map([user], |r| r.get(0))?
        .collect()
}

pub fn remove_files(s: &AppState, hashes: &[String]) {
    let Some(dir) = s.timelapses.dir.as_deref() else {
        return;
    };
    for hash in hashes {
        if let Err(e) = std::fs::remove_file(file_of(dir, hash)) {
            if e.kind() != ErrorKind::NotFound {
                eprintln!("could not delete a timelapse file, will try again: {e}");
            }
        }
    }
}

// ---- tidying --------------------------------------------------------------

/// Remove what is past its time, on a clock of its own. This runs even when
/// links are off, so switching the feature off strands no videos.
pub fn start(s: AppState) {
    let Some(dir) = s.timelapses.dir.clone() else {
        return;
    };
    tokio::spawn(async move {
        // Nothing is uploading yet, so every half-written file is a leftover.
        let mut parts_older_than = Duration::ZERO;
        loop {
            let (state, dir) = (s.clone(), dir.clone());
            let ran = tokio::task::spawn_blocking(move || {
                let conn = db::lock(&state.conn);
                sweep(&conn, &dir, crate::api::now(), parts_older_than)
            });
            match ran.await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => eprintln!("could not tidy the timelapses: {e}"),
                Err(e) => eprintln!("tidying the timelapses failed: {e}"),
            }
            parts_older_than = UPLOAD_TIME * 2;
            tokio::time::sleep(SWEEP_EVERY).await;
        }
    });
}

/// Delete expired videos, files no row knows (a delete that failed, a restored
/// backup, a crash) and rows whose file is gone. Holding the database keeps an
/// upload from finishing in the middle of this.
fn sweep(
    conn: &Connection,
    dir: &Path,
    now: i64,
    parts_older_than: Duration,
) -> Result<(), String> {
    let sql = |e: rusqlite::Error| e.to_string();
    conn.execute(
        "DELETE FROM timelapses WHERE expires_at <= ?1",
        params![now],
    )
    .map_err(sql)?;
    let live: HashSet<String> = conn
        .prepare("SELECT link_hash FROM timelapses")
        .and_then(|mut q| q.query_map([], |r| r.get(0))?.collect())
        .map_err(sql)?;
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound && live.is_empty() => return Ok(()),
        Err(e) => return Err(e.to_string()),
    };
    let mut problem = None;
    let mut found = HashSet::new();
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let old = match name.rsplit_once('.') {
            // Only names this file made: anything else in the folder isn't ours.
            Some((hash, "mp4")) if is_hash(hash) => {
                found.insert(hash.to_string());
                !live.contains(hash)
            }
            Some((hash, "part")) if is_hash(hash) => entry
                .metadata()
                .and_then(|m| m.modified())
                .map(|t| {
                    SystemTime::now().duration_since(t).unwrap_or_default() >= parts_older_than
                })
                .unwrap_or(false),
            _ => false,
        };
        if old {
            if let Err(e) = std::fs::remove_file(entry.path()) {
                problem = Some(e.to_string());
            }
        }
    }
    for hash in live.difference(&found) {
        conn.execute("DELETE FROM timelapses WHERE link_hash = ?1", [hash])
            .map_err(sql)?;
    }
    problem.map_or(Ok(()), Err)
}

// ---- the viewer's side ----------------------------------------------------

struct Shown {
    hash: String,
    username: String,
    bytes: u64,
    secs: i64,
    size: (i64, i64),
    created_at: i64,
    expires_at: i64,
}

/// Look a link up. One answer for every link that doesn't open, so nobody
/// learns whether it ever did.
fn find(s: &AppState, link: &str) -> Result<Shown, (StatusCode, String)> {
    let gone = || {
        err(
            StatusCode::NOT_FOUND,
            "This link doesn't open a timelapse. It may have expired or been deleted.",
        )
    };
    if s.timelapses.on().is_none() || !is_hash(link) {
        return Err(gone());
    }
    let hash = db::hash_token(link);
    db::lock(&s.conn)
        .query_row(
            "SELECT u.username, t.bytes, t.secs, t.width, t.height, t.created_at, t.expires_at
             FROM timelapses t JOIN users u ON u.id = t.user_id
             WHERE t.link_hash = ?1 AND t.expires_at > ?2 AND u.suspended_at IS NULL",
            params![hash, crate::api::now()],
            |r| {
                Ok(Shown {
                    hash: hash.clone(),
                    username: r.get(0)?,
                    bytes: r.get::<_, i64>(1)? as u64,
                    secs: r.get(2)?,
                    size: (r.get(3)?, r.get(4)?),
                    created_at: r.get(5)?,
                    expires_at: r.get(6)?,
                })
            },
        )
        .optional()
        .map_err(internal)?
        .ok_or_else(gone)
}

/// Not for search engines, not for caches, and not in another site's referrer.
fn keep_private(headers: &mut HeaderMap) {
    let mut set = |name, value| {
        headers.insert(name, HeaderValue::from_static(value));
    };
    set(
        header::HeaderName::from_static("x-robots-tag"),
        "noindex, nofollow, noarchive, nosnippet, noimageindex",
    );
    set(header::CACHE_CONTROL, "private, no-store");
    set(header::REFERRER_POLICY, "no-referrer");
}

fn length(secs: i64) -> String {
    if secs >= 60 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}

async fn page(State(s): State<AppState>, UrlPath(link): UrlPath<String>) -> Response {
    let mut res = match find(&s, &link) {
        Ok(t) => {
            let name = escape(&t.username);
            Html(format!(
                "{head}<meta name=robots content='noindex,nofollow'>\
                 <style>video{{display:block;width:100%;height:auto;background:#000;border-radius:6px;margin:1rem 0}}</style>\
                 {header}<h1>Timelapse by {name}</h1>\
                 <p>A sped-up recording of {name}'s screen, shared with the people who have this link. \
                 Please don't pass it on.</p>\
                 <video controls playsinline preload=metadata width={w} height={h} src='/t/{link}/video'></video>\
                 <dl><dt>Length</dt><dd>{length}</dd><dt>Shared on</dt><dd>{from}</dd>\
                 <dt>Deleted on</dt><dd>{to}</dd></dl>\
                 <p class=muted>{name} can delete it sooner. Ember checked that this is a video, not what it shows.</p>\
                 {footer}",
                head = brand::head(&format!("Timelapse by {name}")),
                header = brand::HEADER,
                w = t.size.0,
                h = t.size.1,
                length = length(t.secs),
                from = ember_core::utc_minute(t.created_at),
                to = ember_core::utc_minute(t.expires_at),
                footer = crate::api::SOURCE_FOOTER,
            ))
            .into_response()
        }
        Err(e) => e.into_response(),
    };
    keep_private(res.headers_mut());
    res
}

/// The bytes a `Range` header asks for, first and last. `None`: send it all.
/// `Err`: there are no such bytes.
fn range(header: Option<&str>, size: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some(spec) = header.and_then(|h| h.strip_prefix("bytes=")) else {
        return Ok(None);
    };
    // More than one range, or one that makes no sense, may be ignored.
    let Some((from, to)) = spec.split_once('-') else {
        return Ok(None);
    };
    let number = |s: &str| s.trim().parse::<u64>();
    let (first, last) = match (number(from), number(to)) {
        (Ok(first), Ok(last)) if first > last => return Ok(None),
        (Ok(first), Ok(last)) => (first, last.min(size.saturating_sub(1))),
        (Ok(first), Err(_)) if to.trim().is_empty() => (first, size.saturating_sub(1)),
        (Err(_), Ok(0)) if from.trim().is_empty() => return Err(()),
        (Err(_), Ok(n)) if from.trim().is_empty() => {
            (size.saturating_sub(n), size.saturating_sub(1))
        }
        _ => return Ok(None),
    };
    if first >= size {
        return Err(());
    }
    Ok(Some((first, last)))
}

async fn video(
    State(s): State<AppState>,
    UrlPath(link): UrlPath<String>,
    headers: HeaderMap,
) -> Response {
    let mut res = match send_video(&s, &link, &headers).await {
        Ok(r) => r,
        Err(e) => e.into_response(),
    };
    keep_private(res.headers_mut());
    let mut set = |name, value| {
        res.headers_mut()
            .insert(name, HeaderValue::from_static(value));
    };
    // `nosniff` comes with every response. If something opens this address as a
    // page anyway, it gets no scripts, no origin and nothing to load.
    set(
        header::CONTENT_SECURITY_POLICY,
        "default-src 'none'; sandbox; frame-ancestors 'none'",
    );
    set(
        header::HeaderName::from_static("cross-origin-resource-policy"),
        "same-origin",
    );
    set(header::X_FRAME_OPTIONS, "DENY");
    res
}

async fn send_video(s: &AppState, link: &str, headers: &HeaderMap) -> ApiResult {
    let t = find(s, link)?;
    let asked = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    let Ok(part) = range(asked, t.bytes) else {
        return Ok((
            StatusCode::RANGE_NOT_SATISFIABLE,
            [(header::CONTENT_RANGE, format!("bytes */{}", t.bytes))],
        )
            .into_response());
    };
    let (first, last) = part.unwrap_or((0, t.bytes - 1));
    let permit = Arc::clone(&s.timelapses.viewers)
        .try_acquire_owned()
        .map_err(|_| {
            err(
                StatusCode::SERVICE_UNAVAILABLE,
                "too many people are watching timelapses; try again in a minute",
            )
        })?;
    let dir = s.timelapses.on().ok_or(err(StatusCode::NOT_FOUND, OFF))?;
    let path = file_of(dir, &t.hash);
    let mut file = tokio::fs::File::open(&path).await.map_err(internal)?;
    file.seek(std::io::SeekFrom::Start(first))
        .await
        .map_err(internal)?;

    // The file is read by a task of its own, so a viewer that stops taking
    // bytes holds a place for a minute and not for ever.
    let (out, pieces) = tokio::sync::mpsc::channel::<std::io::Result<Bytes>>(2);
    tokio::spawn(async move {
        let _permit = permit;
        let mut left = last - first + 1;
        while left > 0 {
            // Deleting stops people who are watching, too. Without this, the
            // system would keep the bytes until they had them all.
            let gone = tokio::fs::metadata(&path).await.is_err();
            let mut buf = vec![0u8; PIECE.min(left as usize)];
            let piece = if gone {
                Err(ErrorKind::NotFound.into())
            } else {
                file.read_exact(&mut buf).await.map(|_| Bytes::from(buf))
            };
            let failed = piece.is_err();
            left -= piece.as_ref().map_or(0, |p| p.len() as u64);
            let sent = tokio::time::timeout(VIEW_SILENCE, out.send(piece)).await;
            if failed || !matches!(sent, Ok(Ok(()))) {
                return;
            }
        }
    });
    let body = Body::from_stream(futures_util::stream::unfold(pieces, |mut p| async {
        p.recv().await.map(|piece| (piece, p))
    }));
    let common = [
        (header::CONTENT_TYPE, "video/mp4".to_string()),
        (header::CONTENT_LENGTH, (last - first + 1).to_string()),
        (header::ACCEPT_RANGES, "bytes".to_string()),
        (
            header::CONTENT_DISPOSITION,
            "inline; filename=\"timelapse.mp4\"".to_string(),
        ),
    ];
    Ok(if part.is_some() {
        let of = format!("bytes {first}-{last}/{}", t.bytes);
        let range = [(header::CONTENT_RANGE, of)];
        (StatusCode::PARTIAL_CONTENT, range, common, body).into_response()
    } else {
        (common, body).into_response()
    })
}

// ---- for whoever runs the server ------------------------------------------

const USAGE: &str = "usage:
  ember-server timelapses list
  ember-server timelapses remove <id or link> [--reason TEXT]   delete one, now
  ember-server timelapses remove --all [--reason TEXT]          delete every one";

/// `ember-server timelapses ...`. Works while the server runs.
pub fn run(conn: &Connection, args: &[String], now: i64) -> Result<String, String> {
    let sql = |e: rusqlite::Error| format!("database error: {e}");
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let (args, reason) = match args.iter().position(|a| *a == "--reason") {
        Some(i) if i + 2 == args.len() => (&args[..i], args[i + 1].trim()),
        Some(_) => return Err(USAGE.into()),
        None => (&args[..], ""),
    };
    let dir = conn.path().and_then(storage::dir_of).map(|d| folder(&d));
    let rows: Vec<(String, String, String, i64, i64)> = conn
        .prepare(
            "SELECT t.id, t.link_hash, u.username, t.bytes, t.expires_at
             FROM timelapses t JOIN users u ON u.id = t.user_id
             WHERE t.expires_at > ?1 ORDER BY t.created_at",
        )
        .and_then(|mut q| {
            q.query_map([now], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?
            .collect()
        })
        .map_err(sql)?;
    let erase_logged = |hash: &str, id: &str, username: &str| {
        let target = format!("{username} timelapse {id}");
        db::log_admin(conn, now, "delete-timelapse", &target, reason).map_err(sql)?;
        erase(conn, dir.as_deref(), hash)
    };
    match args {
        ["list"] if reason.is_empty() => {
            if rows.is_empty() {
                return Ok("no timelapse links".into());
            }
            let mut out = vec![format!(
                "{:<10} {:<32} {:>8}  deleted on",
                "id", "username", "size"
            )];
            for (id, _, username, bytes, expires) in &rows {
                out.push(format!(
                    "{id:<10} {username:<32} {:>5} MB  {}",
                    (*bytes as u64).div_ceil(1 << 20),
                    ember_core::utc_minute(*expires)
                ));
            }
            Ok(out.join("\n"))
        }
        ["remove", "--all"] => {
            for (id, hash, username, ..) in &rows {
                erase_logged(hash, id, username)?;
            }
            Ok(format!("deleted {} timelapses", rows.len()))
        }
        ["remove", which] if !which.starts_with('-') => {
            // A whole address works too: that is what someone reports.
            let last = which.trim_end_matches('/').rsplit('/').next();
            let last = last.unwrap_or(which);
            let hash = db::hash_token(last);
            let (id, hash, username, ..) = rows
                .iter()
                .find(|(id, h, ..)| id == last || *h == hash)
                .ok_or(format!("no timelapse link `{which}`"))?;
            erase_logged(hash, id, username)?;
            Ok(format!("deleted {username}'s timelapse {id}"))
        }
        _ => Err(USAGE.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mp4::tests::{build, Parts};
    use axum::http::{Method, Request};
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    struct Here {
        s: AppState,
        dir: PathBuf,
    }

    impl Drop for Here {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// A server with room for `room` bytes of video, and accounts luke and sam.
    fn here(name: &str, room: u64) -> Here {
        let dir = std::env::temp_dir().join(format!("ember-lapse-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let conn = db::open(dir.join("ember.db").to_str().unwrap()).unwrap();
        db::create_user(&conn, "luke", "tok-luke", 1).unwrap();
        db::create_user(&conn, "sam", "tok-sam", 1).unwrap();
        let s = AppState::new(conn, false)
            .with_min_free(0)
            .with_timelapse_room(room);
        Here { s, dir }
    }

    const ROOM: u64 = 100 << 20;

    fn sha(b: &[u8]) -> String {
        Sha256::digest(b)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    impl Here {
        async fn send(&self, req: Request<Body>) -> (StatusCode, HeaderMap, Vec<u8>) {
            let res = crate::api::router(self.s.clone())
                .oneshot(req)
                .await
                .unwrap();
            let (code, headers) = (res.status(), res.headers().clone());
            let body = res.into_body().collect().await.unwrap().to_bytes();
            (code, headers, body.to_vec())
        }

        async fn ask(&self, method: Method, uri: &str, token: &str) -> (StatusCode, String) {
            let req = Request::builder()
                .method(method)
                .uri(uri)
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap();
            let (code, _, body) = self.send(req).await;
            (code, String::from_utf8(body).unwrap())
        }

        async fn open(&self, uri: &str) -> StatusCode {
            self.ask(Method::GET, uri, "").await.0
        }

        async fn share(&self, token: &str, days: i64, video: &[u8]) -> (StatusCode, String) {
            let uri = format!("/api/timelapses?days={days}&sha256={}", sha(video));
            let req = upload_request(&uri, token, video.len(), Body::from(video.to_vec()));
            let (code, _, body) = self.send(req).await;
            (code, String::from_utf8(body).unwrap())
        }

        /// Share a small video and return its page.
        async fn shared(&self, token: &str, days: i64) -> String {
            let (code, body) = self.share(token, days, &build(&Parts::default())).await;
            assert_eq!(code, StatusCode::CREATED, "{body}");
            let v: serde_json::Value = serde_json::from_str(&body).unwrap();
            v["url"].as_str().unwrap().to_string()
        }

        fn files(&self) -> Vec<String> {
            let Ok(list) = std::fs::read_dir(self.dir.join("timelapses")) else {
                return Vec::new();
            };
            list.map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect()
        }

        fn sweep(&self) {
            let conn = db::lock(&self.s.conn);
            let dir = self.dir.join("timelapses");
            sweep(&conn, &dir, crate::api::now(), Duration::ZERO).unwrap();
        }
    }

    fn upload_request(uri: &str, token: &str, len: usize, body: Body) -> Request<Body> {
        Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "video/mp4")
            .header("content-length", len)
            .body(body)
            .unwrap()
    }

    fn later(secs: i64) {
        crate::api::CLOCK.with(|c| c.set(c.get() + secs));
    }

    #[tokio::test]
    async fn it_is_off_until_it_gets_room() {
        let h = here("off", 0);
        let (code, body) = h.share("tok-luke", 7, &build(&Parts::default())).await;
        assert_eq!(code, StatusCode::FORBIDDEN);
        assert!(body.contains("turned off"), "{body}");
        let (_, body) = h.ask(Method::GET, "/api/timelapses", "tok-luke").await;
        assert!(body.contains("\"enabled\":false"), "{body}");
        assert!(h.files().is_empty());
    }

    #[tokio::test]
    async fn switching_it_off_kills_links_and_owners_can_still_delete() {
        let mut h = here("switch", ROOM);
        let url = h.shared("tok-luke", 7).await;
        h.s = h.s.clone().with_timelapse_room(0);
        assert_eq!(h.open(&url).await, StatusCode::NOT_FOUND);
        assert_eq!(h.open(&format!("{url}/video")).await, StatusCode::NOT_FOUND);
        let api = url.replace("/t/", "/api/timelapses/");
        assert_eq!(
            h.ask(Method::DELETE, &api, "tok-luke").await.0,
            StatusCode::OK
        );
        assert!(h.files().is_empty());
    }

    #[tokio::test]
    async fn a_link_opens_a_page_and_plays() {
        let h = here("plays", ROOM);
        let video = build(&Parts::default());
        let url = h.shared("tok-luke", 7).await;
        assert_eq!(url.len(), "/t/".len() + 64);

        let get = |uri: &str| Request::get(uri).body(Body::empty()).unwrap();
        let (code, headers, body) = h.send(get(&url)).await;
        let html = String::from_utf8(body).unwrap();
        assert_eq!(code, StatusCode::OK);
        assert!(html.contains("Timelapse by luke"), "{html}");
        assert_eq!(html.matches("UTC").count(), 2, "one per date: {html}");
        assert!(html.contains(&format!("src='{url}/video'")), "{html}");
        assert!(headers["x-robots-tag"]
            .to_str()
            .unwrap()
            .contains("noindex"));
        assert_eq!(headers["cache-control"], "private, no-store");
        assert!(headers["content-security-policy"]
            .to_str()
            .unwrap()
            .contains("media-src 'self'"));

        let (code, headers, body) = h.send(get(&format!("{url}/video"))).await;
        assert_eq!((code, &body), (StatusCode::OK, &video));
        assert_eq!(headers["content-type"], "video/mp4");
        assert_eq!(headers["x-content-type-options"], "nosniff");
        assert_eq!(
            headers["content-security-policy"],
            "default-src 'none'; sandbox; frame-ancestors 'none'"
        );
        assert_eq!(headers["cross-origin-resource-policy"], "same-origin");
        assert_eq!(headers["cache-control"], "private, no-store");
        assert_eq!(headers["referrer-policy"], "no-referrer");
        assert!(headers["x-robots-tag"]
            .to_str()
            .unwrap()
            .contains("noindex"));

        // The server can't show the link again: it isn't in the database.
        let (_, body) = h.ask(Method::GET, "/api/me/export", "tok-luke").await;
        assert!(!body.contains(url.strip_prefix("/t/").unwrap()), "{body}");
        assert!(body.contains("\"timelapses\":[{"), "{body}");
    }

    /// The same file the command's own test shares: made by real ffmpeg.
    #[tokio::test]
    async fn a_video_from_ffmpeg_gets_in() {
        let h = here("ffmpeg", ROOM);
        let video = include_bytes!("../../ember/tests/fixtures/share.mp4");
        let (code, body) = h.share("tok-luke", 7, video).await;
        assert_eq!(code, StatusCode::CREATED, "{body}");
        let (_, body) = h.ask(Method::GET, "/api/timelapses", "tok-luke").await;
        assert!(body.contains("\"secs\":2"), "{body}");
    }

    #[tokio::test]
    async fn players_can_ask_for_pieces() {
        let h = here("pieces", ROOM);
        let video = build(&Parts::default());
        let uri = format!("{}/video", h.shared("tok-luke", 7).await);
        let piece = |range: &'static str| {
            h.send(
                Request::get(&uri)
                    .header("range", range)
                    .body(Body::empty())
                    .unwrap(),
            )
        };
        let (code, headers, body) = piece("bytes=4-7").await;
        assert_eq!(
            (code, &body[..]),
            (StatusCode::PARTIAL_CONTENT, &b"ftyp"[..])
        );
        let of = video.len();
        assert_eq!(headers["content-range"], format!("bytes 4-7/{of}"));
        assert_eq!(headers["content-length"], "4");
        assert_eq!(piece("bytes=-5").await.2, video[of - 5..]);
        assert_eq!(piece("bytes=9-999999999").await.2, video[9..]);
        let (code, headers, _) = piece("bytes=999999999-").await;
        assert_eq!(code, StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(headers["content-range"], format!("bytes */{of}"));
        // Nonsense and lists of ranges get the whole file, as the standard allows.
        for r in ["bytes=9-2", "bytes=0-1,4-5", "lines=1-2", "bytes=x-"] {
            let (code, _, body) = piece(r).await;
            assert_eq!((code, body.len()), (StatusCode::OK, of), "{r}");
        }
    }

    #[tokio::test]
    async fn every_dead_link_gets_the_same_answer() {
        let h = here("dead", ROOM);
        let expired = h.shared("tok-luke", 1).await;
        later(86_400 - 1);
        assert_eq!(h.open(&expired).await, StatusCode::OK, "one second left");
        later(1);
        let deleted = h.shared("tok-luke", 7).await;
        let api = deleted.replace("/t/", "/api/timelapses/");
        h.ask(Method::DELETE, &api, "tok-luke").await;
        let hidden = h.shared("tok-sam", 7).await;
        db::set_suspended(&db::lock(&h.s.conn), 2, Some((1, "spam"))).unwrap();
        let made_up = format!("/t/{}", "a".repeat(64));
        let answer = h.ask(Method::GET, &made_up, "").await;
        assert_eq!(answer.0, StatusCode::NOT_FOUND);
        for url in [expired, deleted, hidden.clone(), "/t/..%2fember.db".into()] {
            assert_eq!(h.ask(Method::GET, &url, "").await, answer, "{url}");
            let video = format!("{url}/video");
            assert_eq!(h.ask(Method::GET, &video, "").await, answer, "{video}");
        }
        db::set_suspended(&db::lock(&h.s.conn), 2, None).unwrap();
        assert_eq!(
            h.open(&hidden).await,
            StatusCode::OK,
            "back with the account"
        );
    }

    #[tokio::test]
    async fn only_the_owner_deletes_and_the_file_goes() {
        let h = here("owner", ROOM);
        let url = h.shared("tok-luke", 7).await;
        let api = url.replace("/t/", "/api/timelapses/");
        assert_eq!(
            h.ask(Method::DELETE, &api, "").await.0,
            StatusCode::UNAUTHORIZED
        );
        // Sam has the link, as every viewer does, and still can't delete it.
        assert_eq!(
            h.ask(Method::DELETE, &api, "tok-sam").await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(h.files().len(), 1);
        // A suspended owner can't share but can take things back, by id too.
        db::set_suspended(&db::lock(&h.s.conn), 1, Some((1, "spam"))).unwrap();
        let (code, _) = h.share("tok-luke", 7, &build(&Parts::default())).await;
        assert_eq!(code, StatusCode::FORBIDDEN);
        let (_, body) = h.ask(Method::GET, "/api/timelapses", "tok-luke").await;
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        let id = v["links"][0]["id"].as_str().unwrap();
        let (code, body) = h
            .ask(Method::DELETE, &format!("/api/timelapses/{id}"), "tok-luke")
            .await;
        assert_eq!(code, StatusCode::OK, "{body}");
        assert!(h.files().is_empty());
    }

    #[tokio::test]
    async fn deleting_the_account_removes_its_videos() {
        let h = here("account", ROOM);
        h.shared("tok-luke", 7).await;
        h.shared("tok-luke", 7).await;
        let sams = h.shared("tok-sam", 7).await;
        let req = Request::delete("/api/me")
            .header("authorization", "Bearer tok-luke")
            .header("content-type", "application/json")
            .body(Body::from("{\"confirm\":\"luke\"}"))
            .unwrap();
        assert_eq!(h.send(req).await.0, StatusCode::OK);
        assert_eq!(h.files().len(), 1);
        assert_eq!(h.open(&sams).await, StatusCode::OK);
    }

    #[tokio::test]
    async fn the_sweep_removes_what_nobody_visits() {
        let h = here("sweep", ROOM);
        h.shared("tok-luke", 1).await;
        let kept = h.shared("tok-luke", 2).await;
        let folder = h.dir.join("timelapses");
        // Leftovers of a crash and of a restored backup, and a file not ours.
        std::fs::write(folder.join(format!("{}.part", "b".repeat(64))), "x").unwrap();
        std::fs::write(folder.join(format!("{}.mp4", "c".repeat(64))), "x").unwrap();
        std::fs::write(folder.join("notes.txt"), "x").unwrap();
        later(86_400);
        h.sweep();
        let mut files = h.files();
        files.sort();
        let hash = db::hash_token(kept.strip_prefix("/t/").unwrap());
        let mut want = vec![format!("{hash}.mp4"), "notes.txt".to_string()];
        want.sort();
        assert_eq!(files, want);
        // A row whose file is gone (an old backup restored exactly) goes too.
        std::fs::remove_file(folder.join(format!("{hash}.mp4"))).unwrap();
        h.sweep();
        assert_eq!(h.open(&kept).await, StatusCode::NOT_FOUND);
        std::fs::remove_dir_all(&folder).unwrap();
        h.sweep();
    }

    #[tokio::test]
    async fn the_sweep_runs_on_its_own_clock() {
        let h = here("clock", ROOM);
        std::fs::create_dir_all(h.dir.join("timelapses")).unwrap();
        let left = h
            .dir
            .join("timelapses")
            .join(format!("{}.part", "b".repeat(64)));
        std::fs::write(&left, "x").unwrap();
        start(h.s.clone());
        for _ in 0..100 {
            if !left.exists() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the first sweep never ran");
    }

    #[tokio::test]
    async fn half_an_upload_leaves_nothing() {
        let h = here("half", ROOM);
        let video = build(&Parts::default());
        let uri = format!("/api/timelapses?sha256={}", sha(&video));
        let half = Bytes::from(video[..200].to_vec());

        // The connection breaks.
        let broken: Vec<std::io::Result<Bytes>> =
            vec![Ok(half.clone()), Err(ErrorKind::ConnectionReset.into())];
        let body = Body::from_stream(futures_util::stream::iter(broken));
        let (code, _, text) = h
            .send(upload_request(&uri, "tok-luke", video.len(), body))
            .await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
        assert!(String::from_utf8(text).unwrap().contains("cut off"));

        // It ends early, runs over, or arrives damaged.
        let mut damaged = video.clone();
        damaged[250] ^= 1;
        let long = [video.clone(), vec![0]].concat();
        for sent in [video[..200].to_vec(), long, damaged] {
            let req = upload_request(&uri, "tok-luke", video.len(), Body::from(sent));
            assert_eq!(h.send(req).await.0, StatusCode::BAD_REQUEST);
        }

        // The sender goes away while the server waits for more.
        let stuck = futures_util::stream::iter([Ok::<_, std::io::Error>(half)])
            .chain(futures_util::stream::pending());
        let req = upload_request(&uri, "tok-luke", video.len(), Body::from_stream(stuck));
        let waiting = h.send(req);
        tokio::time::timeout(Duration::from_millis(200), waiting)
            .await
            .unwrap_err();

        assert!(h.files().is_empty(), "{:?}", h.files());
        assert!(db::lock(&h.s.timelapses.arriving).is_empty());
        h.shared("tok-luke", 7).await;
    }

    #[tokio::test]
    async fn only_videos_get_in() {
        let h = here("type", ROOM);
        let html = b"<!doctype html><script>alert(document.cookie)</script>";
        let (code, body) = h.share("tok-luke", 7, html).await;
        assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(body.contains("isn't an MP4"), "{body}");
        let uri = format!("/api/timelapses?sha256={}", sha(html));
        let mut req = upload_request(&uri, "tok-luke", html.len(), Body::from(&html[..]));
        req.headers_mut()
            .insert("content-type", HeaderValue::from_static("text/html"));
        assert_eq!(h.send(req).await.0, StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert!(h.files().is_empty());
    }

    #[tokio::test]
    async fn limits_per_video_person_and_server() {
        let h = here("limits", 3 * build(&Parts::default()).len() as u64);
        let video = build(&Parts::default());
        for days in [0, -1, MAX_DAYS + 1] {
            let (code, _) = h.share("tok-luke", days, &video).await;
            assert_eq!(code, StatusCode::BAD_REQUEST, "{days}");
        }
        // Too big is refused on its word, before a byte is read.
        let uri = format!("/api/timelapses?sha256={}", sha(&video));
        let req = upload_request(&uri, "tok-luke", MAX_BYTES as usize + 1, Body::empty());
        assert_eq!(h.send(req).await.0, StatusCode::PAYLOAD_TOO_LARGE);
        let mut req = upload_request(&uri, "tok-luke", 1, Body::empty());
        req.headers_mut().remove("content-length");
        assert_eq!(h.send(req).await.0, StatusCode::LENGTH_REQUIRED);

        // The server's own room, for everybody together.
        h.shared("tok-luke", 7).await;
        h.shared("tok-luke", 7).await;
        h.shared("tok-sam", 7).await;
        let (code, _) = h.share("tok-sam", 7, &video).await;
        assert_eq!(code, StatusCode::INSUFFICIENT_STORAGE);

        let h = here("limits2", ROOM);
        for _ in 0..MAX_LINKS {
            h.shared("tok-luke", 7).await;
        }
        let (code, body) = h.share("tok-luke", 7, &video).await;
        assert_eq!(code, StatusCode::CONFLICT);
        assert!(body.contains("delete one first"), "{body}");
        h.shared("tok-sam", 7).await;
        // And the free disk every upload must leave.
        let full = Here {
            s: h.s.clone().with_min_free(u64::MAX),
            dir: h.dir.clone(),
        };
        let (code, _) = full.share("tok-sam", 7, &video).await;
        #[cfg(unix)]
        assert_eq!(code, StatusCode::INSUFFICIENT_STORAGE);
        let _ = code;
    }

    #[tokio::test]
    async fn uploads_under_way_count_and_come_one_at_a_time() {
        let h = here("arriving", ROOM);
        let conn = db::lock(&h.s.conn);
        let dir = h.dir.clone();
        let take = |user, size| {
            let part = h.dir.join(format!("part-{user}"));
            reserve(&h.s, &conn, &dir, user, size, part)
        };
        let first = take(1, ROOM - 10).ok().unwrap();
        assert_eq!(take(1, 1).err().unwrap().0, StatusCode::CONFLICT);
        let full = take(2, 11).err().unwrap();
        assert_eq!(full.0, StatusCode::INSUFFICIENT_STORAGE);
        drop(first);
        assert!(take(2, 11).is_ok(), "the room came back");
    }

    #[tokio::test]
    async fn too_many_uploads_in_a_day_stop() {
        let h = here("rate", ROOM);
        let at = crate::api::now() as f64;
        for _ in 0..20 {
            assert!(h.s.timelapses.uploads.allow("1", UPLOADS, at));
        }
        let (code, _) = h.share("tok-luke", 7, &build(&Parts::default())).await;
        assert_eq!(code, StatusCode::TOO_MANY_REQUESTS);
    }

    #[tokio::test]
    async fn deleting_stops_someone_who_is_watching() {
        let h = here("watching", ROOM);
        let big = 2 << 20;
        let video = build(&Parts {
            media: vec![7; big],
            frames: vec![big as u32],
            ..Parts::default()
        });
        let (code, body) = h.share("tok-luke", 7, &video).await;
        assert_eq!(code, StatusCode::CREATED, "{body}");
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        let url = v["url"].as_str().unwrap();
        let req = Request::get(format!("{url}/video"))
            .body(Body::empty())
            .unwrap();
        let res = crate::api::router(h.s.clone()).oneshot(req).await.unwrap();
        let mut watching = res.into_body();
        watching.frame().await.unwrap().unwrap();
        let api = url.replace("/t/", "/api/timelapses/");
        h.ask(Method::DELETE, &api, "tok-luke").await;
        assert!(watching.collect().await.is_err(), "the rest never comes");
        for _ in 0..100 {
            if h.s.timelapses.viewers.available_permits() == MAX_VIEWERS {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the viewer's place was not given back");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn only_the_server_can_read_the_files() {
        use std::os::unix::fs::PermissionsExt;
        let h = here("modes", ROOM);
        h.shared("tok-luke", 7).await;
        let folder = h.dir.join("timelapses");
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&folder), 0o700);
        assert_eq!(mode(&folder.join(&h.files()[0])), 0o600);
    }

    #[tokio::test]
    async fn the_operator_can_list_and_remove() {
        let h = here("admin", ROOM);
        let run = |args: &[&str]| {
            let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
            super::run(&db::lock(&h.s.conn), &args, crate::api::now())
        };
        assert_eq!(run(&["list"]).unwrap(), "no timelapse links");
        let url = h.shared("tok-luke", 7).await;
        h.shared("tok-sam", 7).await;
        let list = run(&["list"]).unwrap();
        assert!(list.contains("luke"));
        assert_eq!(
            list.matches("UTC").count(),
            list.lines().count() - 1,
            "{list}"
        );
        assert!(run(&["remove", "nope"]).is_err());
        assert!(run(&["remove"]).unwrap_err().starts_with("usage"));
        let whole = format!("https://ember.example{url}");
        run(&["remove", &whole, "--reason", "shows a stranger"]).unwrap();
        assert_eq!(h.files().len(), 1);
        assert_eq!(h.open(&url).await, StatusCode::NOT_FOUND);
        run(&["remove", "--all"]).unwrap();
        assert!(h.files().is_empty());
        let log = db::admin_log(&db::lock(&h.s.conn), 9).unwrap();
        assert_eq!(log.len(), 2);
    }
}
