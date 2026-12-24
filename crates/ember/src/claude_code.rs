// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! What a Claude Code hook says about you, beyond the plain mapping in
//! [`hooks::from_claude_code`].
//!
//! - Claude Code also runs its prompt hook for messages nobody typed: a
//!   background job that finished, a message from another session, a scheduled
//!   prompt or a `/loop` firing. Those are the agent working, not you.
//! - When Claude asks you a question or shows a plan, the agent is waiting, so
//!   its run ends there. Your answer is something you did, and starts it again.
//! - While Claude waits for you to allow a command, it isn't working. That wait
//!   is left out of its time. Allowing a command earns nothing.
//! - An interrupted turn, or one that ended in an error, has stopped. So has one
//!   that was still running when you closed the terminal.
//! - Claude can move to another folder during a turn. The turn still ends in
//!   the project it was started in.
//!
//! This needs a little memory between hooks: one small file a session in
//! `claude-sessions/`. It holds a project name, a time and salted hashes, never
//! any text, and stays on this computer.

use std::path::{Path, PathBuf};

use ember_core::{Event, EventKind, PromptStats};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{handedits::short_hash, hooks, session_notes, store};

const FOLDER: &str = "claude-sessions";

/// Tags Claude Code puts around messages it sends itself.
const AUTOMATIC: &[&str] = &[
    "task-notification",
    "cross-session-message",
    "teammate-message",
    "channel",
];

/// One session, between hooks.
#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Session {
    /// Where your last prompt was filed.
    project: Option<String>,
    /// When Claude asked you something you haven't answered yet.
    asked: Option<i64>,
    /// When Claude asked to be allowed to do something, if it still waits.
    permission: Option<i64>,
    /// Whether Claude is working, as far as the hooks say.
    running: bool,
    /// Salted hashes of the prompts the session is set to send itself.
    scheduled: Vec<String>,
}

fn session_file(dir: &Path, v: &Value) -> Option<PathBuf> {
    let id = v.get("session_id").and_then(Value::as_str)?;
    Some(session_notes::file(dir, FOLDER, id))
}

fn text_hash(dir: &Path, text: &str) -> Option<String> {
    let salt: String = store::load_or_create_salt(dir)?
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Some(short_hash(&[&salt, text.trim()]))
}

/// `text` without the messages Claude Code put in front of it itself.
fn without_automatic(text: &str) -> &str {
    let mut rest = text.trim();
    'next: loop {
        for tag in AUTOMATIC {
            let Some(inside) = rest.strip_prefix('<').and_then(|r| r.strip_prefix(tag)) else {
                continue;
            };
            if !inside.starts_with(['>', ' ', '\n']) {
                continue;
            }
            let close = format!("</{tag}>");
            let Some(end) = inside.find(&close) else {
                return "";
            };
            rest = inside[end + close.len()..].trim_start();
            continue 'next;
        }
        return rest;
    }
}

/// Whether Claude waits for you while this tool runs.
fn waits_for_you(v: &Value) -> bool {
    matches!(
        v.get("tool_name").and_then(Value::as_str),
        Some("AskUserQuestion" | "ExitPlanMode")
    )
}

/// What you answered, as prompt counts. `None` when nobody did (a question can
/// be set to close by itself).
fn answer(v: &Value) -> Option<PromptStats> {
    let text = if v.get("tool_name").and_then(Value::as_str) == Some("ExitPlanMode") {
        String::new()
    } else {
        let answers = v
            .pointer("/tool_response/answers")
            .or_else(|| v.pointer("/tool_input/answers"))?
            .as_object()?;
        let picked: Vec<&str> = answers.values().filter_map(Value::as_str).collect();
        if picked.iter().all(|a| a.trim().is_empty()) {
            return None;
        }
        picked.join("\n")
    };
    Some(hooks::answer_stats(store::live_prompt_stats(&text)))
}

