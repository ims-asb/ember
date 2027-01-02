// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Real hook payloads and session files with random damage. A crash in a hook
//! shows as an error inside someone's AI tool, and one in a file reader comes
//! back at every refresh, because the file is still there. So nothing another
//! program writes may crash Ember.
//!
//! The damage comes from a seeded generator: a failure names its seed, and the
//! same seed always does the same damage. `EMBER_RANDOM_INPUTS=20000` runs more.

use std::collections::BTreeMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};

use ember_core::Event;
use serde_json::{json, Value};

use crate::{
    claude_code, cline_cli, codex, editors, freebuff, hooks, pi, session_notes, taskui, tokens,
    turns,
};

/// 2026-11-19 12:00 UTC, two hours after the samples.
const NOW: i64 = 1_795_089_600;

/// SplitMix64: small, and good enough to pick test cases.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    /// Below `n`, or 0 when `n` is 0.
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }
}

fn cases() -> u64 {
    std::env::var("EMBER_RANDOM_INPUTS")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(300)
}

/// Run `f` for every seed, and name the seed when it fails.
fn each_seed(f: impl Fn(&mut Rng)) {
    for seed in 0..cases() {
        if let Err(e) = catch_unwind(AssertUnwindSafe(|| f(&mut Rng(seed)))) {
            eprintln!("failed on seed {seed}");
            std::panic::resume_unwind(e);
        }
    }
}

/// Values a field was never meant to hold.
fn odd_value(rng: &mut Rng) -> Value {
    match rng.below(16) {
        0 => Value::Null,
        1 => json!(true),
        2 => json!(""),
        3 => json!(-1),
        4 => json!(0),
        5 => json!(i64::MAX),
        6 => json!(i64::MIN),
        7 => json!(u64::MAX),
        8 => json!(1e300),
        9 => json!([]),
        10 => json!({}),
        11 => json!("é\u{0}🎮\u{202e}/../..\\"),
        12 => json!("9999-99-99T99:99:99Z"),
        13 => json!("20260101"),
        14 => json!("<system-reminder>é"),
        _ => json!("x\n".repeat(rng.below(5_000))),
    }
}

/// Change some of the values in `v`, wherever they are.
fn damage(rng: &mut Rng, v: &mut Value) {
    if rng.one_in(12) {
        *v = odd_value(rng);
        return;
    }
    match v {
        Value::Array(list) => {
            if rng.one_in(10) && !list.is_empty() {
                let (from, to) = (rng.below(list.len()), rng.below(list.len()));
                let copy = list[from].clone();
                list.insert(to, copy);
            }
            list.iter_mut().for_each(|v| damage(rng, v));
        }
        Value::Object(map) => map.values_mut().for_each(|v| damage(rng, v)),
        _ => {}
    }
}

/// `text` with one of its parts cut, repeated or overwritten, as a full disk or
/// a crash leaves a file.
fn tear(rng: &mut Rng, text: String) -> Vec<u8> {
    let mut bytes = text.into_bytes();
    let (a, b) = (rng.below(bytes.len()), rng.below(bytes.len()));
    let (from, to) = (a.min(b), a.max(b));
    match rng.below(12) {
        0 => bytes.truncate(from),
        1 => drop(bytes.drain(from..to)),
        2 => bytes.extend_from_within(from..to),
        3 => bytes[from..to].fill(rng.next() as u8),
        _ => {}
    }
    bytes
}

/// One damaged JSON value per line.
fn lines(rng: &mut Rng, samples: &[&str]) -> Vec<u8> {
    let mut text = String::new();
    for _ in 0..rng.below(12) {
        let mut v = serde_json::from_str(samples[rng.below(samples.len())]).unwrap();
        damage(rng, &mut v);
        text += &format!("{v}\n");
    }
    tear(rng, text)
}

/// One damaged JSON document.
fn document(rng: &mut Rng, sample: &str) -> Vec<u8> {
    let mut v = serde_json::from_str(sample).unwrap();
    damage(rng, &mut v);
    tear(rng, v.to_string())
}

/// A folder that is removed when the test ends.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let dir = std::env::temp_dir().join(format!("ember-random-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Folder(dir)
    }

    /// A file that was last changed at `NOW`.
    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, bytes).unwrap();
        let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(NOW as u64);
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(at).unwrap();
        path
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn name(p: &Path) -> String {
    hooks::project_name(p)
}

