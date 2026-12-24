// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! The browser extension's side of the local agent (`extension/`).
//!
//! Browsers start this program through "native messaging": messages arrive on
//! stdin and replies leave on stdout, each as a 4-byte length followed by JSON.
//! `{"type":"ping"}` means "a page the extension counts is in front of you and
//! you're active". It becomes one `test_run` event, at most once every 25
//! seconds whatever the page. With no `site` it is a localhost page (tool
//! `browser`, `project` optional). `"site":"chatgpt"` or `"claude"` is a web
//! chat (tool `chatgpt-web` or `claude-web`) and must name a `project`.
//! `{"type":"projects"}` lists recent project names for the popup. No URL,
//! title or page text can arrive: other fields are ignored, not stored.

use std::io::{Read, Write};
use std::path::PathBuf;

use ember_core::{Event, EventKind};
use serde_json::{json, Value};

use crate::{setup, store};

pub const HOST_NAME: &str = "dev.ember.host";
/// Fixed by the `key` in `extension/manifest.json`.
pub const CHROME_EXTENSION_ID: &str = "blnepbapkjfopcfcngdeiilbkcghdbop";
pub const FIREFOX_EXTENSION_ID: &str = "ember@ember.dev";
/// Ticks closer together than this are dropped.
const MIN_GAP_SECS: i64 = 25;
const MAX_MESSAGE: usize = 4096;
const MAX_PROJECT_BYTES: usize = 100;
const MAX_PROJECTS: usize = 20;

fn read_frame(r: &mut impl Read) -> Result<Option<Vec<u8>>, String> {
    let mut len = [0u8; 4];
    match r.read_exact(&mut len) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e.to_string()),
    }
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_MESSAGE {
        return Err("message too large".into());
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf).map_err(|e| e.to_string())?;
    Ok(Some(buf))
}

fn write_frame(w: &mut impl Write, v: &Value) -> Result<(), String> {
    let body = v.to_string();
    w.write_all(&(body.len() as u32).to_le_bytes())
        .and_then(|_| w.write_all(body.as_bytes()))
        .and_then(|_| w.flush())
        .map_err(|e| e.to_string())
}

/// A project name the extension asked for, if it's acceptable.
fn requested_project(msg: &Value) -> Option<String> {
    let p = msg.get("project")?.as_str()?.trim();
    (!p.is_empty() && p.len() <= MAX_PROJECT_BYTES && !p.chars().any(char::is_control))
        .then(|| p.to_string())
}

/// The tool a ping is logged under. Only these sites exist, so the browser
/// can't make up a tool name.
fn tool_for(msg: &Value) -> Result<&'static str, String> {
    match msg.get("site") {
        None => Ok("browser"),
        Some(s) => match s.as_str() {
            Some("chatgpt") => Ok("chatgpt-web"),
            Some("claude") => Ok("claude-web"),
            _ => Err("unknown site".into()),
        },
    }
}

/// Up to `MAX_PROJECTS` project names, most recently used first.
fn recent_projects<'a>(newest_first: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
    let mut names: Vec<&str> = Vec::new();
    for p in newest_first {
        if names.len() == MAX_PROJECTS {
            break;
        }
        if !names.contains(&p) {
            names.push(p);
        }
    }
    names
}

/// Decide what a message means. `Ok(None)` is a tick to ignore (too soon).
fn judge(msg: &Value, now: i64, last: Option<i64>) -> Result<bool, String> {
    if msg.get("type").and_then(Value::as_str) != Some("ping") {
        return Err("unknown message".into());
    }
    Ok(last.is_none_or(|l| now - l >= MIN_GAP_SECS || now < l))
}

fn last_path() -> Result<PathBuf, String> {
    Ok(store::data_dir()?.join("browser_last"))
}

fn handle(msg: &Value) -> Result<Value, String> {
    if msg.get("type").and_then(Value::as_str) == Some("projects") {
        let entries = store::load()?;
        let names = recent_projects(entries.iter().rev().map(|e| e.event.project.as_str()));
        return Ok(json!({"ok": true, "projects": names}));
    }
    Ok(json!({"ok": true, "logged": ping(msg)?}))
}

