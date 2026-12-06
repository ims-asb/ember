// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Stoke contributors. See LICENSE.

//! `stoke wakatime on|off|status`: point WakaTime/Hackatime editor plugins at
//! the Stoke server you are logged in to, and put the old settings back.
//!
//! Only `api_url` and `api_key` in `[settings]` of `~/.wakatime.cfg` are
//! touched. What they were before is saved in the Stoke data folder so `off`
//! can restore them exactly.

use std::path::PathBuf;

use crate::{setup, store, sync};

const BACKUP: &str = "wakatime-backup.json";

fn cfg_path() -> Result<PathBuf, String> {
    Ok(setup::home()?.join(".wakatime.cfg"))
}

/// The value of `key` in the `[settings]` section, if set.
fn get(text: &str, key: &str) -> Option<String> {
    let mut in_settings = false;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            in_settings = t == "[settings]";
        } else if in_settings {
            if let Some((k, v)) = t.split_once('=') {
                if k.trim() == key {
                    return Some(v.trim().to_string());
                }
            }
        }
    }
    None
}

/// `text` with `key` in `[settings]` set to `value`, or removed when `value`
/// is `None`. Everything else is kept as it was.
fn set(text: &str, key: &str, value: Option<&str>) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut in_settings = false;
    let mut seen_settings = false;
    let mut done = false;
    let mut insert_at: Option<usize> = None;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            if in_settings && !done {
                insert_at = Some(out.len());
            }
            in_settings = t == "[settings]";
            seen_settings |= in_settings;
            out.push(line.to_string());
            continue;
        }
        if in_settings {
            if let Some((k, _)) = t.split_once('=') {
                if k.trim() == key {
                    if let (Some(v), false) = (value, done) {
                        out.push(format!("{key} = {v}"));
                    }
                    done = true;
                    continue;
                }
            }
        }
        out.push(line.to_string());
    }
    if !done {
        if let Some(v) = value {
            let line = format!("{key} = {v}");
            if !seen_settings {
                if out.last().is_some_and(|l| !l.is_empty()) {
                    out.push(String::new());
                }
                out.push("[settings]".into());
                out.push(line);
            } else {
                let at = insert_at.unwrap_or(out.len());
                // keep the new line right after the last settings line
                let mut at = at;
                while at > 0 && out[at - 1].trim().is_empty() {
                    at -= 1;
                }
                out.insert(at, line);
            }
        }
    }
    let mut s = out.join("\n");
    s.push('\n');
    s
}

fn api_url(server: &str) -> String {
    format!("{}/api/hackatime/v1", server.trim_end_matches('/'))
}

pub fn run(rest: &[&str]) -> Result<(), String> {
    match rest {
        ["on"] => on(),
        ["off"] => off(),
        [] | ["status"] => status(),
        _ => Err("usage: stoke wakatime [on|off|status]".into()),
    }
}

fn on() -> Result<(), String> {
    let cfg = sync::load_config()?;
    let path = cfg_path()?;
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let url = api_url(&cfg.server);
    if get(&text, "api_url").as_deref() == Some(url.as_str()) {
        println!("Already on: editor plugins send to {}.", cfg.server);
        return Ok(());
    }
    let backup = serde_json::json!({
        "api_url": get(&text, "api_url"),
        "api_key": get(&text, "api_key"),
    });
    let dir = store::ensure_dir()?;
    store::write_private(&dir.join(BACKUP), &backup.to_string())?;
    let text = set(&text, "api_url", Some(&url));
    let text = set(&text, "api_key", Some(&cfg.token));
    store::write_private(&path, &text)?;
    println!(
        "On. WakaTime/Hackatime plugins now send heartbeats to {}.\nUndo with `stoke wakatime off`.",
        cfg.server
    );
    Ok(())
}

fn off() -> Result<(), String> {
    let path = cfg_path()?;
    let backup_path = store::data_dir()?.join(BACKUP);
    let Ok(raw) = std::fs::read_to_string(&backup_path) else {
        println!("Nothing to undo: `stoke wakatime on` was not run.");
        return Ok(());
    };
    let v: serde_json::Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let text = set(&text, "api_url", v["api_url"].as_str());
    let text = set(&text, "api_key", v["api_key"].as_str());
    store::write_private(&path, &text)?;
    let _ = std::fs::remove_file(&backup_path);
    println!("Off. Your earlier WakaTime settings are back.");
    Ok(())
}

fn status() -> Result<(), String> {
    let text = std::fs::read_to_string(cfg_path()?).unwrap_or_default();
    match (get(&text, "api_url"), sync::load_config()) {
        (Some(u), Ok(c)) if u == api_url(&c.server) => {
            println!("on: plugins send to {}", c.server)
        }
        (Some(u), _) => println!("off: plugins send to {u}"),
        (None, _) => println!("off: no api_url set in ~/.wakatime.cfg"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_settings_section_when_missing() {
        let s = set("", "api_url", Some("http://x"));
        assert_eq!(get(&s, "api_url").as_deref(), Some("http://x"));
        assert!(s.contains("[settings]"));
    }

    #[test]
    fn replaces_and_keeps_other_lines() {
        let t = "[settings]\ndebug = true\napi_url = old\n\n[other]\napi_url = keep\n";
        let s = set(t, "api_url", Some("new"));
        assert_eq!(get(&s, "api_url").as_deref(), Some("new"));
        assert!(s.contains("debug = true"));
        assert!(s.contains("[other]\napi_url = keep"));
    }

    #[test]
    fn inserts_inside_settings_not_after_other_section() {
        let t = "[settings]\ndebug = true\n\n[other]\nx = 1\n";
        let s = set(t, "api_key", Some("k"));
        assert_eq!(get(&s, "api_key").as_deref(), Some("k"));
        assert!(s.find("api_key").unwrap() < s.find("[other]").unwrap());
    }

    #[test]
    fn removes_a_key() {
        let t = "[settings]\napi_url = a\napi_key = b\n";
        let s = set(t, "api_url", None);
        assert_eq!(get(&s, "api_url"), None);
        assert_eq!(get(&s, "api_key").as_deref(), Some("b"));
    }

    #[test]
    fn on_then_off_restores_original() {
        let orig = "[settings]\napi_url = https://hackatime.hackclub.com/api/hackatime/v1\napi_key = old\n";
        let on = set(
            &set(orig, "api_url", Some("https://e/api/hackatime/v1")),
            "api_key",
            Some("tok"),
        );
        let off = set(
            &set(
                &on,
                "api_url",
                Some("https://hackatime.hackclub.com/api/hackatime/v1"),
            ),
            "api_key",
            Some("old"),
        );
        assert_eq!(off, orig);
    }
}