/// What was read must be storable, at a time that can be true, and read once.
fn check(first: &[Event], again: &[Event]) {
    for e in first {
        assert!(e.ts > 0 && e.ts <= NOW + 86_400, "{e:?}");
        serde_json::to_string(e).unwrap();
    }
    assert!(again.is_empty(), "read twice: {again:?}");
}

const PAYLOADS: &[&str] = &[
    r#"{"hook_event_name":"UserPromptSubmit","session_id":"s","cwd":"/w/game","prompt":"make the jump less floaty"}"#,
    r#"{"hook_event_name":"UserPromptSubmit","session_id":"s","cwd":"/w/game","prompt":"<task-notification>done</task-notification> and now the menu"}"#,
    r#"{"hook_event_name":"PermissionRequest","session_id":"s","cwd":"/w/game","tool_name":"Bash","tool_input":{"command":"ls"}}"#,
    r#"{"hook_event_name":"PermissionRequest","session_id":"s","cwd":"/w/game","tool_name":"AskUserQuestion","tool_input":{"questions":[{"question":"which?"}]}}"#,
    r#"{"hook_event_name":"PostToolUse","session_id":"s","cwd":"/w/game","duration_ms":1200,"tool_name":"AskUserQuestion","tool_input":{"questions":[]},"tool_response":{"answers":{"which?":"the red one"}}}"#,
    r#"{"hook_event_name":"PostToolUse","session_id":"s","cwd":"/w/game","duration_ms":1200,"tool_name":"Edit","tool_input":{"file_path":"/w/game/a.rs","old_string":"a\nb","new_string":"a\nb\nc"}}"#,
    r#"{"hook_event_name":"PostToolUse","session_id":"s","cwd":"/w/game","tool_name":"MultiEdit","tool_input":{"edits":[{"old_string":"a","new_string":"b"}]}}"#,
    r#"{"hook_event_name":"Stop","session_id":"s","cwd":"/w/game","transcript_path":"/w/none.jsonl","session_crons":[{"prompt":"check the build"}]}"#,
    r#"{"hook_event_name":"SessionEnd","session_id":"s","cwd":"/w/game","reason":"exit"}"#,
    r#"{"hook_event_name":"BeforeAgent","session_id":"s","cwd":"/w/game","prompt":"fix the arm joint code"}"#,
    r#"{"hook_event_name":"AfterTool","session_id":"s","cwd":"/w/game","tool_name":"ask_user"}"#,
    r#"{"hook_event_name":"AfterAgent","session_id":"s","cwd":"/w/game","prompt":"a","prompt_response":"b"}"#,
    r#"{"hook_event_name":"beforeSubmitPrompt","conversation_id":"c","workspace_roots":["/w/site"],"prompt":"center the header"}"#,
    r#"{"hook_event_name":"afterFileEdit","conversation_id":"c","workspace_roots":["/w/site"],"file_path":"/w/site/a.ts","edits":[{"old_string":"x","new_string":"y\nz"}]}"#,
    r#"{"hook_event_name":"stop","conversation_id":"c","workspace_roots":["/w/site"]}"#,
    r#"{"hookEventName":"PreInvocation","conversationId":"c","cwd":"/w/arm","invocationNum":1,"lastUserInput":"tune the servo loop"}"#,
    r#"{"conversationId":"c","workspacePaths":["/w/arm"],"toolCall":{"name":"edit_file"},"stepIdx":2}"#,
    r#"{"cwd":"/w/arm","executionNum":1,"terminationReason":"NO_TOOL_CALL"}"#,
    r#"{"event":"prompt","cwd":"/w/bot","prompt":"add a slash command"}"#,
    r#"{"event":"answer","cwd":"/w/bot","waited":40}"#,
    r#"{"sessionId":"s","timestamp":1795082400000,"cwd":"/w/site","prompt":"make it blue"}"#,
    r#"{"sessionId":"s","timestamp":1795082400000,"cwd":"/w/site","toolName":"edit","toolArgs":"{}"}"#,
    r#"{"agent_action_name":"pre_user_prompt","trajectory_id":"t","timestamp":"2026-11-19T10:00:00Z","tool_info":{"user_prompt":"run the hello command"}}"#,
    r#"{"agent_action_name":"post_run_command","tool_info":{"command_line":"ls","cwd":"/w/game"}}"#,
];

