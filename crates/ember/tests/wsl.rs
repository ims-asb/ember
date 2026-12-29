// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember wsl` with the real binary on both sides. A small script stands in for
//! `wsl.exe`: it runs the script it is given with the home folder of a distro,
//! and writes down every call, so a test can see that a distro was left alone.
//! `.github/workflows/wsl.yml` does the same with real Windows and real WSL.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

use ember_core::{Entry, Event, EventKind};
use serde_json::{json, Value};

const EMBER: &str = env!("CARGO_BIN_EXE_ember");

fn now() -> i64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    now.as_secs() as i64
}

/// `secs` back, or earlier if midnight UTC came in between (see remote.rs).
fn ago(secs: i64) -> i64 {
    let now = now();
    let midnight = now - now.rem_euclid(86_400);
    if now - secs < midnight {
        midnight - 1 - secs
    } else {
        now - secs
    }
}

struct World(PathBuf);

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl World {
    /// Windows, with the distros Ubuntu and Debian. Ember is in both.
    fn new(name: &str) -> World {
        // A name that breaks when it isn't quoted.
        let root = std::env::temp_dir().join(format!("ember wsl $x {name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for distro in ["Ubuntu", "Debian", "Ubuntu-ann"] {
            let bin = root.join(distro).join(".local/bin");
            std::fs::create_dir_all(&bin).unwrap();
            std::os::unix::fs::symlink(EMBER, bin.join("ember")).unwrap();
        }
        let w = World(root);
        std::fs::create_dir_all(w.dir("windows")).unwrap();
        // The watcher that `add` starts would read at moments of its own. This
        // process holds its place.
        let held = format!("{} {}", std::process::id(), now());
        std::fs::write(w.dir("windows").join("activity-watch.lock"), held).unwrap();
        w.script("bin/wslpath", "[ \"$1\" = -u ] && printf '%s\\n' \"$2\"\n");
        w.script(
            "wsl",
            r#"echo "$*" >>"$root/calls"
if [ "$1" = --list ]; then
  if [ "$2" != --running ]; then printf 'Ubuntu\r\nDebian\r\ndocker-desktop\r\n'
  elif [ -e "$root/running" ]; then cat "$root/running"
  else echo 'There are no running distributions.'; exit 1; fi
  exit
fi
[ "$1" = -d ] || exit 64
distro=$2 home=$2; shift 2
if [ "$1" = -u ]; then home=$distro-$2; shift 2; fi
[ "$*" = '--exec sh -s' ] || exit 64
[ -d "$root/$home" ] || { echo 'There is no distribution with the supplied name.'; exit 255; }
echo "$distro" >>"$root/running"
unset EMBER_DIR CODEX_HOME EMBER_WSL
export HOME="$root/$home" WSL_DISTRO_NAME="$distro" PATH="$root/bin:/usr/bin:/bin"
exec sh -s
"#,
        );
        w
    }

    fn script(&self, name: &str, text: &str) {
        let path = self.0.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let text = format!("#!/bin/sh\nroot='{}'\n{text}", self.0.display());
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn dir(&self, who: &str) -> PathBuf {
        self.0.join(who).join(".ember")
    }

    fn command(&self, who: &str, args: &[&str]) -> Command {
        let mut cmd = Command::new(EMBER);
        cmd.args(args)
            .current_dir(self.0.join(who))
            .env("HOME", self.0.join(who))
            .env_remove("EMBER_DIR")
            .env_remove("CODEX_HOME")
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("USERPROFILE")
            .env("EMBER_AUTO_SYNC", "0")
            .env("EMBER_UTC_OFFSET_MINUTES", "0");
        if who == "windows" {
            cmd.env("EMBER_WSL", self.0.join("wsl"));
        } else {
            cmd.env("WSL_DISTRO_NAME", who.split("-ann").next().unwrap());
        }
        cmd
    }

    fn ok(&self, who: &str, args: &[&str]) -> String {
        let out = self.command(who, args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", err(&out));
        String::from_utf8(out.stdout).unwrap()
    }

    fn fails(&self, who: &str, args: &[&str]) -> String {
        let out = self.command(who, args).output().unwrap();
        assert!(!out.status.success(), "{args:?} should fail");
        err(&out)
    }

    /// Log events the way hooks there would have, at given times.
    fn log(&self, who: &str, events: &[Event]) {
        let path = self.dir(who).join("ledger.jsonl");
        std::fs::create_dir_all(self.dir(who)).unwrap();
        let mut text = std::fs::read_to_string(&path).unwrap_or_default();
        let mut last = ember_core::ledger::verify(&text).unwrap().pop();
        for e in events {
            let entry = Entry::next(last.as_ref(), e.clone());
            text += &(serde_json::to_string(&entry).unwrap() + "\n");
            last = Some(entry);
        }
        std::fs::write(path, text).unwrap();
    }

    /// The same, then have the distro pass it on, as each of its hooks does.
    fn log_and_pass(&self, who: &str, events: &[Event]) {
        self.log(who, events);
        let id = read(&self.dir(who).join("wsl_link.json"))["id"].clone();
        let out = self.ok(who, &["wsl", "flush", "--id", id.as_str().unwrap()]);
        assert!(!out.contains("error"), "{out}");
    }

    fn entries(&self, who: &str) -> Vec<Entry> {
        let text = std::fs::read_to_string(self.dir(who).join("ledger.jsonl")).unwrap_or_default();
        ember_core::ledger::verify(&text).expect("the chain holds")
    }

    fn credited(&self, who: &str) -> i64 {
        let v: Value = serde_json::from_str(&self.ok(who, &["export"])).unwrap();
        let days = v["days"].as_array().unwrap().iter();
        days.map(|d| d["credited_secs"].as_i64().unwrap()).sum()
    }

    /// Whether the "Windows" side has its startup entry, which is in another
    /// place when these tests run on a Mac.
    fn starts_with_the_computer(&self) -> bool {
        let entry = if cfg!(target_os = "macos") {
            "Library/LaunchAgents/com.hackclub.ember.apps.plist"
        } else {
            ".config/autostart/ember-apps.desktop"
        };
        self.0.join("windows").join(entry).exists()
    }

    /// How often something ran inside a distro. Any of that starts it or keeps
    /// it awake.
    fn runs(&self) -> usize {
        let calls = std::fs::read_to_string(self.0.join("calls")).unwrap_or_default();
        calls.lines().filter(|l| l.starts_with("-d ")).count()
    }

    fn edit_link(&self, i: usize, f: impl Fn(&mut Value)) {
        let path = self.dir("windows").join("wsl.json");
        let mut v = read(&path);
        f(&mut v["links"][i]);
        std::fs::write(path, v.to_string()).unwrap();
    }

    /// The one file that Windows reads.
    fn spool(&self, i: usize) -> PathBuf {
        let v = read(&self.dir("windows").join("wsl.json"));
        let id = v["links"][i]["id"].as_str().unwrap().to_string();
        self.dir("windows").join("wsl").join(id).join("log.jsonl")
    }

    fn stop_all(&self) {
        let _ = std::fs::remove_file(self.0.join("running"));
    }

    /// A Codex session, which only leaves its own log.
    fn codex(&self, folder: &Path, t: i64, minutes: i64) {
        let at = |t: i64| {
            let day = ember_core::utc_date(t);
            let s = t.rem_euclid(86_400);
            format!(
                "{day}T{:02}:{:02}:{:02}.000Z",
                s / 3600,
                s / 60 % 60,
                s % 60
            )
        };
        let id = format!("00000000-0000-4000-8000-{t:012}");
        let mut lines = vec![json!({"timestamp": at(t), "type": "session_meta",
            "payload": {"id": id, "cwd": "/home/me/game", "source": "cli"}})];
        for m in 0..minutes {
            let t = t + m * 60 + (m * m) % 7;
            lines.push(json!({"timestamp": at(t), "type": "event_msg",
                "payload": {"type": "user_message", "message": format!("make level {m} harder")}}));
            lines.push(json!({"timestamp": at(t + 20), "type": "event_msg",
                "payload": {"type": "task_complete"}}));
        }
        let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
        std::fs::create_dir_all(folder).unwrap();
        std::fs::write(
            folder.join(format!("rollout-2026-01-01T00-00-00-{id}.jsonl")),
            text,
        )
        .unwrap();
    }
}

fn read(path: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn err(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn event(ts: i64, project: &str, kind: EventKind) -> Event {
    Event {
        ts,
        project: project.into(),
        tool: "claude-code".into(),
        kind,
        diff: None,
        session: None,
    }
}

/// An action every 50 to 70 seconds for ten minutes, from `t`.
fn ten_minutes(t: i64, project: &str) -> Vec<Event> {
    [0, 57, 121, 172, 241, 299, 352, 420, 481, 533, 600]
        .iter()
        .map(|s| event(t + s, project, EventKind::TestRun))
        .collect()
}

#[test]
fn the_same_minutes_on_both_sides_count_once_and_wsl_is_left_alone() {
    let w = World::new("overlap");
    let t = ago(6_000);
    // From before it was added: not counted, also not from Codex's own log.
    w.log("Ubuntu", &ten_minutes(t - 5_000, "old"));
    w.codex(&w.0.join("Ubuntu/.codex/sessions"), t - 3_000, 5);
    let out = w.ok("windows", &["wsl", "add", "ubuntu"]);
    assert!(out.contains("Added Ubuntu."), "{out}");
    assert_eq!(w.credited("windows"), 0);
    let runs = w.runs();
    assert_eq!(runs, 1);

    // Windows and WSL at once, then WSL alone.
    w.log("windows", &ten_minutes(t, "game"));
    w.log_and_pass("Ubuntu", &ten_minutes(t + 5, "game"));
    w.log_and_pass("Ubuntu", &ten_minutes(t + 1_500, "game"));
    let total = w.credited("windows");
    assert_eq!(total, 605 + 600, "one timeline, not 1800");
    assert_eq!(w.credited("windows"), total, "reading again adds nothing");
    w.ok("windows", &["verify"]);
    let logged = w.entries("windows");
    let from_wsl = |e: &&Entry| e.event.tool == "claude-code@wsl";
    assert_eq!(logged.iter().filter(from_wsl).count(), 22);

    // Ubuntu stopped. Nothing that reads starts it.
    w.stop_all();
    for args in [
        &["report"][..],
        &["status"],
        &["wsl"],
        &["doctor"],
        &["wsl", "read"],
    ] {
        w.command("windows", args).output().unwrap();
    }
    assert_eq!(w.runs(), runs, "nothing ran in a distro");
    let doctor = w.command("windows", &["doctor"]).output().unwrap();
    let doctor = String::from_utf8(doctor.stdout).unwrap();
    assert!(!doctor.contains("nothing is being logged"), "{doctor}");

    // A receipt says where it came from, not from which distro, and arriving
    // late is not "the clock went backwards".
    let text = w.ok("windows", &["receipt", "--project", "game"]);
    let receipt: ember_core::receipt::Receipt = serde_json::from_str(&text).unwrap();
    let review = ember_core::receipt::review(&receipt);
    assert!(review.chain_ok);
    assert_eq!(review.recomputed_secs, total);
    let held = |f: &String| f.contains("backwards") || f.contains("unknown");
    assert!(!review.flags.iter().any(held), "{:?}", review.flags);
    assert!(!text.contains("Ubuntu") && !text.contains("/home/me"));
}

#[test]
fn a_hook_in_wsl_passes_its_event_on_by_itself() {
    let w = World::new("hook");
    w.ok("windows", &["wsl", "add", "Ubuntu"]);
    let payload = json!({"hook_event_name": "UserPromptSubmit", "session_id": "s",
        "cwd": "/home/me/secret-client/game", "prompt": "make the frog jump higher"});
    let mut hook = w.command("Ubuntu", &["hook", "claude-code"]);
    let mut hook = hook.stdin(std::process::Stdio::piped()).spawn().unwrap();
    use std::io::Write;
    let mut stdin = hook.stdin.take().unwrap();
    stdin.write_all(payload.to_string().as_bytes()).unwrap();
    drop(stdin);
    assert!(hook.wait().unwrap().success());
    w.stop_all();

    let text = std::fs::read_to_string(w.spool(0)).unwrap();
    assert_eq!(text.lines().count(), 2, "{text}");
    for private in ["frog", "secret-client", "/home"] {
        assert!(!text.contains(private), "{text}");
    }
    // Held back for a moment, in case Windows reports the same prompt.
    w.ok("windows", &["report"]);
    assert_eq!(w.entries("windows").len(), 0);
    let out = w.ok("windows", &["wsl", "read"]);
    assert!(out.contains("Read 1 new events from Ubuntu"), "{out}");
    let e = &w.entries("windows")[0].event;
    assert_eq!(
        (e.tool.as_str(), e.project.as_str()),
        ("claude-code@wsl", "game")
    );
    assert_eq!(w.runs(), 1, "only `add`");
}

#[test]
fn a_running_distro_is_asked_only_when_that_cannot_keep_it_awake() {
    let w = World::new("ask");
    w.ok("windows", &["wsl", "add", "Ubuntu"]);
    let t = ago(3_000);
    w.codex(&w.0.join("Ubuntu/.codex/sessions"), t, 10);
    // It was used by us a moment ago.
    assert_eq!(w.credited("windows"), 0);
    assert_eq!(w.runs(), 1);
    // Two minutes later it still runs, so something else holds it.
    let earlier = |l: &mut Value| {
        l["asked"] = (now() - 130).into();
        l["checked"] = Value::Null;
    };
    w.edit_link(0, earlier);
    assert!(w.credited("windows") > 0);
    assert_eq!(w.entries("windows").len(), 20);
    assert_eq!(w.runs(), 2);
    let tools: Vec<String> = w
        .entries("windows")
        .into_iter()
        .map(|e| e.event.tool)
        .collect();
    assert!(tools.iter().all(|t| t == "codex@wsl"), "{tools:?}");
    w.ok("windows", &["report"]);
    assert_eq!(w.runs(), 2, "not again so soon");
    // Asking by hand counts as a use too, also when it brought nothing.
    w.edit_link(0, earlier);
    w.ok("windows", &["wsl", "read"]);
    assert_eq!(w.runs(), 3);
    w.edit_link(0, |l| l["checked"] = Value::Null);
    w.ok("windows", &["report"]);
    assert_eq!(w.runs(), 3, "not again so soon");
    // Stopped: it isn't asked, however long ago it was.
    w.stop_all();
    w.edit_link(0, earlier);
    w.ok("windows", &["report"]);
    assert_eq!(w.runs(), 3);
}

#[test]
fn several_distros_and_users_are_kept_apart() {
    let w = World::new("several");
    let e = w.fails("windows", &["wsl", "add"]);
    assert!(e.contains("Ubuntu, Debian") && !e.contains("docker"), "{e}");
    w.ok("windows", &["wsl", "add", "Ubuntu"]);
    w.ok("windows", &["wsl", "add", "Ubuntu", "--user", "ann"]);
    w.ok("windows", &["wsl", "add", "Debian"]);
    let e = w.fails("windows", &["wsl", "add", "Debian"]);
    assert!(e.contains("already added"), "{e}");
    let t = ago(6_000);
    w.log_and_pass("Ubuntu", &ten_minutes(t, "a"));
    w.log_and_pass("Ubuntu-ann", &ten_minutes(t + 1_000, "b"));
    w.log_and_pass("Debian", &ten_minutes(t + 2_000, "c"));
    assert_eq!(w.credited("windows"), 1_800);

    let out = w.ok("windows", &["wsl", "remove", "Ubuntu"]);
    assert!(out.contains("Removed Ubuntu."), "{out}");
    let list = w.ok("windows", &["wsl"]);
    assert!(list.contains("Ubuntu (user ann): 11 events"), "{list}");
    assert!(list.contains("Debian: 11 events"), "{list}");
    assert!(!list.contains("Ubuntu:"), "{list}");
}

#[test]
fn an_event_seen_from_both_sides_is_logged_once() {
    let w = World::new("twins");
    w.ok("windows", &["wsl", "add", "Ubuntu"]);
    let t = ago(3_000);
    let events = ten_minutes(t, "game");
    w.log("windows", &events);
    let later = |e: &Event| Event {
        ts: e.ts + 1,
        ..e.clone()
    };
    w.log_and_pass("Ubuntu", &events.iter().map(later).collect::<Vec<_>>());
    assert_eq!(w.credited("windows"), 600);
    assert_eq!(w.entries("windows").len(), 11);
}

#[test]
fn a_tool_folder_on_the_windows_side_is_read_by_windows_only() {
    let w = World::new("shared-codex");
    w.ok("windows", &["wsl", "add", "Ubuntu"]);
    let t = ago(3_000);
    // People share one Codex folder by linking it into the distro.
    w.codex(&w.0.join("windows/.codex/sessions"), t, 10);
    std::os::unix::fs::symlink(w.0.join("windows/.codex"), w.0.join("Ubuntu/.codex")).unwrap();
    w.log_and_pass("Ubuntu", &[]);
    assert!(w.entries("Ubuntu").is_empty());
    assert!(w.credited("windows") > 0);
    assert_eq!(w.entries("windows").len(), 20);
    assert!(w.entries("windows").iter().all(|e| e.event.tool == "codex"));
}

#[test]
fn a_lost_or_damaged_file_is_written_again() {
    let w = World::new("damaged");
    w.ok("windows", &["wsl", "add", "Ubuntu"]);
    let t = ago(9_000);
    let spool = w.spool(0);
    w.log_and_pass("Ubuntu", &ten_minutes(t, "game"));
    assert_eq!(w.credited("windows"), 600);

    std::fs::remove_file(&spool).unwrap();
    w.log_and_pass("Ubuntu", &ten_minutes(t + 1_000, "game"));
    assert_eq!(w.credited("windows"), 1_200);

    // Cut in the middle of a line, as by a full disk.
    w.log_and_pass("Ubuntu", &ten_minutes(t + 2_000, "game"));
    let text = std::fs::read(&spool).unwrap();
    std::fs::write(&spool, &text[..text.len() - 700]).unwrap();
    let part = w.credited("windows");
    assert!(part < 1_800, "{part}");
    w.log_and_pass("Ubuntu", &ten_minutes(t + 3_000, "game"));
    assert_eq!(w.credited("windows"), 2_400);

    std::fs::write(&spool, "{\"what\":\n").unwrap();
    let out = w.command("windows", &["report"]).output().unwrap();
    assert!(out.status.success(), "a report never fails over it");
    assert!(err(&out).contains("write it again"), "{}", err(&out));
    w.log_and_pass("Ubuntu", &ten_minutes(t + 4_000, "game"));
    assert_eq!(w.credited("windows"), 3_000);
    assert_eq!(w.entries("windows").len(), 55);
}

#[test]
fn what_was_read_is_cut_from_a_long_file() {
    let w = World::new("trim");
    w.ok("windows", &["wsl", "add", "Ubuntu"]);
    let t = ago(9_000);
    let busy = |from: i64| -> Vec<Event> {
        let n = 0..1_500;
        n.map(|i| event(t + from + i, "game", EventKind::AgentTool))
            .collect()
    };
    let mut sizes = Vec::new();
    for i in 0..4 {
        w.log_and_pass("Ubuntu", &busy(i * 1_500));
        w.ok("windows", &["wsl", "read"]);
        sizes.push(std::fs::metadata(w.spool(0)).unwrap().len());
    }
    assert_eq!(w.entries("windows").len(), 6_000);
    assert!(sizes[3] < sizes[0] * 3 / 2, "{sizes:?}");
}

#[test]
fn a_replaced_log_in_wsl_is_not_read() {
    let w = World::new("replaced");
    let t = ago(3_000);
    w.ok("windows", &["wsl", "add", "Ubuntu"]);
    w.log_and_pass("Ubuntu", &ten_minutes(t, "game"));
    assert_eq!(w.credited("windows"), 600);
    // A valid chain, but not the one that was being read.
    let spool = w.spool(0);
    let head = std::fs::read_to_string(&spool).unwrap();
    let head = head.lines().next().unwrap();
    std::fs::remove_file(w.dir("Ubuntu").join("ledger.jsonl")).unwrap();
    w.log("Ubuntu", &ten_minutes(t + 1, "game"));
    w.log("Ubuntu", &ten_minutes(t + 1_000, "game"));
    let log = std::fs::read_to_string(w.dir("Ubuntu").join("ledger.jsonl")).unwrap();
    std::fs::write(&spool, format!("{head}\n{log}")).unwrap();
    let e = w.fails("windows", &["wsl", "read"]);
    assert!(e.contains("changed or replaced"), "{e}");
    assert_eq!(w.credited("windows"), 600);
    assert!(w.ok("windows", &["wsl"]).contains("problem:"));
}

#[test]
fn a_linked_distro_does_not_sync_until_it_is_let_go() {
    let w = World::new("release");
    let t = ago(9_000);
    w.ok("windows", &["wsl", "add", "Ubuntu"]);
    for args in [
        &["sync"][..],
        &["login", "--server", "http://127.0.0.1:9", "--token", "t"],
        &["move", "--from", "a", "--to", "b"],
    ] {
        let e = w.fails("Ubuntu", args);
        assert!(e.contains("Ember on Windows reads this distro"), "{e}");
    }
    // Let go from inside. Windows keeps what it was given, also what it had
    // not read yet, and the distro counts only what comes after.
    w.log_and_pass("Ubuntu", &ten_minutes(t, "game"));
    let out = w.ok("Ubuntu", &["remote", "release"]);
    assert!(out.contains("counts on its own"), "{out}");
    assert_eq!(w.credited("Ubuntu"), 0, "not twice");
    w.log("Ubuntu", &ten_minutes(t + 1_500, "game"));
    assert_eq!(w.credited("Ubuntu"), 600);
    let out = w.ok("windows", &["wsl", "read"]);
    assert!(out.contains("Read 11 new events"), "{out}");
    assert_eq!(w.credited("windows"), 600);
    assert!(w.ok("windows", &["wsl"]).contains("no longer shares"));

    // Added again, it goes on from now. Then removed from Windows.
    w.ok("windows", &["wsl", "add", "Ubuntu"]);
    w.log("Ubuntu", &ten_minutes(t + 3_000, "game"));
    let out = w.ok("windows", &["wsl", "remove", "Ubuntu"]);
    assert!(!out.contains("could not"), "{out}");
    assert_eq!(w.credited("windows"), 1_200);
    assert_eq!(w.credited("Ubuntu"), 600, "neither lost nor doubled");
    assert!(std::fs::read_dir(w.dir("windows").join("wsl"))
        .unwrap()
        .next()
        .is_none());
    assert!(!w.starts_with_the_computer());

    // Signed in, it sends its own time and can't be added.
    let config = w.dir("Ubuntu").join("config.json");
    std::fs::write(config, r#"{"server":"http://127.0.0.1:9","token":"t"}"#).unwrap();
    let e = w.fails("windows", &["wsl", "add", "Ubuntu"]);
    assert!(e.contains("ember logout"), "{e}");
    assert!(w
        .ok("windows", &["wsl"])
        .contains("Not counted: Ubuntu, Debian"));
}

#[test]
fn ember_starts_with_the_computer_while_a_distro_or_hand_coding_needs_it() {
    let w = World::new("starts");
    let starts = || w.starts_with_the_computer();
    w.ok("windows", &["wsl", "add", "Ubuntu"]);
    assert!(starts());
    // Nothing else needs it, the distro still does.
    w.ok("windows", &["auto", "off", "hand-coding"]);
    assert!(starts());
    w.ok("windows", &["apps", "add", "krita", "--project", "comic"]);
    w.ok("windows", &["apps", "remove", "krita"]);
    assert!(starts());
    let out = w.ok("windows", &["setup", "all", "--remove", "--write"]);
    assert!(starts());
    assert!(out.contains("ember wsl remove"), "{out}");
    // The distro is gone, coding by hand still needs it.
    for switch in ["activity", "hand-edits", "hand-coding"] {
        w.ok("windows", &["auto", "on", switch]);
    }
    w.ok("windows", &["wsl", "remove", "Ubuntu"]);
    assert!(starts());
    w.ok("windows", &["auto", "off", "hand-coding"]);
    assert!(!starts());
}

#[test]
fn time_while_paused_on_windows_is_never_read() {
    let w = World::new("paused");
    w.ok("windows", &["wsl", "add", "Ubuntu"]);
    w.ok("windows", &["pause"]);
    w.log_and_pass("Ubuntu", &[event(now(), "secret", EventKind::TestRun)]);
    assert!(w
        .fails("windows", &["wsl", "read"])
        .contains("ember resume"));
    w.ok("windows", &["report"]);
    std::thread::sleep(std::time::Duration::from_millis(1_100));
    w.ok("windows", &["resume"]);
    std::thread::sleep(std::time::Duration::from_millis(1_100));
    w.log_and_pass("Ubuntu", &[event(now(), "game", EventKind::TestRun)]);
    w.ok("windows", &["wsl", "read"]);
    let projects: Vec<String> = w
        .entries("windows")
        .into_iter()
        .map(|e| e.event.project)
        .collect();
    assert_eq!(projects, ["game"]);
}

#[test]
fn a_crash_after_writing_does_not_log_events_twice() {
    let w = World::new("crash");
    w.ok("windows", &["wsl", "add", "Ubuntu"]);
    let t = ago(6_000);
    let before = read(&w.dir("windows").join("wsl.json"))["links"][0].clone();
    w.log_and_pass("Ubuntu", &ten_minutes(t, "game"));
    w.ok("windows", &["wsl", "read"]);
    // As if it stopped after the log was written, before that was remembered.
    w.edit_link(0, |l| {
        *l = before.clone();
        l["writing"] = true.into();
    });
    w.log_and_pass("Ubuntu", &ten_minutes(t + 1_500, "game"));
    w.ok("windows", &["wsl", "read"]);
    assert_eq!(w.entries("windows").len(), 22);
}

#[test]
fn a_copy_of_a_distro_does_not_write_into_the_first_ones_file() {
    let w = World::new("copy");
    w.ok("windows", &["wsl", "add", "Ubuntu"]);
    let id = read(&w.dir("Ubuntu").join("wsl_link.json"))["id"].clone();
    let mut flush = w.command("Ubuntu", &["wsl", "flush", "--id", id.as_str().unwrap()]);
    let out = flush
        .env("WSL_DISTRO_NAME", "Ubuntu-copy")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(text.contains("this distro is called Ubuntu-copy"), "{text}");
}

#[test]
fn what_is_missing_is_said_with_its_fix() {
    let w = World::new("missing");
    std::fs::remove_file(w.0.join("Debian/.local/bin/ember")).unwrap();
    let e = w.fails("windows", &["wsl", "add", "Debian"]);
    assert!(
        e.contains("isn't installed in Debian") && e.contains("install.sh"),
        "{e}"
    );
    w.script("bin/wslpath", "echo \"wslpath: $2\" >&2; exit 1\n");
    let e = w.fails("windows", &["wsl", "add", "Ubuntu"]);
    assert!(e.contains("automount"), "{e}");
    let e = w.fails("windows", &["wsl", "add", "Fedora"]);
    assert!(e.contains("There is: Ubuntu, Debian"), "{e}");
    // Nothing half-done stays.
    assert!(!w.dir("windows").join("wsl.json").exists());
    assert!(!w.dir("Ubuntu").join("wsl_link.json").exists());
    let e = w.fails("Ubuntu", &["wsl", "add"]);
    assert!(e.contains("Windows"), "{e}");
}