fn ping(msg: &Value) -> Result<bool, String> {
    let now = store::now();
    let last = last_path()
        .ok()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| t.trim().parse().ok());
    if !judge(msg, now, last)? {
        return Ok(false);
    }
    let tool = tool_for(msg)?;
    let project = match requested_project(msg) {
        Some(p) => p,
        // A chat could be about anything, so it never guesses a project.
        None if tool != "browser" => return Err("pick a project for AI chats".into()),
        None => store::load()?
            .iter()
            .rev()
            .find(|e| !e.event.kind.is_move())
            .map(|e| e.event.project.clone())
            .ok_or("no project yet: use an AI tool or `ember event` once first")?,
    };
    store::append(Event {
        ts: now,
        project,
        tool: tool.into(),
        kind: EventKind::TestRun,
        diff: None,
        session: None,
    })?;
    store::ensure_dir()?;
    store::write_private(&last_path()?, &now.to_string())?;
    Ok(true)
}

/// `ember native-host`: serve the browser until it closes the pipe.
pub fn serve() -> Result<(), String> {
    let mut stdin = std::io::stdin().lock();
    let mut stdout = std::io::stdout().lock();
    while let Some(bytes) = read_frame(&mut stdin)? {
        let reply = match serde_json::from_slice::<Value>(&bytes)
            .map_err(|_| "bad message".to_string())
            .and_then(|m| handle(&m))
        {
            Ok(reply) => reply,
            Err(e) => json!({"ok": false, "error": e}),
        };
        write_frame(&mut stdout, &reply)?;
    }
    Ok(())
}

/// The native messaging manifests to write: (path, text).
pub fn manifests(home: &std::path::Path, wrapper: &str, mac: bool) -> Vec<(PathBuf, String)> {
    let file = format!("{HOST_NAME}.json");
    let chrome = json!({
        "name": HOST_NAME,
        "description": "Ember browser time",
        "path": wrapper,
        "type": "stdio",
        "allowed_origins": [format!("chrome-extension://{CHROME_EXTENSION_ID}/")],
    })
    .to_string();
    let firefox = json!({
        "name": HOST_NAME,
        "description": "Ember browser time",
        "path": wrapper,
        "type": "stdio",
        "allowed_extensions": [FIREFOX_EXTENSION_ID],
    })
    .to_string();
    // (config folder that must already exist, folder to write into, manifest)
    let spots: Vec<(&str, &str, &String)> = if mac {
        vec![
            (
                "Library/Application Support/Google/Chrome",
                "Library/Application Support/Google/Chrome/NativeMessagingHosts",
                &chrome,
            ),
            (
                "Library/Application Support/Chromium",
                "Library/Application Support/Chromium/NativeMessagingHosts",
                &chrome,
            ),
            (
                "Library/Application Support/Microsoft Edge",
                "Library/Application Support/Microsoft Edge/NativeMessagingHosts",
                &chrome,
            ),
            (
                "Library/Application Support/Mozilla",
                "Library/Application Support/Mozilla/NativeMessagingHosts",
                &firefox,
            ),
        ]
    } else {
        vec![
            (
                ".config/google-chrome",
                ".config/google-chrome/NativeMessagingHosts",
                &chrome,
            ),
            (
                ".config/chromium",
                ".config/chromium/NativeMessagingHosts",
                &chrome,
            ),
            (
                ".config/microsoft-edge",
                ".config/microsoft-edge/NativeMessagingHosts",
                &chrome,
            ),
            (".mozilla", ".mozilla/native-messaging-hosts", &firefox),
        ]
    };
    spots
        .into_iter()
        .filter(|(exists, _, _)| home.join(exists).is_dir())
        .map(|(_, dir, text)| (home.join(dir).join(&file), text.clone()))
        .collect()
}

