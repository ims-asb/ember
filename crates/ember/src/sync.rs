// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Sending daily totals to an Ember server. Only what `ember export` prints is sent.

use std::path::{Path, PathBuf};

use ember_core::receipt::Seal;
use serde::{Deserialize, Serialize};

use crate::store;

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
        "not logged in yet: run `ember login --server URL --browser` (tracking on this computer works without it)".to_string()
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
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let path = seals_path(dir);
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    let line = serde_json::to_string(seal).expect("seals serialize");
    writeln!(file, "{line}").map_err(|e| e.to_string())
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

/// After logging an event, start a background `ember sync` if you're logged in
/// and the last one was over 5 minutes ago. This keeps your public dashboard
/// live without slowing the AI tool down: the hook returns right away and the
/// sync runs on its own. Any failure is silent; the next one tries again.
pub fn maybe_auto_sync() {
    if load_config().is_err() {
        return;
    }
    let Ok(dir) = crate::store::data_dir() else {
        return;
    };
    let stamp = dir.join("last_auto_sync");
    let last = std::fs::read_to_string(&stamp)
        .ok()
        .and_then(|t| t.trim().parse().ok());
    let now = crate::store::now();
    let setting = std::env::var("EMBER_AUTO_SYNC").ok();
    if !auto_sync_due(last, now, setting.as_deref()) {
        return;
    }
    // Claim this slot first so a burst of hooks starts only one sync.
    if std::fs::write(&stamp, now.to_string()).is_err() {
        return;
    }
    let mut cmd = std::process::Command::new(crate::store::self_path());
    cmd.args(["sync", "--days", "2", "--quiet"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW | DETACHED_PROCESS: no console window flashes up.
        cmd.creation_flags(0x0800_0000 | 0x0000_0008);
    }
    let _ = cmd.spawn();
}

/// Sign in through the browser: ask the server for a pairing, open the
/// sign-in page, and wait for the token. Nothing secret is in the URL.
pub fn browser_login(server: &str) -> Result<String, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(std::time::Duration::from_secs(20)))
        .build()
        .into();
    let mut res = agent
        .post(format!("{server}/api/device/start"))
        .send_json(serde_json::json!({}))
        .map_err(|e| format!("could not reach {server}: {e}"))?;
    let status = res.status();
    let body = res.body_mut().read_to_string().unwrap_or_default();
    if !status.is_success() {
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
    open_in_browser(url);

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(expires);
    while std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_secs(interval));
        let mut res = agent
            .post(format!("{server}/api/device/poll"))
            .send_json(serde_json::json!({ "device_code": device }))
            .map_err(|e| format!("could not reach {server}: {e}"))?;
        let status = res.status().as_u16();
        let body = res.body_mut().read_to_string().unwrap_or_default();
        match status {
            202 => continue,
            200 => {
                let v: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
                return v["token"]
                    .as_str()
                    .map(String::from)
                    .ok_or_else(|| "the server's reply was not understood".into());
            }
            _ => return Err(format!("sign-in failed: {}", body.trim())),
        }
    }
    Err("sign-in timed out. Run `ember login --browser` again.".into())
}

/// Best effort: the URL is printed too, so a failure here is fine.
pub fn open_in_browser(url: &str) {
    use std::process::{Command, Stdio};
    let mut cmd = if cfg!(target_os = "macos") {
        let mut c = Command::new("open");
        c.arg(url);
        c
    } else if cfg!(windows) {
        let mut c = Command::new("rundll32");
        c.args(["url.dll,FileProtocolHandler", url]);
        c
    } else {
        let mut c = Command::new("xdg-open");
        c.arg(url);
        c
    };
    let _ = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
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
                // Read the whole request. Closing with part of it unread makes
                // Windows reset the connection under the client.
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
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
