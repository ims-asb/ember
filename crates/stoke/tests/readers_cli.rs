// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Stoke contributors. See LICENSE.

//! The new readers through the real `stoke` binary: where each one looks for
//! its files (the in-crate fixture tests in `src/reader_fixtures.rs` call the
//! readers directly), that a second `stoke import` finds nothing new, and that
//! `stoke hook qwen|amp|antigravity` always exits 0 and answers the way the AI
//! tool needs, whatever arrives on stdin.
//!
//! Times here are relative to the clock, because the readers drop anything
//! older than 30 days. The fixed-time fixtures are in `tests/fixtures/readers`.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::Connection;

const STOKE: &str = env!("CARGO_BIN_EXE_stoke");

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// A temp folder that is removed when the test ends, pass or fail.
struct Temp(PathBuf);

impl Temp {
    fn new(tag: &str) -> Temp {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .subsec_nanos();
        let dir = std::env::temp_dir().join(format!(
            "stoke-readers-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Temp(dir)
    }

    fn put(&self, rel: &str, text: &str) -> PathBuf {
        let path = self.0.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        path
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `stoke` with a home folder, data folder and every reader's folder inside `root`.
fn stoke(root: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(STOKE);
    cmd.args(args)
        .current_dir(root)
        .env("HOME", root.join("home"))
        .env("USERPROFILE", root.join("home"))
        .env("STOKE_DIR", root.join("data"))
        .env("STOKE_AUTO_SYNC", "0")
        .env("STOKE_VSCODE_DIR", root.join("vscode"))
        .env("PI_CODING_AGENT_DIR", root.join("pi"))
        .env("HERMES_HOME", root.join("hermes"))
        .env("FREEBUFF_CONFIG_DIR", root.join("freebuff"))
        .env("CODEX_HOME", root.join("codex"))
        .env_remove("PI_CODING_AGENT_SESSION_DIR");
    cmd
}

fn run_ok(root: &Path, args: &[&str]) -> (String, String) {
    let out = stoke(root, args).output().expect("stoke runs");
    assert!(
        out.status.success(),
        "stoke {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// The ledger's events as (tool, kind).
fn ledger(root: &Path) -> Vec<(String, String)> {
    let text = std::fs::read_to_string(root.join("data/ledger.jsonl")).unwrap_or_default();
    text.lines()
        .map(|l| {
            let v: serde_json::Value = serde_json::from_str(l).unwrap();
            (
                v["event"]["tool"].as_str().unwrap().to_string(),
                v["event"]["kind"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

fn count(events: &[(String, String)], tool: &str, kind: &str) -> usize {
    events
        .iter()
        .filter(|(t, k)| t == tool && k == kind)
        .count()
}

#[test]
fn every_new_reader_finds_its_files_and_reads_them_once() {
    let tmp = Temp::new("import");
    let root = &tmp.0;
    let t = now() - 600;
    let secret = "xylophone"; // in every prompt: must never reach the log

    // Cline, Roo Code and Kilo Code, plus an empty task and a broken one.
    for (i, id) in [
        "saoudrizwan.claude-dev",
        "rooveterinaryinc.roo-cline",
        "kilocode.kilo-code",
    ]
    .iter()
    .enumerate()
    {
        let dir = format!("vscode/User/globalStorage/{id}/tasks");
        tmp.put(
            &format!("{dir}/t1/ui_messages.json"),
            &format!(
                r##"[{{"ts":{},"type":"say","say":"text","text":"add {secret} support to the player"}},
                {{"ts":{},"type":"say","say":"api_req_started","text":"{{\"request\":\"# Current Working Directory (/w/game{i}) Files\"}}"}},
                {{"ts":{},"type":"say","say":"completion_result","text":"Done"}}]"##,
                (t + i as i64) * 1000,
                (t + 1) * 1000,
                (t + 60) * 1000,
            ),
        );
        tmp.put(&format!("{dir}/t2/ui_messages.json"), "");
        tmp.put(&format!("{dir}/t3/ui_messages.json"), r#"[{"ts":1"#);
        std::fs::create_dir_all(root.join(&dir).join("t4")).unwrap();
    }

    // Pi, with an empty file, a junk file and a link that loops back.
    let line = |role: &str, text: &str, at: i64, stop: &str| {
        format!(
            r#"{{"type":"message","message":{{"role":"{role}","content":"{text}","stopReason":"{stop}","timestamp":{}}}}}"#,
            at * 1000
        )
    };
    tmp.put(
        "pi/sessions/--w-game--/s1.jsonl",
        &format!(
            "{}\n{}\n{}\n",
            r#"{"type":"session","version":3,"id":"s1","cwd":"/w/game"}"#,
            line("user", &format!("add {secret} support"), t, ""),
            line("assistant", "done", t + 60, "stop"),
        ),
    );
    tmp.put("pi/sessions/--w-game--/empty.jsonl", "");
    tmp.put(
        "pi/sessions/--w-game--/junk.jsonl",
        "\u{0}\u{1}not json\n\n{\n",
    );
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.join("pi/sessions"), root.join("pi/sessions/loop")).unwrap();

    // Hermes: the main store, a profile's, and a profile whose file is not a database.
    for rel in ["hermes/state.db", "hermes/profiles/work/state.db"] {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let c = Connection::open(&path).unwrap();
        c.execute_batch(
            "CREATE TABLE sessions (id TEXT PRIMARY KEY, source TEXT, created_source TEXT, cwd TEXT,
                model_config TEXT, parent_session_id TEXT);
             CREATE TABLE messages (id INTEGER PRIMARY KEY, session_id TEXT, role TEXT, content TEXT,
                tool_calls TEXT, timestamp REAL, display_kind TEXT, _compressed_summary INTEGER,
                message_uid TEXT);
             INSERT INTO sessions (id, source, cwd, model_config) VALUES ('s1', 'cli', '/w/game', '{}');",
        )
        .unwrap();
        for (role, text, at) in [
            ("user", format!("add {secret} support"), t),
            ("assistant", "done".to_string(), t + 60),
        ] {
            c.execute(
                "INSERT INTO messages (session_id, role, content, timestamp) VALUES ('s1', ?1, ?2, ?3)",
                rusqlite::params![role, text, at as f64],
            )
            .unwrap();
        }
    }
    tmp.put("hermes/profiles/bad/state.db", "this is not a database");

    // Freebuff: one chat, and one with no folder yet.
    tmp.put(
        "freebuff/projects/game/chats/c1/chat-messages.json",
        &format!(
            r#"[{{"id":"user-{}","variant":"user","content":"add {secret} support"}},
            {{"id":"ai-{}-abc123","variant":"ai","isComplete":true,"blocks":[]}}]"#,
            t * 1000,
            (t + 30) * 1000
        ),
    );
    tmp.put(
        "freebuff/projects/game/chats/c1/run-state.json",
        r#"{"sessionState":{"fileContext":{"projectRoot":"/w/game"}}}"#,
    );
    tmp.put("freebuff/projects/game/chats/c2/chat-messages.json", "[]");

    let (out, err) = run_ok(root, &["import"]);
    assert!(
        out.contains("Read 6 new events from Cline, Roo Code and Kilo Code."),
        "{out}{err}"
    );
    assert!(out.contains("Read 2 new events from Pi."), "{out}{err}");
    assert!(
        out.contains("Read 4 new events from Hermes Agent."),
        "{out}{err}"
    );
    assert!(
        out.contains("Read 2 new events from Freebuff."),
        "{out}{err}"
    );

    let events = ledger(root);
    for (tool, n) in [
        ("cline", 1),
        ("roo-code", 1),
        ("kilo-code", 1),
        ("pi", 1),
        ("hermes", 2),
        ("freebuff", 1),
    ] {
        assert_eq!(count(&events, tool, "prompt"), n, "{tool}: {events:?}");
        assert_eq!(count(&events, tool, "agent_stop"), n, "{tool}: {events:?}");
    }
    let log = std::fs::read_to_string(root.join("data/ledger.jsonl")).unwrap();
    assert!(!log.contains(secret), "prompt text reached the ledger");

    // A second import, and one after a file grew, add nothing that was read before.
    let (out, _) = run_ok(root, &["import"]);
    assert!(
        out.contains("Read 0 new events from Cline, Roo Code and Kilo Code."),
        "{out}"
    );
    for tool in ["Pi", "Hermes Agent", "Freebuff"] {
        assert!(
            out.contains(&format!("Read 0 new events from {tool}.")),
            "{out}"
        );
    }
    assert_eq!(ledger(root).len(), events.len());
    run_ok(root, &["verify"]);
}

#[test]
fn importing_with_nothing_installed_is_quiet_and_succeeds() {
    let tmp = Temp::new("none");
    let (out, err) = run_ok(&tmp.0, &["import"]);
    assert!(
        out.contains("No Cline, Roo Code or Kilo Code tasks found."),
        "{out}"
    );
    assert!(err.is_empty(), "{err}");
    assert!(ledger(&tmp.0).is_empty());
}

// ------------------------------------------------------------------ hooks

fn hook(root: &Path, tool: &str, stdin: &[u8]) -> (std::process::ExitStatus, String, String) {
    let mut child = stoke(root, &["hook", tool])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("stoke runs");
    let mut pipe = child.stdin.take().unwrap();
    let data = stdin.to_vec();
    // Feed stdin from another thread so a big payload can't deadlock on a full pipe.
    let feeder = std::thread::spawn(move || {
        let _ = pipe.write_all(&data);
    });
    let out = child.wait_with_output().unwrap();
    feeder.join().unwrap();
    (
        out.status,
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// What each tool must read on stdout: Qwen Code and Antigravity parse it as
/// JSON, Antigravity's `Stop` needs a decision, and Amp's plugin wants nothing.
fn check_reply(tool: &str, stdout: &str, what: &str) {
    match tool {
        "amp" => assert_eq!(stdout, "", "{what}"),
        "qwen" => assert_eq!(stdout.trim(), "{}", "{what}"),
        _ => {
            let v: serde_json::Value = serde_json::from_str(stdout.trim())
                .unwrap_or_else(|e| panic!("{what}: stdout is not JSON ({e}): {stdout:?}"));
            assert!(v.is_object(), "{what}: {stdout}");
        }
    }
}

#[test]
fn hooks_always_exit_zero_and_answer_whatever_arrives() {
    let tmp = Temp::new("hooks");
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/readers/hooks");
    let mut run = 0;
    for tool in ["qwen", "antigravity", "amp"] {
        let mut files: Vec<_> = std::fs::read_dir(dir.join(tool))
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        files.sort();
        assert!(files.len() > 10, "{tool}: fixtures missing");
        for f in files {
            let what = format!("{tool}/{}", f.file_name().unwrap().to_string_lossy());
            let (status, stdout, _) = hook(&tmp.0, tool, &std::fs::read(&f).unwrap());
            assert!(status.success(), "{what}");
            check_reply(tool, &stdout, &what);
            run += 1;
        }
    }
    assert!(run > 50);
    // Input that is not text at all, and no input at all.
    for tool in ["qwen", "antigravity", "amp"] {
        for (what, bytes) in [
            ("empty", &b""[..]),
            ("binary", &[0u8, 159, 146, 150, 255, 254][..]),
        ] {
            let (status, stdout, _) = hook(&tmp.0, tool, bytes);
            assert!(status.success(), "{tool} {what}");
            check_reply(tool, &stdout, &format!("{tool} {what}"));
        }
    }
}

#[test]
fn hooks_log_the_event_even_when_the_payload_has_stray_bytes() {
    let tmp = Temp::new("hooks-bytes");
    // A folder name with bytes that are not UTF-8, in a Stop that must still be answered.
    let stop = b"{\"hookEventName\":\"Stop\",\"cwd\":\"/w/ga\xffme\"}";
    let (status, stdout, stderr) = hook(&tmp.0, "antigravity", stop);
    assert!(status.success());
    assert_eq!(stdout.trim(), r#"{"decision":"stop"}"#, "{stderr}");
    assert_eq!(count(&ledger(&tmp.0), "antigravity", "agent_stop"), 1);
}

#[test]
fn hooks_a_big_prompt_goes_through_a_pipe() {
    let tmp = Temp::new("hooks-big");
    let payload = format!(
        r#"{{"hook_event_name":"UserPromptSubmit","cwd":"/w/game","prompt":"{}"}}"#,
        "lorem ipsum dolor ".repeat(200_000) // 3.6 MB
    );
    let (status, stdout, stderr) = hook(&tmp.0, "qwen", payload.as_bytes());
    assert!(status.success(), "{stderr}");
    assert_eq!(stdout.trim(), "{}");
    let log = std::fs::read_to_string(tmp.0.join("data/ledger.jsonl")).unwrap();
    assert_eq!(log.lines().count(), 1);
    assert!(log.contains(r#""words":600000"#), "{log}");
    assert!(!log.contains("lorem"));
}
