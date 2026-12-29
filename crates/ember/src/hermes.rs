// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Hermes Agent keeps its sessions in a SQLite file, `state.db`, in
//! `$HERMES_HOME` (default `~/.hermes`), with one more under
//! `profiles/<name>/` for each profile. Ember opens it read-only and reads the
//! messages added since last time: when you sent a prompt (as counts, never
//! the text), when Hermes finished answering, and which folder it ran in.
//!
//! Only sessions you drive from this computer count as your prompts (the
//! terminal, the desktop app, an editor over ACP). Chat bots, scheduled jobs and
//! subagents are not you typing here. A subagent of such a session shows that its AI works.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use ember_core::{Event, EventKind};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::logread::{self, env_dir, event, home};
use crate::{session_notes, store};

const TOOL: &str = "hermes";
const BATCH: i64 = 2000;
/// Where a person is at the keyboard (Hermes's own "attended" set).
const ATTENDED: [&str; 4] = ["cli", "tui", "desktop", "acp"];
/// Rows Hermes writes itself with the user role.
const SYNTHETIC: [&str; 5] = [
    "Continue from the compressed conversation context above.",
    "You've reached the maximum number of tool-calling iterations allowed.",
    "Your previous turn indicated a tool call but none was included.",
    "You just executed tool calls but returned an empty response.",
    "[Your active task list was preserved across context compression]",
];
const SYNTHETIC_STARTS: [&str; 6] = [
    "[System: ",
    "[IMPORTANT: Background process ",
    "[IMPORTANT: MCP servers have been reloaded",
    "[ASYNC DELEGATION ",
    "[CONTEXT COMPACTION",
    "[CONTEXT SUMMARY]:",
];
/// The ones that say something it left running is done. It goes on by itself then.
const WAKES: [&str; 2] = ["[IMPORTANT: Background process ", "[ASYNC DELEGATION "];
const SKILL_START: &str = "[IMPORTANT: The user has invoked the ";
/// Multimodal content is stored as this prefix and the JSON of its parts.
const JSON_CONTENT: &str = "\u{0}json:";

pub(crate) fn hermes_homes() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = env_dir("HERMES_HOME").into_iter().collect();
    if cfg!(windows) {
        roots.extend(std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("hermes")));
    }
    roots.extend(home().map(|h| h.join(".hermes")));
    roots.retain(|p| crate::wsl::may_read(p));
    roots
}

/// Every `state.db` Hermes has, the main one and each profile's.
pub fn stores() -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = Vec::new();
    for root in hermes_homes() {
        let profiles = std::fs::read_dir(root.join("profiles"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path().join("state.db"));
        for db in std::iter::once(root.join("state.db")).chain(profiles) {
            let db = std::fs::canonicalize(&db).unwrap_or(db);
            if db.is_file() && !found.contains(&db) {
                found.push(db);
            }
        }
    }
    found
}

#[derive(Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Progress {
    pub dbs: BTreeMap<String, DbState>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq)]
pub struct DbState {
    /// The newest message row read.
    pub after: i64,
    /// Sessions with a prompt still waiting for Hermes to finish, and when it
    /// last did something for it.
    pub open: BTreeMap<String, i64>,
    /// Sessions waiting for your answer to a question, and since when.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub asked: BTreeMap<String, i64>,
}

struct Row {
    id: i64,
    session: String,
    role: String,
    content: Option<String>,
    calls: Option<String>,
    ts: i64,
    display: Option<String>,
    summary: bool,
    source: String,
    cwd: Option<String>,
    child: bool,
    copy: bool,
    /// The session that started this one, and where that runs.
    parent: Option<(String, String)>,
}