#[test]
fn no_hook_payload_crashes_a_hook() {
    let dir = Folder::new("hooks");
    let dir = dir.0.as_path();
    each_seed(|rng| {
        // The notes of one session go from hook to hook, on a clock that jumps.
        let mut now = NOW;
        for _ in 0..rng.below(8) {
            let payload = PAYLOADS[rng.below(PAYLOADS.len())];
            let input = document(rng, payload);
            let input = String::from_utf8_lossy(&input);
            now = match rng.below(12) {
                0 => i64::MIN,
                1 => i64::MAX,
                2 => 0,
                3 => now.saturating_sub(5_000),
                _ => now.saturating_add(rng.below(4_000) as i64),
            };
            let _ = claude_code::from_hook(&input, now, dir, None);
            let _ = editors::from_cursor(&input, now, dir);
            let _ = editors::from_antigravity(&input, now, dir);
            for tool in ["copilot", "gemini", "qwen"] {
                let _ = turns::from_hook(tool, &input, now, dir);
            }
            for hook in [
                hooks::from_opencode,
                hooks::from_kilo,
                hooks::from_droid,
                hooks::from_windsurf,
                hooks::from_amp,
            ] {
                let _ = hook(&input, now);
            }
            let _ = hooks::from_junie(&input, now, dir);
            let _ = hooks::cursor_reply(&input);
            let _ = hooks::antigravity_reply(&input);
            let _ = editors::logged_by_cursor_hooks(&input, dir);
            if let Some(id) = session_notes::id_in(&input) {
                let _ = session_notes::tagged(Vec::new(), &id);
            }
        }
    });
}

const CODEX: &[&str] = &[
    r#"{"timestamp":"2026-11-19T09:59:59Z","type":"session_meta","payload":{"id":"s1","cwd":"/w/game","source":"cli"}}"#,
    r#"{"timestamp":"2026-11-19T10:00:00Z","type":"turn_context","payload":{"cwd":"/w/game","model":"gpt-5.5-codex"}}"#,
    r#"{"timestamp":"2026-11-19T10:00:01Z","type":"event_msg","payload":{"type":"user_message","message":"add a double jump to the player"}}"#,
    r#"{"timestamp":"2026-11-19T10:00:05Z","type":"response_item","payload":{"type":"function_call","name":"request_user_input","call_id":"c1"}}"#,
    r#"{"timestamp":"2026-11-19T10:00:45Z","type":"response_item","payload":{"type":"function_call_output","call_id":"c1","output":"{\"answers\":{\"q\":{\"answers\":[\"red\"]}}}"}}"#,
    r#"{"timestamp":"2026-11-19T10:01:00Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":90,"output_tokens":9},"last_token_usage":{"input_tokens":50,"cached_input_tokens":40,"output_tokens":5}}}}"#,
    r#"{"timestamp":"2026-11-19T10:01:01Z","type":"event_msg","payload":{"type":"task_complete","turn_id":"t1"}}"#,
];

#[test]
fn no_codex_session_crashes_its_reader() {
    let dir = Folder::new("codex");
    each_seed(|rng| {
        let text = lines(rng, CODEX);
        let file = dir.file("rollout.jsonl", &text);
        let mut at = codex::FileProgress::default();
        let first = codex::read_new_at(NOW, &file, &mut at, &name).unwrap();
        check(
            &first,
            &codex::read_new_at(NOW, &file, &mut at, &name).unwrap(),
        );
        tokens::read_codex(&String::from_utf8_lossy(&text), 0, &mut BTreeMap::new());
    });
}

const CLAUDE: &[&str] = &[
    r#"{"timestamp":"2026-12-04T10:00:00Z","message":{"id":"m1","model":"claude-sonnet-5-5","usage":{"input_tokens":2,"cache_creation_input_tokens":100,"cache_read_input_tokens":50,"output_tokens":5}}}"#,
    r#"{"timestamp":"2026-12-04T10:00:00Z","message":{"id":"m2","model":"claude-opus-4-5-20250929","usage":{"cache_creation_input_tokens":1000,"cache_creation":{"ephemeral_1h_input_tokens":1000},"speed":"fast"}}}"#,
];

#[test]
fn no_transcript_crashes_the_token_stats() {
    each_seed(|rng| {
        let mut replies = tokens::Replies::new();
        for _ in 0..2 {
            let text = lines(rng, CLAUDE);
            tokens::read_claude(&String::from_utf8_lossy(&text), &mut replies);
        }
        let mut out = BTreeMap::new();
        tokens::add_replies(replies, 0, &mut out);
        tokens::render(&out, 7);
    });
}

