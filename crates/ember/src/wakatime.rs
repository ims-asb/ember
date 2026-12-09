// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember wakatime on|off|status`: point WakaTime/Hackatime editor plugins at
//! the Ember server you are logged in to, and put the old settings back.
//!
//! Only `api_url` and `api_key` in `[settings]` of `~/.wakatime.cfg` are
//! touched. What they were before is saved in the Ember data folder so `off`
//! can restore them exactly.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::{setup, store, sync};

pub(crate) const BACKUP: &str = "wakatime-backup.json";

/// Where wakatime-cli reads its settings, in its own order: `$WAKATIME_HOME`,
/// then `~/.wakatime.cfg` if it exists, then the XDG file if it exists. When
/// neither file exists, `~/.wakatime.cfg` (older plugins read only that one).
fn cfg_path_for(wakatime_home: Option<OsString>, home: &Path, xdg: Option<OsString>) -> PathBuf {
    if let Some(wh) = wakatime_home.filter(|v| !v.is_empty()) {
        let wh = PathBuf::from(wh);
        let dir = match wh.strip_prefix("~") {
            Ok(rest) => home.join(rest),
            Err(_) => wh,
        };
        return dir.join(".wakatime.cfg");
    }
    let plain = home.join(".wakatime.cfg");
    if plain.exists() {
        return plain;
    }
    let base = match xdg.map(PathBuf::from) {
        Some(x) if x.is_absolute() => x,
        _ => home.join(".config"),
    };
    let xdg_file = base.join("wakatime").join("wakatime.cfg");
    if xdg_file.exists() {
        xdg_file
    } else {
        plain
    }
}

pub(crate) fn cfg_path() -> Result<PathBuf, String> {
    Ok(cfg_path_for(
        std::env::var_os("WAKATIME_HOME"),
        &setup::home()?,
        std::env::var_os("XDG_CONFIG_HOME"),
    ))
}