/// `ember setup browser [--write]`.
pub fn setup(write: bool) -> Result<(), String> {
    if cfg!(windows) {
        return Err("browser setup isn't supported on Windows yet".into());
    }
    let home = setup::home()?;
    let exe = store::self_path();
    let wrapper_path = store::data_dir()?.join("native-host.sh");
    let wrapper = format!("#!/bin/sh\nexec {} native-host \"$@\"\n", sh_quote(&exe));
    let list = manifests(
        &home,
        &wrapper_path.to_string_lossy(),
        cfg!(target_os = "macos"),
    );
    if list.is_empty() {
        return Err("found no Chrome, Chromium, Edge or Firefox profile folder".into());
    }
    if !write {
        println!("Ember would write {}:\n\n{wrapper}", wrapper_path.display());
        for (p, text) in &list {
            println!("and {}:\n\n{text}\n", p.display());
        }
        println!("Run again with --write to install it.");
        return Ok(());
    }
    store::ensure_dir()?;
    store::write_private(&wrapper_path, &wrapper)?;
    setup::make_executable(&wrapper_path)?;
    for (p, text) in &list {
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        std::fs::write(p, text).map_err(|e| format!("cannot write {}: {e}", p.display()))?;
        println!("Wrote {}", p.display());
    }
    println!("Now load the extension from the `extension/` folder (see extension/README.md) and tick the box in its popup.");
    Ok(())
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip_and_limit_size() {
        let mut buf = Vec::new();
        write_frame(&mut buf, &json!({"ok": true})).unwrap();
        let got = read_frame(&mut &buf[..]).unwrap().unwrap();
        assert_eq!(got, br#"{"ok":true}"#);
        assert_eq!(read_frame(&mut &[][..]).unwrap(), None);
        let big = (MAX_MESSAGE as u32 + 1).to_le_bytes();
        assert!(read_frame(&mut &big[..]).is_err());
    }

    #[test]
    fn pings_are_rate_limited_and_nothing_else_is_accepted() {
        let ping = json!({"type": "ping", "url": "http://localhost:3000/secret"});
        assert_eq!(judge(&ping, 1000, None), Ok(true));
        assert_eq!(judge(&ping, 1010, Some(1000)), Ok(false));
        assert_eq!(judge(&ping, 1030, Some(1000)), Ok(true));
        assert!(judge(&json!({"type": "x"}), 1, None).is_err());
        assert!(judge(&json!({}), 1, None).is_err());
    }

    #[test]
    fn only_known_sites_become_tools() {
        assert_eq!(tool_for(&json!({})), Ok("browser"));
        assert_eq!(tool_for(&json!({"site": "chatgpt"})), Ok("chatgpt-web"));
        assert_eq!(tool_for(&json!({"site": "claude"})), Ok("claude-web"));
        for bad in [json!("gemini"), json!("Claude"), json!(1), json!(null)] {
            assert!(tool_for(&json!({ "site": bad })).is_err());
        }
        for site in ["chatgpt", "claude"] {
            let tool = tool_for(&json!({ "site": site })).unwrap();
            assert!(ember_core::is_known_tool(tool) && ember_core::is_chat_tool(tool));
        }
    }

    #[test]
    fn recent_projects_are_unique_and_capped() {
        let log = ["b", "a", "b", "c"];
        assert_eq!(recent_projects(log.into_iter()), ["b", "a", "c"]);
        let many: Vec<String> = (0..50).map(|i| i.to_string()).collect();
        assert_eq!(
            recent_projects(many.iter().map(String::as_str)).len(),
            MAX_PROJECTS
        );
    }

    #[test]
    fn project_names_are_checked() {
        assert_eq!(
            requested_project(&json!({"project": " game "})),
            Some("game".into())
        );
        assert_eq!(requested_project(&json!({"project": ""})), None);
        assert_eq!(requested_project(&json!({"project": "a\nb"})), None);
        assert_eq!(
            requested_project(&json!({"project": "x".repeat(101)})),
            None
        );
        assert_eq!(requested_project(&json!({})), None);
    }

    #[test]
    fn manifests_only_for_browsers_that_exist() {
        let dir = std::env::temp_dir().join(format!("ember-nm-{}", std::process::id()));
        std::fs::create_dir_all(dir.join(".config/chromium")).unwrap();
        std::fs::create_dir_all(dir.join(".mozilla")).unwrap();
        let m = manifests(&dir, "/x/native-host.sh", false);
        assert_eq!(m.len(), 2);
        assert!(m[0].1.contains(CHROME_EXTENSION_ID));
        assert!(m[1].1.contains(FIREFOX_EXTENSION_ID));
        assert!(m[1]
            .0
            .ends_with(".mozilla/native-messaging-hosts/dev.ember.host.json"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
