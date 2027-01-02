// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember remote` with the real binary on both ends. A small script stands in
//! for `ssh`: it runs the command it is given with another home folder, the
//! way the login shell on a server would.
#![cfg(unix)]

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

use ember_core::{Entry, Event, EventKind};
use serde_json::Value;

const EMBER: &str = env!("CARGO_BIN_EXE_ember");

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// `secs` back, or earlier if midnight UTC came in between. Time is credited
/// per UTC day, so a stretch that crosses midnight is a gap short, and these
/// tests count exact seconds. Everything from here to `secs` later is one day.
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
    fn new(name: &str) -> World {
        let root = std::env::temp_dir().join(format!("ember-remote-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let bin = root.join("server/.local/bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(root.join("laptop")).unwrap();
        std::fs::create_dir_all(root.join("other")).unwrap();
        std::os::unix::fs::symlink(EMBER, bin.join("ember")).unwrap();
        let ssh = root.join("ssh");
        std::fs::write(
            &ssh,
            format!(
                "#!/bin/sh\n[ -e '{0}/down' ] && {{ echo 'Connection refused' >&2; exit 255; }}\n\
                 for last; do :; done\necho 'Welcome to the server'\n\
                 unset EMBER_DIR CODEX_HOME EMBER_SSH CLAUDE_CONFIG_DIR COPILOT_HOME XDG_CONFIG_HOME\nexport HOME='{0}/server'\ncd \"$HOME\"\n\
                 exec sh -c \"$last\"\n",
                root.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
        World(root)
    }

    fn dir(&self, who: &str) -> PathBuf {
        self.0.join(who).join(".ember")
    }

    fn ember(&self, who: &str, args: &[&str]) -> Output {
        Command::new(EMBER)
            .args(args)
            .current_dir(self.0.join(who))
            .env("HOME", self.0.join(who))
            .env_remove("EMBER_DIR")
            .env_remove("CODEX_HOME")
            .env("EMBER_AUTO_SYNC", "0")
            .env("EMBER_UTC_OFFSET_MINUTES", "0")
            .env("EMBER_SSH", self.0.join("ssh"))
            .output()
            .unwrap()
    }

    fn ok(&self, who: &str, args: &[&str]) -> String {
        let out = self.ember(who, args);
        assert!(out.status.success(), "{args:?}: {}", err(&out));
        String::from_utf8(out.stdout).unwrap()
    }

    fn fails(&self, who: &str, args: &[&str]) -> String {
        let out = self.ember(who, args);
        assert!(!out.status.success(), "{args:?} should fail");
        err(&out)
    }

    /// Log events the way a hook on that computer would have, at given times.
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

    fn entries(&self, who: &str) -> Vec<Entry> {
        let text = std::fs::read_to_string(self.dir(who).join("ledger.jsonl")).unwrap_or_default();
        ember_core::ledger::verify(&text).expect("the chain holds")
    }

    fn credited(&self, who: &str) -> i64 {
        let v: Value = serde_json::from_str(&self.ok(who, &["export"])).unwrap();
        v["days"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["credited_secs"].as_i64().unwrap())
            .sum()
    }

    /// Let the next command read the server again without waiting a minute.
    fn forget_last_try(&self) {
        self.edit_remote(|r| r["last_try"] = Value::Null);
    }

    fn edit_remote(&self, f: impl Fn(&mut Value)) {
        let path = self.dir("laptop").join("remotes.json");
        let mut v = read(&path);
        f(&mut v["remotes"][0]);
        std::fs::write(path, v.to_string()).unwrap();
    }
}

fn read(path: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn err(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn test_run(ts: i64, project: &str) -> Event {
    Event {
        ts,
        project: project.into(),
        tool: "claude-code".into(),
        kind: EventKind::TestRun,
        diff: None,
        session: None,
    }
}

/// An action every 50 to 70 seconds for ten minutes, from `t`.
fn ten_minutes(t: i64, project: &str) -> Vec<Event> {
    [0, 57, 121, 172, 241, 299, 352, 420, 481, 533, 600]
        .iter()
        .map(|s| test_run(t + s, project))
        .collect()
}

#[test]
fn the_same_minutes_here_and_on_the_server_count_once() {
    let w = World::new("overlap");
    let t = ago(3_000);
    // Work on the server from before it was added is not counted.
    w.log("server", &ten_minutes(t - 5_000, "old"));
    w.ok("laptop", &["remote", "add", "devbox"]);
    assert_eq!(w.credited("laptop"), 0);

    // Both computers at once, in one project. Then the server alone.
    w.log("laptop", &ten_minutes(t, "game"));
    w.log("server", &ten_minutes(t + 5, "game"));
    w.log("server", &ten_minutes(t + 1_500, "game"));
    w.forget_last_try();
    let total = w.credited("laptop");
    assert_eq!(total, 605 + 600, "one timeline, not 1800");

    // Reading again adds nothing, and the chain holds.
    w.ok("laptop", &["remote", "pull"]);
    assert_eq!(w.credited("laptop"), total);
    w.ok("laptop", &["verify"]);
    let from_server = w
        .entries("laptop")
        .iter()
        .filter(|e| e.event.tool == "claude-code@ssh")
        .count();
    assert_eq!(from_server, 22);

    // A receipt says so, and arriving late is not "the clock went backwards".
    let receipt = w.ok("laptop", &["receipt", "--project", "game"]);
    let receipt: ember_core::receipt::Receipt = serde_json::from_str(&receipt).unwrap();
    let review = ember_core::receipt::review(&receipt);
    assert!(review.chain_ok);
    assert_eq!(review.recomputed_secs, total);
    assert!(
        !review.flags.iter().any(|f| f.contains("backwards")),
        "{:?}",
        review.flags
    );
    // The host's name is kept on the laptop only.
    assert!(!serde_json::to_string(&receipt).unwrap().contains("devbox"));
}

#[test]
fn different_projects_at_the_same_time_count_once_too() {
    let w = World::new("projects");
    let t = ago(3_000);
    w.ok("laptop", &["remote", "add", "devbox"]);
    w.log("laptop", &ten_minutes(t, "here"));
    w.log("server", &ten_minutes(t + 5, "there"));
    w.forget_last_try();
    assert!(w.credited("laptop") <= 605, "never more than the clock");
}

#[test]
fn a_server_that_is_read_does_not_sync_and_has_one_reader() {
    let w = World::new("reader");
    let t = ago(3_000);
    w.ok("laptop", &["remote", "add", "devbox"]);
    for args in [
        &["sync"][..],
        &["login", "--server", "http://127.0.0.1:9", "--token", "t"],
    ] {
        let e = w.fails("server", args);
        assert!(e.contains("ember remote release"), "{e}");
    }
    let e = w.fails("other", &["remote", "add", "devbox"]);
    assert!(e.contains("another computer already reads"), "{e}");

    // Removing it reads what is new first. What was read is then never sent
    // by the server itself; what comes after is.
    w.log("server", &ten_minutes(t, "game"));
    let out = w.ok("laptop", &["remote", "remove", "devbox"]);
    assert!(out.contains("Removed devbox"), "{out}");
    assert!(!out.contains("could not"), "{out}");
    assert_eq!(w.credited("laptop"), 600);
    assert_eq!(w.credited("server"), 0, "not twice");
    w.log("server", &ten_minutes(t + 1_500, "game"));
    assert_eq!(w.credited("server"), 600);

    // Signed in: it counts its own time, so it can't be added.
    std::fs::write(
        w.dir("server").join("config.json"),
        r#"{"server":"http://127.0.0.1:9","token":"t"}"#,
    )
    .unwrap();
    let e = w.fails("laptop", &["remote", "add", "devbox"]);
    assert!(e.contains("ember logout"), "{e}");
}

#[test]
fn a_rewritten_server_log_is_not_read() {
    let w = World::new("rewritten");
    let t = ago(3_000);
    w.log("server", &ten_minutes(t, "game"));
    w.ok("laptop", &["remote", "add", "devbox"]);
    // A new, valid chain, longer than the old one.
    std::fs::remove_file(w.dir("server").join("ledger.jsonl")).unwrap();
    w.log("server", &ten_minutes(t + 1, "game"));
    w.log("server", &ten_minutes(t + 1_000, "game"));
    let e = w.fails("laptop", &["remote", "pull"]);
    assert!(e.contains("changed or replaced"), "{e}");
    assert!(w.entries("laptop").is_empty());
}

#[test]
fn time_while_paused_here_is_never_read() {
    let w = World::new("paused");
    w.ok("laptop", &["remote", "add", "devbox"]);
    w.ok("laptop", &["pause"]);
    assert!(w
        .fails("laptop", &["remote", "pull"])
        .contains("ember resume"));
    w.log("server", &[test_run(now(), "secret")]);
    std::thread::sleep(std::time::Duration::from_millis(1_100));
    w.ok("laptop", &["resume"]);
    std::thread::sleep(std::time::Duration::from_millis(1_100));
    w.log("server", &[test_run(now(), "game")]);
    w.ok("laptop", &["remote", "pull"]);
    let projects: Vec<String> = w
        .entries("laptop")
        .into_iter()
        .map(|e| e.event.project)
        .collect();
    assert_eq!(projects, ["game"]);
}

#[test]
fn a_crash_after_writing_does_not_log_events_twice() {
    let w = World::new("crash");
    let t = ago(3_000);
    w.ok("laptop", &["remote", "add", "devbox"]);
    let before = read(&w.dir("laptop").join("remotes.json"))["remotes"][0].clone();
    w.log("server", &ten_minutes(t, "game"));
    w.ok("laptop", &["remote", "pull"]);
    assert_eq!(w.entries("laptop").len(), 11);
    // As if it stopped after the log was written, before that was remembered.
    w.edit_remote(|r| {
        *r = before.clone();
        r["writing"] = 0.into();
    });
    w.log("server", &ten_minutes(t + 1_500, "game"));
    w.ok("laptop", &["remote", "pull"]);
    assert_eq!(w.entries("laptop").len(), 22);
}

#[test]
fn an_unreachable_server_never_stops_a_report() {
    let w = World::new("down");
    w.ok("laptop", &["remote", "add", "devbox"]);
    w.log("laptop", &ten_minutes(ago(900), "game"));
    std::fs::write(w.0.join("down"), "").unwrap();
    w.forget_last_try();
    let out = w.ember("laptop", &["report"]);
    assert!(out.status.success());
    assert!(err(&out).contains("couldn't connect to devbox"));
    // It isn't tried again right away.
    assert_eq!(err(&w.ember("laptop", &["report"])), "");
    let list = w.ok("laptop", &["remote"]);
    assert!(list.contains("problem: couldn't connect"), "{list}");
}

/// Credited seconds per project, as a sync would send them.
fn by_project(w: &World, who: &str) -> BTreeMap<String, i64> {
    let v: Value = serde_json::from_str(&w.ok(who, &["export"])).unwrap();
    let mut out = BTreeMap::new();
    for d in v["days"].as_array().unwrap() {
        let project = d["project"].as_str().unwrap().to_string();
        *out.entry(project).or_default() += d["credited_secs"].as_i64().unwrap();
    }
    out.retain(|_, secs| *secs > 0);
    out
}

fn secs(rows: &[(&str, i64)]) -> BTreeMap<String, i64> {
    rows.iter().map(|(p, s)| (p.to_string(), *s)).collect()
}

#[test]
fn a_move_in_the_servers_log_does_not_touch_time_here() {
    let w = World::new("server-move");
    let t = ago(6_000);
    w.ok("laptop", &["remote", "add", "devbox"]);
    w.log("laptop", &ten_minutes(t, "wrong"));
    w.log("server", &ten_minutes(t + 1_500, "wrong"));
    for args in [
        &["move", "--from", "wrong", "--to", "right"][..],
        &["move", "undo"],
    ] {
        let why = w.fails("server", args);
        assert!(why.contains("on that computer"), "{why}");
    }
    // One gets into the server's log anyway.
    let (from, to) = (("wrong", "right"), (t, t + 5_000));
    let id = w.entries("server").len() as u64;
    let made = ember_core::moves::move_events(id, now(), from, to, 600);
    w.log("server", &made);
    assert_eq!(by_project(&w, "laptop"), secs(&[("wrong", 1_200)]));
    assert!(!w.entries("laptop").iter().any(|e| e.event.kind.is_move()));

    // Moved on the laptop, both computers' time goes, and none is made.
    w.ok("laptop", &["move", "--from", "wrong", "--to", "right"]);
    assert_eq!(by_project(&w, "laptop"), secs(&[("right", 1_200)]));

    // An undo in the server's log doesn't undo the laptop's move.
    let own = w.entries("laptop");
    let own = ember_core::moves::list(&own).remove(0);
    w.log("server", &ember_core::moves::undo_events(&own, now()));
    w.forget_last_try();
    assert_eq!(by_project(&w, "laptop"), secs(&[("right", 1_200)]));
}

#[test]
fn a_released_server_leaves_out_time_the_laptop_counted_moved_or_not() {
    let w = World::new("released-move");
    let t = ago(6_000);
    w.ok("laptop", &["remote", "add", "devbox"]);
    w.log("server", &ten_minutes(t, "wrong"));
    w.ok("laptop", &["remote", "remove", "devbox"]);
    assert_eq!(w.credited("laptop"), 600);
    w.ok("server", &["move", "--from", "wrong", "--to", "right"]);
    // Logged after the move, so the entries on both sides of it are checked.
    w.log("server", &ten_minutes(t + 1_500, "right"));
    assert_eq!(by_project(&w, "server"), secs(&[("right", 600)]));
}

#[test]
fn server_time_read_after_a_move_does_not_hold_the_receipt() {
    let w = World::new("late-move");
    let t = ago(9_000);
    w.ok("laptop", &["remote", "add", "devbox"]);
    for i in 0..5 {
        w.log("laptop", &ten_minutes(t + i * 601, "wrong"));
    }
    // The server can't be reached while the time is moved.
    std::fs::write(w.0.join("down"), "").unwrap();
    w.ok("laptop", &["move", "--from", "wrong", "--to", "game"]);
    std::fs::remove_file(w.0.join("down")).unwrap();
    // It was busy in the same minutes, on something else.
    let busy: Vec<Event> = (0..300)
        .map(|i| test_run(t + 2 + i * 10 + (i * i) % 5, "infra"))
        .collect();
    w.log("server", &busy);
    w.forget_last_try();
    let days = by_project(&w, "laptop");
    assert!(days.values().sum::<i64>() <= 3_010, "{days:?}");
    let text = w.ok("laptop", &["receipt", "--project", "game", "--hours", "48"]);
    let r: ember_core::receipt::Receipt = serde_json::from_str(&text).unwrap();
    let review = ember_core::receipt::review(&r);
    assert!(review.flags.is_empty(), "{:?}", review.flags);
    assert_eq!(review.recomputed_secs, days["game"]);
}

/// Answer Ember's questions at a terminal, as a person would. `script` makes one.
#[cfg(target_os = "linux")]
fn at_a_terminal(w: &World, args: &str, answer: &str) -> (bool, String) {
    use std::io::Write;
    let mut child = Command::new("script")
        .args(["-qec", &format!("{EMBER} {args}"), "/dev/null"])
        .current_dir(w.0.join("laptop"))
        .env("HOME", w.0.join("laptop"))
        .env_remove("EMBER_DIR")
        .env_remove("CODEX_HOME")
        .env("EMBER_AUTO_SYNC", "0")
        .env("EMBER_SSH", w.0.join("ssh"))
        .env("EMBER_SERVER_BINARY", EMBER)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("`script` is part of util-linux");
    let mut to = child.stdin.take().unwrap();
    to.write_all(answer.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    drop(to);
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).replace('\r', ""),
    )
}

/// A server with Claude Code and no Ember.
fn new_server(name: &str) -> World {
    let w = World::new(name);
    std::fs::remove_dir_all(w.0.join("server/.local")).unwrap();
    std::fs::create_dir_all(w.0.join("server/.claude")).unwrap();
    std::fs::write(w.0.join("server/.claude/settings.json"), "{\"a\": 1}\n").unwrap();
    w
}

#[cfg(target_os = "linux")]
fn put_on_server(w: &World) -> PathBuf {
    w.0.join("server/.local/bin/ember")
}

#[test]
fn nothing_is_installed_without_a_person_to_ask() {
    let w = new_server("noask");
    let e = w.fails("laptop", &["remote", "add", "devbox", "--install"]);
    assert!(e.contains("no terminal to ask in"), "{e}");
    for host in ["$(id)", "-oProxyCommand=id", "a;b"] {
        w.fails("laptop", &["remote", "add", host, "--install"]);
        w.fails("laptop", &["remote", "skip", host]);
    }
    assert!(!w.0.join("server/.local").exists());
    assert!(!w.0.join("server/.ember").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn a_yes_installs_and_an_undo_takes_it_off() {
    let w = new_server("install");
    // A no first: nothing connects, and it is remembered.
    std::fs::write(w.0.join("down"), "").unwrap();
    let (ok, said) = at_a_terminal(&w, "remote add devbox --install", "\n");
    assert!(ok && said.contains("Nothing was changed"), "{said}");
    assert!(said.contains("~/.local/bin/ember"), "{said}");
    let list = w.ok("laptop", &["remote"]);
    assert!(list.contains("You said no to: devbox"), "{list}");
    std::fs::remove_file(w.0.join("down")).unwrap();
    assert!(!put_on_server(&w).exists());

    let (ok, said) = at_a_terminal(&w, "remote add devbox --install", "y\n");
    assert!(ok, "{said}");
    assert!(said.contains("Done."), "{said}");
    assert!(put_on_server(&w).exists());
    let settings = w.0.join("server/.claude/settings.json");
    assert!(std::fs::read_to_string(&settings)
        .unwrap()
        .contains("ember"));
    assert!(!w.ok("laptop", &["remote"]).contains("said no"));

    // Time there counts.
    w.log("server", &ten_minutes(ago(1_000), "game"));
    w.forget_last_try();
    assert_eq!(w.credited("laptop"), 600);
    // Doing it again changes nothing.
    let (ok, said) = at_a_terminal(&w, "remote add devbox --install", "yes\n");
    assert!(ok && said.contains("already there"), "{said}");
    assert_eq!(w.credited("laptop"), 600);

    w.ok("laptop", &["remote", "remove", "devbox", "--uninstall"]);
    assert!(!put_on_server(&w).exists());
    assert!(!std::fs::read_to_string(&settings)
        .unwrap()
        .contains("ember"));
    assert_eq!(w.credited("laptop"), 600);
    let e = w.fails("laptop", &["remote", "remove", "devbox", "--uninstall"]);
    assert!(e.contains("not on the list"), "{e}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_server_that_cannot_be_added_is_left_as_it_was() {
    let w = new_server("refused");
    // Signed in there, so its time is counted already.
    std::fs::create_dir_all(w.dir("server")).unwrap();
    let config = "{\"server\":\"http://127.0.0.1:9\",\"token\":\"t\"}";
    std::fs::write(w.dir("server").join("config.json"), config).unwrap();
    let (ok, said) = at_a_terminal(&w, "remote add devbox --install", "y\n");
    assert!(!ok && said.contains("taken off"), "{said}");
    assert!(!put_on_server(&w).exists());
    let settings = std::fs::read_to_string(w.0.join("server/.claude/settings.json")).unwrap();
    assert_eq!(settings, "{\"a\": 1}\n");
    assert!(w.ok("laptop", &["remote"]).contains("No servers"));
}

/// The connection drops while the program is on its way.
#[cfg(target_os = "linux")]
#[test]
fn a_cut_upload_leaves_nothing_behind() {
    let w = new_server("cut");
    let ssh = w.0.join("ssh");
    let normal = std::fs::read_to_string(&ssh).unwrap();
    let cut = normal.replace(
        "exec sh -c \"$last\"",
        "case \"$last\" in *ember-new*) head -c 100000 | sh -c \"$last\"; exit 255;; esac\nexec sh -c \"$last\"",
    );
    assert_ne!(cut, normal);
    std::fs::write(&ssh, cut).unwrap();
    let (ok, said) = at_a_terminal(&w, "remote add devbox --install", "y\n");
    assert!(!ok && said.contains("taken off devbox again"), "{said}");
    let bin = w.0.join("server/.local/bin");
    assert_eq!(std::fs::read_dir(bin).unwrap().count(), 0);

    // The same command goes on from there.
    std::fs::write(&ssh, normal).unwrap();
    let (ok, said) = at_a_terminal(&w, "remote add devbox --install", "y\n");
    assert!(ok && said.contains("Done."), "{said}");
}

#[cfg(target_os = "linux")]
#[test]
fn another_program_called_ember_is_not_touched() {
    let w = new_server("other");
    let there = put_on_server(&w);
    std::fs::create_dir_all(there.parent().unwrap()).unwrap();
    std::fs::write(&there, "#!/bin/sh\necho 'ember-cli: 5.4.0'\n").unwrap();
    std::fs::set_permissions(&there, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (ok, said) = at_a_terminal(&w, "remote add devbox --install", "y\n");
    assert!(!ok && said.contains("another program"), "{said}");
    assert!(std::fs::read_to_string(&there)
        .unwrap()
        .contains("ember-cli"));
}

#[cfg(target_os = "linux")]
#[test]
fn ember_that_was_there_before_stays_after_an_undo() {
    let w = World::new("before");
    let (ok, said) = at_a_terminal(&w, "remote add devbox --install", "y\n");
    assert!(ok && said.contains("already there"), "{said}");
    let said = w.ok("laptop", &["remote", "remove", "devbox", "--uninstall"]);
    assert!(said.contains("stays there"), "{said}");
    assert!(put_on_server(&w).exists());
}

#[test]
fn one_server_under_two_names_is_added_once() {
    let w = World::new("twice");
    w.ok("laptop", &["remote", "add", "devbox"]);
    let e = w.fails("laptop", &["remote", "add", "me@devbox"]);
    assert!(e.contains("already added as devbox"), "{e}");
    w.log("server", &ten_minutes(ago(1_000), "game"));
    w.forget_last_try();
    assert_eq!(w.credited("laptop"), 600);
}
