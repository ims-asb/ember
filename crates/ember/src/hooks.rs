// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Turning AI tool hook payloads into Ember events.
//!
//! Prompt text is read only to count it, then dropped. It is never stored.

use std::path::Path;

use ember_core::{DiffStat, Event, EventKind, PromptStats};
use serde_json::Value;

use crate::control;

/// Map one Claude Code hook payload to an event. Returns `None` for hooks Ember ignores.
///
/// Claude Code sends JSON on stdin with `hook_event_name`, `cwd`, and for
/// `UserPromptSubmit` the `prompt` text.
pub fn from_claude_code(input: &str, now: i64) -> Result<Option<Event>, String> {
    let v: Value = serde_json::from_str(input).map_err(|e| format!("bad hook input: {e}"))?;
    let name = v
        .get("hook_event_name")
        .and_then(Value::as_str)
        .unwrap_or("");
    let kind = match name {
        "UserPromptSubmit" => {
            let text = v.get("prompt").and_then(Value::as_str).unwrap_or("");
            EventKind::Prompt(crate::store::live_prompt_stats(text))
        }
        "Stop" => EventKind::AgentStop,
        "PostToolUse" => EventKind::AgentTool,
        _ => return Ok(None),
    };
    let cwd = v.get("cwd").and_then(Value::as_str).unwrap_or(".");
    let diff = (name == "PostToolUse")
        .then(|| claude_edit_diff(&v))
        .flatten();
    Ok(Some(Event {
        ts: now,
        project: control::logged_project(Path::new(cwd)),
        tool: "claude-code".into(),
        kind,
        diff,
        session: None,
    }))
}

/// Size of one text change, from the text before and after. Only counts are
/// kept; the text is dropped.
fn size_of_change(old: &str, new: &str) -> DiffStat {
    DiffStat {
        added: new.lines().count() as u32,
        removed: old.lines().count() as u32,
        bytes: old.len().max(new.len()) as u64,
        ..Default::default()
    }
}

fn add_stat(total: &mut Option<DiffStat>, one: DiffStat) {
    let t = total.get_or_insert_with(DiffStat::default);
    t.added = t.added.saturating_add(one.added);
    t.removed = t.removed.saturating_add(one.removed);
    t.bytes = t.bytes.saturating_add(one.bytes);
}

/// The size of the edit a Claude Code `PostToolUse` payload describes: `Edit`
/// (`old_string`, `new_string`), `MultiEdit` (a list of those) and `Write`
/// (`content`). Other tools give `None`.
fn claude_edit_diff(v: &Value) -> Option<DiffStat> {
    let input = v.get("tool_input")?;
    let text = |x: &Value, k: &str| x.get(k).and_then(Value::as_str).map(str::to_owned);
    let mut total = None;
    match v.get("tool_name").and_then(Value::as_str)? {
        "Edit" => add_stat(
            &mut total,
            size_of_change(&text(input, "old_string")?, &text(input, "new_string")?),
        ),
        "MultiEdit" => {
            for edit in input.get("edits")?.as_array()? {
                let (old, new) = (text(edit, "old_string")?, text(edit, "new_string")?);
                add_stat(&mut total, size_of_change(&old, &new));
            }
        }
        "Write" => add_stat(&mut total, size_of_change("", &text(input, "content")?)),
        _ => {}
    }
    total
}

/// The size of the edit a Cursor `afterFileEdit` payload describes: its `edits`
/// list of `old_string`/`new_string` pairs.
fn cursor_edit_diff(v: &Value) -> Option<DiffStat> {
    let mut total = None;
    for edit in v.get("edits")?.as_array()? {
        let old = edit.get("old_string").and_then(Value::as_str)?;
        let new = edit.get("new_string").and_then(Value::as_str)?;
        add_stat(&mut total, size_of_change(old, new));
    }
    total
}

/// The project a folder belongs to: the name of the nearest folder holding `.git`,
/// or the folder's own name when it is not in a git repository. A linked git
/// worktree belongs to the repository it was made from, so work in
/// `game/.claude/worktrees/fix-jump` is work on `game`.
pub fn project_name(dir: &Path) -> String {
    git_project_name(dir).unwrap_or_else(|| folder_name(dir))
}

/// [`project_name`] for a folder inside a git repository, else `None`.
pub(crate) fn git_project_name(dir: &Path) -> Option<String> {
    let root = dir.ancestors().find(|d| d.join(".git").exists())?;
    Some(worktree_repo_name(root).unwrap_or_else(|| folder_name(root)))
}

/// The name of the repository `root` is a linked worktree of. A worktree's
/// `.git` is a file that says `gitdir: <repository>/worktrees/<name>`. A
/// submodule's points into `modules/` instead, and keeps its own name.
fn worktree_repo_name(root: &Path) -> Option<String> {
    // Reading a normal repository's `.git` folder as a file fails here.
    let text = std::fs::read_to_string(root.join(".git")).ok()?;
    let gitdir = text.lines().next()?.strip_prefix("gitdir:")?.trim();
    let worktrees = Path::new(gitdir).parent()?;
    if worktrees.file_name()? != "worktrees" {
        return None;
    }
    // The path can be relative (`git worktree add --relative-paths`).
    let repo = root.join(worktrees.parent()?);
    let repo = repo.canonicalize().unwrap_or(repo);
    let name = repo.file_name()?.to_str()?;
    if name.starts_with('.') {
        // `game/.git`, or a bare repository kept in `game/.bare`.
        return Some(folder_name(repo.parent()?));
    }
    // A bare repository: `game.git`.
    Some(name.strip_suffix(".git").unwrap_or(name).to_string())
}

