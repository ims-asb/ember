//! `ember lookback` through the real binary: it shows hours from before Ember,
//! and they never get into anything that is made from the log.

use std::path::{Path, PathBuf};
use std::process::Command;

struct Home(PathBuf);

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const PROMPT: &str = "make the start button bigger and move it to the left please";

impl Home {
    /// A computer where you used Claude Code in `game`, a prompt a minute,
    /// starting `ago` seconds ago.
    fn new(name: &str, ago: i64, prompts: i64) -> Home {
        let home =
            std::env::temp_dir().join(format!("ember-lookback-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join("game")).unwrap();
        let home = Home(home);
        home.session("game", ago, prompts);
        home
    }

    fn session(&self, project: &str, ago: i64, prompts: i64) {
        let dir = self.0.join(".claude/projects").join(project);
        std::fs::create_dir_all(&dir).unwrap();
        let cwd = self.0.join(project);
        let start = ember::store::now() - ago;
        let mut text = String::new();
        for i in 0..prompts {
            let time = |s: i64| ember_core::utc_rfc3339(start + i * 60 + s);
            let you = serde_json::json!({"type": "user", "timestamp": time(0), "cwd": cwd,
                "message": {"role": "user", "content": PROMPT}});
            let ai = serde_json::json!({"type": "assistant", "timestamp": time(10), "cwd": cwd,
                "message": {"content": [], "stop_reason": "end_turn"}});
            text += &format!("{you}\n{ai}\n");
        }
        std::fs::write(dir.join("s.jsonl"), text).unwrap();
    }

    fn command(&self, program: &str) -> Command {
        let mut c = Command::new(program);
        c.env("HOME", &self.0)
            .env("USERPROFILE", &self.0)
            .env("EMBER_DIR", self.0.join("data"))
            .env("EMBER_AUTO_SYNC", "0")
            .env("CODEX_HOME", self.0.join("codex"))
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("XDG_CONFIG_HOME")
            .current_dir(&self.0);
        c
    }

    fn ember(&self, args: &[&str]) -> String {
        let out = self
            .command(env!("CARGO_BIN_EXE_ember"))
            .args(args)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{args:?}: {text}{err}");
        text
    }

    fn git(&self, dir: &Path, args: &[&str], at: i64) {
        let date = format!("@{at} +0000");
        let out = self
            .command("git")
            .current_dir(dir)
            .args(args)
            .env("GIT_COMMITTER_DATE", &date)
            .env("GIT_AUTHOR_DATE", &date)
            .env("GIT_CONFIG_GLOBAL", self.0.join("gitconfig"))
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
    }

    /// Everything in Ember's folder.
    fn data(&self) -> Vec<(PathBuf, Vec<u8>)> {
        let Ok(read) = std::fs::read_dir(self.0.join("data")) else {
            return Vec::new();
        };
        let mut all: Vec<_> = read
            .flatten()
            .map(|e| (e.path(), std::fs::read(e.path()).unwrap_or_default()))
            .collect();
        all.sort();
        all
    }
}

/// The line of a project: its time and prompts.
fn row(text: &str, project: &str) -> Option<(String, String)> {
    let line = text.lines().find(|l| l.starts_with(project))?;
    let words: Vec<&str> = line.split_whitespace().collect();
    Some((words[1].to_string(), words.last()?.to_string()))
}

#[test]
fn it_shows_hours_from_before_and_changes_nothing() {
    // The first 3 prompts after another earn 50 s, the rest 15 s (rule 8).
    let home = Home::new("shows", 3_000, 9);
    let before = home.data();
    let text = home.ember(&["lookback"]);
    assert!(
        text.starts_with("From before Ember, not verified"),
        "{text}"
    );
    assert_eq!(row(&text, "game").unwrap().1, "9", "{text}");
    assert!(!text.contains("button"), "{text}");
    assert_eq!(home.data(), before, "it wrote something");

    // None of it in what is made from the log.
    home.ember(&["event", "human_edit", "--project", "other"]);
    std::thread::sleep(std::time::Duration::from_millis(1_100));
    home.ember(&["event", "human_edit", "--project", "other"]);
    let log = home.data();
    assert!(!row(&home.ember(&["lookback"]), "game")
        .unwrap()
        .0
        .is_empty());
    assert_eq!(home.data(), log, "it wrote something");
    for args in [
        &["report"][..],
        &["export"],
        &["recap"],
        &["receipt", "--project", "other"],
    ] {
        assert!(!home.ember(args).contains("game"), "{args:?}");
    }
}

#[test]
fn it_stops_where_the_log_starts() {
    let home = Home::new("stops", 600, 3);
    home.ember(&["event", "human_edit", "--project", "game"]);
    // After Ember's first event, these files are not read for time.
    home.session("later", -60, 3);
    let text = home.ember(&["lookback"]);
    assert!(row(&text, "game").is_some(), "{text}");
    assert!(row(&text, "later").is_none(), "{text}");
}

#[test]
fn excluded_folders_stay_out() {
    let home = Home::new("excluded", 3_000, 5);
    std::fs::create_dir_all(home.0.join("diary")).unwrap();
    home.session("diary", 2_000, 5);
    assert!(row(&home.ember(&["lookback"]), "diary").is_some());
    let diary = home.0.join("diary");
    home.ember(&["exclude", diary.to_str().unwrap()]);
    let text = home.ember(&["lookback"]);
    assert!(row(&text, "diary").is_none(), "{text}");
    assert!(row(&text, "game").is_some(), "{text}");
}

#[test]
fn your_own_commits_count_and_an_ais_do_not() {
    let home = Home::new("commits", 3_000, 2);
    let start = ember::store::now() - 3_000;
    let game = home.0.join("game");
    let time = |home: &Home| row(&home.ember(&["lookback"]), "game").unwrap().0;
    assert_eq!(time(&home), "<1m");
    home.git(&game, &["init", "-q"], start);
    home.git(&game, &["config", "user.email", "me@example.com"], start);
    home.git(&game, &["config", "user.name", "Me"], start);
    let commit = |message: &str, at: i64| {
        std::fs::write(game.join("a.txt"), format!("{message}\n")).unwrap();
        home.git(&game, &["add", "a.txt"], at);
        home.git(&game, &["commit", "-q", "-m", message], at);
    };
    // 2 minutes after the last answer.
    let ai = "Fix\n\nCo-Authored-By: Claude <noreply@anthropic.com>";
    commit(ai, start + 190);
    assert_eq!(time(&home), "<1m");
    commit("Bigger button", start + 190);
    assert_eq!(time(&home), "2m");
}

#[test]
fn setup_mentions_it_until_ember_has_a_log_of_its_own() {
    let home = Home::new("setup", 3_000, 40);
    let text = home.ember(&["setup", "--yes"]);
    let line = "`ember lookback` shows it.";
    assert!(text.contains("Before Ember: "), "{text}");
    assert!(
        text.contains("(not verified)") && text.contains(line),
        "{text}"
    );
    home.ember(&["event", "human_edit", "--project", "game"]);
    assert!(!home.ember(&["setup", "--yes"]).contains(line));
}
