// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Sending daily totals to an Ember server. Only what `ember export` prints is sent.

use std::path::{Path, PathBuf};

use ember_core::receipt::Seal;
use serde::{Deserialize, Serialize};

use crate::store;

/// Where "sign in" goes unless you say otherwise. A program that runs its own
/// server gives you that address instead.
pub const DEFAULT_SERVER: &str = "https://ember.luke1i.hackclub.app";

#[derive(Serialize, Deserialize)]
pub struct Config {
    pub server: String,
    pub token: String,
}

fn config_path() -> Result<std::path::PathBuf, String> {
    Ok(store::data_dir()?.join("config.json"))
}

pub fn save_config(cfg: &Config) -> Result<(), String> {
    let path = store::ensure_dir()?.join("config.json");
    let text = serde_json::to_string_pretty(cfg).expect("json");
    store::write_private(&path, &text)?;
    clear_revoked_marker();
    Ok(())
}

/// What to tell someone whose token the server no longer accepts.
pub const REVOKED_HINT: &str =
    "Your token was replaced or revoked. Sign in again and run `ember login`.";

const REVOKED_MARKER: &str = "token_revoked";

/// Remember that the server said 401, so the next command you run yourself can say so.
pub fn mark_revoked() {
    if let Ok(dir) = store::ensure_dir() {
        let _ = std::fs::write(dir.join(REVOKED_MARKER), store::now().to_string());
    }
}

pub fn clear_revoked_marker() {
    if let Ok(dir) = store::data_dir() {
        let _ = std::fs::remove_file(dir.join(REVOKED_MARKER));
    }
}

/// Print the hint if a quiet background sync found the token revoked.
pub fn print_revoked_hint() {
    if let Ok(dir) = store::data_dir() {
        if dir.join(REVOKED_MARKER).exists() {
            eprintln!("ember: {REVOKED_HINT}");
        }
    }
}

pub fn load_config() -> Result<Config, String> {
    let path = config_path()?;
    let text = std::fs::read_to_string(&path).map_err(|_| {
        "not logged in yet: run `ember login --browser` (tracking on this computer works without it)".to_string()
    })?;
    serde_json::from_str(&text).map_err(|e| format!("{} is damaged: {e}", path.display()))
}

/// What the server said when asked who this token belongs to.
#[derive(Debug, PartialEq, Eq)]
pub enum Who {
    /// The token works; this is the account's username.
    User(String),
    /// The server doesn't accept the token (401).
    Rejected,
    /// Couldn't reach the server, or it answered oddly.
    Failed(String),
}

/// Ask `GET /api/me` who the token belongs to. Gives up after `timeout`.
pub fn whoami(cfg: &Config, timeout: std::time::Duration) -> Who {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(timeout))
        .build()
        .into();
    let url = format!("{}/api/me", cfg.server.trim_end_matches('/'));
    let mut res = match agent
        .get(url)
        .header("Authorization", format!("Bearer {}", cfg.token))
        .call()
    {
        Ok(r) => r,
        Err(e) => return Who::Failed(e.to_string()),
    };
    let status = res.status();
    if status.as_u16() == 401 {
        return Who::Rejected;
    }
    if !status.is_success() {
        return Who::Failed(format!("the server answered {status}"));
    }
    let body = res.body_mut().read_to_string().unwrap_or_default();
    match serde_json::from_str::<serde_json::Value>(&body)
        .ok()
        .and_then(|v| v["username"].as_str().map(String::from))
    {
        Some(name) => Who::User(name),
        None => Who::Failed("the server's reply was not understood".into()),
    }
}

/// Remember when a sync last worked, for `ember doctor`.
pub fn record_last_sync() {
    if let Ok(dir) = store::ensure_dir() {
        let _ = std::fs::write(dir.join("last_sync"), store::now().to_string());
    }
}

/// Send daily totals. Returns the server's seal for this log state, if it
/// sent one (older servers don't).
pub fn send(cfg: &Config, payload: &serde_json::Value) -> Result<Option<Seal>, String> {
    let text = post(cfg, "/api/sync", payload)?;
    let reply: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
    Ok(serde_json::from_value(reply["seal"].clone()).ok())
}

fn seals_path(dir: &Path) -> PathBuf {
    dir.join("seals.jsonl")
}

/// Add a seal to `<data dir>/seals.jsonl`, one JSON line each. Receipts pick
/// the ones that fall inside their run of entries.
pub fn append_seal(dir: &Path, seal: &Seal) -> Result<(), String> {
    use std::io::Write;
    store::create_private_dir(dir).map_err(|e| e.to_string())?;
    let path = seals_path(dir);
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    let line = serde_json::to_string(seal).expect("seals serialize") + "\n";
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    file.write_all(line.as_bytes()).map_err(|e| {
        // The disk is full: half a line would spoil the next seal too.
        let _ = store::shorten(&path, len);
        format!("cannot write {}: {e}", path.display())
    })
}

