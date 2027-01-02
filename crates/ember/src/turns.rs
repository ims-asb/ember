// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! What Copilot CLI, Gemini CLI and Qwen Code hooks say about you, beyond the
//! plain mapping in [`hooks`]. [`crate::claude_code`] does the same for Claude
//! Code, whose hooks say more.
//!
//! - Copilot runs its prompt hook for its own subagents, and for the note that
//!   one has finished. Those are the agent working, not you.
//! - When the agent asks you a question, it is waiting, so its run ends there.
//!   Your answer is something you did, and starts it again.
//! - None of the three runs its stop hook when you interrupt it. Qwen says it
//!   is waiting for you, which will do. The other two only write it in their
//!   own session file, so it is looked up there at your next prompt.
//! - While Qwen waits for you to allow a command, it isn't working, so the wait
//!   is left out of its time. The other two don't say how long the command
//!   itself ran, so there the wait can't be told apart.
//! - Closing one while it works ends its run too.
//!
//! What has to be known between hooks is one small file a session in
//! `tool-sessions/`: three times, never any text.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use ember_core::{day::parse_rfc3339, Event, EventKind, PromptStats};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{hooks, session_notes, store};

const FOLDER: &str = "tool-sessions";
/// Qwen's tools that wait for you: a question, and a plan to approve.
const QWEN_QUESTION: &str = "ask_user_question";
const QWEN_PLAN: &str = "exit_plan_mode";
/// How much of the end of a session file is searched for an interruption.
const TAIL: u64 = 512 * 1024;

/// One session, between hooks.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Turn {
    /// When you last set the agent to work, if it hasn't stopped since.
    running: Option<i64>,
    /// When it asked you something you haven't answered yet.
    asked: Option<i64>,
    /// When it asked to be allowed to do something, if it still waits.
    permission: Option<i64>,
}