/// Map one Claude Code hook payload to the events it stands for, using what earlier hooks of
/// the same session left in `dir`. `start` is the folder the session was
/// started in (`CLAUDE_PROJECT_DIR`).
pub fn from_hook(
    input: &str,
    now: i64,
    dir: &Path,
    start: Option<&Path>,
) -> Result<Vec<Event>, String> {
    let v: Value = serde_json::from_str(input).map_err(|e| format!("bad hook input: {e}"))?;
    let name = v
        .get("hook_event_name")
        .and_then(Value::as_str)
        .unwrap_or("");
    let answered = name == "PostToolUse" && waits_for_you(&v);
    let file = session_file(dir, &v);
    let mut session = file
        .as_deref()
        .map(session_notes::load::<Session>)
        .unwrap_or_default();
    if name == "PostToolUse" && !answered {
        let mut event = hooks::from_claude_code(input, now)?;
        if let Some(e) = &mut event {
            e.project = project(&v, start);
            // Runs after every tool call, so the notes are only written when
            // there was something to wait for.
            if let Some(asked) = session.permission.take() {
                if let Some(secs) = session_notes::permission_wait(asked, &v, now) {
                    e.diff.get_or_insert_default().secs = secs;
                    if let Some(p) = &session.project {
                        e.project.clone_from(p);
                    }
                }
                if let Some(file) = &file {
                    session_notes::save(file, &session);
                }
            }
        }
        return Ok(event.into_iter().collect());
    }

    let here = project(&v, start);
    // A turn that ends while it waits for you stopped working at the question.
    let mut waited = None;
    let (project, kind) = match name {
        "UserPromptSubmit" => {
            let text = v.get("prompt").and_then(Value::as_str).unwrap_or("");
            let typed = without_automatic(text);
            let automatic = typed.is_empty() && !text.trim().is_empty();
            let scheduled = !session.scheduled.is_empty()
                && text_hash(dir, text).is_some_and(|h| session.scheduled.contains(&h));
            if automatic || scheduled {
                if let Some(file) = file.filter(|_| !session.running) {
                    session.running = true;
                    session_notes::save(&file, &session);
                }
                return Ok(vec![event(now, here, EventKind::AgentTool)]);
            }
            session_notes::forget_old(dir, FOLDER);
            session.project = Some(here.clone());
            session.asked = None;
            session.permission = None;
            session.running = true;
            (here, EventKind::Prompt(store::live_prompt_stats(typed)))
        }
        // Closing the terminal while Claude works runs no other hook.
        "SessionEnd" if !session.running => return Ok(vec![]),
        "Stop" | "StopFailure" | "Interrupt" | "SessionEnd" => {
            session.asked = None;
            session.running = false;
            waited = session
                .permission
                .take()
                .and_then(|t| session_notes::waiting(now.saturating_sub(t)));
            if let Some(crons) = v.get("session_crons").and_then(Value::as_array) {
                session.scheduled = crons
                    .iter()
                    .filter_map(|c| c.get("prompt").and_then(Value::as_str))
                    .filter_map(|p| text_hash(dir, p))
                    .collect();
            }
            (
                session.project.clone().unwrap_or(here),
                EventKind::AgentStop,
            )
        }
        "PermissionRequest" if waits_for_you(&v) => {
            session.asked = Some(now);
            session.running = false;
            (
                session.project.clone().unwrap_or(here),
                EventKind::AgentStop,
            )
        }
        "PermissionRequest" => {
            session.permission.get_or_insert(now);
            if let Some(file) = &file {
                session_notes::save(file, &session);
            }
            return Ok(vec![]);
        }
        "PostToolUse" => {
            session.running = true;
            let waited = session
                .asked
                .take()
                .is_some_and(|t| now.saturating_sub(t) >= hooks::MIN_ANSWER_SECS);
            match answer(&v).filter(|_| waited) {
                Some(stats) => (
                    session.project.clone().unwrap_or(here),
                    EventKind::Prompt(stats),
                ),
                None => (here, EventKind::AgentTool),
            }
        }
        _ => return Ok(vec![]),
    };
    if let Some(file) = &file {
        session_notes::save(file, &session);
    }
    let mut out = Vec::new();
    if let Some(secs) = waited {
        let mut wait = event(now, project.clone(), EventKind::AgentTool);
        wait.diff.get_or_insert_default().secs = secs;
        out.push(wait);
    }
    out.push(event(now, project, kind));
    Ok(out)
}

