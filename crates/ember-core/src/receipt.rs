// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Session receipts: the proof that goes with submitted hours.
//!
//! A receipt is a run of consecutive ledger entries plus the git commits made in
//! the same window. Entries for the submitted project are included whole; every
//! other entry is redacted to its hash links, so the chain still verifies without
//! showing your other projects. A reviewer (or the server) re-runs the same
//! credit rules on the receipt and gets the same hours, or sees why not.

use serde::{Deserialize, Serialize};

use crate::credit::{credit, ProjectTotals, Rules};
use crate::event::{Event, EventKind};
use crate::ledger::{verify_segment, Entry, SegmentEntry};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commit {
    pub hash: String,
    /// Unix seconds (committer time).
    pub time: i64,
    pub subject: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receipt {
    pub version: u32,
    pub project: String,
    /// Window start and end, unix seconds.
    pub from: i64,
    pub to: i64,
    pub entries: Vec<SegmentEntry>,
    pub commits: Vec<Commit>,
    /// The hours being claimed.
    pub claimed_secs: i64,
}

/// Build a receipt for `project` from a full ledger, covering `[from, to]`.
pub fn build(ledger: &[Entry], project: &str, from: i64, to: i64, commits: Vec<Commit>) -> Receipt {
    // Take one unbroken run of entries so the chain verifies even if a clock
    // jumped and a timestamp inside the run falls just outside the window.
    let start = ledger.iter().position(|e| e.event.ts >= from);
    let end = ledger.iter().rposition(|e| e.event.ts <= to);
    let run = match (start, end) {
        (Some(s), Some(e)) if s <= e => &ledger[s..=e],
        _ => &[],
    };
    let entries: Vec<SegmentEntry> = run
        .iter()
        .map(|e| {
            // Imported history can sit inside the run with older timestamps;
            // only this project's events inside the window are shown.
            let ts = e.event.ts;
            if e.event.project == project && ts >= from && ts <= to {
                SegmentEntry::Full(e.clone())
            } else {
                SegmentEntry::redact(e)
            }
        })
        .collect();
    let mut receipt = Receipt {
        version: 1,
        project: project.to_string(),
        from,
        to,
        entries,
        commits,
        claimed_secs: 0,
    };
    receipt.claimed_secs = recompute(&receipt).credited;
    receipt
}

fn project_events(r: &Receipt) -> Vec<Event> {
    r.entries
        .iter()
        .filter_map(SegmentEntry::event)
        .filter(|e| e.project == r.project)
        .cloned()
        .collect()
}

/// Re-run the credit rules on what the receipt shows.
pub fn recompute(r: &Receipt) -> ProjectTotals {
    credit(&project_events(r), Rules::default())
        .remove(&r.project)
        .unwrap_or_default()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Review {
    pub chain_ok: bool,
    pub recomputed_secs: i64,
    pub claimed_secs: i64,
    pub inferred_secs: i64,
    pub agent_alone_secs: i64,
    pub prompts: u32,
    pub generic_prompts: u32,
    pub commits: usize,
    pub events: usize,
    /// Things a human reviewer should look at. Empty means nothing stood out.
    pub flags: Vec<String>,
}

/// Check a receipt and point out anything a reviewer should look at.
/// Flags are prompts for a human, not verdicts.
pub fn review(r: &Receipt) -> Review {
    let mut flags = Vec::new();
    let chain_ok = match verify_segment(&r.entries) {
        Ok(()) => true,
        Err(i) => {
            flags.push(format!(
                "Log chain is broken at entry {i}: it was edited or has gaps."
            ));
            false
        }
    };
    let events = project_events(r);
    if events.iter().any(|e| e.ts < r.from || e.ts > r.to) {
        flags.push("Some events fall outside the submitted time window.".into());
    }
    let t = recompute(r);
    if r.claimed_secs > t.credited {
        flags.push(format!(
            "Claims {} min but the log supports {} min.",
            r.claimed_secs / 60,
            t.credited / 60
        ));
    }
    if t.prompts >= 6 && t.generic_prompts * 3 > t.prompts {
        flags.push(format!(
            "{} of {} prompts were generic (\"continue\", \"fix it\").",
            t.generic_prompts, t.prompts
        ));
    }
    if t.credited >= 3_600 && r.commits.is_empty() {
        flags.push("Over an hour of time with no commits in the window.".into());
    }
    if t.credited > 0 && t.agent_alone > t.credited * 4 {
        flags.push("The AI ran alone more than 4x as long as the person worked.".into());
    }
    let humans = events.iter().filter(|e| e.kind.is_human()).count();
    let edits = events
        .iter()
        .filter(|e| matches!(e.kind, EventKind::HumanEdit))
        .count();
    if humans >= 20 && edits == 0 && t.prompts > 0 {
        flags.push("No hand edits at all: every change came through the AI.".into());
    }
    Review {
        chain_ok,
        recomputed_secs: t.credited,
        claimed_secs: r.claimed_secs,
        inferred_secs: t.inferred,
        agent_alone_secs: t.agent_alone,
        prompts: t.prompts,
        generic_prompts: t.generic_prompts,
        commits: r.commits.len(),
        events: events.len(),
        flags,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::PromptStats;

    fn ledger(events: Vec<Event>) -> Vec<Entry> {
        let mut out: Vec<Entry> = Vec::new();
        for e in events {
            let next = Entry::next(out.last(), e);
            out.push(next);
        }
        out
    }

    fn ev(ts: i64, project: &str, kind: EventKind) -> Event {
        Event {
            ts,
            project: project.into(),
            tool: "t".into(),
            kind,
        }
    }

    fn prompt(ts: i64, project: &str, generic: bool) -> Event {
        ev(
            ts,
            project,
            EventKind::Prompt(PromptStats {
                chars: 30,
                words: 6,
                generic,
            }),
        )
    }

    fn session() -> Vec<Entry> {
        ledger(vec![
            prompt(0, "game", false),
            ev(60, "secret-project", EventKind::HumanEdit),
            ev(200, "game", EventKind::AgentStop),
            ev(260, "game", EventKind::HumanEdit),
            prompt(300, "game", false),
            ev(500, "game", EventKind::AgentStop),
            ev(560, "game", EventKind::Commit),
        ])
    }

    fn commit() -> Vec<Commit> {
        vec![Commit {
            hash: "abc".into(),
            time: 560,
            subject: "Add jump".into(),
        }]
    }

    #[test]
    fn honest_receipt_passes_and_hides_other_projects() {
        let r = build(&session(), "game", 0, 600, commit());
        let json = serde_json::to_string(&r).unwrap();
        assert!(!json.contains("secret-project"));
        let rev = review(&r);
        assert!(rev.chain_ok);
        assert_eq!(rev.claimed_secs, rev.recomputed_secs);
        assert!(rev.recomputed_secs > 0);
        assert!(rev.flags.is_empty(), "{:?}", rev.flags);
    }

    #[test]
    fn inflated_claim_is_flagged() {
        let mut r = build(&session(), "game", 0, 600, commit());
        r.claimed_secs += 3_600;
        let rev = review(&r);
        assert!(rev.flags.iter().any(|f| f.starts_with("Claims")));
    }

    #[test]
    fn edited_timestamp_breaks_the_chain() {
        let mut r = build(&session(), "game", 0, 600, commit());
        if let SegmentEntry::Full(e) = &mut r.entries[3] {
            e.event.ts = 230;
        }
        let rev = review(&r);
        assert!(!rev.chain_ok);
        assert!(rev.flags[0].contains("broken at entry 3"));
    }

    #[test]
    fn dropping_an_entry_breaks_the_chain() {
        let mut r = build(&session(), "game", 0, 600, commit());
        r.entries.remove(2);
        assert!(!review(&r).chain_ok);
    }

    #[test]
    fn continue_spam_without_commits_is_flagged() {
        let mut events = Vec::new();
        for i in 0..40 {
            events.push(prompt(i * 100, "game", i % 2 == 0));
            events.push(ev(i * 100 + 10, "game", EventKind::AgentStop));
        }
        let r = build(&ledger(events), "game", 0, 10_000, vec![]);
        let rev = review(&r);
        assert!(
            rev.flags.iter().any(|f| f.contains("generic")),
            "{:?}",
            rev.flags
        );
        assert!(
            rev.flags.iter().any(|f| f.contains("No hand edits")),
            "{:?}",
            rev.flags
        );
    }

    #[test]
    fn backfilled_events_outside_the_window_stay_hidden() {
        // An import at t=400 appends game events from long before the window.
        let mut events = vec![
            prompt(300, "game", false),
            ev(350, "game", EventKind::HumanEdit),
        ];
        events.push(prompt(-50_000, "game", false));
        events.push(ev(-49_990, "game", EventKind::HumanEdit));
        events.push(ev(420, "game", EventKind::HumanEdit));
        let r = build(&ledger(events), "game", 300, 500, vec![]);
        assert_eq!(r.entries.len(), 5);
        assert_eq!(r.entries.iter().filter(|e| e.event().is_some()).count(), 3);
        let rev = review(&r);
        assert!(rev.chain_ok);
        assert!(rev.flags.is_empty(), "{:?}", rev.flags);
    }
}