/// Map one hook payload of `tool` to the events it stands for, using what
/// earlier hooks of the same session left in `dir`.
pub fn from_hook(tool: &str, input: &str, now: i64, dir: &Path) -> Result<Vec<Event>, String> {
    let plain = match tool {
        "copilot" => hooks::from_copilot(input, now)?,
        "gemini" => hooks::from_gemini(input, now)?,
        "qwen" => hooks::from_qwen(input, now)?,
        other => return Err(format!("unknown tool `{other}`")),
    };
    let v: Value = crate::logread::parse_json(input).map_err(|e| format!("bad hook input: {e}"))?;
    if tool == "copilot" && not_you(&v) {
        return Ok(plain
            .filter(|e| !matches!(e.kind, EventKind::AgentStop))
            .map(|e| Event {
                kind: EventKind::AgentTool,
                ..e
            })
            .into_iter()
            .collect());
    }
    let answered = question_tool(tool, &v);
    // Runs after every tool call.
    let tool_ran = matches!(&plain, Some(e) if matches!(e.kind, EventKind::AgentTool)) && !answered;

    let id = ["session_id", "sessionId"]
        .iter()
        .find_map(|k| v.get(*k).and_then(Value::as_str));
    let Some(id) = id else {
        return Ok(plain.into_iter().collect());
    };
    let file = session_notes::file(dir, FOLDER, id);
    let mut turn: Turn = session_notes::load(&file);
    let mut out = Vec::new();
    if tool_ran {
        out.extend(plain);
        if let Some(asked) = turn.permission.take() {
            let said_yes = (tool == "copilot")
                .then(|| allowed(id, asked, now))
                .flatten();
            let secs = match said_yes {
                Some(at) => session_notes::waiting(at - asked),
                None => session_notes::permission_wait(asked, &v, now),
            };
            if let Some(secs) = secs {
                out[0].diff.get_or_insert_default().secs = secs;
            }
            session_notes::save(&file, &turn);
        }
        return Ok(out);
    }
    match plain {
        Some(e) if matches!(e.kind, EventKind::Prompt(_)) => {
            session_notes::forget_old(dir, FOLDER);
            let since = turn.running.take();
            if let Some(ts) = since.and_then(|t| interrupted(tool, &v, id, t, now)) {
                out.push(Event {
                    ts,
                    kind: EventKind::AgentStop,
                    ..e.clone()
                });
            }
            turn = Turn {
                running: Some(now),
                ..Turn::default()
            };
            out.push(e);
        }
        Some(e) if matches!(e.kind, EventKind::AgentStop) => {
            out.extend(unanswered(&turn, &e));
            turn = Turn::default();
            out.push(e);
        }
        Some(mut e) => {
            let waited = turn
                .asked
                .take()
                .is_some_and(|t| now.saturating_sub(t) >= hooks::MIN_ANSWER_SECS);
            if let Some(stats) = answer(tool, &v).filter(|_| waited) {
                e.kind = EventKind::Prompt(stats);
                turn.running = Some(now);
            }
            out.push(e);
        }
        None if v.get("hook_event_name").and_then(Value::as_str) == Some("SessionEnd") => {
            let Some(since) = turn.running else {
                return Ok(out);
            };
            let stop = crate::logread::event(
                interrupted(tool, &v, id, since, now).unwrap_or(now),
                tool,
                Some(v.get("cwd").and_then(Value::as_str).unwrap_or(".")),
                EventKind::AgentStop,
            );
            out.extend(unanswered(&turn, &stop));
            turn = Turn::default();
            out.push(stop);
        }
        None if v.get("hook_event_name").and_then(Value::as_str) == Some("Notification") => {
            let asks = asks_you(tool, &v);
            // Qwen also says this right after a normal stop.
            let idle = tool == "qwen" && kind_of(&v) == "idle_prompt" && turn.running.is_some();
            if !asks && !idle {
                if wants_a_yes(tool, &v) {
                    turn.permission.get_or_insert(now);
                    session_notes::save(&file, &turn);
                }
                return Ok(out);
            }
            let stop = crate::logread::event(
                now,
                tool,
                Some(v.get("cwd").and_then(Value::as_str).unwrap_or(".")),
                EventKind::AgentStop,
            );
            out.extend(unanswered(&turn, &stop));
            turn = Turn {
                asked: asks.then_some(now),
                ..Turn::default()
            };
            out.push(stop);
        }
        None => return Ok(out),
    }
    session_notes::save(&file, &turn);
    Ok(out)
}

/// The wait for a permission you never gave, for a turn that ends with `stop`.
fn unanswered(turn: &Turn, stop: &Event) -> Option<Event> {
    let secs = session_notes::waiting(stop.ts.saturating_sub(turn.permission?))?;
    let mut wait = Event {
        kind: EventKind::AgentTool,
        ..stop.clone()
    };
    wait.diff.get_or_insert_default().secs = secs;
    Some(wait)
}

/// A Copilot hook run by a subagent, or a prompt Copilot sent itself.
fn not_you(v: &Value) -> bool {
    v.get("agent_id").is_some_and(|a| !a.is_null())
        || v.get("prompt")
            .and_then(Value::as_str)
            .is_some_and(|p| p.trim_start().starts_with("<system_notification>"))
}

fn kind_of(v: &Value) -> &str {
    v.get("notification_type")
        .and_then(Value::as_str)
        .unwrap_or("")
}

/// Whether this notification is the agent asking you something. Asking to be
/// allowed to run a command is not: approving one earns nothing.
fn asks_you(tool: &str, v: &Value) -> bool {
    match tool {
        "copilot" => kind_of(v) == "elicitation_dialog",
        "gemini" => {
            kind_of(v) == "ToolPermission"
                && v.pointer("/details/type").and_then(Value::as_str) == Some("ask_user")
        }
        "qwen" => {
            kind_of(v) == "permission_prompt"
                && v.get("message").and_then(Value::as_str).is_some_and(|m| {
                    [QWEN_QUESTION, QWEN_PLAN]
                        .iter()
                        .any(|t| m.split_whitespace().last() == Some(*t))
                })
        }
        _ => false,
    }
}

