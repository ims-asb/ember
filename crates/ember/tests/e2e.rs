// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! End to end: the real `ember` and `ember-server` binaries, talking over
//! localhost, with a fake Claude Code session and a fake Codex session.
//!
//! The server binary lives in another crate, so cargo doesn't build it for
//! this test. The test builds it with `cargo build` (next to the `ember`
//! binary, same profile) and starts it on a free port with a temporary
//! database. Nothing leaves localhost.

use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

const EMBER: &str = env!("CARGO_BIN_EXE_ember");
const PROXY_VARS: &[&str] = &[
    "HTTP_PROXY",
    "http_proxy",
    "HTTPS_PROXY",
    "https_proxy",
    "ALL_PROXY",
    "all_proxy",
];

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// A temp folder that is removed when the test ends, pass or fail.
struct Temp(PathBuf);

impl Temp {
    fn new() -> Temp {
        // The tests run in parallel, and macOS clocks only tick in
        // microseconds, so the time alone can give two tests one folder (and
        // one server database). The counter keeps every folder its own.
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .subsec_nanos();
        let dir =
            std::env::temp_dir().join(format!("ember-e2e-{}-{n}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Temp(dir)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The server process, killed when the test ends.
struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Build `ember-server` and return its path (next to the `ember` binary).
fn server_binary() -> PathBuf {
    let ember = Path::new(EMBER);
    let dir = ember.parent().unwrap();
    let name = format!("ember-server{}", std::env::consts::EXE_SUFFIX);
    let mut build = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
    build
        .args(["build", "-p", "ember-server", "--locked", "--quiet"])
        .current_dir(env!("CARGO_MANIFEST_DIR"));
    if dir.file_name().is_some_and(|n| n == "release") {
        build.arg("--release");
    }
    let status = build.status().expect("cargo can run");
    assert!(status.success(), "building ember-server failed");
    let path = dir.join(name);
    assert!(path.exists(), "{} was not built", path.display());
    path
}

fn free_port() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

fn http() -> ureq::Agent {
    // Talk to localhost directly, even where a proxy is set in the environment.
    ureq::Agent::config_builder()
        .proxy(None)
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(20)))
        .build()
        .into()
}

fn get(base: &str, path: &str) -> (u16, String) {
    let mut res = http().get(format!("{base}{path}")).call().unwrap();
    let status = res.status().as_u16();
    (status, res.body_mut().read_to_string().unwrap())
}

fn get_json(base: &str, path: &str) -> Value {
    let (status, body) = get(base, path);
    assert_eq!(status, 200, "GET {path}: {body}");
    serde_json::from_str(&body).unwrap_or_else(|e| panic!("GET {path}: {e}: {body}"))
}

fn start_server(dir: &Path) -> (Server, String) {
    // A free port can be taken again before our server binds it, and then the
    // connect below would reach another test's server. Ours exits when it
    // can't bind, so if it has, try another port.
    for _ in 0..5 {
        if let Some(started) = try_start_server(dir) {
            return started;
        }
    }
    panic!("the server did not start");
}

fn try_start_server(dir: &Path) -> Option<(Server, String)> {
    let port = free_port();
    let mut cmd = Command::new(server_binary());
    cmd.env("EMBER_DB", dir.join("server.db"))
        .env("EMBER_ADDR", format!("127.0.0.1:{port}"))
        .env("EMBER_OPEN_SIGNUP", "1")
        .env("EMBER_TIMELAPSE_MB", "100")
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for v in PROXY_VARS {
        cmd.env_remove(v);
    }
    let mut server = Server(cmd.spawn().expect("server starts"));
    let base = format!("http://127.0.0.1:{port}");
    for _ in 0..100 {
        if server.0.try_wait().ok().flatten().is_some() {
            return None;
        }
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            // Listening, and still running: it is ours.
            std::thread::sleep(Duration::from_millis(50));
            if server.0.try_wait().ok().flatten().is_none() {
                return Some((server, base));
            }
            return None;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("the server did not start listening on port {port}");
}

/// The client side of the test: one data folder, one Codex folder, one project.
struct Client<'a> {
    data: PathBuf,
    codex: PathBuf,
    project: &'a Path,
}

impl Client<'_> {
    fn command(&self, args: &[&str], dir: &Path) -> Command {
        let mut cmd = Command::new(EMBER);
        cmd.args(args)
            .current_dir(dir)
            .env("EMBER_DIR", &self.data)
            .env("CODEX_HOME", &self.codex)
            // Hooks would start background syncs of their own; the test syncs by hand.
            .env("EMBER_AUTO_SYNC", "0");
        for v in PROXY_VARS {
            cmd.env_remove(v);
        }
        cmd
    }

    /// Run `ember <args>`, expect success, return stdout.
    fn run(&self, args: &[&str]) -> String {
        let out = self
            .command(args, self.project)
            .output()
            .expect("ember runs");
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(
            out.status.success(),
            "ember {args:?} failed: {}\n{text}",
            String::from_utf8_lossy(&out.stderr)
        );
        text
    }

    /// Feed one Claude Code hook payload to `ember hook claude-code`.
    fn hook(&self, event: Value) {
        let mut payload = event;
        payload["cwd"] = json!(self.project.to_string_lossy());
        let mut child = self
            .command(&["hook", "claude-code"], self.project)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("ember runs");
        child
            .stdin
            .take()
            .unwrap()
            .write_all(payload.to_string().as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        assert!(
            out.stderr.is_empty(),
            "hook complained: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

/// `2026-12-04T10:00:01Z` for a unix time.
fn rfc3339(ts: i64) -> String {
    let secs = ts.rem_euclid(86_400);
    format!(
        "{}T{:02}:{:02}:{:02}Z",
        ember_core::utc_date(ts),
        secs / 3_600,
        secs % 3_600 / 60,
        secs % 60
    )
}

/// A small Codex rollout: two prompts and two finished turns in `codexproj`,
/// ending a few seconds ago. Lines end in `\n` on every platform.
fn write_codex_session(codex_home: &Path, folder: &Path) {
    let t = now();
    let dir = codex_home
        .join("sessions")
        .join("2026")
        .join("01")
        .join("01");
    std::fs::create_dir_all(&dir).unwrap();
    let line = |ts: i64, kind: &str, payload: Value| {
        json!({"timestamp": rfc3339(ts), "type": kind, "payload": payload}).to_string()
    };
    let lines = [
        line(
            t - 60,
            "session_meta",
            json!({"id": "s1", "cwd": folder.to_string_lossy(), "source": "cli"}),
        ),
        line(
            t - 50,
            "event_msg",
            json!({"type": "user_message", "message": "add a double jump to the player"}),
        ),
        line(
            t - 40,
            "event_msg",
            json!({"type": "task_complete", "turn_id": "t1"}),
        ),
        line(
            t - 35,
            "event_msg",
            json!({"type": "user_message", "message": "now make the jump a little higher please"}),
        ),
        line(
            t - 30,
            "event_msg",
            json!({"type": "task_complete", "turn_id": "t2"}),
        ),
    ];
    let mut text = lines.join("\n");
    text.push('\n');
    std::fs::write(dir.join("rollout-e2e.jsonl"), text).unwrap();
}

/// Avoid a UTC midnight in the middle of the test: per-day totals and the
/// receipt's 24-hour window would then split differently.
fn wait_out_midnight() {
    let left = 86_400 - now().rem_euclid(86_400);
    if left < 90 {
        std::thread::sleep(Duration::from_secs(left as u64 + 2));
    }
}

#[test]
fn a_session_goes_from_hooks_to_receipt_and_the_numbers_agree() {
    wait_out_midnight();
    let temp = Temp::new();
    let (_server, base) = start_server(&temp.0);

    // Sign up (open sign-up is on for this test server).
    let res = http()
        .post(format!("{base}/api/signup"))
        .send_json(json!({"username": "ada"}))
        .unwrap();
    assert_eq!(res.status().as_u16(), 201);
    let signup: Value = res.into_body().read_json().unwrap();
    let token = signup["token"].as_str().unwrap().to_string();

    // Two project folders: one for Claude Code, one for Codex.
    let project = temp.0.join("work").join("e2e-proj");
    let codex_project = temp.0.join("work").join("codexproj");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&codex_project).unwrap();
    let client = Client {
        data: temp.0.join("ember-data"),
        codex: temp.0.join("codex-home"),
        project: &project,
    };

    // `ember login`, with the token in EMBER_TOKEN so it never shows in a command line.
    let out = client
        .command(&["login", "--server", &base], &project)
        .env("EMBER_TOKEN", &token)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // A short Claude Code session: prompt, tool use, stop, then a hand edit.
    client.hook(json!({
        "hook_event_name": "UserPromptSubmit",
        "prompt": "please add a pause menu with resume and quit buttons to the game",
    }));
    client.hook(json!({"hook_event_name": "PostToolUse", "tool_name": "Edit"}));
    std::thread::sleep(Duration::from_millis(1_200));
    client.hook(json!({"hook_event_name": "Stop"}));
    std::thread::sleep(Duration::from_millis(2_200));
    client.run(&["event", "human_edit"]);
    std::thread::sleep(Duration::from_millis(1_200));
    client.run(&["event", "human_edit"]);

    write_codex_session(&client.codex, &codex_project);

    // Report, then sync (which also imports the Codex session).
    let report = client.run(&["report"]);
    assert!(report.contains("e2e-proj"), "{report}");
    assert!(report.contains("codexproj"), "{report}");
    client.run(&["sync"]);
    client.run(&["verify"]);

    // What the CLI says it would send is the reference for every number below.
    let export: Value = serde_json::from_str(&client.run(&["export"])).unwrap();
    let rows = export["days"].as_array().unwrap();
    let mine: i64 = rows
        .iter()
        .filter(|r| r["project"] == "e2e-proj")
        .map(|r| r["credited_secs"].as_i64().unwrap())
        .sum();
    let codex: i64 = rows
        .iter()
        .filter(|r| r["project"] == "codexproj")
        .map(|r| r["credited_secs"].as_i64().unwrap())
        .sum();
    assert!(mine > 0, "the Claude Code session earned nothing: {export}");
    assert!(codex > 0, "the Codex session earned nothing: {export}");

    // The receipt: submitted to the server, which re-runs the rules itself.
    let copy = client.data.join("copy.json");
    let submitted = client.run(&[
        "receipt",
        "--project",
        "e2e-proj",
        "--submit",
        "--yes",
        "--out",
        copy.to_str().unwrap(),
    ]);
    let copy: Value = serde_json::from_slice(&std::fs::read(&copy).unwrap()).unwrap();
    assert_eq!(copy["project"], "e2e-proj");
    let url = submitted
        .split_whitespace()
        .find_map(|w| w.find("/s/").map(|i| &w[i..]))
        .unwrap_or_else(|| panic!("no receipt link in: {submitted}"))
        .to_string();
    let id = url.trim_start_matches("/s/");

    // The public profile agrees with the CLI.
    let profile = get_json(&base, "/api/users/ada");
    assert_eq!(profile["total_credited_secs"], mine + codex);
    let project_total = |name: &str| {
        profile["projects"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["project"] == name)
            .map(|p| p["credited_secs"].as_i64().unwrap())
    };
    assert_eq!(project_total("e2e-proj"), Some(mine));
    assert_eq!(project_total("codexproj"), Some(codex));
    let (status, page) = get(&base, "/u/ada");
    assert_eq!(status, 200);
    assert!(page.contains("e2e-proj") && page.contains("codexproj"));

    // The receipt page and its JSON.
    let sub = get_json(&base, &format!("/api/submissions/{id}"));
    let flags = sub["review"]["flags"].to_string();
    assert_eq!(sub["review"]["chain_ok"], true, "{flags}");
    assert_eq!(sub["review"]["claimed_secs"], mine, "{flags}");
    assert_eq!(sub["review"]["recomputed_secs"], mine, "{flags}");
    assert!(
        sub["anchored_heads"].as_i64().unwrap() >= 1,
        "the sync before submitting anchors the receipt: {sub}"
    );
    assert!(
        sub["sealed"].as_i64().unwrap() >= 1,
        "the receipt carries the server's seal: {sub}"
    );
    assert!(
        !flags.contains("did not verify") && !flags.contains("rewritten"),
        "{flags}"
    );
    assert!(
        !sub.to_string().contains("codexproj"),
        "other projects stay out of the receipt"
    );
    let (status, receipt_page) = get(&base, &format!("/s/{id}"));
    assert_eq!(status, 200);
    assert!(receipt_page.contains("e2e-proj"));
    assert!(receipt_page.contains("Sealed checkpoints"));
    let seals = std::fs::read_to_string(client.data.join("seals.jsonl")).unwrap();
    assert!(seals.lines().count() >= 2, "one seal per sync: {seals}");

    // The Hackatime-shaped stats route, public and without a key.
    let stats = get_json(&base, "/api/v1/users/ada/stats?features=projects");
    assert_eq!(stats["data"]["total_seconds"], mine + codex);
    let listed = stats["data"]["projects"].as_array().unwrap();
    let in_stats = |name: &str| {
        listed
            .iter()
            .find(|p| p["name"] == name)
            .map(|p| p["total_seconds"].as_i64().unwrap())
    };
    assert_eq!(in_stats("e2e-proj"), Some(mine));
    assert_eq!(in_stats("codexproj"), Some(codex));
    // Verified time is whatever the receipt backed, and never more than claimed.
    let verified = stats["data"]["verified_secs"].as_i64().unwrap();
    assert_eq!(verified, profile["verified_secs"].as_i64().unwrap());
    assert!(verified <= mine, "{verified} > {mine}: {flags}");
    assert_eq!(
        verified, mine,
        "an honest, witnessed session verifies: {flags}"
    );
}

/// Write a log of real edits, one a minute, straight to the client's data
/// folder: `(project, first minute, last minute)`, counted from `start`.
fn write_log(client: &Client, start: i64, runs: &[(&str, i64, i64)]) {
    let mut last: Option<ember_core::Entry> = None;
    let mut text = String::new();
    for (project, first, end) in runs {
        for m in *first..=*end {
            let entry = ember_core::Entry::next(
                last.as_ref(),
                ember_core::Event {
                    session: None,
                    ts: start + m * 60 + (m * m * 7) % 23,
                    project: project.to_string(),
                    tool: "vscode".into(),
                    kind: ember_core::EventKind::HumanEdit,
                    diff: Some(ember_core::DiffStat {
                        added: 3 + (m % 7) as u32,
                        removed: 1,
                        bytes: 80 + (m % 53) as u64,
                        ..Default::default()
                    }),
                },
            );
            text.push_str(&serde_json::to_string(&entry).unwrap());
            text.push('\n');
            last = Some(entry);
        }
    }
    std::fs::create_dir_all(&client.data).unwrap();
    std::fs::write(client.data.join("ledger.jsonl"), text).unwrap();
}

#[test]
fn moved_time_follows_to_the_profile_and_the_receipt() {
    wait_out_midnight();
    let temp = Temp::new();
    let (_server, base) = start_server(&temp.0);
    let res = http()
        .post(format!("{base}/api/signup"))
        .send_json(json!({"username": "ada"}))
        .unwrap();
    let signup: Value = res.into_body().read_json().unwrap();
    let project = temp.0.join("right");
    std::fs::create_dir_all(&project).unwrap();
    let client = Client {
        data: temp.0.join("ember-data"),
        codex: temp.0.join("codex-home"),
        project: &project,
    };
    // All in one UTC day: across midnight the profile's per-day totals and the
    // receipt split differently, and this failed for part of every night.
    let mut start = now() - 3 * 3_600;
    if start.rem_euclid(86_400) > 86_400 - 3_600 {
        start -= 3_600;
    }
    write_log(&client, start, &[("wrong", 0, 20), ("right", 40, 50)]);
    let log = || std::fs::read_to_string(client.data.join("ledger.jsonl")).unwrap();
    let original = log();
    let out = client
        .command(&["login", "--server", &base], &project)
        .env("EMBER_TOKEN", signup["token"].as_str().unwrap())
        .output()
        .unwrap();
    assert!(out.status.success());
    client.run(&["sync"]);
    let fails = |args: &[&str]| -> String {
        let out = client.command(args, &project).output().unwrap();
        assert!(!out.status.success(), "{args:?} should be refused");
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    let profile = || {
        let p = get_json(&base, "/api/users/ada");
        let of = |name: &str| {
            p["projects"]
                .as_array()
                .unwrap()
                .iter()
                .find(|x| x["project"] == name)
                .map(|x| x["credited_secs"].as_i64().unwrap())
        };
        (
            of("wrong"),
            of("right"),
            p["total_credited_secs"].as_i64().unwrap(),
        )
    };
    let before = profile();
    let total = before.2;
    assert!(before.0.unwrap() > 1_000 && before.1.unwrap() > 500);

    // Move it: the profile follows, the total doesn't change.
    let said = client.run(&["move", "--from", "wrong", "--to", "right"]);
    assert!(said.contains("(move 32)"), "{said}");
    assert_eq!(profile(), (None, Some(total), total));
    assert!(log().starts_with(&original), "the log only grew");
    client.run(&["verify"]);
    let report = client.run(&["report"]);
    assert!(
        !report.contains("wrong") && report.contains("right"),
        "{report}"
    );

    // Undo it, and everything is back.
    client.run(&["move", "undo"]);
    assert_eq!(profile(), before);
    assert!(client.run(&["move", "list"]).contains("(undone)"));
    assert!(fails(&["move", "undo"]).contains("no move to undo"));
    assert!(fails(&["move", "undo", "32"]).contains("already undone"));

    // Move it again and submit: the receipt shows the move.
    client.run(&["move", "--from", "wrong", "--to", "right"]);
    let sent = client.run(&["receipt", "--submit", "--yes"]);
    assert!(sent.contains("Moved in:") && sent.contains("`wrong`"));
    assert!(sent.contains("note:") && sent.contains("moved here by the submitter"));
    assert!(!sent.contains("held:"), "{sent}");
    let id = sent.split("/s/").nth(1).unwrap()[..32].to_string();
    let sub = get_json(&base, &format!("/api/submissions/{id}"));
    assert_eq!(sub["review"]["recomputed_secs"], total);

    // Submitted time stays put, whether this computer or the server says so.
    let err = fails(&["move", "undo"]);
    assert!(err.contains("already submitted for `right`"), "{err}");
    assert!(fails(&["move", "--from", "right", "--to", "x"]).contains("already submitted"));
    std::fs::remove_file(client.data.join("submitted.jsonl")).unwrap();
    assert!(fails(&["move", "undo"]).contains("already submitted"));
    assert!(fails(&["move", "--from", "right", "--to", "x"]).contains("already submitted"));

    // Nonsense changes nothing.
    let settled = log();
    assert!(fails(&["move", "--from", "nope", "--to", "x"]).contains("nothing logged"));
    assert!(fails(&["move", "--from", "a", "--to", "a"]).contains("same project"));
    assert!(fails(&["move", "--from", "a"]).contains("--to"));
    assert!(fails(&["move"]).contains("ember move"));
    assert!(fails(&["move", "undo", "99"]).contains("no move 99"));
    assert_eq!(log(), settled);
}

/// Sharing a timelapse, typed at a real terminal (`script` makes one). ffmpeg
/// is a stand-in that hands over a video real ffmpeg made, so this runs
/// everywhere; the player is a stand-in that notes what it was asked to open.
#[cfg(target_os = "linux")]
#[test]
fn a_timelapse_is_shared_only_after_the_word_and_can_be_taken_back() {
    use std::os::unix::fs::PermissionsExt;
    let temp = Temp::new();
    let (_server, base) = start_server(&temp.0);
    let res = http()
        .post(format!("{base}/api/signup"))
        .send_json(json!({"username": "ada"}))
        .unwrap();
    let signup: Value = res.into_body().read_json().unwrap();
    let client = Client {
        data: temp.0.join("ember-data"),
        codex: temp.0.join("codex-home"),
        project: &temp.0,
    };
    let session = client.data.join("kindle/demo");
    std::fs::create_dir_all(session.join("frames")).unwrap();
    for k in 0..30 {
        let mut grab =
            |p: &Path| std::fs::write(p, format!("picture {k}")).map_err(|e| e.to_string());
        ember::kindle::capture_one(&session, now() - 1_000 + k * 10, &mut grab).unwrap();
    }
    let video = include_bytes!("fixtures/share.mp4");
    let opened = temp.0.join("opened");
    let bin = temp.0.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(temp.0.join("ready.mp4"), video).unwrap();
    for (name, script) in [
        (
            "ffmpeg",
            format!(
                "for last; do :; done; cp '{}/ready.mp4' \"$last\"",
                temp.0.display()
            ),
        ),
        ("xdg-open", format!("echo \"$1\" >> '{}'", opened.display())),
    ] {
        let path = bin.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let out = client
        .command(&["login", "--server", &base], &temp.0)
        .env("EMBER_TOKEN", signup["token"].as_str().unwrap())
        .output()
        .unwrap();
    assert!(out.status.success());
    // `ember kindle share` at a terminal, with `typed` as the answer.
    let share = |typed: &str| {
        let cmd = client.command(&[], &temp.0);
        let line = format!("'{EMBER}' kindle share --name demo --days 3");
        let mut on_terminal = Command::new("script");
        on_terminal
            .args(["-qec", &line, "/dev/null"])
            .current_dir(&temp.0)
            .env("PATH", &path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        for (k, v) in cmd.get_envs() {
            match v {
                Some(v) => on_terminal.env(k, v),
                None => on_terminal.env_remove(k),
            };
        }
        let mut child = on_terminal.spawn().expect("script runs");
        let mut stdin = child.stdin.take().unwrap();
        // Answer once the player has opened, as a person would.
        for _ in 0..200 {
            if opened.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        stdin.write_all(typed.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        drop(stdin);
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let list = || client.run(&["kindle", "links"]);

    // Without a terminal nothing is even asked.
    let out = client
        .command(&["kindle", "share", "--name", "demo"], &temp.0)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("nothing was shared"));

    let said = share("y\n");
    assert!(said.contains("WHOLE SCREEN"), "{said}");
    assert!(said.contains("Nothing was uploaded"), "{said}");
    assert!(list().contains("no timelapse links"));
    let copy = session.join("share.mp4");
    let shown = std::fs::read_to_string(&opened).unwrap();
    assert_eq!(shown.trim(), copy.to_string_lossy());
    assert!(!copy.exists(), "the copy is gone after a no");
    std::fs::remove_file(&opened).unwrap();

    let said = share("share\n");
    assert!(said.contains("Shared: "), "{said}");
    assert!(!copy.exists(), "and after a yes");
    let known = std::fs::read_to_string(client.data.join("kindle/links.json")).unwrap();
    let known: Value = serde_json::from_str(&known).unwrap();
    let url = known[0]["url"].as_str().unwrap();
    assert!(said.contains(url) && list().contains(url), "{said}");
    let mut res = http().get(format!("{url}/video")).call().unwrap();
    assert_eq!(res.body_mut().read_to_vec().unwrap(), video);
    let page = url.strip_prefix(&base).unwrap();
    assert_eq!(get(&base, page).0, 200);

    client.run(&["kindle", "unshare", "--name", "demo"]);
    assert_eq!(get(&base, page).0, 404);
    assert_eq!(get(&base, &format!("{page}/video")).0, 404);
    let left = std::fs::read_dir(temp.0.join("timelapses")).unwrap();
    assert_eq!(left.count(), 0, "the file is gone from the server's disk");
    assert!(list().contains("no timelapse links"));
}

#[test]
fn one_odd_entry_does_not_stop_every_sync() {
    wait_out_midnight();
    let temp = Temp::new();
    let (_server, base) = start_server(&temp.0);
    let res = http()
        .post(format!("{base}/api/signup"))
        .send_json(json!({"username": "ada"}))
        .unwrap();
    let signup: Value = res.into_body().read_json().unwrap();
    let project = temp.0.join("game");
    std::fs::create_dir_all(&project).unwrap();
    let client = Client {
        data: temp.0.join("ember-data"),
        codex: temp.0.join("codex-home"),
        project: &project,
    };
    // Real work, work under an empty name, and work logged while this
    // computer's clock was three days ahead.
    let ahead = 3 * 24 * 60;
    write_log(
        &client,
        now() - 3_600,
        &[("game", 0, 20), ("", 22, 30), ("game", ahead, ahead + 10)],
    );
    // And a tool with a name longer than the server takes.
    let tool = "an-editor-with-quite-a-long-name-of-its-own";
    client.run(&["event", "human_edit", "--tool", tool]);
    std::thread::sleep(Duration::from_millis(1_200));
    client.run(&["event", "human_edit", "--tool", tool]);
    let out = client
        .command(&["login", "--server", &base], &project)
        .env("EMBER_TOKEN", signup["token"].as_str().unwrap())
        .output()
        .unwrap();
    assert!(out.status.success());

    client.run(&["sync"]);
    let profile = get_json(&base, "/api/users/ada");
    let names: Vec<&str> = profile["projects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["project"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"game"), "{profile}");
    // The log itself keeps every entry, the ones from the future too.
    client.run(&["verify"]);
    let total = profile["total_credited_secs"].as_i64().unwrap();
    assert!((1_200..2_400).contains(&total), "{profile}");
}

#[test]
fn a_long_folder_name_can_be_hidden_and_linked() {
    wait_out_midnight();
    let temp = Temp::new();
    let (_server, base) = start_server(&temp.0);
    let res = http()
        .post(format!("{base}/api/signup"))
        .send_json(json!({"username": "ada"}))
        .unwrap();
    let signup: Value = res.into_body().read_json().unwrap();
    // 40 characters, 120 bytes: a sync cuts it to the 100 the server takes.
    let long = "\u{30d7}".repeat(40);
    let project = temp.0.join(&long);
    std::fs::create_dir_all(&project).unwrap();
    let client = Client {
        data: temp.0.join("ember-data"),
        codex: temp.0.join("codex-home"),
        project: &project,
    };
    write_log(&client, now() - 3_600, &[(&long, 0, 20)]);
    let out = client
        .command(&["login", "--server", &base], &project)
        .env("EMBER_TOKEN", signup["token"].as_str().unwrap())
        .output()
        .unwrap();
    assert!(out.status.success());
    client.run(&["sync"]);
    client.run(&["link", "https://github.com/ada/game"]);
    client.run(&["private", "on"]);
    let (_, page) = get(&base, "/api/users/ada");
    assert!(!page.contains('\u{30d7}'), "{page}");
    assert!(page.contains("Private project"), "{page}");

    // A receipt can't carry the name, and says what to do about it.
    let out = client
        .command(&["receipt", "--submit", "--yes"], &project)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(said.contains("ember move --from OLD --to NEW"), "{said}");
    client.run(&["move", "--from", &long, "--to", "game"]);
    client.run(&["receipt", "--project", "game", "--submit", "--yes"]);
}
