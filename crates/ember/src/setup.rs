//! Installing Ember's hooks into AI tools and git.
//!
//! Every installer merges into what is already there instead of replacing it,
//! keeps a backup of the file it changes, and is safe to run twice.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

/// Forward slashes work everywhere hooks run (cmd, PowerShell, Git Bash, sh),
/// while backslashes can be eaten by sh on Windows.
fn portable(exe: &str) -> String {
    exe.replace('\\', "/")
}

fn hook_cmd(exe: &str, tool: &str) -> String {
    format!("\"{}\" hook {tool}", portable(exe))
}

/// Whether `command` is exactly the shape Ember writes: `"<path>" hook <tool>`.
/// A user's own wrapper script that merely mentions it does not match.
fn is_ember_command(command: &str, tool: &str) -> bool {
    let suffix = format!("\" hook {tool}");
    command
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix(suffix.as_str()))
        .is_some_and(|path| !path.is_empty() && !path.contains('"'))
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

fn parse_object(existing: Option<&str>, what: &str) -> Result<Map<String, Value>, String> {
    match existing.map(str::trim) {
        None | Some("") => Ok(Map::new()),
        Some(text) => match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(m)) => Ok(m),
            Ok(_) => Err(format!("{what} is not a JSON object; not touching it")),
            Err(e) => Err(format!("{what} is not valid JSON ({e}); not touching it")),
        },
    }
}

/// Merge Ember's hooks into the text of `~/.claude/settings.json`.
pub fn merge_claude_settings(existing: Option<&str>, exe: &str) -> Result<String, String> {
    let mut root = parse_object(existing, "Claude Code settings")?;
    let hooks = root.entry("hooks").or_insert_with(|| json!({}));
    let hooks = hooks
        .as_object_mut()
        .ok_or("the \"hooks\" entry in Claude Code settings is not an object")?;
    let cmd = hook_cmd(exe, "claude-code");
    for (event, matcher) in [
        ("UserPromptSubmit", false),
        ("Stop", false),
        ("PostToolUse", true),
    ] {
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
    for event in ["beforeSubmitPrompt", "stop", "afterFileEdit"] {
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
    let line = format!("{}{COMMIT_TAIL}", sh_quote(&portable(exe)));
    match existing {
        // Already installed: refresh our line in case the binary moved.
        Some(text) if text.lines().any(is_ember_hook_line) => text
            .split_inclusive('\n')
            .map(|l| {
                if is_ember_hook_line(l) {
                    let end = if l.ends_with('\n') { "\n" } else { "" };
                    format!("{line}{end}")
                } else {
                    l.to_string()
                }
            })
            .collect(),
        Some(text) if !text.trim().is_empty() => {
            let mut out = text.trim_end().to_string();
            out.push_str("\n\n# Added by Ember: log this commit as your own work.\n");
            out.push_str(&line);
            out.push('\n');
            out
        }
        _ => format!("#!/bin/sh\n# Added by Ember: log this commit as your own work.\n{line}\n"),
    }
}

/// Where the user's home folder is.
pub fn home() -> Result<PathBuf, String> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .ok_or_else(|| "could not find your home folder".to_string())
}

/// Write `new` to `path`, saving the old file next to it as `<name>.ember-backup`.
/// Returns false when nothing needed to change.
pub fn write_with_backup(path: &Path, new: &str) -> Result<bool, String> {
    let old = fs::read_to_string(path).ok();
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
    fs::write(path, new).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(true)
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

    #[test]
    fn claude_settings_from_nothing() {
        let out = merge_claude_settings(None, EXE).unwrap();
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
        let out = merge_claude_settings(Some(existing), EXE).unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["model"], "opus");
        let stop = v["hooks"]["Stop"].as_array().unwrap();
        assert_eq!(stop.len(), 2);
        assert_eq!(stop[0]["hooks"][0]["command"], "say done");
    }

    #[test]
    fn claude_settings_merge_twice_is_the_same() {
        let once = merge_claude_settings(None, EXE).unwrap();
        let twice = merge_claude_settings(Some(&once), EXE).unwrap();
        assert_eq!(once, twice);
    }

    #[test]
    fn broken_settings_are_left_alone() {
        assert!(merge_claude_settings(Some("{ not json"), EXE).is_err());
        assert!(merge_claude_settings(Some("[1,2]"), EXE).is_err());
    }

    #[test]
    fn moved_binary_is_updated_not_duplicated() {
        let old = merge_claude_settings(None, "/old/place/ember").unwrap();
        let new = merge_claude_settings(Some(&old), EXE).unwrap();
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
        let out = merge_claude_settings(None, exe).unwrap();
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

    #[test]
    fn post_commit_new_existing_and_repeat() {
        let fresh = merge_post_commit(None, EXE);
        assert!(fresh.starts_with("#!/bin/sh\n"));
        assert!(fresh.contains("event commit --tool git"));
        let theirs = "#!/bin/sh\necho committed\n";
        let merged = merge_post_commit(Some(theirs), EXE);
        assert!(merged.starts_with(theirs.trim_end()));
        assert!(merged.contains("event commit --tool git"));
        assert_eq!(merge_post_commit(Some(&merged), EXE), merged);
    }

    #[test]
    fn only_ember_shaped_commands_are_rewritten() {
        // A user's wrapper that mentions our command is left alone.
        let existing = r#"{"hooks":{"Stop":[{"hooks":[
            {"type":"command","command":"my-wrapper.sh \"/x/ember\" hook claude-code"},
            {"type":"command","command":"\"/old/ember\" hook claude-code && echo hi"}]}]}}"#;
        let out = merge_claude_settings(Some(existing), EXE).unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        let stop = v["hooks"]["Stop"].as_array().unwrap();
        assert_eq!(stop.len(), 2, "we add our own group instead");
        assert!(out.contains("my-wrapper.sh \\\"/x/ember\\\" hook claude-code"));
        assert!(out.contains("/old/ember"));
        assert!(is_ember_command("\"/a b/ember\" hook cursor", "cursor"));
        assert!(!is_ember_command("\"/a/ember\" hook cursor", "claude-code"));
        assert!(!is_ember_command("ember hook cursor", "cursor"));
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
}
