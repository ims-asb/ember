// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! The auto-journal: a devlog draft written from what Ember already knows.
//!
//! The draft is built only from local data (credited time, prompt counts and your
//! git commit messages) and saved on your computer for you to edit. Nothing here
//! is uploaded.

use std::path::{Path, PathBuf};
use std::process::Command;

pub use ember_core::utc_date;
use ember_core::ProjectTotals;

/// Everything a draft is made from.
pub struct DraftInput<'a> {
    pub project: &'a str,
    pub date: &'a str,
    pub hours: i64,
    pub totals: ProjectTotals,
    pub commits: &'a [String],
}

/// Render a devlog draft as Markdown.
pub fn render(input: &DraftInput) -> String {
    let t = input.totals;
    let mut out = format!("# Devlog: {} ({})\n\n", input.project, input.date);

    out.push_str(&format!(
        "**Time:** {} of my own work in the last {} hours",
        long_duration(t.credited),
        input.hours
    ));
    if t.inferred > 0 {
        out.push_str(&format!(
            ", including {} reading and testing what the AI made",
            long_duration(t.inferred)
        ));
    }
    out.push_str(".\n");
    if t.agent_alone > 0 {
        out.push_str(&format!(
            "The AI also worked on its own for {}, which Ember doesn't count.\n",
            long_duration(t.agent_alone)
        ));
    }
    if t.prompts > 0 {
        out.push_str(&format!("**Prompts:** {}", t.prompts));
        if t.generic_prompts > 0 {
            out.push_str(&format!(
                " ({} of them quick ones like \"continue\")",
                t.generic_prompts
            ));
        }
        out.push_str(".\n");
    }

    out.push_str("\n## What I did\n\n");
    if input.commits.is_empty() {
        out.push_str("- _No commits yet. What did you build or try?_\n");
    } else {
        for c in input.commits {
            out.push_str(&format!("- {c}\n"));
        }
    }

    out.push_str("\n## What was hard\n\n");
    let commits = input.commits.len() as u32;
    if t.prompts >= 8 && t.prompts > commits.max(1) * 6 {
        out.push_str(&format!(
            "- _Lots of back-and-forth ({} prompts for {} commit{}). What were you stuck on, and what finally worked?_\n",
            t.prompts,
            commits,
            if commits == 1 { "" } else { "s" }
        ));
    }
    if t.generic_prompts * 3 > t.prompts.max(1) {
        out.push_str("- _Many quick \"continue\" prompts. Did you let the AI drive for a while? What did you check yourself?_\n");
    }
    out.push_str("- _What broke, what did you try, what did you learn?_\n");

    out.push_str("\n## Next\n\n- _What will you do next session?_\n");
    out.push_str("\n<!-- Drafted by Ember from your local data. Edit freely before posting. -->\n");
    out
}

fn long_duration(secs: i64) -> String {
    let m = secs / 60;
    match (m / 60, m % 60) {
        (0, 0) => "under a minute".to_string(),
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

/// Commit subjects in `repo` since `since` (unix seconds), oldest first.
/// Returns an empty list when `repo` is not a git repository or git is missing.
pub fn commits_since(repo: &Path, since: i64) -> Vec<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["log", "--reverse", "--no-merges", "--pretty=%s"])
        .arg(format!("--since=@{since}"))
        .output();
    match out {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout)
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(String::from)
            .collect(),
        _ => Vec::new(),
    }
}

/// Commits made in `[from, to]` (committer time), oldest first, for a receipt.
pub fn commits_between(repo: &Path, from: i64, to: i64) -> Vec<ember_core::receipt::Commit> {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args([
            "log",
            "--reverse",
            "--no-merges",
            "--pretty=%H%x09%ct%x09%s",
        ])
        .arg(format!("--since=@{from}"))
        .arg(format!("--until=@{to}"))
        .output();
    match out {
        Ok(o) if o.status.success() => parse_commits(&String::from_utf8_lossy(&o.stdout)),
        _ => Vec::new(),
    }
}

fn parse_commits(text: &str) -> Vec<ember_core::receipt::Commit> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, '\t');
            let hash = parts.next()?.trim();
            let time = parts.next()?.trim().parse().ok()?;
            let subject = parts.next().unwrap_or("").trim();
            (hash.len() >= 7).then(|| ember_core::receipt::Commit {
                hash: hash.to_string(),
                time,
                subject: subject.to_string(),
            })
        })
        .collect()
}

/// A free file name for today's draft: `<dir>/<date>.md`, then `<date>-2.md`, ...
pub fn draft_path(dir: &Path, date: &str) -> PathBuf {
    let first = dir.join(format!("{date}.md"));
    if !first.exists() {
        return first;
    }
    (2..)
        .map(|n| dir.join(format!("{date}-{n}.md")))
        .find(|p| !p.exists())
        .expect("some file name is free")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn totals(
        credited: i64,
        inferred: i64,
        alone: i64,
        prompts: u32,
        generic: u32,
    ) -> ProjectTotals {
        ProjectTotals {
            credited,
            inferred,
            agent_alone: alone,
            prompts,
            generic_prompts: generic,
        }
    }

    #[test]
    fn draft_has_time_commits_and_questions() {
        let commits = vec![
            "Add double jump".to_string(),
            "Fix wall clipping".to_string(),
        ];
        let md = render(&DraftInput {
            project: "my-game",
            date: "2026-12-04",
            hours: 24,
            totals: totals(4320, 1440, 7380, 41, 3),
            commits: &commits,
        });
        assert!(md.starts_with("# Devlog: my-game (2026-12-04)"));
        assert!(md.contains("1 h 12 min of my own work"));
        assert!(md.contains("24 min reading and testing"));
        assert!(md.contains("2 h 3 min, which Ember doesn't count"));
        assert!(md.contains("**Prompts:** 41 (3 of them"));
        assert!(md.contains("- Add double jump\n- Fix wall clipping"));
        assert!(md.contains("41 prompts for 2 commits"));
    }

    #[test]
    fn empty_day_still_gives_prompts_to_fill_in() {
        let md = render(&DraftInput {
            project: "p",
            date: "2026-12-04",
            hours: 24,
            totals: totals(30, 0, 0, 0, 0),
            commits: &[],
        });
        assert!(md.contains("under a minute"));
        assert!(md.contains("No commits yet"));
        assert!(!md.contains("Prompts:"));
        assert!(!md.contains("doesn't count"));
    }

    #[test]
    fn lots_of_continues_are_noticed() {
        let md = render(&DraftInput {
            project: "p",
            date: "d",
            hours: 24,
            totals: totals(600, 0, 0, 9, 6),
            commits: &[],
        });
        assert!(md.contains("Many quick \"continue\" prompts"));
    }

    #[test]
    fn draft_paths_never_overwrite() {
        let dir = std::env::temp_dir().join(format!("ember-journal-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = draft_path(&dir, "2026-12-04");
        assert!(a.ends_with("2026-12-04.md"));
        std::fs::write(&a, "x").unwrap();
        assert!(draft_path(&dir, "2026-12-04").ends_with("2026-12-04-2.md"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn commit_lines_parse() {
        let c = parse_commits("abc1234def\t1700000000\tAdd jump\tand tabs\nbad line\n");
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].time, 1_700_000_000);
        assert_eq!(c[0].subject, "Add jump\tand tabs");
    }
}