/// Every seal saved so far. Damaged lines are skipped.
pub fn load_seals(dir: &Path) -> Vec<Seal> {
    std::fs::read_to_string(seals_path(dir))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// Send a receipt for review. Returns the server's reply (id, url, review).
pub fn submit(
    cfg: &Config,
    receipt: &ember_core::receipt::Receipt,
) -> Result<serde_json::Value, String> {
    let body = serde_json::to_value(receipt).expect("receipts serialize");
    let text = post(cfg, "/api/submissions", &body)?;
    serde_json::from_str(&text).map_err(|e| format!("odd reply from server: {e}"))
}

/// The receipts this account has submitted: project, window, computer.
pub fn submitted(cfg: &Config) -> Result<Vec<crate::moves::Submitted>, String> {
    let text = request(cfg, "GET", "/api/submitted", &serde_json::Value::Null).map_err(|e| {
        if e.starts_with("server said 404") {
            "this server is too old to say: it needs an update".to_string()
        } else {
            e
        }
    })?;
    let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    serde_json::from_value(v["submitted"].clone())
        .map_err(|e| format!("odd reply from server: {e}"))
}

const RESEND_FROM: &str = "resend_from";

/// Ask the next sync to reach back to `ts`: a move changed days that may
/// have been sent already.
pub fn want_resend(dir: &Path, ts: i64) {
    let ts = resend_from(&pending_resend(dir)).map_or(ts, |old| old.min(ts));
    // The clock makes each request different, so a sync that was already
    // running doesn't clear one it hasn't seen (`clear_resend`).
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let _ = std::fs::write(dir.join(RESEND_FROM), format!("{ts} {nanos}"));
}

/// The pending request, if any. Read it before the log.
pub fn pending_resend(dir: &Path) -> Option<String> {
    std::fs::read_to_string(dir.join(RESEND_FROM)).ok()
}

fn resend_from(pending: &Option<String>) -> Option<i64> {
    pending.as_ref()?.split_whitespace().next()?.parse().ok()
}

/// Wider windows to try before the `days` days a sync would send, widest first.
/// With a resend pending it first reaches back to those days. The server
/// refuses a window that starts before the account, so next come the week
/// before this computer's first sync (what that sync could have sent), that
/// day itself.
pub fn windows(
    dir: &Path,
    pending: &Option<String>,
    days: i64,
    now: i64,
    offset_secs: i64,
) -> Vec<i64> {
    let back = |ts: i64| {
        let day = |t: i64| (t + offset_secs).div_euclid(86_400);
        (day(now) - day(ts)).clamp(0, AUTO_SYNC_MAX_DAYS)
    };
    let mut out = Vec::new();
    if let Some(want) = resend_from(pending).map(back).filter(|w| *w > days) {
        out.push(want);
        if let Some(first) = load_seals(dir).iter().map(|s| s.time).min() {
            let tries = [back(first - 7 * 86_400), back(first)];
            out.extend(tries.into_iter().filter(|d| *d > days && *d < want));
            out.dedup();
        }
    }
    out
}

/// A sync that saw `pending` went through. A newer request stays.
pub fn clear_resend(dir: &Path, pending: &Option<String>) {
    if pending.is_some() && pending_resend(dir) == *pending {
        let _ = std::fs::remove_file(dir.join(RESEND_FROM));
    }
}

fn post(cfg: &Config, path: &str, payload: &serde_json::Value) -> Result<String, String> {
    request(cfg, "POST", path, payload)
}

fn put(cfg: &Config, path: &str, payload: &serde_json::Value) -> Result<String, String> {
    request(cfg, "PUT", path, payload)
}

/// Whether this account is on the public daily and weekly boards.
pub fn leaderboard_joined(cfg: &Config) -> Result<bool, String> {
    let text = request(cfg, "GET", "/api/leaderboard/me", &serde_json::Value::Null)?;
    let v: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
    Ok(v["joined"].as_bool().unwrap_or(false))
}

/// Join (`true`) or leave (`false`) the public boards.
pub fn set_leaderboard(cfg: &Config, joined: bool) -> Result<(), String> {
    put(
        cfg,
        "/api/leaderboard/me",
        &serde_json::json!({ "joined": joined }),
    )
    .map(|_| ())
}

fn program_board_path(program: &str) -> String {
    format!("/api/leaderboard/programs/{}", ember_core::encode(program))
}

/// Whether this account is on a program's weekly board.
pub fn program_board_joined(cfg: &Config, program: &str) -> Result<bool, String> {
    let path = format!("{}/me", program_board_path(program));
    let text = request(cfg, "GET", &path, &serde_json::Value::Null)?;
    let v: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
    Ok(v["joined"].as_bool().unwrap_or(false))
}

/// Join (`true`) or leave (`false`) one program's weekly board.
pub fn set_program_board(cfg: &Config, program: &str, joined: bool) -> Result<(), String> {
    put(
        cfg,
        &program_board_path(program),
        &serde_json::json!({ "joined": joined }),
    )
    .map(|_| ())
}

/// Ask the server for a new token. The one in `cfg` stops working.
pub fn rotate_token(cfg: &Config) -> Result<String, String> {
    let text = post(cfg, "/api/token/rotate", &serde_json::json!(null))?;
    let reply: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
    reply["token"]
        .as_str()
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .ok_or_else(|| "the server sent no new token".to_string())
}

/// Ask the server to turn this token off for good. Accounts without a Hack
/// Club sign-in are refused (409, see [`needs_force`]) unless `force` is set,
/// because revoking would lock them out.
pub fn revoke_token(cfg: &Config, force: bool) -> Result<(), String> {
    let path = if force {
        "/api/token?force=1"
    } else {
        "/api/token"
    };
    request(cfg, "DELETE", path, &serde_json::Value::Null).map(|_| ())
}

/// The computers this account has synced from, newest first.
pub fn list_devices(cfg: &Config) -> Result<Vec<serde_json::Value>, String> {
    let body = request(cfg, "GET", "/api/devices", &serde_json::Value::Null)?;
    let v: serde_json::Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    Ok(v["devices"].as_array().cloned().unwrap_or_default())
}

/// Retire a computer by the start of its id. Returns the full id retired.
pub fn retire_device(cfg: &Config, prefix: &str) -> Result<String, String> {
    let path = format!("/api/devices/{}", path_escape(prefix));
    let body = request(cfg, "DELETE", &path, &serde_json::Value::Null)?;
    let v: serde_json::Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    Ok(v["retired"].as_str().unwrap_or(prefix).to_string())
}

/// Everything the server holds about this account, as JSON text.
pub fn export_account(cfg: &Config) -> Result<String, String> {
    request(cfg, "GET", "/api/me/export", &serde_json::Value::Null)
}

/// Delete the account on the server. `confirm` must be the exact username.
pub fn delete_account(cfg: &Config, confirm: &str) -> Result<(), String> {
    let body = serde_json::json!({ "confirm": confirm });
    request(cfg, "DELETE", "/api/me", &body).map(|_| ())
}

/// Whether a `revoke_token` error is the server asking for `force`.
pub fn needs_force(error: &str) -> bool {
    error.starts_with("server said 409")
}

/// Forget the saved login. Returns false if there was none.
pub fn remove_config() -> Result<bool, String> {
    let path = config_path()?;
    clear_revoked_marker();
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("cannot remove {}: {e}", path.display())),
    }
}

