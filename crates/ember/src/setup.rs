// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Installing Ember's hooks into AI tools and git.
//!
//! Every installer merges into what is already there instead of replacing it,
//! keeps a backup of the file it changes, and is safe to run twice.

use std::ffi::OsString;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use crate::logread::env_dir;

/// Forward slashes work everywhere hooks run (cmd, PowerShell, Git Bash, sh),
/// while backslashes can be eaten by sh on Windows.
fn portable(exe: &str) -> String {
    exe.replace('\\', "/")
}

fn quoted_cmd(exe: &str, tool: &str) -> String {
    format!("\"{}\" hook {tool}", portable(exe))
}

/// PowerShell reads a quoted path as a string, not a program, unless `&` says
/// to run it.
fn powershell_cmd(exe: &str, tool: &str) -> String {
    format!("& {}", quoted_cmd(exe, tool))
}

/// The command written for `tool`. On Windows Gemini CLI and Qwen Code run
/// hooks with PowerShell; the others take the quoted path as it is.
fn hook_cmd(exe: &str, tool: &str) -> String {
    if cfg!(windows) && matches!(tool, "gemini" | "qwen") {
        powershell_cmd(exe, tool)
    } else {
        quoted_cmd(exe, tool)
    }
}

/// Whether `command` is exactly the shape Ember writes: `"<path>" hook <tool>`.
/// A user's own wrapper script that merely mentions it does not match.
fn is_ember_command(command: &str, tool: &str) -> bool {
    ember_program(command, tool).is_some()
}

/// The program such a command runs.
fn ember_program<'a>(command: &'a str, tool: &str) -> Option<&'a str> {
    command
        .strip_prefix("& ")
        .unwrap_or(command)
        .strip_prefix('"')?
        .strip_suffix(tool)?
        .strip_suffix("\" hook ")
        .filter(|path| !path.is_empty() && !path.contains('"'))
}

/// Point every existing Ember command for `tool` at `cmd` (the binary may have
/// moved since the last install). Returns whether any was found.
fn refresh_commands(v: &mut Value, tool: &str, cmd: &str) -> bool {
    match v {
        Value::Object(map) => {
            let mut found = false;
            if let Some(Value::String(c)) = map.get_mut("command") {
                if is_ember_command(c, tool) {
                    *c = cmd.to_string();
                    found = true;
                }
            }
            for child in map.values_mut() {
                found |= refresh_commands(child, tool, cmd);
            }
            found
        }
        Value::Array(items) => items.iter_mut().fold(false, |found, item| {
            refresh_commands(item, tool, cmd) | found
        }),
        _ => false,
    }
}

/// Set `key` on every Ember hook entry for `tool`.
fn set_on_ember_entries(v: &mut Value, tool: &str, key: &str, value: &str) {
    match v {
        Value::Object(map) => {
            let ours = map
                .get("command")
                .and_then(Value::as_str)
                .is_some_and(|c| is_ember_command(c, tool));
            if ours {
                map.insert(key.into(), value.into());
            }
            for child in map.values_mut() {
                set_on_ember_entries(child, tool, key, value);
            }
        }
        Value::Array(items) => {
            for item in items {
                set_on_ember_entries(item, tool, key, value);
            }
        }
        _ => {}
    }
}

/// `text` without the byte-order mark some Windows programs put in front.
fn no_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

fn parse_object(existing: Option<&str>, what: &str) -> Result<Map<String, Value>, String> {
    match existing.map(|t| no_bom(t).trim()) {
        None | Some("") => Ok(Map::new()),
        Some(text) => match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(m)) => Ok(m),
            Ok(_) => Err(format!("{what} is not a JSON object; not touching it")),
            Err(e) => Err(format!("{what} is not valid JSON ({e}); not touching it")),
        },
    }
}

/// Days of transcripts Claude Code keeps (its default is 30). Ember reads them.
const CLAUDE_KEEP_DAYS: u64 = 365;

/// The `cleanupPeriodDays` to add, only when the person has not set one. A value
/// they chose (even a short one) is theirs and is never changed.
fn claude_keep_days_change(root: &Map<String, Value>) -> Option<u64> {
    (!root.contains_key("cleanupPeriodDays")).then_some(CLAUDE_KEEP_DAYS)
}

/// The one-line notice about Claude Code's transcript retention, or None when
/// there is nothing to say. Printed by setup before anything is written.
pub fn claude_keep_days_note(existing: Option<&str>) -> Option<String> {
    let root = parse_object(existing, "Claude Code settings").ok()?;
    if claude_keep_days_change(&root).is_some() {
        return Some(format!(
            "Also sets cleanupPeriodDays to {CLAUDE_KEEP_DAYS} so Claude Code keeps your transcripts past 30 days."
        ));
    }
    let days = root.get("cleanupPeriodDays")?.as_u64()?;
    (days < CLAUDE_KEEP_DAYS).then(|| {
        format!(
            "Your cleanupPeriodDays is {days}, so Ember can read back {days} days. Not changed; raise it in ~/.claude/settings.json to keep more."
        )
    })
}

/// The first Claude Code with an `Interrupt` hook. Older versions complain
/// about hook names they don't know, or skip the whole settings file.
const CLAUDE_TURN_HOOKS_SINCE: (u64, u64, u64) = (2, 1, 335);

/// Whether the Claude Code used under `home` has every hook in
/// [`CLAUDE_TURN_HOOKS`], from the version it notes in `~/.claude.json`. Before
/// its first start there is no note, so the installed program is asked.
pub fn claude_has_turn_hooks(home: &Path) -> bool {
    turn_hooks_with(home, std::env::var_os("PATH"))
}

fn turn_hooks_with(home: &Path, path: Option<OsString>) -> bool {
    noted_claude_version(home)
        .or_else(|| installed_claude_version(home, path))
        .is_some_and(|v| v >= CLAUDE_TURN_HOOKS_SINCE)
}

/// `2.1.335`, with anything after a space left out.
fn parse_version(text: &str) -> Option<(u64, u64, u64)> {
    let mut parts = text
        .split_whitespace()
        .next()?
        .split('.')
        .map(|n| n.parse::<u64>().ok());
    Some((parts.next()??, parts.next()??, parts.next()??))
}

fn noted_claude_version(home: &Path) -> Option<(u64, u64, u64)> {
    let text = fs::read_to_string(home.join(".claude.json")).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    parse_version(v.get("lastReleaseNotesSeen")?.as_str()?)
}

/// What `claude --version` says, for the first `claude` on `PATH` or where its
/// installers put it (the desktop app is not started with your `PATH`).
fn installed_claude_version(home: &Path, path: Option<OsString>) -> Option<(u64, u64, u64)> {
    let dirs = path
        .iter()
        .flat_map(std::env::split_paths)
        // A relative entry would run whatever is in the folder you're in.
        .filter(|d| d.is_absolute())
        .chain([
            home.join(".local").join("bin"),
            home.join(".claude").join("local"),
        ]);
    let names: &[&str] = if cfg!(windows) {
        &["claude.exe", "claude.cmd"]
    } else {
        &["claude"]
    };
    let claude = dirs
        .flat_map(|d| names.iter().map(move |n| d.join(n)))
        .find(|p| p.is_file())?;
    version_of(&claude, Duration::from_secs(5))
}

