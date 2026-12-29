// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! The Cline command line (and anything built on the same core) keeps each
//! session in `~/.cline/data/sessions/<id>/`: `<id>.json` says where it ran and
//! whether a person was there, `<id>.messages.json` holds the conversation.
//! The older VS Code extension files are read by [`crate::taskui`].
//!
//! Only counts leave a session: word and character counts of prompts, never the
//! text. A run that was not interactive (`cline "do this"` from a script) is not
//! you typing, so it is left out, as with `codex exec`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use ember_core::{Event, EventKind};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::logread::{self, env_dir, event, home};
use crate::{session_notes, store};

const TOOL: &str = "cline";
/// Files bigger than this are skipped rather than loaded into memory.
const MAX_FILE: u64 = 64 << 20;

pub(crate) fn sessions_dir() -> Option<PathBuf> {
    env_dir("CLINE_DATA_DIR")
        .or_else(|| env_dir("CLINE_DIR").map(|d| d.join("data")))
        .or_else(|| home().map(|h| h.join(".cline").join("data")))
        .map(|d| d.join("sessions"))
        .filter(|d| crate::wsl::may_read(d))
}

#[derive(Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Progress {
    pub files: BTreeMap<String, FileState>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq)]
pub struct FileState {
    /// The newest message time read, in milliseconds. Cline rewrites the whole
    /// file (and may shorten it), so a count of messages would not do.
    pub after_ms: i64,
    /// A prompt is waiting for Cline to finish.
    pub open: bool,
    /// The time of the last thing Cline did for that prompt.
    pub last: i64,
    /// When Cline asked you something you haven't answered yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<i64>,
}

pub fn import() -> Result<usize, String> {
    let Some(dir) = sessions_dir().filter(|d| d.is_dir()) else {
        return Ok(0);
    };
    store::locked("cline-cli", || {
        let mut progress: Progress = logread::load_state("cline-cli")?;
        let mut events = Vec::new();
        let now = store::now();
        let is_messages = |p: &Path| p.to_string_lossy().ends_with(".messages.json");
        for file in logread::files_under(&dir, "json", &is_messages) {
            let key = file.to_string_lossy().into_owned();
            let st = progress.files.entry(key).or_default();
            let found = read_new_at(now, &file, st);
            events.extend(session_notes::tagged(found, &file.to_string_lossy()));
        }
        events.sort_by_key(|e| e.ts);
        let n = events.len();
        store::append_imported(events)?;
        logread::save_state("cline-cli", &progress)?;
        Ok(n)
    })
}

fn read_json(path: &Path) -> Option<(Value, i64)> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_FILE {
        return None;
    }
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or_else(store::now, |d| d.as_secs() as i64);
    // A file caught half written does not parse and is read next time.
    let value = logread::parse_json(&std::fs::read_to_string(path).ok()?).ok()?;
    Some((value, mtime))
}

/// The text the person typed: Cline wraps it in `<user_input …>`. Its own
/// reminders and tool results are user messages too, without the wrapper.
fn typed(message: &Value) -> Option<String> {
    let content = message.get("content")?;
    let texts: Vec<&str> = match content {
        Value::String(s) => vec![s],
        Value::Array(parts) => parts
            .iter()
            .filter(|p| p.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect(),
        _ => return None,
    };
    texts.into_iter().find_map(|t| {
        let rest = t.trim_start().strip_prefix("<user_input")?;
        let body = rest.split_once('>')?.1;
        Some(
            body.rsplit_once("</user_input>")
                .map_or(body, |b| b.0)
                .into(),
        )
    })
}

/// Is it the result of something Cline did?
fn ran(message: &Value) -> bool {
    let parts = message.get("content").and_then(Value::as_array);
    parts.is_some_and(|p| {
        p.iter()
            .any(|p| p.get("type").and_then(Value::as_str) == Some("tool_result"))
    })
}

const QUESTION: &str = "ask_question";

/// The part of a message about Cline's question tool, if it has one.
fn question_part<'a>(message: &'a Value, kind: &str) -> Option<&'a Value> {
    message.get("content")?.as_array()?.iter().find(|p| {
        p.get("type").and_then(Value::as_str) == Some(kind)
            && p.get("name").and_then(Value::as_str) == Some(QUESTION)
    })
}

fn asks(message: &Value) -> bool {
    question_part(message, "tool_use").is_some()
}

/// What you replied to Cline's question.
fn answer(message: &Value) -> Option<&str> {
    let part = question_part(message, "tool_result")?;
    if part.get("is_error").and_then(Value::as_bool) == Some(true) {
        return Some("");
    }
    Some(part.get("content").and_then(Value::as_str).unwrap_or(""))
}

