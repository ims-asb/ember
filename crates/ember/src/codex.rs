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
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use ember_core::{parse_rfc3339, Event, EventKind};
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
    Some(home.join("sessions")).filter(|d| crate::wsl::may_read(d))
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
    /// A question Codex asked that you haven't answered yet: its id and time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<(String, i64)>,
    /// A subagent's file: the session that started it. What it does is that
    /// session's AI at work, and nothing in it is you.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// Commands whose result isn't in the file yet: their ids and times.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub calls: BTreeMap<String, i64>,
    /// When its AI began to work (true) and was done (false). Only the last one
    /// is kept after a read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub turns: Vec<(i64, bool)>,
}

impl FileProgress {
    fn turn(&mut self, ts: i64, works: bool) {
        if self.turns.last().map(|(_, w)| *w) != Some(works) {
            self.turns.push((ts, works));
        }
    }

    /// Whether its AI was at work at `ts`, if that is known.
    fn works(&self, ts: i64) -> Option<bool> {
        let turn = self.turns.iter().rev().find(|(t, _)| *t <= ts);
        turn.map(|(_, works)| *works)
    }
}

/// The file of the session that events read from `file` belong to.
pub fn session_file<'a>(file: &'a Path, fp: &FileProgress, all: &'a [PathBuf]) -> &'a Path {
    let Some(parent) = &fp.parent else {
        return file;
    };
    let ends = format!("-{parent}.jsonl");
    let of = |f: &&PathBuf| {
        let name = f.file_name().and_then(|n| n.to_str());
        name.is_some_and(|n| n.ends_with(&ends))
    };
    all.iter().find(of).map_or(file, PathBuf::as_path)
}

/// Find every rollout file under `dir`. Symlinks are skipped, so a link can't
/// point Ember at files outside the sessions folder (or loop forever).
pub fn rollout_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries.flatten() {
            let path = e.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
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

/// Events more than this far in the future are clock errors or fakes.
const FUTURE_SLACK: i64 = 300;
/// Events older than this are not imported: the server wouldn't take them anyway.
const MAX_AGE: i64 = 30 * 86_400;

/// Whether an imported event's time is believable. It can't be (much) in the
/// future, older than 30 days, or older than 30 days before the file was last
/// written (a file can't hold lines from long before it existed).
fn plausible(ts: i64, now: i64, file_mtime: i64) -> bool {
    let oldest = (now - MAX_AGE).max(file_mtime.min(now) - MAX_AGE);
    ts <= now + FUTURE_SLACK && ts >= oldest
}

/// Read what is new in all `files`, and move `progress` forward. Each part comes with
/// the file of the session it belongs to.
pub fn read_all<'a>(
    files: &'a [PathBuf],
    progress: &mut Progress,
    project_of: &dyn Fn(&Path) -> String,
) -> Vec<(&'a Path, Vec<Event>)> {
    read_all_at(crate::store::now(), files, progress, project_of)
}

fn read_all_at<'a>(
    now: i64,
    files: &'a [PathBuf],
    progress: &mut Progress,
    project_of: &dyn Fn(&Path) -> String,
) -> Vec<(&'a Path, Vec<Event>)> {
    let mut all = Vec::new();
    for file in files {
        let key = file.to_string_lossy().into_owned();
        let fp = progress.files.entry(key).or_default();
        match read_new_at(now, file, fp, project_of) {
            Ok(found) => all.push((file.as_path(), found)),
            Err(e) => eprintln!("ember: skipped {}: {e}", file.display()),
        }
    }
    for (file, found) in &mut all {
        settle(file, found, files, progress);
    }
    for fp in progress.files.values_mut() {
        let old = fp.turns.len().saturating_sub(1);
        fp.turns.drain(..old);
    }
    all.into_iter()
        .map(|(file, found)| {
            let fp = &progress.files[&*file.to_string_lossy()];
            (session_file(file, fp, files), found)
        })
        .collect()
}