/// The version `program --version` prints, giving up after `wait`.
fn version_of(program: &Path, wait: Duration) -> Option<(u64, u64, u64)> {
    let mut cmd = crate::store::outside(program);
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // The desktop app runs this too: no console window may flash up.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().ok()?;
    let start = Instant::now();
    loop {
        match child.try_wait().ok()? {
            Some(status) if status.success() => break,
            Some(_) => return None,
            None if start.elapsed() < wait => std::thread::sleep(Duration::from_millis(20)),
            None => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut text = String::new();
    child.stdout.take()?.read_to_string(&mut text).ok()?;
    parse_version(&text)
}

/// Hooks that say when Claude stopped without a normal `Stop`: it asked you
/// something, you interrupted it, the turn failed, or you closed it. `PermissionRequest`
/// matches `*` because naming `ExitPlanMode` changes how `/plan` works.
const CLAUDE_TURN_HOOKS: &[(&str, bool)] = &[
    ("PermissionRequest", true),
    ("Interrupt", false),
    ("StopFailure", false),
    ("SessionEnd", false),
];

/// Whether Ember is in the text of `~/.claude/settings.json` but not on all of
/// [`CLAUDE_TURN_HOOKS`].
pub fn claude_turn_hooks_missing(text: &str) -> bool {
    let Ok(v) = serde_json::from_str::<Value>(text) else {
        return false;
    };
    let has = |event: &str| {
        let mut commands = Vec::new();
        collect_commands(&v["hooks"][event], &mut commands);
        commands.iter().any(|c| is_ember_command(c, "claude-code"))
    };
    has("Stop") && !CLAUDE_TURN_HOOKS.iter().all(|(event, _)| has(event))
}

/// Whether Ember is in the text of this tool's hooks file, but was set up
/// before it listened to `Notification` (how these say they asked you something)
/// and `SessionEnd` (you closed them).
pub fn notification_hook_missing(text: &str, tool: &str) -> bool {
    let Ok(v) = serde_json::from_str::<Value>(text) else {
        return false;
    };
    let has = |v: &Value| {
        let mut commands = Vec::new();
        collect_commands(v, &mut commands);
        commands.iter().any(|c| is_ember_command(c, tool))
    };
    has(&v)
        && !["Notification", "SessionEnd"]
            .iter()
            .all(|event| has(&v["hooks"][*event]))
}

/// Merge Ember's hooks into the text of `~/.claude/settings.json`.
/// `turn_hooks`: also the ones only newer versions have (see
/// [`claude_has_turn_hooks`]).
pub fn merge_claude_settings(
    existing: Option<&str>,
    exe: &str,
    turn_hooks: bool,
) -> Result<String, String> {
    let mut root = parse_object(existing, "Claude Code settings")?;
    if let Some(days) = claude_keep_days_change(&root) {
        root.insert("cleanupPeriodDays".into(), json!(days));
    }
    let hooks = root.entry("hooks").or_insert_with(|| json!({}));
    let hooks = hooks
        .as_object_mut()
        .ok_or("the \"hooks\" entry in Claude Code settings is not an object")?;
    let cmd = hook_cmd(exe, "claude-code");
    let newer = if turn_hooks { CLAUDE_TURN_HOOKS } else { &[] };
    let always = [
        ("UserPromptSubmit", false),
        ("Stop", false),
        ("PostToolUse", true),
    ];
    for &(event, matcher) in always.iter().chain(newer) {
        let list = hooks.entry(event).or_insert_with(|| json!([]));
        let list = list
            .as_array_mut()
            .ok_or(format!("Claude Code hooks.{event} is not a list"))?;
        if list.iter_mut().fold(false, |found, v| {
            refresh_commands(v, "claude-code", &cmd) | found
        }) {
            continue;
        }
        let mut group = json!({ "hooks": [{ "type": "command", "command": cmd }] });
        if matcher {
            group["matcher"] = json!("*");
        }
        list.push(group);
    }
    Ok(serde_json::to_string_pretty(&Value::Object(root)).expect("json") + "\n")
}

/// Merge Ember's hooks into the text of `~/.cursor/hooks.json`.
pub fn merge_cursor_hooks(existing: Option<&str>, exe: &str) -> Result<String, String> {
    let mut root = parse_object(existing, "Cursor hooks.json")?;
    root.entry("version").or_insert(json!(1));
    let hooks = root.entry("hooks").or_insert_with(|| json!({}));
    let hooks = hooks
        .as_object_mut()
        .ok_or("the \"hooks\" entry in Cursor hooks.json is not an object")?;
    let cmd = hook_cmd(exe, "cursor");
    for event in ["beforeSubmitPrompt", "stop", "afterFileEdit", "sessionEnd"] {
        let list = hooks.entry(event).or_insert_with(|| json!([]));
        let list = list
            .as_array_mut()
            .ok_or(format!("Cursor hooks.{event} is not a list"))?;
        let found = list.iter_mut().fold(false, |found, v| {
            refresh_commands(v, "cursor", &cmd) | found
        });
        if !found {
            list.push(json!({ "command": cmd }));
        }
    }
    Ok(serde_json::to_string_pretty(&Value::Object(root)).expect("json") + "\n")
}

/// Merge Ember's hooks into the text of a Copilot hooks file
/// (`~/.copilot/hooks/ember.json`, read by VS Code and Copilot CLI).
pub fn merge_copilot_hooks(existing: Option<&str>, exe: &str) -> Result<String, String> {
    let mut root = parse_object(existing, "Copilot hooks file")?;
    root.entry("version").or_insert(json!(1));
    let hooks = root.entry("hooks").or_insert_with(|| json!({}));
    let hooks = hooks
        .as_object_mut()
        .ok_or("the \"hooks\" entry in the Copilot hooks file is not an object")?;
    let cmd = hook_cmd(exe, "copilot");
    // PascalCase names make Copilot send `hook_event_name` in each payload.
    for event in [
        "UserPromptSubmit",
        "Stop",
        "PostToolUse",
        "Notification",
        "SessionEnd",
    ] {
        let list = hooks.entry(event).or_insert_with(|| json!([]));
        let list = list
            .as_array_mut()
            .ok_or(format!("Copilot hooks.{event} is not a list"))?;
        let found = list.iter_mut().fold(false, |found, v| {
            refresh_commands(v, "copilot", &cmd) | found
        });
        if !found {
            list.push(json!({ "type": "command", "command": cmd, "timeoutSec": 10 }));
        }
    }
    // Copilot CLI runs `powershell` on Windows, where the quoted path alone
    // does nothing; VS Code reads the same field.
    let mut root = Value::Object(root);
    if cfg!(windows) {
        let ps = powershell_cmd(exe, "copilot");
        set_on_ember_entries(&mut root, "copilot", "powershell", &ps);
    }
    Ok(serde_json::to_string_pretty(&root).expect("json") + "\n")
}

/// Merge Ember's hooks into the text of `~/.gemini/settings.json`.
pub fn merge_gemini_settings(existing: Option<&str>, exe: &str) -> Result<String, String> {
    let mut root = parse_object(existing, "Gemini CLI settings")?;
    let hooks = root.entry("hooks").or_insert_with(|| json!({}));
    let hooks = hooks
        .as_object_mut()
        .ok_or("the \"hooks\" entry in Gemini CLI settings is not an object")?;
    let cmd = hook_cmd(exe, "gemini");
    for event in [
        "BeforeAgent",
        "AfterAgent",
        "AfterTool",
        "Notification",
        "SessionEnd",
    ] {
        let list = hooks.entry(event).or_insert_with(|| json!([]));
        let list = list
            .as_array_mut()
            .ok_or(format!("Gemini hooks.{event} is not a list"))?;
        let found = list.iter_mut().fold(false, |found, v| {
            refresh_commands(v, "gemini", &cmd) | found
        });
        if !found {
            list.push(json!({
                "matcher": "*",
                "hooks": [{ "name": "ember", "type": "command", "command": cmd, "timeout": 5000 }]
            }));
        }
    }
    Ok(serde_json::to_string_pretty(&Value::Object(root)).expect("json") + "\n")
}

/// Merge Ember's hooks into the text of `~/.qwen/settings.json`.
pub fn merge_qwen_settings(existing: Option<&str>, exe: &str) -> Result<String, String> {
    let mut root = parse_object(existing, "Qwen Code settings")?;
    let hooks = root.entry("hooks").or_insert_with(|| json!({}));
    let hooks = hooks
        .as_object_mut()
        .ok_or("the \"hooks\" entry in Qwen Code settings is not an object")?;
    let cmd = hook_cmd(exe, "qwen");
    for event in [
        "UserPromptSubmit",
        "Stop",
        "PostToolUse",
        "Notification",
        "SessionEnd",
    ] {
        let list = hooks.entry(event).or_insert_with(|| json!([]));
        let list = list
            .as_array_mut()
            .ok_or(format!("Qwen Code hooks.{event} is not a list"))?;
        let found = list
            .iter_mut()
            .fold(false, |found, v| refresh_commands(v, "qwen", &cmd) | found);
        if !found {
            list.push(json!({
                "matcher": "*",
                "hooks": [{ "name": "ember", "type": "command", "command": cmd, "timeout": 10 }]
            }));
        }
    }
    let mut root = Value::Object(root);
    if cfg!(windows) {
        set_on_ember_entries(&mut root, "qwen", "shell", "powershell");
    }
    Ok(serde_json::to_string_pretty(&root).expect("json") + "\n")
}

/// Junie's home folder: `$JUNIE_HOME`, else `~/.junie`.
pub fn junie_home(home: &Path) -> PathBuf {
    match std::env::var_os("JUNIE_HOME").filter(|v| !v.is_empty()) {
        Some(j) => PathBuf::from(j),
        None => home.join(".junie"),
    }
}

/// Merge Ember's hooks into the text of Junie CLI's `~/.junie/config.json`.
/// No `matcher` is set: Junie reads it as a regex, and leaving it out matches
/// every tool and session source.
pub fn merge_junie_config(existing: Option<&str>, exe: &str) -> Result<String, String> {
    let mut root = parse_object(existing, "Junie config.json")?;
    let hooks = root.entry("hooks").or_insert_with(|| json!({}));
    let hooks = hooks
        .as_object_mut()
        .ok_or("the \"hooks\" entry in Junie config.json is not an object")?;
    let cmd = hook_cmd(exe, "junie");
    for event in ["SessionStart", "UserPromptSubmit", "Stop", "PostToolUse"] {
        let list = hooks.entry(event).or_insert_with(|| json!([]));
        let list = list
            .as_array_mut()
            .ok_or(format!("Junie hooks.{event} is not a list"))?;
        let found = list
            .iter_mut()
            .fold(false, |found, v| refresh_commands(v, "junie", &cmd) | found);
        if !found {
            list.push(json!({ "hooks": [{ "type": "command", "command": cmd, "timeout": 10 }] }));
        }
    }
    Ok(serde_json::to_string_pretty(&Value::Object(root)).expect("json") + "\n")
}

/// Merge Ember's hooks into the text of `~/.factory/settings.json` (Factory
/// Droid). Same shape as Claude Code's hooks.
pub fn merge_droid_settings(existing: Option<&str>, exe: &str) -> Result<String, String> {
    let mut root = parse_object(existing, "Droid settings")?;
    let hooks = root.entry("hooks").or_insert_with(|| json!({}));
    let hooks = hooks
        .as_object_mut()
        .ok_or("the \"hooks\" entry in Droid settings is not an object")?;
    let cmd = hook_cmd(exe, "droid");
    for event in ["UserPromptSubmit", "Stop", "PostToolUse"] {
        let list = hooks.entry(event).or_insert_with(|| json!([]));
        let list = list
            .as_array_mut()
            .ok_or(format!("Droid hooks.{event} is not a list"))?;
        let found = list
            .iter_mut()
            .fold(false, |found, v| refresh_commands(v, "droid", &cmd) | found);
        if !found {
            let mut group =
                json!({ "hooks": [{ "type": "command", "command": cmd, "timeout": 10 }] });
            if event == "PostToolUse" {
                group["matcher"] = json!("*");
            }
            list.push(group);
        }
    }
    Ok(serde_json::to_string_pretty(&Value::Object(root)).expect("json") + "\n")
}

/// Merge Ember's hooks into the text of Windsurf's `~/.codeium/windsurf/hooks.json`.
pub fn merge_windsurf_hooks(existing: Option<&str>, exe: &str) -> Result<String, String> {
    let mut root = parse_object(existing, "Windsurf hooks.json")?;
    let hooks = root.entry("hooks").or_insert_with(|| json!({}));
    let hooks = hooks
        .as_object_mut()
        .ok_or("the \"hooks\" entry in Windsurf hooks.json is not an object")?;
    let cmd = hook_cmd(exe, "windsurf");
    for event in [
        "pre_user_prompt",
        "post_cascade_response",
        "post_write_code",
        "post_run_command",
    ] {
        let list = hooks.entry(event).or_insert_with(|| json!([]));
        let list = list
            .as_array_mut()
            .ok_or(format!("Windsurf hooks.{event} is not a list"))?;
        let found = list.iter_mut().fold(false, |found, v| {
            refresh_commands(v, "windsurf", &cmd) | found
        });
        if !found {
            list.push(json!({ "command": cmd }));
        }
    }
    Ok(serde_json::to_string_pretty(&Value::Object(root)).expect("json") + "\n")
}

/// Where Windsurf reads user-level hooks.
pub fn windsurf_hooks_path() -> Result<PathBuf, String> {
    Ok(home()?.join(".codeium").join("windsurf").join("hooks.json"))
}

/// Merge Ember's hooks into the text of Antigravity's `~/.gemini/config/hooks.json`.
/// Everything lives under one hook named `ember`; other hooks, and an
/// `"enabled": false` the user set on ours, are left alone.
pub fn merge_antigravity_hooks(existing: Option<&str>, exe: &str) -> Result<String, String> {
    let mut root = parse_object(existing, "Antigravity hooks.json")?;
    let ours = root.entry("ember").or_insert_with(|| json!({}));
    let ours = ours
        .as_object_mut()
        .ok_or("the \"ember\" entry in Antigravity hooks.json is not an object; not touching it")?;
    let cmd = hook_cmd(exe, "antigravity");
    let handler = json!({ "type": "command", "command": cmd, "timeout": 10 });
    // Events without a matcher take a flat list of handlers; PostToolUse nests.
    ours.insert("PreInvocation".into(), json!([handler.clone()]));
    ours.insert(
        "PostToolUse".into(),
        json!([{ "matcher": "*", "hooks": [handler.clone()] }]),
    );
    ours.insert("Stop".into(), json!([handler]));
    Ok(serde_json::to_string_pretty(&Value::Object(root)).expect("json") + "\n")
}

const OPENCODE_MARKER: &str = "// Added by Ember";

/// The text of Ember's opencode plugin. `existing` is only checked so a
/// plugin file of the user's own is never overwritten.
pub fn opencode_plugin(existing: Option<&str>, exe: &str) -> Result<String, String> {
    if let Some(old) = existing {
        if !old.trim().is_empty() && !old.starts_with(OPENCODE_MARKER) {
            return Err(
                "an opencode plugin named ember.js exists and is not Ember's; not touching it"
                    .into(),
            );
        }
    }
    let exe = serde_json::to_string(&portable(exe)).expect("json");
    Ok(include_str!("opencode_plugin.js").replace("__EMBER_EXE__", &exe))
}

/// The text of Ember's Kilo Code plugin. Kilo's command line is built on
/// opencode and loads the same plugin from its own folder.
pub fn kilo_plugin(existing: Option<&str>, exe: &str) -> Result<String, String> {
    Ok(opencode_plugin(existing, exe)?.replace(r#"["hook", "opencode"]"#, r#"["hook", "kilo"]"#))
}

/// The text of Ember's Amp plugin. `existing` is only checked so a plugin file
/// of the user's own is never overwritten.
pub fn amp_plugin(existing: Option<&str>, exe: &str) -> Result<String, String> {
    if let Some(old) = existing {
        if !old.trim().is_empty() && !old.starts_with(OPENCODE_MARKER) {
            return Err(
                "an Amp plugin named ember.js exists and is not Ember's; not touching it".into(),
            );
        }
    }
    let exe = serde_json::to_string(&portable(exe)).expect("json");
    Ok(include_str!("amp_plugin.js").replace("__EMBER_EXE__", &exe))
}

/// Where Antigravity reads user-level hooks.
pub fn antigravity_hooks_path() -> Result<PathBuf, String> {
    Ok(home()?.join(".gemini").join("config").join("hooks.json"))
}

/// A settings folder the person moved. Unit tests work in a made-up home and
/// must never reach the real folder of whoever runs them.
fn moved_to(var: &str) -> Option<PathBuf> {
    env_dir(var).filter(|_| !cfg!(test))
}

/// Where opencode, Kilo and Amp keep their settings folder: `$XDG_CONFIG_HOME`,
/// else `~/.config`.
fn config_home(home: &Path) -> PathBuf {
    moved_to("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"))
}

/// The settings folder of a tool that lets you move it, wherever it is now.
pub fn tool_folder(home: &Path, tool: &str) -> Option<PathBuf> {
    Some(match tool {
        "claude-code" => moved_to("CLAUDE_CONFIG_DIR").unwrap_or_else(|| home.join(".claude")),
        "copilot" => moved_to("COPILOT_HOME").unwrap_or_else(|| home.join(".copilot")),
        "junie" => junie_home(home),
        "opencode" | "kilo" | "amp" => config_home(home).join(tool),
        _ => return None,
    })
}

const COMMIT_TAIL: &str = " event commit --tool git >/dev/null 2>&1 || true";

/// Wrap a path in single quotes for sh. A `'` inside becomes `'\''`, so the
/// path can never end the quotes or run anything (`$`, backticks and `"` are
/// plain text inside single quotes).
fn sh_quote(path: &str) -> String {
    format!("'{}'", path.replace('\'', "'\\''"))
}

/// Whether a hook line is exactly Ember's own line (quoted path, then our tail),
/// so a user's own line that mentions `event commit` is never rewritten.
fn is_ember_hook_line(line: &str) -> bool {
    let line = line.trim();
    line.strip_suffix(COMMIT_TAIL)
        .is_some_and(|path| path.starts_with('\'') || path.starts_with('"'))
}

/// The text of a git `post-commit` hook with Ember's line added.
pub fn merge_post_commit(existing: Option<&str>, exe: &str) -> String {
    let line = post_commit_line(exe);
    match existing {
        // Already installed: take ours out and put it back, so the line is
        // fresh if the binary moved, and an older install that sat after
        // their `exit` moves up to where it runs.
        Some(text) if text.lines().any(is_ember_hook_line) => match remove_post_commit(text) {
            Removal::Rewrite(theirs) => merge_post_commit(Some(&theirs), exe),
            _ => merge_post_commit(None, exe),
        },
        // Ours goes right after their `#!` line, not at the end: a hook that
        // ends in `exit` or `exec` (Husky 9's stubs do) would never reach it.
        Some(text) if !text.trim().is_empty() => {
            let (shebang, rest) = match text.split_once('\n') {
                Some((first, rest)) if first.starts_with("#!") => (first, rest),
                None if text.starts_with("#!") => (text, ""),
                _ => ("", text),
            };
            let mut out = String::new();
            if !shebang.is_empty() {
                out.push_str(shebang);
                out.push('\n');
            }
            out.push_str("# Added by Ember: log this commit as your own work.\n");
            out.push_str(&line);
            out.push('\n');
            if !rest.trim().is_empty() {
                out.push_str(rest.trim_end());
                out.push('\n');
            }
            out
        }
        _ => format!("#!/bin/sh\n# Added by Ember: log this commit as your own work.\n{line}\n"),
    }
}

/// The line Ember adds to a `post-commit` hook, for someone adding it by hand.
pub fn post_commit_line(exe: &str) -> String {
    format!("{}{COMMIT_TAIL}", sh_quote(&portable(exe)))
}

/// Whether git would run this hook with a shell that understands Ember's line.
/// A hook with no `#!` line is run with `sh`; one that names Python, Ruby,
/// Node or any other interpreter would choke on it.
pub fn is_shell_hook(text: &str) -> bool {
    let Some(rest) = text.lines().next().and_then(|l| l.strip_prefix("#!")) else {
        return true;
    };
    let mut words = rest.split_whitespace();
    let mut program = words.next().unwrap_or("");
    let name = |p: &str| p.rsplit(['/', '\\']).next().unwrap_or("").to_string();
    if name(program) == "env" {
        // `#!/usr/bin/env sh`, or `#!/usr/bin/env -S bash -e`.
        program = words.find(|w| !w.starts_with('-')).unwrap_or("");
    }
    let program = name(program);
    let program = program.strip_suffix(".exe").unwrap_or(&program);
    matches!(
        program,
        "sh" | "bash" | "dash" | "zsh" | "ksh" | "mksh" | "ash"
    )
}

/// Whether a hook is in place, as `ember doctor` sees it.
#[derive(Debug, PartialEq, Eq)]
pub enum Install {
    /// Nothing of Ember's is there.
    No,
    /// Ember is there and points at this binary.
    Current,
    /// Ember is there but points at another path (the binary moved).
    Stale,
}

fn collect_commands(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Object(map) => {
            if let Some(Value::String(c)) = map.get("command") {
                out.push(c.clone());
            }
            map.values().for_each(|c| collect_commands(c, out));
        }
        Value::Array(items) => items.iter().for_each(|c| collect_commands(c, out)),
        _ => {}
    }
}

/// Look at the text of a JSON hooks file (Claude Code, Cursor, Copilot, Gemini).
pub fn json_hook_state(text: &str, tool: &str, exe: &str) -> Install {
    let Ok(v) = serde_json::from_str::<Value>(no_bom(text)) else {
        return Install::No;
    };
    let mut commands = Vec::new();
    collect_commands(&v, &mut commands);
    let want = hook_cmd(exe, tool);
    if commands.contains(&want) {
        Install::Current
    } else if commands.iter().any(|c| is_ember_command(c, tool)) {
        Install::Stale
    } else {
        Install::No
    }
}

/// The programs the Ember commands for `tool` in this hooks file run, when
/// every one of them is there: a second copy, such as the desktop app beside the
/// command.
pub fn hook_programs(text: &str, tool: &str) -> Option<Vec<String>> {
    let programs = programs_in(text, tool);
    (!programs.is_empty() && programs.iter().all(|p| Path::new(p).is_file())).then_some(programs)
}

/// The programs Ember's hooks or plugin for `tool` run, whether or not they
/// are still there.
pub fn programs_in(text: &str, tool: &str) -> Vec<String> {
    if matches!(tool, "opencode" | "kilo" | "amp") {
        return plugin_program(text).into_iter().collect();
    }
    let Ok(v) = serde_json::from_str::<Value>(no_bom(text)) else {
        return Vec::new();
    };
    let mut commands = Vec::new();
    collect_commands(&v, &mut commands);
    let mut programs: Vec<String> = commands
        .iter()
        .filter_map(|c| ember_program(c, tool).map(String::from))
        .collect();
    programs.sort();
    programs.dedup();
    programs
}

/// The program Ember's opencode, Kilo or Amp plugin runs.
fn plugin_program(text: &str) -> Option<String> {
    if !text.starts_with(OPENCODE_MARKER) {
        return None;
    }
    let exe = text
        .lines()
        .find_map(|l| l.strip_prefix("const EMBER = "))?;
    serde_json::from_str(exe.trim()).ok()
}

/// Whether `program` is another copy of Ember that is still there, such as the
/// command beside the desktop app. What runs it has to stay when this copy goes.
pub fn is_other_copy(program: &str) -> bool {
    let own = crate::store::self_path();
    let program = Path::new(program);
    program.is_file()
        && match (program.canonicalize(), Path::new(&own).canonicalize()) {
            (Ok(a), Ok(b)) => a != b,
            _ => program != Path::new(&own),
        }
}

/// Look at the text of a git `post-commit` hook.
pub fn post_commit_state(text: &str, exe: &str) -> Install {
    let want = format!("{}{COMMIT_TAIL}", sh_quote(&portable(exe)));
    if text.lines().any(|l| l.trim() == want) {
        Install::Current
    } else if text.lines().any(is_ember_hook_line) {
        Install::Stale
    } else {
        Install::No
    }
}

/// Look at the text of Ember's opencode plugin.
pub fn opencode_state(text: &str, exe: &str) -> Install {
    if !text.starts_with(OPENCODE_MARKER) {
        return Install::No;
    }
    let current = [opencode_plugin, kilo_plugin, amp_plugin]
        .iter()
        .any(|plugin| plugin(None, exe).is_ok_and(|new| new == text));
    if current {
        Install::Current
    } else {
        Install::Stale
    }
}

/// Where each tool's hook file lives under `home` (git is per repository, so it is not here).
pub fn hook_file_under(home: &Path, tool: &str) -> PathBuf {
    if let Some(folder) = tool_folder(home, tool) {
        return match tool {
            "claude-code" => folder.join("settings.json"),
            "copilot" => folder.join("hooks").join("ember.json"),
            "junie" => folder.join("config.json"),
            _ => folder.join("plugins").join("ember.js"),
        };
    }
    match tool {
        "cursor" => home.join(".cursor").join("hooks.json"),
        "gemini" => home.join(".gemini").join("settings.json"),
        "qwen" => home.join(".qwen").join("settings.json"),
        "antigravity" => home.join(".gemini").join("config").join("hooks.json"),
        "droid" => home.join(".factory").join("settings.json"),
        _ => home.join(".codeium").join("windsurf").join("hooks.json"),
    }
}

/// Every tool `ember setup` can hook up, apart from git.
pub const TOOLS: &[&str] = &[
    "claude-code",
    "cursor",
    "copilot",
    "gemini",
    "opencode",
    "kilo",
    "qwen",
    "amp",
    "antigravity",
    "droid",
    "windsurf",
    "junie",
];

/// What `ember setup <tool> --remove` would do to a file.
#[derive(Debug, PartialEq, Eq)]
pub enum Removal {
    /// Ember isn't in the file.
    Nothing,
    /// Write this text (the file's other contents are kept).
    Rewrite(String),
    /// The file only existed for Ember: delete it.
    DeleteFile,
}

/// Remove Ember's hook entries, and any group or list that is left empty by
/// that, but not the entries whose program is one to `keep`. Returns whether
/// anything was removed.
fn strip_ember(v: &mut Value, keep: fn(&str) -> bool) -> bool {
    match v {
        Value::Array(items) => {
            let mut changed = false;
            for item in items.iter_mut() {
                changed |= strip_ember(item, keep);
            }
            let before = items.len();
            items.retain(|item| {
                let own = item
                    .get("command")
                    .and_then(Value::as_str)
                    .and_then(|c| TOOLS.iter().find_map(|t| ember_program(c, t)))
                    .is_some_and(|program| !keep(program));
                let emptied = item
                    .get("hooks")
                    .and_then(Value::as_array)
                    .is_some_and(Vec::is_empty);
                !own && !emptied
            });
            changed || items.len() != before
        }
        Value::Object(map) => {
            let mut changed = false;
            let keys: Vec<String> = map.keys().cloned().collect();
            for k in keys {
                let Some(child) = map.get_mut(&k) else {
                    continue;
                };
                if strip_ember(child, keep) {
                    changed = true;
                    // A list or table that only held Ember's entries goes too.
                    let empty = match child {
                        // An emptied `hooks` list is left for its group to drop.
                        Value::Array(a) => a.is_empty() && k != "hooks",
                        Value::Object(o) => o.is_empty(),
                        _ => false,
                    };
                    if empty {
                        map.remove(&k);
                    }
                }
            }
            changed
        }
        _ => false,
    }
}

/// Take Ember's hooks out of a JSON hooks file (Claude Code, Cursor, Copilot,
/// Gemini, Qwen, Antigravity), keeping everything else in it, and the hooks
/// that run a program to `keep`.
pub fn remove_json_hooks(
    text: &str,
    file_name: &str,
    keep: fn(&str) -> bool,
) -> Result<Removal, String> {
    let Ok(mut v) = serde_json::from_str::<Value>(no_bom(text)) else {
        return Err("is not valid JSON; not touching it".into());
    };
    if !strip_ember(&mut v, keep) {
        return Ok(Removal::Nothing);
    }
    // Ember's own file (copilot's ember.json) has nothing left but a version.
    // `strip_ember` takes out an emptied `hooks`, so one that is left holds
    // hooks someone added themselves.
    let only_version = v
        .as_object()
        .is_some_and(|m| m.keys().all(|k| k == "version"));
    if file_name == "ember.json" && only_version {
        return Ok(Removal::DeleteFile);
    }
    Ok(Removal::Rewrite(
        serde_json::to_string_pretty(&v).expect("json") + "\n",
    ))
}

/// Ember's plugin files (opencode, amp) are all Ember's: delete them, but only
/// if they are really Ember's and don't run a program to `keep`.
pub fn remove_plugin(text: &str, keep: fn(&str) -> bool) -> Removal {
    if text.starts_with(OPENCODE_MARKER) && !plugin_program(text).is_some_and(|p| keep(&p)) {
        Removal::DeleteFile
    } else {
        Removal::Nothing
    }
}

/// Take Ember's lines out of a git `post-commit` hook.
pub fn remove_post_commit(text: &str) -> Removal {
    let ours = |l: &str| {
        is_ember_hook_line(l) || l.trim() == "# Added by Ember: log this commit as your own work."
    };
    if !text.lines().any(ours) {
        return Removal::Nothing;
    }
    let kept: Vec<&str> = text.lines().filter(|l| !ours(l)).collect();
    // Only the shebang (or nothing) is left: the file was Ember's.
    if kept
        .iter()
        .all(|l| l.trim().is_empty() || l.starts_with("#!"))
    {
        return Removal::DeleteFile;
    }
    Removal::Rewrite(kept.join("\n").trim_end().to_string() + "\n")
}

/// Where the user's home folder is.
pub fn home() -> Result<PathBuf, String> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .ok_or_else(|| "could not find your home folder".to_string())
}

/// The settings already at `path`; `None` only when there is no file. A file
/// that is there but can't be read as text (another encoding, no permission) is
/// an error: taking it for a missing one would write over the person's settings.
pub fn read_existing(path: &Path) -> Result<Option<String>, String> {
    use std::io::ErrorKind;
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) if e.kind() == ErrorKind::InvalidData => Err(format!(
            "{} is not saved as UTF-8 text; not touching it. Save it as UTF-8 and try again.",
            path.display()
        )),
        Err(e) => Err(format!(
            "cannot read {}: {e}; not touching it",
            path.display()
        )),
    }
}