pub fn import() -> Result<usize, String> {
    let dbs = stores();
    if dbs.is_empty() {
        return Ok(0);
    }
    store::locked("hermes", || {
        let mut progress: Progress = logread::load_state("hermes")?;
        let mut events = Vec::new();
        let now = store::now();
        for db in &dbs {
            let st = progress
                .dbs
                .entry(db.to_string_lossy().into_owned())
                .or_default();
            match read_new_at(now, db, st) {
                Ok(found) => events.extend(found),
                Err(e) => eprintln!("ember: skipped {}: {e}", db.display()),
            }
        }
        events.sort_by_key(|e| e.ts);
        let n = events.len();
        store::append_imported(events)?;
        logread::save_state("hermes", &progress)?;
        Ok(n)
    })
}

/// The columns every Hermes store has. Newer ones are used when they are there.
const NEEDED: [(&str, &[&str]); 2] = [
    (
        "sessions",
        &["source", "cwd", "model_config", "parent_session_id"],
    ),
    (
        "messages",
        &["session_id", "role", "content", "tool_calls", "timestamp"],
    ),
];

fn columns(c: &Connection, table: &str) -> Vec<String> {
    let Ok(mut st) = c.prepare(&format!("PRAGMA table_info({table})")) else {
        return Vec::new();
    };
    st.query_map([], |r| r.get::<_, String>(1))
        .and_then(|rows| rows.collect())
        .unwrap_or_default()
}

/// The query for new rows, or `None` for a store this reader doesn't know.
fn query(c: &Connection) -> Option<String> {
    let [sessions, messages] = NEEDED.map(|(table, needed)| {
        let have = columns(c, table);
        needed
            .iter()
            .all(|col| have.iter().any(|h| h == col))
            .then_some(have)
    });
    let (sessions, messages) = (sessions?, messages?);
    let has = |cols: &[String], name: &str| cols.iter().any(|h| h == name);
    let or_null = |cols: &[String], name: &str, expr: &'static str| {
        if has(cols, name) {
            expr
        } else {
            "NULL"
        }
    };
    let display = or_null(&messages, "display_kind", "m.display_kind");
    let summary = or_null(&messages, "_compressed_summary", "m._compressed_summary");
    let (source, parent_source) = if has(&sessions, "created_source") {
        (
            "COALESCE(s.created_source, s.source)",
            "COALESCE(p.created_source, p.source)",
        )
    } else {
        ("s.source", "p.source")
    };
    // A row copied in when a conversation was compacted keeps its message_uid
    // (older stores: its text and time); the first one was read already.
    let copy = if has(&messages, "message_uid") {
        "m.message_uid IS NOT NULL AND (
            EXISTS (SELECT 1 FROM messages o WHERE o.session_id = m.session_id AND o.id < m.id AND o.message_uid = m.message_uid)
            OR EXISTS (SELECT 1 FROM messages o WHERE o.session_id = s.parent_session_id AND o.message_uid = m.message_uid))"
    } else {
        "EXISTS (SELECT 1 FROM messages o WHERE o.session_id = s.parent_session_id AND o.role = m.role AND o.timestamp = m.timestamp AND o.content IS m.content)"
    };
    Some(format!(
        "SELECT m.id, m.session_id, m.role, m.content, m.tool_calls, m.timestamp, {display},
            {summary}, {source}, COALESCE(s.cwd, p.cwd),
            s.source = 'subagent' OR instr(COALESCE(s.model_config, ''), '\"_delegate_from\"') > 0,
            {copy}, p.id, {parent_source}
         FROM messages m JOIN sessions s ON s.id = m.session_id
            LEFT JOIN sessions p ON p.id = s.parent_session_id
         WHERE m.id > ?1 ORDER BY m.id LIMIT {BATCH}"
    ))
}

