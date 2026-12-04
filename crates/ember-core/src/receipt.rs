//! Session receipts: the proof that goes with submitted hours.
//!
//! A receipt is a run of consecutive ledger entries plus the git commits made in
//! the same window. Entries for the submitted project are included whole; every
//! other entry is redacted to its hash links, so the chain still verifies without
//! showing your other projects. A reviewer (or the server) re-runs the same
//! credit rules on the receipt and gets the same hours, or sees why not.

use serde::{Deserialize, Serialize};

use crate::credit::{credit, credit_with_tools, ProjectTotals, Rules};
use crate::event::{Event, EventKind};
use crate::ledger::{verify_segment, Entry, SegmentEntry};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commit {
    pub hash: String,
    /// Unix seconds (committer time).
    pub time: i64,
    pub subject: String,
}

/// The receipt format. Version 2 left the event digest out of redacted entries.
pub const VERSION: u32 = 2;

/// A note signed by the server when it accepted a sync: it saw a log with
/// `entries` entries ending in `head` at `time` (server clock). Only the server
/// can make the `mac`, so a valid seal can't be forged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seal {
    pub user: i64,
    pub entries: i64,
    pub head: String,
    pub time: i64,
    pub mac: String,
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
    /// Server seals for log states inside this receipt's run of entries.
    /// Receipts made before seals existed don't have the field.
    #[serde(default)]
    pub seals: Vec<Seal>,
}

impl Receipt {
    /// Keep the seals whose last entry is in this receipt's run, oldest first.
    pub fn attach_seals(&mut self, all: &[Seal]) {
        let (Some(first), Some(last)) = (self.entries.first(), self.entries.last()) else {
            return;
        };
        let (first, last) = (first.seq() as i64, last.seq() as i64);
        self.seals = all
            .iter()
            .filter(|s| (first..=last).contains(&(s.entries - 1)))
            .cloned()
            .collect();
        self.seals.sort_by_key(|s| s.time);
    }

    /// First and last time of this project's events inside the window.
    pub fn event_span(&self) -> Option<(i64, i64)> {
        let times = project_events(self).into_iter().map(|e| e.ts);
        times.clone().min().zip(times.max())
    }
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
        version: VERSION,
        project: project.to_string(),
        from,
        to,
        entries,
        commits,
        claimed_secs: 0,
        seals: Vec::new(),
    };
    receipt.claimed_secs = recompute(&receipt).credited;
    receipt
}

fn all_project_events(r: &Receipt) -> Vec<&Event> {
    r.entries
        .iter()
        .filter_map(SegmentEntry::event)
        .filter(|e| e.project == r.project)
        .collect()
}

/// The project's events inside the submitted window. Anything outside it is
/// left out of every total, not just flagged.
fn project_events(r: &Receipt) -> Vec<Event> {
    all_project_events(r)
        .into_iter()
        .filter(|e| e.ts >= r.from && e.ts <= r.to)
        .cloned()
        .collect()
}

/// How far a timestamp may fall behind an earlier entry's before it counts as
/// going backwards (small clock jitter is normal).
const JITTER: i64 = 120;

/// Entries whose time is earlier than an entry before them. Codex events are
/// skipped: Ember reads Codex's logs after the fact, so they arrive out of order.
fn backwards_entries(r: &Receipt) -> usize {
    let mut latest = i64::MIN;
    let mut count = 0;
    for e in r.entries.iter().filter_map(SegmentEntry::event) {
        if e.tool == "codex" {
            continue;
        }
        if e.ts < latest.saturating_sub(JITTER) {
            count += 1;
        }
        latest = latest.max(e.ts);
    }
    count
}

/// Re-run the credit rules on what the receipt shows.
pub fn recompute(r: &Receipt) -> ProjectTotals {
    credit(&project_events(r), Rules::default())
        .remove(&r.project)
        .unwrap_or_default()
}

