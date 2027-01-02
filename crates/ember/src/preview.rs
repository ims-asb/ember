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
    let moves = ember_core::receipt::moves(r);
    let named = ember_core::receipt::other_projects(r);
    for m in &moves {
        let time = crate::cli::duration(m.secs);
        match &m.from {
            Some(from) => {
                out.push_str(&format!("  Moved in: {time} logged under `{from}`\n"));
            }
            None => out.push_str(&format!(
                "  Moved out: {time}, not claimed here (the other project isn't named)\n"
            )),
        }
    }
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
    if let Some(c) = &r.read_check {
        out.push_str(&format!("  Read check: {c} (two numbers only, no code)\n"));
    }
    if let Some(t) = &r.tries {
        out.push_str(&format!("  Tries:    {t} (counts only, no commands)\n"));
    }
    if !named.is_empty() {
        let list: Vec<String> = named.iter().map(|n| format!("`{n}`")).collect();
        out.push_str(&format!(
            "\nThe receipt's data names {}, because time from there was moved here.",
            list.join(", ")
        ));
    }
    out.push_str(if named.is_empty() {
        "\nYour other projects are hidden."
    } else {
        "\nYour other projects are hidden apart from that."
    });
    out.push_str(" Prompt text, code and window titles are never sent.\n");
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
            tries: None,
            timelapse: None,
            read_check: None,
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
    fn the_preview_names_the_project_time_was_moved_from() {
        use ember_core::{moves, receipt, Entry, Event, EventKind};
        let t = 1_796_360_508;
        let mut log: Vec<Entry> = Vec::new();
        let edits = (0..5).map(|i| Event {
            ts: t + i * 60,
            project: "secret".into(),
            tool: "vscode".into(),
            kind: EventKind::HumanEdit,
            diff: None,
            session: None,
        });
        let at = t + 400;
        for e in edits.chain(moves::move_events(5, at, ("secret", "game"), (0, at), 240)) {
            let next = Entry::next(log.last(), e);
            log.push(next);
        }
        let to = text(&receipt::build(&log, "game", t, at, vec![]), "4m");
        assert!(to.contains("Moved in: 4m logged under `secret`"), "{to}");
        assert!(to.contains("names `secret`"), "{to}");
        assert!(!to.contains("other projects are hidden."), "{to}");
        let left = text(&receipt::build(&log, "secret", t, at, vec![]), "0m");
        assert!(left.contains("Moved out: 4m") && !left.contains("game"));
    }

    #[test]
    fn the_preview_shows_the_read_check() {
        let mut r = receipt(vec![]);
        assert!(!text(&r, "1m").contains("Read check"));
        r.read_check = Some(ember_core::receipt::ReadCheck {
            lines: 340,
            seen: 300,
        });
        let t = text(&r, "1m");
        assert!(t.contains("Read check: 300 of 340 AI lines"), "{t}");
    }

    #[test]
    fn the_preview_shows_the_tries() {
        let mut r = receipt(vec![]);
        assert!(!text(&r, "1m").contains("Tries"));
        r.tries = Some(ember_core::receipt::Tries {
            runs: 12,
            failed: 0,
            fixed: 0,
            longest: None,
        });
        let t = text(&r, "1m");
        assert!(
            t.contains("Tries:    12 runs in a terminal, 0 failed ("),
            "{t}"
        );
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