pub(crate) fn read_new_at(now: i64, file: &Path, st: &mut FileState) -> Vec<Event> {
    let mut out = Vec::new();
    let name = file.file_name().map(|n| n.to_string_lossy().into_owned());
    let Some(id) = name
        .as_deref()
        .and_then(|n| n.strip_suffix(".messages.json"))
    else {
        return out;
    };
    // Without the session's own file we can't tell who ran it, or where.
    let Some((session, _)) = read_json(&file.with_file_name(format!("{id}.json"))) else {
        return out;
    };
    if session.get("interactive").and_then(Value::as_bool) != Some(true) {
        return out;
    }
    let cwd = session.get("cwd").and_then(Value::as_str);
    let Some((log, mtime)) = read_json(file) else {
        return out;
    };
    // Helpers Cline starts itself are not you.
    if log
        .get("agent")
        .and_then(Value::as_str)
        .is_some_and(|a| a != "lead")
    {
        return out;
    }
    let after = st.after_ms;
    for m in log
        .get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(ms) = m.get("ts").and_then(Value::as_i64) else {
            continue;
        };
        if ms <= after {
            continue;
        }
        st.after_ms = st.after_ms.max(ms);
        let ts = ms / 1000;
        match m.get("role").and_then(Value::as_str) {
            Some("user") => {
                if let Some(said) = answer(m) {
                    let waited = st
                        .asked
                        .take()
                        .is_some_and(|t| ts - t >= crate::hooks::MIN_ANSWER_SECS);
                    if waited && !said.trim().is_empty() {
                        let stats = crate::hooks::answer_stats(store::prompt_stats(said));
                        out.push(event(ts, TOOL, cwd, EventKind::Prompt(stats)));
                    }
                    st.last = ts;
                    continue;
                }
                let Some(text) = typed(m) else {
                    if st.open && st.asked.is_none() && ran(m) {
                        st.last = ts;
                        // Cline doesn't write anything when it is killed, so say that it was at work.
                        out.push(event(ts, TOOL, cwd, EventKind::AgentTool));
                    }
                    continue;
                };
                if text.trim().is_empty() {
                    continue;
                }
                // A turn that never got a final reply ends at its last activity.
                if st.open && st.asked.take().is_none() {
                    out.push(event(st.last.min(ts), TOOL, cwd, EventKind::AgentStop));
                }
                let stats = store::prompt_stats(&text);
                out.push(event(ts, TOOL, cwd, EventKind::Prompt(stats)));
                st.open = true;
                st.last = ts;
            }
            Some("assistant") if st.open => {
                let working = m
                    .get("content")
                    .and_then(Value::as_array)
                    .is_some_and(|parts| {
                        parts.iter().any(|p| {
                            p.get("type").and_then(Value::as_str) == Some("tool_use")
                                && p.get("name").and_then(Value::as_str) != Some("submit_and_exit")
                        })
                    });
                st.last = ts;
                if asks(m) {
                    // It waits for you, so its run ends here.
                    st.asked = Some(ts);
                    out.push(event(ts, TOOL, cwd, EventKind::AgentStop));
                } else if !working {
                    st.open = false;
                    out.push(event(ts, TOOL, cwd, EventKind::AgentStop));
                }
            }
            _ => {}
        }
    }
    out.retain(|e| logread::plausible(e.ts, now, mtime));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-11-19 12:00 UTC.
    const NOW: i64 = 1_795_089_600;

    /// Shapes copied from a real Cline 3.0.77 session, with the text changed.
    const MESSAGES: &str = r#"{"version":1,"agent":"lead","messages":[
      {"role":"user","ts":1795082400000,"content":[{"type":"text","text":"<user_input mode=\"act\">add a double jump please</user_input>"}]},
      {"role":"user","ts":1795082401000,"content":[{"type":"text","text":"[SYSTEM] keep going"}]},
      {"role":"assistant","ts":1795082405000,"content":[{"type":"tool_use","name":"run_commands","input":{}}]},
      {"role":"user","ts":1795082430000,"content":[{"type":"tool_result","content":"secret output"}]},
      {"role":"assistant","ts":1795082460000,"content":[{"type":"text","text":"done"}]}]}"#;

    fn session(tag: &str, interactive: bool) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("ember-cline-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let meta = format!(r#"{{"interactive":{interactive},"cwd":"/w/game"}}"#);
        std::fs::write(dir.join("s1.json"), meta).unwrap();
        let file = dir.join("s1.messages.json");
        std::fs::write(&file, MESSAGES).unwrap();
        (dir, file)
    }

    #[test]
    fn a_question_ends_the_run_and_the_answer_is_yours() {
        let (dir, file) = session("ask", true);
        std::fs::write(
            &file,
            r#"{"version":1,"agent":"lead","messages":[
      {"role":"user","ts":1795082400000,"content":[{"type":"text","text":"<user_input mode=\"act\">paint the menu for me</user_input>"}]},
      {"role":"assistant","ts":1795082405000,"content":[{"type":"tool_use","id":"c1","name":"ask_question","input":{}}]},
      {"role":"user","ts":1795082445000,"content":[{"type":"tool_result","tool_use_id":"c1","name":"ask_question","content":"dark red"}]},
      {"role":"user","ts":1795082445002,"content":[{"type":"text","text":"<hook_context>The user has answered</hook_context>"}]},
      {"role":"assistant","ts":1795082460000,"content":[{"type":"text","text":"done"}]}]}"#,
        )
        .unwrap();
        let events = read_new_at(NOW, &file, &mut FileState::default());
        let got: Vec<(i64, bool)> = events
            .iter()
            .map(|e| (e.ts - 1_795_082_400, matches!(e.kind, EventKind::Prompt(_))))
            .collect();
        assert_eq!(got, [(0, true), (5, false), (45, true), (60, false)]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn reads_typed_prompts_and_finished_turns_once() {
        let (dir, file) = session("once", true);
        let mut st = FileState::default();
        let events = read_new_at(NOW, &file, &mut st);
        assert_eq!(events.len(), 3, "{events:?}");
        assert_eq!(events[0].project, "game");
        match &events[0].kind {
            EventKind::Prompt(s) => assert_eq!(s.words, 5),
            other => panic!("{other:?}"),
        }
        assert!(matches!(events[1].kind, EventKind::AgentTool));
        assert_eq!(events[1].ts - events[0].ts, 30);
        assert!(matches!(events[2].kind, EventKind::AgentStop));
        assert_eq!(events[2].ts - events[0].ts, 60);
        assert!(!serde_json::to_string(&events).unwrap().contains("jump"));
        assert!(read_new_at(NOW, &file, &mut st).is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_scripted_run_is_not_you() {
        let (dir, file) = session("script", false);
        assert!(read_new_at(NOW, &file, &mut FileState::default()).is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
