// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Pi (the `pi` coding agent) keeps one JSON-lines file per session under
//! `~/.pi/agent/sessions/--<folder>--/` (or `$PI_CODING_AGENT_DIR`, and
//! `$PI_CODING_AGENT_SESSION_DIR` when set). Ember reads the new lines: when you
//! sent a prompt (as counts, never the text), when Pi finished answering, and
//! which folder it ran in.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use ember_core::{parse_rfc3339, Event, EventKind};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::logread::{self, env_dir, event, home};
use crate::{session_notes, store};

const TOOL: &str = "pi";

pub fn roots() -> Vec<PathBuf> {
    let agent = env_dir("PI_CODING_AGENT_DIR").or_else(|| home().map(|h| h.join(".pi/agent")));
    agent
        .map(|a| a.join("sessions"))
        .into_iter()
        .chain(env_dir("PI_CODING_AGENT_SESSION_DIR"))
        .filter(|p| crate::wsl::may_read(p))
        .collect()
}

#[derive(Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Progress {
    pub files: BTreeMap<String, FileState>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq)]
pub struct FileState {
    pub offset: u64,
    /// The session's folder, from its first line.
    pub cwd: Option<String>,
    /// A forked session copies its parent's entries, times and all, after its
    /// own header; anything older than the newest entry read so far is a copy.
    pub floor: i64,
    /// A prompt is waiting for Pi to finish.
    pub open: bool,
    /// The time of the last thing Pi did for that prompt.
    pub last: i64,
}

pub fn import() -> Result<usize, String> {
    let dirs: Vec<PathBuf> = roots().into_iter().filter(|d| d.is_dir()).collect();
    if dirs.is_empty() {
        return Ok(0);
    }
    store::locked("pi", || {
        let mut progress: Progress = logread::load_state("pi")?;
        let mut events = Vec::new();
        let now = store::now();
        for dir in &dirs {
            for file in logread::files_under(dir, "jsonl", &|_| true) {
                let key = file.to_string_lossy().into_owned();
                let st = progress.files.entry(key).or_default();
                match read_new_at(now, &file, st) {
                    Ok(found) => {
                        events.extend(session_notes::tagged(found, &file.to_string_lossy()))
                    }
                    Err(e) => eprintln!("ember: skipped {}: {e}", file.display()),
                }
            }
        }
        events.sort_by_key(|e| e.ts);
        let n = events.len();
        // Log first, then remember the place: a crash in between can only
        // mean reading a little again, never losing events.
        store::append_imported(events)?;
        logread::save_state("pi", &progress)?;
        Ok(n)
    })
}

pub(crate) fn read_new_at(
    now: i64,
    path: &Path,
    st: &mut FileState,
) -> std::io::Result<Vec<Event>> {
    let mut events = Vec::new();
    let mut mtime = 0;
    // A big file is read a piece at a time, until nothing new is left.
    loop {
        let before = st.offset;
        let (lines, written, restarted) = logread::new_lines(path, &mut st.offset)?;
        mtime = mtime.max(written);
        if restarted {
            // The file was replaced: its new contents start over, but the
            // place already reached in them is kept.
            *st = FileState {
                offset: st.offset,
                ..FileState::default()
            };
        }
        for line in lines {
            if let Ok(v) = logread::parse_json(&line) {
                feed(&v, st, now, &mut events);
            }
        }
        if st.offset == before {
            break;
        }
    }
    events.retain(|e| logread::plausible(e.ts, now, mtime));
    Ok(events)
}

fn entry_time(v: &Value) -> Option<i64> {
    v.get("timestamp")
        .and_then(Value::as_str)
        .and_then(parse_rfc3339)
        .or_else(|| {
            let ms = v.pointer("/message/timestamp")?.as_i64()?;
            Some(ms / 1000)
        })
}

