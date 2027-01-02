// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! What `ember tries` notes, in real shells and on a receipt. None of it is time.
#![cfg(unix)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

struct Rig(PathBuf);

impl Rig {
    fn new(name: &str) -> Rig {
        let dir = std::env::temp_dir().join(format!("ember-try-{name}-{}", std::process::id()));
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
            .env("CODEX_HOME", self.0.join("codex"))
            .env("SHELL", "/bin/zsh")
            .env_remove("ZDOTDIR")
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

    fn note(&self, what: &str, secs: &str, code: &str) {
        self.ember(&["tries-note", what, "--secs", secs, "--code", code]);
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
fn a_receipt_has_the_counts_only_when_asked_and_the_time_stays() {
    let r = Rig::new("receipt");
    r.prompt();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    r.prompt();
    let log = r.log();
    let before = r.receipt(&[]);
    assert!(!r.run(&["receipt", "--tries"], "").status.success());

    // 4 failures, and it worked 38 minutes after the first one began.
    for (secs, code) in [
        ("2280", "1"),
        ("1500", "2"),
        ("900", "101"),
        ("200", "1"),
        ("0", "0"),
    ] {
        r.note("test", secs, code);
    }
    r.note("run", "9", "130");
    r.note("test", "9", "130"); // Stopped with Ctrl+C: left out.
    r.note("run", "9", "127"); // Not found: left out.
    let said = r.ember(&["tries"]);
    assert!(
        said.contains("game: tests failed 4 times over 38 min, then worked"),
        "{said}"
    );
    assert!(said.contains("6 runs noted"), "{said}");

    let without = r.receipt(&[]);
    let with = r.receipt(&["--tries"]);
    assert!(without.get("tries").is_none());
    assert_eq!(
        with["tries"],
        serde_json::json!({ "runs": 6, "failed": 4, "fixed": 1,
            "longest": { "what": "tests", "failed": 4, "mins": 38, "worked": true } })
    );
    for v in [&with, &without] {
        assert_eq!(v["claimed_secs"], before["claimed_secs"]);
        assert_eq!(v["entries"], before["entries"]);
    }
    assert!(before["claimed_secs"].as_i64().unwrap() > 0);
    assert_eq!(r.log(), log, "nothing was added to the log");
}

#[test]
fn nothing_is_noted_while_paused_or_in_an_excluded_folder() {
    let r = Rig::new("paused");
    for (stop, go) in [("pause", "resume"), ("exclude", "include")] {
        r.ember(&[stop]);
        r.note("test", "1", "1");
        r.ember(&[go]);
    }
    assert!(!r.0.join("ember/tries.jsonl").exists());
    r.note("test", "1", "1");
    let text = std::fs::read_to_string(r.0.join("ember/tries.jsonl")).unwrap();
    let mut v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert!(v["ts"].take().is_i64());
    assert_eq!(
        v,
        serde_json::json!({ "ts": null, "project": "game", "what": "test", "secs": 1, "ok": false })
    );
}

#[test]
fn setup_adds_one_line_and_every_way_of_removing_takes_it_out() {
    let r = Rig::new("setup");
    let rc = r.0.join(".zshrc");
    let yours = "export TOKEN=abc\n";
    std::fs::write(&rc, yours).unwrap();
    r.ember(&["setup", "terminal"]);
    assert_eq!(std::fs::read_to_string(&rc).unwrap(), yours, "only shown");
    for target in ["terminal", "all"] {
        r.ember(&["setup", "terminal", "--write"]);
        r.ember(&["setup", "terminal", "--write"]);
        let new = std::fs::read_to_string(&rc).unwrap();
        assert_eq!(new.lines().count(), 2, "{new}");
        assert!(r.0.join("ember/terminal.sh").exists());
        r.ember(&["setup", target, "--remove"]);
        assert_eq!(std::fs::read_to_string(&rc).unwrap(), new, "only shown");
        r.ember(&["setup", target, "--remove", "--write"]);
        assert_eq!(std::fs::read_to_string(&rc).unwrap(), yours);
        assert!(!r.0.join("ember/terminal.sh").exists());
    }
    // No second copy of a file that often holds keys.
    let copies = std::fs::read_dir(&r.0).unwrap().flatten();
    assert!(!copies
        .into_iter()
        .any(|f| f.file_name().to_string_lossy().contains("backup")));
}

/// The hook in real terminals, for each shell this computer has.
#[test]
fn the_hook_works_in_real_shells() {
    let has = |p: &str| Path::new(p).exists();
    let mut shells: Vec<&str> = Vec::new();
    for places in [["/bin/bash", "/usr/bin/bash"], ["/bin/zsh", "/usr/bin/zsh"]] {
        shells.extend(places.into_iter().find(|p| has(p)));
    }
    let out = match Command::new("python3")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/tries_shell.py"))
        .arg(env!("CARGO_BIN_EXE_ember"))
        .args(&shells)
        .output()
    {
        Ok(out) => out,
        // Nothing to type into the shells with.
        Err(_) => return,
    };
    let said = String::from_utf8_lossy(&out.stdout);
    println!("{said}");
    assert!(
        out.status.success(),
        "{said}{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