/// A subagent that is done ends its session's work only if it was the last one
/// at it. The main agent isn't woken by it, so nothing comes after that. While
/// the main agent or another subagent works, it is one more sign of that work.
fn settle(file: &Path, found: &mut [Event], files: &[PathBuf], progress: &Progress) {
    let of = |f: &Path| progress.files.get(&*f.to_string_lossy());
    let Some(fp) = of(file).filter(|fp| fp.parent.is_some()) else {
        return;
    };
    let main = of(session_file(file, fp, files)).filter(|m| m.parent.is_none() && !m.skip);
    for e in found {
        if !matches!(e.kind, EventKind::AgentStop) {
            continue;
        }
        let helpers = || progress.files.values().filter(|f| f.parent == fp.parent);
        let last = main.is_some_and(|m| m.works(e.ts) == Some(false))
            && !helpers().any(|f| f.works(e.ts) == Some(true));
        if !last {
            e.kind = EventKind::AgentTool;
        }
    }
}

/// Read the new, complete lines of one session file. Returns the events found
/// and moves `fp` forward. A half-written last line is left for next time.
/// Events with a time that isn't believable are dropped (and not retried).
/// A subagent that is done gives a stop here, which is for [`settle`] to judge.
pub(crate) fn read_new_at(
    now: i64,
    path: &Path,
    fp: &mut FileProgress,
    project_of: &dyn Fn(&Path) -> String,
) -> std::io::Result<Vec<Event>> {
    if std::fs::symlink_metadata(path)?.file_type().is_symlink() {
        return Ok(Vec::new());
    }
    let mut file = File::open(path)?;
    let meta = file.metadata()?;
    let len = meta.len();
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(now, |d| d.as_secs() as i64);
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
    // A line that is not UTF-8 (say, cut off mid-character by a crash) is
    // skipped like any other line that isn't JSON, so the rest of the file
    // is still read and the place moves on past it.
    for line in buf[..complete].split(|b| *b == b'\n') {
        if let Ok(v) = serde_json::from_slice::<Value>(line) {
            let event = parse_line(&v, fp, project_of);
            let began = || turn_began(&v).map(|ts| (ts, true));
            let turn = event.as_ref().map_or_else(began, |e| {
                Some((e.ts, !matches!(e.kind, EventKind::AgentStop)))
            });
            if let Some((ts, works)) = turn.filter(|(ts, _)| plausible(*ts, now, mtime)) {
                fp.turn(ts, works);
                events.extend(event);
            }
        }
    }
    fp.offset += complete as u64;
    Ok(events)
}

/// When the AI began a turn, if this line says so.
fn turn_began(v: &Value) -> Option<i64> {
    let sub = v.pointer("/payload/type")?.as_str()?;
    matches!(sub, "task_started" | "turn_started")
        .then(|| parse_rfc3339(v.get("timestamp")?.as_str()?))
        .flatten()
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
            let subagent = source.is_some_and(|s| s.get("subagent").is_some());
            fp.parent = subagent
                .then(|| p.get("session_id")?.as_str().map(str::to_string))
                .flatten();
            None
        }
        ("turn_context", _) => {
            if let Some(cwd) = p.get("cwd").and_then(Value::as_str) {
                fp.cwd = Some(cwd.to_string());
            }
            None
        }
        // A subagent at work, also after the main agent has answered.
        ("response_item", "function_call" | "function_call_output") if fp.parent.is_some() => {
            Some(event(ts, EventKind::AgentTool, fp, project_of))
        }
        ("event_msg", "task_complete" | "turn_aborted") if fp.parent.is_some() => {
            Some(event(ts, EventKind::AgentStop, fp, project_of))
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
        // A turn that finished, or that you interrupted.
        ("event_msg", "task_complete" | "turn_aborted") => {
            fp.asked = None;
            fp.calls.clear();
            Some(event(ts, EventKind::AgentStop, fp, project_of))
        }
        // Codex asks you something and waits.
        ("response_item", "function_call")
            if p.get("name").and_then(Value::as_str) == Some("request_user_input") =>
        {
            fp.asked = Some((p.get("call_id")?.as_str()?.into(), ts));
            Some(event(ts, EventKind::AgentStop, fp, project_of))
        }
        ("response_item", "function_call") => {
            fp.calls.insert(p.get("call_id")?.as_str()?.into(), ts);
            None
        }
        ("response_item", "function_call_output") => {
            let id = p.get("call_id")?.as_str()?;
            let output = p.get("output").and_then(Value::as_str).unwrap_or("");
            if let Some((_, asked)) = fp.asked.take_if(|(asked, _)| asked == id) {
                let stats = answer(output)?;
                return (ts - asked >= crate::hooks::MIN_ANSWER_SECS)
                    .then(|| event(ts, EventKind::Prompt(stats), fp, project_of));
            }
            let mut ran = event(ts, EventKind::AgentTool, fp, project_of);
            if let Some(secs) = fp.calls.remove(id).and_then(|at| waited(ts - at, output)) {
                ran.diff.get_or_insert_default().secs = secs;
            }
            Some(ran)
        }
        _ => None,
    }
}

