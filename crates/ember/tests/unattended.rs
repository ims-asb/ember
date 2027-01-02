// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! The real `ember` binary, asked by something that is an AI tool and by something
//! that isn't. On Linux only, where a copy of the shell can play the tool.
#![cfg(target_os = "linux")]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::json;

const EMBER: &str = env!("CARGO_BIN_EXE_ember");

struct Temp(PathBuf);

impl Temp {
    fn new(name: &str) -> Temp {
        let dir = std::env::temp_dir().join(format!("ember-{name}-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("game")).unwrap();
        Temp(dir)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run(dir: &Path, mut command: Command, input: &str) -> String {
    let mut child = command
        .current_dir(dir.join("game"))
        .env("EMBER_DIR", dir.join("ember"))
        .env("HOME", dir)
        .env("EMBER_AUTO_SYNC", "0")
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        // Anything run with it set counts as automation.
        .env_remove("CI")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Twelve prompts of one session, each asked with `hook`. Gives how many were marked,
/// and what `ember receipt` says.
fn twelve_prompts(dir: &Path, hook: impl Fn() -> Command) -> (usize, String) {
    let words = [
        "the crab walks sideways",
        "add a hat",
        "why does the tide stop at the third level?",
        "make the gulls steal the chips",
        "rename it",
        "the score is wrong after a restart, look at save.js",
        "sand should be slower",
        "ok and now the boat",
        "can the lighthouse blink twice and then wait",
        "no, the other door",
        "test it on a small screen too",
        "write the credits",
    ];
    for text in words {
        let prompt = json!({
            "hook_event_name": "UserPromptSubmit",
            "session_id": "s",
            "transcript_path": dir.join("s.jsonl"),
            "cwd": dir.join("game"),
            "prompt": text,
        });
        run(dir, hook(), &prompt.to_string());
        if text == words[0] {
            // A receipt needs some time on it.
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
    }
    let log = std::fs::read_to_string(dir.join("ember/ledger.jsonl")).unwrap();
    assert_eq!(log.matches(r#""kind":"prompt""#).count(), words.len());
    let mut receipt = Command::new(EMBER);
    receipt.args(["receipt", "--project", "game", "--out", "receipt.json"]);
    let marked = log.matches(r#""headless":true"#).count();
    (marked, run(dir, receipt, ""))
}

#[test]
fn prompts_from_an_ai_tool_are_not_marked() {
    let dir = Temp::new("with-tool");
    let tool = dir.0.join("claude");
    std::fs::copy("/bin/sh", &tool).unwrap();
    let (marked, receipt) = twelve_prompts(&dir.0, || {
        let mut tool = Command::new(&tool);
        // A second command, so the shell stays.
        tool.args(["-c", &format!("'{EMBER}' hook claude-code; exit $?")]);
        tool
    });
    assert_eq!(marked, 0);
    assert!(!receipt.contains("non-interactive"), "{receipt}");
}

#[test]
fn prompts_with_no_ai_tool_behind_them_are_held() {
    let dir = Temp::new("no-tool");
    let (marked, receipt) = twelve_prompts(&dir.0, || {
        let mut hook = Command::new(EMBER);
        hook.args(["hook", "claude-code"]);
        hook
    });
    // The first is given the chance that its session file is still to come.
    assert!(marked >= 11, "{marked}");
    assert!(
        receipt.contains("as non-interactive runs (like `claude -p`, no AI tool behind them"),
        "{receipt}"
    );
}
