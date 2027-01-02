// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Deciding whether a commit seen by the git hook was really made by a person.
//!
//! The hook can't know who ran `git commit`, so we look at the commit itself:
//! empty commits earn nothing, and commits with an AI co-author trailer are the
//! agent's work. Only the message trailer is looked at here and nothing is stored.

use std::path::Path;
use std::process::Command;

#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    /// A normal commit: log it as the person's.
    Human,
    /// An AI tool co-authored it: log it as agent work.
    Agent,
    /// Nothing changed in it: log nothing.
    Empty,
}

/// Names that show up in the trailers of AI-made commits.
const AI_NAMES: &[&str] = &[
    "claude",
    "anthropic",
    "copilot",
    "cursor",
    "codex",
    "openai",
    "devin",
    "gemini",
    "qwen",
    "aider",
];

/// Whether a commit message has a `Co-Authored-By` trailer naming an AI.
pub fn names_ai(message: &str) -> bool {
    message.lines().any(|line| {
        let line = line.trim().to_lowercase();
        line.starts_with("co-authored-by:") && AI_NAMES.iter().any(|n| line.contains(n))
    })
}

pub(crate) fn run_git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Look at HEAD in `dir`. If git can't be asked, assume a normal commit.
pub fn judge_head(dir: &Path) -> Verdict {
    // The changed files against the first parent (or against nothing for the first commit).
    let changed = run_git(
        dir,
        &[
            "diff-tree",
            "--root",
            "-r",
            "-m",
            "--first-parent",
            "--name-only",
            "--no-commit-id",
            "HEAD",
        ],
    );
    if matches!(&changed, Some(files) if files.trim().is_empty()) {
        return Verdict::Empty;
    }
    match run_git(dir, &["show", "-s", "--format=%B", "HEAD"]) {
        Some(message) if names_ai(&message) => Verdict::Agent,
        _ => Verdict::Human,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spots_ai_trailers() {
        assert!(names_ai(
            "Fix bug\n\nCo-Authored-By: Claude Opus <noreply@anthropic.com>"
        ));
        assert!(names_ai(
            "x\n\nco-authored-by: Copilot <copilot@github.com>"
        ));
        assert!(names_ai(
            "x\n\nCo-authored-by: Cursor Agent <cursor@cursor.com>"
        ));
        assert!(names_ai("x\n\nCo-Authored-By: Gemini <gemini@google.com>"));
        assert!(names_ai("x\n\nCo-Authored-By: Devin <devin@cognition.ai>"));
        assert!(!names_ai(
            "Fix bug\n\nCo-Authored-By: Sam <sam@example.com>"
        ));
        // Only a trailer counts, not talk about an AI in the message.
        assert!(!names_ai("Ask claude to fix the copilot bug"));
    }

    fn git(dir: &Path, args: &[&str]) {
        let ok = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=T", "-c", "user.email=t@example.com"])
            .args(args)
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?} failed");
    }

    fn repo(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ember-commits-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q"]);
        dir
    }

    #[test]
    fn judges_real_commits() {
        let dir = repo("real");
        std::fs::write(dir.join("a.txt"), "one").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-q", "-m", "first"]);
        assert_eq!(judge_head(&dir), Verdict::Human);

        git(&dir, &["commit", "-q", "--allow-empty", "-m", "nothing"]);
        assert_eq!(judge_head(&dir), Verdict::Empty);

        std::fs::write(dir.join("a.txt"), "two").unwrap();
        git(&dir, &["add", "."]);
        git(
            &dir,
            &[
                "commit",
                "-q",
                "-m",
                "ai\n\nCo-Authored-By: Claude <noreply@anthropic.com>",
            ],
        );
        assert_eq!(judge_head(&dir), Verdict::Agent);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_empty_first_commit_is_empty() {
        let dir = repo("root");
        git(&dir, &["commit", "-q", "--allow-empty", "-m", "start"]);
        assert_eq!(judge_head(&dir), Verdict::Empty);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn not_a_repo_means_a_normal_commit() {
        let dir = std::env::temp_dir().join(format!("ember-commits-none-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(judge_head(&dir), Verdict::Human);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