fn rows(c: &Connection, sql: &str, after: i64) -> rusqlite::Result<Vec<Row>> {
    let mut st = c.prepare(sql)?;
    // One odd value (a NULL role, a time kept as text) must not make the rest
    // of the store unreadable, so every column is read as whatever it holds.
    let rows = st.query_map([after], |r| {
        Ok(Row {
            id: r.get(0)?,
            session: text_col(r, 1).unwrap_or_default(),
            role: text_col(r, 2).unwrap_or_default(),
            content: text_col(r, 3),
            calls: text_col(r, 4),
            ts: num_col(r, 5),
            display: text_col(r, 6),
            summary: num_col(r, 7) != 0,
            source: text_col(r, 8).unwrap_or_default(),
            cwd: text_col(r, 9),
            child: num_col(r, 10) != 0,
            copy: num_col(r, 11) != 0,
            parent: text_col(r, 12).zip(text_col(r, 13)),
        })
    })?;
    rows.collect()
}

fn text_col(r: &rusqlite::Row, i: usize) -> Option<String> {
    use rusqlite::types::ValueRef;
    match r.get_ref(i).ok()? {
        ValueRef::Text(b) | ValueRef::Blob(b) => Some(String::from_utf8_lossy(b).into_owned()),
        ValueRef::Integer(n) => Some(n.to_string()),
        ValueRef::Real(f) => Some(f.to_string()),
        ValueRef::Null => None,
    }
}

/// A number, however it is stored; 0 when it is missing or not a number.
fn num_col(r: &rusqlite::Row, i: usize) -> i64 {
    use rusqlite::types::ValueRef;
    match r.get_ref(i) {
        Ok(ValueRef::Integer(n)) => n,
        Ok(ValueRef::Real(f)) => f as i64,
        Ok(ValueRef::Text(b)) => std::str::from_utf8(b)
            .ok()
            .and_then(|t| t.trim().parse::<f64>().ok())
            .map_or(0, |f| f as i64),
        _ => 0,
    }
}

pub(crate) fn read_new_at(now: i64, db: &Path, st: &mut DbState) -> Result<Vec<Event>, String> {
    let c = Connection::open_with_flags(
        db,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| e.to_string())?;
    c.busy_timeout(Duration::from_secs(5))
        .map_err(|e| e.to_string())?;
    let Some(sql) = query(&c) else {
        return Ok(Vec::new());
    };
    let mtime = std::fs::metadata(db)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(now, |d| d.as_secs() as i64);
    let mut events = Vec::new();
    loop {
        let batch = rows(&c, &sql, st.after).map_err(|e| e.to_string())?;
        for r in &batch {
            let mut found = Vec::new();
            feed(r, st, &mut found);
            let session = match &r.parent {
                Some((parent, _)) if r.child => parent,
                _ => &r.session,
            };
            events.extend(session_notes::tagged(found, session));
            st.after = st.after.max(r.id);
        }
        if (batch.len() as i64) < BATCH {
            break;
        }
    }
    events.retain(|e| logread::plausible(e.ts, now, mtime));
    Ok(events)
}