/// Whether the agent waits for you to allow a command. Only the time matters:
/// until you do, it isn't working.
fn wants_a_yes(tool: &str, v: &Value) -> bool {
    let kind = if tool == "gemini" {
        "ToolPermission"
    } else {
        "permission_prompt"
    };
    kind_of(v) == kind
}

/// When you allowed (or refused) what Copilot asked for at `asked`. Its hooks
/// don't say; its session file does. For Gemini nothing does, so the time its
/// command ran counts as waiting too: too little AI time rather than a guess.
fn allowed(id: &str, asked: i64, now: i64) -> Option<i64> {
    allowed_in(&tail(&copilot_log(id)?)?, asked, now)
}

fn allowed_in(log: &str, asked: i64, now: i64) -> Option<i64> {
    log.lines().rev().find_map(|line| {
        let l: Value = serde_json::from_str(line).ok()?;
        let done = l.get("type").and_then(Value::as_str) == Some("permission.completed");
        let ts = parse_rfc3339(l.get("timestamp")?.as_str()?)?;
        (done && (asked..=now).contains(&ts)).then_some(ts)
    })
}

/// Whether this is the hook after a question was closed, or a plan approved.
fn question_tool(tool: &str, v: &Value) -> bool {
    let names: &[&str] = match tool {
        "copilot" => &["AskUserQuestion"],
        "gemini" => &["ask_user"],
        _ => &[QWEN_QUESTION, QWEN_PLAN],
    };
    v.get("tool_name")
        .and_then(Value::as_str)
        .is_some_and(|n| names.contains(&n))
}

/// What you answered, as prompt counts. `None` when you closed the question
/// without answering it.
fn answer(tool: &str, v: &Value) -> Option<PromptStats> {
    let text = |at: &str| v.pointer(at).and_then(Value::as_str);
    if text("/tool_name") == Some(QWEN_PLAN) {
        // The hook only runs when you said yes.
        return Some(hooks::answer_stats(store::live_prompt_stats("")));
    }
    let said = match tool {
        "copilot" => text("/tool_result/text_result_for_llm")?
            .strip_prefix("User responded: ")?
            .to_string(),
        "gemini" => {
            let reply: Value = serde_json::from_str(text("/tool_response/llmContent")?).ok()?;
            let answers = reply.get("answers")?.as_object()?;
            let picked: Vec<&str> = answers.values().filter_map(Value::as_str).collect();
            picked.join("\n")
        }
        // One line a question: `**Its header**: what you said`.
        _ => text("/tool_response/llmContent")?
            .strip_prefix("User has provided the following answers:")?
            .lines()
            .map(|l| l.split_once("**: ").map_or(l, |(_, said)| said))
            .collect::<Vec<_>>()
            .join("\n"),
    };
    (!said.trim().is_empty()).then(|| hooks::answer_stats(store::live_prompt_stats(&said)))
}

/// When you interrupted the turn that began at `since`, from the tool's own
/// session file.
fn interrupted(tool: &str, v: &Value, id: &str, since: i64, now: i64) -> Option<i64> {
    let file = match tool {
        "copilot" => copilot_log(id)?,
        "gemini" => PathBuf::from(v.get("transcript_path")?.as_str()?),
        _ => return None,
    };
    last_interruption(tool, &tail(&file)?, since, now)
}

fn last_interruption(tool: &str, log: &str, since: i64, now: i64) -> Option<i64> {
    log.lines().rev().find_map(|line| {
        let l: Value = serde_json::from_str(line).ok()?;
        let is = |key: &str, want: &str| l.get(key).and_then(Value::as_str) == Some(want);
        let stopped = match tool {
            "copilot" => is("type", "abort"),
            _ => is("type", "info") && is("content", "Request cancelled."),
        };
        let ts = parse_rfc3339(l.get("timestamp")?.as_str()?)?;
        (stopped && (since..=now).contains(&ts)).then_some(ts)
    })
}

