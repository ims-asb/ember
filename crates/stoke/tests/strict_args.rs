// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Stoke contributors. See LICENSE.

//! The real `stoke` binary: a mistyped flag or a stray word is an error with
//! exit code 2, and nothing runs.

use std::process::Command;

const STOKE: &str = env!("CARGO_BIN_EXE_stoke");

/// Each command with its required words, so only the flag is wrong.
const COMMANDS: &[&[&str]] = &[
    &["hook", "claude-code"],
    &["event", "commit"],
    &["report"],
    &["verify"],
    &["journal"],
    &["export"],
    &["login"],
    &["sync"],
    &["link"],
    &["setup", "claude-code"],
    &["import"],
    &["private", "on"],
    &["goal"],
    &["receipt"],
];

fn run(args: &[&str]) -> (Option<i32>, String) {
    let dir = std::env::temp_dir().join(format!("stoke-strict-{}", std::process::id()));
    let out = Command::new(STOKE)
        .args(args)
        .env("STOKE_DIR", &dir)
        .env("STOKE_AUTO_SYNC", "0")
        .output()
        .unwrap();
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn every_command_exits_2_on_an_unknown_flag() {
    for cmd in COMMANDS {
        let mut args = cmd.to_vec();
        args.push("--projct");
        let (code, stderr) = run(&args);
        assert_eq!(code, Some(2), "{args:?}: {stderr}");
        assert!(
            stderr.contains("unknown flag `--projct`"),
            "{args:?}: {stderr}"
        );
        assert!(stderr.contains("valid flags:"), "{args:?}: {stderr}");
    }
}

#[test]
fn every_command_exits_2_on_a_stray_word() {
    for cmd in COMMANDS {
        let mut args = cmd.to_vec();
        args.push("stray-word");
        if cmd[0] == "goal" {
            // `goal` has two positional slots (`set 2`), so the stray one is the third.
            args.extend(["1", "another-word"]);
        }
        if cmd[0] == "link" {
            // `link` takes one optional address, so it needs two words.
            args.push("another-word");
        }
        let (code, stderr) = run(&args);
        assert_eq!(code, Some(2), "{args:?}: {stderr}");
        assert!(
            stderr.contains("unexpected argument") || stderr.contains("usage"),
            "{args:?}: {stderr}"
        );
    }
}

#[test]
fn a_known_flag_still_gets_past_the_check() {
    // `verify` on an empty folder succeeds, and `--yes` is accepted on receipt
    // (it then fails for another reason: no tracked time).
    let (code, _) = run(&["verify"]);
    assert_eq!(code, Some(0));
    let (code, stderr) = run(&["receipt", "--yes"]);
    assert_ne!(code, Some(2), "{stderr}");
}