/// The text parts of a message and whether it had an image.
fn text(content: Option<&str>) -> (String, bool) {
    let Some(c) = content else {
        return (String::new(), false);
    };
    let Some(parts) = c.strip_prefix(JSON_CONTENT) else {
        return (c.to_string(), false);
    };
    let Ok(v) = logread::parse_json(parts) else {
        return (String::new(), false);
    };
    let parts: Vec<&Value> = v
        .as_array()
        .map_or_else(|| vec![&v], |a| a.iter().collect());
    let kind = |p: &Value| {
        p.get("type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let text = parts
        .iter()
        .filter_map(|p| {
            p.as_str().or_else(|| {
                matches!(kind(p).as_str(), "text" | "input_text")
                    .then(|| p.get("text")?.as_str())
                    .flatten()
            })
        })
        .collect::<Vec<_>>()
        .join("\n");
    (text, parts.iter().any(|p| kind(p).contains("image")))
}

/// A skill command is logged as the whole skill; what you typed is the command.
fn typed(text: &str) -> String {
    let Some(rest) = text.strip_prefix(SKILL_START) else {
        return text.to_string();
    };
    let name = rest
        .strip_prefix('"')
        .and_then(|r| r.split_once('"'))
        .map_or("", |(n, _)| n);
    format!("/{}", name.trim_start_matches('/'))
}

fn synthetic(text: &str) -> bool {
    let t = text.trim();
    SYNTHETIC.iter().any(|s| t.starts_with(s)) || SYNTHETIC_STARTS.iter().any(|s| t.starts_with(s))
}

/// Whether the row calls tools; with a name, whether it calls that one.
fn calls(r: &Row, name: Option<&str>) -> bool {
    r.calls
        .as_deref()
        .and_then(|c| serde_json::from_str::<Value>(c).ok())
        .and_then(|v| {
            let calls = v.as_array()?;
            Some(match name {
                None => !calls.is_empty(),
                Some(n) => calls
                    .iter()
                    .any(|c| c.pointer("/function/name").and_then(Value::as_str) == Some(n)),
            })
        })
        .unwrap_or(false)
}

/// What you replied to a `clarify` question, from its tool result.
fn answer(content: &str) -> Option<String> {
    let v: Value = serde_json::from_str(content).ok()?;
    v.get("choices_offered")?;
    Some(v.get("user_response")?.as_str().unwrap_or("").to_string())
}

fn feed(r: &Row, st: &mut DbState, out: &mut Vec<Event>) {
    if r.copy || r.summary {
        return;
    }
    let cwd = r.cwd.as_deref();
    if r.child {
        // Whatever it does, the AI of the session that started it is at work.
        let yours = |(_, source): &(String, String)| ATTENDED.contains(&source.as_str());
        if r.parent.as_ref().is_some_and(yours) {
            out.push(event(r.ts, TOOL, cwd, EventKind::AgentTool));
        }
        return;
    }
    match r.role.as_str() {
        "user" if ATTENDED.contains(&r.source.as_str()) => {
            if !matches!(r.display.as_deref(), None | Some("steer")) {
                return;
            }
            let (t, image) = text(r.content.as_deref());
            if WAKES.iter().any(|s| t.trim().starts_with(s)) {
                st.open.insert(r.session.clone(), r.ts);
                out.push(event(r.ts, TOOL, cwd, EventKind::AgentTool));
                return;
            }
            if synthetic(&t) || (t.trim().is_empty() && !image) {
                return;
            }
            // A turn that never got a final reply ends where it last showed activity.
            let asked = st.asked.remove(&r.session).is_some();
            if let Some(last) = st.open.remove(&r.session).filter(|_| !asked) {
                out.push(event(last.min(r.ts), TOOL, cwd, EventKind::AgentStop));
            }
            out.push(event(
                r.ts,
                TOOL,
                cwd,
                // Only counts are kept; the text itself is dropped here.
                EventKind::Prompt(crate::store::prompt_stats(&typed(&t))),
            ));
            st.open.insert(r.session.clone(), r.ts);
        }
        "assistant" if st.open.contains_key(&r.session) => {
            if calls(r, Some("clarify")) {
                // It asks you something and waits, so its run ends here.
                st.asked.insert(r.session.clone(), r.ts);
                out.push(event(r.ts, TOOL, cwd, EventKind::AgentStop));
            }
            if calls(r, None) {
                st.open.insert(r.session.clone(), r.ts);
            } else {
                st.open.remove(&r.session);
                out.push(event(r.ts, TOOL, cwd, EventKind::AgentStop));
            }
        }
        "tool" if st.open.contains_key(&r.session) => {
            st.open.insert(r.session.clone(), r.ts);
            // Other tools can finish while the question is still open.
            let Some(said) = r.content.as_deref().and_then(answer) else {
                if !st.asked.contains_key(&r.session) {
                    // Hermes doesn't write anything when it is killed, so say that it was at work.
                    out.push(event(r.ts, TOOL, cwd, EventKind::AgentTool));
                }
                return;
            };
            let asked = st.asked.remove(&r.session);
            let waited = asked.is_some_and(|t| r.ts - t >= crate::hooks::MIN_ANSWER_SECS);
            if waited && !said.trim().is_empty() {
                let stats = crate::hooks::answer_stats(crate::store::prompt_stats(&said));
                out.push(event(r.ts, TOOL, cwd, EventKind::Prompt(stats)));
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-11-19 12:00 UTC.
    const NOW: i64 = 1_795_089_600;
    const T0: i64 = 1_795_082_400; // 10:00:00 that day

    struct Db {
        dir: PathBuf,
        c: Connection,
    }

    impl Db {
        fn new(tag: &str) -> Db {
            let dir =
                std::env::temp_dir().join(format!("ember-hermes-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let c = Connection::open(dir.join("state.db")).unwrap();
            c.execute_batch(
                "CREATE TABLE sessions (id TEXT PRIMARY KEY, source TEXT, created_source TEXT, cwd TEXT,
                    model_config TEXT, parent_session_id TEXT);
                 CREATE TABLE messages (id INTEGER PRIMARY KEY, session_id TEXT, role TEXT, content TEXT,
                    tool_calls TEXT, timestamp REAL, display_kind TEXT, _compressed_summary INTEGER,
                    message_uid TEXT);",
            )
            .unwrap();
            Db { dir, c }
        }
        /// Close the connection before deleting the folder (Windows refuses otherwise).
        fn close(self) {
            let Db { dir, c } = self;
            drop(c);
            std::fs::remove_dir_all(dir).unwrap();
        }
        fn session(&self, id: &str, source: &str) {
            self.c
                .execute(
                    "INSERT INTO sessions (id, source, cwd, model_config) VALUES (?1, ?2, '/w/game', '{}')",
                    [id, source],
                )
                .unwrap();
        }
        fn msg(&self, session: &str, role: &str, content: &str, calls: Option<&str>, at: i64) {
            self.c
                .execute(
                    "INSERT INTO messages (session_id, role, content, tool_calls, timestamp) VALUES (?1, ?2, ?3, ?4, ?5)",
                    rusqlite::params![session, role, content, calls, at as f64],
                )
                .unwrap();
        }
        fn path(&self) -> PathBuf {
            self.dir.join("state.db")
        }
    }

    /// The columns Hermes 0.19.0, the newest on PyPI, really has.
    #[test]
    fn a_store_without_the_newer_columns_is_still_read() {
        let db = Db::new("older");
        db.c.execute_batch(
            "ALTER TABLE sessions DROP COLUMN created_source;
             ALTER TABLE messages DROP COLUMN display_kind;
             ALTER TABLE messages DROP COLUMN _compressed_summary;
             ALTER TABLE messages DROP COLUMN message_uid;",
        )
        .unwrap();
        db.session("s1", "cli");
        db.msg("s1", "user", "add a double jump to the player", None, T0);
        db.msg("s1", "assistant", "done", None, T0 + 60);
        let events = read_new_at(NOW, &db.path(), &mut DbState::default()).unwrap();
        assert_eq!(events.len(), 2, "{events:?}");
        db.close();
    }

    #[test]
    fn a_question_ends_the_run_and_the_answer_is_yours() {
        let db = Db::new("ask");
        db.session("s1", "cli");
        let ask = Some(r#"[{"id":"c1","function":{"name":"clarify","arguments":"{}"}}]"#);
        let reply = |said: &str| {
            serde_json::json!({"question": "Red or blue?", "choices_offered": ["Red", "Blue"],
                "user_response": said})
            .to_string()
        };
        db.msg("s1", "user", "paint the menu for me", None, T0);
        db.msg("s1", "assistant", "", ask, T0 + 5);
        db.msg("s1", "tool", r#"{"output":"other tool"}"#, None, T0 + 6);
        db.msg("s1", "tool", &reply("dark red"), None, T0 + 45);
        db.msg("s1", "assistant", "done", None, T0 + 60);
        // Answered faster than a person can.
        db.msg("s1", "user", "and the title please", None, T0 + 100);
        db.msg("s1", "assistant", "", ask, T0 + 105);
        db.msg("s1", "tool", &reply("Red"), None, T0 + 106);
        db.msg("s1", "assistant", "done", None, T0 + 110);
        let mut st = DbState::default();
        let events = read_new_at(NOW, &db.path(), &mut st).unwrap();
        let got: Vec<(i64, bool)> = events
            .iter()
            .map(|e| (e.ts - T0, matches!(e.kind, EventKind::Prompt(_))))
            .collect();
        let want = [
            (0, true),
            (5, false),
            (45, true),
            (60, false),
            (100, true),
            (105, false),
            (110, false),
        ];
        assert_eq!(got, want);
        assert!(st.asked.is_empty() && st.open.is_empty());
        db.close();
    }

    #[test]
    fn a_subagent_shows_that_its_sessions_ai_works() {
        let db = Db::new("helper");
        db.session("s1", "cli");
        db.session("bot", "telegram");
        for (id, parent) in [("sub", "s1"), ("bot-sub", "bot")] {
            db.session(id, "subagent");
            db.c.execute(
                // Hermes doesn't say where a subagent runs.
                "UPDATE sessions SET parent_session_id = ?2, cwd = NULL WHERE id = ?1",
                [id, parent],
            )
            .unwrap();
        }
        let call = Some(r#"[{"id":"c1"}]"#);
        db.msg("s1", "user", "look through all the tests", None, T0);
        db.msg("s1", "assistant", "started one", None, T0 + 10);
        db.msg("sub", "user", "look through the tests", None, T0 + 11);
        db.msg("bot-sub", "user", "not for you", None, T0 + 12);
        db.msg("sub", "assistant", "", call, T0 + 40);
        db.msg("sub", "tool", "{}", None, T0 + 80);
        db.msg(
            "s1",
            "user",
            "[ASYNC DELEGATION BATCH COMPLETE",
            None,
            T0 + 90,
        );
        db.msg("s1", "assistant", "all fine", None, T0 + 95);
        let events = read_new_at(NOW, &db.path(), &mut DbState::default()).unwrap();
        let got: Vec<(i64, &str)> = events
            .iter()
            .map(|e| {
                let kind = match e.kind {
                    EventKind::Prompt(_) => "you",
                    EventKind::AgentTool => "works",
                    _ => "done",
                };
                (e.ts - T0, kind)
            })
            .collect();
        let want = [
            (0, "you"),
            (10, "done"),
            (11, "works"),
            (40, "works"),
            (80, "works"),
            (90, "works"),
            (95, "done"),
        ];
        assert_eq!(got, want);
        assert!(events
            .iter()
            .all(|e| e.session == events[0].session && e.project == "game"));
        db.close();
    }

    #[test]
    fn a_finished_background_task_is_not_your_prompt() {
        let db = Db::new("delegated");
        db.session("s1", "cli");
        db.msg(
            "s1",
            "user",
            "[ASYNC DELEGATION BATCH COMPLETE — deleg_1]\nA background fan-out of 1 subagent(s)",
            None,
            T0,
        );
        db.msg("s1", "assistant", "done", None, T0 + 60);
        let events = read_new_at(NOW, &db.path(), &mut DbState::default()).unwrap();
        // Hermes goes on by itself: the AI worked, and you did nothing.
        assert_eq!(events.len(), 2, "{events:?}");
        assert!(matches!(events[0].kind, EventKind::AgentTool));
        assert!(matches!(events[1].kind, EventKind::AgentStop));
        db.close();
    }

    #[test]
    fn reads_prompts_and_finished_turns_once() {
        let db = Db::new("once");
        db.session("s1", "cli");
        db.msg("s1", "user", "add a double jump to the player", None, T0);
        db.msg("s1", "assistant", "", Some(r#"[{"id":"c1"}]"#), T0 + 5);
        db.msg("s1", "tool", "{}", None, T0 + 30);
        db.msg("s1", "assistant", "done", None, T0 + 60);

        let mut st = DbState::default();
        let events = read_new_at(NOW, &db.path(), &mut st).unwrap();
        assert_eq!(events.len(), 3, "{events:?}");
        assert_eq!(events[0].tool, "hermes");
        assert_eq!(events[0].project, "game");
        match &events[0].kind {
            EventKind::Prompt(s) => assert_eq!(s.words, 7),
            other => panic!("{other:?}"),
        }
        assert!(matches!(events[1].kind, EventKind::AgentTool));
        assert_eq!(events[1].ts - events[0].ts, 30);
        assert!(matches!(events[2].kind, EventKind::AgentStop));
        assert_eq!(events[2].ts - events[0].ts, 60);
        assert!(read_new_at(NOW, &db.path(), &mut st).unwrap().is_empty());

        // A turn started in one import and finished in the next.
        db.msg(
            "s1",
            "user",
            "now make the jump higher please",
            None,
            T0 + 300,
        );
        assert_eq!(read_new_at(NOW, &db.path(), &mut st).unwrap().len(), 1);
        db.msg("s1", "assistant", "higher", None, T0 + 330);
        let more = read_new_at(NOW, &db.path(), &mut st).unwrap();
        assert!(matches!(more[0].kind, EventKind::AgentStop));
        db.close();
    }

    #[test]
    fn only_prompts_you_typed_here_count() {
        let db = Db::new("who");
        db.session("bot", "telegram");
        db.session("me", "cli");
        db.msg("bot", "user", "somebody on telegram says hi", None, T0);
        db.msg("bot", "assistant", "hello", None, T0 + 5);
        db.msg(
            "me",
            "user",
            "[System: Your previous response was truncated]",
            None,
            T0 + 10,
        );
        db.msg("me", "user", "this one is mine and real", None, T0 + 20);
        db.msg("me", "user", "   ", None, T0 + 25);
        let events = read_new_at(NOW, &db.path(), &mut DbState::default()).unwrap();
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0].ts, T0 + 20);
        db.close();
    }

    #[test]
    fn an_unfinished_turn_ends_when_the_next_prompt_comes() {
        let db = Db::new("cut");
        db.session("s1", "tui");
        db.msg("s1", "user", "first question about the level", None, T0);
        db.msg("s1", "assistant", "", Some(r#"[{"id":"c1"}]"#), T0 + 10);
        db.msg(
            "s1",
            "user",
            "second question about the level",
            None,
            T0 + 500,
        );
        let events = read_new_at(NOW, &db.path(), &mut DbState::default()).unwrap();
        let kinds: Vec<bool> = events
            .iter()
            .map(|e| matches!(e.kind, EventKind::AgentStop))
            .collect();
        assert_eq!(kinds, [false, true, false]);
        assert_eq!(events[1].ts, T0 + 10);
        db.close();
    }

    #[test]
    fn a_store_this_reader_does_not_know_is_left_alone() {
        let dir = std::env::temp_dir().join(format!("ember-hermes-odd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let c = Connection::open(dir.join("state.db")).unwrap();
        c.execute_batch("CREATE TABLE messages (id INTEGER PRIMARY KEY, role TEXT);")
            .unwrap();
        drop(c);
        let events = read_new_at(NOW, &dir.join("state.db"), &mut DbState::default()).unwrap();
        assert!(events.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn skills_count_as_what_you_typed() {
        assert_eq!(
            typed("[IMPORTANT: The user has invoked the \"/deploy\" skill bundle, lots of text"),
            "/deploy"
        );
        let (t, image) = text(Some(
            "\u{0}json:[{\"type\":\"text\",\"text\":\"look\"},{\"type\":\"image_url\"}]",
        ));
        assert_eq!(t, "look");
        assert!(image);
    }
}