fn folder_name(d: &Path) -> String {
    d.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "unknown".into())
}

/// An answer quicker than this was given by a program, not a person.
pub(crate) const MIN_ANSWER_SECS: i64 = 2;

/// Prompt counts for your answer to a question the agent asked. Picking "Yes"
/// is a real answer, and giving it twice is not a repeat.
pub(crate) fn answer_stats(stats: PromptStats) -> PromptStats {
    PromptStats {
        generic: false,
        sim: None,
        bag: None,
        ..stats
    }
}

/// Map one Cursor hook payload to an event.
///
/// Cursor sends JSON on stdin with `hook_event_name`, `workspace_roots`, and for
/// `beforeSubmitPrompt` the `prompt` text.
pub fn from_cursor(input: &str, now: i64) -> Result<Option<Event>, String> {
    let v: Value = serde_json::from_str(input).map_err(|e| format!("bad hook input: {e}"))?;
    let name = v
        .get("hook_event_name")
        .and_then(Value::as_str)
        .unwrap_or("");
    let kind = match name {
        "beforeSubmitPrompt" => {
            let text = v.get("prompt").and_then(Value::as_str).unwrap_or("");
            EventKind::Prompt(crate::store::live_prompt_stats(text))
        }
        "stop" => EventKind::AgentStop,
        "afterFileEdit" => EventKind::AgentTool,
        _ => return Ok(None),
    };
    let root = v
        .get("workspace_roots")
        .and_then(Value::as_array)
        .and_then(|roots| roots.first())
        .and_then(Value::as_str)
        .unwrap_or(".");
    let diff = (name == "afterFileEdit")
        .then(|| cursor_edit_diff(&v))
        .flatten();
    Ok(Some(Event {
        ts: now,
        project: control::logged_project(Path::new(root)),
        tool: "cursor".into(),
        kind,
        diff,
        session: None,
    }))
}

/// What Cursor expects on stdout for a hook, if anything. `beforeSubmitPrompt`
/// must be told to continue, or Cursor may block the prompt.
pub fn cursor_reply(input: &str) -> Option<&'static str> {
    let v: Value = serde_json::from_str(input).ok()?;
    match v.get("hook_event_name").and_then(Value::as_str)? {
        "beforeSubmitPrompt" => Some(r#"{"continue":true}"#),
        _ => None,
    }
}

/// Map one GitHub Copilot hook payload (VS Code agent hooks, Copilot CLI) to an event.
///
/// Ember installs the PascalCase event names (`UserPromptSubmit`, `Stop`,
/// `PostToolUse`), whose payloads carry `hook_event_name`, `cwd` and `prompt`.
/// The camelCase `userPromptSubmitted` payload has no event name, so it is
/// recognised only by its `prompt` field; its other events are ignored.
pub fn from_copilot(input: &str, now: i64) -> Result<Option<Event>, String> {
    let v: Value = serde_json::from_str(input).map_err(|e| format!("bad hook input: {e}"))?;
    let kind = match v.get("hook_event_name").and_then(Value::as_str) {
        Some("UserPromptSubmit") => prompt_kind(&v),
        Some("Stop") => EventKind::AgentStop,
        Some("PostToolUse") => EventKind::AgentTool,
        Some(_) => return Ok(None),
        None if v.get("prompt").is_some() => prompt_kind(&v),
        None => return Ok(None),
    };
    Ok(Some(Event {
        ts: now,
        project: project_from_cwd(&v),
        tool: "copilot".into(),
        kind,
        diff: None,
        session: None,
    }))
}

/// Map one Gemini CLI hook payload to an event.
///
/// `BeforeAgent` carries the `prompt`; `AfterAgent` means the turn is over;
/// `AfterTool` is the agent working.
pub fn from_gemini(input: &str, now: i64) -> Result<Option<Event>, String> {
    let v: Value = serde_json::from_str(input).map_err(|e| format!("bad hook input: {e}"))?;
    let kind = match v
        .get("hook_event_name")
        .and_then(Value::as_str)
        .unwrap_or("")
    {
        "BeforeAgent" => prompt_kind(&v),
        "AfterAgent" => EventKind::AgentStop,
        "AfterTool" => EventKind::AgentTool,
        _ => return Ok(None),
    };
    Ok(Some(Event {
        ts: now,
        project: project_from_cwd(&v),
        tool: "gemini".into(),
        kind,
        diff: None,
        session: None,
    }))
}

/// Gemini CLI wants JSON and nothing else on stdout from a hook.
pub fn gemini_reply() -> &'static str {
    "{}"
}

/// Copilot hooks read stdout as one JSON object; `{}` means "no opinion".
pub fn copilot_reply() -> &'static str {
    "{}"
}

