// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Cline, Roo Code and Kilo Code support. These VS Code extensions keep each
//! task's conversation in `ui_messages.json` under the editor's global storage,
//! so there is nothing to install: Ember reads the new messages whenever it
//! reports, syncs, exports or makes a receipt.
//!
//! From each task it takes only what the credit rules need: when you sent a
//! prompt (as word and character counts, never the text), when the agent
//! finished a turn, and which project folder it ran in.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use ember_core::{Event, EventKind};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The extensions we read: Ember's tool name and the folder name VS Code uses.
const EXTENSIONS: &[(&str, &str)] = &[
    ("cline", "saoudrizwan.claude-dev"),
    ("roo-code", "rooveterinaryinc.roo-cline"),
    ("kilo-code", "kilocode.kilo-code"),
];

/// Editors that run VS Code extensions, as their per-user config folder names.
const EDITORS: &[&str] = &["Code", "Code - Insiders", "VSCodium", "Cursor", "Windsurf"];

/// Files bigger than this are skipped rather than loaded into memory.
const MAX_FILE: u64 = 64 * 1024 * 1024;
/// Events more than this far in the future are clock errors or fakes.
const FUTURE_SLACK: i64 = 300;
/// Events older than this are not imported: the server wouldn't take them anyway.
const MAX_AGE: i64 = 30 * 86_400;

/// One task file and the tool that wrote it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskFile {
    pub tool: &'static str,
    pub path: PathBuf,
}

/// How far each task has been read, so every import picks up where the last
/// one stopped and nothing is logged twice.
#[derive(Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Progress {
    pub files: BTreeMap<String, FileProgress>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq)]
pub struct FileProgress {
    /// Messages already handled.
    pub next: usize,
    /// File size at the last read; an unchanged file isn't parsed again.
    pub len: u64,
    /// The task's working folder, once seen.
    pub cwd: Option<String>,
}

/// Where the editors keep their per-user data, for this machine.
fn editor_bases() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(dir) = std::env::var_os("EMBER_VSCODE_DIR") {
        out.push(PathBuf::from(dir));
        return out;
    }
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    let base = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        home.as_ref()
            .map(|h| PathBuf::from(h).join("Library/Application Support"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| home.as_ref().map(|h| PathBuf::from(h).join(".config")))
    };
    if let Some(b) = base {
        out.extend(EDITORS.iter().map(|e| b.join(e)));
    }
    out.retain(|p| crate::wsl::may_read(p));
    out
}