/// A missing file is empty. Any other read error is an error: a file we
/// could not read must never be overwritten.
fn read_cfg(path: &Path) -> Result<String, String> {
    match std::fs::read_to_string(path) {
        Ok(t) => Ok(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(format!(
            "Could not read {}: {e}. Nothing was changed.",
            path.display()
        )),
    }
}

/// Where editor time goes today.
#[derive(Debug, PartialEq)]
enum Target {
    Nobody,
    ThisServer,
    Host(String),
    Unknown,
}

/// The host part of a URL, with control characters removed.
pub(crate) fn host_of(url: &str) -> String {
    let t = url.trim();
    let t = t.split_once("://").map_or(t, |(_, r)| r);
    let h = t.split('/').next().unwrap_or("");
    h.chars().filter(|c| !c.is_control()).collect()
}

fn current_target(text: &str, server_url: &str, env_key: bool) -> Target {
    let url = get(text, "api_url").filter(|v| !v.is_empty());
    if url.as_deref() == Some(server_url) {
        return Target::ThisServer;
    }
    let set_nonempty = |k: &str| get(text, k).is_some_and(|v| !v.is_empty());
    if set_nonempty("import_cfg") || set_nonempty("api_key_vault_cmd") || env_key {
        return Target::Unknown;
    }
    match url {
        Some(u) => Target::Host(host_of(&u)),
        None if set_nonempty("api_key") => Target::Host("api.wakatime.com".into()),
        None => Target::Nobody,
    }
}

/// The value of `key` in the `[settings]` section, if set.
pub(crate) fn get(text: &str, key: &str) -> Option<String> {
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

pub(crate) fn api_url(server: &str) -> String {
    format!("{}/api/hackatime/v1", server.trim_end_matches('/'))
}

pub fn run(rest: &[&str]) -> Result<(), String> {
    let mut words: Vec<&str> = rest.to_vec();
    let yes = words.contains(&"--yes");
    words.retain(|w| *w != "--yes");
    match words.as_slice() {
        ["on"] => {
            let cfg = sync::load_config()?;
            store::ensure_dir()?;
            let env_key = std::env::var_os("WAKATIME_API_KEY").is_some_and(|v| !v.is_empty());
            on_at(&cfg_path()?, &store::data_dir()?, &cfg, yes, env_key).map(|m| println!("{m}"))
        }
        ["off"] if !yes => off_at(&cfg_path()?, &store::data_dir()?).map(|m| println!("{m}")),
        [] | ["status"] if !yes => {
            let cfg = sync::load_config().ok();
            println!(
                "{}",
                status_at(&cfg_path()?, &store::data_dir()?, cfg.as_ref())
            );
            if let Some(lines) = crate::hackatime::status_lines(cfg.as_ref()) {
                println!("{lines}");
            }
            Ok(())
        }
        _ => Err("usage: ember wakatime [on [--yes]|off|status]".into()),
    }
}

fn backup_host(dir: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(dir.join(BACKUP)).ok()?;
    let v: serde_json::Value = serde_json::from_str(&raw).ok()?;
    match (v["api_url"].as_str(), v["api_key"].as_str()) {
        (Some(u), _) if !u.is_empty() => Some(host_of(u)),
        (_, Some(k)) if !k.is_empty() => Some("api.wakatime.com".into()),
        _ => None,
    }
}

fn on_at(
    path: &Path,
    dir: &Path,
    cfg: &sync::Config,
    yes: bool,
    env_key: bool,
) -> Result<String, String> {
    let text = read_cfg(path)?;
    let url = api_url(&cfg.server);
    let here = host_of(&cfg.server);
    let target = current_target(&text, &url, env_key);
    let old_host = match &target {
        Target::Host(h) => Some(h.clone()),
        Target::Unknown => Some(String::new()),
        _ => None,
    };
    if let Some(h) = &old_host {
        if !yes {
            let from = if h.is_empty() {
                "not known (import_cfg, api_key_vault_cmd or WAKATIME_API_KEY is set)".to_string()
            } else {
                h.clone()
            };
            let gets = if h.is_empty() {
                "your old editor time target".to_string()
            } else {
                h.clone()
            };
            return Err(format!(
                "Nothing was changed.\nEditor time goes to: {from}\nAfter this: {here}. {gets} gets no new editor time.\nGo ahead: ember wakatime on --yes"
            ));
        }
    }
    if target == Target::ThisServer {
        if get(&text, "api_key").as_deref() == Some(cfg.token.as_str()) {
            return Ok(format!(
                "Already on: editor plugins send to {}.",
                cfg.server
            ));
        }
        let text = set(&text, "api_key", Some(&cfg.token));
        store::write_private(path, &text)?;
        return Ok("Key updated.".to_string());
    }
    // Keep the first backup: it holds the settings from before Ember.
    let backup_path = dir.join(BACKUP);
    if !backup_path.exists() {
        let backup = serde_json::json!({
            "api_url": get(&text, "api_url"),
            "api_key": get(&text, "api_key"),
        });
        store::write_private(&backup_path, &backup.to_string())?;
    }
    let text = set(&text, "api_url", Some(&url));
    let text = set(&text, "api_key", Some(&cfg.token));
    store::write_private(path, &text)?;
    let lost = match old_host {
        Some(h) if !h.is_empty() => format!(" {h} gets no new editor time."),
        Some(_) => " Your old editor time target gets no new editor time.".into(),
        None => String::new(),
    };
    Ok(format!(
        "On. Editor time goes to: {here}.{lost} Undo: ember wakatime off"
    ))
}

fn off_at(path: &Path, dir: &Path) -> Result<String, String> {
    let backup_path = dir.join(BACKUP);
    let raw = match std::fs::read_to_string(&backup_path) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok("Nothing to undo: `ember wakatime on` was not run.".into())
        }
        Err(e) => {
            return Err(format!(
                "Could not read {}: {e}. Nothing was changed.",
                backup_path.display()
            ))
        }
    };
    let v: serde_json::Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    let text = read_cfg(path)?;
    let text = set(&text, "api_url", v["api_url"].as_str());
    let text = set(&text, "api_key", v["api_key"].as_str());
    store::write_private(path, &text)?;
    let _ = std::fs::remove_file(&backup_path);
    Ok("Off. Your earlier WakaTime settings are back.".into())
}

