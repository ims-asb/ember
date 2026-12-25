// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Freebuff (and Codebuff, which stores chats the same way) keeps each chat in
//! `~/.config/manicode/projects/<folder>/chats/<chat>/` (or
//! `$FREEBUFF_CONFIG_DIR`): `chat-messages.json` with what was said, and
//! `run-state.json` with the project folder. Both are rewritten whole, so Ember
//! reads each changed chat and remembers the last prompt and finished turn it
//! logged. It takes only when you sent a prompt (counts, never the text) and
//! when Freebuff finished.
//!
//! The CLI names messages after the millisecond it made them: `user-<ms>` for
//! what you typed, `ai-<ms>-<random>` for each reply, `sys-<ms>` for notices.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use ember_core::{Event, EventKind, PromptStats};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::logread::{self, env_dir, event, home};
use crate::{session_notes, store};

const TOOL: &str = "freebuff";
const MESSAGES: &str = "chat-messages.json";
const RUN_STATE: &str = "run-state.json";
/// Bigger files are not read: a chat that large is not worth the memory.
const MAX_FILE: u64 = 64 * 1024 * 1024;

pub fn roots() -> Vec<PathBuf> {
    env_dir("FREEBUFF_CONFIG_DIR")
        .filter(|p| p.is_absolute())
        .or_else(|| home().map(|h| h.join(".config/manicode")))
        .into_iter()
        .filter(|p| crate::wsl::may_read(p))
        .collect()
}

#[derive(Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Progress {
    pub chats: BTreeMap<String, ChatState>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq)]
pub struct ChatState {
    /// The newest prompt logged, in milliseconds.
    pub prompts: i64,
    /// The prompt (in milliseconds) of the newest finished turn logged.
    pub stops: i64,
}

