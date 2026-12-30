// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember exclude ~/work` keeps every project inside `~/work` out, whichever way
//! the work reaches Ember: a hook that runs in another folder, or a session read
//! from the tool's own files.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

struct Rig(PathBuf);

impl Rig {
    fn new(name: &str) -> Rig {
        let dir = std::env::temp_dir().join(format!("ember-excl-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for d in ["work/client-a", "work/repo/.git", "other", "codex/sessions"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        Rig(dir.canonicalize().unwrap())
    }

    fn ember(&self, args: &[&str], stdin: &str) -> String {
        let mut child = Command::new(env!("CARGO_BIN_EXE_ember"))
            .args(args)
            .current_dir(self.0.join("other"))
            .env("EMBER_DIR", self.0.join("ember"))
            .env("HOME", &self.0)
            .env("USERPROFILE", &self.0)
            .env("CODEX_HOME", self.0.join("codex"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(stdin.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    /// One prompt in `folder` with each of three tools: a hook that names the
    /// folder in its payload (twice), and a Codex session.
    fn work_in(&self, folder: &Path, session: &str) {
        let claude = serde_json::json!({ "hook_event_name": "UserPromptSubmit",
            "session_id": session, "cwd": folder, "prompt": "add a login page please" });
        self.ember(&["hook", "claude-code"], &claude.to_string());
        let cursor = serde_json::json!({ "hook_event_name": "beforeSubmitPrompt",
            "workspace_roots": [folder], "prompt": "make the button blue" });
        self.ember(&["hook", "cursor"], &cursor.to_string());
        let ts = |ago: i64| {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs() as i64;
            ember_core::utc_rfc3339(now - ago)
        };
        let lines = [
            serde_json::json!({ "timestamp": ts(3), "type": "session_meta",
                "payload": { "id": session, "cwd": folder, "source": "cli" } }),
            serde_json::json!({ "timestamp": ts(2), "type": "event_msg",
                "payload": { "type": "user_message", "message": "write tests for it" } }),
        ];
        std::fs::write(
            self.0
                .join(format!("codex/sessions/rollout-{session}.jsonl")),
            format!("{}\n{}\n", lines[0], lines[1]),
        )
        .unwrap();
        self.ember(&["report"], "");
    }

    /// `project tool` of every event logged.
    fn logged(&self) -> Vec<String> {
        let text = std::fs::read_to_string(self.0.join("ember/ledger.jsonl")).unwrap_or_default();
        text.lines()
            .map(|l| {
                let v: serde_json::Value = serde_json::from_str(l).unwrap();
                let text = |k: &str| {
                    v.get(k)
                        .or_else(|| v["event"].get(k))
                        .and_then(|x| x.as_str())
                        .unwrap()
                };
                format!("{} {}", text("project"), text("tool"))
            })
            .collect()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_project_inside_an_excluded_folder_is_not_recorded() {
    let r = Rig::new("inside");
    let work = r.0.join("work");
    r.ember(&["exclude", work.to_str().unwrap()], "");
    r.work_in(&work.join("client-a"), "s1");
    r.work_in(&work.join("repo"), "s2");
    assert_eq!(r.logged(), Vec::<String>::new());

    // Only that folder: work next to it, and in it once it is included, counts.
    let tools = ["claude-code", "cursor", "codex"];
    r.work_in(&r.0.join("other"), "s3");
    let mut want: Vec<_> = tools.iter().map(|t| format!("other {t}")).collect();
    assert_eq!(r.logged(), want);
    r.ember(&["include", work.to_str().unwrap()], "");
    r.work_in(&work.join("repo"), "s4");
    want.extend(tools.iter().map(|t| format!("repo {t}")));
    assert_eq!(r.logged(), want);
}

#[cfg(unix)]
#[test]
fn a_link_into_an_excluded_folder_is_seen_through() {
    let r = Rig::new("link");
    let work = r.0.join("work");
    std::os::unix::fs::symlink(work.join("client-a"), r.0.join("a")).unwrap();
    r.ember(&["exclude", work.to_str().unwrap()], "");
    r.work_in(&r.0.join("a"), "s1");
    assert_eq!(r.logged(), Vec::<String>::new());
}
