// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember read-check` keeps two numbers a commit, away from the log, and a
//! receipt has them only when asked. None of it is time.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

struct Rig(PathBuf);

impl Rig {
    fn new(name: &str) -> Rig {
        let dir = std::env::temp_dir().join(format!("ember-read-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("game/.git")).unwrap();
        Rig(dir.canonicalize().unwrap())
    }

    fn run(&self, args: &[&str], stdin: &str) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_ember"))
            .args(args)
            .current_dir(self.0.join("game"))
            .env("EMBER_DIR", self.0.join("ember"))
            .env("HOME", &self.0)
            .env("USERPROFILE", &self.0)
            .env("CODEX_HOME", self.0.join("codex"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(stdin.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    }

    fn ember(&self, args: &[&str]) -> String {
        let out = self.run(args, "");
        assert!(out.status.success(), "{args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    fn refused(&self, args: &[&str]) -> String {
        let out = self.run(args, "");
        assert!(!out.status.success(), "{args:?}: {out:?}");
        String::from_utf8(out.stderr).unwrap()
    }

    /// What Claude Code's hook does when you send a prompt.
    fn prompt(&self) {
        let p = serde_json::json!({ "hook_event_name": "UserPromptSubmit", "session_id": "s1",
            "cwd": self.0.join("game"), "prompt": "add a login page please" });
        let out = self.run(&["hook", "claude-code"], &p.to_string());
        assert!(out.status.success(), "{out:?}");
    }

    fn log(&self) -> Vec<u8> {
        std::fs::read(self.0.join("ember/ledger.jsonl")).unwrap_or_default()
    }

    fn receipt(&self, extra: &[&str]) -> serde_json::Value {
        let file = self.0.join("receipt.json");
        let mut args = vec!["receipt", "--out", file.to_str().unwrap()];
        args.extend(extra);
        self.ember(&args);
        serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn it_is_on_only_where_an_ai_was_used_and_ember_may_look() {
    let r = Rig::new("check");
    assert_eq!(r.ember(&["read-check", "--check"]).trim(), "off");
    r.prompt();
    assert_eq!(r.ember(&["read-check", "--check"]).trim(), "on");

    let report = ["read-check", "--lines", "5", "--seen", "2"];
    for (stop, go) in [("pause", "resume"), ("exclude", "include")] {
        r.ember(&[stop]);
        assert_eq!(r.ember(&["read-check", "--check"]).trim(), "off", "{stop}");
        r.refused(&report);
        r.ember(&[go]);
    }
    assert!(!r.0.join("ember/read-check.json").exists());
    r.ember(&report);
    assert!(r.0.join("ember/read-check.json").exists());
}

#[test]
fn a_receipt_has_the_two_numbers_only_when_asked_and_the_time_stays() {
    let r = Rig::new("receipt");
    r.prompt();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    r.prompt();
    let log = r.log();
    let before = r.receipt(&[]);
    r.refused(&["receipt", "--read-check"]);

    r.ember(&["read-check", "--lines", "30", "--seen", "10"]);
    r.ember(&["read-check", "--lines", "10", "--seen", "2"]);
    for bad in [["3", "4"], ["0", "0"], ["-1", "0"], ["many", "0"]] {
        r.refused(&["read-check", "--lines", bad[0], "--seen", bad[1]]);
    }
    let table = r.ember(&["read-check"]);
    let row = table.lines().find(|l| l.starts_with("game")).unwrap();
    let cells: Vec<&str> = row.split_whitespace().collect();
    assert_eq!(cells, ["game", "40", "12"]);

    let without = r.receipt(&[]);
    let with = r.receipt(&["--read-check"]);
    assert!(without.get("read_check").is_none());
    assert_eq!(
        with["read_check"],
        serde_json::json!({ "lines": 40, "seen": 12 })
    );
    assert!(before["claimed_secs"].is_number());
    assert_eq!(with["claimed_secs"], before["claimed_secs"]);
    assert_eq!(without["claimed_secs"], before["claimed_secs"]);
    assert_eq!(r.log(), log, "nothing was added to the log");
}