/// Credited seconds per tool, most time first (ties by name). Tools that
/// earned nothing are left out. The numbers add up to `recompute(r).credited`.
pub fn tool_secs(r: &Receipt) -> Vec<(String, i64)> {
    let (_, by_tool) = credit_with_tools(&project_events(r), Rules::default());
    let mut rows: Vec<(String, i64)> = by_tool.into_iter().collect();
    rows.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    rows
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
    if all_project_events(r)
        .iter()
        .any(|e| e.ts < r.from || e.ts > r.to)
    {
        flags.push(
            "Some events fall outside the submitted time window (they are not counted).".into(),
        );
    }
    let backwards = backwards_entries(r);
    if backwards > 0 {
        flags.push(format!(
            "{backwards} entries are timestamped earlier than entries before them: the clock went backwards or the log was assembled out of order."
        ));
    }
    let events = project_events(r);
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
    fn tool_time_adds_up_and_ignores_other_projects() {
        let mut events = vec![
            prompt(0, "game", false),
            ev(60, "game", EventKind::HumanEdit),
            ev(100, "game", EventKind::Commit),
            ev(130, "secret-project", EventKind::HumanEdit),
        ];
        events[1].tool = "cursor".into();
        events[2].tool = "git".into();
        events[3].tool = "evil-tool".into();
        let r = build(&ledger(events), "game", 0, 600, vec![]);
        let tools = tool_secs(&r);
        assert_eq!(tools, vec![("cursor".into(), 60), ("git".into(), 40)]);
        assert_eq!(
            tools.iter().map(|t| t.1).sum::<i64>(),
            recompute(&r).credited
        );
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

    #[test]
    fn events_outside_the_window_are_not_counted() {
        let mut r = build(&session(), "game", 0, 600, commit());
        let before = recompute(&r).credited;
        // Shrink the window so the last stretch falls outside it. The entries
        // are still shown, but the total drops them and a flag says so.
        r.to = 280;
        let after = recompute(&r).credited;
        assert!(after < before, "{after} vs {before}");
        let rev = review(&r);
        assert!(rev.flags.iter().any(|f| f.contains("outside")));
        assert_eq!(rev.recomputed_secs, after);
    }

    #[test]
    fn clocks_running_backwards_are_flagged_except_for_codex() {
        let mut events = vec![
            prompt(1_000, "game", false),
            ev(1_060, "game", EventKind::HumanEdit),
            ev(1_100, "game", EventKind::HumanEdit),
        ];
        // Within the jitter allowance: fine.
        events.push(ev(1_050, "game", EventKind::HumanEdit));
        let r = build(&ledger(events.clone()), "game", 0, 9_999, vec![]);
        assert!(review(&r).flags.is_empty(), "{:?}", review(&r).flags);

        // Far behind: flagged.
        events.push(ev(400, "game", EventKind::HumanEdit));
        let r = build(&ledger(events.clone()), "game", 0, 9_999, vec![]);
        let flags = review(&r).flags;
        assert!(
            flags.iter().any(|f| f.starts_with("1 entries")),
            "{flags:?}"
        );

        // A late Codex import is allowed to be out of order.
        let last = events.last_mut().unwrap();
        last.tool = "codex".into();
        let r = build(&ledger(events), "game", 0, 9_999, vec![]);
        assert!(review(&r).flags.is_empty(), "{:?}", review(&r).flags);
    }

    fn seal(entries: i64, time: i64) -> Seal {
        Seal {
            user: 1,
            entries,
            head: "a".repeat(64),
            time,
            mac: "b".repeat(64),
        }
    }

    #[test]
    fn only_seals_inside_the_run_are_attached() {
        let mut r = build(&session(), "game", 0, 600, commit());
        assert_eq!(r.version, VERSION);
        // The run is entries 0..=6; a seal for N entries ends at entry N-1.
        r.attach_seals(&[seal(3, 20), seal(7, 10), seal(8, 30), seal(0, 5)]);
        let kept: Vec<i64> = r.seals.iter().map(|s| s.entries).collect();
        assert_eq!(kept, vec![7, 3], "oldest first, none outside the run");
    }

    #[test]
    fn receipts_without_seals_still_parse() {
        let r = build(&session(), "game", 0, 600, commit());
        let mut json = serde_json::to_value(&r).unwrap();
        json.as_object_mut().unwrap().remove("seals");
        let back: Receipt = serde_json::from_value(json).unwrap();
        assert!(back.seals.is_empty());
        assert_eq!(back.entries, r.entries);
    }
}
