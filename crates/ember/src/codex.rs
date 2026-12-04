// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! OpenAI Codex support. Codex keeps a log of each session ("rollout" files under
//! `~/.codex/sessions`), so there is nothing to install: Ember reads the new
//! part of those files whenever it reports, syncs, exports or makes a receipt.
//!
//! From each session it takes only what the credit rules need: when you sent a
//! prompt (as word and character counts, never the text), when Codex finished a
//! turn, and which project folder it ran in.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use ember_core::{parse_rfc3339, Event, EventKind, PromptStats};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Text Codex adds to a session on its own, which isn't something you typed.
const INJECTED_PREFIXES: &[&str] = &[
    "<environment_context>",
    "<user_instructions>",
    "<instructions>",
    "<turn_aborted>",
    "<subagent_notification>",
    "# AGENTS.md instructions",
];

pub fn sessions_dir() -> Option<PathBuf> {
    let home = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(|h| PathBuf::from(h).join(".codex"))
        })?;
    Some(home.join("sessions"))
}

/// How far each session file has been read, so every import picks up where the
/// last one stopped and nothing is logged twice.
#[derive(Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Progress {
    pub files: BTreeMap<String, FileProgress>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq)]
pub struct FileProgress {
    pub offset: u64,
    /// The session's working folder, from its first lines.
    pub cwd: Option<String>,
    /// Interactive sessions only; `codex exec` runs are scripts, not you.
    pub skip: bool,
    /// Newer Codex versions log each prompt twice (as an event and as an
    /// item); once we've seen the item form we ignore the other.
    pub items: bool,
}

/// Find every rollout file under `dir`.
pub fn rollout_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries.flatten() {
            let path = e.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|x| x == "jsonl")
                && path
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with("rollout-"))
            {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

/// Read the new, complete lines of one session file. Returns the events found
/// and moves `fp` forward. A half-written last line is left for next time.
pub fn read_new(
    path: &Path,
    fp: &mut FileProgress,
    project_of: &dyn Fn(&Path) -> String,
) -> std::io::Result<Vec<Event>> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    if len < fp.offset {
        // The file was replaced; start over.
        *fp = FileProgress::default();
    }
    file.seek(SeekFrom::Start(fp.offset))?;
    let mut buf = Vec::new();
    file.take(len - fp.offset).read_to_end(&mut buf)?;
    let complete = match buf.iter().rposition(|b| *b == b'\n') {
        Some(i) => i + 1,
        None => return Ok(Vec::new()),
    };
    let mut events = Vec::new();
    for line in BufReader::new(&buf[..complete]).lines() {
        let line = line?;
        if let Ok(v) = serde_json::from_str::<Value>(&line) {
            if let Some(e) = parse_line(&v, fp, project_of) {
                events.push(e);
            }
        }
    }
    fp.offset += complete as u64;
    Ok(events)
}

fn parse_line(
    v: &Value,
    fp: &mut FileProgress,
    project_of: &dyn Fn(&Path) -> String,
) -> Option<Event> {
    let ts = parse_rfc3339(v.get("timestamp")?.as_str()?)?;
    let p = v.get("payload")?;
    let kind = v.get("type").and_then(Value::as_str).unwrap_or("");
    let sub = p.get("type").and_then(Value::as_str).unwrap_or("");
    match (kind, sub) {
        ("session_meta", _) => {
            if let Some(cwd) = p.get("cwd").and_then(Value::as_str) {
                fp.cwd = Some(cwd.to_string());
            }
            let source = p.get("source");
            fp.skip = source.is_some_and(|s| s.as_str() == Some("exec") || s.is_object())
                || p.get("thread_source")
                    .and_then(Value::as_str)
                    .is_some_and(|s| s != "user");
            None
        }
        ("turn_context", _) => {
            if let Some(cwd) = p.get("cwd").and_then(Value::as_str) {
                fp.cwd = Some(cwd.to_string());
            }
            None
        }
        _ if fp.skip => None,
        ("event_msg", "user_message") if !fp.items => prompt(
            ts,
            p.get("message").and_then(Value::as_str)?,
            fp,
            project_of,
        ),
        ("event_msg", "item_completed") => {
            let item = p.get("item")?;
            if item.get("type").and_then(Value::as_str) != Some("UserMessage") {
                return None;
            }
            fp.items = true;
            let text: Vec<&str> = item
                .get("content")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|c| c.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|c| c.get("text").and_then(Value::as_str))
                .collect();
            prompt(ts, &text.join("\n"), fp, project_of)
        }
        // A finished turn. An interrupted one (`turn_aborted`) logs nothing,
        // the same as stopping Claude Code mid-run.
        ("event_msg", "task_complete") => Some(event(ts, EventKind::AgentStop, fp, project_of)),
        _ => None,
    }
}