/// Whether `tool`'s hook file seems to hold Ember's hook, however it is saved.
pub fn mentions_ember(path: &Path, tool: &str) -> bool {
    fs::read(path).is_ok_and(|b| {
        let text: Vec<u8> = b.into_iter().filter(|c| *c != 0).collect();
        String::from_utf8_lossy(&text).contains(&format!(" hook {tool}"))
    })
}

/// Write `new` to `path`, saving the old file next to it as `<name>.ember-backup`.
/// Returns false when nothing needed to change.
pub fn write_with_backup(path: &Path, new: &str) -> Result<bool, String> {
    let old = read_existing(path)?;
    if old.as_deref() == Some(new) {
        return Ok(false);
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    if let Some(old) = &old {
        let mut backup = path.as_os_str().to_owned();
        backup.push(".ember-backup");
        fs::write(&backup, old).map_err(|e| format!("cannot back up {}: {e}", path.display()))?;
    }
    write_or_put_back(path, new, old.as_deref())?;
    Ok(true)
}

/// Write `new` to `path`. When that fails half way (a full disk), `old` goes
/// back, so the tool isn't left with half of its settings. The file itself is
/// kept, with its permissions and any link to it (dotfiles in a repository).
pub fn write_or_put_back(path: &Path, new: &str, old: Option<&str>) -> Result<(), String> {
    fs::write(path, new).map_err(|e| {
        let kept = match old {
            Some(old) => fs::write(path, old).is_ok(),
            None => fs::remove_file(path).is_ok(),
        };
        let note = if kept { "; nothing was changed" } else { "" };
        format!("cannot write {}: {e}{note}", path.display())
    })
}

/// Find the `.git` folder for `dir`, walking up.
pub fn git_dir(dir: &Path) -> Option<PathBuf> {
    let mut cur = Some(dir);
    while let Some(d) = cur {
        let g = d.join(".git");
        if g.is_dir() {
            return Some(g);
        }
        cur = d.parent();
    }
    None
}

/// The folder git runs hooks from for the repository `dir` is in, asked of
/// git itself so it is right everywhere: `core.hooksPath` (Husky and friends),
/// linked worktrees (they share the main repository's hooks) and submodules
/// (their `.git` is a file pointing into the outer `.git/modules`).
/// `None` when `dir` is not in a git repository.
pub fn git_hooks_dir(dir: &Path) -> Option<PathBuf> {
    let ask = |args: &[&str]| {
        std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
    };
    let path = |out: std::process::Output| {
        out.status
            .success()
            .then(|| git_path_answer(&String::from_utf8_lossy(&out.stdout)))
            .flatten()
    };
    // `--path-format` needs git 2.31; older git prints a path relative to `dir`.
    match ask(&["rev-parse", "--path-format=absolute", "--git-path", "hooks"]) {
        Ok(out) => path(out).map(PathBuf::from).or_else(|| {
            path(ask(&["rev-parse", "--git-path", "hooks"]).ok()?).map(|p| dir.join(p))
        }),
        // No git to ask: then no commit can run a hook anyway, so fall back
        // to the plain `.git/hooks` guess.
        Err(_) => git_dir(dir).map(|g| g.join("hooks")),
    }
}

/// The one path in `git rev-parse --git-path` output. Git older than 2.31
/// doesn't know `--path-format`, and `rev-parse` echoes a flag it doesn't
/// know back as its own line (still exiting 0), so anything but a single line
/// that isn't a flag means "ask again without it".
fn git_path_answer(stdout: &str) -> Option<String> {
    let text = stdout.trim();
    (!text.is_empty() && !text.contains('\n') && !text.starts_with('-')).then(|| text.to_string())
}

/// Whether Ember's line at `path` could end up in a commit: `core.hooksPath`
/// points into the working tree (a team's `.githooks/`, Husky 5 to 8's
/// `.husky/`) and git tracks the hook there or would offer it as a new file.
/// Ember's line names the `ember` on this computer, so it must stay out of
/// the history everyone clones. Hooks inside a `.git` folder never are.
pub fn hook_would_be_committed(repo: &Path, path: &Path) -> bool {
    if path.components().any(|c| c.as_os_str() == ".git") {
        return false;
    }
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(args)
            .arg(path)
            .output()
            .ok()
            .and_then(|o| o.status.code())
    };
    // 0: tracked. 1: not tracked, so it would be new unless ignored.
    // Anything else: outside this working tree (a global hooks folder).
    match git(&["ls-files", "--error-unmatch", "--"]) {
        Some(0) => true,
        Some(1) => git(&["check-ignore", "-q", "--"]) == Some(1),
        _ => false,
    }
}

