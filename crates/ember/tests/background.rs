// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! A hook that starts a background process must still end at once, also for an AI
//! tool that reads the hook's output until nobody can write to it any more. On
//! Windows the background process used to keep that output open for half an hour.
//!
//! Where Ember can't see the keyboard (Linux with no screen) nothing starts, and
//! this only checks the hook.

use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const HOOK: &str = r#"{"hook_event_name":"UserPromptSubmit","session_id":"s","cwd":"CWD","prompt":"add a jump button to the menu"}"#;

#[test]
fn a_hook_ends_while_what_it_started_runs_on() {
    let dir = std::env::temp_dir().join(format!("ember-background-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let ember = |args: &[&str]| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ember"));
        cmd.args(args).env("EMBER_DIR", &dir).current_dir(&dir);
        cmd
    };
    assert!(ember(&["auto", "on", "activity"])
        .output()
        .unwrap()
        .status
        .success());

    let (done, ended) = mpsc::channel();
    let mut hook = ember(&["hook", "claude-code"]);
    let input = HOOK.replace("CWD", &dir.to_string_lossy().replace('\\', "/"));
    std::thread::spawn(move || {
        let mut child = hook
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
        // Reads both pipes to their end.
        let _ = done.send(child.wait_with_output().unwrap());
    });
    let out = ended.recv_timeout(Duration::from_secs(30));

    // Stop what it started before anything here can fail.
    assert!(ember(&["auto", "off", "activity"])
        .output()
        .unwrap()
        .status
        .success());
    let lock = dir.join("activity-watch.lock");
    let start = Instant::now();
    while lock.exists() && start.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(200));
    }
    assert!(!lock.exists(), "the background process did not stop");
    let out = out.expect("the hook's output stayed open");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = std::fs::remove_dir_all(&dir);
}
