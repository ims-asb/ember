// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember native-host` through the real binary, as a browser talks to it.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

fn ember(dir: &Path, args: &[&str], stdin: &[u8]) -> Vec<u8> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_ember"))
        .args(args)
        .env("EMBER_DIR", dir)
        .env("EMBER_AUTO_SYNC", "0")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(stdin).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{args:?}");
    out.stdout
}

fn ping(dir: &Path, project: &str) -> serde_json::Value {
    let msg = serde_json::json!({"type": "ping", "project": project}).to_string();
    let mut frame = (msg.len() as u32).to_le_bytes().to_vec();
    frame.extend_from_slice(msg.as_bytes());
    let out = ember(dir, &["native-host"], &frame);
    serde_json::from_slice(&out[4..]).unwrap()
}

#[test]
fn the_browser_hears_when_nothing_is_counted() {
    let root = std::env::temp_dir().join(format!("ember-browser-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (dir, secret) = (root.join("data"), root.join("secret"));
    std::fs::create_dir_all(&secret).unwrap();
    let lines =
        || std::fs::read_to_string(dir.join("ledger.jsonl")).map_or(0, |t| t.lines().count());

    ember(&dir, &["pause"], b"");
    let said = ping(&dir, "game");
    assert_eq!(
        (&said["logged"], &said["off"]),
        (&false.into(), &true.into())
    );
    ember(&dir, &["resume"], b"");

    ember(&dir, &["exclude", secret.to_str().unwrap()], b"");
    let said = ping(&dir, "secret");
    assert_eq!(
        (&said["logged"], &said["off"]),
        (&false.into(), &true.into())
    );
    assert_eq!(lines(), 0);

    let said = ping(&dir, "game");
    assert_eq!(
        (&said["logged"], &said["off"]),
        (&true.into(), &serde_json::Value::Null)
    );
    assert_eq!(lines(), 1);
    let _ = std::fs::remove_dir_all(&root);
}