/// Map one event from Ember's opencode plugin. The plugin sends
/// `{"event":"prompt"|"answer"|"stop"|"tool","cwd":...,"prompt":...}`. An
/// `answer` is what you replied to a question the agent asked. `waited` on a
/// `tool` is how many seconds it waited for you to allow a command.
pub fn from_opencode(input: &str, now: i64) -> Result<Option<Event>, String> {
    let v: Value = crate::logread::parse_json(input).map_err(|e| format!("bad hook input: {e}"))?;
    let kind = match v.get("event").and_then(Value::as_str).unwrap_or("") {
        "prompt" => prompt_kind(&v),
        "answer" => {
            let text = v.get("prompt").and_then(Value::as_str).unwrap_or("");
            EventKind::Prompt(answer_stats(crate::store::live_prompt_stats(text)))
        }
        "stop" => EventKind::AgentStop,
        "tool" => EventKind::AgentTool,
        _ => return Ok(None),
    };
    let waited = (kind == EventKind::AgentTool)
        .then(|| crate::session_notes::waiting(v.get("waited")?.as_i64()?))
        .flatten();
    Ok(Some(Event {
        ts: now,
        project: project_from_cwd(&v),
        tool: "opencode".into(),
        kind,
        diff: waited.map(|secs| ember_core::DiffStat {
            secs,
            ..Default::default()
        }),
        session: None,
    }))
}

/// Map one Qwen Code hook payload to an event. Qwen Code is a Gemini CLI fork
/// that uses Claude Code's event names (`UserPromptSubmit`, `Stop`,
/// `PostToolUse`); the payload carries `hook_event_name`, `cwd` and `prompt`.
pub fn from_qwen(input: &str, now: i64) -> Result<Option<Event>, String> {
    let v: Value = crate::logread::parse_json(input).map_err(|e| format!("bad hook input: {e}"))?;
    let kind = match v
        .get("hook_event_name")
        .and_then(Value::as_str)
        .unwrap_or("")
    {
        "UserPromptSubmit" => prompt_kind(&v),
        "Stop" => EventKind::AgentStop,
        "PostToolUse" => EventKind::AgentTool,
        _ => return Ok(None),
    };
    Ok(Some(Event {
        ts: now,
        project: project_from_cwd(&v),
        tool: "qwen".into(),
        kind,
        diff: None,
        session: None,
    }))
}

/// Qwen Code reads stdout as JSON when the hook exits 0; `{}` means "no opinion".
pub fn qwen_reply() -> &'static str {
    "{}"
}

/// Map one Antigravity hook payload to an event.
///
/// Antigravity has no "prompt submitted" hook, so Ember listens to
/// `PreInvocation` (before a model call), `PostToolUse` and `Stop`. Payload
/// fields are camelCase, and `hookEventName` is not always present, so the
/// event is also recognised by the fields it carries. The latest user prompt
/// is in `lastUserInput`. A model call counts as a prompt only for the first
/// call of a turn (`invocationNum` 0 or 1); later calls in the same turn are the
/// agent working. [`crate::editors`] tells 0 and 1 apart.
pub fn from_antigravity(input: &str, now: i64) -> Result<Option<Event>, String> {
    let v: Value = crate::logread::parse_json(input).map_err(|e| format!("bad hook input: {e}"))?;
    let name = match v.get("hookEventName").and_then(Value::as_str) {
        Some(n) => n,
        None if present(&v, "terminationReason") || present(&v, "executionNum") => "Stop",
        None if present(&v, "invocationNum") => "PreInvocation",
        None if present(&v, "toolCall") || present(&v, "stepIdx") => "PostToolUse",
        None => "",
    };
    let kind = match name {
        "PreInvocation" => {
            let first = v
                .get("invocationNum")
                .and_then(Value::as_u64)
                .is_some_and(|n| n <= 1);
            let text = v.get("lastUserInput").and_then(Value::as_str);
            match text {
                Some(t) if first => EventKind::Prompt(crate::store::live_prompt_stats(t)),
                _ => EventKind::AgentTool,
            }
        }
        "PostToolUse" => EventKind::AgentTool,
        "Stop" => EventKind::AgentStop,
        _ => return Ok(None),
    };
    let cwd = v
        .get("cwd")
        .and_then(Value::as_str)
        .filter(|c| !c.is_empty())
        .or_else(|| {
            v.get("workspacePaths")
                .and_then(Value::as_array)
                .and_then(|a| a.iter().filter_map(Value::as_str).find(|p| !p.is_empty()))
        })
        .unwrap_or(".");
    Ok(Some(Event {
        ts: now,
        project: control::logged_project(Path::new(cwd)),
        tool: "antigravity".into(),
        kind,
        diff: None,
        session: None,
    }))
}

/// Whether a payload has a field with a value. A field that is `null` isn't a
/// sign of anything.
fn present(v: &Value, key: &str) -> bool {
    v.get(key).is_some_and(|x| !x.is_null())
}

/// What Antigravity expects on stdout: `Stop` needs a `decision`, where `stop`
/// lets the agent finish; every other event takes `{}`.
pub fn antigravity_reply(input: &str) -> &'static str {
    let v: Value = crate::logread::parse_json(input).unwrap_or(Value::Null);
    let stop = v.get("hookEventName").and_then(Value::as_str) == Some("Stop")
        || present(&v, "terminationReason");
    if stop {
        r#"{"decision":"stop"}"#
    } else {
        "{}"
    }
}

/// Map one Factory Droid hook payload to an event. Droid uses Claude Code's
/// event names and payload (`hook_event_name`, `cwd`, `prompt`); its tools are
/// named differently, so no diff is taken.
pub fn from_droid(input: &str, now: i64) -> Result<Option<Event>, String> {
    let v: Value = crate::logread::parse_json(input).map_err(|e| format!("bad hook input: {e}"))?;
    let kind = match v
        .get("hook_event_name")
        .and_then(Value::as_str)
        .unwrap_or("")
    {
        "UserPromptSubmit" => prompt_kind(&v),
        "Stop" => EventKind::AgentStop,
        "PostToolUse" => EventKind::AgentTool,
        _ => return Ok(None),
    };
    Ok(Some(Event {
        ts: now,
        project: project_from_cwd(&v),
        tool: "droid".into(),
        kind,
        diff: None,
        session: None,
    }))
}