#[cfg(unix)]
pub fn make_executable(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let mut perms = fs::metadata(path).map_err(|e| e.to_string())?.permissions();
    perms.set_mode(perms.mode() | 0o755);
    fs::set_permissions(path, perms).map_err(|e| e.to_string())
}

#[cfg(not(unix))]
pub fn make_executable(_path: &Path) -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &str = "/usr/local/bin/ember";
    /// Taking Ember out with no other copy to keep.
    const NONE: fn(&str) -> bool = |_| false;

    #[test]
    fn claude_transcript_retention_is_added_never_changed() {
        let low = r#"{"cleanupPeriodDays":7}"#;
        let merged = merge_claude_settings(Some(low), EXE, false).unwrap();
        assert!(merged.contains("\"cleanupPeriodDays\": 7"), "{merged}");
        assert!(claude_keep_days_note(Some(low)).unwrap().contains("7 days"));
        let high = r#"{"cleanupPeriodDays":9999}"#;
        assert!(merge_claude_settings(Some(high), EXE, false)
            .unwrap()
            .contains("9999"));
        assert!(claude_keep_days_note(Some(high)).is_none());
        assert!(merge_claude_settings(None, EXE, false)
            .unwrap()
            .contains("365"));
    }

    #[test]
    fn claude_settings_from_nothing() {
        let out = merge_claude_settings(None, EXE, false).unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(
            v["hooks"]["Stop"][0]["hooks"][0]["command"],
            "\"/usr/local/bin/ember\" hook claude-code"
        );
        assert_eq!(v["hooks"]["PostToolUse"][0]["matcher"], "*");
    }

    #[test]
    fn claude_settings_keep_existing_things() {
        let existing = r#"{"model":"opus","hooks":{"Stop":[{"hooks":[{"type":"command","command":"say done"}]}]}}"#;
        let out = merge_claude_settings(Some(existing), EXE, false).unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["model"], "opus");
        let stop = v["hooks"]["Stop"].as_array().unwrap();
        assert_eq!(stop.len(), 2);
        assert_eq!(stop[0]["hooks"][0]["command"], "say done");
    }

    #[test]
    fn claude_settings_merge_twice_is_the_same() {
        let once = merge_claude_settings(None, EXE, false).unwrap();
        let twice = merge_claude_settings(Some(&once), EXE, false).unwrap();
        assert_eq!(once, twice);
    }

    #[test]
    fn newer_claude_versions_get_the_turn_hooks() {
        let old = merge_claude_settings(None, EXE, false).unwrap();
        assert!(!old.contains("Interrupt"));
        assert!(claude_turn_hooks_missing(&old));
        // Setup again after Claude Code was updated only adds what is new.
        let new = merge_claude_settings(Some(&old), EXE, true).unwrap();
        assert!(!claude_turn_hooks_missing(&new));
        let v: Value = serde_json::from_str(&new).unwrap();
        for event in [
            "Stop",
            "PermissionRequest",
            "Interrupt",
            "StopFailure",
            "SessionEnd",
        ] {
            assert_eq!(v["hooks"][event].as_array().unwrap().len(), 1, "{event}");
        }
        assert_eq!(v["hooks"]["PermissionRequest"][0]["matcher"], "*");
        assert_eq!(
            merge_claude_settings(Some(&new), EXE, true).unwrap(),
            new,
            "safe to run twice"
        );
        let Removal::Rewrite(gone) = remove_json_hooks(&new, "settings.json", NONE).unwrap() else {
            panic!("Ember was there");
        };
        assert!(!gone.contains("hook claude-code"));
        // Someone who doesn't use Ember with Claude Code isn't missing anything.
        assert!(!claude_turn_hooks_missing("{}"));
        assert!(!claude_turn_hooks_missing("not json"));
    }

    #[test]
    fn the_claude_version_is_read_from_its_own_notes() {
        let home = std::env::temp_dir().join(format!("ember-ccver-{}", std::process::id()));
        fs::create_dir_all(&home).unwrap();
        assert!(!turn_hooks_with(&home, None), "unknown means no");
        for (text, want) in [
            (r#"{"lastReleaseNotesSeen":"2.1.335"}"#, true),
            (r#"{"lastReleaseNotesSeen":"2.2.0"}"#, true),
            (r#"{"lastReleaseNotesSeen":"2.1.334"}"#, false),
            (r#"{"lastReleaseNotesSeen":"new"}"#, false),
            (r#"{"numStartups":3}"#, false),
        ] {
            fs::write(home.join(".claude.json"), text).unwrap();
            assert_eq!(turn_hooks_with(&home, None), want, "{text}");
        }
        fs::remove_dir_all(&home).unwrap();
    }

    /// Linux refuses to start a file just written while another test's new
    /// process still holds it open ("text file busy").
    #[cfg(unix)]
    fn wait_until_runnable(script: &Path) {
        while std::process::Command::new(script)
            .output()
            .is_err_and(|e| e.raw_os_error() == Some(26))
        {
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Before Claude Code's first start it has noted nothing, so the program
    /// itself is asked.
    #[cfg(unix)]
    #[test]
    fn a_claude_never_started_is_asked_its_version() {
        let home = std::env::temp_dir().join(format!("ember-ccbin-{}", std::process::id()));
        let bin = home.join("bin");
        fs::create_dir_all(&bin).unwrap();
        let claude = bin.join("claude");
        let path = || Some(bin.clone().into_os_string());
        for (script, want) in [
            ("echo '2.1.340 (Claude Code)'", true),
            ("echo '2.0.1 (Claude Code)'", false),
            ("echo '2.1.340'; exit 1", false),
        ] {
            fs::write(&claude, format!("#!/bin/sh\n{script}\n")).unwrap();
            make_executable(&claude).unwrap();
            wait_until_runnable(&claude);
            assert_eq!(turn_hooks_with(&home, path()), want, "{script}");
        }
        fs::write(&claude, "#!/bin/sh\n[ $# = 0 ] || exec sleep 30\n").unwrap();
        wait_until_runnable(&claude);
        assert_eq!(version_of(&claude, Duration::from_millis(100)), None);
        fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn broken_settings_are_left_alone() {
        assert!(merge_claude_settings(Some("{ not json"), EXE, false).is_err());
        assert!(merge_claude_settings(Some("[1,2]"), EXE, false).is_err());
    }

    #[test]
    fn moved_binary_is_updated_not_duplicated() {
        let old = merge_claude_settings(None, "/old/place/ember", false).unwrap();
        let new = merge_claude_settings(Some(&old), EXE, false).unwrap();
        assert!(!new.contains("/old/place"));
        let v: Value = serde_json::from_str(&new).unwrap();
        assert_eq!(v["hooks"]["Stop"].as_array().unwrap().len(), 1);
        assert_eq!(
            v["hooks"]["Stop"][0]["hooks"][0]["command"],
            "\"/usr/local/bin/ember\" hook claude-code"
        );

        let hook = merge_post_commit(None, "/old/place/ember");
        let hook = merge_post_commit(Some(&hook), EXE);
        assert!(!hook.contains("/old/place"));
        assert_eq!(hook.matches("event commit").count(), 1);

        let cursor = merge_cursor_hooks(None, "/old/place/ember").unwrap();
        let cursor = merge_cursor_hooks(Some(&cursor), EXE).unwrap();
        assert!(!cursor.contains("/old/place"));
    }

    #[test]
    fn windows_paths_use_forward_slashes() {
        let exe = r"C:\Users\luke\.ember\ember.exe";
        let out = merge_claude_settings(None, exe, false).unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(
            v["hooks"]["Stop"][0]["hooks"][0]["command"],
            "\"C:/Users/luke/.ember/ember.exe\" hook claude-code"
        );
        assert!(
            merge_post_commit(None, exe).contains("'C:/Users/luke/.ember/ember.exe' event commit")
        );
    }

    #[test]
    fn cursor_hooks_merge() {
        let existing = r#"{"version":1,"hooks":{"stop":[{"command":"./notify.sh"}]}}"#;
        let out = merge_cursor_hooks(Some(existing), EXE).unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["hooks"]["stop"].as_array().unwrap().len(), 2);
        assert_eq!(
            v["hooks"]["beforeSubmitPrompt"][0]["command"],
            "\"/usr/local/bin/ember\" hook cursor"
        );
        assert_eq!(merge_cursor_hooks(Some(&out), EXE).unwrap(), out);
    }

    fn git(dir: &Path, args: &[&str]) {
        let ok = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=T", "-c", "user.email=t@example.com"])
            .args(args)
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?} failed");
    }

    #[test]
    fn only_shell_hooks_take_embers_line() {
        for yes in [
            "",
            "echo hi\n",
            "#!/bin/sh\n",
            "#!/usr/bin/env bash\nset -e\n",
            "#!/usr/bin/env -S bash -e\n",
            "#! /bin/zsh\n",
            "#!/usr/bin/sh.exe\n",
        ] {
            assert!(is_shell_hook(yes), "{yes:?}");
        }
        for no in [
            "#!/usr/bin/env python3\n",
            "#!/usr/bin/ruby\n",
            "#!/usr/bin/env node\n",
            "#!/usr/bin/perl -w\n",
        ] {
            assert!(!is_shell_hook(no), "{no:?}");
        }
    }

    #[test]
    fn git_hooks_dir_is_where_git_runs_hooks() {
        let root = std::env::temp_dir().join(format!("ember-setup-hooks-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let repo = root.join("repo");
        let deep = repo.join("a").join("b");
        fs::create_dir_all(&deep).unwrap();
        git(&repo, &["init", "-q"]);
        let canon = |p: PathBuf| fs::canonicalize(p).unwrap();
        let hooks = repo.join(".git").join("hooks");
        assert_eq!(canon(git_hooks_dir(&deep).unwrap()), canon(hooks));
        // A relative core.hooksPath is from the top of the repository, even
        // when you stand in a subfolder.
        git(&repo, &["config", "core.hooksPath", ".husky/_"]);
        fs::create_dir_all(repo.join(".husky").join("_")).unwrap();
        assert_eq!(
            canon(git_hooks_dir(&deep).unwrap()),
            canon(repo.join(".husky").join("_"))
        );
        // Outside any repository there is nowhere to install.
        let outside = root.join("outside");
        fs::create_dir_all(&outside).unwrap();
        assert_eq!(git_hooks_dir(&outside), None);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn post_commit_runs_even_when_their_hook_exits_early() {
        // Husky 9's stub sources a helper that ends in `exit`, and many
        // hand-written hooks end in `exit 0` or `exec`. A line appended after
        // that never runs.
        let dir = std::env::temp_dir().join(format!("ember-setup-exit-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("ember");
        let ran = dir.join("ran");
        fs::write(
            &exe,
            format!("#!/bin/sh\necho \"$@\" > '{}'\n", ran.display()),
        )
        .unwrap();
        make_executable(&exe).unwrap();
        let theirs = "#!/bin/sh\necho theirs\nexit 0\n";
        let hook = dir.join("post-commit");
        fs::write(
            &hook,
            merge_post_commit(Some(theirs), exe.to_str().unwrap()),
        )
        .unwrap();
        let out = std::process::Command::new("sh")
            .arg(&hook)
            .output()
            .unwrap();
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout), "theirs\n");
        assert_eq!(
            fs::read_to_string(&ran).unwrap_or_default(),
            "event commit --tool git\n",
            "Ember's line must run before their exit"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn git_path_answer_ignores_old_git_echoing_the_flag() {
        assert_eq!(
            git_path_answer("/r/.git/hooks\n"),
            Some("/r/.git/hooks".into())
        );
        // git before 2.31 prints the flag it doesn't know, then the path.
        assert_eq!(
            git_path_answer("--path-format=absolute\n.git/hooks\n"),
            None
        );
        assert_eq!(git_path_answer("--path-format=absolute\n"), None);
        assert_eq!(git_path_answer("\n"), None);
    }

    #[test]
    fn an_old_install_after_their_exit_moves_up() {
        // What earlier versions wrote: ours appended after their `exit 0`.
        let old = format!(
            "#!/bin/sh\necho theirs\nexit 0\n\n# Added by Ember: log this commit as your own work.\n'{EXE}'{COMMIT_TAIL}\n"
        );
        let fixed = merge_post_commit(Some(&old), EXE);
        assert!(fixed.starts_with("#!/bin/sh\n# Added by Ember"));
        assert!(fixed.ends_with("echo theirs\nexit 0\n"));
        assert_eq!(merge_post_commit(Some(&fixed), EXE), fixed);
    }

    #[test]
    fn a_hooks_folder_the_team_shares_is_left_alone() {
        let root = std::env::temp_dir().join(format!("ember-setup-shared-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let repo = root.join("repo");
        fs::create_dir_all(repo.join(".githooks")).unwrap();
        fs::create_dir_all(repo.join(".husky").join("_")).unwrap();
        git(&repo, &["init", "-q"]);
        fs::write(repo.join(".githooks").join("pre-commit"), "#!/bin/sh\n").unwrap();
        fs::write(repo.join(".githooks").join("post-commit"), "#!/bin/sh\n").unwrap();
        git(
            &repo,
            &["add", ".githooks/pre-commit", ".githooks/post-commit"],
        );
        fs::write(repo.join(".husky").join("_").join(".gitignore"), "*\n").unwrap();
        let at = |p: &[&str]| p.iter().fold(repo.clone(), |d, s| d.join(s));
        // Tracked, or new and not ignored: it would go into a commit.
        assert!(hook_would_be_committed(
            &repo,
            &at(&[".githooks", "post-commit"])
        ));
        assert!(hook_would_be_committed(
            &repo,
            &at(&["hooks", "post-commit"])
        ));
        // Ignored (Husky 9's `_` folder), inside `.git`, or outside the repo: fine.
        assert!(!hook_would_be_committed(
            &repo,
            &at(&[".husky", "_", "post-commit"])
        ));
        assert!(!hook_would_be_committed(
            &repo,
            &at(&[".git", "hooks", "post-commit"])
        ));
        assert!(!hook_would_be_committed(
            &repo,
            &root.join("global").join("post-commit")
        ));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn post_commit_new_existing_and_repeat() {
        let fresh = merge_post_commit(None, EXE);
        assert!(fresh.starts_with("#!/bin/sh\n"));
        assert!(fresh.contains("event commit --tool git"));
        let theirs = "#!/bin/sh\necho committed\n";
        let merged = merge_post_commit(Some(theirs), EXE);
        // Their shebang stays first, ours comes next, their lines follow.
        assert!(merged.starts_with("#!/bin/sh\n# Added by Ember"));
        assert!(
            merged.ends_with("event commit --tool git >/dev/null 2>&1 || true\necho committed\n")
        );
        assert_eq!(merge_post_commit(Some(&merged), EXE), merged);
        // Taking Ember out again gives back exactly what they had.
        assert_eq!(remove_post_commit(&merged), Removal::Rewrite(theirs.into()));
        // A hook with no `#!` line gets none added.
        let bare = merge_post_commit(Some("echo hi\n"), EXE);
        assert!(bare.starts_with("# Added by Ember"));
        assert!(bare.ends_with("\necho hi\n"));
    }

    #[test]
    fn only_ember_shaped_commands_are_rewritten() {
        // A user's wrapper that mentions our command is left alone.
        let existing = r#"{"hooks":{"Stop":[{"hooks":[
            {"type":"command","command":"my-wrapper.sh \"/x/ember\" hook claude-code"},
            {"type":"command","command":"\"/old/ember\" hook claude-code && echo hi"}]}]}}"#;
        let out = merge_claude_settings(Some(existing), EXE, false).unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        let stop = v["hooks"]["Stop"].as_array().unwrap();
        assert_eq!(stop.len(), 2, "we add our own group instead");
        assert!(out.contains("my-wrapper.sh \\\"/x/ember\\\" hook claude-code"));
        assert!(out.contains("/old/ember"));
        assert!(is_ember_command("\"/a b/ember\" hook cursor", "cursor"));
        assert!(!is_ember_command("\"/a/ember\" hook cursor", "claude-code"));
        assert!(!is_ember_command("ember hook cursor", "cursor"));
        assert!(is_ember_command(
            "& \"C:/a b/ember.exe\" hook gemini",
            "gemini"
        ));
        assert!(!is_ember_command("& ember hook gemini", "gemini"));
    }

    #[test]
    #[cfg(unix)]
    fn post_commit_path_with_special_characters_is_quoted() {
        let exe = "/home/a b/$HOME/it's \"x\"/`id`/ember";
        let hook = merge_post_commit(None, exe);
        assert!(hook.contains("'/home/a b/$HOME/it'\\''s \"x\"/`id`/ember' event commit"));
        // Running it through sh proves nothing is expanded or executed.
        let line = hook
            .lines()
            .last()
            .unwrap()
            .strip_suffix(COMMIT_TAIL)
            .unwrap();
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!("printf %s {line}"))
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), exe);
        // Refreshing replaces our line and keeps a user's own line.
        let theirs = format!("{hook}echo event commit --tool git\n");
        let again = merge_post_commit(Some(&theirs), "/new/ember");
        assert!(again.contains("'/new/ember' event commit"));
        assert!(again.contains("\necho event commit --tool git\n"));
        assert!(!again.contains("/home/a b"));
    }

    #[test]
    fn install_states() {
        let ok = merge_claude_settings(None, EXE, false).unwrap();
        assert_eq!(json_hook_state(&ok, "claude-code", EXE), Install::Current);
        assert_eq!(
            json_hook_state(&ok, "claude-code", "/moved/ember"),
            Install::Stale
        );
        assert_eq!(json_hook_state(&ok, "cursor", EXE), Install::No);
        assert_eq!(json_hook_state("not json", "cursor", EXE), Install::No);
        let theirs = r#"{"hooks":{"Stop":[{"hooks":[{"command":"say done"}]}]}}"#;
        assert_eq!(json_hook_state(theirs, "claude-code", EXE), Install::No);

        let hook = merge_post_commit(None, EXE);
        assert_eq!(post_commit_state(&hook, EXE), Install::Current);
        assert_eq!(post_commit_state(&hook, "/it's/new"), Install::Stale);
        assert_eq!(post_commit_state("#!/bin/sh\necho hi\n", EXE), Install::No);

        let plugin = opencode_plugin(None, EXE).unwrap();
        assert_eq!(opencode_state(&plugin, EXE), Install::Current);
        assert_eq!(opencode_state(&plugin, "/moved/ember"), Install::Stale);
        assert_eq!(opencode_state("// mine", EXE), Install::No);
    }

    #[test]
    fn removing_claude_hooks_keeps_the_users_own() {
        let mine = merge_claude_settings(None, EXE, false).unwrap();
        let theirs = r#"{"model":"opus","hooks":{"Stop":[{"hooks":[{"type":"command","command":"say done"}]}]}}"#;
        let both = merge_claude_settings(Some(theirs), EXE, false).unwrap();
        // Only Ember's: everything empties out.
        let Removal::Rewrite(out) = remove_json_hooks(&mine, "settings.json", NONE).unwrap() else {
            panic!()
        };
        let v: Value = serde_json::from_str(&out).unwrap();
        // The retention setting stays; it is the user's transcripts, not a hook.
        assert_eq!(v, json!({"cleanupPeriodDays": CLAUDE_KEEP_DAYS}));
        // With the user's hook: it stays, and so does the rest.
        let Removal::Rewrite(out) = remove_json_hooks(&both, "settings.json", NONE).unwrap() else {
            panic!()
        };
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["model"], "opus");
        assert_eq!(v["hooks"]["Stop"][0]["hooks"][0]["command"], "say done");
        assert!(v["hooks"].get("UserPromptSubmit").is_none());
        assert!(!out.contains("ember"));
        // Nothing to remove.
        assert_eq!(
            remove_json_hooks(theirs, "settings.json", NONE).unwrap(),
            Removal::Nothing
        );
        assert!(remove_json_hooks("{ nope", "settings.json", NONE).is_err());
    }

    #[test]
    fn removing_other_tools_hooks() {
        let cursor = merge_cursor_hooks(None, EXE).unwrap();
        let Removal::Rewrite(out) = remove_json_hooks(&cursor, "hooks.json", NONE).unwrap() else {
            panic!()
        };
        assert!(!out.contains("ember"));
        let copilot = merge_copilot_hooks(None, EXE).unwrap();
        assert_eq!(
            remove_json_hooks(&copilot, "ember.json", NONE).unwrap(),
            Removal::DeleteFile
        );
        // Someone's own hook in the same file stays.
        let mine = r#"{"version":1,"hooks":{"Stop":[{"type":"command","command":"say done"}]}}"#;
        let both = merge_copilot_hooks(Some(mine), EXE).unwrap();
        let Removal::Rewrite(out) = remove_json_hooks(&both, "ember.json", NONE).unwrap() else {
            panic!("the file holds a hook of the person's own")
        };
        assert_eq!(
            serde_json::from_str::<Value>(&out).unwrap(),
            serde_json::from_str::<Value>(mine).unwrap()
        );
        let gemini = merge_gemini_settings(Some(r#"{"theme":"dark"}"#), EXE).unwrap();
        let Removal::Rewrite(out) = remove_json_hooks(&gemini, "settings.json", NONE).unwrap()
        else {
            panic!()
        };
        assert!(out.contains("dark") && !out.contains("ember"));
    }

    #[test]
    fn removing_plugins_and_the_git_hook() {
        let plugin = opencode_plugin(None, EXE).unwrap();
        assert_eq!(remove_plugin(&plugin, NONE), Removal::DeleteFile);
        assert_eq!(remove_plugin("// mine", NONE), Removal::Nothing);

        let fresh = merge_post_commit(None, EXE);
        assert_eq!(remove_post_commit(&fresh), Removal::DeleteFile);
        let theirs = "#!/bin/sh\necho committed\n";
        let merged = merge_post_commit(Some(theirs), EXE);
        assert_eq!(
            remove_post_commit(&merged),
            Removal::Rewrite(theirs.to_string())
        );
        assert_eq!(remove_post_commit(theirs), Removal::Nothing);
    }

    #[test]
    fn backup_is_written_once_something_changes() {
        let dir = std::env::temp_dir().join(format!("ember-setup-{}", std::process::id()));
        let path = dir.join("settings.json");
        assert!(write_with_backup(&path, "a").unwrap());
        assert!(!write_with_backup(&path, "a").unwrap());
        assert!(write_with_backup(&path, "b").unwrap());
        assert_eq!(
            fs::read_to_string(dir.join("settings.json.ember-backup")).unwrap(),
            "a"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "b");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn copilot_hooks_merge() {
        let out = merge_copilot_hooks(None, EXE).unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["version"], 1);
        assert_eq!(
            v["hooks"]["UserPromptSubmit"][0]["command"],
            "\"/usr/local/bin/ember\" hook copilot"
        );
        assert_eq!(v["hooks"]["Stop"][0]["type"], "command");
        assert_eq!(merge_copilot_hooks(Some(&out), EXE).unwrap(), out);
        let moved =
            merge_copilot_hooks(Some(&merge_copilot_hooks(None, "/old/ember").unwrap()), EXE)
                .unwrap();
        assert_eq!(moved, out);
        let theirs = r#"{"version":1,"hooks":{"Stop":[{"type":"command","command":"say done"}]}}"#;
        let v: Value =
            serde_json::from_str(&merge_copilot_hooks(Some(theirs), EXE).unwrap()).unwrap();
        assert_eq!(v["hooks"]["Stop"].as_array().unwrap().len(), 2);
        assert!(merge_copilot_hooks(Some("[1]"), EXE).is_err());
    }

    #[test]
    fn a_setup_from_before_questions_were_heard_is_noticed() {
        for (tool, new) in [
            ("copilot", merge_copilot_hooks(None, EXE)),
            ("gemini", merge_gemini_settings(None, EXE)),
            ("qwen", merge_qwen_settings(None, EXE)),
        ] {
            let new = new.unwrap();
            assert!(!notification_hook_missing(&new, tool), "{tool}");
            let mut old: Value = serde_json::from_str(&new).unwrap();
            old["hooks"].as_object_mut().unwrap().remove("Notification");
            assert!(notification_hook_missing(&old.to_string(), tool), "{tool}");
            assert!(!notification_hook_missing("{}", tool), "{tool}");
        }
        // A plugin from an older Ember is out of date, wherever it points.
        let plugin = kilo_plugin(None, EXE).unwrap();
        assert_eq!(opencode_state(&plugin, EXE), Install::Current);
        let old = plugin.replace("question.asked", "x");
        assert_eq!(opencode_state(&old, EXE), Install::Stale);
    }

    #[test]
    fn qwen_settings_merge() {
        let existing = r#"{"theme":"dark","hooks":{"Stop":[{"hooks":[{"type":"command","command":"mine.sh"}]}]}}"#;
        let out = merge_qwen_settings(Some(existing), EXE).unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["theme"], "dark");
        assert_eq!(v["hooks"]["Stop"].as_array().unwrap().len(), 2);
        assert_eq!(v["hooks"]["UserPromptSubmit"].as_array().unwrap().len(), 1);
        assert_eq!(merge_qwen_settings(Some(&out), EXE).unwrap(), out);
        let moved = merge_qwen_settings(Some(&out), "/new/ember").unwrap();
        assert!(moved.contains("/new/ember") && !moved.contains(EXE));
        assert_eq!(json_hook_state(&out, "qwen", EXE), Install::Current);
        assert_eq!(json_hook_state(&moved, "qwen", EXE), Install::Stale);
        assert!(merge_qwen_settings(Some("{ nope"), EXE).is_err());
    }

    #[test]
    fn antigravity_hooks_merge() {
        let existing = r#"{"safety-gate":{"PreToolUse":[]},"ember":{"enabled":false}}"#;
        let out = merge_antigravity_hooks(Some(existing), EXE).unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        assert!(v["safety-gate"].is_object());
        assert_eq!(v["ember"]["enabled"], false);
        assert_eq!(v["ember"]["PreInvocation"][0]["type"], "command");
        assert_eq!(v["ember"]["PostToolUse"][0]["matcher"], "*");
        assert_eq!(merge_antigravity_hooks(Some(&out), EXE).unwrap(), out);
        let moved = merge_antigravity_hooks(Some(&out), "/new/ember").unwrap();
        assert!(!moved.contains(EXE));
        assert_eq!(json_hook_state(&out, "antigravity", EXE), Install::Current);
        assert_eq!(json_hook_state(&moved, "antigravity", EXE), Install::Stale);
        assert!(merge_antigravity_hooks(Some(r#"{"ember":[]}"#), EXE).is_err());
    }

    #[test]
    fn amp_plugin_bakes_in_the_path_and_protects_foreign_files() {
        let out = amp_plugin(None, r"C:\Users\luke\ember.exe").unwrap();
        assert!(out.contains("C:/Users/luke/ember.exe") && !out.contains("__EMBER_EXE__"));
        assert_eq!(
            opencode_state(&out, "C:/Users/luke/ember.exe"),
            Install::Current
        );
        assert!(amp_plugin(Some(&out), EXE).unwrap().contains(EXE));
        assert!(amp_plugin(Some("export default () => {}"), EXE).is_err());
    }

    #[test]
    fn junie_config_merge_keeps_settings_and_removes_cleanly() {
        let existing = r#"{"model":"x","hooks":{"Stop":[{"hooks":[{"type":"command","command":"echo mine"}]}]}}"#;
        let out = merge_junie_config(Some(existing), EXE).unwrap();
        assert!(out.contains("echo mine") && out.contains("\"model\""));
        assert!(!out.contains("matcher"));
        assert_eq!(json_hook_state(&out, "junie", EXE), Install::Current);
        assert_eq!(merge_junie_config(Some(&out), EXE).unwrap(), out);
        let moved = merge_junie_config(Some(&out), "/new/ember").unwrap();
        assert!(!moved.contains(EXE));
        let Removal::Rewrite(left) = remove_json_hooks(&out, "config.json", NONE).unwrap() else {
            panic!("the user's settings stay");
        };
        assert!(left.contains("echo mine") && !left.contains("hook junie"));
        assert!(merge_junie_config(Some("{ nope"), EXE).is_err());
    }

    #[test]
    fn gemini_settings_merge() {
        let existing = r#"{"theme":"dark","hooks":{"AfterAgent":[{"matcher":"*","hooks":[{"type":"command","command":"./mine.sh"}]}]}}"#;
        let out = merge_gemini_settings(Some(existing), EXE).unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["theme"], "dark");
        assert_eq!(v["hooks"]["AfterAgent"].as_array().unwrap().len(), 2);
        assert_eq!(
            v["hooks"]["BeforeAgent"][0]["hooks"][0]["command"],
            hook_cmd(EXE, "gemini")
        );
        assert_eq!(v["hooks"]["AfterTool"][0]["matcher"], "*");
        assert_eq!(merge_gemini_settings(Some(&out), EXE).unwrap(), out);
        let moved = merge_gemini_settings(
            Some(&merge_gemini_settings(Some(existing), "/old/ember").unwrap()),
            EXE,
        )
        .unwrap();
        assert_eq!(moved, out);
        assert!(merge_gemini_settings(Some("{ nope"), EXE).is_err());
    }

    #[test]
    fn opencode_plugin_bakes_in_the_path_and_protects_foreign_files() {
        let out = opencode_plugin(None, r"C:\Users\luke\ember.exe").unwrap();
        assert!(out.contains("const EMBER = \"C:/Users/luke/ember.exe\""));
        assert!(!out.contains("__EMBER_EXE__"));
        let moved = opencode_plugin(Some(&out), EXE).unwrap();
        assert!(moved.contains("/usr/local/bin/ember") && !moved.contains("C:/Users"));
        assert!(opencode_plugin(Some("export const Mine = 1"), EXE).is_err());
    }

    #[test]
    fn droid_and_windsurf_hooks_merge_idempotently_and_keep_other_settings() {
        let d = merge_droid_settings(Some(r#"{"theme":"dark"}"#), EXE).unwrap();
        assert!(d.contains("\"theme\""));
        assert_eq!(merge_droid_settings(Some(&d), EXE).unwrap(), d);
        assert_eq!(json_hook_state(&d, "droid", EXE), Install::Current);
        assert_eq!(json_hook_state(&d, "droid", "/moved/ember"), Install::Stale);
        let w = merge_windsurf_hooks(
            Some(r#"{"hooks":{"pre_read_code":[{"command":"mine"}]}}"#),
            EXE,
        )
        .unwrap();
        assert!(w.contains("pre_read_code") && w.contains("pre_user_prompt"));
        assert_eq!(merge_windsurf_hooks(Some(&w), EXE).unwrap(), w);
        assert_eq!(json_hook_state(&w, "windsurf", EXE), Install::Current);
        let Removal::Rewrite(out) = remove_json_hooks(&w, "hooks.json", NONE).unwrap() else {
            panic!("rewrite")
        };
        assert!(out.contains("pre_read_code") && !out.contains("windsurf"));
    }
}
