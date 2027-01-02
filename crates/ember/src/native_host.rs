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
//! The answer has `"off":true` while Ember is paused or that project is excluded.
//! `{"type":"projects"}` lists recent project names for the popup. No URL,
//! title or page text can arrive: other fields are ignored, not stored.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use ember_core::{Event, EventKind};
use serde_json::{json, Value};

use crate::{control, setup, store};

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

/// What became of a tick.
#[derive(PartialEq)]
enum Tick {
    Logged,
    TooSoon,
    /// Ember is paused, or the project is excluded.
    Off,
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
    Ok(match ping(msg)? {
        Tick::Off => json!({"ok": true, "logged": false, "off": true}),
        tick => json!({"ok": true, "logged": tick == Tick::Logged}),
    })
}

/// The project of the newest event. The browser asks every minute, so this looks
/// at the end of the log before reading all of it.
fn last_project() -> Result<Option<String>, String> {
    let newest = store::recent(64 * 1024)?
        .into_iter()
        .rev()
        .find(|e| !e.kind.is_move());
    Ok(match newest {
        Some(e) => Some(e.project),
        None => store::load()?
            .into_iter()
            .rev()
            .find(|e| !e.event.kind.is_move())
            .map(|e| e.event.project),
    })
}

fn ping(msg: &Value) -> Result<Tick, String> {
    let now = store::now();
    let last = last_path()
        .ok()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| t.trim().parse().ok());
    if !judge(msg, now, last)? {
        return Ok(Tick::TooSoon);
    }
    let tool = tool_for(msg)?;
    let project = match requested_project(msg) {
        Some(p) => p,
        // A chat could be about anything, so it never guesses a project.
        None if tool != "browser" => return Err("pick a project for AI chats".into()),
        None => {
            last_project()?.ok_or("no project yet: use an AI tool or `ember event` once first")?
        }
    };
    let event = Event {
        ts: now,
        project,
        tool: tool.into(),
        kind: EventKind::TestRun,
        diff: None,
        session: None,
    };
    let kept = control::filter(&store::data_dir()?, vec![event], true)?;
    if kept.is_empty() {
        return Ok(Tick::Off);
    }
    store::append_all(kept)?;
    store::ensure_dir()?;
    store::write_private(&last_path()?, &now.to_string())?;
    Ok(Tick::Logged)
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

/// Whether a browser started us itself, with no `native-host` argument. That is
/// how it goes on Windows, where the manifest names `ember.exe` directly: a
/// batch-file wrapper would break on user names outside the console's code
/// page. Chrome and Edge pass the extension's origin (then `--parent-window`),
/// Firefox passes the manifest's path and then the extension's ID. Only our own
/// extension is recognised.
pub fn launched_by_browser(args: &[&str]) -> bool {
    let origin = format!("chrome-extension://{CHROME_EXTENSION_ID}/");
    match args {
        [first, ..] if *first == origin => true,
        [manifest, id, ..] => *id == FIREFOX_EXTENSION_ID && manifest.ends_with(".json"),
        _ => false,
    }
}

/// The manifest a browser reads to find us. Chromium browsers and Firefox name
/// the allowed extension differently.
fn manifest(path: &str, firefox: bool) -> String {
    let mut m = json!({
        "name": HOST_NAME,
        "description": "Ember browser time",
        "path": path,
        "type": "stdio",
    });
    if firefox {
        m["allowed_extensions"] = json!([FIREFOX_EXTENSION_ID]);
    } else {
        m["allowed_origins"] = json!([format!("chrome-extension://{CHROME_EXTENSION_ID}/")]);
    }
    m.to_string()
}