/// `<root>/projects/<folder>/chats/<chat>/` for every chat there is.
fn chat_dirs(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for project in std::fs::read_dir(root.join("projects"))
        .into_iter()
        .flatten()
        .flatten()
    {
        for chat in std::fs::read_dir(project.path().join("chats"))
            .into_iter()
            .flatten()
            .flatten()
        {
            let path = chat.path();
            // A symlink could point anywhere.
            let plain = std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir());
            if plain && path.join(MESSAGES).is_file() {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

pub fn import() -> Result<usize, String> {
    let roots: Vec<PathBuf> = roots().into_iter().filter(|d| d.is_dir()).collect();
    if roots.is_empty() {
        return Ok(0);
    }
    store::locked("freebuff", || {
        let mut progress: Progress = logread::load_state("freebuff")?;
        let mut events = Vec::new();
        let now = store::now();
        for root in &roots {
            for dir in chat_dirs(root) {
                let st = progress
                    .chats
                    .entry(dir.to_string_lossy().into_owned())
                    .or_default();
                let found = read_chat_at(now, &dir, st);
                events.extend(session_notes::tagged(found, &dir.to_string_lossy()));
            }
        }
        events.sort_by_key(|e| e.ts);
        let n = events.len();
        store::append_imported(events)?;
        logread::save_state("freebuff", &progress)?;
        Ok(n)
    })
}

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

/// The time in a message id like `user-1795082400000`, in seconds.
fn named_at(id: &str, prefix: &str) -> Option<f64> {
    let rest = id.strip_prefix(prefix)?;
    let ms = if prefix == "ai-" {
        rest.split_once('-')?.0
    } else {
        rest
    };
    if ms.len() != 13 || !ms.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(ms.parse::<u64>().ok()? as f64 / 1000.0)
}

fn bubble_at(m: &Value) -> Option<f64> {
    (s(m, "variant") == Some("user"))
        .then(|| named_at(s(m, "id")?, "user-"))
        .flatten()
}

fn shell_at(m: &Value) -> Option<f64> {
    (s(m, "variant") == Some("ai"))
        .then(|| named_at(s(m, "id")?, "ai-"))
        .flatten()
}

/// A tool call's id is base64url of the low 32 bits of the millisecond it was
/// made followed by 32 random bits; `near` (any time close to it) supplies the
/// rest. Gives the time of the call in seconds.
fn call_at(id: &str, near: f64) -> Option<f64> {
    if id.len() != 11 {
        return None;
    }
    let mut bits: u128 = 0;
    for b in id.bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return None,
        };
        bits = bits << 6 | u128::from(v);
    }
    if bits & 3 != 0 {
        return None;
    }
    let low = (bits >> 34) as i64;
    let near = (near * 1000.0) as i64;
    let mut ms = (near & !0xffff_ffff) | low;
    if ms < near - (1 << 31) {
        ms += 1 << 32;
    } else if ms > near + (1 << 31) {
        ms -= 1 << 32;
    }
    Some(ms as f64 / 1000.0)
}

/// The times of the tool calls in a reply, subagents' included.
fn call_times(blocks: &[Value], near: f64, out: &mut Vec<f64>) {
    for b in blocks {
        match s(b, "type") {
            Some("tool" | "ask-user") => {
                out.extend(s(b, "toolCallId").and_then(|id| call_at(id, near)))
            }
            Some("agent") => {
                out.extend(s(b, "spawnToolCallId").and_then(|id| call_at(id, near)));
                if let Some(inner) = b.get("blocks").and_then(Value::as_array) {
                    call_times(inner, near, out);
                }
            }
            _ => {}
        }
    }
}

/// A terminal pastes line breaks as carriage returns.
fn typed(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

struct Run {
    /// The prompt (in seconds) this reply answers, if a bubble led to it.
    prompt: Option<f64>,
    shell: f64,
    complete: bool,
    calls: Vec<f64>,
}

pub(crate) fn read_chat_at(now: i64, dir: &Path, st: &mut ChatState) -> Vec<Event> {
    let msgs_path = dir.join(MESSAGES);
    let Ok(meta) = std::fs::metadata(&msgs_path) else {
        return Vec::new();
    };
    if meta.len() > MAX_FILE {
        return Vec::new();
    }
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(now, |d| d.as_secs() as i64);
    let load = |p: PathBuf| -> Option<Value> {
        logread::parse_json(&std::fs::read_to_string(p).ok()?).ok()
    };
    let Some(Value::Array(msgs)) = load(msgs_path) else {
        return Vec::new();
    };
    // Nothing says which folder a chat is in until its first checkpoint.
    let Some(state) = load(dir.join(RUN_STATE)) else {
        return Vec::new();
    };
    let cwd = [
        "/sessionState/fileContext/projectRoot",
        "/sessionState/fileContext/cwd",
    ]
    .iter()
    .find_map(|p| {
        state
            .pointer(p)
            .and_then(Value::as_str)
            .filter(|r| !r.is_empty())
    });
    let Some(cwd) = cwd else {
        return Vec::new();
    };

    // Pair each reply with the prompt just before it. A bubble the CLI answered
    // with a notice a moment later never reached the agent.
    let mut prompts: Vec<(f64, PromptStats)> = Vec::new();
    let mut runs: Vec<Run> = Vec::new();
    let mut fresh: Option<f64> = None;
    for (i, m) in msgs.iter().enumerate() {
        let id = s(m, "id").unwrap_or("");
        if let Some(at) = bubble_at(m) {
            let refused = msgs
                .get(i + 1)
                .and_then(|n| named_at(s(n, "id")?, "sys-"))
                .is_some_and(|t| (0.0..1.0).contains(&(t - at)));
            if !refused {
                let text = typed(s(m, "content").unwrap_or(""));
                // Only counts are kept; the text itself is dropped here.
                prompts.push((at, crate::store::prompt_stats(&text)));
                fresh = Some(at);
            }
        } else if let Some(shell) = shell_at(m) {
            let mut calls = Vec::new();
            if let Some(b) = m.get("blocks").and_then(Value::as_array) {
                call_times(b, shell, &mut calls);
            }
            runs.push(Run {
                prompt: fresh.take(),
                shell,
                complete: m.get("isComplete").and_then(Value::as_bool) == Some(true),
                calls,
            });
        } else if id.starts_with("sys-") || id.starts_with("error-") {
            fresh = None;
        }
    }

    let ms = |t: f64| (t * 1000.0).round() as i64;
    // What is logged must be believable, and only what is logged is
    // remembered: a bubble stamped in the far future would otherwise make every
    // later prompt in the chat look already read.
    let ok = |t: f64| logread::plausible(t as i64, now, mtime);
    let mut events = Vec::new();
    for (at, stats) in &prompts {
        if ms(*at) > st.prompts && ok(*at) {
            events.push(event(
                *at as i64,
                TOOL,
                Some(cwd),
                EventKind::Prompt(*stats),
            ));
            st.prompts = ms(*at);
        }
    }
    for (k, run) in runs.iter().enumerate() {
        let Some(prompt) = run.prompt else { continue };
        if ms(prompt) <= st.stops {
            continue;
        }
        let last = k + 1 == runs.len();
        let bound = runs
            .get(k + 1)
            .map(|n| n.prompt.unwrap_or(n.shell))
            .unwrap_or(f64::INFINITY);
        let done = if last {
            // Still running: nothing to log yet.
            if !run.complete {
                break;
            }
            // The file was last written when the run ended.
            let latest = run.calls.iter().copied().fold(run.shell, f64::max);
            (mtime as f64).max(latest)
        } else {
            // The last thing it did before the next prompt.
            run.calls
                .iter()
                .copied()
                .filter(|t| *t < bound)
                .fold(run.shell, f64::max)
        };
        if !ok(done) {
            continue;
        }
        events.push(event(done as i64, TOOL, Some(cwd), EventKind::AgentStop));
        st.stops = ms(prompt);
    }
    events
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 2026-11-19 12:00 UTC.
    const NOW: i64 = 1_795_089_600;
    const T0: f64 = 1_795_082_400.0; // 10:00:00 that day

    fn ms(t: f64) -> u64 {
        (t * 1000.0) as u64
    }

    /// The id a tool call made at `t` gets: the low 32 bits of the ms, then 32 random bits.
    fn call_id(t: f64) -> String {
        let bits: u128 = (u128::from(ms(t) & 0xffff_ffff) << 34) | (0x1234_5678u128 << 2);
        let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        (0..11)
            .map(|i| alphabet[((bits >> (60 - 6 * i)) & 63) as usize] as char)
            .collect()
    }

    fn user(t: f64, text: &str) -> Value {
        json!({ "id": format!("user-{}", ms(t)), "variant": "user", "content": text })
    }

    fn ai(t: f64, blocks: Value, complete: bool) -> Value {
        let mut m = json!({ "id": format!("ai-{}-6c1f0e2ab9", ms(t)), "variant": "ai", "content": "", "blocks": blocks });
        if complete {
            m["isComplete"] = json!(true);
        }
        m
    }

    fn tool(t: f64) -> Value {
        json!({ "type": "tool", "toolCallId": call_id(t), "toolName": "read_files", "input": {}, "output": "ok" })
    }

    fn chat(tag: &str, msgs: &[Value], mtime_secs: i64) -> PathBuf {
        let dir = std::env::temp_dir()
            .join(format!("ember-freebuff-{tag}-{}", std::process::id()))
            .join("projects/p/chats/2026-11-19T10-00-00.000Z");
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(RUN_STATE),
            json!({ "sessionState": { "fileContext": { "projectRoot": "/w/game", "cwd": "/w/game" } } }).to_string(),
        )
        .unwrap();
        let file = dir.join(MESSAGES);
        std::fs::write(&file, Value::from(msgs.to_vec()).to_string()).unwrap();
        let f = std::fs::File::options().write(true).open(&file).unwrap();
        f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(mtime_secs as u64))
            .unwrap();
        dir
    }

    fn cleanup(dir: &Path) {
        std::fs::remove_dir_all(dir.ancestors().nth(4).unwrap()).unwrap();
    }

    #[test]
    fn call_ids_give_the_time_they_were_made() {
        for t in [T0, T0 + 8.0, T0 + 90.5] {
            let got = call_at(&call_id(t), T0 + 60.0).unwrap();
            assert!((got - t).abs() < 0.002, "{got} vs {t}");
        }
        assert_eq!(call_at("short", T0), None);
    }

    #[test]
    fn reads_two_turns_once() {
        let msgs = [
            user(T0, "add a double jump to the player"),
            ai(T0 + 2.0, json!([tool(T0 + 8.0), tool(T0 + 20.0)]), true),
            user(T0 + 300.0, "now make the jump higher please"),
            ai(T0 + 302.0, json!([tool(T0 + 310.0)]), true),
        ];
        let dir = chat("two", &msgs, T0 as i64 + 340);
        let mut st = ChatState::default();
        let mut events = read_chat_at(NOW, &dir, &mut st);
        // The importer puts everything in time order.
        events.sort_by_key(|e| e.ts);
        let shape: Vec<(bool, i64)> = events
            .iter()
            .map(|e| (matches!(e.kind, EventKind::AgentStop), e.ts - T0 as i64))
            .collect();
        assert_eq!(
            shape,
            [(false, 0), (true, 20), (false, 300), (true, 340)],
            "{events:?}"
        );
        assert_eq!(events[0].project, "game");
        assert_eq!(events[0].tool, "freebuff");
        match &events[0].kind {
            EventKind::Prompt(p) => assert_eq!(p.words, 7),
            other => panic!("{other:?}"),
        }
        assert!(
            read_chat_at(NOW, &dir, &mut st).is_empty(),
            "nothing is logged twice"
        );
        cleanup(&dir);
    }

    #[test]
    fn a_running_turn_gets_its_stop_once_it_finishes() {
        let running = [
            user(T0, "add a double jump to the player"),
            ai(T0 + 2.0, json!([tool(T0 + 8.0)]), false),
        ];
        let dir = chat("run", &running, T0 as i64 + 30);
        let mut st = ChatState::default();
        let first = read_chat_at(NOW, &dir, &mut st);
        assert_eq!(first.len(), 1);
        assert!(matches!(first[0].kind, EventKind::Prompt(_)));

        let done = [
            user(T0, "add a double jump to the player"),
            ai(T0 + 2.0, json!([tool(T0 + 8.0)]), true),
        ];
        let dir2 = chat("run", &done, T0 as i64 + 45);
        assert_eq!(dir, dir2);
        let second = read_chat_at(NOW, &dir, &mut st);
        assert_eq!(second.len(), 1, "{second:?}");
        assert!(matches!(second[0].kind, EventKind::AgentStop));
        assert_eq!(second[0].ts, T0 as i64 + 45);
        cleanup(&dir);
    }

    #[test]
    fn a_bubble_the_cli_refused_is_not_a_prompt() {
        let msgs = [
            user(T0, "/not-a-command"),
            json!({ "id": format!("sys-{}", ms(T0 + 0.2)), "variant": "ai", "content": "Unknown command" }),
            user(T0 + 60.0, "an actual request for the agent"),
            ai(T0 + 62.0, json!([]), true),
        ];
        let dir = chat("refused", &msgs, T0 as i64 + 90);
        let events = read_chat_at(NOW, &dir, &mut ChatState::default());
        let prompts = events
            .iter()
            .filter(|e| matches!(e.kind, EventKind::Prompt(_)))
            .count();
        assert_eq!(prompts, 1, "{events:?}");
        cleanup(&dir);
    }

    #[test]
    fn a_chat_with_no_known_folder_is_left_for_later() {
        let msgs = [
            user(T0, "add a double jump to the player"),
            ai(T0 + 2.0, json!([]), true),
        ];
        let dir = chat("nofolder", &msgs, T0 as i64 + 30);
        std::fs::remove_file(dir.join(RUN_STATE)).unwrap();
        assert!(read_chat_at(NOW, &dir, &mut ChatState::default()).is_empty());
        cleanup(&dir);
    }
}