fn event(ts: i64, project: String, kind: EventKind) -> Event {
    Event {
        ts,
        project,
        tool: "claude-code".into(),
        kind,
        diff: None,
        session: None,
    }
}

/// The project Claude is working in: the git repository its folder is in.
/// Outside one, it is where the session was started, because `cwd` follows
/// every `cd` Claude does.
fn project(v: &Value, start: Option<&Path>) -> String {
    let cwd = Path::new(v.get("cwd").and_then(Value::as_str).unwrap_or("."));
    hooks::git_project_name(cwd).unwrap_or_else(|| hooks::project_name(start.unwrap_or(cwd)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ember_core::{credit, Rules};
    use serde_json::json;

    /// One session's hooks, in a data folder of its own.
    struct Chat {
        dir: PathBuf,
        log: Vec<Event>,
    }

    impl Chat {
        fn new(name: &str) -> Chat {
            let dir =
                std::env::temp_dir().join(format!("ember-claude-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Chat { dir, log: vec![] }
        }

        fn hook(&mut self, ts: i64, name: &str, mut fields: Value) -> Option<EventKind> {
            let o = fields.as_object_mut().unwrap();
            o.insert("hook_event_name".into(), name.into());
            o.entry("session_id").or_insert("s1".into());
            o.entry("cwd").or_insert("/tmp/nowhere/game".into());
            let new = from_hook(&fields.to_string(), ts, &self.dir, None).unwrap();
            self.log.extend(new.clone());
            new.last().map(|e| e.kind.clone())
        }

        fn say(&mut self, ts: i64, text: &str) -> Option<EventKind> {
            self.hook(ts, "UserPromptSubmit", json!({ "prompt": text }))
        }

        fn stop(&mut self, ts: i64) {
            self.hook(ts, "Stop", json!({ "session_crons": [] }));
        }

        fn ask(&mut self, ts: i64) {
            let kind = self.hook(
                ts,
                "PermissionRequest",
                json!({"tool_name": "AskUserQuestion"}),
            );
            assert_eq!(kind, Some(EventKind::AgentStop));
        }

        fn answer(&mut self, ts: i64, answers: Value) -> Option<EventKind> {
            let fields =
                json!({"tool_name": "AskUserQuestion", "tool_response": {"answers": answers}});
            self.hook(ts, "PostToolUse", fields)
        }

        fn totals(&self) -> ember_core::ProjectTotals {
            credit(&self.log, Rules::default())["game"]
        }
    }

    impl Drop for Chat {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    const DONE: &str = "<task-notification>\n<task-id>b63</task-id>\n<status>completed</status>\n\
        <summary>Background command \"wait\" completed (exit code 0)</summary>\n</task-notification>";

    #[test]
    fn a_background_job_finishing_is_not_your_prompt() {
        let mut c = Chat::new("notify");
        c.say(0, "run the long build in the background please");
        c.stop(10);
        assert_eq!(c.say(290, DONE), Some(EventKind::AgentTool));
        c.stop(300);
        assert_eq!(c.totals().credited, 0, "nobody was there");
        // Reading what it said afterwards still counts, from its last stop.
        c.say(340, "ok now fix the two warnings it printed");
        assert_eq!(c.totals().credited, 40);
        assert_eq!(c.totals().prompts, 2);
    }

    #[test]
    fn only_what_you_typed_after_automatic_messages_is_counted() {
        assert_eq!(without_automatic(DONE), "");
        assert_eq!(without_automatic(&format!("{DONE}\n{DONE}\n")), "");
        assert_eq!(without_automatic(&format!("{DONE}\nfix it")), "fix it");
        let other = "<cross-session-message from=\"a\">hi</cross-session-message>";
        assert_eq!(without_automatic(other), "");
        assert_eq!(without_automatic("<task-notification>cut off"), "");
        for typed in ["why <task-notification>?", "<channels> is wrong", "<b>", ""] {
            assert_eq!(without_automatic(typed), typed);
        }
        let mut c = Chat::new("both");
        let Some(EventKind::Prompt(p)) = c.say(0, &format!("{DONE}\nfix the build")) else {
            panic!("a prompt");
        };
        assert_eq!(p.words, 3);
        // A prompt that is only a picture is still yours.
        assert!(matches!(c.say(9, ""), Some(EventKind::Prompt(_))));
    }

    #[test]
    fn scheduled_prompts_are_not_yours() {
        let mut c = Chat::new("cron");
        c.say(0, "/loop 5m check the build");
        let crons = json!({"session_crons": [{"id": "1", "prompt": "check the build"}]});
        c.hook(5, "Stop", crons.clone());
        assert_eq!(c.say(300, "check the build"), Some(EventKind::AgentTool));
        // Another session has its own list.
        let other = json!({"prompt": "check the build", "session_id": "s2"});
        assert!(matches!(
            c.hook(301, "UserPromptSubmit", other),
            Some(EventKind::Prompt(_))
        ));
        assert!(matches!(c.say(302, "thanks"), Some(EventKind::Prompt(_))));
        // Nothing scheduled any more.
        c.stop(303);
        assert!(matches!(
            c.say(400, "check the build"),
            Some(EventKind::Prompt(_))
        ));
        for f in std::fs::read_dir(c.dir.join(FOLDER)).unwrap().flatten() {
            let kept = std::fs::read_to_string(f.path()).unwrap();
            assert!(!kept.contains("build"), "{kept}");
        }
    }

    #[test]
    fn answering_a_question_counts_and_the_wait_is_not_ai_time() {
        let mut c = Chat::new("ask");
        c.say(0, "add a settings page to the game");
        c.ask(100);
        let kind = c.answer(140, json!({"Which color?": "Dark red", "Font?": "Big"}));
        let Some(EventKind::Prompt(p)) = kind else {
            panic!("an answer is yours: {kind:?}");
        };
        assert_eq!((p.words, p.generic, p.sim, p.bag), (3, false, None, None));
        c.stop(400);
        c.say(430, "make the title a bit bigger please");
        let t = c.totals();
        // 40 s of answering and 30 s of reading.
        assert_eq!((t.credited, t.inferred), (70, 70));
        assert_eq!(t.agent_alone, 100 + 260);
    }

    #[test]
    fn a_question_left_open_is_a_break() {
        let mut c = Chat::new("away");
        c.say(0, "add a settings page to the game");
        c.ask(100);
        c.answer(4_000, json!({"Which color?": "Red"}));
        let t = c.totals();
        assert_eq!((t.credited, t.agent_alone), (0, 100));
        // A slow answer is capped like a short prompt: 60 s and 3 s a word.
        c.ask(4_100);
        c.answer(4_390, json!({"Which color?": "Red"}));
        assert_eq!(c.totals().credited, 63);
    }

    #[test]
    fn answers_nobody_gave_are_not_yours() {
        let mut c = Chat::new("auto");
        c.say(0, "add a settings page to the game");
        // At once: a program answered.
        c.ask(100);
        assert_eq!(c.answer(101, json!({"Q": "A"})), Some(EventKind::AgentTool));
        // The question closed by itself.
        c.ask(200);
        assert_eq!(c.answer(260, json!({})), Some(EventKind::AgentTool));
        // No question was seen (hooks from an older Ember).
        assert_eq!(c.answer(300, json!({"Q": "A"})), Some(EventKind::AgentTool));
        c.stop(400);
        c.say(430, "make the title a bit bigger please");
        assert_eq!(c.totals().credited, 30);
    }

    #[test]
    fn approving_a_plan_counts_and_approving_a_command_does_not() {
        let mut c = Chat::new("plan");
        c.say(0, "plan a settings page for the game");
        c.hook(
            50,
            "PermissionRequest",
            json!({"tool_name": "ExitPlanMode"}),
        );
        c.hook(130, "PostToolUse", json!({"tool_name": "ExitPlanMode"}));
        assert_eq!(c.totals().credited, 60);
        let bash = json!({"tool_name": "Bash"});
        assert_eq!(c.hook(140, "PermissionRequest", bash.clone()), None);
        assert_eq!(c.hook(190, "PostToolUse", bash), Some(EventKind::AgentTool));
        assert_eq!(c.totals().credited, 60);
    }

    #[test]
    fn an_interrupted_or_failed_turn_has_stopped() {
        for name in ["Interrupt", "StopFailure"] {
            let mut c = Chat::new(name);
            c.say(0, "add a settings page to the game");
            c.hook(300, name, json!({"source": "user"}));
            c.say(350, "no, put it in the pause menu instead");
            let t = c.totals();
            assert_eq!((t.credited, t.agent_alone), (50, 300), "{name}");
        }
    }

    #[test]
    fn waiting_for_you_to_allow_a_command_is_not_ai_time() {
        let mut c = Chat::new("allow");
        let bash = |ms: i64| json!({"tool_name": "Bash", "duration_ms": ms});
        c.say(0, "run the tests and fix what fails");
        c.hook(100, "PermissionRequest", bash(0));
        // Allowed after 600 s; it ran for 50 s.
        c.hook(750, "PostToolUse", bash(50_400));
        // The next command needed no permission.
        c.hook(800, "PostToolUse", bash(9_000));
        // This one was refused, which ended the turn.
        c.hook(900, "PermissionRequest", bash(0));
        c.hook(1_200, "Interrupt", json!({}));
        let t = c.totals();
        assert_eq!((t.credited, t.agent_alone), (0, 100 + 50 + 150));
        // Waiting earns nothing, and what you do next is counted as before.
        c.say(1_240, "use the other test runner instead");
        assert_eq!(c.totals().credited, 40);
    }

    #[test]
    fn closing_the_terminal_ends_the_turn() {
        let mut c = Chat::new("closed");
        c.say(0, "add a settings page to the game");
        let end = json!({"reason": "other"});
        assert_eq!(
            c.hook(300, "SessionEnd", end.clone()),
            Some(EventKind::AgentStop)
        );
        assert_eq!(c.hook(301, "SessionEnd", end.clone()), None);
        let again = json!({"prompt": "no, put it in the pause menu", "session_id": "s2"});
        c.hook(350, "UserPromptSubmit", again);
        let t = c.totals();
        assert_eq!((t.credited, t.agent_alone), (50, 300));
        // Closing it when nothing runs says nothing.
        let mut c = Chat::new("closed-idle");
        c.say(0, "add a settings page to the game");
        c.stop(100);
        assert_eq!(c.hook(5_000, "SessionEnd", end), None);
    }

    #[test]
    fn work_after_a_background_job_is_ai_time() {
        let mut c = Chat::new("resumed");
        c.say(0, "run the long build in the background please");
        c.stop(10);
        c.say(290, DONE);
        c.stop(350);
        assert_eq!(c.totals().agent_alone, 10 + 60);
    }

    #[test]
    fn a_turn_ends_where_it_started() {
        let mut c = Chat::new("cd");
        let base = c.dir.join("code");
        for repo in ["one", "two"] {
            std::fs::create_dir_all(base.join(repo).join(".git")).unwrap();
        }
        let at = |p: &str| base.join(p).to_string_lossy().into_owned();
        let prompt = json!({"prompt": "fix both repositories", "cwd": at("one")});
        c.hook(0, "UserPromptSubmit", prompt);
        c.hook(
            5,
            "PostToolUse",
            json!({"tool_name": "Edit", "cwd": at("two")}),
        );
        c.hook(9, "Stop", json!({"cwd": at("two")}));
        let projects: Vec<&str> = c.log.iter().map(|e| e.project.as_str()).collect();
        assert_eq!(projects, ["one", "two", "one"]);
    }

    #[test]
    fn outside_git_the_project_is_where_the_session_started() {
        let start = Path::new("/tmp/nowhere/essay");
        let at = |cwd: &str| project(&json!({ "cwd": cwd }), Some(start));
        assert_eq!(at("/tmp/nowhere/essay/drafts/two"), "essay");
        assert_eq!(at("/tmp/nowhere"), "essay");
        let v = json!({"cwd": "/tmp/nowhere/essay/drafts"});
        assert_eq!(project(&v, None), "drafts");
    }
}