/// Tell the server which GitHub repo a project lives in.
pub fn link_repo(cfg: &Config, project: &str, repo_url: &str) -> Result<(), String> {
    let path = format!("/api/projects/{}", ember_core::encode(project));
    put(cfg, &path, &serde_json::json!({ "repo_url": repo_url })).map(|_| ())
}

/// Make a project's name private (or public again) on the server's public pages.
pub fn set_private(cfg: &Config, project: &str, private: bool) -> Result<(), String> {
    let path = format!("/api/projects/{}/visibility", path_escape(project));
    put(cfg, &path, &serde_json::json!({ "private": private })).map(|_| ())
}

/// Percent-encode a value for use as one URL path piece.
fn path_escape(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn request(
    cfg: &Config,
    method: &str,
    path: &str,
    payload: &serde_json::Value,
) -> Result<String, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(std::time::Duration::from_secs(20)))
        .build()
        .into();
    let url = format!("{}{path}", cfg.server);
    let auth = format!("Bearer {}", cfg.token);
    let sent = match method {
        "PUT" => agent
            .put(url)
            .header("Authorization", auth)
            .send_json(payload),
        "GET" => agent.get(url).header("Authorization", auth).call(),
        // A DELETE with a JSON body (account deletion) needs the body forced on.
        "DELETE" if !payload.is_null() => agent
            .delete(url)
            .header("Authorization", auth)
            .force_send_body()
            .send_json(payload),
        "DELETE" => agent.delete(url).header("Authorization", auth).call(),
        _ => agent
            .post(url)
            .header("Authorization", auth)
            .send_json(payload),
    };
    let mut res = sent.map_err(|e| format!("could not reach {}: {e}", cfg.server))?;
    let status = res.status();
    let body = res.body_mut().read_to_string().unwrap_or_default();
    if status.is_success() {
        Ok(body)
    } else if status.as_u16() == 401 {
        Err(REVOKED_HINT.to_string())
    } else {
        Err(format!("server said {status}: {body}"))
    }
}

/// Send Hackatime totals this computer read. Only day, project and seconds
/// (and Hackatime's user number) go; the Hackatime key never does.
pub(crate) fn put_external(cfg: &Config, payload: &serde_json::Value) -> Result<(), String> {
    request(cfg, "PUT", "/api/external/hackatime", payload).map(|_| ())
}

/// Ask the server to forget every Hackatime total it holds for this account.
pub(crate) fn delete_external(cfg: &Config) -> Result<(), String> {
    request(
        cfg,
        "DELETE",
        "/api/external/hackatime",
        &serde_json::Value::Null,
    )
    .map(|_| ())
}

/// Report time that is missing (`missing.rs`).
pub(crate) fn send_missing(cfg: &Config, report: &serde_json::Value) -> Result<(), String> {
    match post(cfg, "/api/missing", report) {
        Err(e) if e.starts_with("server said 404") => {
            Err("this server is too old to take reports".into())
        }
        other => other.map(|_| ()),
    }
}

