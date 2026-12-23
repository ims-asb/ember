// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! What `ember receipt --submit` shows before anything leaves the computer.

use ember_core::receipt::Receipt;
use ember_core::utc_minute;

/// Exactly what a submission will make public, in plain words. Every commit
/// subject is listed in full, because the receipt page shows them.
pub fn text(r: &Receipt, claimed: &str) -> String {
    let mut out = String::from("This will be sent to your server and shown on a public page:\n\n");
    out.push_str(&format!("  Project:  {}\n", r.project));
    out.push_str(&format!(
        "  Window:   {} to {}\n",
        utc_minute(r.from),
        utc_minute(r.to)
    ));
    out.push_str(&format!("  Claimed:  {claimed}\n"));
    if r.commits.is_empty() {
        out.push_str("  Commits:  none in this window\n");
    } else {
        out.push_str(&format!("  Commits:  {}\n", r.commits.len()));
        for c in &r.commits {
            let short: String = c.hash.chars().take(8).collect();
            out.push_str(&format!("    {short}  {}\n", c.subject));
        }
    }
    if let Some(t) = &r.timelapse {
        out.push_str(&format!(
            "  Kindle:   {} pictures from {} to {} (counts and a hash only, no pictures)\n",
            t.frames,
            utc_minute(t.from),
            utc_minute(t.to)
        ));
    }
    out.push_str(
        "\nYour other projects are hidden. Prompt text, code and window titles are never sent.\n",
    );
    out
}

/// Only `y` or `yes` (any case) counts. Anything else, including nothing, cancels.
pub fn is_yes(answer: &str) -> bool {
    matches!(answer.trim().to_lowercase().as_str(), "y" | "yes")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ember_core::receipt::Commit;

    fn receipt(commits: Vec<Commit>) -> Receipt {
        Receipt {
            version: 2,
            project: "my-game".into(),
            from: 1_796_360_508 - 3_600,
            to: 1_796_360_508,
            entries: vec![],
            commits,
            claimed_secs: 1_740,
            seals: vec![],
            device: String::new(),
            timelapse: None,
        }
    }

    #[test]
    fn the_preview_lists_project_window_claim_and_every_subject() {
        let commits = vec![
            Commit {
                hash: "abcdef1234567890".into(),
                time: 1,
                subject: "Add jump".into(),
                stat: None,
            },
            Commit {
                hash: "0123456789".into(),
                time: 2,
                subject: "Fix the thing, 100% sure".into(),
                stat: None,
            },
        ];
        let t = text(&receipt(commits), "29m");
        assert!(t.contains("Project:  my-game"));
        assert!(t.contains("2026-12-04 04:01 UTC to 2026-12-04 05:01 UTC"));
        assert!(t.contains("Claimed:  29m"));
        assert!(t.contains("abcdef12  Add jump"));
        assert!(t.contains("01234567  Fix the thing, 100% sure"));
        assert!(!t.contains("abcdef1234567890"), "hashes are shortened");
    }

    #[test]
    fn the_preview_says_when_there_are_no_commits() {
        assert!(text(&receipt(vec![]), "1m").contains("none in this window"));
    }

    #[test]
    fn only_yes_submits() {
        for yes in ["y", "Y", "yes", " YES \n", "Yes"] {
            assert!(is_yes(yes), "{yes:?}");
        }
        for no in ["", "n", "no", "yep", "yes please", "\n", "ye", "1"] {
            assert!(!is_yes(no), "{no:?}");
        }
    }
}