/// `~/.copilot/session-state/<session>/events.jsonl`.
pub(crate) fn copilot_log(id: &str) -> Option<PathBuf> {
    // The id becomes part of a path, so it may only be a plain name.
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return None;
    }
    let home = crate::logread::env_dir("COPILOT_HOME")
        .or_else(|| crate::logread::home().map(|h| h.join(".copilot")))?;
    Some(home.join("session-state").join(id).join("events.jsonl"))
}

pub(crate) fn tail(file: &Path) -> Option<String> {
    if !std::fs::symlink_metadata(file).ok()?.is_file() {
        return None;
    }
    let mut f = std::fs::File::open(file).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(TAIL))).ok()?;
    let mut bytes = Vec::new();
    f.take(TAIL).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ember_core::{credit, Rules};
    use serde_json::json;

    /// 2026-11-19 10:00:00 UTC.
    const T0: i64 = 1_795_082_400;

    /// One session's hooks, in a data folder of its own. Payloads are shaped
    /// like the ones Copilot CLI 1.0.129, Gemini CLI 0.74.1 and Qwen Code
    /// 0.31.0 really sent.
    struct Chat {
        tool: &'static str,
        dir: PathBuf,
        log: Vec<Event>,
    }

    impl Chat {
        fn new(tool: &'static str, name: &str) -> Chat {
            let dir = std::env::temp_dir()
                .join(format!("ember-turns-{tool}-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Chat {
                tool,
                dir,
                log: vec![],
            }
        }

        fn hook(&mut self, at: i64, name: &str, mut fields: Value) -> Vec<EventKind> {
            let o = fields.as_object_mut().unwrap();
            o.insert("hook_event_name".into(), name.into());
            o.insert("cwd".into(), "/tmp/nowhere/game".into());
            if !o.contains_key("sessionId") {
                o.insert("session_id".into(), "s1".into());
            }
            let new = from_hook(self.tool, &fields.to_string(), T0 + at, &self.dir).unwrap();
            self.log.extend(new.clone());
            new.into_iter().map(|e| e.kind).collect()
        }

        fn say(&mut self, at: i64, text: &str) -> Vec<EventKind> {
            let name = if self.tool == "gemini" {
                "BeforeAgent"
            } else {
                "UserPromptSubmit"
            };
            let log = self.dir.join("chat.jsonl");
            self.hook(at, name, json!({"prompt": text, "transcript_path": log}))
        }

        fn active(&self) -> i64 {
            credit(&self.log, Rules::default())["game"].credited as i64
        }
    }

    impl Drop for Chat {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn words(kinds: &[EventKind]) -> usize {
        match kinds {
            [EventKind::Prompt(s)] => {
                assert!(!s.generic && s.sim.is_none() && s.bag.is_none());
                s.words as usize
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn copilot_subagents_and_notes_are_not_your_prompts() {
        let mut c = Chat::new("copilot", "auto");
        assert!(matches!(
            c.say(0, "tidy the menu code")[..],
            [EventKind::Prompt(_)]
        ));
        let sub = json!({"prompt": "look for unused menus", "agent_id": "a1"});
        assert_eq!(c.hook(5, "UserPromptSubmit", sub), [EventKind::AgentTool]);
        assert_eq!(c.hook(20, "Stop", json!({"agent_id": "a1"})), []);
        assert_eq!(c.hook(30, "Stop", json!({})), [EventKind::AgentStop]);
        let note = "<system_notification>\nAgent \"hi\" has finished\n</system_notification>";
        assert_eq!(c.say(40, note), [EventKind::AgentTool]);
    }

    #[test]
    fn qwen_waiting_for_you_to_allow_a_command_is_not_ai_time() {
        let mut c = Chat::new("qwen", "allow");
        let asks = json!({"notification_type": "permission_prompt",
            "message": "Qwen Code needs your permission to use run_shell_command"});
        c.say(0, "run the tests");
        assert_eq!(c.hook(100, "Notification", asks.clone()), []);
        let ran = json!({"tool_name": "run_shell_command", "duration_ms": 50_400});
        assert_eq!(c.hook(750, "PostToolUse", ran), [EventKind::AgentTool]);
        // Refused, which ends the turn.
        c.hook(900, "Notification", asks);
        c.hook(
            1_200,
            "Notification",
            json!({"notification_type": "idle_prompt"}),
        );
        let t = credit(&c.log, Rules::default())["game"];
        assert_eq!((t.credited, t.agent_alone), (0, 100 + 50 + 150));
    }

    #[test]
    fn copilot_and_gemini_waiting_for_your_yes_are_not_ai_time_either() {
        for (tool, after, asks) in [
            (
                "copilot",
                "PostToolUse",
                json!({"notification_type": "permission_prompt"}),
            ),
            (
                "gemini",
                "AfterTool",
                json!({"notification_type": "ToolPermission", "details": {"type": "exec"}}),
            ),
        ] {
            let mut c = Chat::new(tool, "yes");
            c.say(0, "run the tests");
            assert_eq!(c.hook(100, "Notification", asks), []);
            let ran = json!({"tool_name": "Bash"});
            assert_eq!(c.hook(700, after, ran.clone()), [EventKind::AgentTool]);
            assert_eq!(c.hook(720, after, ran), [EventKind::AgentTool]);
            c.hook(
                750,
                if tool == "gemini" {
                    "AfterAgent"
                } else {
                    "Stop"
                },
                json!({}),
            );
            let t = credit(&c.log, Rules::default())["game"];
            assert_eq!((t.credited, t.agent_alone), (0, 100 + 50), "{tool}");
        }
    }

    #[test]
    fn copilots_file_says_when_you_said_yes() {
        let log = r#"{"type":"permission.completed","timestamp":"2026-11-19T10:00:05.481Z","data":{}}
{"type":"permission.requested","timestamp":"2026-11-19T10:01:40.961Z","data":{}}
{"type":"permission.completed","timestamp":"2026-11-19T10:03:28.481Z","data":{}}
{"type":"tool.execution_complete","timestamp":"2026-11-19T10:09:00.690Z","data":{}}
"#;
        assert_eq!(allowed_in(log, T0 + 100, T0 + 541), Some(T0 + 208));
        // Not yet, or from before.
        assert_eq!(allowed_in(log, T0 + 300, T0 + 541), None);
    }

    #[test]
    fn closing_one_while_it_works_ends_the_run() {
        for tool in ["copilot", "gemini", "qwen"] {
            let mut c = Chat::new(tool, "closed");
            c.say(0, "tidy the menu code");
            let end = json!({"reason": "other"});
            assert_eq!(
                c.hook(200, "SessionEnd", end.clone()),
                [EventKind::AgentStop],
                "{tool}"
            );
            assert_eq!(c.hook(201, "SessionEnd", end), [], "{tool}");
            c.say(240, "leave the menu, fix the score");
            assert_eq!(c.active(), 40, "{tool}");
        }
    }

    #[test]
    fn answering_a_question_counts_and_the_wait_is_not_the_ai_alone() {
        let ask = |tool: &str| match tool {
            "copilot" => json!({"sessionId": "s1", "notification_type": "elicitation_dialog"}),
            "gemini" => {
                json!({"notification_type": "ToolPermission", "details": {"type": "ask_user"}})
            }
            _ => json!({"notification_type": "permission_prompt",
                "message": "Qwen Code needs your permission to use ask_user_question"}),
        };
        let reply = |tool: &str, said: &str| match tool {
            "copilot" => json!({"tool_name": "AskUserQuestion",
                "tool_result": {"text_result_for_llm": format!("User responded: {said}")}}),
            "gemini" => json!({"tool_name": "ask_user",
                "tool_response": {"llmContent": json!({"answers": {"0": said}}).to_string()}}),
            _ => json!({"tool_name": "ask_user_question", "tool_response": {"llmContent":
                format!("User has provided the following answers:\n\n**Colour**: {said}")}}),
        };
        for tool in ["copilot", "gemini", "qwen"] {
            let after = if tool == "gemini" {
                "AfterTool"
            } else {
                "PostToolUse"
            };
            let mut c = Chat::new(tool, "ask");
            c.say(0, "paint the menu for me");
            let asked = c.hook(10, "Notification", ask(tool));
            assert_eq!(asked, [EventKind::AgentStop], "{tool}");
            assert_eq!(words(&c.hook(40, after, reply(tool, "dark red"))), 2);
            // The 30 s you took are yours, not the agent's.
            assert!(c.active() >= 30, "{tool}: {}", c.active());

            // Closed without an answer, or answered faster than anyone can.
            c.hook(50, "Notification", ask(tool));
            assert_eq!(c.hook(60, after, reply(tool, "")), [EventKind::AgentTool]);
            c.hook(70, "Notification", ask(tool));
            assert_eq!(
                c.hook(71, after, reply(tool, "red")),
                [EventKind::AgentTool],
                "{tool}"
            );
        }
    }

    #[test]
    fn approving_a_qwen_plan_counts() {
        let mut c = Chat::new("qwen", "plan");
        c.say(0, "plan the new menu for me");
        let ask = json!({"notification_type": "permission_prompt",
            "message": "Qwen Code needs your permission to use exit_plan_mode"});
        assert_eq!(c.hook(10, "Notification", ask), [EventKind::AgentStop]);
        let yes = json!({"tool_name": "exit_plan_mode",
            "tool_response": {"llmContent": "User approved."}});
        assert_eq!(words(&c.hook(50, "PostToolUse", yes)), 0);
    }

    #[test]
    fn approving_a_command_is_still_nothing() {
        let mut q = Chat::new("qwen", "allow");
        q.say(0, "paint the menu for me");
        let allow = json!({"notification_type": "permission_prompt",
            "message": "Qwen Code needs your permission to use run_shell_command"});
        assert_eq!(q.hook(5, "Notification", allow), []);
        let mut g = Chat::new("gemini", "allow");
        g.say(0, "paint the menu for me");
        let allow = json!({"notification_type": "ToolPermission", "details": {"type": "exec"}});
        assert_eq!(g.hook(5, "Notification", allow), []);
    }

    #[test]
    fn qwen_going_idle_without_a_stop_was_interrupted() {
        let idle = || json!({"notification_type": "idle_prompt"});
        let mut c = Chat::new("qwen", "idle");
        c.say(0, "paint the menu for me");
        assert_eq!(c.hook(9, "Notification", idle()), [EventKind::AgentStop]);
        c.say(20, "use dark red instead please");
        c.hook(30, "Stop", json!({}));
        assert_eq!(c.hook(30, "Notification", idle()), []);
    }

    #[test]
    fn gemini_interruptions_are_found_at_the_next_prompt() {
        let mut c = Chat::new("gemini", "esc");
        c.say(0, "paint the menu for me");
        std::fs::write(
            c.dir.join("chat.jsonl"),
            r#"{"timestamp":"2026-11-19T10:00:00.900Z","type":"user","content":[{"text":"Request cancelled."}]}
{"timestamp":"2026-11-19T10:00:09.681Z","type":"info","content":"Request cancelled."}
{"$rewindTo":"x"}
"#,
        )
        .unwrap();
        let kinds = c.say(60, "use dark red instead please");
        assert!(matches!(
            kinds[..],
            [EventKind::AgentStop, EventKind::Prompt(_)]
        ));
        assert_eq!(c.log[1].ts, T0 + 9);
        c.hook(70, "AfterAgent", json!({}));
        // The same line does not end a later turn.
        c.say(80, "and now the title too");
        assert_eq!(c.say(90, "never mind the title").len(), 1);
    }

    #[test]
    fn copilot_interruptions_are_read_from_its_session_file() {
        let log = r#"{"type":"user.message","timestamp":"2026-11-19T10:00:00.000Z"}
{"type":"abort","data":{"reason":"user_initiated"},"timestamp":"2026-11-19T10:00:07.744Z"}"#;
        let find = |since, now| last_interruption("copilot", log, T0 + since, T0 + now);
        assert_eq!(find(0, 60), Some(T0 + 7));
        assert_eq!(find(8, 60), None);
        assert!(copilot_log("../../etc").is_none() && copilot_log("").is_none());
    }
}