/// The reports this account sent, newest first. None on an older server.
pub(crate) fn missing_sent(cfg: &Config) -> Result<Vec<crate::missing::Sent>, String> {
    match request(cfg, "GET", "/api/missing", &serde_json::Value::Null) {
        Ok(text) => {
            let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
            serde_json::from_value(v["reports"].clone()).map_err(|e| e.to_string())
        }
        Err(e) if e.starts_with("server said 404") => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

const TOTAL: &str = "/api/hackatime";

/// When Ember was paused, with no end while it still is.
pub(crate) type Pause = (i64, Option<i64>);

/// How the server's own reading of Hackatime stands: `{on, status, ...}`.
/// `None` when this server can't do that.
pub(crate) fn hackatime_total(cfg: &Config) -> Result<Option<serde_json::Value>, String> {
    match request(cfg, "GET", TOTAL, &serde_json::Value::Null) {
        Ok(text) => Ok(serde_json::from_str(&text)
            .ok()
            .filter(|v: &serde_json::Value| v["on"].is_boolean())),
        Err(e) if e.starts_with("server said 404") => Ok(None),
        Err(e) => Err(e),
    }
}

/// Ask the server to add this account's Hackatime time to its total. `names`:
/// whether the profile may name projects that only Hackatime has.
pub(crate) fn hackatime_total_on(cfg: &Config, names: bool) -> Result<(), String> {
    put(cfg, TOTAL, &serde_json::json!({ "names": names })).map(|_| ())
}

/// Tell the server when Ember was paused, so it leaves out what Hackatime has
/// from then.
pub(crate) fn hackatime_pauses(cfg: &Config, pauses: &[Pause]) -> Result<(), String> {
    let body = serde_json::json!({ "pauses": pauses });
    put(cfg, &format!("{TOTAL}/pauses"), &body).map(|_| ())
}

/// Ask the server to stop, and forget everything it read.
pub(crate) fn hackatime_total_off(cfg: &Config) -> Result<(), String> {
    match request(cfg, "DELETE", TOTAL, &serde_json::Value::Null) {
        Err(e) if !e.starts_with("server said 404") => Err(e),
        _ => Ok(()),
    }
}

const SEND: &str = "/api/hackatime/send";

fn json(text: Result<String, String>) -> Result<serde_json::Value, String> {
    serde_json::from_str(&text?).map_err(|_| "the server's answer made no sense".into())
}

/// The projects this account sends to Hackatime and what may be sent now.
/// `None` when this server is too old for that.
pub(crate) fn hackatime_send(cfg: &Config) -> Result<Option<serde_json::Value>, String> {
    match request(cfg, "GET", SEND, &serde_json::Value::Null) {
        Err(e) if e.starts_with("server said 404") => Ok(None),
        other => json(other).map(Some),
    }
}

pub(crate) fn hackatime_send_on(cfg: &Config, project: &str) -> Result<(), String> {
    put(cfg, SEND, &serde_json::json!({ "project": project })).map(|_| ())
}

/// Stop one project, or all of them. The answer lists the ones still on.
pub(crate) fn hackatime_send_off(
    cfg: &Config,
    project: Option<&str>,
) -> Result<serde_json::Value, String> {
    let body = match project {
        Some(p) => serde_json::json!({ "project": p }),
        None => serde_json::Value::Null,
    };
    json(request(cfg, "DELETE", SEND, &body))
}

/// Tell the server which parts will be sent. It answers with all there is to send.
pub(crate) fn hackatime_send_claim(
    cfg: &Config,
    body: &serde_json::Value,
) -> Result<serde_json::Value, String> {
    json(request(cfg, "POST", &format!("{SEND}/claim"), body))
}

pub(crate) fn hackatime_send_done(cfg: &Config, stretches: &[(i64, i64)]) -> Result<(), String> {
    let body = serde_json::json!({ "stretches": stretches });
    request(cfg, "POST", &format!("{SEND}/done"), &body).map(|_| ())
}

/// Seconds between automatic syncs started by hooks.
pub const AUTO_SYNC_EVERY: i64 = 300;

/// Whether an automatic sync is due, given the last one's time. Set
/// `EMBER_AUTO_SYNC=0` to turn automatic syncing off.
pub fn auto_sync_due(last: Option<i64>, now: i64, setting: Option<&str>) -> bool {
    if setting == Some("0") {
        return false;
    }
    match last {
        Some(t) => now - t >= AUTO_SYNC_EVERY || t > now,
        None => true,
    }
}

/// The fewest days an automatic sync sends, as before: today, yesterday and
/// the day before, which can still change.
pub const AUTO_SYNC_MIN_DAYS: i64 = 2;

/// The most days an automatic sync sends. The server takes nothing from over
/// a month back (31 days), so asking for more would only get the sync refused.
pub const AUTO_SYNC_MAX_DAYS: i64 = 31;

/// How many days an automatic sync sends, given when a sync last worked and
/// the UTC offset days are cut at. It reaches back to the local day of that
/// sync, so days logged while you were offline are sent too, not only the last
/// two. That day can't be older than the account (a sync worked then), so the
/// server's "nothing from before the account" rule never refuses it.
pub fn auto_sync_days(last_sync: Option<i64>, now: i64, offset_secs: i64) -> i64 {
    let Some(last) = last_sync else {
        return AUTO_SYNC_MIN_DAYS;
    };
    let day = |t: i64| (t + offset_secs).div_euclid(86_400);
    (day(now) - day(last)).clamp(AUTO_SYNC_MIN_DAYS, AUTO_SYNC_MAX_DAYS)
}

/// When the last sync that worked happened, if one has.
pub(crate) fn last_sync_time(dir: &Path) -> Option<i64> {
    std::fs::read_to_string(dir.join("last_sync"))
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// The arguments for a background sync started from `dir` at `now`.
fn auto_sync_args(dir: &Path, now: i64, offset_secs: i64) -> Vec<String> {
    let days = auto_sync_days(last_sync_time(dir), now, offset_secs);
    vec![
        "sync".into(),
        "--days".into(),
        days.to_string(),
        "--quiet".into(),
    ]
}

/// Send what `payload(days)` builds. If this is an automatic sync wider than
/// the usual two days and the server refuses it (400: a day it won't take, or
/// too many rows), send the usual two days instead, so a wide window can't
/// keep every later sync failing. Returns the payload that went and the seal.
pub fn send_days(
    cfg: &Config,
    days: i64,
    quiet: bool,
    payload: impl Fn(i64) -> Result<serde_json::Value, String>,
) -> Result<(serde_json::Value, Option<Seal>), String> {
    let first = payload(days)?;
    match send(cfg, &first) {
        Err(e) if account_floor(&e).is_some() => send_since(cfg, days, quiet, e, payload),
        Err(e) if quiet && days > AUTO_SYNC_MIN_DAYS && e.starts_with("server said 400") => {
            let narrow = payload(AUTO_SYNC_MIN_DAYS)?;
            let seal = send(cfg, &narrow)?;
            Ok((narrow, seal))
        }
        other => other.map(|seal| (first, seal)),
    }
}

/// The first day the server takes from this account, out of its refusal
/// (`... this server takes days from 2026-12-23 on`, or `takes blocks from`).
fn account_floor(error: &str) -> Option<i64> {
    let (_, rest) = ["takes days from ", "takes blocks from "]
        .iter()
        .find_map(|said| error.split_once(said))?;
    ember_core::parse_rfc3339(&format!("{}T00:00:00Z", rest.get(..10)?))
}

/// A new account's first sync reaches back to before it existed, and the server
/// refuses the whole of it. Send the widest window it does take, so signing up
/// doesn't leave someone with nothing synced for a week.
fn send_since(
    cfg: &Config,
    days: i64,
    quiet: bool,
    refused: String,
    payload: impl Fn(i64) -> Result<serde_json::Value, String>,
) -> Result<(serde_json::Value, Option<Seal>), String> {
    let floor = account_floor(&refused).unwrap_or(0);
    // At most this many days; a few fewer if their midnight is still too early.
    let most = ((crate::store::now() - floor).max(0) / 86_400 + 1).min(days - 1);
    for fewer in ((most - 3).max(0)..=most).rev() {
        let narrow = payload(fewer)?;
        match send(cfg, &narrow) {
            Err(e) if account_floor(&e).is_some() => continue,
            other => {
                if other.is_ok() && !quiet {
                    println!(
                        "Work from before you signed up isn't sent: the server only counts it from then on."
                    );
                }
                return other.map(|seal| (narrow, seal));
            }
        }
    }
    Err(refused)
}

/// After logging an event, start a background `ember sync` if you're logged in
/// and the last one was over 5 minutes ago. This keeps your public dashboard
/// live without slowing the AI tool down: the hook returns right away and the
/// sync runs on its own. Any failure is silent; the next one tries again.
pub fn maybe_auto_sync() {
    let _ = start_auto_sync();
}

/// [`maybe_auto_sync`] for the app, which keeps running: something has to wait
/// for each finished sync, or macOS and Linux keep it around as a zombie.
pub fn maybe_auto_sync_and_reap() {
    if let Some(child) = start_auto_sync() {
        reap(child);
    }
}

/// Wait for `child` on a thread of its own.
pub(crate) fn reap(mut child: std::process::Child) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let _ = child.wait();
    })
}

