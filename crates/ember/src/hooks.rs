// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Turning AI tool hook payloads into Ember events.
//!
//! Prompt text is read only to count it, then dropped. It is never stored.

use std::path::Path;

use ember_core::{Event, EventKind, PromptStats};
use serde_json::Value;

/// Map one Claude Code hook payload to an event. Returns `None` for hooks Ember ignores.
///
/// Claude Code sends JSON on stdin with `hook_event_name`, `cwd`, and for
/// `UserPromptSubmit` the `prompt` text.
pub fn from_claude_code(input: &str, now: i64) -> Result<Option<Event>, String> {
    let v: Value = serde_json::from_str(input).map_err(|e| format!("bad hook input: {e}"))?;
    let name = v
        .get("hook_event_name")
        .and_then(Value::as_str)
        .unwrap_or("");
    let kind = match name {
        "UserPromptSubmit" => {
            let text = v.get("prompt").and_then(Value::as_str).unwrap_or("");
            EventKind::Prompt(PromptStats::from_text(text))
        }
        "Stop" => EventKind::AgentStop,
        "PostToolUse" => EventKind::AgentTool,
        _ => return Ok(None),
    };
    let cwd = v.get("cwd").and_then(Value::as_str).unwrap_or(".");
    Ok(Some(Event {
        ts: now,
        project: project_name(Path::new(cwd)),
        tool: "claude-code".into(),
        kind,
    }))
}

/// The project a folder belongs to: the name of the nearest folder holding `.git`,
/// or the folder's own name when it is not in a git repository.
pub fn project_name(dir: &Path) -> String {
    let mut cur = Some(dir);
    while let Some(d) = cur {
        if d.join(".git").exists() {
            return folder_name(d);
        }
        cur = d.parent();
    }
    folder_name(dir)
}

fn folder_name(d: &Path) -> String {
    d.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "unknown".into())
}

/// Map one Cursor hook payload to an event.
///
/// Cursor sends JSON on stdin with `hook_event_name`, `workspace_roots`, and for
/// `beforeSubmitPrompt` the `prompt` text.
pub fn from_cursor(input: &str, now: i64) -> Result<Option<Event>, String> {
    let v: Value = serde_json::from_str(input).map_err(|e| format!("bad hook input: {e}"))?;
    let name = v
        .get("hook_event_name")
        .and_then(Value::as_str)
        .unwrap_or("");
    let kind = match name {
        "beforeSubmitPrompt" => {
            let text = v.get("prompt").and_then(Value::as_str).unwrap_or("");
            EventKind::Prompt(PromptStats::from_text(text))
        }
        "stop" => EventKind::AgentStop,
        "afterFileEdit" => EventKind::AgentTool,
        _ => return Ok(None),
    };
    let root = v
        .get("workspace_roots")
        .and_then(Value::as_array)
        .and_then(|roots| roots.first())
        .and_then(Value::as_str)
        .unwrap_or(".");
    Ok(Some(Event {
        ts: now,
        project: project_name(Path::new(root)),
        tool: "cursor".into(),
        kind,
    }))
}

/// What Cursor expects on stdout for a hook, if anything. `beforeSubmitPrompt`
/// must be told to continue, or Cursor may block the prompt.
pub fn cursor_reply(input: &str) -> Option<&'static str> {
    let v: Value = serde_json::from_str(input).ok()?;
    match v.get("hook_event_name").and_then(Value::as_str)? {
        "beforeSubmitPrompt" => Some(r#"{"continue":true}"#),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_hook_keeps_counts_not_text() {
        let input = r#"{"hook_event_name":"UserPromptSubmit","cwd":"/tmp/nowhere/my-game","prompt":"make the jump less floaty"}"#;
        let e = from_claude_code(input, 42).unwrap().unwrap();
        assert_eq!(e.ts, 42);
        assert_eq!(e.project, "my-game");
        assert_eq!(
            e.kind,
            EventKind::Prompt(PromptStats {
                chars: 25,
                words: 5,
                generic: false
            })
        );
        let stored = serde_json::to_string(&e).unwrap();
        assert!(
            !stored.contains("floaty"),
            "prompt text must never be stored"
        );
    }

    #[test]
    fn stop_and_tool_hooks_map() {
        let stop = from_claude_code(r#"{"hook_event_name":"Stop","cwd":"/x"}"#, 1)
            .unwrap()
            .unwrap();
        assert_eq!(stop.kind, EventKind::AgentStop);
        let tool = from_claude_code(r#"{"hook_event_name":"PostToolUse","cwd":"/x"}"#, 1)
            .unwrap()
            .unwrap();
        assert_eq!(tool.kind, EventKind::AgentTool);
    }

    #[test]
    fn other_hooks_are_ignored() {
        assert!(
            from_claude_code(r#"{"hook_event_name":"SessionStart","cwd":"/x"}"#, 1)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn bad_input_is_an_error_not_a_panic() {
        assert!(from_claude_code("not json", 1).is_err());
    }

    #[test]
    fn project_is_the_git_root() {
        let root = std::env::temp_dir().join(format!("ember-test-{}", std::process::id()));
        let nested = root.join("repo-name").join("src").join("deep");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::create_dir_all(root.join("repo-name").join(".git")).unwrap();
        assert_eq!(project_name(&nested), "repo-name");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn cursor_prompt_maps_to_workspace_project() {
        let input = r#"{"hook_event_name":"beforeSubmitPrompt","workspace_roots":["/tmp/nowhere/site"],"prompt":"center the header"}"#;
        let e = from_cursor(input, 5).unwrap().unwrap();
        assert_eq!(e.project, "site");
        assert_eq!(e.tool, "cursor");
        assert!(matches!(e.kind, EventKind::Prompt(_)));
        assert_eq!(cursor_reply(input), Some(r#"{"continue":true}"#));
    }

    #[test]
    fn cursor_stop_and_edit_map() {
        let stop = from_cursor(r#"{"hook_event_name":"stop","workspace_roots":["/a"]}"#, 1)
            .unwrap()
            .unwrap();
        assert_eq!(stop.kind, EventKind::AgentStop);
        let edit = from_cursor(
            r#"{"hook_event_name":"afterFileEdit","workspace_roots":["/a"]}"#,
            1,
        )
        .unwrap()
        .unwrap();
        assert_eq!(edit.kind, EventKind::AgentTool);
        assert_eq!(cursor_reply(r#"{"hook_event_name":"stop"}"#), None);
    }
}
