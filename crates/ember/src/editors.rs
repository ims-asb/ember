// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! What Cursor and Antigravity hooks say about you, beyond the plain mapping in
//! [`hooks`]. Written from their documentation: neither runs without a sign-in,
//! so this was never checked against the real programs.
//!
//! - Antigravity has no hook for a prompt, only one before each model call, and
//!   numbers the calls of a turn from 0. Versions that start at 1 are allowed
//!   for, so call 1 is your prompt only when call 0 wasn't seen.
//! - Antigravity's subagents run the same hooks, under the conversation that
//!   started them. They are the agent working, not you.
//! - When Antigravity stops with something still running in the background, it
//!   goes on by itself later, with your old prompt as the latest one.
//! - Closing Cursor's chat or window while it works ends the run.
//!
//! What has to be known between hooks is one small file a conversation in
//! `editor-sessions/`. Of your prompt it only holds a salted hash.

use std::path::Path;

use ember_core::{Event, EventKind};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{hooks, session_notes, setup, store};

const FOLDER: &str = "editor-sessions";

/// One conversation, between hooks.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Chat {
    running: bool,
    /// Antigravity stopped, but something it started still runs.
    background: bool,
    /// Salted hash of your latest prompt. Only kept for Antigravity.
    prompt: Option<String>,
}

fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// Whether Cursor sent this and Ember's own Cursor hooks, set up under `home`,
/// log it too. Cursor also runs the hooks in Claude Code's settings, and those
/// must not log its turns a second time.
pub fn logged_by_cursor_hooks(input: &str, home: &Path) -> bool {
    sent_by_cursor(input)
        && std::fs::read_to_string(setup::hook_file_under(home, "cursor"))
            .is_ok_and(|hooks| hooks.contains("hook cursor"))
}

fn sent_by_cursor(input: &str) -> bool {
    crate::logread::parse_json(input).is_ok_and(|v: Value| text(&v, "cursor_version").is_some())
}

/// The conversation a hook belongs to. A subagent belongs to the one that
/// started it.
pub fn chat_id(input: &str) -> Option<String> {
    let v: Value = crate::logread::parse_json(input).ok()?;
    ["conversation_id", "rootConversationId", "conversationId"]
        .iter()
        .find_map(|k| text(&v, k))
        .map(str::to_string)
}

/// Map one Cursor hook payload, using what earlier hooks left in `dir`.
pub fn from_cursor(input: &str, now: i64, dir: &Path) -> Result<Option<Event>, String> {
    let event = hooks::from_cursor(input, now)?;
    let Some(file) = chat_id(input).map(|id| session_notes::file(dir, FOLDER, &id)) else {
        return Ok(event);
    };
    let running = match event.as_ref().map(|e| &e.kind) {
        Some(EventKind::Prompt(_)) => {
            session_notes::forget_old(dir, FOLDER);
            true
        }
        Some(EventKind::AgentStop) => false,
        Some(_) => return Ok(event),
        None => {
            let v: Value =
                crate::logread::parse_json(input).map_err(|e| format!("bad hook input: {e}"))?;
            let ends = text(&v, "hook_event_name") == Some("sessionEnd");
            if !ends || !session_notes::load::<Chat>(&file).running {
                return Ok(None);
            }
            session_notes::save(&file, &Chat::default());
            let folder = v.pointer("/workspace_roots/0").and_then(Value::as_str);
            return Ok(Some(crate::logread::event(
                now,
                "cursor",
                Some(folder.unwrap_or(".")),
                EventKind::AgentStop,
            )));
        }
    };
    session_notes::save(
        &file,
        &Chat {
            running,
            ..Chat::default()
        },
    );
    Ok(event)
}