/// Every `ui_messages.json` that exists. Symlinks are skipped, so a link can't
/// point Ember at files outside the task folders.
pub fn task_files() -> Vec<TaskFile> {
    let mut out = Vec::new();
    for base in editor_bases() {
        for (tool, id) in EXTENSIONS {
            let tasks = base.join("User/globalStorage").join(id).join("tasks");
            out.extend(files_in(tool, &tasks));
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

fn files_in(tool: &'static str, tasks: &Path) -> Vec<TaskFile> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(tasks) else {
        return out;
    };
    for e in entries.flatten() {
        let dir = e.path();
        let Ok(meta) = std::fs::symlink_metadata(&dir) else {
            continue;
        };
        if !meta.is_dir() {
            continue;
        }
        let path = dir.join("ui_messages.json");
        if std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
            out.push(TaskFile { tool, path });
        }
    }
    out
}

/// Whether an imported event's time is believable: not (much) in the future,
/// not older than 30 days, and not older than 30 days before the file was
/// last written.
fn plausible(ts: i64, now: i64, file_mtime: i64) -> bool {
    let oldest = (now - MAX_AGE).max(file_mtime.min(now) - MAX_AGE);
    ts <= now + FUTURE_SLACK && ts >= oldest
}

/// Read the new, finished messages of one task file.
pub fn read_new(
    file: &TaskFile,
    fp: &mut FileProgress,
    project_of: &dyn Fn(&Path) -> String,
) -> std::io::Result<Vec<Event>> {
    read_new_at(crate::store::now(), file, fp, project_of)
}

pub(crate) fn read_new_at(
    now: i64,
    file: &TaskFile,
    fp: &mut FileProgress,
    project_of: &dyn Fn(&Path) -> String,
) -> std::io::Result<Vec<Event>> {
    let meta = std::fs::symlink_metadata(&file.path)?;
    if meta.file_type().is_symlink() || meta.len() > MAX_FILE {
        return Ok(Vec::new());
    }
    if meta.len() == fp.len {
        return Ok(Vec::new());
    }
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(now, |d| d.as_secs() as i64);
    let text = std::fs::read_to_string(&file.path)?;
    // A half-written file isn't valid JSON yet; try again next time.
    let Ok(Value::Array(msgs)) = crate::logread::parse_json(&text) else {
        return Ok(Vec::new());
    };
    fp.len = meta.len();
    // Streaming messages are rewritten until they finish: only trust the
    // part of the list before the first unfinished one.
    let done = msgs
        .iter()
        .position(|m| m.get("partial").and_then(Value::as_bool) == Some(true))
        .unwrap_or(msgs.len());
    // The task was rewound (a checkpoint restore): don't read it twice.
    fp.next = fp.next.min(done);
    // The folder shows up in the agent's first request, just after the task
    // you typed, so look for it before logging anything.
    if fp.cwd.is_none() {
        fp.cwd = msgs[..done].iter().find_map(working_folder);
    }
    let mut events = Vec::new();
    for (i, m) in msgs.iter().enumerate().take(done).skip(fp.next) {
        if let Some((ts, kind)) = classify(i, m) {
            if plausible(ts, now, mtime) {
                events.push(event(file.tool, ts, kind, fp, project_of));
            }
        }
    }
    fp.next = done;
    Ok(events)
}

/// The kinds of message that matter. `index` is the position in the task:
/// the first message is the task you typed, later ones are your follow-ups.
fn classify(index: usize, m: &Value) -> Option<(i64, EventKind)> {
    let ts = m.get("ts")?.as_i64()? / 1000;
    let text = m.get("text").and_then(Value::as_str).unwrap_or("");
    if let Some(say) = m.get("say").and_then(Value::as_str) {
        return match say {
            "user_feedback" | "user_feedback_diff" => prompt(ts, text),
            "text" if index == 0 => prompt(ts, text),
            "completion_result" => Some((ts, EventKind::AgentStop)),
            _ => None,
        };
    }
    // The agent stopped to wait for you.
    match m.get("ask").and_then(Value::as_str)? {
        "completion_result" | "followup" | "plan_mode_respond" => Some((ts, EventKind::AgentStop)),
        _ => None,
    }
}

fn prompt(ts: i64, text: &str) -> Option<(i64, EventKind)> {
    if text.trim().is_empty() {
        return None;
    }
    // Only counts are kept; the text itself is dropped here.
    Some((ts, EventKind::Prompt(crate::store::prompt_stats(text))))
}

/// The folder a task ran in. The agent's first request carries it in its
/// environment details; only the path is kept.
fn working_folder(m: &Value) -> Option<String> {
    if m.get("say").and_then(Value::as_str) != Some("api_req_started") {
        return None;
    }
    let text = m.get("text").and_then(Value::as_str)?;
    for marker in [
        "Current Working Directory (",
        "Current Workspace Directory (",
    ] {
        if let Some(i) = text.find(marker) {
            let rest = &text[i + marker.len()..];
            // The line reads `(<folder>) Files`, and a folder's name can hold
            // brackets of its own, so look for the end of the line first.
            let end = rest
                .find(") Files")
                .filter(|e| !rest[..*e].contains('\n') && !rest[..*e].contains("\\n"))
                .or_else(|| rest.find(')'))?;
            let path = rest[..end].trim();
            if !path.is_empty() {
                return Some(path.to_string());
            }
        }
    }
    None
}

fn event(
    tool: &str,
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
        tool: tool.into(),
        kind,
        diff: None,
        session: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // 2026-11-19 10:00:00 UTC in milliseconds, and "now" a couple of hours later.
    const T0: i64 = 1_795_082_400_000;
    const NOW: i64 = 1_795_089_600;

    fn name(p: &Path) -> String {
        p.file_name().unwrap().to_string_lossy().into_owned()
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ember-taskui-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn task(tool: &'static str, dir: &Path, json: &str) -> TaskFile {
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join("ui_messages.json");
        std::fs::write(&path, json).unwrap();
        TaskFile { tool, path }
    }

    fn sample(extra: &str) -> String {
        format!(
            r#"[
            {{"ts":{T0},"type":"say","say":"text","text":"add a double jump to the player"}},
            {{"ts":{a},"type":"say","say":"api_req_started","text":"{{\"request\":\"<task>x</task>\\n# Current Working Directory (/w/game) Files\\nsrc/\"}}"}},
            {{"ts":{b},"type":"say","say":"text","text":"Sure, editing player.rs"}},
            {{"ts":{c},"type":"say","say":"completion_result","text":"Done"}}{extra}
            ]"#,
            a = T0 + 1000,
            b = T0 + 5000,
            c = T0 + 60_000,
        )
    }

    #[test]
    fn reads_prompts_and_finished_turns_once() {
        let dir = tmp("once");
        let f = task("cline", &dir.join("1"), &sample(""));
        let mut fp = FileProgress::default();
        let events = read_new_at(NOW, &f, &mut fp, &name).unwrap();
        assert_eq!(events.len(), 2, "{events:?}");
        assert_eq!(events[0].project, "game");
        assert_eq!(events[0].tool, "cline");
        match &events[0].kind {
            EventKind::Prompt(s) => assert_eq!(s.words, 7),
            other => panic!("{other:?}"),
        }
        assert!(matches!(events[1].kind, EventKind::AgentStop));
        assert_eq!(events[1].ts - events[0].ts, 60);
        // The agent's own text and the project path never became part of an event.
        assert!(!format!("{events:?}").contains("editing"));

        // Nothing new: nothing logged again, even after a rewrite of equal size.
        assert!(read_new_at(NOW, &f, &mut fp, &name).unwrap().is_empty());

        // A follow-up the person typed, and a question the agent asked.
        let extra = format!(
            r#",{{"ts":{},"type":"say","say":"user_feedback","text":"now make it higher please"}},
            {{"ts":{},"type":"ask","ask":"followup","text":"which key?"}},
            {{"ts":{},"type":"ask","ask":"tool","text":"{{}}"}}"#,
            T0 + 120_000,
            T0 + 130_000,
            T0 + 131_000
        );
        std::fs::write(&f.path, sample(&extra)).unwrap();
        let more = read_new_at(NOW, &f, &mut fp, &name).unwrap();
        assert_eq!(more.len(), 2, "{more:?}");
        assert!(matches!(more[0].kind, EventKind::Prompt(_)));
        assert!(matches!(more[1].kind, EventKind::AgentStop));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn unfinished_messages_and_broken_files_wait() {
        let dir = tmp("partial");
        let streaming = r#"{"ts":1795082460000,"type":"say","say":"completion_result","text":"Do","partial":true}"#;
        let f = task(
            "roo-code",
            &dir.join("1"),
            &sample(&format!(",{streaming}")),
        );
        let mut fp = FileProgress::default();
        let events = read_new_at(NOW, &f, &mut fp, &name).unwrap();
        assert_eq!(events.len(), 2);

        // Once it finishes it is read, once.
        std::fs::write(
            &f.path,
            sample(&format!(",{}", streaming.replace(",\"partial\":true", ""))),
        )
        .unwrap();
        let events = read_new_at(NOW, &f, &mut fp, &name).unwrap();
        assert_eq!(events.len(), 1, "{events:?}");

        // A file caught mid-write is ignored, not an error.
        std::fs::write(&f.path, "[{\"ts\":1").unwrap();
        assert!(read_new_at(NOW, &f, &mut fp, &name).unwrap().is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rewound_tasks_are_not_counted_twice() {
        let dir = tmp("rewind");
        let f = task("kilo-code", &dir.join("1"), &sample(""));
        let mut fp = FileProgress::default();
        assert_eq!(read_new_at(NOW, &f, &mut fp, &name).unwrap().len(), 2);
        // A checkpoint restore shortens the list.
        std::fs::write(
            &f.path,
            format!(r#"[{{"ts":{T0},"type":"say","say":"text","text":"add a double jump"}}]"#),
        )
        .unwrap();
        assert!(read_new_at(NOW, &f, &mut fp, &name).unwrap().is_empty());
        assert_eq!(fp.next, 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn times_from_the_future_or_long_ago_are_dropped() {
        let dir = tmp("sane");
        let msg = |ms: i64| {
            format!(
                r#"{{"ts":{ms},"type":"say","say":"user_feedback","text":"add a double jump"}}"#
            )
        };
        let json = format!(
            "[{},{},{}]",
            msg(T0),
            msg((NOW + 6 * 60) * 1000),
            msg((NOW - 31 * 86_400) * 1000)
        );
        let f = task("cline", &dir.join("1"), &json);
        let mut fp = FileProgress::default();
        let events = read_new_at(NOW, &f, &mut fp, &name).unwrap();
        assert_eq!(events.len(), 1, "{events:?}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn finds_task_files_for_each_extension() {
        let dir = tmp("find");
        for (_, id) in EXTENSIONS {
            task("x", &dir.join(id).join("tasks/t1"), "[]");
        }
        std::fs::create_dir_all(dir.join("saoudrizwan.claude-dev/tasks/empty")).unwrap();
        let found = files_in("cline", &dir.join("saoudrizwan.claude-dev/tasks"));
        assert_eq!(found.len(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_not_followed() {
        let dir = tmp("links");
        let outside = tmp("outside");
        task("x", &outside.join("t"), "[]");
        std::fs::create_dir_all(dir.join("tasks")).unwrap();
        std::os::unix::fs::symlink(outside.join("t"), dir.join("tasks/linked")).unwrap();
        assert!(files_in("cline", &dir.join("tasks")).is_empty());
        let real = task("cline", &dir.join("tasks/real"), &sample(""));
        std::os::unix::fs::symlink(&real.path, dir.join("link.json")).unwrap();
        let link = TaskFile {
            tool: "cline",
            path: dir.join("link.json"),
        };
        let mut fp = FileProgress::default();
        assert!(read_new_at(NOW, &link, &mut fp, &name).unwrap().is_empty());
        std::fs::remove_dir_all(dir).unwrap();
        std::fs::remove_dir_all(outside).unwrap();
    }
}
