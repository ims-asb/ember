// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! AI tools that were killed or crashed while they worked. Such a tool says
//! nothing, so its run would never end and your next prompt, in a new session,
//! would look like one sent to a busy agent.
//!
//! While a session runs, its process id is kept in `running/`. At your next
//! prompt, every session whose process is gone gets its stop, at its last sign of
//! life: when its transcript was last written, else the last thing it did. Only on
//! macOS and Linux, where a hook can look up the program that runs it.

use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use ember_core::{Event, EventKind};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{headless, session_notes, store};

const FOLDER: &str = "running";

/// A session that works for you now.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Running {
    pid: u32,
    since: i64,
    /// The last time it did something after that.
    seen: i64,
    project: String,
    tool: String,
    session: Option<u32>,
    /// Only looked at for when it was last written.
    transcript: Option<PathBuf>,
}

/// Keep track of session `id` from the `events` one of its hooks gave, and add
/// the stops of sessions that are gone.
pub fn follow(events: Vec<Event>, id: &str, input: &str, dir: &Path) -> Vec<Event> {
    follow_as(events, id, input, dir, headless::agent_pid)
}

fn follow_as(
    events: Vec<Event>,
    id: &str,
    input: &str,
    dir: &Path,
    pid: impl Fn() -> Option<u32>,
) -> Vec<Event> {
    let file = session_notes::file(dir, FOLDER, id);
    let Some(last) = events.last() else {
        return events;
    };
    match last.kind {
        EventKind::Prompt(_) => {}
        EventKind::AgentStop => {
            let _ = std::fs::remove_file(file);
            return events;
        }
        EventKind::AgentTool => {
            // It lives. Only for tools whose session file isn't known.
            let mut run: Running = session_notes::load(&file);
            if run.pid != 0 && run.transcript.is_none() {
                run.seen = last.ts;
                session_notes::save(&file, &run);
            }
            return events;
        }
        _ => return events,
    }
    session_notes::forget_old(dir, FOLDER);
    let mut out = ended(dir, last.ts);
    if let Some(pid) = pid() {
        let transcript = crate::logread::parse_json(input).ok().and_then(|v| {
            Some(PathBuf::from(
                v.get("transcript_path").and_then(Value::as_str)?,
            ))
        });
        let transcript = transcript.or_else(|| {
            let copilot = last.tool == "copilot";
            copilot.then(|| crate::turns::copilot_log(id)).flatten()
        });
        session_notes::save(
            &file,
            &Running {
                pid,
                since: last.ts,
                seen: last.ts,
                project: last.project.clone(),
                tool: last.tool.clone(),
                session: last.session,
                transcript,
            },
        );
    }
    out.extend(events);
    out
}

/// The stops of sessions that were killed before `now`. Each is told once.
fn ended(dir: &Path, now: i64) -> Vec<Event> {
    let Ok(files) = std::fs::read_dir(dir.join(FOLDER)) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for file in files.flatten() {
        let run: Running = session_notes::load(&file.path());
        if run.pid == 0 || store::still_runs(run.pid, run.since) != Some(false) {
            continue;
        }
        let _ = std::fs::remove_file(file.path());
        let written = run
            .transcript
            .and_then(|t| last_sign(&t))
            .unwrap_or(run.seen);
        out.push(Event {
            ts: written.max(run.since).min(now),
            project: run.project,
            tool: run.tool,
            kind: EventKind::AgentStop,
            diff: None,
            session: run.session,
        });
    }
    out.sort_by_key(|e| e.ts);
    out
}

/// When a session last wrote something to its file. Gemini adds a summary to the
/// files of old sessions when it starts, so a time on the last lines goes before
/// the time of the file itself.
fn last_sign(transcript: &Path) -> Option<i64> {
    let written = std::fs::symlink_metadata(transcript)
        .ok()?
        .modified()
        .ok()?;
    let written = written.duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
    let said = crate::turns::tail(transcript).and_then(|log| {
        log.lines().rev().find_map(|line| {
            let v: Value = serde_json::from_str(line).ok()?;
            ember_core::day::parse_rfc3339(v.get("timestamp")?.as_str()?)
        })
    });
    Some(said.map_or(written, |at| at.min(written)))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_killed_session_gets_its_stop_at_the_next_prompt() {
        let dir = std::env::temp_dir().join(format!("ember-gone-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let now = store::now();
        let event = |ts: i64, session: u32, kind: EventKind| Event {
            ts,
            project: "game".into(),
            tool: "claude-code".into(),
            kind,
            diff: None,
            session: Some(session),
        };
        let prompt = |ts, session| event(ts, session, EventKind::Prompt(Default::default()));
        let log = dir.join("chat.jsonl");
        std::fs::write(&log, "x").unwrap();
        let written = |ts: i64| {
            let t = UNIX_EPOCH + std::time::Duration::from_secs(ts as u64);
            let file = std::fs::File::options().write(true).open(&log).unwrap();
            file.set_modified(t).unwrap();
        };
        let input = serde_json::json!({ "transcript_path": log }).to_string();
        let mut tool = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let pid = tool.id();

        // It still runs: nothing to say.
        follow_as(vec![prompt(now, 1)], "a", &input, &dir, || Some(pid));
        let got = follow_as(vec![prompt(now + 5, 2)], "b", "{}", &dir, || None);
        assert_eq!(got.len(), 1);

        tool.kill().unwrap();
        tool.wait().unwrap();
        written(now + 90);
        // Something else than a prompt doesn't look.
        let tool_use = vec![event(now + 95, 2, EventKind::AgentTool)];
        assert_eq!(follow_as(tool_use, "b", "{}", &dir, || None).len(), 1);
        let got = follow_as(vec![prompt(now + 170, 2)], "b", "{}", &dir, || None);
        assert_eq!(got[0], event(now + 90, 1, EventKind::AgentStop));
        assert_eq!(got.len(), 2);
        // Once.
        let got = follow_as(vec![prompt(now + 180, 2)], "b", "{}", &dir, || None);
        assert_eq!(got.len(), 1);

        // Written to again long after.
        follow_as(vec![prompt(now, 1)], "a", &input, &dir, || Some(pid));
        let last = "{\"timestamp\":\"2026-11-19T10:00:09.681Z\"}\n{\"summary\":\"x\"}\n";
        std::fs::write(&log, last).unwrap();
        assert_eq!(last_sign(&log), Some(1_795_082_409));
        assert_eq!(ended(&dir, now + 200)[0].ts, now);

        // No transcript: the last thing it did counts.
        follow_as(vec![prompt(now, 1)], "a", "{}", &dir, || Some(pid));
        let tool_use = vec![event(now + 70, 1, EventKind::AgentTool)];
        follow_as(tool_use, "a", "{}", &dir, || None);
        assert_eq!(
            ended(&dir, now + 200),
            [event(now + 70, 1, EventKind::AgentStop)]
        );

        // One that stopped by itself first is not told again.
        follow_as(vec![prompt(now, 1)], "a", &input, &dir, || Some(pid));
        follow_as(
            vec![event(now + 9, 1, EventKind::AgentStop)],
            "a",
            &input,
            &dir,
            || None,
        );
        assert_eq!(ended(&dir, now + 200), []);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
