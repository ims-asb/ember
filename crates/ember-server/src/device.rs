// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Sign in from the terminal: `ember login --browser`.
//!
//! The command asks for a pairing (`POST /api/device/start`), opens
//! `/auth/login?device=<user_code>` in the browser, and polls
//! (`POST /api/device/poll`) until the browser sign-in finishes. The token
//! never appears on a web page or in a URL: the browser only ever sees the
//! short `user_code`, and the token goes to whoever holds the secret
//! `device_code`, once.

use std::collections::HashMap;
use std::sync::Mutex;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;

use crate::api::{err, internal, AppState};

const TTL: i64 = 600;
/// Most pairings waiting at once, so the table can't be filled from outside.
/// Well above what one address can start before they expire.
const MAX_PENDING: usize = 10_000;

enum Slot {
    Waiting,
    Done(String),
}

struct Pairing {
    user_code: String,
    made: i64,
    slot: Slot,
}

#[derive(Default)]
struct Inner {
    /// device_code -> pairing
    by_device: HashMap<String, Pairing>,
    /// browser sign-in state -> (device_code, when it was bound)
    by_state: HashMap<String, (String, i64)>,
}

#[derive(Default)]
pub struct Devices(Mutex<Inner>);

impl Devices {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        crate::db::lock(&self.0)
    }

    /// Start a pairing. `None` when too many are waiting.
    fn start(&self, device_code: String, user_code: String, now: i64) -> Option<()> {
        let mut m = self.lock();
        m.by_device.retain(|_, p| now - p.made < TTL);
        if m.by_device.len() >= MAX_PENDING {
            return None;
        }
        m.by_device.insert(
            device_code,
            Pairing {
                user_code,
                made: now,
                slot: Slot::Waiting,
            },
        );
        Some(())
    }

    /// Whether `user_code` has a pairing still waiting for a browser.
    pub fn is_waiting(&self, user_code: &str, now: i64) -> bool {
        self.lock().by_device.values().any(|p| {
            p.user_code == user_code && now - p.made < TTL && matches!(p.slot, Slot::Waiting)
        })
    }

    /// The browser began a sign-in for `user_code`: remember which one.
    /// False if no such pairing is waiting.
    pub fn bind(&self, state: &str, user_code: &str, now: i64) -> bool {
        let mut m = self.lock();
        m.by_state.retain(|_, (_, at)| now - *at < TTL);
        let found = m
            .by_device
            .iter()
            .find(|(_, p)| {
                p.user_code == user_code && now - p.made < TTL && matches!(p.slot, Slot::Waiting)
            })
            .map(|(d, _)| d.clone());
        match found {
            Some(d) => {
                m.by_state.insert(state.to_string(), (d, now));
                true
            }
            None => false,
        }
    }

    /// The browser finished signing in with `state`. If it belongs to a
    /// pairing, hand the token over to it and return true.
    pub fn complete(&self, state: &str, token: &str, now: i64) -> bool {
        let mut m = self.lock();
        let Some((d, at)) = m.by_state.remove(state) else {
            return false;
        };
        if now - at >= TTL {
            return false;
        }
        match m.by_device.get_mut(&d) {
            Some(p) if now - p.made < TTL => {
                p.slot = Slot::Done(token.to_string());
                true
            }
            _ => false,
        }
    }

    fn poll(&self, device_code: &str, now: i64) -> Poll {
        let mut m = self.lock();
        let Some(p) = m.by_device.get(device_code) else {
            return Poll::Gone;
        };
        if now - p.made >= TTL {
            m.by_device.remove(device_code);
            return Poll::Gone;
        }
        if matches!(p.slot, Slot::Waiting) {
            return Poll::Waiting;
        }
        match m.by_device.remove(device_code).map(|p| p.slot) {
            Some(Slot::Done(t)) => Poll::Token(t),
            _ => Poll::Gone,
        }
    }
}

enum Poll {
    Waiting,
    Token(String),
    Gone,
}

fn random_hex(bytes: usize) -> Result<String, (StatusCode, String)> {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).map_err(internal)?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

/// Letters and digits with no look-alikes, like `K7QM-2XPD`.
fn user_code() -> Result<String, (StatusCode, String)> {
    const ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
    let mut buf = [0u8; 8];
    getrandom::fill(&mut buf).map_err(internal)?;
    let c: String = buf
        .iter()
        .map(|b| ALPHABET[*b as usize % ALPHABET.len()] as char)
        .collect();
    Ok(format!("{}-{}", &c[..4], &c[4..]))
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/device/start", post(start))
        .route("/api/device/poll", post(poll))
}

async fn start(State(s): State<AppState>) -> Response {
    if s.hackclub.is_none() {
        return err(
            StatusCode::NOT_FOUND,
            "Hack Club sign-in isn't set up on this server",
        )
        .into_response();
    }
    let (device_code, code) = match (random_hex(32), user_code()) {
        (Ok(d), Ok(u)) => (d, u),
        (Err(e), _) | (_, Err(e)) => return e.into_response(),
    };
    if s.devices
        .start(device_code.clone(), code.clone(), crate::api::now())
        .is_none()
    {
        return err(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many sign-ins are waiting. Try again in a few minutes.",
        )
        .into_response();
    }
    Json(json!({
        "device_code": device_code,
        "user_code": code,
        "verification_url": format!("{}/auth/login?device={code}", s.public_url.trim_end_matches('/')),
        "interval": 2,
        "expires_in": TTL,
    }))
    .into_response()
}

#[derive(Deserialize)]
struct PollBody {
    device_code: String,
}

async fn poll(State(s): State<AppState>, Json(b): Json<PollBody>) -> Response {
    match s.devices.poll(&b.device_code, crate::api::now()) {
        Poll::Waiting => (StatusCode::ACCEPTED, Json(json!({"status": "pending"}))).into_response(),
        Poll::Token(t) => (
            [(axum::http::header::CACHE_CONTROL, "no-store")],
            Json(json!({"status": "done", "token": t})),
        )
            .into_response(),
        Poll::Gone => err(
            StatusCode::GONE,
            "This sign-in expired or was already used. Run `ember login --browser` again.",
        )
        .into_response(),
    }
}
