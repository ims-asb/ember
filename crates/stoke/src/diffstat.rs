//! The size of a change, measured with git, for the events git and the command
//! line log. Only counts come out: lines added, lines removed, bytes changed.
//! No file name, path or line of code is kept in an event.
//!
//! For `stoke event human_edit` there is no hook to ask, so the working tree is
//! compared with how it looked at the last edit event: a fingerprint of
//! `git diff HEAD` (and of the untracked files' sizes) is kept in
//! `~/.stoke/worktree.json`. That file stays on your computer and is never synced.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use stoke_core::DiffStat;

use crate::store;

fn git(dir: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .ok()?;
    out.status.success().then_some(out.stdout)
}

/// Add up `git diff --numstat` output. Binary files (`-`) add no lines.
pub fn sum_numstat(text: &str) -> (u32, u32) {
    let (mut added, mut removed) = (0u32, 0u32);
    for line in text.lines() {
        let mut cols = line.split('\t');
        let a = cols.next().and_then(|c| c.parse::<u32>().ok());
        let r = cols.next().and_then(|c| c.parse::<u32>().ok());
        added = added.saturating_add(a.unwrap_or(0));
        removed = removed.saturating_add(r.unwrap_or(0));
    }
    (added, removed)
}

/// What the commit at HEAD changed, against its first parent. `None` when git
/// can't say.
pub fn commit_diff(dir: &Path) -> Option<DiffStat> {
    let args = |extra: &'static str| {
        [
            "diff-tree",
            "--root",
            "-r",
            "-m",
            "--first-parent",
            "--no-commit-id",
            extra,
            "HEAD",
        ]
    };
    let numstat = git(dir, &args("--numstat"))?;
    let (added, removed) = sum_numstat(&String::from_utf8_lossy(&numstat));
    // The patch's size stands for the bytes changed. Its text is never read.
    let bytes = git(dir, &args("-p")).map_or(0, |p| p.len() as u64);
    let files = numstat
        .split(|b| *b == b'\n')
        .filter(|l| !l.is_empty())
        .count() as u32;
    Some(DiffStat {
        added,
        removed,
        bytes,
        files,
        ..Default::default()
    })
}

/// How many files differ from HEAD (changed or untracked) in the repository
/// around `dir`. Only the count; `None` outside a repository.
pub fn changed_files(dir: &Path) -> Option<u32> {
    let changed = git(dir, &["diff", "HEAD", "--name-only"])?;
    let untracked = git(dir, &["ls-files", "-o", "--exclude-standard"])?;
    let count = |b: &[u8]| b.split(|c| *c == b'\n').filter(|l| !l.is_empty()).count();
    Some((count(&changed) + count(&untracked)) as u32)
}

/// How the working tree looked at one moment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Snapshot {
    added: u32,
    removed: u32,
    /// Size of `git diff HEAD`, plus the sizes of untracked files.
    bytes: u64,
    /// Hash of the diff and of the untracked files' names, sizes and times.
    fingerprint: String,
}

fn snapshot(dir: &Path) -> Option<Snapshot> {
    let numstat = git(dir, &["diff", "HEAD", "--numstat"])?;
    let (added, removed) = sum_numstat(&String::from_utf8_lossy(&numstat));
    let patch = git(dir, &["diff", "HEAD"])?;
    let untracked = git(dir, &["ls-files", "-o", "--exclude-standard", "-z"])?;
    let mut hash = Sha256::new();
    hash.update(&patch);
    let mut bytes = patch.len() as u64;
    for name in untracked.split(|b| *b == 0).filter(|n| !n.is_empty()) {
        let name = String::from_utf8_lossy(name);
        let meta = std::fs::metadata(dir.join(name.as_ref())).ok();
        let size = meta.as_ref().map_or(0, |m| m.len());
        let mtime = meta
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos());
        hash.update(format!("\0{name}\0{size}\0{mtime}"));
        bytes = bytes.saturating_add(size);
    }
    let fingerprint = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    Some(Snapshot {
        added,
        removed,
        bytes,
        fingerprint,
    })
}

/// How much changed between two snapshots. Unchanged is all zeros. A change
/// that kept the line counts (one line edited in place) counts as one line.
fn delta(before: &Snapshot, now: &Snapshot) -> DiffStat {
    if before.fingerprint == now.fingerprint {
        return DiffStat::default();
    }
    let added = now.added.abs_diff(before.added);
    let removed = now.removed.abs_diff(before.removed);
    DiffStat {
        added: if added + removed == 0 { 1 } else { added },
        removed,
        bytes: now.bytes.abs_diff(before.bytes).max(1),
        ..Default::default()
    }
}

fn state_path() -> Option<std::path::PathBuf> {
    store::data_dir().ok().map(|d| d.join("worktree.json"))
}