/// Map one Windsurf (Cascade) hook payload to an event.
///
/// The payload is `{"agent_action_name", "trajectory_id", "timestamp",
/// "tool_info": {...}}`. `pre_user_prompt` carries `tool_info.user_prompt`;
/// `post_cascade_response` means Cascade finished; the `post_write_code` and
/// `post_run_command` hooks are the agent working. Windsurf runs hooks in the
/// workspace root, so the folder is `tool_info.cwd` when present, else the
/// folder the hook runs in.
pub fn from_windsurf(input: &str, now: i64) -> Result<Option<Event>, String> {
    let v: Value = crate::logread::parse_json(input).map_err(|e| format!("bad hook input: {e}"))?;
    let info = v.get("tool_info");
    let kind = match v
        .get("agent_action_name")
        .and_then(Value::as_str)
        .unwrap_or("")
    {
        "pre_user_prompt" => {
            let text = info
                .and_then(|i| i.get("user_prompt"))
                .and_then(Value::as_str)
                .unwrap_or("");
            EventKind::Prompt(crate::store::live_prompt_stats(text))
        }
        "post_cascade_response" => EventKind::AgentStop,
        "post_write_code" | "post_run_command" => EventKind::AgentTool,
        _ => return Ok(None),
    };
    let cwd = info
        .and_then(|i| i.get("cwd"))
        .and_then(Value::as_str)
        .filter(|c| !c.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| ".".into());
    Ok(Some(Event {
        ts: now,
        project: control::logged_project(&cwd),
        tool: "windsurf".into(),
        kind,
        diff: None,
        session: None,
    }))
}

/// Map one event from Ember's plugin in Kilo Code's command line.
pub fn from_kilo(input: &str, now: i64) -> Result<Option<Event>, String> {
    Ok(from_opencode(input, now)?.map(|mut e| {
        e.tool = "kilo-code".into();
        e
    }))
}

/// How long the project from Junie's last session start or prompt still stands
/// for events that don't name one.
const JUNIE_PROJECT_SECS: i64 = 12 * 60 * 60;

/// Where the project of Junie's latest session is kept between hook runs.
const JUNIE_STATE: &str = "junie_project.json";

/// Map one JetBrains Junie CLI hook payload to an event.
///
/// Junie uses Claude Code's event names, but only `SessionStart` and
/// `UserPromptSubmit` say where the work is (`project_path`); `Stop` carries
/// just `hook_event_name`, `stop_hook_active` and `last_assistant_message`.
/// So the project name from the latest session start or prompt is kept in
/// `state_dir` and used for the events that follow. An event with no project
/// to give it is dropped, except a prompt, which is the person's own work.
pub fn from_junie(input: &str, now: i64, state_dir: &Path) -> Result<Option<Event>, String> {
    let v: Value = crate::logread::parse_json(input).map_err(|e| format!("bad hook input: {e}"))?;
    let name = v
        .get("hook_event_name")
        .and_then(Value::as_str)
        .unwrap_or("");
    if !matches!(
        name,
        "SessionStart" | "UserPromptSubmit" | "Stop" | "PostToolUse"
    ) {
        return Ok(None);
    }
    let state = state_dir.join(JUNIE_STATE);
    let named = junie_project(&v);
    match (&named, name) {
        (Some(project), _) => {
            let text = serde_json::json!({ "project": project, "ts": now }).to_string();
            crate::store::create_private_dir(state_dir).map_err(|e| e.to_string())?;
            crate::store::write_private(&state, &text)?;
        }
        // A new session or prompt somewhere unnamed: the old project is stale.
        (None, "SessionStart" | "UserPromptSubmit") => {
            let _ = std::fs::remove_file(&state);
        }
        (None, _) => {}
    }
    let project = named.or_else(|| junie_remembered(&state, now));
    let (kind, project) = match (name, project) {
        ("UserPromptSubmit", p) => (prompt_kind(&v), p.unwrap_or_else(|| "unknown".into())),
        ("Stop", Some(p)) => (EventKind::AgentStop, p),
        ("PostToolUse", Some(p)) => (EventKind::AgentTool, p),
        _ => return Ok(None),
    };
    Ok(Some(Event {
        ts: now,
        project,
        tool: "junie".into(),
        kind,
        diff: None,
        session: None,
    }))
}

/// The project a Junie payload names: `project_path`. Its `cwd` is not used,
/// because Junie can run hooks from its own home folder rather than the
/// project's.
fn junie_project(v: &Value) -> Option<String> {
    v.get("project_path")
        .and_then(Value::as_str)
        .filter(|p| !p.is_empty())
        .map(|p| control::logged_project(Path::new(p)))
}

fn junie_remembered(state: &Path, now: i64) -> Option<String> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(state).ok()?).ok()?;
    let ts = v.get("ts")?.as_i64()?;
    if now.saturating_sub(ts) > JUNIE_PROJECT_SECS {
        return None;
    }
    Some(v.get("project")?.as_str()?.to_owned())
}

/// Map one event from Ember's Amp plugin (same shape as the opencode plugin).
pub fn from_amp(input: &str, now: i64) -> Result<Option<Event>, String> {
    Ok(from_opencode(input, now)?.map(|mut e| {
        e.tool = "amp".into();
        e
    }))
}

