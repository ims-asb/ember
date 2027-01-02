// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! The real `ember` binary with lines and folders a person can well give it:
//! flags before the words, days that don't exist, huge numbers, and a git
//! worktree or submodule to work in.

use std::path::{Path, PathBuf};
use std::process::Command;

use ember_core::{Event, EventKind};

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ember-odd-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn ember(home: &Path, cwd: &Path, args: &[&str]) -> (Option<i32>, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_ember"))
        .args(args)
        .current_dir(cwd)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("EMBER_DIR", home.join("data"))
        .env("EMBER_AUTO_SYNC", "0")
        .output()
        .unwrap();
    let text = [out.stdout, out.stderr].concat();
    (
        out.status.code(),
        String::from_utf8_lossy(&text).into_owned(),
    )
}

#[test]
fn flags_may_come_first() {
    let home = temp("order");
    let (code, out) = ember(&home, &home, &["setup", "--write", "gemini"]);
    assert_eq!(code, Some(0), "{out}");
    assert!(home.join(".gemini/settings.json").exists(), "{out}");
    let (code, out) = ember(&home, &home, &["goal", "--weekly", "set", "5"]);
    assert_eq!(code, Some(0), "{out}");
    let (_, out) = ember(&home, &home, &["goal"]);
    assert!(out.contains("weekly") && out.contains("5h"), "{out}");
    std::fs::remove_dir_all(&home).unwrap();
}

#[test]
fn a_huge_number_of_days_is_everything() {
    let home = temp("days");
    let max = i64::MAX.to_string();
    let game = home.join("game");
    std::fs::create_dir_all(&game).unwrap();
    let mut hook = Command::new(env!("CARGO_BIN_EXE_ember"))
        .args(["hook", "claude-code"])
        .env("HOME", &home)
        .env("EMBER_DIR", home.join("data"))
        .env("EMBER_AUTO_SYNC", "0")
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let prompt = serde_json::json!({
        "hook_event_name": "UserPromptSubmit", "session_id": "s", "cwd": game, "prompt": "hi",
    });
    serde_json::to_writer(hook.stdin.take().unwrap(), &prompt).unwrap();
    assert!(hook.wait().unwrap().success());
    for command in ["report", "export"] {
        let (code, out) = ember(&home, &home, &[command, "--days", &max]);
        assert_eq!(code, Some(0), "{out}");
        assert!(out.contains("game"), "{command}: {out}");
        let (code, out) = ember(&home, &home, &[command, "--days", "-5"]);
        assert_eq!(code, Some(1), "{out}");
        assert!(out.contains("--days needs a positive number"), "{out}");
    }
    std::fs::remove_dir_all(&home).unwrap();
}

#[test]
fn a_day_that_does_not_exist_is_an_error() {
    let home = temp("date");
    for command in ["explain", "recap"] {
        let (code, out) = ember(&home, &home, &[command, "--date", "2026-02-30"]);
        assert_eq!(code, Some(1), "{command}: {out}");
        assert!(out.contains("--date needs YYYY-MM-DD"), "{command}: {out}");
        let (code, out) = ember(&home, &home, &[command, "--date", "2028-02-29"]);
        assert_eq!(code, Some(0), "{command}: {out}");
    }
    std::fs::remove_dir_all(&home).unwrap();
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=T", "-c", "user.email=t@example.com"])
        .args(["-c", "protocol.file.allow=always"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

fn repo(dir: &Path, first: &str) {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q"]);
    git(dir, &["commit", "-q", "--allow-empty", "-m", first]);
}

#[test]
fn receipts_and_devlogs_have_the_commits_of_a_worktree_or_submodule() {
    let home = temp("worktree");
    let game = home.join("game");
    repo(&game, "start the game");
    let tree = home.join("fix-jump");
    let path = tree.to_str().unwrap();
    git(&game, &["worktree", "add", "-q", path]);
    git(
        &tree,
        &["commit", "-q", "--allow-empty", "-m", "fix the jump"],
    );
    let engine = home.join("engine");
    repo(&engine, "engine work");
    let url = engine.to_str().unwrap();
    git(&game, &["submodule", "add", "-q", url, "engine"]);
    std::fs::create_dir_all(tree.join("src")).unwrap();

    // The only test here that writes the log from this process.
    std::env::set_var("EMBER_DIR", home.join("data"));
    let t0 = ember::store::now() - 600;
    for (i, project) in ["game", "game", "game", "engine", "engine", "engine"]
        .iter()
        .enumerate()
    {
        ember::store::append(Event {
            ts: t0 + i as i64 * 60,
            project: project.to_string(),
            tool: "cli".into(),
            kind: EventKind::HumanEdit,
            diff: None,
            session: None,
        })
        .unwrap();
    }

    for (cwd, its, not_its) in [
        (tree.join("src"), "fix the jump", "engine work"),
        (game.join("engine"), "engine work", "start the game"),
    ] {
        for args in [&["receipt"][..], &["journal", "--print"]] {
            let (code, out) = ember(&home, &cwd, args);
            assert_eq!(code, Some(0), "{args:?} in {}: {out}", cwd.display());
            assert!(out.contains(its), "{args:?} in {}: {out}", cwd.display());
            assert!(
                !out.contains(not_its),
                "{args:?} in {}: {out}",
                cwd.display()
            );
        }
    }
    std::fs::remove_dir_all(&home).unwrap();
}