/// The native messaging manifests to write: (path, text).
pub fn manifests(home: &Path, wrapper: &str, mac: bool) -> Vec<(PathBuf, String)> {
    let file = format!("{HOST_NAME}.json");
    let chrome = manifest(wrapper, false);
    let firefox = manifest(wrapper, true);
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

/// On Windows a browser finds the manifest through a registry key, not a folder.
struct WindowsBrowser {
    /// Exists once the browser has been used.
    profile: PathBuf,
    /// Under `HKEY_CURRENT_USER`, so no administrator rights are needed.
    key: String,
    firefox: bool,
}

fn windows_browsers(local: &Path, roaming: &Path) -> Vec<WindowsBrowser> {
    [
        (local.join("Google").join("Chrome"), r"Google\Chrome", false),
        (local.join("Chromium"), "Chromium", false),
        (
            local.join("Microsoft").join("Edge"),
            r"Microsoft\Edge",
            false,
        ),
        (roaming.join("Mozilla"), "Mozilla", true),
    ]
    .into_iter()
    .map(|(profile, vendor, firefox)| WindowsBrowser {
        profile,
        key: format!(r"HKCU\Software\{vendor}\NativeMessagingHosts\{HOST_NAME}"),
        firefox,
    })
    .collect()
}

fn installed_windows_browsers() -> Result<Vec<WindowsBrowser>, String> {
    let var = |k: &str| {
        std::env::var_os(k)
            .map(PathBuf::from)
            .ok_or_else(|| format!("{k} isn't set"))
    };
    Ok(windows_browsers(&var("LOCALAPPDATA")?, &var("APPDATA")?))
}

/// The two manifest files Ember keeps in its own folder on Windows.
fn windows_manifest_path(firefox: bool) -> Result<PathBuf, String> {
    let kind = if firefox { "firefox" } else { "chrome" };
    Ok(store::data_dir()?.join(format!("native-host-{kind}.json")))
}

/// Run Windows' `reg.exe`, by full path so one lying next to `ember.exe` (in
/// Downloads, say) is never picked up.
fn reg(args: &[&str]) -> Result<std::process::Output, String> {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    std::process::Command::new(PathBuf::from(root).join("System32").join("reg.exe"))
        .args(args)
        .output()
        .map_err(|e| format!("cannot run reg.exe: {e}"))
}

fn setup_windows(write: bool) -> Result<(), String> {
    let found: Vec<WindowsBrowser> = installed_windows_browsers()?
        .into_iter()
        .filter(|b| b.profile.is_dir())
        .collect();
    if found.is_empty() {
        return Err("found no Chrome, Chromium, Edge or Firefox profile folder".into());
    }
    let exe = store::self_path();
    if write {
        store::ensure_dir()?;
    }
    for firefox in [false, true] {
        if !found.iter().any(|b| b.firefox == firefox) {
            continue;
        }
        let path = windows_manifest_path(firefox)?;
        let text = manifest(&exe, firefox);
        if write {
            store::write_private(&path, &text)?;
            println!("Wrote {}", path.display());
        } else {
            println!("Ember would write {}:\n\n{text}\n", path.display());
        }
    }
    for b in &found {
        let path = windows_manifest_path(b.firefox)?;
        let value = path.to_string_lossy();
        if !write {
            println!("and set the registry key {} to {value}", b.key);
            continue;
        }
        let out = reg(&["add", &b.key, "/ve", "/t", "REG_SZ", "/d", &value, "/f"])?;
        if !out.status.success() {
            return Err(format!(
                "cannot set {}: {}",
                b.key,
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        println!("Set {}", b.key);
    }
    if write {
        println!("{LOAD_HINT}");
    } else {
        println!("\nRun again with --write to install it.");
    }
    Ok(())
}

/// The Ember that browsers start, if `ember setup browser` was run.
pub fn program() -> Option<String> {
    if cfg!(windows) {
        return [false, true].into_iter().find_map(|firefox| {
            let text = std::fs::read_to_string(windows_manifest_path(firefox).ok()?).ok()?;
            let v: Value = serde_json::from_str(&text).ok()?;
            Some(v["path"].as_str()?.to_string())
        });
    }
    wrapped(&std::fs::read_to_string(store::data_dir().ok()?.join("native-host.sh")).ok()?)
}

/// The script browsers start on a Mac or Linux.
fn wrapper(exe: &str) -> String {
    format!("#!/bin/sh\nexec {} native-host \"$@\"\n", sh_quote(exe))
}

/// The program in a [`wrapper`].
fn wrapped(script: &str) -> Option<String> {
    let (_, rest) = script.split_once("exec '")?;
    let (exe, _) = rest.rsplit_once("' native-host ")?;
    Some(exe.replace("'\\''", "'"))
}

const LOAD_HINT: &str = "Now load the extension from the `extension/` folder (see extension/README.md) and tick the box in its popup.";

/// `ember setup browser --remove [--write]`. `Ok(false)` if there was nothing to
/// remove.
pub fn remove(write: bool) -> Result<bool, String> {
    let mut files = Vec::new();
    let mut keys = Vec::new();
    if cfg!(windows) {
        for firefox in [false, true] {
            let path = windows_manifest_path(firefox)?;
            if path.is_file() {
                files.push(path);
            }
        }
        // The registry isn't under the home folder, so only touch it when this
        // Ember folder shows that it wrote the keys.
        if !files.is_empty() {
            for b in installed_windows_browsers()? {
                if reg(&["query", &b.key])?.status.success() {
                    keys.push(b.key);
                }
            }
        }
    } else {
        let wrapper = store::data_dir()?.join("native-host.sh");
        files = manifests(
            &setup::home()?,
            &wrapper.to_string_lossy(),
            cfg!(target_os = "macos"),
        )
        .into_iter()
        .map(|(path, _)| path)
        .chain([wrapper])
        .filter(|p| p.is_file())
        .collect();
    }
    if files.is_empty() && keys.is_empty() {
        return Ok(false);
    }
    for key in &keys {
        if !write {
            println!("Ember would delete the registry key {key}.");
        } else if reg(&["delete", key, "/f"])?.status.success() {
            println!("Deleted {key}");
        } else {
            return Err(format!("cannot delete {key}"));
        }
    }
    for p in &files {
        if !write {
            println!("Ember would delete {}.", p.display());
        } else {
            std::fs::remove_file(p).map_err(|e| format!("cannot delete {}: {e}", p.display()))?;
            println!("Deleted {}", p.display());
        }
    }
    Ok(true)
}

/// `ember setup browser [--write]`.
pub fn setup(write: bool) -> Result<(), String> {
    if cfg!(windows) {
        return setup_windows(write);
    }
    let home = setup::home()?;
    let exe = store::self_path();
    let wrapper_path = store::data_dir()?.join("native-host.sh");
    let wrapper = wrapper(&exe);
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
    println!("{LOAD_HINT}");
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
    fn the_program_in_the_script_is_found_again() {
        for exe in ["/home/me/.local/bin/ember", "/home/o'brien/my apps/ember"] {
            assert_eq!(wrapped(&wrapper(exe)).as_deref(), Some(exe));
        }
        assert_eq!(wrapped("#!/bin/sh\necho mine\n"), None);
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
    fn only_our_extension_starts_the_host_without_a_subcommand() {
        let chrome = format!("chrome-extension://{CHROME_EXTENSION_ID}/");
        assert!(launched_by_browser(&[&chrome]));
        assert!(launched_by_browser(&[&chrome, "--parent-window=1234"]));
        assert!(launched_by_browser(&[
            r"C:\Users\a b\.ember\native-host-firefox.json",
            FIREFOX_EXTENSION_ID
        ]));
        assert!(!launched_by_browser(&[]));
        assert!(!launched_by_browser(&["report"]));
        assert!(!launched_by_browser(&["chrome-extension://someoneelse/"]));
        assert!(!launched_by_browser(&["receipt", FIREFOX_EXTENSION_ID]));
    }

    #[test]
    fn windows_keys_are_per_user_and_point_at_the_right_browser() {
        let all = windows_browsers(Path::new("local"), Path::new("roaming"));
        let keys: Vec<&str> = all.iter().map(|b| b.key.as_str()).collect();
        assert_eq!(
            keys,
            [
                r"HKCU\Software\Google\Chrome\NativeMessagingHosts\dev.ember.host",
                r"HKCU\Software\Chromium\NativeMessagingHosts\dev.ember.host",
                r"HKCU\Software\Microsoft\Edge\NativeMessagingHosts\dev.ember.host",
                r"HKCU\Software\Mozilla\NativeMessagingHosts\dev.ember.host",
            ]
        );
        assert_eq!(all.iter().filter(|b| b.firefox).count(), 1);
    }

    #[test]
    fn a_windows_path_survives_the_manifest() {
        let exe = r"C:\Users\Zoë 余\bin\ember.exe";
        for firefox in [false, true] {
            let m: Value = serde_json::from_str(&manifest(exe, firefox)).unwrap();
            assert_eq!(m["path"], exe);
            assert_eq!(m.get("allowed_extensions").is_some(), firefox);
            assert_eq!(m.get("allowed_origins").is_some(), !firefox);
        }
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