fn blocks(m: &Value) -> &[Value] {
    m.get("content")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn text(m: &Value) -> String {
    if let Some(s) = m.get("content").and_then(Value::as_str) {
        return s.to_string();
    }
    blocks(m)
        .iter()
        .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|b| b.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n")
}

/// `/skill:name args` is logged with the skill's whole file in front of the
/// args; what you typed is the command and the args.
fn typed(text: &str) -> String {
    let skill = text.strip_prefix("<skill name=\"").and_then(|r| {
        let name = r.split_once('"')?.0;
        let args = r.split_once("\n</skill>")?.1;
        Some(format!("/skill:{name} {}", args.trim()))
    });
    skill.map_or_else(|| text.to_string(), |s| s.trim_end().to_string())
}

fn feed(v: &Value, st: &mut FileState, now: i64, out: &mut Vec<Event>) {
    let kind = v.get("type").and_then(Value::as_str).unwrap_or("");
    if kind == "session" {
        if let Some(c) = v
            .get("cwd")
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty())
        {
            st.cwd = Some(c.to_string());
        }
        if let Some(ts) = entry_time(v).filter(|t| *t <= now + logread::FUTURE_SLACK) {
            st.floor = st.floor.max(ts);
        }
        return;
    }
    if kind != "message" {
        return;
    }
    let (Some(ts), Some(m)) = (entry_time(v), v.get("message")) else {
        return;
    };
    // An entry stamped in the future is a clock error: it would otherwise make
    // every later, correct entry look like a copy of an older one.
    if ts < st.floor || ts > now + logread::FUTURE_SLACK {
        return;
    }
    st.floor = ts;
    let role = m.get("role").and_then(Value::as_str);
    match role {
        Some("user") => {
            let t = typed(&text(m));
            let image = blocks(m)
                .iter()
                .any(|b| b.get("type").and_then(Value::as_str) == Some("image"));
            if t.trim().is_empty() && !image {
                return;
            }
            close(st, ts, out);
            // Only counts are kept; the text itself is dropped here.
            out.push(event(
                ts,
                TOOL,
                st.cwd.as_deref(),
                EventKind::Prompt(crate::store::prompt_stats(&t)),
            ));
            st.open = true;
            st.last = ts;
        }
        Some("assistant") if st.open => {
            st.last = ts;
            let has_calls = blocks(m)
                .iter()
                .any(|b| b.get("type").and_then(Value::as_str) == Some("toolCall"));
            match m.get("stopReason").and_then(Value::as_str) {
                Some("toolUse") => {}
                // Cut off by the length limit, Pi answers each tool call and goes on.
                Some("length") if has_calls => {}
                // Pi retries a failed reply; if it doesn't, the next prompt ends the turn.
                Some("error") => {}
                _ => {
                    out.push(event(ts, TOOL, st.cwd.as_deref(), EventKind::AgentStop));
                    st.open = false;
                }
            }
        }
        Some("toolResult") if st.open => {
            st.last = ts;
            // Pi doesn't write anything when it is killed, so say that it was at work.
            out.push(event(ts, TOOL, st.cwd.as_deref(), EventKind::AgentTool));
        }
        _ => {}
    }
}