const TASK: &str = r##"[
    {"ts":1795082400000,"type":"say","say":"text","text":"add a double jump"},
    {"ts":1795082401000,"type":"say","say":"api_req_started","text":"{\"request\":\"# Current Working Directory (/w/game) Files\\na.rs\"}"},
    {"ts":1795082405000,"type":"say","say":"tool","text":"{}"},
    {"ts":1795082430000,"type":"ask","ask":"followup","text":"which colour?"},
    {"ts":1795082440000,"type":"say","say":"user_feedback","text":"the red one"},
    {"ts":1795082460000,"type":"ask","ask":"completion_result","text":"","partial":false}]"##;

#[test]
fn no_cline_task_crashes_its_reader() {
    let dir = Folder::new("task");
    each_seed(|rng| {
        let file = taskui::TaskFile {
            tool: "cline",
            path: dir.file("ui_messages.json", &document(rng, TASK)),
        };
        let mut at = taskui::FileProgress::default();
        // A document that can't be read is an error, and is tried again later.
        let mut read = || taskui::read_new_at(NOW, &file, &mut at, &name).unwrap_or_default();
        check(&read(), &read());
    });
}

const CLINE_META: &str = r#"{"interactive":true,"cwd":"/w/game"}"#;
const CLINE: &str = r#"{"version":1,"agent":"lead","messages":[
    {"role":"user","ts":1795082400000,"content":[{"type":"text","text":"<user_input mode=\"act\">add a double jump</user_input>"}]},
    {"role":"assistant","ts":1795082405000,"content":[{"type":"tool_use","id":"c1","name":"ask_question","input":{}}]},
    {"role":"user","ts":1795082445000,"content":[{"type":"tool_result","tool_use_id":"c1","name":"ask_question","content":"dark red"}]},
    {"role":"assistant","ts":1795082460000,"content":[{"type":"text","text":"done"}]}]}"#;

#[test]
fn no_cline_cli_session_crashes_its_reader() {
    let dir = Folder::new("cline");
    each_seed(|rng| {
        let meta = match rng.below(4) {
            0 => document(rng, CLINE_META),
            _ => CLINE_META.into(),
        };
        dir.file("s1.json", &meta);
        let file = dir.file("s1.messages.json", &document(rng, CLINE));
        let mut at = cline_cli::FileState::default();
        let mut read = || cline_cli::read_new_at(NOW, &file, &mut at);
        check(&read(), &read());
    });
}

const PI: &[&str] = &[
    r#"{"type":"session","id":"s","timestamp":"2026-11-19T10:00:00Z","cwd":"/w/game"}"#,
    r#"{"type":"message","timestamp":"2026-11-19T10:00:01Z","message":{"role":"user","timestamp":1795082401000,"content":[{"type":"text","text":"add a double jump"}]}}"#,
    r#"{"type":"message","timestamp":"2026-11-19T10:00:09Z","message":{"role":"assistant","stopReason":"toolUse","content":[{"type":"toolCall","name":"bash"}]}}"#,
    r#"{"type":"message","timestamp":"2026-11-19T10:00:30Z","message":{"role":"assistant","stopReason":"stop","content":"done"}}"#,
];

#[test]
fn no_pi_session_crashes_its_reader() {
    let dir = Folder::new("pi");
    each_seed(|rng| {
        let file = dir.file("s.jsonl", &lines(rng, PI));
        let mut at = pi::FileState::default();
        let mut read = || pi::read_new_at(NOW, &file, &mut at).unwrap();
        check(&read(), &read());
    });
}

const CHAT: &str = r#"[
    {"id":"user-1795082400000","variant":"user","content":"add a double jump\r\nplease"},
    {"id":"ai-1795082430000-x1y2z3","variant":"ai","isComplete":true,"blocks":[]},
    {"id":"user-1795082460000","variant":"user","content":"and a menu"},
    {"id":"ai-1795082490000-x1y2z3","variant":"ai","isComplete":false,"blocks":[{"type":"text"}]}]"#;
const CHAT_STATE: &str = r#"{"sessionState":{"fileContext":{"projectRoot":"/w/game"}}}"#;

#[test]
fn no_freebuff_chat_crashes_its_reader() {
    let dir = Folder::new("freebuff");
    each_seed(|rng| {
        dir.file("run-state.json", &document(rng, CHAT_STATE));
        dir.file("chat-messages.json", &document(rng, CHAT));
        let mut at = freebuff::ChatState::default();
        let mut read = || freebuff::read_chat_at(NOW, &dir.0, &mut at);
        check(&read(), &read());
    });
}