/// The sync it started, if one was due.
fn start_auto_sync() -> Option<std::process::Child> {
    if load_config().is_err() {
        return None;
    }
    let Ok(dir) = crate::store::data_dir() else {
        return None;
    };
    let stamp = dir.join("last_auto_sync");
    let last = std::fs::read_to_string(&stamp)
        .ok()
        .and_then(|t| t.trim().parse().ok());
    let now = crate::store::now();
    let setting = std::env::var("EMBER_AUTO_SYNC").ok();
    if !auto_sync_due(last, now, setting.as_deref()) {
        return None;
    }
    // Claim this slot first so a burst of hooks starts only one sync.
    if std::fs::write(&stamp, now.to_string()).is_err() {
        return None;
    }
    let offset = i64::from(crate::tz::utc_offset_minutes()) * 60;
    let mut cmd = std::process::Command::new(crate::store::self_path());
    cmd.args(auto_sync_args(&dir, now, offset))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW | DETACHED_PROCESS: no console window flashes up.
        cmd.creation_flags(0x0800_0000 | 0x0000_0008);
    }
    crate::store::start_detached(&mut cmd)
}

/// Sign in through the browser: ask the server for a pairing, open the
/// sign-in page, and wait for the token. Nothing secret is in the URL.
pub fn browser_login(server: &str) -> Result<String, String> {
    browser_login_while(server, &|| true)
}

/// Like [`browser_login`], and stops waiting once `wanted` says no.
pub(crate) fn browser_login_while(
    server: &str,
    wanted: &dyn Fn() -> bool,
) -> Result<String, String> {
    browser_login_with(server, wanted, open_in_browser)
}

/// An answer that says nothing about this sign-in: the server is busy (many
/// people on one network at once) or restarting. Asking again can still work.
fn passing(status: u16) -> bool {
    matches!(status, 429 | 502 | 503 | 504)
}

/// How long to wait before asking a busy server again, in seconds.
const BUSY_WAIT: u64 = 5;

fn browser_login_with(
    server: &str,
    wanted: &dyn Fn() -> bool,
    open: impl Fn(&str),
) -> Result<String, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(std::time::Duration::from_secs(20)))
        .build()
        .into();
    let wait = |secs| std::thread::sleep(std::time::Duration::from_secs(secs));
    let mut tries = 0;
    let (status, body) = loop {
        let mut res = agent
            .post(format!("{server}/api/device/start"))
            .send_json(serde_json::json!({}))
            .map_err(|e| format!("could not reach {server}: {e}"))?;
        let status = res.status().as_u16();
        let body = res.body_mut().read_to_string().unwrap_or_default();
        tries += 1;
        if !passing(status) || tries == 12 {
            break (status, body);
        }
        if tries == 1 {
            println!("The server is busy. Trying again for up to a minute.");
        }
        wait(BUSY_WAIT);
        if !wanted() {
            return Err("sign-in stopped".into());
        }
    };
    if !(200..300).contains(&status) {
        return Err(format!("{server} said {status}: {}", body.trim()));
    }
    let v: serde_json::Value =
        serde_json::from_str(&body).map_err(|_| "the server's reply was not understood")?;
    let device = v["device_code"]
        .as_str()
        .ok_or("the server's reply was not understood")?;
    let url = v["verification_url"]
        .as_str()
        .ok_or("the server's reply was not understood")?;
    let interval = v["interval"].as_u64().unwrap_or(2).clamp(1, 10);
    let expires = v["expires_in"].as_u64().unwrap_or(600);

    println!("Opening your browser to sign in. If it does not open, go to:\n  {url}");
    open(url);

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(expires);
    let mut pause = interval;
    // What last stopped a poll, to say if time runs out.
    let mut trouble = None;
    while std::time::Instant::now() < deadline {
        wait(pause);
        pause = interval;
        if !wanted() {
            return Err("sign-in stopped".into());
        }
        let res = agent
            .post(format!("{server}/api/device/poll"))
            .send_json(serde_json::json!({ "device_code": device }));
        let mut res = match res {
            Ok(res) => res,
            Err(e) => {
                // The network blinked. The person may be half-way through
                // signing in, so keep waiting.
                trouble = Some(format!("could not reach {server}: {e}"));
                pause = BUSY_WAIT;
                continue;
            }
        };
        let status = res.status().as_u16();
        let body = res.body_mut().read_to_string().unwrap_or_default();
        match status {
            202 => trouble = None,
            200 => {
                let v: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
                return v["token"]
                    .as_str()
                    .map(String::from)
                    .ok_or_else(|| "the server's reply was not understood".into());
            }
            _ if passing(status) => {
                trouble = Some(format!("{server} said {status}: {}", body.trim()));
                pause = BUSY_WAIT;
            }
            _ => return Err(format!("sign-in failed: {}", body.trim())),
        }
    }
    let last = trouble.map_or_else(String::new, |t| format!(" (last problem: {t})"));
    Err(format!(
        "sign-in timed out{last}. Run `ember login --browser` again."
    ))
}

