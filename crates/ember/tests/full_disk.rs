// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! A disk that fills up, or a computer that goes off, while Ember writes. The
//! real binary runs where no file can grow past a size, so a longer write is
//! cut off half way, as on a full disk.
#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

const EMBER: &str = env!("CARGO_BIN_EXE_ember");

struct Temp(PathBuf);

impl Temp {
    fn new(tag: &str) -> Temp {
        let dir = std::env::temp_dir().join(format!("ember-full-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("game")).unwrap();
        Temp(dir)
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.0.join("data/ledger.jsonl")).unwrap_or_default()
    }

    /// `ember <args>`, with files kept under `limit` blocks of 512 bytes.
    fn ember(&self, args: &str, limit: Option<u64>) -> Output {
        let limit = limit.map_or("unlimited".into(), |l| l.to_string());
        Command::new("sh")
            .args([
                "-c",
                &format!("trap '' XFSZ; ulimit -f {limit}; '{EMBER}' {args}"),
            ])
            .env("HOME", &self.0)
            .env("EMBER_DIR", self.0.join("data"))
            .env("CODEX_HOME", self.0.join("codex"))
            .env("EMBER_AUTO_SYNC", "0")
            .current_dir(self.0.join("game"))
            .output()
            .unwrap()
    }

    fn ok(&self, args: &str) -> String {
        let out = self.ember(args, None);
        let said = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(
            out.status.success(),
            "ember {args}: {said}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        said
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn tracking_goes_on_after_the_disk_was_full() {
    let t = Temp::new("log");
    // Up to the last entry that fits in 2 KB, then one that doesn't.
    let mut added = 0;
    while t.ember("event human_edit", Some(4)).status.success() {
        added += 1;
        assert!(added < 50);
    }
    assert!(added > 0);
    assert_eq!(t.log().lines().count(), added);
    assert!(t.log().ends_with('\n'));
    t.ok("event human_edit");
    assert!(t.ok("verify").contains(&format!("{} entries", added + 1)));
}

#[test]
fn a_line_cut_off_by_a_power_cut_is_dropped() {
    let t = Temp::new("cut");
    t.ok("event human_edit");
    t.ok("event human_edit");
    let log = t.0.join("data/ledger.jsonl");
    let whole = t.log();
    let last = whole.lines().last().unwrap();
    // Cut in the entry, right before its line break, in the middle of a
    // character, and the zeros some disks leave.
    let mut tails: Vec<Vec<u8>> = vec![last.as_bytes()[..90].to_vec(), vec![0; 300]];
    tails.push([&last.as_bytes()[..90], &[0xe3]].concat());
    for tail in tails {
        std::fs::write(&log, [whole.as_bytes(), &tail].concat()).unwrap();
        assert!(t.ok("verify").contains("2 entries"));
        t.ok("event human_edit");
        assert!(t.ok("verify").contains("3 entries"));
    }
    std::fs::write(&log, whole.trim_end()).unwrap();
    t.ok("event human_edit");
    assert!(t.ok("verify").contains("3 entries"));
    // A whole line that isn't an entry is damage, not a cut: it stays an error.
    std::fs::write(&log, whole.clone() + "{\"seq\":2}\n").unwrap();
    assert!(!t.ember("verify", None).status.success());
    assert!(!t.ember("event human_edit", None).status.success());
}

fn codex_session(dir: &Path, name: &str, ts: i64) {
    let at = ember_core::utc_date(ts);
    let secs = ts.rem_euclid(86_400);
    let time = |s: i64| {
        format!(
            "{at}T{:02}:{:02}:{:02}Z",
            s / 3600 % 24,
            s / 60 % 60,
            s % 60
        )
    };
    let text = format!(
        "{{\"timestamp\":\"{0}\",\"type\":\"session_meta\",\"payload\":{{\"cwd\":\"/w/game\",\"source\":\"cli\"}}}}\n\
         {{\"timestamp\":\"{0}\",\"type\":\"event_msg\",\"payload\":{{\"type\":\"user_message\",\"message\":\"fix it\"}}}}\n",
        time(secs)
    );
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join(format!("rollout-{name}.jsonl")), text).unwrap();
}

#[test]
fn codex_prompts_are_not_added_twice_after_the_disk_was_full() {
    let t = Temp::new("codex");
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let dir = t.0.join("codex/sessions");
    // Sessions too old to log, so the notes on what was read are what's big.
    for i in 0..60 {
        codex_session(&dir, &format!("old-{i}"), now - 90 * 86_400);
    }
    codex_session(&dir, "new-1", now - 600);
    t.ok("import");
    let prompts = || t.log().matches("\"tool\":\"codex\"").count();
    assert_eq!(prompts(), 1);
    codex_session(&dir, "new-2", now - 300);
    let notes = std::fs::metadata(t.0.join("data/codex.json"))
        .unwrap()
        .len();
    assert!(notes > 4096 && t.log().len() < 2048);
    // Room for the log, not for the notes.
    t.ember("import", Some(8));
    t.ok("import");
    assert_eq!(prompts(), 2);
}