fn prompt(
    ts: i64,
    text: &str,
    fp: &FileProgress,
    project_of: &dyn Fn(&Path) -> String,
) -> Option<Event> {
    let t = text.trim_start();
    if t.is_empty() || INJECTED_PREFIXES.iter().any(|p| t.starts_with(p)) {
        return None;
    }
    // Only counts are kept; the text itself is dropped here.
    Some(event(
        ts,
        EventKind::Prompt(PromptStats::from_text(text)),
        fp,
        project_of,
    ))
}

fn event(
    ts: i64,
    kind: EventKind,
    fp: &FileProgress,
    project_of: &dyn Fn(&Path) -> String,
) -> Event {
    let project = fp
        .cwd
        .as_deref()
        .map(|c| project_of(Path::new(c)))
        .unwrap_or_else(|| "unknown".into());
    Event {
        ts,
        project,
        tool: "codex".into(),
        kind,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const META: &str = r#"{"timestamp":"2026-11-19T09:59:59Z","type":"session_meta","payload":{"id":"s1","cwd":"/w/game","source":"cli"}}"#;
    const ENV: &str = r#"{"timestamp":"2026-11-19T10:00:00Z","type":"event_msg","payload":{"type":"user_message","message":"<environment_context>cwd</environment_context>"}}"#;
    const ASK: &str = r#"{"timestamp":"2026-11-19T10:00:01Z","type":"event_msg","payload":{"type":"user_message","message":"add a double jump to the player"}}"#;
    const TOOL: &str = r#"{"timestamp":"2026-11-19T10:00:05Z","type":"response_item","payload":{"type":"function_call","name":"shell"}}"#;
    const DONE: &str = r#"{"timestamp":"2026-11-19T10:01:01Z","type":"event_msg","payload":{"type":"task_complete","turn_id":"t1"}}"#;
    const ABORT: &str = r#"{"timestamp":"2026-11-19T10:02:00Z","type":"event_msg","payload":{"type":"turn_aborted","reason":"interrupted"}}"#;

    fn name(p: &Path) -> String {
        p.file_name().unwrap().to_string_lossy().into_owned()
    }

    fn write(path: &Path, lines: &[&str]) {
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        for l in lines {
            writeln!(f, "{l}").unwrap();
        }
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ember-codex-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("2026/11/19")).unwrap();
        d
    }

    #[test]
    fn reads_prompts_and_finished_turns_once() {
        let dir = tmp("once");
        let file = dir.join("2026/11/19/rollout-2026-11-19T09-59-59-s1.jsonl");
        write(&file, &[META, ENV, ASK, TOOL, DONE, ABORT]);
        assert_eq!(rollout_files(&dir), vec![file.clone()]);

        let mut fp = FileProgress::default();
        let events = read_new(&file, &mut fp, &name).unwrap();
        assert_eq!(events.len(), 2, "{events:?}");
        assert_eq!(events[0].project, "game");
        assert_eq!(events[0].tool, "codex");
        match &events[0].kind {
            EventKind::Prompt(s) => assert_eq!(s.words, 7),
            other => panic!("{other:?}"),
        }
        assert!(matches!(events[1].kind, EventKind::AgentStop));
        assert_eq!(events[1].ts - events[0].ts, 60);

        // Nothing new: nothing logged again.
        assert!(read_new(&file, &mut fp, &name).unwrap().is_empty());
        // A new turn, the last line still being written.
        write(&file, &[ASK]);
        std::fs::OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap()
            .write_all(br#"{"timestamp":"2026-11-19T10:05"#)
            .unwrap();
        let more = read_new(&file, &mut fp, &name).unwrap();
        assert_eq!(more.len(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn scripted_runs_and_duplicate_prompts_are_skipped() {
        let dir = tmp("skip");
        let exec = dir.join("2026/11/19/rollout-exec.jsonl");
        write(
            &exec,
            &[
                r#"{"timestamp":"2026-11-19T09:59:59Z","type":"session_meta","payload":{"cwd":"/w/game","source":"exec"}}"#,
                ASK,
                DONE,
            ],
        );
        let mut fp = FileProgress::default();
        assert!(read_new(&exec, &mut fp, &name).unwrap().is_empty());

        // Newer Codex logs the prompt as an item and as an event; count it once.
        let both = dir.join("2026/11/19/rollout-both.jsonl");
        write(
            &both,
            &[
                META,
                r#"{"timestamp":"2026-11-19T10:00:01Z","type":"event_msg","payload":{"type":"item_completed","item":{"type":"UserMessage","content":[{"type":"text","text":"add a double jump"}]}}}"#,
                ASK,
                DONE,
            ],
        );
        let mut fp = FileProgress::default();
        let events = read_new(&both, &mut fp, &name).unwrap();
        assert_eq!(events.len(), 2, "{events:?}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