/// Best effort: the URL is printed too, so a failure here is fine.
pub fn open_in_browser(url: &str) {
    use crate::store::outside;
    use std::process::Stdio;
    let mut cmd = if cfg!(target_os = "macos") {
        let mut c = outside("open");
        c.arg(url);
        c
    } else if cfg!(windows) {
        let mut c = outside("rundll32");
        c.args(["url.dll,FileProtocolHandler", url]);
        c
    } else {
        let mut c = outside("xdg-open");
        c.arg(url);
        c
    };
    if let Ok(child) = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        // The app runs for days: without this, each click leaves a dead process.
        reap(child);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn seal(entries: i64) -> Seal {
        Seal {
            user: 3,
            entries,
            head: "a".repeat(64),
            time: 1_000 + entries,
            mac: "b".repeat(64),
        }
    }

    #[test]
    fn a_move_makes_the_next_sync_reach_back_once() {
        let dir = std::env::temp_dir().join(format!("ember-resend-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let day = 86_400;
        let now = 1_796_385_600; // noon UTC
        let ask = |days| windows(&dir, &pending_resend(&dir), days, now, 0);
        assert!(ask(2).is_empty());

        want_resend(&dir, now - 20 * day);
        want_resend(&dir, now - 5 * day); // the older one still stands
        assert_eq!(ask(2), [20]);
        assert!(ask(30).is_empty(), "already wide enough");
        // Where a young account's server would refuse 20 days, less is tried.
        let seal = Seal {
            user: 1,
            entries: 1,
            head: "h".into(),
            time: now - 4 * day,
            mac: "m".into(),
        };
        append_seal(&dir, &seal).unwrap();
        assert_eq!(ask(2), [20, 11, 4]);

        // A sync that began before a newer move doesn't cancel it.
        let seen = pending_resend(&dir);
        want_resend(&dir, now - 9 * day);
        clear_resend(&dir, &seen);
        assert_eq!(ask(2)[0], 20);
        clear_resend(&dir, &pending_resend(&dir));
        assert!(ask(2).is_empty());
        // Never further than the server takes.
        want_resend(&dir, 0);
        assert_eq!(ask(2)[0], AUTO_SYNC_MAX_DAYS);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn seals_are_kept_one_per_line() {
        let dir = std::env::temp_dir().join(format!("ember-seals-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(load_seals(&dir).is_empty());
        append_seal(&dir, &seal(4)).unwrap();
        append_seal(&dir, &seal(9)).unwrap();
        let text = std::fs::read_to_string(dir.join("seals.jsonl")).unwrap();
        assert_eq!(text.lines().count(), 2);
        // A damaged line doesn't hide the rest.
        std::fs::write(dir.join("seals.jsonl"), format!("not json\n{text}")).unwrap();
        assert_eq!(load_seals(&dir), vec![seal(4), seal(9)]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn project_names_are_escaped_for_the_url() {
        assert_eq!(path_escape("my-game_2.0"), "my-game_2.0");
        assert_eq!(path_escape("a b/c?"), "a%20b%2Fc%3F");
    }

    /// A fake server that records each request (head and body) and answers 200.
    pub(crate) fn recording_server(
        reply: &'static str,
    ) -> (String, std::sync::mpsc::Receiver<String>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { break };
                // Read the head, then as much body as Content-Length promises.
                let mut got = Vec::new();
                let mut chunk = [0u8; 1024];
                loop {
                    let n = s.read(&mut chunk).unwrap_or(0);
                    got.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&got).to_lowercase();
                    let Some(head_end) = text.find("\r\n\r\n") else {
                        if n == 0 {
                            break;
                        }
                        continue;
                    };
                    let want = text
                        .split("content-length: ")
                        .nth(1)
                        .and_then(|t| t.split("\r\n").next())
                        .and_then(|t| t.parse::<usize>().ok())
                        .unwrap_or(0);
                    if n == 0 || got.len() >= head_end + 4 + want {
                        break;
                    }
                }
                let _ = tx.send(String::from_utf8_lossy(&got).into_owned());
                let out = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
                    reply.len()
                );
                let _ = s.write_all(out.as_bytes());
            }
        });
        (format!("http://{addr}"), rx)
    }

    #[test]
    fn export_and_delete_send_the_right_requests() {
        let (server, rx) = recording_server(r#"{"account":{"username":"luke"}}"#);
        let cfg = Config {
            server,
            token: "tok".into(),
        };
        let text = export_account(&cfg).unwrap();
        assert!(text.contains("luke"));
        let req = rx.recv().unwrap();
        assert!(req.starts_with("GET /api/me/export "), "{req}");
        assert!(req.to_lowercase().contains("authorization: bearer tok"));

        delete_account(&cfg, "luke").unwrap();
        let req = rx.recv().unwrap();
        assert!(req.starts_with("DELETE /api/me "), "{req}");
        let body = req.split("\r\n\r\n").nth(1).unwrap_or("");
        let v: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(v["confirm"], "luke");
    }

    #[test]
    fn revoked_marker_round_trip() {
        let dir = std::env::temp_dir().join(format!("ember-sync-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("EMBER_DIR", &dir);
        assert!(!dir.join(REVOKED_MARKER).exists());
        mark_revoked();
        assert!(dir.join(REVOKED_MARKER).exists());
        clear_revoked_marker();
        assert!(!dir.join(REVOKED_MARKER).exists());
        // Saving a new login also clears an old marker.
        mark_revoked();
        save_config(&Config {
            server: "http://x".into(),
            token: "t".into(),
        })
        .unwrap();
        assert!(!dir.join(REVOKED_MARKER).exists());
        // Forgetting the login removes the file, once.
        assert!(dir.join("config.json").exists());
        assert!(remove_config().unwrap());
        assert!(!dir.join("config.json").exists());
        assert!(!remove_config().unwrap(), "nothing left to remove");
        // Windows may refuse while another test thread has a file open there.
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A server that answers the given (status, body) pairs, one request each,
    /// then stops. The handle gives back the request texts it received.
    pub(crate) fn fake_server_seq(
        replies: Vec<(&'static str, &'static str)>,
    ) -> (String, std::thread::JoinHandle<Vec<String>>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for (status, body) in replies {
                let (mut conn, _) = listener.accept().unwrap();
                // Read the whole request, head and body. Closing with part of
                // it unread makes Windows reset the connection under the
                // client, which then sees "connection aborted" instead of the
                // reply. The body often arrives after the head, so stopping at
                // the blank line isn't enough.
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    if let Some(head_end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buf[..head_end]).to_lowercase();
                        let want = head
                            .lines()
                            .find_map(|l| l.strip_prefix("content-length:"))
                            .and_then(|v| v.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        if buf.len() >= head_end + 4 + want {
                            break;
                        }
                    }
                    let n = conn.read(&mut chunk).unwrap();
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                let n = buf.len();
                let reply = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                conn.write_all(reply.as_bytes()).unwrap();
                let _ = conn.shutdown(std::net::Shutdown::Write);
                seen.push(String::from_utf8_lossy(&buf[..n]).into_owned());
            }
            seen
        });
        (url, handle)
    }

    #[test]
    fn the_fake_server_reads_the_whole_request_body() {
        // A body bigger than one read, so the head and body can't all come in
        // the first chunk.
        let big = "x".repeat(20_000);
        let (url, seen) = fake_server_seq(vec![("401 Unauthorized", "unknown token")]);
        let err = send_days(&cfg(&url), 9, false, |_| {
            Ok(serde_json::json!({ "pad": big }))
        })
        .unwrap_err();
        assert_eq!(err, REVOKED_HINT);
        let req = seen.join().unwrap().remove(0);
        let body = &req[req.find("\r\n\r\n").unwrap() + 4..];
        assert!(body.contains(&big) && body.ends_with('}'), "body cut short");
    }

    /// One reply. The handle gives back the request it received.
    fn fake_server(
        status: &'static str,
        body: &'static str,
    ) -> (String, std::thread::JoinHandle<String>) {
        let (url, handle) = fake_server_seq(vec![(status, body)]);
        let first = std::thread::spawn(move || handle.join().unwrap().remove(0));
        (url, first)
    }

    pub(crate) fn cfg(server: &str) -> Config {
        Config {
            server: server.into(),
            token: "oldtoken".into(),
        }
    }

    #[test]
    fn a_busy_server_does_not_end_a_sign_in() {
        let (url, seen) = fake_server_seq(vec![
            (
                "200 OK",
                r#"{"device_code":"d","verification_url":"u","interval":1}"#,
            ),
            ("429 Too Many Requests", "Too many requests."),
            ("502 Bad Gateway", ""),
            ("200 OK", r#"{"status":"done","token":"newtoken"}"#),
        ]);
        assert_eq!(
            browser_login_with(&url, &|| true, |_| {}).unwrap(),
            "newtoken"
        );
        assert_eq!(seen.join().unwrap().len(), 4);
    }

    #[test]
    fn an_expired_sign_in_still_ends_at_once() {
        let (url, seen) = fake_server_seq(vec![
            (
                "200 OK",
                r#"{"device_code":"d","verification_url":"u","interval":1}"#,
            ),
            ("410 Gone", "This sign-in expired."),
        ]);
        let err = browser_login_with(&url, &|| true, |_| {}).unwrap_err();
        assert!(err.contains("expired"), "{err}");
        assert_eq!(seen.join().unwrap().len(), 2);
    }

    #[test]
    fn rotating_asks_the_server_and_returns_the_new_token() {
        let (url, seen) = fake_server("200 OK", r#"{"token":"newtoken"}"#);
        assert_eq!(rotate_token(&cfg(&url)).unwrap(), "newtoken");
        let req = seen.join().unwrap();
        assert!(req.starts_with("POST /api/token/rotate "), "{req}");
        assert!(req.contains("Bearer oldtoken"));
    }

    #[test]
    fn rotating_fails_clearly_on_401_and_on_a_reply_without_a_token() {
        let (url, _) = fake_server("401 Unauthorized", "unknown token");
        assert_eq!(rotate_token(&cfg(&url)).unwrap_err(), REVOKED_HINT);
        let (url, _) = fake_server("200 OK", "{}");
        assert!(rotate_token(&cfg(&url))
            .unwrap_err()
            .contains("no new token"));
    }

    #[test]
    fn revoking_sends_a_delete_with_the_token() {
        let (url, seen) = fake_server("200 OK", r#"{"revoked":true}"#);
        revoke_token(&cfg(&url), false).unwrap();
        let req = seen.join().unwrap();
        assert!(req.starts_with("DELETE /api/token "), "{req}");
        assert!(req.contains("Bearer oldtoken"));
        let (url, seen) = fake_server("200 OK", "{}");
        revoke_token(&cfg(&url), true).unwrap();
        assert!(seen
            .join()
            .unwrap()
            .starts_with("DELETE /api/token?force=1 "));
        let (url, _) = fake_server("401 Unauthorized", "unknown token");
        assert_eq!(revoke_token(&cfg(&url), false).unwrap_err(), REVOKED_HINT);
    }

    #[test]
    fn a_409_means_the_server_wants_force() {
        let (url, _) = fake_server("409 Conflict", "no Hack Club sign-in");
        let e = revoke_token(&cfg(&url), false).unwrap_err();
        assert!(needs_force(&e), "{e}");
        assert!(!needs_force(REVOKED_HINT));
        assert!(!needs_force("could not reach http://x: down"));
    }

    #[test]
    fn an_unreachable_server_is_an_error_not_a_hang() {
        // Port 1 on localhost refuses connections.
        let err = revoke_token(&cfg("http://127.0.0.1:1"), false).unwrap_err();
        assert!(err.contains("could not reach"), "{err}");
    }

    const PAIRING: &str =
        r#"{"device_code":"d","verification_url":"http://127.0.0.1/x","interval":1}"#;

    #[test]
    fn a_dropped_answer_does_not_end_the_sign_in() {
        let (url, server) = fake_server_seq(vec![
            ("200 OK", PAIRING),
            // Hung up without an answer.
            ("", ""),
            ("200 OK", r#"{"token":"t"}"#),
        ]);
        let opened = std::cell::Cell::new(0);
        let open = |_: &str| opened.set(opened.get() + 1);
        assert_eq!(browser_login_with(&url, &|| true, open), Ok("t".into()));
        assert_eq!(opened.get(), 1);
        server.join().unwrap();
    }

    #[test]
    fn a_sign_in_nobody_waits_for_ends() {
        let stopped = Err("sign-in stopped".into());
        let (url, server) = fake_server_seq(vec![("200 OK", PAIRING)]);
        assert_eq!(browser_login_with(&url, &|| false, |_| {}), stopped);
        server.join().unwrap();

        // Also while a busy server has not started it yet.
        let (url, server) = fake_server_seq(vec![("429 Too Many Requests", "")]);
        assert_eq!(browser_login_with(&url, &|| false, |_| {}), stopped);
        server.join().unwrap();
    }

    #[test]
    fn auto_sync_sends_every_day_since_the_last_sync() {
        const DAY: i64 = 86_400;
        let now = 100 * DAY + 15 * 3600; // 3 PM UTC
        let dir = std::env::temp_dir().join(format!("ember-autodays-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let days = |last: Option<i64>| {
            match last {
                Some(t) => std::fs::write(dir.join("last_sync"), t.to_string()).unwrap(),
                None => {
                    let _ = std::fs::remove_file(dir.join("last_sync"));
                }
            }
            let args = auto_sync_args(&dir, now, 0);
            assert_eq!(args[0], "sync");
            assert_eq!(args[3], "--quiet");
            args[2].parse::<i64>().unwrap()
        };
        // Never synced, or synced today or yesterday: the usual two days.
        assert_eq!(days(None), 2);
        assert_eq!(days(Some(now - 600)), 2);
        assert_eq!(days(Some(now - DAY)), 2);
        // Offline for 5 days: the sync reaches back to the day of the last one.
        assert_eq!(days(Some(now - 5 * DAY)), 5);
        assert_eq!(days(Some(now - 12 * DAY)), 12);
        // Never further back than the server takes.
        assert_eq!(days(Some(now - 90 * DAY)), AUTO_SYNC_MAX_DAYS);
        // A stamp from the future doesn't shrink the window.
        assert_eq!(days(Some(now + 3 * DAY)), 2);
        // A damaged stamp counts as none.
        std::fs::write(dir.join("last_sync"), "garbage").unwrap();
        assert_eq!(auto_sync_args(&dir, now, 0)[2], "2");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn auto_sync_days_follow_your_own_midnight() {
        const DAY: i64 = 86_400;
        // Last sync at 11 PM on day 10 in New York (UTC-5): 4 AM UTC on day 11.
        let offset = -5 * 3600;
        let last = 11 * DAY + 4 * 3600;
        // Now 9 AM on day 15 in New York: 5 local days later.
        let now = 15 * DAY + 14 * 3600;
        assert_eq!(auto_sync_days(Some(last), now, offset), 5);
        // In UTC the same moments are only 4 days apart.
        assert_eq!(auto_sync_days(Some(last), now, 0), 4);
    }

    #[test]
    fn a_refused_wide_auto_sync_falls_back_to_two_days() {
        let (url, seen) = fake_server_seq(vec![
            ("400 Bad Request", "2026-01-01 is too far back"),
            ("200 OK", r#"{"saved":1}"#),
        ]);
        let asked = std::cell::RefCell::new(Vec::new());
        let make = |d: i64| {
            asked.borrow_mut().push(d);
            Ok(serde_json::json!({ "days_asked": d }))
        };
        let (sent, _) = send_days(&cfg(&url), 9, true, make).unwrap();
        assert_eq!(sent["days_asked"], 2);
        assert_eq!(*asked.borrow(), vec![9, 2]);
        assert_eq!(seen.join().unwrap().len(), 2);
    }

    #[test]
    fn other_failures_and_manual_syncs_are_not_retried() {
        // A sync you run yourself shows the server's answer as it is.
        let (url, seen) = fake_server_seq(vec![("400 Bad Request", "too far back")]);
        let err = send_days(&cfg(&url), 9, false, |d| Ok(serde_json::json!(d))).unwrap_err();
        assert!(err.starts_with("server said 400"), "{err}");
        assert_eq!(seen.join().unwrap().len(), 1);
        // A revoked token isn't a window problem.
        let (url, seen) = fake_server_seq(vec![("401 Unauthorized", "unknown token")]);
        let err = send_days(&cfg(&url), 9, true, |d| Ok(serde_json::json!(d))).unwrap_err();
        assert_eq!(err, REVOKED_HINT);
        assert_eq!(seen.join().unwrap().len(), 1);
        // Two days refused is final: there's nothing narrower to try.
        let (url, seen) = fake_server_seq(vec![("400 Bad Request", "bad")]);
        assert!(send_days(&cfg(&url), 2, true, |d| Ok(serde_json::json!(d))).is_err());
        assert_eq!(seen.join().unwrap().len(), 1);
    }

    /// The app never exits, so a sync nobody waits for stays as a zombie.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_reaped_sync_leaves_no_zombie() {
        let child = std::process::Command::new("true").spawn().unwrap();
        let proc = std::path::PathBuf::from(format!("/proc/{}", child.id()));
        reap(child).join().unwrap();
        assert!(!proc.exists(), "the finished process is still there");
    }

    #[test]
    fn a_new_accounts_first_sync_sends_the_days_the_server_takes() {
        const REFUSED: &str =
            "2026-01-01 is too far back: this server takes days from 2026-12-23 on";
        const BLOCKS: &str =
            "a block is too far back: this server takes blocks from 2026-12-23 09:00 UTC on";
        for quiet in [false, true] {
            let (url, seen) = fake_server_seq(vec![
                ("400 Bad Request", REFUSED),
                ("400 Bad Request", BLOCKS),
                ("200 OK", r#"{"saved":1}"#),
            ]);
            let asked = std::cell::RefCell::new(Vec::new());
            let make = |d: i64| {
                asked.borrow_mut().push(d);
                Ok(serde_json::json!({ "days_asked": d }))
            };
            // The floor is in the past of any clock running this test, so the
            // widest window narrower than the first one is tried next.
            let (sent, _) = send_days(&cfg(&url), 2, quiet, make).unwrap();
            assert_eq!(sent["days_asked"], 0);
            assert_eq!(*asked.borrow(), vec![2, 1, 0]);
            assert_eq!(seen.join().unwrap().len(), 3);
        }
    }

    #[test]
    fn auto_sync_is_throttled() {
        assert!(auto_sync_due(None, 1_000, None));
        assert!(!auto_sync_due(Some(1_000), 1_100, None));
        assert!(auto_sync_due(Some(1_000), 1_300, None));
        assert!(!auto_sync_due(None, 1_000, Some("0")), "can be turned off");
        assert!(
            auto_sync_due(Some(5_000), 1_000, None),
            "a stamp from the future is ignored"
        );
    }
}