/// How long a command waited for your yes before it ran. Codex doesn't log when
/// you gave it, but it writes how long the command itself took, so the rest of
/// the `took` seconds was the wait: `Wall time: 9.8568 seconds`.
fn waited(took: i64, output: &str) -> Option<u32> {
    let line = output
        .lines()
        .take(5)
        .find_map(|l| l.strip_prefix("Wall time: "))?;
    let ran: f64 = line.split(' ').next()?.parse().ok()?;
    let secs = took.saturating_sub(ran.ceil() as i64);
    // Less than this is Codex starting the command.
    (secs > 2)
        .then(|| crate::session_notes::waiting(secs))
        .flatten()
}

/// Your answers, as prompt counts:
/// `{"answers":{"colour":{"answers":["Red"]}}}`.
fn answer(output: &str) -> Option<ember_core::PromptStats> {
    let v: Value = serde_json::from_str(output).ok()?;
    let said: Vec<&str> = v
        .get("answers")?
        .as_object()?
        .values()
        .filter_map(|a| a.get("answers")?.as_array())
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let said = said.join("\n");
    (!said.trim().is_empty()).then(|| crate::hooks::answer_stats(crate::store::prompt_stats(&said)))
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
        EventKind::Prompt(crate::store::prompt_stats(text)),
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
        diff: None,
        session: None,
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

    /// 2026-11-19 12:00 UTC, a couple of hours after the sample session.
    const NOW: i64 = 1_795_089_600;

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
    fn review_one_bad_utf8_byte_does_not_stall_the_file() {
        let dir = tmp("badutf8");
        let file = dir.join("2026/11/19/rollout-bad.jsonl");
        write(&file, &[META, ASK]);
        // A line cut off mid-character by a crash, then more of the session.
        std::fs::OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap()
            .write_all(b"{\"timestamp\":\"x\",\"m\":\"\xe2\x82\n")
            .unwrap();
        write(&file, &[DONE]);
        let mut fp = FileProgress::default();
        let first = read_new_at(NOW, &file, &mut fp, &name);
        eprintln!(
            "after 1st read: offset={} result_is_err={}",
            fp.offset,
            first.is_err()
        );
        write(&file, &[ASK, DONE]);
        let second = read_new_at(NOW, &file, &mut fp, &name);
        eprintln!(
            "after 2nd read (more lines appended): offset={} result={:?}",
            fp.offset,
            second.as_ref().map(|v| v.len())
        );
        std::fs::remove_dir_all(&dir).unwrap();
        // The good prompt and the finished turn are read, the junk line skipped.
        let events = first.expect("the file is read past the junk line");
        assert_eq!(events.len(), 2, "{events:?}");
        // The place moved past the junk: only the new turn is read next time.
        assert_eq!(second.unwrap().len(), 2);
    }

    /// Lines as Codex 0.180.0 writes them, with the text changed.
    #[test]
    fn a_question_ends_the_run_and_the_answer_is_yours() {
        let dir = tmp("question");
        let file = dir.join("rollout-2026-11-19T09-59-59-s1.jsonl");
        let line = |at: &str, payload: &str| {
            format!(
                r#"{{"timestamp":"2026-11-19T{at}Z","type":"response_item","payload":{payload}}}"#
            )
        };
        let ask = r#"{"type":"function_call","name":"request_user_input","namespace":"message_user","call_id":"c1","arguments":"{}"}"#;
        let reply = r#"{"type":"function_call_output","call_id":"c1","output":"{\"answers\":{\"colour\":{\"answers\":[\"dark red\"]}}}"}"#;
        let other = r#"{"type":"function_call_output","call_id":"c0","output":"ok"}"#;
        write(
            &file,
            &[
                META,
                &line("10:10:00", ask),
                &line("10:10:05", other),
                &line("10:10:40", reply),
                // Answered faster than a person can.
                &line("10:11:00", ask),
                &line("10:11:01", reply),
            ],
        );
        let events = read_new_at(NOW, &file, &mut FileProgress::default(), &name).unwrap();
        assert_eq!(events.len(), 4, "{events:?}");
        assert!(matches!(events[0].kind, EventKind::AgentStop));
        // Something else it ran at the same time finished.
        assert!(matches!(events[1].kind, EventKind::AgentTool));
        assert!(matches!(&events[2].kind, EventKind::Prompt(s) if s.words == 2 && !s.generic));
        assert_eq!(events[2].ts - events[0].ts, 40);
        assert!(matches!(events[3].kind, EventKind::AgentStop));
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn item(at: &str, payload: &str) -> String {
        format!(r#"{{"timestamp":"2026-11-19T{at}Z","type":"response_item","payload":{payload}}}"#)
    }

    /// Lines as Codex 0.180.0 writes them.
    #[test]
    fn a_command_that_waited_for_your_yes_says_how_long() {
        let dir = tmp("yes");
        let file = dir.join("rollout-2026-11-19T09-59-59-s1.jsonl");
        let ask = |id: &str| {
            format!(
                r#"{{"type":"function_call","name":"exec_command","arguments":"{{}}","call_id":"{id}"}}"#
            )
        };
        let ran = |id: &str, secs: &str| {
            format!(
                r#"{{"type":"function_call_output","call_id":"{id}","output":"Chunk ID: 1\nWall time: {secs} seconds\nProcess exited with code 0\nOutput:\n"}}"#
            )
        };
        write(
            &file,
            &[
                META,
                ASK,
                &item("10:00:10", &ask("c1")),
                &item("10:00:20", &ran("c1", "9.8568")),
                &item("10:00:25", &ask("c2")),
                &item("10:03:01", &ran("c2", "30.0006")),
                // No time given: nothing is known.
                &item("10:03:10", &ask("c3")),
                &item(
                    "10:04:10",
                    r#"{"type":"function_call_output","call_id":"c3","output":"no"}"#,
                ),
            ],
        );
        let mut fp = FileProgress::default();
        let events = read_new_at(NOW, &file, &mut fp, &name).unwrap();
        let waits: Vec<u32> = events[1..]
            .iter()
            .inspect(|e| assert!(matches!(e.kind, EventKind::AgentTool)))
            .map(|e| e.diff.map_or(0, |d| d.secs))
            .collect();
        assert_eq!(waits, [0, 125, 0]);
        assert!(fp.calls.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_subagent_is_its_sessions_ai_at_work_and_never_you() {
        let dir = tmp("subagent");
        let main = dir.join("2026/11/19/rollout-2026-11-19T09-59-59-s1.jsonl");
        let sub = dir.join("2026/11/19/rollout-2026-11-19T10-00-05-s2.jsonl");
        write(&main, &[META, ASK, DONE]);
        write(
            &sub,
            &[
                r#"{"timestamp":"2026-11-19T10:00:05Z","type":"session_meta","payload":{"session_id":"s1","id":"s2","cwd":"/w/game","source":{"subagent":{"thread_spawn":{"parent_thread_id":"s1"}}},"thread_source":"subagent"}}"#,
                ASK,
                &item(
                    "10:02:00",
                    r#"{"type":"function_call","name":"exec_command","call_id":"c1"}"#,
                ),
                &item(
                    "10:02:30",
                    r#"{"type":"function_call_output","call_id":"c1","output":"ok"}"#,
                ),
                DONE,
            ],
        );
        let files = rollout_files(&dir);
        let mut fp = FileProgress::default();
        let events = read_new_at(NOW, &sub, &mut fp, &name).unwrap();
        assert_eq!(events.len(), 3, "{events:?}");
        // Whether the last one is its session's end as well is for `settle`.
        assert!(matches!(events[0].kind, EventKind::AgentTool));
        assert!(matches!(events[1].kind, EventKind::AgentTool));
        assert!(matches!(events[2].kind, EventKind::AgentStop));
        assert_eq!(session_file(&sub, &fp, &files), main);
        assert_eq!(session_file(&main, &FileProgress::default(), &files), main);
        assert_eq!(session_file(&sub, &fp, &[]), sub);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// 2026-11-19 10:00:00 UTC, when the sample session starts.
    const T0: i64 = NOW - 7200;

    /// The first line of a subagent's file, and its first turn starting.
    fn helper(at: &str, id: &str) -> [String; 2] {
        [
            format!(
                r#"{{"timestamp":"2026-11-19T{at}Z","type":"session_meta","payload":{{"session_id":"s1","id":"{id}","cwd":"/w/game","source":{{"subagent":{{"thread_spawn":{{"parent_thread_id":"s1"}}}}}},"thread_source":"subagent"}}}}"#
            ),
            said(at, r#"{"type":"task_started","turn_id":"h1"}"#),
        ]
    }

    fn said(at: &str, payload: &str) -> String {
        format!(r#"{{"timestamp":"2026-11-19T{at}Z","type":"event_msg","payload":{payload}}}"#)
    }

    fn done(at: &str) -> String {
        said(at, r#"{"type":"task_complete","turn_id":"h1"}"#)
    }

    fn call(at: &str) -> String {
        item(
            at,
            r#"{"type":"function_call","name":"exec_command","call_id":"c1"}"#,
        )
    }

    fn add(path: &Path, lines: &[String]) {
        write(path, &lines.iter().map(String::as_str).collect::<Vec<_>>());
    }

    /// The log as `ember import` makes it.
    struct Log {
        dir: PathBuf,
        progress: Progress,
        events: Vec<Event>,
    }

    impl Log {
        fn new(tag: &str) -> Log {
            Log {
                dir: tmp(tag),
                progress: Progress::default(),
                events: Vec::new(),
            }
        }

        /// The file of a session or subagent that started at `at`.
        fn file(&self, at: &str, id: &str) -> PathBuf {
            let at = at.replace(':', "-");
            self.dir
                .join(format!("2026/11/19/rollout-2026-11-19T{at}-{id}.jsonl"))
        }

        /// Read what was written since the last time. What is remembered goes
        /// through the same JSON as `codex.json`.
        fn import(&mut self) {
            let files = rollout_files(&self.dir);
            let mut new = Vec::new();
            for (session, mut found) in read_all_at(NOW, &files, &mut self.progress, &name) {
                let session = files.iter().position(|f| f == session).unwrap() as u32;
                found.iter_mut().for_each(|e| e.session = Some(session));
                new.extend(found);
            }
            new.sort_by_key(|e| e.ts);
            self.events.extend(new);
            let saved = serde_json::to_string(&self.progress).unwrap();
            self.progress = serde_json::from_str(&saved).unwrap();
        }

        /// When the AI was done, in seconds after the session started.
        fn stops(&self) -> Vec<i64> {
            let stop = |e: &&Event| matches!(e.kind, EventKind::AgentStop);
            self.events.iter().filter(stop).map(|e| e.ts - T0).collect()
        }

        /// Whether a change found by a look at `at` would be taken for the AI's.
        fn taken_for_ai(&self, at: i64) -> bool {
            crate::handedits::agent_in_log(&self.events, "game", T0 + at - 30, T0 + at)
        }
    }

    impl Drop for Log {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// Codex tells the main agent that a subagent is done without waking it
    /// (`inject_fragment_without_turn`), so the subagent's end can be the last
    /// line of all.
    #[test]
    fn your_edits_count_again_once_a_late_subagent_is_done() {
        let mut log = Log::new("late");
        write(&log.file("09:59:59", "s1"), &[META, ASK, DONE]);
        let sub = log.file("10:00:05", "s2");
        add(&sub, &helper("10:00:05", "s2"));
        add(&sub, &[call("10:02:00")]);
        log.import();
        assert_eq!(log.stops(), [61]);
        assert!(log.taken_for_ai(300), "the subagent still works");

        add(&sub, &[done("10:03:00")]);
        log.import();
        assert!(!log.taken_for_ai(300), "nobody but you is there");
        assert_eq!(log.stops(), [61, 180]);

        // You do something: no AI works, so the usual limit for being away holds.
        log.events.push(Event {
            ts: T0 + 320,
            project: "game".into(),
            tool: "git".into(),
            kind: EventKind::Commit,
            diff: None,
            session: None,
        });
        assert!(!crate::activity::only_working(
            &log.events,
            "game",
            T0 + 340
        ));
    }

    /// As in the "subagents" scene of scripts/real-lab, where Ember counted 120
    /// seconds for a person who was there for 88.
    #[test]
    fn what_a_late_subagent_did_is_not_your_reading_time() {
        let mut log = Log::new("late-time");
        write(&log.file("09:59:59", "s1"), &[META, ASK, DONE]);
        let sub = log.file("10:00:05", "s2");
        add(&sub, &helper("10:00:05", "s2"));
        add(&sub, &[call("10:01:10"), done("10:02:00")]);
        add(
            &log.file("09:59:59", "s1"),
            &[said(
                "10:02:20",
                r#"{"type":"user_message","message":"now add a sound to the double jump"}"#,
            )],
        );
        log.import();
        let t = ember_core::credit(&log.events, Default::default())["game"];
        assert_eq!((t.credited, t.agent_alone), (20, 60 + 50));
    }

    #[test]
    fn a_subagents_end_is_no_stop_while_others_work() {
        let mut log = Log::new("others");
        let main = log.file("09:59:59", "s1");
        let (one, two) = (log.file("10:00:05", "s2"), log.file("10:00:06", "s3"));
        write(&main, &[META, ASK]);
        add(&one, &helper("10:00:05", "s2"));
        // The main agent still works.
        add(&one, &[call("10:00:20"), done("10:00:40")]);
        write(&main, &[DONE]);
        log.import();
        assert_eq!(log.stops(), [61]);

        // Two go on after it. The second only thinks, so nothing else says so.
        add(&two, &helper("10:01:10", "s3"));
        add(
            &one,
            &[
                said("10:01:10", r#"{"type":"task_started","turn_id":"h2"}"#),
                call("10:01:30"),
            ],
        );
        log.import();
        add(&one, &[done("10:02:00")]);
        log.import();
        assert_eq!(log.stops(), [61]);
        assert!(log.taken_for_ai(200));
        add(&two, &[done("10:04:00")]);
        log.import();
        assert_eq!(log.stops(), [61, 240]);

        // Your next prompt has the main agent working again when one ends.
        add(
            &main,
            &[said(
                "10:05:00",
                r#"{"type":"user_message","message":"use both of them again"}"#,
            )],
        );
        add(
            &one,
            &[
                said("10:05:10", r#"{"type":"task_started","turn_id":"h3"}"#),
                done("10:06:00"),
            ],
        );
        add(&main, &[done("10:07:00")]);
        log.import();
        assert_eq!(log.stops(), [61, 240, 420]);
    }

    #[test]
    fn a_subagent_of_an_unknown_or_scripted_session_never_stops_one() {
        let sub = [call("10:02:00"), done("10:03:00")];
        // Its session's file isn't there.
        let mut log = Log::new("orphan");
        let file = log.file("10:00:05", "s2");
        add(&file, &helper("10:00:05", "s2"));
        add(&file, &sub);
        log.import();
        assert_eq!((log.events.len(), log.stops()), (2, vec![]));
        // `codex exec` is a script, and nothing of it is logged.
        let mut log = Log::new("exec");
        let meta = META.replace(r#""source":"cli""#, r#""source":"exec""#);
        write(&log.file("09:59:59", "s1"), &[&meta, ASK, DONE]);
        let file = log.file("10:00:05", "s2");
        add(&file, &helper("10:00:05", "s2"));
        add(&file, &sub);
        log.import();
        assert_eq!((log.events.len(), log.stops()), (2, vec![]));
    }

    #[test]
    fn reads_prompts_and_finished_turns_once() {
        let dir = tmp("once");
        let file = dir.join("2026/11/19/rollout-2026-11-19T09-59-59-s1.jsonl");
        write(&file, &[META, ENV, ASK, TOOL, DONE, ABORT]);
        assert_eq!(rollout_files(&dir), vec![file.clone()]);

        let mut fp = FileProgress::default();
        let events = read_new_at(NOW, &file, &mut fp, &name).unwrap();
        assert_eq!(events.len(), 3, "{events:?}");
        assert_eq!(events[0].project, "game");
        assert_eq!(events[0].tool, "codex");
        match &events[0].kind {
            EventKind::Prompt(s) => assert_eq!(s.words, 7),
            other => panic!("{other:?}"),
        }
        assert!(matches!(events[1].kind, EventKind::AgentStop));
        assert_eq!(events[1].ts - events[0].ts, 60);
        // You interrupted the next turn, so it stopped there.
        assert!(matches!(events[2].kind, EventKind::AgentStop));

        // Nothing new: nothing logged again.
        assert!(read_new_at(NOW, &file, &mut fp, &name).unwrap().is_empty());
        // A new turn, the last line still being written.
        write(&file, &[ASK]);
        std::fs::OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap()
            .write_all(br#"{"timestamp":"2026-11-19T10:05"#)
            .unwrap();
        let more = read_new_at(NOW, &file, &mut fp, &name).unwrap();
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
        assert!(read_new_at(NOW, &exec, &mut fp, &name).unwrap().is_empty());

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
        let events = read_new_at(NOW, &both, &mut fp, &name).unwrap();
        assert_eq!(events.len(), 2, "{events:?}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn line(ts: &str) -> String {
        format!(
            r#"{{"timestamp":"{ts}","type":"event_msg","payload":{{"type":"user_message","message":"add a double jump to the player"}}}}"#
        )
    }

    #[test]
    fn events_from_the_future_or_long_ago_are_dropped() {
        let dir = tmp("sane");
        let file = dir.join("2026/11/19/rollout-sane.jsonl");
        let fresh = line("2026-11-19T10:00:01Z");
        let soon = line("2026-11-19T12:04:00Z"); // 4 minutes ahead: clock drift
        let future = line("2026-11-19T12:06:00Z"); // 6 minutes ahead
        let tomorrow = line("2026-11-20T10:00:00Z");
        let old = line("2026-10-19T10:00:00Z"); // 31 days ago
        let edge = line("2026-10-20T13:00:00Z"); // just under 30 days
        write(
            &file,
            &[META, &fresh, &soon, &future, &tomorrow, &old, &edge],
        );
        let mut fp = FileProgress::default();
        let events = read_new_at(NOW, &file, &mut fp, &name).unwrap();
        let times: Vec<i64> = events.iter().map(|e| e.ts).collect();
        assert_eq!(
            times,
            vec![
                parse_rfc3339("2026-11-19T10:00:01Z").unwrap(),
                parse_rfc3339("2026-11-19T12:04:00Z").unwrap(),
                parse_rfc3339("2026-10-20T13:00:00Z").unwrap(),
            ]
        );
        // The dropped lines are not read again next time.
        assert!(read_new_at(NOW, &file, &mut fp, &name).unwrap().is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn plausible_times_follow_the_file_age_too() {
        let now = 10_000_000;
        let day = 86_400;
        assert!(plausible(now, now, now));
        assert!(plausible(now + 300, now, now));
        assert!(!plausible(now + 301, now, now));
        assert!(!plausible(now - 30 * day - 1, now, now));
        // A file last written 40 days ago can't hold anything older than 70
        // days; this is subsumed by the 30-day rule, which still applies.
        assert!(!plausible(now - 35 * day, now, now - 40 * day));
        // A modification time in the future doesn't widen anything.
        assert!(!plausible(now - 31 * day, now, now + 100 * day));
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_not_followed() {
        let dir = tmp("links");
        let outside = tmp("outside");
        let real = outside.join("rollout-real.jsonl");
        write(&real, &[META, ASK]);
        std::os::unix::fs::symlink(&real, dir.join("2026/11/19/rollout-link.jsonl")).unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("2026/folder-link")).unwrap();
        assert!(rollout_files(&dir).is_empty());
        let mut fp = FileProgress::default();
        let link = dir.join("2026/11/19/rollout-link.jsonl");
        assert!(read_new_at(NOW, &link, &mut fp, &name).unwrap().is_empty());
        std::fs::remove_dir_all(dir).unwrap();
        std::fs::remove_dir_all(outside).unwrap();
    }
}