/// Map one Antigravity hook payload, using what earlier hooks left in `dir`.
pub fn from_antigravity(input: &str, now: i64, dir: &Path) -> Result<Option<Event>, String> {
    let Some(mut event) = hooks::from_antigravity(input, now)? else {
        return Ok(None);
    };
    let v: Value = crate::logread::parse_json(input).map_err(|e| format!("bad hook input: {e}"))?;
    let Some(id) = text(&v, "conversationId") else {
        return Ok(Some(event));
    };
    if text(&v, "rootConversationId").is_some_and(|root| root != id) {
        // The conversation that started it is still going when it stops.
        if event.kind == EventKind::AgentStop {
            return Ok(None);
        }
        event.kind = EventKind::AgentTool;
        return Ok(Some(event));
    }
    let file = session_notes::file(dir, FOLDER, id);
    let mut chat: Chat = session_notes::load(&file);
    match event.kind {
        EventKind::Prompt(_) => {
            session_notes::forget_old(dir, FOLDER);
            let prompt = text(&v, "lastUserInput").and_then(|t| store::text_hash(dir, t));
            let same = prompt == chat.prompt;
            let next_call = chat.running && v.get("invocationNum") == Some(&1.into());
            if same && (next_call || chat.background) {
                event.kind = EventKind::AgentTool;
            }
            chat = Chat {
                running: true,
                background: false,
                prompt,
            };
        }
        EventKind::AgentStop => {
            chat.running = false;
            chat.background = v.get("fullyIdle") == Some(&false.into());
        }
        _ => return Ok(Some(event)),
    }
    session_notes::save(&file, &chat);
    Ok(Some(event))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::PathBuf;

    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> Dir {
            let dir =
                std::env::temp_dir().join(format!("ember-editors-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Dir(dir)
        }

        /// One Antigravity hook: `you`, `ai`, `stop`, or nothing logged.
        fn anti(&self, mut fields: Value) -> &'static str {
            let o = fields.as_object_mut().unwrap();
            o.entry("conversationId").or_insert("c1".into());
            o.insert("workspacePaths".into(), json!(["/tmp/nowhere/game"]));
            told(from_antigravity(&fields.to_string(), 5, &self.0).unwrap())
        }

        fn call(&self, n: u32, said: &str) -> &'static str {
            self.anti(json!({"invocationNum": n, "lastUserInput": said}))
        }

        fn stop(&self, idle: bool) -> &'static str {
            self.anti(json!({"terminationReason": "NO_TOOL_CALL", "fullyIdle": idle}))
        }

        fn cursor(&self, name: &str) -> &'static str {
            let input = json!({"hook_event_name": name, "conversation_id": "c1", "prompt": "hi",
                "cursor_version": "3.1", "workspace_roots": ["/tmp/nowhere/game"]});
            told(from_cursor(&input.to_string(), 5, &self.0).unwrap())
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn told(e: Option<Event>) -> &'static str {
        match e.map(|e| e.kind) {
            Some(EventKind::Prompt(_)) => "you",
            Some(EventKind::AgentStop) => "stop",
            Some(_) => "ai",
            None => "",
        }
    }

    #[test]
    fn antigravity_counts_each_prompt_once() {
        let d = Dir::new("once");
        assert_eq!(d.call(0, "add a jump"), "you");
        assert_eq!(d.call(1, "add a jump"), "ai");
        assert_eq!(d.call(2, "add a jump"), "ai");
        assert_eq!(d.stop(true), "stop");
        // The same words again are a new prompt.
        assert_eq!(d.call(0, "add a jump"), "you");
        assert_eq!(d.stop(true), "stop");
        // A version that counts from 1.
        assert_eq!(d.call(1, "make it higher"), "you");
        assert_eq!(d.call(2, "make it higher"), "ai");
    }

    #[test]
    fn antigravity_going_on_by_itself_is_not_you() {
        let d = Dir::new("background");
        assert_eq!(d.call(0, "build it"), "you");
        assert_eq!(d.stop(false), "stop");
        assert_eq!(d.call(0, "build it"), "ai");
        assert_eq!(d.stop(false), "stop");
        assert_eq!(d.call(0, "stop the build"), "you");
    }

    #[test]
    fn antigravity_subagents_are_not_you() {
        let d = Dir::new("subagent");
        let sub = |mut f: Value| {
            f["conversationId"] = "c2".into();
            f["rootConversationId"] = "c1".into();
            assert_eq!(chat_id(&f.to_string()).as_deref(), Some("c1"));
            d.anti(f)
        };
        assert_eq!(d.call(0, "review it"), "you");
        assert_eq!(
            sub(json!({"invocationNum": 0, "lastUserInput": "read a.rs"})),
            "ai"
        );
        assert_eq!(
            sub(json!({"terminationReason": "NO_TOOL_CALL", "fullyIdle": true})),
            ""
        );
        assert_eq!(d.call(1, "review it"), "ai");
    }

    #[test]
    fn antigravity_notes_hold_no_prompt_text() {
        let d = Dir::new("private");
        d.call(0, "secretword");
        for f in std::fs::read_dir(d.0.join(FOLDER)).unwrap() {
            let notes = std::fs::read_to_string(f.unwrap().path()).unwrap();
            assert!(!notes.contains("secretword"), "{notes}");
        }
    }

    #[test]
    fn closing_cursor_ends_a_run_once() {
        let d = Dir::new("cursor");
        assert_eq!(d.cursor("sessionEnd"), "");
        assert_eq!(d.cursor("beforeSubmitPrompt"), "you");
        assert_eq!(d.cursor("afterFileEdit"), "ai");
        assert_eq!(d.cursor("sessionEnd"), "stop");
        assert_eq!(d.cursor("sessionEnd"), "");
        assert_eq!(d.cursor("beforeSubmitPrompt"), "you");
        assert_eq!(d.cursor("stop"), "stop");
        assert_eq!(d.cursor("sessionEnd"), "");
    }

    #[test]
    fn only_cursor_is_taken_for_cursor() {
        assert!(sent_by_cursor(
            r#"{"hook_event_name":"UserPromptSubmit","cursor_version":"3.1"}"#
        ));
        assert!(!sent_by_cursor(
            r#"{"hook_event_name":"UserPromptSubmit","session_id":"s","prompt":"cursor_version"}"#
        ));
    }

    #[test]
    fn claude_hooks_stand_down_only_for_cursor_hooks_that_are_set_up() {
        let home = std::env::temp_dir().join(format!("ember-cursor-home-{}", std::process::id()));
        let hooks = setup::hook_file_under(&home, "cursor");
        std::fs::create_dir_all(hooks.parent().unwrap()).unwrap();
        let cursor = r#"{"hook_event_name":"UserPromptSubmit","cursor_version":"3.1"}"#;
        let claude = r#"{"hook_event_name":"UserPromptSubmit","session_id":"s"}"#;

        assert!(!logged_by_cursor_hooks(cursor, &home), "no hooks file");
        std::fs::write(&hooks, r#"{"hooks":{"stop":[{"command":"./notify.sh"}]}}"#).unwrap();
        assert!(!logged_by_cursor_hooks(cursor, &home), "someone else's");
        let ours = setup::merge_cursor_hooks(None, "/usr/local/bin/ember").unwrap();
        std::fs::write(&hooks, ours).unwrap();
        assert!(logged_by_cursor_hooks(cursor, &home));
        assert!(!logged_by_cursor_hooks(claude, &home));
        std::fs::remove_dir_all(&home).unwrap();
    }
}
