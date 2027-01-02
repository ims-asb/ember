// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Runs Ember's opencode and Kilo plugin in Node, with the events both tools
//! really send, and checks what it reports. Skipped where Node isn't installed.

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::process::Command;

const SCRIPT: &str = r#"
const { EmberPlugin } = await import(process.argv[2])
const later = (ms) => new Promise((done) => setTimeout(done, ms))
const client = { session: { get: async ({ path }) =>
  ({ data: path.id === "old-child" ? { parentID: "me" } : {} }) } }
const p = await EmberPlugin({ directory: "/w/game", client })
const say = async (id, ...parts) => {
  await p["chat.message"]({ sessionID: id }, { parts })
  await later(150)
}
const on = async (type, properties) => {
  await p.event({ event: { type, properties } })
  await later(150)
}
const typed = (text) => ({ type: "text", text })
await on("session.created", { info: { id: "me" } })
await say("me", typed("one"))
await on("session.created", { info: { id: "child", parentID: "me" } })
await say("child", typed("from the agent"))
await on("session.idle", { sessionID: "child" })
await say("old-child", typed("from the agent"))
await on("question.asked", { sessionID: "me" })
await later(2100)
await on("question.replied", { sessionID: "me", answers: [["Red"], ["Blue"]] })
await on("question.asked", { sessionID: "me" })
await on("question.replied", { sessionID: "me", answers: [["Red"]] })
await on("permission.asked", { sessionID: "me", id: "p1" })
await on("permission.asked", { sessionID: "me", id: "p2" })
await later(1000)
await on("permission.replied", { sessionID: "me", requestID: "p1", reply: "once" })
await later(1000)
await on("permission.replied", { sessionID: "me", requestID: "p2", reply: "once" })
await on("session.status", { sessionID: "me", status: { type: "idle" } })
await on("session.idle", { sessionID: "me" })
await say("me", { type: "text", text: "task finished", synthetic: true })
await say("me", { type: "file" })
// Kilo Code stops for a moment, then goes on with a prompt that was typed ahead.
await say("me", typed("two"))
await on("session.idle", { sessionID: "me" })
await on("session.status", { sessionID: "me", status: { type: "busy" } })
await later(1100)
await p["tool.execute.after"]({ sessionID: "me" })
await later(150)
await on("session.idle", { sessionID: "me" })
await later(1100)
// A new prompt later on is only that.
await on("session.status", { sessionID: "me", status: { type: "busy" } })
await later(1100)
"#;

#[test]
fn only_what_you_typed_or_answered_is_reported_as_yours() {
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("skipped: node is not installed");
        return;
    }
    let dir = std::env::temp_dir().join(format!("ember-plugin-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let log = dir.join("log");
    let exe = dir.join("ember");
    let script = format!("#!/bin/sh\n{{ cat; echo; }} >> '{}'\n", log.display());
    std::fs::write(&exe, script).unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    let plugin = dir.join("ember.mjs");
    let text = ember::setup::opencode_plugin(None, exe.to_str().unwrap()).unwrap();
    std::fs::write(&plugin, text).unwrap();
    let run = dir.join("run.mjs");
    std::fs::write(&run, SCRIPT).unwrap();

    let out = Command::new("node")
        .arg(&run)
        .arg(&plugin)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let mut waits = Vec::new();
    let seen: Vec<(String, String)> = std::fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(|l| {
            let v: serde_json::Value = serde_json::from_str(l).unwrap();
            waits.extend(v["waited"].as_i64());
            let get = |k: &str| v[k].as_str().unwrap_or("").to_string();
            (get("event"), get("prompt"))
        })
        .collect();
    let want = [
        ("prompt", "one"),
        ("tool", ""),
        ("tool", ""),
        ("stop", ""),
        ("answer", "Red\nBlue"),
        ("stop", ""),
        ("tool", ""),
        ("stop", ""),
        ("tool", ""),
        ("prompt", ""),
        ("prompt", "two"),
        ("stop", ""),
        ("tool", ""),
        ("tool", ""),
        ("stop", ""),
    ]
    .map(|(a, b)| (a.to_string(), b.to_string()));
    assert_eq!(seen, want);
    // Two commands waited for a yes at once: one wait, until the last answer.
    assert_eq!(waits.len(), 1);
    assert!((2..=6).contains(&waits[0]), "{waits:?}");
    std::fs::remove_dir_all(dir).unwrap();
}
