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
    let path = config_path()?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(cfg).expect("json");
    std::fs::write(&path, text).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

pub fn load_config() -> Result<Config, String> {
    let path = config_path()?;
    let text = std::fs::read_to_string(&path).map_err(|_| {
        "not logged in yet: run `ember login --server URL --token TOKEN`".to_string()
    })?;
    serde_json::from_str(&text).map_err(|e| format!("{} is damaged: {e}", path.display()))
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
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(std::time::Duration::from_secs(20)))
        .build()
        .into();
    let mut res = agent
        .post(format!("{}{path}", cfg.server))
        .header("Authorization", format!("Bearer {}", cfg.token))
        .send_json(payload)
        .map_err(|e| format!("could not reach {}: {e}", cfg.server))?;
    let status = res.status();
    let body = res.body_mut().read_to_string().unwrap_or_default();
    if status.is_success() {
        Ok(body)
    } else {
        Err(format!("server said {status}: {body}"))
    }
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

#[cfg(test)]
mod tests {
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