/// What changed in the repo around `dir` since the last time this was asked.
/// `None` the first time, outside a git repository, or when git fails: the
/// size is then unknown, not zero.
pub fn worktree_delta(dir: &Path) -> Option<DiffStat> {
    let state = state_path()?;
    if store::ensure_dir().is_err() {
        return None;
    }
    worktree_delta_with(dir, &state)
}

fn worktree_delta_with(dir: &Path, state: &Path) -> Option<DiffStat> {
    let root = String::from_utf8_lossy(&git(dir, &["rev-parse", "--show-toplevel"])?)
        .trim()
        .to_string();
    let now = snapshot(Path::new(&root))?;
    let mut all: BTreeMap<String, Snapshot> = std::fs::read_to_string(state)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let before = all.insert(root, now.clone());
    // Failing to save only means the next edit is unknown too.
    let _ = serde_json::to_string(&all).map(|t| store::write_private(state, &t));
    before.map(|b| delta(&b, &now))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numstat_is_summed_and_binary_files_add_nothing() {
        let text = "3\t1\tsrc/a.rs\n10\t0\tb.txt\n-\t-\timage.png\n";
        assert_eq!(sum_numstat(text), (13, 1));
        assert_eq!(sum_numstat(""), (0, 0));
    }

    fn snap(added: u32, removed: u32, bytes: u64, fp: &str) -> Snapshot {
        Snapshot {
            added,
            removed,
            bytes,
            fingerprint: fp.into(),
        }
    }

    #[test]
    fn an_unchanged_tree_is_zero_and_an_in_place_edit_is_one_line() {
        let a = snap(5, 2, 100, "x");
        assert_eq!(delta(&a, &a), DiffStat::default());
        assert_eq!(
            delta(&a, &snap(5, 2, 100, "y")),
            DiffStat {
                added: 1,
                removed: 0,
                bytes: 1,
                ..Default::default()
            }
        );
        assert_eq!(
            delta(&a, &snap(9, 2, 180, "z")),
            DiffStat {
                added: 4,
                removed: 0,
                bytes: 80,
                ..Default::default()
            }
        );
    }

    fn run(dir: &Path, args: &[&str]) {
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
        let dir =
            std::env::temp_dir().join(format!("stoke-diffstat-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        run(&dir, &["init", "-q"]);
        std::fs::write(dir.join("a.txt"), "one\ntwo\n").unwrap();
        run(&dir, &["add", "."]);
        run(&dir, &["commit", "-q", "-m", "first"]);
        dir
    }

    #[test]
    fn a_commit_is_measured_in_lines_and_bytes() {
        let dir = repo("commit");
        let first = commit_diff(&dir).unwrap();
        assert_eq!((first.added, first.removed), (2, 0));
        assert!(first.bytes > 0);
        std::fs::write(dir.join("a.txt"), "one\nTWO\nthree\n").unwrap();
        run(&dir, &["commit", "-qam", "second"]);
        let second = commit_diff(&dir).unwrap();
        assert_eq!((second.added, second.removed), (2, 1));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn outside_a_repo_there_is_no_diffstat() {
        let dir = std::env::temp_dir().join(format!("stoke-diffstat-none-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(commit_diff(&dir), None);
        assert_eq!(worktree_delta_with(&dir, &dir.join("s.json")), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_working_tree_is_compared_with_the_last_edit() {
        let dir = repo("tree");
        let state = dir.join(".git").join("stoke-test-state.json");
        // The first time there is nothing to compare with: unknown, not zero.
        assert_eq!(worktree_delta_with(&dir, &state), None);
        // Nothing changed (the cron case): a known zero.
        assert_eq!(worktree_delta_with(&dir, &state), Some(DiffStat::default()));
        // Three lines added.
        std::fs::write(dir.join("a.txt"), "one\ntwo\nx\ny\nz\n").unwrap();
        let d = worktree_delta_with(&dir, &state).unwrap();
        assert_eq!((d.added, d.removed), (3, 0));
        assert!(d.bytes > 0);
        // The same line edited again in place still counts as a change.
        std::fs::write(dir.join("a.txt"), "one\ntwo\nx\ny\nQ\n").unwrap();
        assert_eq!(worktree_delta_with(&dir, &state).unwrap().lines(), 1);
        assert_eq!(worktree_delta_with(&dir, &state), Some(DiffStat::default()));
        // A new untracked file is a change too.
        std::fs::write(dir.join("new.txt"), "hello world\n").unwrap();
        assert!(worktree_delta_with(&dir, &state).unwrap().lines() >= 1);
        // The state holds counts and a hash, never file names or content.
        let saved = std::fs::read_to_string(&state).unwrap();
        assert!(!saved.contains("a.txt") && !saved.contains("hello"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