fn status_at(path: &Path, dir: &Path, cfg: Option<&sync::Config>) -> String {
    let text = match read_cfg(path) {
        Ok(t) => t,
        Err(e) => return e,
    };
    let mut out = match (get(&text, "api_url"), cfg) {
        (Some(u), Some(c)) if u == api_url(&c.server) => {
            format!("on: plugins send to {}", c.server)
        }
        (Some(u), _) => format!("off: plugins send to {}", host_of(&u)),
        (None, _) => "off: no api_url set in the WakaTime config".into(),
    };
    if let Some(h) = backup_host(dir) {
        out.push_str(&format!(
            "\nEditor time before Ember: {h}. Undo: ember wakatime off"
        ));
    }
    out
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

    // --- on / off / status against temp folders ---

    const HT: &str = "[settings]\napi_url = https://hackatime.hackclub.com/api/hackatime/v1\napi_key = ht-secret\n";

    struct Env {
        _root: PathBuf,
        cfg: PathBuf,
        dir: PathBuf,
    }

    fn env(name: &str, text: Option<&str>) -> Env {
        let root = std::env::temp_dir().join(format!("ember-wk-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("data")).unwrap();
        let cfg = root.join(".wakatime.cfg");
        if let Some(t) = text {
            std::fs::write(&cfg, t).unwrap();
        }
        Env {
            dir: root.join("data"),
            cfg,
            _root: root,
        }
    }

    fn conf(server: &str, token: &str) -> sync::Config {
        sync::Config {
            server: server.into(),
            token: token.into(),
        }
    }

    #[test]
    fn another_host_needs_yes_and_changes_nothing() {
        let e = env("nohost", Some(HT));
        let c = conf("https://ember.example", "tok");
        let err = on_at(&e.cfg, &e.dir, &c, false, false).unwrap_err();
        assert!(err.contains("hackatime.hackclub.com"));
        assert!(err.contains("ember wakatime on --yes"));
        assert!(!err.contains("ht-secret"));
        assert_eq!(std::fs::read_to_string(&e.cfg).unwrap(), HT);
        assert!(!e.dir.join(BACKUP).exists());
        let msg = on_at(&e.cfg, &e.dir, &c, true, false).unwrap();
        assert!(msg.contains("hackatime.hackclub.com gets no new editor time"));
        assert!(e.dir.join(BACKUP).exists());
    }

    #[test]
    fn nobody_needs_no_yes() {
        let e = env("nobody", Some("[settings]\ndebug = true\n"));
        let c = conf("https://ember.example", "tok");
        on_at(&e.cfg, &e.dir, &c, false, false).unwrap();
        assert!(std::fs::read_to_string(&e.cfg).unwrap().contains("tok"));
    }

    #[test]
    fn key_without_url_warns_about_wakatime_com() {
        let e = env("wtcom", Some("[settings]\napi_key = k\n"));
        let c = conf("https://ember.example", "tok");
        let err = on_at(&e.cfg, &e.dir, &c, false, false).unwrap_err();
        assert!(err.contains("api.wakatime.com"));
    }

    #[test]
    fn import_cfg_or_env_key_warns() {
        let e = env("imp", Some("[settings]\nimport_cfg = ~/x.cfg\n"));
        let c = conf("https://ember.example", "tok");
        assert!(on_at(&e.cfg, &e.dir, &c, false, false)
            .unwrap_err()
            .contains("not known"));
        let e = env("envkey", Some("[settings]\ndebug = true\n"));
        assert!(on_at(&e.cfg, &e.dir, &c, false, true)
            .unwrap_err()
            .contains("not known"));
    }

    #[test]
    fn second_on_with_other_server_keeps_first_backup() {
        let e = env("backup", Some(HT));
        on_at(
            &e.cfg,
            &e.dir,
            &conf("https://a.example", "t1"),
            true,
            false,
        )
        .unwrap();
        on_at(
            &e.cfg,
            &e.dir,
            &conf("https://b.example", "t2"),
            true,
            false,
        )
        .unwrap();
        off_at(&e.cfg, &e.dir).unwrap();
        assert_eq!(std::fs::read_to_string(&e.cfg).unwrap(), HT);
    }

    #[test]
    fn already_on_and_rotated_key() {
        let e = env("rotate", Some(HT));
        let c = conf("https://ember.example", "t1");
        on_at(&e.cfg, &e.dir, &c, true, false).unwrap();
        let backup = std::fs::read_to_string(e.dir.join(BACKUP)).unwrap();
        assert!(on_at(&e.cfg, &e.dir, &c, false, false)
            .unwrap()
            .starts_with("Already on"));
        let c2 = conf("https://ember.example", "t2");
        assert_eq!(
            on_at(&e.cfg, &e.dir, &c2, false, false).unwrap(),
            "Key updated."
        );
        assert_eq!(
            get(&std::fs::read_to_string(&e.cfg).unwrap(), "api_key").as_deref(),
            Some("t2")
        );
        assert_eq!(std::fs::read_to_string(e.dir.join(BACKUP)).unwrap(), backup);
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_cfg_is_never_overwritten() {
        let e = env("nonutf", None);
        std::fs::write(&e.cfg, [0xff, 0xfe, 0x00]).unwrap();
        let c = conf("https://ember.example", "tok");
        assert!(on_at(&e.cfg, &e.dir, &c, true, false)
            .unwrap_err()
            .contains("Nothing was changed"));
        std::fs::write(e.dir.join(BACKUP), "{}").unwrap();
        assert!(off_at(&e.cfg, &e.dir).is_err());
        assert_eq!(std::fs::read(&e.cfg).unwrap(), vec![0xff, 0xfe, 0x00]);
        assert!(status_at(&e.cfg, &e.dir, None).contains("Could not read"));
    }

    #[test]
    fn status_shows_old_host_never_key() {
        let e = env("status", Some(HT));
        let c = conf("https://ember.example", "tok");
        on_at(&e.cfg, &e.dir, &c, true, false).unwrap();
        let s = status_at(&e.cfg, &e.dir, Some(&c));
        assert!(s.contains("Editor time before Ember: hackatime.hackclub.com"));
        assert!(!s.contains("ht-secret") && !s.contains("tok\n"));
    }

    #[test]
    fn config_path_order() {
        let root = std::env::temp_dir().join(format!("ember-wk-path-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".config/wakatime")).unwrap();
        // WAKATIME_HOME wins; empty is ignored; "~" expands.
        assert_eq!(
            cfg_path_for(Some("/w".into()), &root, None),
            PathBuf::from("/w/.wakatime.cfg")
        );
        assert_eq!(
            cfg_path_for(Some("~/w".into()), &root, None),
            root.join("w/.wakatime.cfg")
        );
        assert_eq!(
            cfg_path_for(Some("".into()), &root, None),
            root.join(".wakatime.cfg")
        );
        // only the XDG file exists: use it
        std::fs::write(root.join(".config/wakatime/wakatime.cfg"), "").unwrap();
        assert_eq!(
            cfg_path_for(None, &root, None),
            root.join(".config/wakatime/wakatime.cfg")
        );
        // the home file wins once it exists
        std::fs::write(root.join(".wakatime.cfg"), "").unwrap();
        assert_eq!(cfg_path_for(None, &root, None), root.join(".wakatime.cfg"));
        // nothing exists: home file
        let empty = root.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        assert_eq!(
            cfg_path_for(None, &empty, None),
            empty.join(".wakatime.cfg")
        );
    }
}