fn prompt_kind(v: &Value) -> EventKind {
    let text = v.get("prompt").and_then(Value::as_str).unwrap_or("");
    EventKind::Prompt(crate::store::live_prompt_stats(text))
}

fn project_from_cwd(v: &Value) -> String {
    let cwd = v.get("cwd").and_then(Value::as_str).unwrap_or(".");
    control::logged_project(Path::new(cwd))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ember_core::PromptStats;

    fn junie_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ember-junie-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn junie_events_take_the_project_from_the_prompt() {
        let dir = junie_dir("map");
        let prompt = r#"{"hook_event_name":"UserPromptSubmit","cwd":"/home/me/.junie","project_path":"/a/robot","prompt":"make the jump less floaty"}"#;
        let e = from_junie(prompt, 10, &dir).unwrap().unwrap();
        assert_eq!((e.project.as_str(), e.tool.as_str()), ("robot", "junie"));
        assert!(matches!(e.kind, EventKind::Prompt(_)));
        assert!(!serde_json::to_string(&e).unwrap().contains("floaty"));
        let kept = std::fs::read_to_string(dir.join(JUNIE_STATE)).unwrap();
        assert!(!kept.contains("floaty") && !kept.contains("/a/"), "{kept}");

        let stop = r#"{"hook_event_name":"Stop","stop_hook_active":false,"last_assistant_message":"done"}"#;
        let e = from_junie(stop, 20, &dir).unwrap().unwrap();
        assert_eq!(
            (e.project.as_str(), e.kind),
            ("robot", EventKind::AgentStop)
        );
        let tool = r#"{"hook_event_name":"PostToolUse","tool_name":"Bash"}"#;
        let e = from_junie(tool, 30, &dir).unwrap().unwrap();
        assert_eq!(
            (e.project.as_str(), e.kind),
            ("robot", EventKind::AgentTool)
        );
        assert!(from_junie(stop, 11 + JUNIE_PROJECT_SECS, &dir)
            .unwrap()
            .is_none());
    }

    #[test]
    fn junie_session_start_moves_the_project_and_unknown_hooks_are_ignored() {
        let dir = junie_dir("start");
        let stop = r#"{"hook_event_name":"Stop"}"#;
        assert!(from_junie(stop, 1, &dir).unwrap().is_none());
        let start =
            r#"{"hook_event_name":"SessionStart","source":"startup","project_path":"/a/rig"}"#;
        assert!(from_junie(start, 2, &dir).unwrap().is_none());
        assert_eq!(from_junie(stop, 3, &dir).unwrap().unwrap().project, "rig");
        // A session with no project doesn't inherit the last one.
        let bare = r#"{"hook_event_name":"SessionStart","cwd":"/home/me/.junie"}"#;
        assert!(from_junie(bare, 4, &dir).unwrap().is_none());
        assert!(from_junie(stop, 5, &dir).unwrap().is_none());
        let prompt = r#"{"hook_event_name":"UserPromptSubmit","prompt":"hello there"}"#;
        assert_eq!(
            from_junie(prompt, 6, &dir).unwrap().unwrap().project,
            "unknown"
        );
        assert!(from_junie(r#"{"hook_event_name":"PreToolUse"}"#, 7, &dir)
            .unwrap()
            .is_none());
        assert!(from_junie("not json", 8, &dir).is_err());
    }

    #[test]
    fn prompt_hook_keeps_counts_not_text() {
        let input = r#"{"hook_event_name":"UserPromptSubmit","cwd":"/tmp/nowhere/my-game","prompt":"make the jump less floaty"}"#;
        let e = from_claude_code(input, 42).unwrap().unwrap();
        assert_eq!(e.ts, 42);
        assert_eq!(e.project, "my-game");
        let EventKind::Prompt(stats) = e.kind else {
            panic!("a prompt");
        };
        assert_eq!(
            e.kind,
            EventKind::Prompt(PromptStats {
                chars: 25,
                words: 5,
                generic: false,
                sim: stats.sim,
                bag: stats.bag,
                headless: stats.headless,
            })
        );
        assert!(stats.sim.is_some(), "prompts get a salted SimHash");
        let stored = serde_json::to_string(&e).unwrap();
        assert!(
            !stored.contains("floaty"),
            "prompt text must never be stored"
        );
    }

    #[test]
    fn stop_and_tool_hooks_map() {
        let stop = from_claude_code(r#"{"hook_event_name":"Stop","cwd":"/x"}"#, 1)
            .unwrap()
            .unwrap();
        assert_eq!(stop.kind, EventKind::AgentStop);
        let tool = from_claude_code(r#"{"hook_event_name":"PostToolUse","cwd":"/x"}"#, 1)
            .unwrap()
            .unwrap();
        assert_eq!(tool.kind, EventKind::AgentTool);
    }

    #[test]
    fn other_hooks_are_ignored() {
        assert!(
            from_claude_code(r#"{"hook_event_name":"SessionStart","cwd":"/x"}"#, 1)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn bad_input_is_an_error_not_a_panic() {
        assert!(from_claude_code("not json", 1).is_err());
    }

    #[test]
    fn project_is_the_git_root() {
        let root = std::env::temp_dir().join(format!("ember-test-{}", std::process::id()));
        let nested = root.join("repo-name").join("src").join("deep");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::create_dir_all(root.join("repo-name").join(".git")).unwrap();
        assert_eq!(project_name(&nested), "repo-name");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_worktree_belongs_to_its_repository() {
        let base = std::env::temp_dir().join(format!("ember-wt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let linked = |at: &str, gitdir: &str| {
            let dir = base.join(at);
            std::fs::create_dir_all(dir.join("src")).unwrap();
            std::fs::write(dir.join(".git"), format!("gitdir: {gitdir}\n")).unwrap();
            project_name(&dir.join("src"))
        };
        let main = base.join("game").join(".git");
        std::fs::create_dir_all(main.join("worktrees").join("fix")).unwrap();
        std::fs::create_dir_all(base.join("tool.git").join("worktrees").join("a")).unwrap();
        std::fs::create_dir_all(base.join("site").join(".bare").join("worktrees")).unwrap();
        let at = |p: &str| base.join(p).to_string_lossy().into_owned();

        let inside = "game/.claude/worktrees/fix";
        assert_eq!(linked(inside, &at("game/.git/worktrees/fix")), "game");
        assert_eq!(linked("fix2", &at("game/.git/worktrees/fix2")), "game");
        assert_eq!(linked("fix3", "../game/.git/worktrees/fix3"), "game");
        // Bare repositories.
        assert_eq!(linked("a", &at("tool.git/worktrees/a")), "tool");
        assert_eq!(linked("b", &at("site/.bare/worktrees/b")), "site");
        // A submodule is its own project, also inside a worktree.
        assert_eq!(linked("game/lib", "../.git/modules/lib"), "lib");
        let nested = at("game/.git/worktrees/fix/modules/lib");
        assert_eq!(linked("fix2/lib2", &nested), "lib2");
        // The repository was moved away: its name is still in the path.
        assert_eq!(linked("lost", &at("gone/.git/worktrees/lost")), "gone");
        // Something else in `.git`.
        std::fs::write(base.join("lost").join(".git"), "hello").unwrap();
        assert_eq!(project_name(&base.join("lost")), "lost");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn cursor_prompt_maps_to_workspace_project() {
        let input = r#"{"hook_event_name":"beforeSubmitPrompt","workspace_roots":["/tmp/nowhere/site"],"prompt":"center the header"}"#;
        let e = from_cursor(input, 5).unwrap().unwrap();
        assert_eq!(e.project, "site");
        assert_eq!(e.tool, "cursor");
        assert!(matches!(e.kind, EventKind::Prompt(_)));
        assert_eq!(cursor_reply(input), Some(r#"{"continue":true}"#));
    }

    #[test]
    fn cursor_stop_and_edit_map() {
        let stop = from_cursor(r#"{"hook_event_name":"stop","workspace_roots":["/a"]}"#, 1)
            .unwrap()
            .unwrap();
        assert_eq!(stop.kind, EventKind::AgentStop);
        let edit = from_cursor(
            r#"{"hook_event_name":"afterFileEdit","workspace_roots":["/a"]}"#,
            1,
        )
        .unwrap()
        .unwrap();
        assert_eq!(edit.kind, EventKind::AgentTool);
        assert_eq!(cursor_reply(r#"{"hook_event_name":"stop"}"#), None);
    }

    fn prompt_of(e: &Event) -> PromptStats {
        match e.kind {
            EventKind::Prompt(p) => p,
            ref k => panic!("expected a prompt, got {k:?}"),
        }
    }

    #[test]
    fn copilot_vscode_events_map() {
        let p = r#"{"hook_event_name":"UserPromptSubmit","cwd":"/tmp/nowhere/shop","prompt":"add a cart page please","timestamp":"2026-12-04T00:00:00Z"}"#;
        let e = from_copilot(p, 9).unwrap().unwrap();
        assert_eq!((e.project.as_str(), e.tool.as_str()), ("shop", "copilot"));
        assert_eq!(prompt_of(&e).words, 5);
        assert!(!serde_json::to_string(&e).unwrap().contains("cart"));
        let stop = from_copilot(r#"{"hook_event_name":"Stop","cwd":"/x"}"#, 1)
            .unwrap()
            .unwrap();
        assert_eq!(stop.kind, EventKind::AgentStop);
        let tool = from_copilot(r#"{"hook_event_name":"PostToolUse","cwd":"/x"}"#, 1)
            .unwrap()
            .unwrap();
        assert_eq!(tool.kind, EventKind::AgentTool);
        assert!(
            from_copilot(r#"{"hook_event_name":"SessionStart","cwd":"/x"}"#, 1)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn copilot_camel_case_prompt_has_no_event_name() {
        let e = from_copilot(
            r#"{"timestamp":1,"cwd":"/a/site","prompt":"make it blue"}"#,
            1,
        )
        .unwrap()
        .unwrap();
        assert_eq!(prompt_of(&e).words, 3);
        // A camelCase tool payload cannot be told apart, so it is ignored.
        assert!(
            from_copilot(r#"{"timestamp":1,"cwd":"/a","toolName":"edit"}"#, 1)
                .unwrap()
                .is_none()
        );
        assert!(from_copilot("nope", 1).is_err());
    }

    #[test]
    fn gemini_events_map() {
        let p = r#"{"hook_event_name":"BeforeAgent","cwd":"/tmp/nowhere/robot","prompt":"fix the arm joint code","session_id":"s"}"#;
        let e = from_gemini(p, 3).unwrap().unwrap();
        assert_eq!((e.project.as_str(), e.tool.as_str()), ("robot", "gemini"));
        assert_eq!(prompt_of(&e).words, 5);
        let after = r#"{"hook_event_name":"AfterAgent","cwd":"/x","prompt":"secret words","prompt_response":"more secret"}"#;
        let e = from_gemini(after, 1).unwrap().unwrap();
        assert_eq!(e.kind, EventKind::AgentStop);
        assert!(!serde_json::to_string(&e).unwrap().contains("secret"));
        let tool = from_gemini(r#"{"hook_event_name":"AfterTool","cwd":"/x"}"#, 1)
            .unwrap()
            .unwrap();
        assert_eq!(tool.kind, EventKind::AgentTool);
        assert!(
            from_gemini(r#"{"hook_event_name":"BeforeTool","cwd":"/x"}"#, 1)
                .unwrap()
                .is_none()
        );
        assert_eq!(gemini_reply(), "{}");
    }

    #[test]
    fn opencode_events_map() {
        let p = r#"{"event":"prompt","cwd":"/tmp/nowhere/bot","prompt":"add a slash command"}"#;
        let e = from_opencode(p, 4).unwrap().unwrap();
        assert_eq!((e.project.as_str(), e.tool.as_str()), ("bot", "opencode"));
        assert_eq!(prompt_of(&e).words, 4);
        assert_eq!(
            from_opencode(r#"{"event":"stop","cwd":"/x"}"#, 1)
                .unwrap()
                .unwrap()
                .kind,
            EventKind::AgentStop
        );
        assert_eq!(
            from_opencode(r#"{"event":"tool","cwd":"/x"}"#, 1)
                .unwrap()
                .unwrap()
                .kind,
            EventKind::AgentTool
        );
        assert!(from_opencode(r#"{"event":"other"}"#, 1).unwrap().is_none());
        let waited = |event: &str| {
            let input = format!(r#"{{"event":"{event}","cwd":"/x","waited":40}}"#);
            let diff = from_opencode(&input, 1).unwrap().unwrap().diff;
            diff.map_or(0, |d| d.secs)
        };
        assert_eq!((waited("tool"), waited("stop")), (40, 0));
    }

    #[test]
    fn claude_edits_are_measured_without_keeping_text() {
        let edit = r#"{"hook_event_name":"PostToolUse","cwd":"/tmp/x/game","tool_name":"Edit","tool_input":{"file_path":"/secret/a.rs","old_string":"a\nb","new_string":"a\nb\nc\nd"}}"#;
        let e = from_claude_code(edit, 1).unwrap().unwrap();
        assert_eq!(e.kind, EventKind::AgentTool);
        let d = e.diff.unwrap();
        assert_eq!((d.added, d.removed, d.bytes), (4, 2, 7));
        let json = serde_json::to_string(&e).unwrap();
        assert!(!json.contains("secret") && !json.contains("old_string"));

        let write = r#"{"hook_event_name":"PostToolUse","cwd":".","tool_name":"Write","tool_input":{"file_path":"f","content":"1\n2\n3\n"}}"#;
        let d = from_claude_code(write, 1).unwrap().unwrap().diff.unwrap();
        assert_eq!((d.added, d.removed, d.bytes), (3, 0, 6));

        let multi = r#"{"hook_event_name":"PostToolUse","cwd":".","tool_name":"MultiEdit","tool_input":{"edits":[{"old_string":"a","new_string":"b"},{"old_string":"c\nd","new_string":"e"}]}}"#;
        let d = from_claude_code(multi, 1).unwrap().unwrap().diff.unwrap();
        assert_eq!((d.added, d.removed), (2, 3));

        // Tools that aren't edits, and prompts, carry no diffstat.
        let bash = r#"{"hook_event_name":"PostToolUse","cwd":".","tool_name":"Bash","tool_input":{"command":"ls"}}"#;
        assert_eq!(from_claude_code(bash, 1).unwrap().unwrap().diff, None);
        let prompt = r#"{"hook_event_name":"UserPromptSubmit","cwd":".","prompt":"hi there"}"#;
        assert_eq!(from_claude_code(prompt, 1).unwrap().unwrap().diff, None);
    }

    #[test]
    fn cursor_edits_are_measured() {
        let input = r#"{"hook_event_name":"afterFileEdit","workspace_roots":["/tmp/x/game"],"file_path":"/p/a.ts","edits":[{"old_string":"x","new_string":"y\nz"}]}"#;
        let e = from_cursor(input, 1).unwrap().unwrap();
        assert_eq!(e.kind, EventKind::AgentTool);
        let d = e.diff.unwrap();
        assert_eq!((d.added, d.removed, d.bytes), (2, 1, 3));
        let none = r#"{"hook_event_name":"afterFileEdit","workspace_roots":["/tmp/x/game"]}"#;
        assert_eq!(from_cursor(none, 1).unwrap().unwrap().diff, None);
    }

    #[test]
    fn qwen_events_map() {
        let p = r#"{"hook_event_name":"UserPromptSubmit","cwd":"/tmp/nowhere/rover","prompt":"add a lidar driver now"}"#;
        let e = from_qwen(p, 2).unwrap().unwrap();
        assert_eq!((e.project.as_str(), e.tool.as_str()), ("rover", "qwen"));
        assert_eq!(prompt_of(&e).words, 5);
        let stop =
            r#"{"hook_event_name":"Stop","cwd":"/x","last_assistant_message":"secret text"}"#;
        let e = from_qwen(stop, 1).unwrap().unwrap();
        assert_eq!(e.kind, EventKind::AgentStop);
        assert!(!serde_json::to_string(&e).unwrap().contains("secret"));
        let tool = from_qwen(r#"{"hook_event_name":"PostToolUse","cwd":"/x"}"#, 1)
            .unwrap()
            .unwrap();
        assert_eq!(tool.kind, EventKind::AgentTool);
        assert!(from_qwen(r#"{"hook_event_name":"PreToolUse"}"#, 1)
            .unwrap()
            .is_none());
        assert!(from_qwen("nope", 1).is_err());
    }

    #[test]
    fn antigravity_events_map() {
        let p = r#"{"hookEventName":"PreInvocation","cwd":"/tmp/nowhere/arm","invocationNum":1,"lastUserInput":"tune the servo loop"}"#;
        let e = from_antigravity(p, 3).unwrap().unwrap();
        assert_eq!(
            (e.project.as_str(), e.tool.as_str()),
            ("arm", "antigravity")
        );
        assert_eq!(prompt_of(&e).words, 4);
        assert!(!serde_json::to_string(&e).unwrap().contains("servo"));
        // Later model calls in the same turn are the agent working.
        let later = r#"{"hookEventName":"PreInvocation","cwd":"/x","invocationNum":4,"lastUserInput":"tune the servo loop"}"#;
        assert_eq!(
            from_antigravity(later, 1).unwrap().unwrap().kind,
            EventKind::AgentTool
        );
        // No event name: recognised by fields; empty cwd falls back to workspacePaths.
        let tool = r#"{"cwd":"","workspacePaths":["/tmp/nowhere/arm"],"toolCall":{"name":"edit_file"},"stepIdx":2}"#;
        let e = from_antigravity(tool, 1).unwrap().unwrap();
        assert_eq!((e.kind, e.project.as_str()), (EventKind::AgentTool, "arm"));
        let stop = r#"{"cwd":"/x","executionNum":1,"terminationReason":"NO_TOOL_CALL"}"#;
        assert_eq!(
            from_antigravity(stop, 1).unwrap().unwrap().kind,
            EventKind::AgentStop
        );
        assert_eq!(antigravity_reply(stop), r#"{"decision":"stop"}"#);
        assert_eq!(antigravity_reply(p), "{}");
        assert!(from_antigravity(r#"{"hookEventName":"SessionStart"}"#, 1)
            .unwrap()
            .is_none());
    }

    #[test]
    fn amp_events_map() {
        let p = r#"{"event":"prompt","cwd":"/tmp/nowhere/bot","prompt":"add a slash command"}"#;
        let e = from_amp(p, 4).unwrap().unwrap();
        assert_eq!((e.project.as_str(), e.tool.as_str()), ("bot", "amp"));
        assert_eq!(prompt_of(&e).words, 4);
        assert!(from_amp(r#"{"event":"other"}"#, 1).unwrap().is_none());
    }

    #[test]
    fn droid_hooks_map_like_claude_code_and_keep_counts() {
        let p = r#"{"hook_event_name":"UserPromptSubmit","cwd":"/w/robot","prompt":"fix the arm joint","has_images":false}"#;
        let e = from_droid(p, 1).unwrap().unwrap();
        assert_eq!((e.project.as_str(), e.tool.as_str()), ("robot", "droid"));
        let EventKind::Prompt(s) = e.kind else {
            panic!()
        };
        assert_eq!(s.words, 4);
        assert!(!format!("{s:?}").contains("joint"));
        let stop = from_droid(r#"{"hook_event_name":"Stop","cwd":"/w/robot"}"#, 1).unwrap();
        assert!(matches!(stop.unwrap().kind, EventKind::AgentStop));
        let tool = from_droid(
            r#"{"hook_event_name":"PostToolUse","cwd":"/w/robot","tool_name":"Execute"}"#,
            1,
        )
        .unwrap();
        assert!(matches!(tool.unwrap().kind, EventKind::AgentTool));
        assert!(from_droid(r#"{"hook_event_name":"SessionStart"}"#, 1)
            .unwrap()
            .is_none());
        assert!(from_droid("nope", 1).is_err());
    }

    #[test]
    fn windsurf_hooks_map_prompt_stop_and_tools() {
        let p = r#"{"agent_action_name":"pre_user_prompt","trajectory_id":"t","execution_id":"e","timestamp":"2026-12-08T01:00:00Z","tool_info":{"user_prompt":"can you run the echo hello command"}}"#;
        let e = from_windsurf(p, 1).unwrap().unwrap();
        assert_eq!(e.tool, "windsurf");
        let EventKind::Prompt(s) = e.kind else {
            panic!()
        };
        assert_eq!(s.words, 7);
        assert!(!format!("{s:?}").contains("echo"));
        let stop = r#"{"agent_action_name":"post_cascade_response","tool_info":{"response":"Planner Response secret text"}}"#;
        assert!(matches!(
            from_windsurf(stop, 1).unwrap().unwrap().kind,
            EventKind::AgentStop
        ));
        let run = r#"{"agent_action_name":"post_run_command","tool_info":{"command_line":"ls","cwd":"/w/game"}}"#;
        let e = from_windsurf(run, 1).unwrap().unwrap();
        assert!(matches!(e.kind, EventKind::AgentTool));
        assert_eq!(e.project, "game");
        let write =
            r#"{"agent_action_name":"post_write_code","tool_info":{"file_path":"/w/a.rs"}}"#;
        assert!(matches!(
            from_windsurf(write, 1).unwrap().unwrap().kind,
            EventKind::AgentTool
        ));
        assert!(from_windsurf(r#"{"agent_action_name":"pre_read_code"}"#, 1)
            .unwrap()
            .is_none());
        assert!(from_windsurf("{}", 1).unwrap().is_none());
        assert!(from_windsurf("nope", 1).is_err());
    }
}
