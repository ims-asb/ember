//! Sending daily totals to an Ember server. Only what `ember export` prints is sent.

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

pub fn send(cfg: &Config, payload: &serde_json::Value) -> Result<(), String> {
    post(cfg, "/api/sync", payload).map(|_| ())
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
