// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember map` through the real binary and real git, on a project where the time
//! on each file is known to the second.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::{Command, Output};

use ember_core::{DiffStat, Entry, Event, EventKind, PromptStats};

struct Home {
    dir: PathBuf,
    now: i64,
    events: Vec<Event>,
    session: String,
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Home {
    fn new(name: &str) -> Home {
        let dir = std::env::temp_dir().join(format!("ember-map-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("game/src")).unwrap();
        let home = Home {
            dir: dir.canonicalize().unwrap(),
            now: 1_796_000_000,
            events: Vec::new(),
            session: String::new(),
        };
        home.git(&["init", "-q"]);
        home.git(&["config", "user.name", "Me"]);
        home.git(&["config", "user.email", "me@example.com"]);
        home
    }

    fn command(&self, program: &str) -> Command {
        let mut c = Command::new(program);
        c.env("HOME", &self.dir)
            .env("USERPROFILE", &self.dir)
            .env("EMBER_DIR", self.dir.join("data"))
            .env("EMBER_AUTO_SYNC", "0")
            .env("CODEX_HOME", self.dir.join("codex"))
            .env("GIT_CONFIG_GLOBAL", self.dir.join("gitconfig"))
            .env("GIT_COMMITTER_DATE", format!("@{} +0000", self.now))
            .env("GIT_AUTHOR_DATE", format!("@{} +0000", self.now))
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("XDG_CONFIG_HOME")
            .current_dir(self.dir.join("game"));
        c
    }

    fn git(&self, args: &[&str]) {
        let out = self.command("git").args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
    }

    fn log(&mut self, after: i64, tool: &str, kind: EventKind) {
        self.now += after;
        let diff = (kind == EventKind::HumanEdit).then(|| DiffStat {
            added: 5 + self.events.len() as u32,
            bytes: 100,
            ..Default::default()
        });
        self.events.push(Event {
            ts: self.now,
            project: "game".into(),
            tool: tool.into(),
            kind,
            diff,
            session: None,
        });
    }

    fn edit(&mut self, after: i64) {
        self.log(after, "vscode", EventKind::HumanEdit);
    }

    /// A prompt, and Claude changing `files` 10 s later.
    fn prompt(&mut self, after: i64, files: &[&str]) {
        let text = "make the start button bigger and move it to the left please";
        self.log(
            after,
            "claude-code",
            EventKind::Prompt(PromptStats::from_text(text)),
        );
        for f in files {
            let line = serde_json::json!({"type": "assistant",
                "timestamp": ember_core::utc_rfc3339(self.now + 10),
                "message": {"content": [{"type": "tool_use", "name": "Edit",
                    "input": {"file_path": self.dir.join("game").join(f), "new_string": "secret"}}]}});
            self.session += &format!("{line}\n");
        }
        self.log(20, "claude-code", EventKind::AgentStop);
    }

    fn write(&self, file: &str, lines: std::ops::Range<u32>) {
        let text: String = lines.map(|n| format!("let line{n} = {n};\n")).collect();
        std::fs::write(self.dir.join("game").join(file), text).unwrap();
    }

    /// Commits everything, `after` seconds from now.
    fn commit(&mut self, after: i64, message: &str) {
        self.log(after, "git", EventKind::Commit);
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
    }

    fn save(&self) {
        let mut text = String::new();
        let mut last: Option<Entry> = None;
        for e in &self.events {
            let entry = Entry::next(last.as_ref(), e.clone());
            text += &format!("{}\n", serde_json::to_string(&entry).unwrap());
            last = Some(entry);
        }
        std::fs::create_dir_all(self.dir.join("data")).unwrap();
        std::fs::write(self.dir.join("data/ledger.jsonl"), text).unwrap();
        let sessions = self.dir.join(".claude/projects/game");
        std::fs::create_dir_all(&sessions).unwrap();
        std::fs::write(sessions.join("s.jsonl"), &self.session).unwrap();
    }

    fn run(&self, args: &[&str]) -> Output {
        let mut c = self.command(env!("CARGO_BIN_EXE_ember"));
        c.args(args).output().unwrap()
    }

    fn ember(&self, args: &[&str]) -> String {
        let out = self.run(args);
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(out.status.success(), "{args:?}: {out:?}");
        text
    }

    /// Seconds and percent still there for each file on the page, and the page.
    fn page(&self) -> (BTreeMap<String, (i64, i64)>, String) {
        let to = self.dir.join("map.html");
        self.ember(&["map", "--web", "--out", to.to_str().unwrap()]);
        let html = std::fs::read_to_string(&to).unwrap();
        let mut files = BTreeMap::new();
        for part in html.split("<details class=file").skip(1) {
            let number = |key: &str| -> i64 {
                let from = part.split_once(key).unwrap().1;
                let digits: String = from.chars().take_while(char::is_ascii_digit).collect();
                digits.parse().unwrap()
            };
            let name = part.split_once("class=name>").unwrap().1;
            let name = name.split_once("</span>").unwrap().0;
            files.insert(
                name.to_string(),
                (number("data-secs="), number("data-kept=")),
            );
        }
        (files, html)
    }
}

#[test]
fn known_seconds_land_on_the_right_files() {
    let mut h = Home::new("known");
    // 90 s by hand in one commit: a third in `a`, the rest in `b`. The lock file
    // gets nothing, however long it is.
    h.edit(0);
    h.edit(60);
    h.write("src/a.js", 0..10);
    h.write("src/b.js", 0..20);
    h.write("package-lock.json", 0..900);
    h.commit(30, "<b>Start</b>");
    // `a` gets a new name, and nothing of it changes.
    h.git(&["mv", "src/a.js", "src/player.js"]);
    h.commit(3_000, "Rename");
    // Someone else's big commit in between: not your time.
    h.write("src/theirs.js", 0..200);
    h.git(&["add", "-A"]);
    h.now += 5;
    h.git(&[
        "-c",
        "user.name=Sam",
        "-c",
        "user.email=sam@example.com",
        "commit",
        "-q",
        "-m",
        "Theirs",
    ]);
    // A prompt for `b`, which rewrites half of it, and one for a file that isn't
    // committed. Each has 40 s before it.
    h.now += 50_000;
    h.edit(0);
    h.prompt(40, &["src/b.js"]);
    h.write("src/b.js", 10..30);
    h.commit(10, "New b");
    h.now += 50_000;
    h.edit(0);
    h.prompt(40, &["src/new.js"]);
    h.save();

    let whole: i64 = {
        let why = ember_core::explain(&h.events, Default::default());
        why.iter().map(|w| w.earned).sum()
    };
    let (files, html) = h.page();
    // 30 s: untouched since, under its new name. 60 s, half of it rewritten, then
    // 40 s before the prompt and 10 s up to the commit, all still there. The 20 s that
    // Claude worked are nobody's.
    assert_eq!(files["src/player.js"], (30, 100), "{files:?}");
    assert_eq!(files["src/b.js"], (60 + 40 + 10, 72), "{files:?}");
    assert_eq!(files.len(), 2, "{files:?}");
    assert_eq!(whole, 30 + 110 + 40);
    assert!(html.contains("Not in a commit<td>&lt;1m"), "{html}");
    assert!(html.contains("Commits by 1 other person are left out"));
    // Text from git stays text, and no code is on the page.
    assert!(html.contains("&lt;b&gt;Start&lt;/b&gt;") && !html.contains("<b>Start"));
    assert!(!html.contains("line12") && !html.contains("secret"));

    let text = h.ember(&["map"]);
    assert!(text.starts_with("game: 3m of your time"), "{text}");
    assert!(
        text.contains("src/b.js") && text.contains("not in a commit"),
        "{text}"
    );
    assert!(
        !text.contains("theirs") && !text.contains("package-lock"),
        "{text}"
    );

    // One file, from a folder inside the project.
    let mut c = h.command(env!("CARGO_BIN_EXE_ember"));
    c.current_dir(h.dir.join("game/src"));
    let out = c.args(["map", "b.js"]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(text.starts_with("src/b.js: 1m of your time"), "{text}");
    assert!(
        text.contains("<b>Start</b>") && text.contains("let line10 = 10;"),
        "{text}"
    );
    assert!(text.contains("New b"), "{text}");
}

#[test]
fn it_changes_nothing_and_says_what_is_missing() {
    let mut h = Home::new("nothing");
    let err = |args: &[&str], h: &Home| {
        let out = h.run(args);
        assert!(!out.status.success(), "{args:?}");
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    assert!(err(&["map"], &h).contains("no time for `game`"));
    h.edit(0);
    h.edit(60);
    h.save();
    assert!(err(&["map"], &h).contains("no commits here yet"));
    h.write("a.js", 0..3);
    h.commit(30, "Start");
    h.save();
    let log = std::fs::read(h.dir.join("data/ledger.jsonl")).unwrap();
    h.ember(&["map"]);
    h.ember(&["map", "a.js"]);
    assert!(!h.dir.join("data/map.html").exists());
    assert_eq!(std::fs::read(h.dir.join("data/ledger.jsonl")).unwrap(), log);
    assert!(err(&["map", "nope.js"], &h).contains("isn't one file"));
    assert!(err(&["map", "--out", "x.html"], &h).contains("goes with --web"));
    assert!(err(&["map", "a.js", "--web"], &h).contains("leave out the file"));
    assert!(err(&["map", "--project", "other"], &h).contains("no time for `other`"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let to = h.dir.join("m.html");
        h.ember(&["map", "--web", "--out", to.to_str().unwrap()]);
        let mode = std::fs::metadata(&to).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    // Outside git.
    let out = h
        .command(env!("CARGO_BIN_EXE_ember"))
        .current_dir(&h.dir)
        .arg("map")
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&out.stderr).contains("it needs git"));
}