/// End a turn that never got a final reply where it last showed activity.
fn close(st: &mut FileState, ts: i64, out: &mut Vec<Event>) {
    if st.open {
        let at = st.last.min(ts);
        out.push(event(at, TOOL, st.cwd.as_deref(), EventKind::AgentStop));
        st.open = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const HEAD: &str = r#"{"type":"session","version":3,"id":"s1","timestamp":"2026-11-19T09:59:59Z","cwd":"/w/game"}"#;
    const ASK: &str = r#"{"type":"message","id":"a","parentId":null,"timestamp":"2026-11-19T10:00:01Z","message":{"role":"user","content":"add a double jump to the player","timestamp":1795082401000}}"#;
    const CALL: &str = r#"{"type":"message","id":"b","parentId":"a","timestamp":"2026-11-19T10:00:05Z","message":{"role":"assistant","content":[{"type":"text","text":"on it"},{"type":"toolCall","id":"c1","name":"edit","arguments":{"path":"p.rs"}}],"stopReason":"toolUse"}}"#;
    const RESULT: &str = r#"{"type":"message","id":"c","parentId":"b","timestamp":"2026-11-19T10:00:30Z","message":{"role":"toolResult","toolCallId":"c1","content":[{"type":"text","text":"ok"}]}}"#;
    const DONE: &str = r#"{"type":"message","id":"d","parentId":"c","timestamp":"2026-11-19T10:01:01Z","message":{"role":"assistant","content":[{"type":"text","text":"done"}],"stopReason":"stop"}}"#;
    const ASK2: &str = r#"{"type":"message","id":"e","parentId":"d","timestamp":"2026-11-19T10:05:00Z","message":{"role":"user","content":[{"type":"text","text":"now fix it"}]}}"#;
    const FAIL: &str = r#"{"type":"message","id":"f","parentId":"e","timestamp":"2026-11-19T10:05:20Z","message":{"role":"assistant","content":[],"stopReason":"error"}}"#;
    const ASK3: &str = r#"{"type":"message","id":"g","parentId":"f","timestamp":"2026-11-19T10:09:00Z","message":{"role":"user","content":"try again please"}}"#;

    /// 2026-11-19 12:00 UTC.
    const NOW: i64 = 1_795_089_600;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ember-pi-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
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

    #[test]
    fn reads_prompts_and_finished_turns_once() {
        let dir = tmp("once");
        let file = dir.join("--w-game--").join("t_s1.jsonl");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        write(&file, &[HEAD, ASK, CALL, RESULT, DONE]);
        assert_eq!(
            logread::files_under(&dir, "jsonl", &|_| true),
            vec![file.clone()]
        );

        let mut st = FileState::default();
        let events = read_new_at(NOW, &file, &mut st).unwrap();
        assert_eq!(events.len(), 3, "{events:?}");
        assert_eq!(events[0].project, "game");
        assert_eq!(events[0].tool, "pi");
        match &events[0].kind {
            EventKind::Prompt(s) => assert_eq!(s.words, 7),
            other => panic!("{other:?}"),
        }
        // The tool-use reply in the middle did not end the turn. It says that Pi was at work.
        assert!(matches!(events[1].kind, EventKind::AgentTool));
        assert_eq!(events[1].ts - events[0].ts, 29);
        assert!(matches!(events[2].kind, EventKind::AgentStop));
        assert_eq!(events[2].ts - events[0].ts, 60);

        assert!(read_new_at(NOW, &file, &mut st).unwrap().is_empty());
        // Another prompt, with the next line still being written.
        write(&file, &[ASK2]);
        std::fs::OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap()
            .write_all(br#"{"type":"message","timest"#)
            .unwrap();
        let more = read_new_at(NOW, &file, &mut st).unwrap();
        assert_eq!(more.len(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_failed_reply_ends_at_its_last_activity_when_the_next_prompt_comes() {
        let dir = tmp("fail");
        let file = dir.join("s.jsonl");
        write(&file, &[HEAD, ASK2, FAIL, ASK3]);
        let events = read_new_at(NOW, &file, &mut FileState::default()).unwrap();
        let kinds: Vec<_> = events
            .iter()
            .map(|e| matches!(e.kind, EventKind::AgentStop))
            .collect();
        assert_eq!(kinds, [false, true, false]);
        assert_eq!(
            events[1].ts,
            events[0].ts + 20,
            "stopped when the error landed"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn forks_do_not_repeat_the_old_sessions_entries() {
        let dir = tmp("fork");
        let file = dir.join("fork.jsonl");
        // The fork's header comes first, then copies of older entries.
        let fork_head = r#"{"type":"session","version":3,"id":"s2","timestamp":"2026-11-19T10:04:00Z","cwd":"/w/game"}"#;
        write(&file, &[fork_head, ASK, DONE, ASK2]);
        let events = read_new_at(NOW, &file, &mut FileState::default()).unwrap();
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0].ts, parse_rfc3339("2026-11-19T10:05:00Z").unwrap());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn skills_count_as_what_you_typed() {
        let t = typed(
            "<skill name=\"review\" location=\"x\">\nlots of text\n</skill>\n\nlook at the diff",
        );
        assert_eq!(t, "/skill:review look at the diff");
        assert_eq!(typed("hello"), "hello");
    }

    #[test]
    fn untrustworthy_times_are_dropped() {
        let dir = tmp("old");
        let file = dir.join("s.jsonl");
        write(&file, &[HEAD, ASK, DONE]);
        // Pretend it is months later: the events are too old to import.
        let events = read_new_at(NOW + 90 * 86_400, &file, &mut FileState::default()).unwrap();
        assert!(events.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
