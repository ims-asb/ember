// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Session receipts: the proof that goes with submitted hours.
//!
//! A receipt is a run of consecutive ledger entries plus the git commits made in
//! the same window. Entries for the submitted project are included whole; every
//! other entry is redacted to its hash links, so the chain still verifies without
//! showing your other projects. A reviewer (or the server) re-runs the same
//! credit rules on the receipt and gets the same hours, or sees why not.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::credit::{credit, credit_detail, credit_with_tools, ProjectTotals, Rules};
use crate::day::credit_by_day;
use crate::event::{Event, EventKind};
use crate::intervals;
use crate::ledger::{verify_segment, Entry, SegmentEntry};
use crate::moves::{claims, Claim, Filed};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commit {
    pub hash: String,
    /// Unix seconds (committer time).
    pub time: i64,
    pub subject: String,
    /// How much the commit changed: counts only, no file names or content.
    /// Older receipts and tools that can't measure it have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stat: Option<CommitStat>,
}

/// The size of one commit: lines added, lines removed, files changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitStat {
    pub added: u32,
    pub removed: u32,
    pub files: u32,
}

/// The receipt format. Version 2 left the event digest out of redacted entries.
/// Version 3 adds the time and a "person was acting" flag to redacted entries
/// (so time in other projects is never counted twice). Version 4 can hold
/// moves (see `moves`): only a receipt that has some is made as version 4, so
/// an older server refuses it with a clear message instead of holding it.
pub const VERSION: u32 = 4;

/// The version of a receipt with no moves in it.
const VERSION_WITHOUT_MOVES: u32 = 3;

/// The oldest receipt version the server still accepts.
pub const MIN_VERSION: u32 = 2;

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
    /// Which computer's log this is, so the server compares it with that
    /// computer's syncs. Empty (older receipts) means the default device.
    #[serde(default)]
    pub device: String,
    /// What a terminal noted about runs that failed and worked, only when the
    /// submitter asked for it (`ember receipt --tries`). It comes from the
    /// submitter's computer. Nothing here looks at it: it changes no hours,
    /// makes no hold and lifts none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tries: Option<Tries>,
    /// A summary of a Kindle timelapse, only when the submitter asked for one
    /// (`ember receipt --kindle NAME`). Numbers and a hash, never pictures. It
    /// comes from the submitter's computer and never changes any hours.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timelapse: Option<Timelapse>,
    /// How many AI lines were on the person's screen before they were committed,
    /// only when the submitter asked for it (`ember receipt --read-check`). It
    /// comes from the submitter's computer. Nothing here looks at it: it changes
    /// no hours, makes no hold and lifts none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_check: Option<ReadCheck>,
}

/// Two counts, over the days a receipt covers. No file names and no code.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadCheck {
    /// New lines the person didn't type, in commits made while VS Code was open.
    pub lines: u32,
    /// How many of them were on their screen there long enough to read.
    pub seen: u32,
}

impl ReadCheck {
    /// Nobody commits more lines than this in 90 days.
    pub const MAX_LINES: u32 = 10_000_000;

    /// Whether the numbers fit together.
    pub fn is_plausible(&self) -> bool {
        (1..=Self::MAX_LINES).contains(&self.lines) && self.seen <= self.lines
    }
}

impl std::fmt::Display for ReadCheck {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} of {} AI lines were on screen in VS Code long enough to read",
            self.seen, self.lines
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Timelapse {
    /// First and last picture, unix seconds.
    pub from: i64,
    pub to: i64,
    pub frames: u64,
    pub active_secs: i64,
    pub pauses: u64,
    pub repeated: u64,
    pub camera_frames: u64,
    pub looks_frozen: bool,
    /// Hash of the last line of the timelapse's chain (64 hex digits).
    pub head: String,
}

/// Counts from a terminal, over the time a receipt covers. No commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tries {
    /// Runs of the program, its tests, a build or a board flash.
    pub runs: u32,
    /// How many of them failed.
    pub failed: u32,
    /// How often something that failed worked later.
    pub fixed: u32,
    /// The one that failed most often before it worked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub longest: Option<Stuck>,
}

/// What was run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tried {
    Tests,
    /// The program, or a build of it.
    Program,
    /// A flash to a board.
    Board,
}

/// Failing again and again, until it worked or the work on it stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stuck {
    pub what: Tried,
    pub failed: u32,
    /// From the start of the first failure to the end of the last run.
    pub mins: u32,
    pub worked: bool,
}

impl Tries {
    /// Nobody runs more than this in 90 days.
    pub const MAX_RUNS: u32 = 1_000_000;

    /// Whether the numbers fit together.
    pub fn is_plausible(&self) -> bool {
        (1..=Self::MAX_RUNS).contains(&self.runs)
            && self.failed <= self.runs
            && self.fixed <= self.failed
            && self.fixed <= self.runs - self.failed
            && self.longest.is_some() == (self.failed > 0)
            && self.longest.is_none_or(|s| {
                (1..=self.failed).contains(&s.failed)
                    && (!s.worked || self.fixed > 0)
                    // A receipt covers 90 days at most, and a run may end after it.
                    && s.mins <= 100 * 24 * 60
            })
    }
}

/// `1 run`, `12 runs`.
pub fn runs(n: u32) -> String {
    format!("{n} run{}", if n == 1 { "" } else { "s" })
}

impl std::fmt::Display for Tries {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} in a terminal, {} failed",
            runs(self.runs),
            self.failed
        )?;
        match &self.longest {
            Some(s) => write!(f, ". Most in a row: {s}"),
            None => Ok(()),
        }
    }
}

impl std::fmt::Display for Stuck {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let what = match self.what {
            Tried::Tests => "tests",
            Tried::Program => "the program",
            Tried::Board => "flashing the board",
        };
        let times = match self.failed {
            1 => "once".to_string(),
            n => format!("{n} times"),
        };
        let end = if self.worked {
            "then worked"
        } else {
            "and didn't work yet"
        };
        write!(
            f,
            "{what} failed {times} over {} min, {end}",
            self.mins.max(1)
        )
    }
}

impl Timelapse {
    /// Whether the numbers could have come from a real session.
    pub fn is_plausible(&self) -> bool {
        self.frames > 0
            && self.from >= 0
            && self.to >= self.from
            && (0..=self.to - self.from).contains(&self.active_secs)
            && self.pauses < self.frames
            && self.repeated < self.frames
            && self.camera_frames <= self.frames
            && self.head.len() == 64
            && self.head.bytes().all(|b| b.is_ascii_hexdigit())
    }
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
    // Imported history can sit inside the run with older timestamps; only
    // events inside the window are shown.
    let inside: Vec<Option<&Event>> = run
        .iter()
        .map(|e| Some(&e.event).filter(|e| e.ts >= from && e.ts <= to))
        .collect();
    // This project's events, the ones moved out of it included (the rules
    // need them, and the reviewer sees they went), and the ones moved in.
    // An undone move changed nothing, so it stays out, and so does the name of
    // the project it came from.
    let undone: std::collections::BTreeSet<u64> = inside
        .iter()
        .flatten()
        .filter_map(|e| match e.kind {
            EventKind::MoveUndone { id } => Some(id),
            _ => None,
        })
        .collect();
    let mut has_moves = false;
    let entries: Vec<SegmentEntry> = run
        .iter()
        .zip(inside.iter().zip(claims(&inside)))
        .map(|(e, (shown, claim))| {
            let moved_in = claim.and_then(|c| c.to) == Some(project);
            let own = e.event.project == project || moved_in;
            let undone = e
                .event
                .kind
                .move_id()
                .is_some_and(|id| undone.contains(&id));
            if shown.is_some() && own && !undone {
                has_moves |= e.event.kind.is_move();
                SegmentEntry::Full(e.clone())
            } else {
                SegmentEntry::redact(e)
            }
        })
        .collect();
    let mut receipt = Receipt {
        version: if has_moves {
            VERSION
        } else {
            VERSION_WITHOUT_MOVES
        },
        project: project.to_string(),
        from,
        to,
        entries,
        commits,
        claimed_secs: 0,
        seals: Vec::new(),
        device: String::new(),
        tries: None,
        timelapse: None,
        read_check: None,
    };
    receipt.claimed_secs = recompute(&receipt).credited;
    receipt
}

/// More moves than this on one receipt are not read (and the receipt is held):
/// each one is a pass over the log.
const MAX_MOVES: usize = 500;

/// Which move each entry is under, going by the moves into or out of this
/// receipt's own project.
fn claims_on(r: &Receipt) -> Vec<Option<Claim<'_>>> {
    let too_many = count_moves(r) > MAX_MOVES;
    let events: Vec<Option<&Event>> = r
        .entries
        .iter()
        .map(|e| {
            e.event()
                .filter(|e| e.ts >= r.from && e.ts <= r.to)
                .filter(|e| !e.kind.is_move() || (e.project == r.project && !too_many))
        })
        .collect();
    claims(&events)
}

fn count_moves(r: &Receipt) -> usize {
    r.entries
        .iter()
        .filter_map(SegmentEntry::event)
        .filter(|e| e.kind.is_move())
        .count()
}

/// Whether an entry's time is this project's now.
fn is_own(e: &Event, claim: &Option<Claim<'_>>, project: &str) -> bool {
    !e.kind.is_move()
        && match claim {
            Some(c) => c.to == Some(project),
            None => e.project == project,
        }
}

/// Every entry whose time is this project's now, with its event as logged: the
/// ones logged here and not moved away, and the ones moved in.
fn own_entries(r: &Receipt) -> impl Iterator<Item = (&SegmentEntry, &Event)> {
    r.entries
        .iter()
        .zip(claims_on(r))
        .filter_map(|(entry, claim)| {
            let e = entry.event().filter(|e| is_own(e, &claim, &r.project))?;
            Some((entry, e))
        })
}

/// The events of [`own_entries`], under this project's name.
pub(crate) fn own_events(r: &Receipt) -> Vec<Event> {
    own_entries(r)
        .map(|(_, e)| Event {
            project: r.project.clone(),
            ..e.clone()
        })
        .collect()
}

/// The project's events inside the submitted window. Anything outside it is
/// left out of every total, not just flagged.
fn project_events(r: &Receipt) -> Vec<Event> {
    let mut events = own_events(r);
    events.retain(|e| e.ts >= r.from && e.ts <= r.to);
    events
}

/// The project's events, and then, when some were moved here, the events from
/// each project they were logged under on their own. The checks for scripts
/// run on each of these, so scripted time can't hide among honest time that
/// was moved in, or the other way round.
fn event_groups(r: &Receipt) -> Vec<Vec<Event>> {
    let all = project_events(r);
    let mut by_source: BTreeMap<&str, Vec<Event>> = BTreeMap::new();
    for (_, e) in own_entries(r).filter(|(_, e)| e.ts >= r.from && e.ts <= r.to) {
        let list = by_source.entry(e.project.as_str()).or_default();
        list.push(e.clone());
    }
    let mut groups = vec![all];
    if by_source.len() > 1 {
        groups.extend(by_source.into_values());
    }
    groups
}

/// The first thing `check` finds in any of the groups.
fn any_group<T>(groups: &[Vec<Event>], check: impl Fn(&[Event]) -> Option<T>) -> Option<T> {
    groups.iter().find_map(|g| check(g))
}

/// One move as a receipt shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShownMove {
    pub id: u64,
    /// The project the time came from. `None` for time that left this one.
    pub from: Option<String>,
    /// When the move was made.
    pub at: i64,
    /// First and last moved event on this receipt.
    pub first: i64,
    pub last: i64,
    /// Credited seconds it brings to (or took from) this receipt.
    pub secs: i64,
}

/// The moves into and out of this receipt's project that hold something
/// inside its window, oldest first. Undone ones hold nothing.
pub fn moves(r: &Receipt) -> Vec<ShownMove> {
    let held = claims_on(r);
    if held.iter().all(Option::is_none) {
        return Vec::new();
    }
    // The same credit, but each move's time kept apart.
    let (events, _) = credit_input(r, true);
    let totals = credit(&events, Rules::default());
    let mut out: Vec<ShownMove> = Vec::new();
    for e in r.entries.iter().filter_map(SegmentEntry::event) {
        let (id, from, label) = match &e.kind {
            EventKind::MovedIn { id, from, .. } => (*id, Some(from.clone()), moved_in_label(*id)),
            EventKind::MovedOut { id, .. } => (*id, None, moved_out_label(&r.project, *id)),
            _ => continue,
        };
        let times = || {
            held.iter()
                .zip(&r.entries)
                .filter(|(c, _)| c.is_some_and(|c| c.id == id && c.to.is_some() == from.is_some()))
                .filter_map(|(_, e)| e.event().map(|e| e.ts))
        };
        if e.project != r.project || out.iter().any(|m| m.id == id) {
            continue;
        }
        if let (Some(first), Some(last)) = (times().min(), times().max()) {
            out.push(ShownMove {
                id,
                from,
                at: e.ts,
                first,
                last,
                secs: totals.get(&label).map_or(0, |t| t.credited),
            });
        }
    }
    out
}

/// Names no real project can have: they hold a NUL.
fn moved_in_label(id: u64) -> String {
    format!("\0in{id}")
}

fn moved_out_label(project: &str, id: u64) -> String {
    format!("{project}\0out{id}")
}

/// Every other project this receipt's data names: where shown entries were
/// logged, and what any shown move, undone or not, says it came from. For
/// keeping private names private, so it trusts nothing about the moves.
pub fn other_projects(r: &Receipt) -> std::collections::BTreeSet<&str> {
    let mut names = std::collections::BTreeSet::new();
    for e in r.entries.iter().filter_map(SegmentEntry::event) {
        names.insert(e.project.as_str());
        if let EventKind::MovedIn { from, .. } = &e.kind {
            names.insert(from.as_str());
        }
    }
    names.remove(r.project.as_str());
    names
}

/// The clock time covered by the credit that was moved in, merged. The server
/// compares it with what was submitted before.
pub fn moved_in_intervals(r: &Receipt) -> Vec<(i64, i64)> {
    let (events, _) = credit_input(r, false);
    let only: Vec<Filed> = events
        .into_iter()
        .map(|f| Filed {
            project: if f.project == r.project && f.event.project != r.project {
                "\0in".into()
            } else {
                f.project.clone()
            },
            ..f
        })
        .collect();
    let mut detail = credit_detail(&only, Rules::default());
    intervals::merge(detail.intervals.remove("\0in").unwrap_or_default())
}

/// How far a timestamp may fall behind an earlier entry's before it counts as
/// going backwards (small clock jitter is normal).
const JITTER: i64 = 120;

/// Entries whose time is earlier than an entry before them. Events read after
/// the fact (Codex's logs, a server over SSH) are skipped: they arrive out of order.
fn backwards_entries(r: &Receipt) -> usize {
    let mut latest = i64::MIN;
    let mut count = 0;
    for e in r.entries.iter().filter_map(SegmentEntry::event) {
        if crate::event::is_imported_tool(&e.tool) {
            continue;
        }
        if e.ts < latest.saturating_sub(JITTER) {
            count += 1;
        }
        latest = latest.max(e.ts);
    }
    count
}

/// The project's events plus a stand-in event for every time the receipt says
/// a person acted in another project. The stand-ins earn nothing for this
/// project; they only stop time being counted twice (rule 9), the same as
/// when the whole log is at hand.
///
/// With `apart`, moved-in time is owned by its move instead of the project; the
/// rules run just the same.
fn credit_input(r: &Receipt, apart: bool) -> (Vec<Filed>, String) {
    // A project name no real one can have, so the stand-ins stay apart.
    let other = format!("{}\0other", r.project);
    let inside = |ts: i64| ts >= r.from && ts <= r.to;
    let held = claims_on(r);
    // What the standing moves from each project say they brought, together.
    let standing: std::collections::BTreeSet<u64> = held.iter().flatten().map(|c| c.id).collect();
    let mut counted = std::collections::BTreeSet::new();
    let mut budgets: BTreeMap<&str, i64> = BTreeMap::new();
    for e in r.entries.iter().filter_map(SegmentEntry::event) {
        if let EventKind::MovedIn { id, from, secs, .. } = &e.kind {
            if e.project == r.project && standing.contains(id) && counted.insert(*id) {
                let sum = budgets.entry(from).or_default();
                *sum = sum.saturating_add((*secs).max(0));
            }
        }
    }
    // Walk the entries in ledger order, so events in the same second keep the
    // order the whole log gives them (credit sorts stably by time).
    let mut events = Vec::new();
    for (entry, claim) in r.entries.iter().zip(held) {
        if let Some(e) = entry.event().filter(|e| inside(e.ts) && !e.kind.is_move()) {
            let mut event = e.clone();
            let (project, budget) = match claim {
                None if e.project == r.project => (r.project.clone(), None),
                None => continue,
                // Moved in: one stream for everything from that project, so
                // splitting a move in many can't restart a cap. It can't earn
                // more than the moves say it did there, because the rest of
                // the old project (which may have capped it) isn't shown.
                Some(Claim { id, to: Some(_) }) => {
                    let budget = budgets.get(e.project.as_str()).copied().unwrap_or(0);
                    event.project = format!("{}\0in", e.project);
                    let owner = if apart {
                        moved_in_label(id)
                    } else {
                        r.project.clone()
                    };
                    (owner, Some(budget))
                }
                // Moved out: still steers the rules here, counts elsewhere.
                Some(Claim { id, to: None }) => {
                    event.tool = OTHER_TOOL.into();
                    (moved_out_label(&r.project, id), None)
                }
            };
            events.push(Filed {
                event,
                project,
                budget,
            });
        } else if let Some(ts) = entry.human_time().filter(|&ts| inside(ts)) {
            events.push(Filed {
                event: Event {
                    ts,
                    project: other.clone(),
                    tool: OTHER_TOOL.into(),
                    kind: EventKind::HumanEdit,
                    diff: None,
                    session: None,
                },
                project: other.clone(),
                budget: None,
            });
        }
    }
    (events, other)
}

/// The tool name on events that count for some other project, so their time is
/// left out of this one's per-tool table.
const OTHER_TOOL: &str = "other-project";

/// Re-run the credit rules on what the receipt shows.
pub fn recompute(r: &Receipt) -> ProjectTotals {
    let (events, _) = credit_input(r, false);
    credit(&events, Rules::default())
        .remove(&r.project)
        .unwrap_or_default()
}

/// The stretches of wall-clock time this receipt's credit covers, merged and
/// sorted, as half-open `(start, end)` unix seconds. Their total is exactly
/// the recomputed credit. The server keeps these so the same real time isn't
/// counted again under another receipt or project name.
pub fn credited_intervals(r: &Receipt) -> Vec<(i64, i64)> {
    let (events, _) = credit_input(r, false);
    let mut detail = credit_detail(&events, Rules::default());
    intervals::merge(detail.intervals.remove(&r.project).unwrap_or_default())
}

/// Credited seconds per tool, most time first (ties by name). Tools that
/// earned nothing are left out. The numbers add up to `recompute(r).credited`.
pub fn tool_secs(r: &Receipt) -> Vec<(String, i64)> {
    let (events, _) = credit_input(r, false);
    let (_, mut by_tool) = credit_with_tools(&events, Rules::default());
    by_tool.remove(OTHER_TOOL);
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
    /// Holds: each one stops verified time. The key keeps the name `flags`.
    pub flags: Vec<String>,
    /// Notes: shown to the reviewer, they never stop verified time.
    #[serde(default)]
    pub notes: Vec<String>,
}

/// Check a receipt. Holds stop verified time; notes are only shown to the
/// reviewer. Neither is a verdict.
pub fn review(r: &Receipt) -> Review {
    review_beside(r, &[])
}

/// Like [`review`], when AI tools are known to have been used at `ai` in the
/// account's other projects, on the same computer.
pub fn review_beside(r: &Receipt, ai: &[i64]) -> Review {
    let mut flags = Vec::new();
    let mut notes = notes(r);
    let chain_ok = match verify_segment(&r.entries) {
        Ok(()) => true,
        Err(i) => {
            flags.push(format!(
                "Log chain is broken at entry {i}: it was edited or has gaps."
            ));
            false
        }
    };
    if own_events(r).iter().any(|e| e.ts < r.from || e.ts > r.to) {
        flags.push(
            "Some events fall outside the submitted time window (they are not counted).".into(),
        );
    }
    if count_moves(r) > MAX_MOVES {
        flags.push(format!(
            "More than {MAX_MOVES} moves between projects on one receipt: none of them were read."
        ));
    }
    notes.extend(overclaimed_moves(r));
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
        notes.push(format!(
            "{} of {} prompts were generic (4 words or fewer, naming no file or code, like \"continue\" or \"make it better\").",
            t.generic_prompts, t.prompts
        ));
    }
    let groups = event_groups(r);
    flags.extend(any_group(&groups, repeats_hold));
    let missing = prompts_missing_bag(&events);
    if missing > 0 {
        flags.push(format!(
            "{missing} prompts have a SimHash but no MinHash (bag): the client is too old to send it, or it was stripped to dodge the reworded-prompt check. Held out of verified time."
        ));
    }
    match commit_evidence(r, &events, t.credited) {
        Some(CommitEvidence::Hold(text)) => flags.push(text),
        // The few-lines note already makes the same point.
        Some(CommitEvidence::Note(text)) if few_lines_note(&events, t.credited).is_none() => {
            notes.insert(0, text)
        }
        _ => {}
    }
    flags.extend(any_group(&groups, headless_hold));
    let unmarked = prompts_from_unmarked_tools(&events);
    if unmarked >= MIN_PROMPTS_FOR_HEADLESS {
        notes.push(format!(
            "{unmarked} prompts came from Pi or Hermes logs, which don't record whether a person typed them or a script ran them (like `pi -p` or `hermes chat -q`)."
        ));
    }
    flags.extend(any_group(&groups, reworded_hold));
    flags.extend(any_group(&groups, lengths_hold));
    flags.extend(any_group(&groups, diffstat_hold));
    if t.credited >= 3_600 && r.commits.is_empty() {
        notes.push("Over an hour of time with no commits in the window.".into());
    }
    if t.credited > 0 && t.agent_alone > t.credited * 4 {
        notes.push("The AI ran alone more than 4x as long as the person worked.".into());
    }
    let humans = events.iter().filter(|e| e.kind.is_human()).count();
    let edits = events
        .iter()
        .filter(|e| matches!(e.kind, EventKind::HumanEdit))
        .count();
    if humans >= 20 && edits == 0 && t.prompts > 0 {
        notes.push("No hand edits logged.".into());
    }
    flags.extend(hold_flags(r, ai));
    notes.extend(doubted_note(r, ai));
    notes.extend(move_notes(r));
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
        notes,
    }
}

/// Facts about a receipt for the reviewer card: counts only, from the same
/// events `review` uses, so the card never disagrees with the holds.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardFacts {
    /// Prompts, hand edits, test runs and commit events.
    pub human_events: usize,
    pub prompts: usize,
    pub hand_edits: usize,
    pub test_runs: usize,
    /// Test runs that report a duration or changed files.
    pub test_runs_with_evidence: usize,
    /// `Commit` events in the log (not the git list in the receipt).
    pub commit_events: usize,
    /// Distinct UTC dates with a human event.
    pub days: usize,
    /// Prompts the submitter's computer marked as non-interactive.
    pub headless_prompts: usize,
    /// Whether there were enough actions for the rhythm check to run.
    pub rhythm_checked: bool,
    pub rhythm_found: bool,
    /// Seconds that count only because the keyboard or mouse was in use (rule
    /// 13), and how many of them had no hand edit, test or commit near.
    #[serde(default)]
    pub active_secs: i64,
    #[serde(default)]
    pub active_unbacked_secs: i64,
    /// Credited seconds in the project's own program, by the client's word. 0 from a
    /// client that doesn't tell them apart.
    #[serde(default)]
    pub own_program_secs: i64,
    /// Seconds in art apps (rule 14): keyboard and mouse use is all there is.
    #[serde(default)]
    pub art_secs: i64,
    /// Sizes of the receipt's git commits that report one. None if none do.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_sizes: Option<CommitSizes>,
    /// What the edit vs commit size check gave. None when it could not run
    /// (no commit sizes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_check: Option<CommitCheck>,
}

/// Totals over the commits that report a size.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitSizes {
    pub commits: usize,
    pub added: u64,
    pub removed: u64,
    pub files: u64,
}

/// The result of the edit vs commit size check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommitCheck {
    Hold,
    /// Many hours over few committed lines: a note, not a hold.
    Note,
    NoHold,
}

/// Work out the reviewer card's facts for a receipt.
pub fn card_facts(r: &Receipt) -> CardFacts {
    let events = project_events(r);
    let mut f = CardFacts::default();
    let mut days = std::collections::BTreeSet::new();
    for e in &events {
        if !e.kind.is_human() {
            continue;
        }
        f.human_events += 1;
        days.insert(crate::day::utc_date(e.ts));
        match e.kind {
            EventKind::Prompt(_) => f.prompts += 1,
            EventKind::HumanEdit => f.hand_edits += 1,
            // A chat tick is presence, not a test run.
            EventKind::TestRun if crate::event::is_chat_tool(&e.tool) => {}
            EventKind::TestRun => {
                f.test_runs += 1;
                if e.diff.is_some_and(|d| d.secs > 0 || d.files > 0) {
                    f.test_runs_with_evidence += 1;
                }
            }
            EventKind::Commit => f.commit_events += 1,
            _ => {}
        }
    }
    f.days = days.len();
    f.headless_prompts = headless_prompts(&events).0;
    f.rhythm_checked = f.human_events > REGULAR_GAPS;
    f.rhythm_found = any_group(&event_groups(r), events_rhythm_hold).is_some();
    let (active, unbacked) = active_time(r);
    f.active_secs = intervals::total(&active);
    f.active_unbacked_secs = intervals::total(&unbacked);
    f.own_program_secs = own_program_secs(r);
    f.art_secs = intervals::total(&art_time(r));
    let stats: Vec<CommitStat> = r.commits.iter().filter_map(|c| c.stat).collect();
    if !stats.is_empty() {
        f.commit_sizes = Some(CommitSizes {
            commits: stats.len(),
            added: stats.iter().map(|s| u64::from(s.added)).sum(),
            removed: stats.iter().map(|s| u64::from(s.removed)).sum(),
            files: stats.iter().map(|s| u64::from(s.files)).sum(),
        });
        let credited = recompute(r).credited;
        f.commit_check = Some(match commit_evidence(r, &events, credited) {
            Some(CommitEvidence::Hold(_)) => CommitCheck::Hold,
            Some(CommitEvidence::Note(_)) => CommitCheck::Note,
            None => CommitCheck::NoHold,
        });
    }
    f
}

/// Two prompts whose SimHashes differ in at most this many bits are
/// near-duplicates.
const NEAR_BITS: u32 = 3;

/// How many prompts (with a SimHash) a receipt needs before repeats are flagged.
const MIN_PROMPTS_FOR_REPEATS: usize = 6;

/// Most prompts looked at for repeats, so a huge receipt can't make this slow.
const MAX_PROMPTS_FOR_REPEATS: usize = 20_000;

/// How many prompts have a near-duplicate among the others, and how many
/// prompts have a SimHash at all (up to a limit).
///
/// Two hashes within 3 bits of each other agree on at least one of four
/// 16-bit quarters, so only hashes that share a quarter are compared.
fn near_duplicate_prompts(events: &[Event]) -> (usize, usize) {
    use std::collections::HashMap;
    let sims: Vec<u64> = events
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::Prompt(p) => p.sim,
            _ => None,
        })
        .take(MAX_PROMPTS_FOR_REPEATS)
        .collect();
    let mut similar = vec![false; sims.len()];
    for quarter in 0..4 {
        let mut buckets: HashMap<u64, Vec<usize>> = HashMap::new();
        for (i, sim) in sims.iter().enumerate() {
            buckets
                .entry(sim >> (16 * quarter) & 0xffff)
                .or_default()
                .push(i);
        }
        for group in buckets.values().filter(|g| g.len() > 1) {
            for (n, &i) in group.iter().enumerate() {
                for &j in &group[n + 1..] {
                    if similar[i] && similar[j] {
                        continue;
                    }
                    if crate::event::hamming(sims[i], sims[j]) <= NEAR_BITS {
                        similar[i] = true;
                        similar[j] = true;
                    }
                }
            }
        }
    }
    (similar.iter().filter(|s| **s).count(), sims.len())
}

/// How many prompts a receipt needs before non-interactive ones are counted.
const MIN_PROMPTS_FOR_HEADLESS: usize = 10;

/// Tools whose session logs look the same for a typed prompt and a scripted one.
const UNMARKED_TOOLS: [&str; 2] = ["pi", "hermes"];

fn prompts_from_unmarked_tools(events: &[Event]) -> usize {
    events
        .iter()
        .filter(|e| matches!(e.kind, EventKind::Prompt(_)))
        .filter(|e| UNMARKED_TOOLS.contains(&e.tool.as_str()))
        .count()
}

/// How many prompts came from non-interactive runs, and how many prompts
/// there are.
fn headless_prompts(events: &[Event]) -> (usize, usize) {
    let mut headless = 0;
    let mut total = 0;
    for e in events {
        if let EventKind::Prompt(p) = &e.kind {
            total += 1;
            headless += usize::from(p.headless);
        }
    }
    (headless, total)
}

/// The edit vs commit size check. Only
/// commits that report a size count (older ones and tools that can't measure
/// say nothing), and a receipt with none of those is never flagged for this.
/// The sizes are the client's word, but each commit carries its hash, so a
/// reviewer can check one against the repository.
/// What the commit check found: a hold when the edits claim far more lines than
/// the commits show, a note when many hours sit over few committed lines.
enum CommitEvidence {
    Hold(String),
    Note(String),
}

/// How the many-hours note starts, so a reviewer sees it first.
pub const MANY_HOURS_NOTE: &str = "Many hours, few committed lines:";

fn commit_evidence(r: &Receipt, events: &[Event], credited: i64) -> Option<CommitEvidence> {
    let rules = Rules::default();
    let stats: Vec<CommitStat> = r.commits.iter().filter_map(|c| c.stat).collect();
    if stats.is_empty() {
        return None;
    }
    let commit_lines: u64 = stats
        .iter()
        .map(|s| u64::from(s.added) + u64::from(s.removed))
        .sum();
    let commit_files: u64 = stats.iter().map(|s| u64::from(s.files)).sum();
    let edit_lines: u64 = events
        .iter()
        .filter(|e| matches!(e.kind, EventKind::HumanEdit))
        .filter_map(|e| e.diff.map(|d| d.lines()))
        .sum();
    let many_lines = edit_lines >= rules.commit_min_edit_lines
        && edit_lines > commit_lines.saturating_mul(rules.commit_ratio);
    let many_hours = credited >= rules.commit_min_secs
        && (commit_lines as i64).saturating_mul(rules.commit_secs_per_line) < credited;
    let n = stats.len();
    if many_lines {
        return Some(CommitEvidence::Hold(format!(
            "Edits reported by the submitter: {edit_lines} changed lines. The {n} commits show {commit_lines} changed lines in {commit_files} files (from the submitter's git). The edits claim over 8 times as many. Held out of verified time."
        )));
    }
    many_hours.then(|| {
        CommitEvidence::Note(format!(
            "{MANY_HOURS_NOTE} {} min of credit. The {n} commits show {commit_lines} changed lines in {commit_files} files (from the submitter's git). Over 10 min of credit a line.",
            credited / 60
        ))
    })
}

/// Two prompts whose MinHash bags agree in at least this many of their 16
/// slots share about half of their subject words or more.
const BAG_MATCH: usize = 8;

/// How many prompts (with a bag) a receipt needs before rewording is flagged.
const MIN_PROMPTS_FOR_REWORDS: usize = 10;

/// Most prompts compared pairwise for rewording.
const MAX_PROMPTS_FOR_REWORDS: usize = 3_000;

/// Prompts logged after this time (unix seconds, 14 days after bags shipped)
/// are expected to carry a bag whenever they carry a SimHash.
const BAG_REQUIRED_AFTER: i64 = 1_797_552_000;

/// The biggest group of prompts that are all close to one prompt (the
/// centre), and how many prompts have a bag at all (up to a limit). Prompts
/// with too few content words to compare never join a group. Only prompts
/// close to the centre itself count: a prompt close to a prompt close to the
/// centre does not, so a long session drifting from one subject to the next
/// doesn't chain into one group. One group holding most of a receipt's prompts
/// means one request, reworded.
fn reworded_prompts(events: &[Event]) -> (usize, usize) {
    let bags: Vec<&[u16; crate::event::BAG_SLOTS]> = events
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::Prompt(p) => p.bag.as_ref(),
            _ => None,
        })
        .take(MAX_PROMPTS_FOR_REWORDS)
        .collect();
    let mut best = 0;
    for (i, a) in bags.iter().enumerate() {
        let near = bags
            .iter()
            .enumerate()
            .filter(|(j, b)| *j != i && crate::event::bag_matches(a, b) >= BAG_MATCH)
            .count();
        if near > 0 {
            best = best.max(near + 1);
        }
    }
    (best, bags.len())
}

/// Prompts logged since [`BAG_REQUIRED_AFTER`] that have a SimHash but no
/// bag: a client that strips the bag to dodge the reworded check, or one too
/// old to send it.
fn prompts_missing_bag(events: &[Event]) -> usize {
    events
        .iter()
        .filter(|e| e.ts > BAG_REQUIRED_AFTER)
        .filter(|e| matches!(&e.kind, EventKind::Prompt(p) if p.sim.is_some() && p.bag.is_none()))
        .count()
}

/// Prompts needed before their lengths are compared.
const MIN_PROMPTS_FOR_LENGTHS: usize = 15;

/// Prompt lengths this close together (standard deviation as a share of the
/// mean) are too even for a person typing.
const UNIFORM_LENGTH_SPREAD: f64 = 0.2;

/// When every prompt is about as long as the others: how many prompts and
/// the spread as a whole percent. People write "continue" then three
/// paragraphs; a script that rewords one request does not.
fn uniform_lengths(events: &[Event]) -> Option<(usize, u32)> {
    let lens: Vec<f64> = events
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::Prompt(p) if p.chars > 0 => Some(f64::from(p.chars)),
            _ => None,
        })
        .collect();
    if lens.len() < MIN_PROMPTS_FOR_LENGTHS {
        return None;
    }
    let n = lens.len() as f64;
    let mean = lens.iter().sum::<f64>() / n;
    let var = lens.iter().map(|l| (l - mean).powi(2)).sum::<f64>() / n;
    let spread = var.sqrt() / mean;
    (spread < UNIFORM_LENGTH_SPREAD).then_some((lens.len(), (spread * 100.0).round() as u32))
}

/// Edits with a diffstat needed before repeats are looked for.
const MIN_EDITS_FOR_DIFFSTATS: usize = 12;

/// When over 40% of measured edits share one exact diffstat (lines added,
/// lines removed and bytes): how many edits share it, out of how many.
fn repeated_diffstat(events: &[Event]) -> Option<(usize, usize)> {
    let mut counts: BTreeMap<(u32, u32, u64), usize> = BTreeMap::new();
    let mut total = 0;
    for e in events {
        if let (EventKind::HumanEdit, Some(d)) = (&e.kind, e.diff) {
            // An edit that changed nothing earns nothing (rule 9), and an
            // honest editor can log many of them (saving an unchanged file).
            if d.lines() == 0 {
                continue;
            }
            *counts.entry((d.added, d.removed, d.bytes)).or_default() += 1;
            total += 1;
        }
    }
    let most = counts.values().copied().max()?;
    (total >= MIN_EDITS_FOR_DIFFSTATS && most * 10 > total * 4).then_some((most, total))
}

fn repeats_hold(events: &[Event]) -> Option<String> {
    let (similar, of) = near_duplicate_prompts(events);
    (of >= MIN_PROMPTS_FOR_REPEATS && similar * 10 > of * 3).then(|| format!(
        "{similar} of {of} prompts are near-duplicates of another prompt in this receipt (same words, within {NEAR_BITS} bits): the same prompt was probably sent over and over."
    ))
}

fn headless_hold(events: &[Event]) -> Option<String> {
    let (headless, of) = headless_prompts(events);
    (of >= MIN_PROMPTS_FOR_HEADLESS && headless * 2 > of).then(|| format!(
        "{headless} of {of} prompts were marked by the submitter's computer as non-interactive runs (like `claude -p` or no terminal). Held out of verified time."
    ))
}

fn reworded_hold(events: &[Event]) -> Option<String> {
    let (reworded, of) = reworded_prompts(events);
    (of >= MIN_PROMPTS_FOR_REWORDS && reworded * 10 > of * 5).then(|| format!(
        "{reworded} of {of} prompts reuse about half of one prompt's subject words in new wordings: the same request was probably reworded and sent over and over. Held out of verified time."
    ))
}

fn lengths_hold(events: &[Event]) -> Option<String> {
    uniform_lengths(events).map(|(n, spread)| format!(
        "{n} prompts are all of similar length (within {spread}% of the average): hand-written prompts vary far more. Held out of verified time."
    ))
}

fn diffstat_hold(events: &[Event]) -> Option<String> {
    repeated_diffstat(events).map(|(n, of)| format!(
        "{n} of {of} edits report the same diffstat down to the byte: real edits don't repeat exactly. Held out of verified time."
    ))
}

fn rhythm_hold(times: &[i64]) -> Option<String> {
    regular_rhythm(times).map(|r| match r {
        Rhythm { events, secs, cycle: 1 } => format!(
            "Activity is unusually regular ({events} events about {secs} s apart): this looks scripted. Held out of verified time."
        ),
        Rhythm { events, secs, cycle } => format!(
            "Activity repeats the same pattern of {cycle} events every {secs} s ({events} events): this looks scripted. Held out of verified time."
        ),
    })
}

fn events_rhythm_hold(events: &[Event]) -> Option<String> {
    rhythm_hold(&rhythm_times(events))
}

fn long_day_hold(date: &str, secs: i64) -> Option<String> {
    (secs > LONG_DAY_SECS).then(|| {
        format!(
            "{date} claims {} hours of credit in one day (over 16). Held out of verified time.",
            secs / 3_600
        )
    })
}

fn unbroken_hold(secs: i64) -> Option<String> {
    (secs > UNBROKEN_SECS).then(|| {
        format!(
        "{} hours of credited time with no break of 20 minutes or more. Held out of verified time.",
        secs / 3_600
    )
    })
}

/// Typing time (rule 6) on one UTC date, from an account's receipts that show no
/// hand work, before the next one is held. Each project and each receipt starts
/// with a fresh allowance of 10 minutes, so this is what stops a script from
/// moving to a new folder every quarter of an hour.
const TYPING_ONLY_SECS: i64 = 30 * 60;

/// The typing time `r` earned with no hand work in it, as (time, seconds), for
/// another receipt's [`Nearby`].
pub fn typing_only(r: &Receipt) -> Vec<(i64, i64)> {
    crate::credit::typing_without_work(&credit_input(r, false).0, Rules::default())
}

/// Judged by date, and each prompt once however many receipts show it.
fn typing_only_hold(mine: &[(i64, i64)], theirs: &[(i64, i64)]) -> Option<String> {
    let dates: std::collections::BTreeSet<i64> =
        mine.iter().map(|(ts, _)| ts.div_euclid(86_400)).collect();
    let mut prompts: BTreeMap<i64, i64> = BTreeMap::new();
    for &(ts, secs) in mine.iter().chain(theirs) {
        if dates.contains(&ts.div_euclid(86_400)) {
            let most = prompts.entry(ts).or_default();
            *most = secs.max(*most);
        }
    }
    let mut by_date: BTreeMap<i64, i64> = BTreeMap::new();
    for (ts, secs) in prompts {
        *by_date.entry(ts.div_euclid(86_400)).or_default() += secs;
    }
    let most = by_date.into_values().max()?;
    (most > TYPING_ONLY_SECS).then(|| {
        format!(
            "{} minutes of typing time in one day come from receipts with prompts but no edit, test or commit. Held out of verified time.",
            most / 60
        )
    })
}

/// Merged stretches of clock time.
type Spans = Vec<(i64, i64)>;

/// Hand work this close to active time (rule 13) backs it up.
const BACKED_WITHIN: i64 = 30 * 60;

/// Around AI use, Ember looks at the keyboard and mouse this long after an AI tool was
/// last used (`WORK_WINDOW` in the client's activity.rs), plus some slack. Later than
/// that it logs time only near hand edits and commits (`HAND_WINDOW` there).
const WATCHED_AFTER_AI: i64 = 30 * 60 + 5 * 60;

/// Unbacked active time is noted past this, if it is also over a quarter of the
/// receipt's credit.
const UNBACKED_NOTE_SECS: i64 = 30 * 60;

/// Active time this long, and most of the receipt's credit, is noted even with
/// work near it: a few actions can carry hours of it.
const MOSTLY_ACTIVE_SECS: i64 = 2 * 3_600;

/// [`doubted`] time on one UTC date, from all of an account's receipts,
/// before they are held. The rules allow one project this much with no hand work,
/// so it takes more than one project, or long breaks, to pass it that way.
const ACTIVE_ONLY_SECS: i64 = 2 * 3_600;

/// The time that counts only because the keyboard or mouse was in use (rule
/// 13), and the part of it with no hand edit, test or commit within
/// [`BACKED_WITHIN`]. The commits git lists count too: not everyone has the hook.
fn active_time(r: &Receipt) -> (Spans, Spans) {
    let rules = Rules::default();
    let (events, _) = credit_input(r, false);
    let active = crate::credit::active_time(&events, &r.project, rules);
    if active.is_empty() {
        return Default::default();
    }
    let mut work = crate::credit::hand_work_times(&project_events(r), &rules);
    work.extend(r.commits.iter().map(|c| c.time));
    let unbacked = without(&active, work, BACKED_WITHIN, BACKED_WITHIN);
    (active, unbacked)
}

/// The minutes of `spans` with none of `times` from `before` seconds earlier to
/// `after` seconds later. A long stretch can be near one at one end only.
fn without(spans: &[(i64, i64)], mut times: Vec<i64>, before: i64, after: i64) -> Spans {
    times.sort_unstable();
    let far = |ts: i64| {
        let near = times.partition_point(|t| *t < ts.saturating_sub(before));
        times
            .get(near)
            .is_none_or(|t| *t > ts.saturating_add(after))
    };
    let minutes = spans
        .iter()
        .flat_map(|&(s, e)| (s..e).step_by(60).map(move |t| (t, e.min(t + 60))))
        .filter(|(s, _)| far(*s))
        .collect();
    intervals::merge(minutes)
}

/// The time of `r` that needs a person to look at it when there is a lot, for
/// another receipt's [`Nearby`]: all active time when the receipt shows no hand
/// work, and any active time and test runs with no AI tool used shortly before.
/// An honest log has the second kind when the AI was used in another project, or when
/// someone codes by hand and saves rarely. `ai` is when that is known to have happened ([`ai_times`] of the other receipts).
///
/// A test run straight after a measured edit is left out. The time before the
/// edit was never doubted, so a script gains nothing by adding the run. For the same
/// reason active time between two measured edits [`EDITS_TOGETHER`] apart is left
/// out: a script that logs an edit every 5 minutes could as well log one every 2,
/// which rule 2 pays in full. An edit now and then doesn't excuse a mouse mover.
pub fn doubted(r: &Receipt, ai: &[i64]) -> Vec<(i64, i64)> {
    let rules = Rules::default();
    let (credited, _) = credit_input(r, false);
    let events = project_events(r);
    let ai: Vec<i64> = shown_ai_times(r).chain(ai.iter().copied()).collect();
    let mut all = crate::credit::active_time(&credited, &r.project, rules);
    let work = crate::credit::hand_work_times(&events, &rules);
    if !work.is_empty() || !r.commits.is_empty() {
        all = without(&all, ai.clone(), WATCHED_AFTER_AI, 60);
        all = intervals::subtract(&all, &between_edits(&events));
    }
    let checked_edits = tests_after_edits(&events);
    let mut tests = crate::credit::test_time(&credited, &r.project, rules);
    tests.retain(|(_, ran)| !checked_edits.contains(ran));
    all.extend(without(&tests, ai, WATCHED_AFTER_AI, 60));
    intervals::merge(all)
}

/// Coding by hand saves at least this often. Longer than that, and the time between
/// two edits rests on the keyboard and mouse alone.
const EDITS_TOGETHER: i64 = 5 * 60;

/// The time between hand edits that follow each other within [`EDITS_TOGETHER`], where
/// both changed lines and not the same amount.
fn between_edits(events: &[Event]) -> Spans {
    let mut edits: Vec<&Event> = events
        .iter()
        .filter(|e| matches!(e.kind, EventKind::HumanEdit))
        .collect();
    edits.sort_by_key(|e| e.ts);
    let changed = |e: &Event| e.diff.is_some_and(|d| d.lines() > 0);
    intervals::merge(
        edits
            .windows(2)
            .filter(|w| w[1].ts - w[0].ts <= EDITS_TOGETHER)
            .filter(|w| changed(w[0]) && changed(w[1]) && w[0].diff != w[1].diff)
            .map(|w| (w[0].ts, w[1].ts))
            .collect(),
    )
}

/// The times of test runs whose last action before them was a hand edit that
/// changed lines, and not just the same amount as the edit before it.
fn tests_after_edits(events: &[Event]) -> std::collections::BTreeSet<i64> {
    let mut actions: Vec<&Event> = events.iter().filter(|e| e.kind.is_human()).collect();
    actions.sort_by_key(|e| e.ts);
    let (mut last_edit, mut after_edit) = (None, false);
    let mut out = std::collections::BTreeSet::new();
    for e in actions {
        match e.kind {
            EventKind::HumanEdit => {
                after_edit = e.diff.is_some_and(|d| d.lines() > 0) && e.diff != last_edit;
                last_edit = e.diff;
            }
            EventKind::TestRun => {
                if std::mem::take(&mut after_edit) {
                    out.insert(e.ts);
                }
            }
            _ => after_edit = false,
        }
    }
    out
}

/// What an agent does counts as AI use this long after the last prompt. A stop or
/// a tool with no prompt before it says nothing about a person using the AI.
const RUN_FROM_PROMPT: i64 = 3_600;

/// A run goes on for hours from one prompt. Past [`RUN_FROM_PROMPT`] it still counts
/// this long after a prompt or tool use that counted.
const RUN_GOES_ON: i64 = 10 * 60;

/// When an AI tool was used, by every entry `r` shows in full, with the entry's
/// number: the prompts, and what an agent did in a run that began with one.
/// Time moved to another project is still AI use.
pub fn ai_times(r: &Receipt) -> impl Iterator<Item = (u64, i64)> {
    prompted_ai(
        r.entries
            .iter()
            .filter_map(|entry| Some((entry.seq(), entry.event()?))),
    )
    .into_iter()
}

/// The rule of [`ai_times`] for numbered events in any order.
fn prompted_ai<'a>(events: impl Iterator<Item = (u64, &'a Event)>) -> Vec<(u64, i64)> {
    let mut used: Vec<(u64, &Event)> = events.filter(|(_, e)| e.kind.is_ai()).collect();
    used.sort_by_key(|(seq, e)| (e.ts, *seq));
    let (mut asked, mut busy) = (None, None);
    let within = |since: Option<i64>, ts: i64, secs| since.is_some_and(|t| ts - t <= secs);
    used.retain(|(_, e)| {
        if matches!(e.kind, EventKind::Prompt(_)) {
            asked = Some(e.ts);
        }
        let counts = within(asked, e.ts, RUN_FROM_PROMPT) || within(busy, e.ts, RUN_GOES_ON);
        // A stop ends a run, so it doesn't carry one on.
        if counts && !matches!(e.kind, EventKind::AgentStop) {
            busy = Some(e.ts);
        }
        counts
    });
    used.into_iter().map(|(seq, e)| (seq, e.ts)).collect()
}

/// [`ai_times`] inside the submitted window.
fn shown_ai_times(r: &Receipt) -> impl Iterator<Item = i64> + '_ {
    ai_times(r)
        .map(|(_, ts)| ts)
        .filter(|ts| (r.from..=r.to).contains(ts))
}

/// Whether the 2-hour hold on [`doubted`] time is on `r`, given `ai`.
pub fn is_doubted(r: &Receipt, ai: &[i64]) -> bool {
    doubted_hold(&doubted(r, ai), &[]).is_some()
}

/// The other projects whose receipts would lift that hold from `r`, by when
/// `ledger` (the whole log it was made from) says an AI tool was used in them.
/// Only for the person's own computer: a receipt doesn't name other projects.
pub fn projects_that_vouch(r: &Receipt, ledger: &[Entry]) -> Vec<String> {
    if !is_doubted(r, &[]) {
        return Vec::new();
    }
    let window = r.from - WATCHED_AFTER_AI..=r.to;
    let mut by_project: BTreeMap<&str, Vec<(u64, &Event)>> = BTreeMap::new();
    for entry in ledger {
        let e = &entry.event;
        if e.project != r.project && window.contains(&e.ts) {
            by_project
                .entry(&e.project)
                .or_default()
                .push((entry.seq, e));
        }
    }
    // By the rule the server uses on the receipt that would be sent.
    let used: BTreeMap<&str, Vec<i64>> = by_project
        .into_iter()
        .map(|(project, events)| {
            let ai = prompted_ai(events.into_iter());
            (
                project,
                ai.into_iter().map(|(_, ts)| ts).collect::<Vec<_>>(),
            )
        })
        .filter(|(_, ai)| !ai.is_empty())
        .collect();
    let all: Vec<i64> = used.values().flatten().copied().collect();
    if used.is_empty() || is_doubted(r, &all) {
        return Vec::new();
    }
    // One is enough more often than not, and each one sent becomes public.
    match used.iter().find(|(_, ai)| !is_doubted(r, ai)) {
        Some((project, _)) => vec![project.to_string()],
        None => used.keys().map(|p| p.to_string()).collect(),
    }
}

/// What a reviewer needs to judge [`doubted`] time: what was done in it, or why
/// it is not held.
fn doubted_note(r: &Receipt, ai: &[i64]) -> Option<String> {
    let alone = doubted(r, &[]);
    doubted_hold(&alone, &[])?;
    let beside = doubted(r, ai);
    if doubted_hold(&beside, &[]).is_none() {
        return Some(format!(
            "{} min have no AI tool used in this project in the half hour before. They are not held, because another receipt from this account shows one in use at that time.",
            (intervals::total(&alone) - intervals::total(&beside)) / 60
        ));
    }
    let inside = |ts: i64| alone.iter().any(|(s, e)| (*s..=*e).contains(&ts));
    let events: Vec<Event> = project_events(r)
        .into_iter()
        .filter(|e| inside(e.ts))
        .collect();
    let count = |is: fn(&EventKind) -> bool| events.iter().filter(|e| is(&e.kind)).count();
    let lines: u64 = events
        .iter()
        .filter(|e| matches!(e.kind, EventKind::HumanEdit))
        .filter_map(|e| e.diff)
        .map(|d| d.lines())
        .sum();
    let commits = r.commits.iter().filter(|c| inside(c.time)).count();
    let elsewhere = r
        .entries
        .iter()
        .filter_map(SegmentEntry::human_time)
        .filter(|ts| inside(*ts))
        .count();
    Some(format!(
        "In the held keyboard, mouse and test time: {} hand edits (about {lines} lines), {} test runs, {commits} commits, and {elsewhere} actions in the person's other projects. Coding by hand with no AI, or while it works elsewhere, looks like this. Compare it with the commits, and ask which AI was used where.",
        count(|k| matches!(k, EventKind::HumanEdit)),
        count(|k| matches!(k, EventKind::TestRun)),
    ))
}

/// The most seconds any date of `mine` has, counting `theirs` too.
fn most_on_my_dates(mine: &[(i64, i64)], theirs: &[(i64, i64)]) -> Option<i64> {
    let days = secs_by_date(mine);
    let all = intervals::merge(mine.iter().chain(theirs).copied().collect());
    secs_by_date(&all)
        .into_iter()
        .filter(|(date, _)| days.contains_key(date))
        .map(|(_, secs)| secs)
        .max()
}

fn doubted_hold(mine: &[(i64, i64)], theirs: &[(i64, i64)]) -> Option<String> {
    let most = most_on_my_dates(mine, theirs)?;
    (most > ACTIVE_ONLY_SECS).then(|| {
        format!(
            "{} minutes in one day count only because the keyboard or mouse was in use or a test run was reported, with no hand work on the receipt or no AI tool used in the half hour before. Held out of verified time.",
            most / 60
        )
    })
}

/// A mouse mover looks like a person to Ember, so the reviewer is told when a
/// lot of the time has nothing else behind it.
fn active_note(r: &Receipt, credited: i64) -> Option<String> {
    let (active, unbacked) = active_time(r);
    let (active, unbacked) = (intervals::total(&active), intervals::total(&unbacked));
    if unbacked > UNBACKED_NOTE_SECS && unbacked > credited / 4 {
        return Some(format!(
            "{} min of {} count only because the keyboard or mouse was in use, with no edit, test or commit within {} minutes. That can be reading, and something that moves the mouse looks the same. Reviewers should check.",
            unbacked / 60,
            credited / 60,
            BACKED_WITHIN / 60
        ));
    }
    (active > MOSTLY_ACTIVE_SECS && active > credited / 4 * 3).then(|| {
        let actions = project_events(r).iter().filter(|e| e.kind.is_human()).count();
        format!(
            "{} min of {} count only because the keyboard or mouse was in use, between {actions} logged actions. That can be coding by hand, and something that moves the mouse looks the same. Reviewers should compare it with the commits.",
            active / 60,
            credited / 60
        )
    })
}

/// Credited time in the project's own program, whichever rule counted it.
fn own_program_secs(r: &Receipt) -> i64 {
    use crate::moves::Filing;
    let longest = Rules::default().active_span;
    let (events, _) = credit_input(r, false);
    let used = events
        .iter()
        .map(Filed::event)
        .filter_map(|e| match e.kind {
            EventKind::Active { secs } if e.tool == crate::event::OWN_PROGRAM_TOOL => {
                Some((e.ts.saturating_sub(i64::from(secs).min(longest)), e.ts))
            }
            _ => None,
        });
    let used = intervals::merge(used.collect());
    if used.is_empty() {
        return 0;
    }
    intervals::overlap(&used, &credited_intervals(r))
}

/// Own program time this long, and over half of the credit, is noted.
const OWN_PROGRAM_NOTE_SECS: i64 = 3_600;

fn own_program_note(r: &Receipt, credited: i64) -> Option<String> {
    let own = own_program_secs(r);
    (own > OWN_PROGRAM_NOTE_SECS && own > credited / 2).then(|| {
        format!(
            "{} min of {} were spent in the project's own program, a game or app run from its folder. Testing looks like this, and so does playing. Reviewers should try the project and compare.",
            own / 60,
            credited / 60
        )
    })
}

/// Art app time (rule 14) on this receipt, for it and for another receipt's
/// [`Nearby`].
pub fn art_time(r: &Receipt) -> Vec<(i64, i64)> {
    let (events, _) = credit_input(r, false);
    crate::credit::art_time(&events, &r.project, Rules::default())
}

/// Art app time on one UTC date, over an account's receipts, before it is held.
/// Nothing but the keyboard and mouse is behind it, so a note isn't enough.
const ART_HOLD_SECS: i64 = 3 * 3_600;

fn art_hold(mine: &[(i64, i64)], theirs: &[(i64, i64)]) -> Option<String> {
    let most = most_on_my_dates(mine, theirs)?;
    (most > ART_HOLD_SECS).then(|| {
        format!(
            "{} minutes in one day are art app time, with only keyboard and mouse use behind it (over 3 hours). Held out of verified time until a reviewer has seen the art files.",
            most / 60
        )
    })
}

/// Past this much art app time, the reviewer is asked to look at the work.
const ART_NOTE_SECS: i64 = 30 * 60;

fn art_note(art: i64, credited: i64) -> Option<String> {
    (art > ART_NOTE_SECS).then(|| {
        format!(
            "{} min of {} are in art apps, known only from keyboard and mouse use, which something that moves the mouse can copy. Reviewers should ask for the art files and how they came to be.",
            art / 60,
            credited / 60
        )
    })
}

/// How far either side of a receipt the account's other receipts are looked at.
pub const NEARBY_SECS: i64 = 86_400;

/// The hold for an account that sends more receipts than can be compared.
pub const TOO_MANY_HOLD: &str = "This account sent too many receipts from around that time to compare them all. Held out of verified time.";

/// How many times a check's usual number of actions it takes to run it across
/// receipts.
const NEARBY_SAMPLE: usize = 3;

/// What the account's other receipts show around the time of this one.
#[derive(Debug, Clone, Default)]
pub struct Nearby {
    /// Their events, in any project, without the entries this receipt has.
    pub events: Vec<Event>,
    /// The time they already have verified, merged and sorted.
    pub verified: Vec<(i64, i64)>,
    /// What [`typing_only`] says of each of them.
    pub typing: Vec<(i64, i64)>,
    /// What [`doubted`] says of each of them.
    pub active: Vec<(i64, i64)>,
    /// When AI tools were used on this receipt's computer, by those of them
    /// that can vouch for it.
    pub ai: Vec<i64>,
    /// What [`art_time`] says of each of them.
    pub art: Vec<(i64, i64)>,
    /// The time on held ones made from another log than this receipt.
    pub held_elsewhere: Vec<(i64, i64)>,
}

/// Two computers used at once overlap by a little. More than this of a held
/// receipt's time, claimed again from another computer, needs a reviewer too.
const HELD_ELSEWHERE_SECS: i64 = 10 * 60;

fn held_elsewhere_hold(mine: &[(i64, i64)], held: &[(i64, i64)]) -> Option<String> {
    let both = intervals::overlap(mine, &intervals::merge(held.to_vec()));
    (both > HELD_ELSEWHERE_SECS).then(|| {
        format!(
            "{} min of this time is already on a held receipt made from another log: another computer's, or this one's before it was rebuilt. Held out of verified time.",
            both / 60
        )
    })
}

/// Whether `other` and `r` come from different logs. Each is an unbroken run of its
/// log, so two from one log that cover the same time share entries, and every number
/// they share is the same entry. A rebuilt log can keep its first entries.
pub fn other_log(r: &Receipt, other: &Receipt) -> bool {
    let have: BTreeMap<u64, &str> = r.entries.iter().map(|e| (e.seq(), e.hash())).collect();
    let mut shared = other
        .entries
        .iter()
        .filter_map(|e| Some(have.get(&e.seq())? == &e.hash()))
        .peekable();
    shared.peek().is_none() || shared.any(|same| !same)
}

/// The entries of this receipt's own project that it shows in full, by hash.
pub fn shown_own(r: &Receipt) -> impl Iterator<Item = (&str, &Event)> {
    r.entries
        .iter()
        .filter_map(|entry| Some((entry.hash(), entry.event()?)))
        .filter(|(_, e)| e.project == r.project && !e.kind.is_move())
}

/// The events of `r` that count toward it, for another receipt's [`Nearby`].
pub fn counted_events(r: &Receipt) -> Vec<(String, Event)> {
    let mut events: Vec<(String, Event)> = own_entries(r)
        .map(|(entry, e)| (entry.hash().to_string(), e.clone()))
        .collect();
    events.retain(|(_, e)| e.ts >= r.from && e.ts <= r.to);
    events
}

/// The holds this receipt gets only when it is seen next to the account's
/// other receipts. The checks in [`review`] need a number of actions, or a
/// whole day, so work sent as several short receipts must be judged as if it
/// had been sent as one.
///
/// Each check that this receipt is too short for runs again on its own events
/// plus the nearest ones from the other receipts. A receipt long enough to be
/// checked alone is left to [`review`]. Like there, time that was moved in is
/// also judged apart from the rest.
pub fn nearby_holds(r: &Receipt, nearby: &Nearby) -> Vec<String> {
    let groups = event_groups(r);
    let mut holds = Vec::new();
    if !nearby.events.is_empty() {
        type Check = fn(&[Event]) -> Option<String>;
        type Takes = fn(&Event) -> bool;
        let checks: [(Takes, usize, Check); 5] = [
            (
                |e| matches!(&e.kind, EventKind::Prompt(p) if p.sim.is_some()),
                MIN_PROMPTS_FOR_REPEATS,
                repeats_hold,
            ),
            (
                |e| matches!(e.kind, EventKind::Prompt(_)),
                MIN_PROMPTS_FOR_HEADLESS,
                headless_hold,
            ),
            (
                |e| matches!(&e.kind, EventKind::Prompt(p) if p.bag.is_some()),
                MIN_PROMPTS_FOR_REWORDS,
                reworded_hold,
            ),
            (
                |e| matches!(&e.kind, EventKind::Prompt(p) if p.chars > 0),
                MIN_PROMPTS_FOR_LENGTHS,
                lengths_hold,
            ),
            (
                |e| matches!(e.kind, EventKind::HumanEdit) && e.diff.is_some_and(|d| d.lines() > 0),
                MIN_EDITS_FOR_DIFFSTATS,
                diffstat_hold,
            ),
        ];
        for (takes, min, check) in checks {
            holds.extend(any_group(&groups, |own| {
                let mine: Vec<Event> = own.iter().filter(|e| takes(e)).cloned().collect();
                if mine.is_empty() || mine.len() >= min {
                    return None;
                }
                let theirs = nearby.events.iter().filter(|e| takes(e)).cloned();
                let seen = with_nearest(mine, theirs.collect(), min * NEARBY_SAMPLE, |e| e.ts);
                // Every short receipt is one more chance to look odd by luck, so
                // these wait for more actions than the checks on one receipt do.
                if seen.len() < min * NEARBY_SAMPLE {
                    return None;
                }
                check(&seen)
            }));
        }
        // A rhythm needs REGULAR_GAPS spans of up to MAX_CYCLE gaps.
        holds.extend(any_group(&groups, |own| {
            let mine = rhythm_times(own);
            if mine.is_empty() || mine.len() >= REGULAR_GAPS + MAX_CYCLE {
                return None;
            }
            let all: Vec<Event> = own.iter().chain(&nearby.events).cloned().collect();
            let (first, last) = (mine[0], mine[mine.len() - 1]);
            let (mine, theirs) = rhythm_times(&all)
                .into_iter()
                .partition(|t| (first..=last).contains(t));
            let mut times = with_nearest(mine, theirs, REGULAR_GAPS * 2, |t| *t);
            times.sort_unstable();
            rhythm_hold(&times)
        }));
    }

    if !nearby.typing.is_empty() {
        holds.extend(typing_only_hold(&typing_only(r), &nearby.typing));
    }
    if !nearby.active.is_empty() {
        let mine = doubted(r, &nearby.ai);
        // On its own it is `review`'s to hold.
        if doubted_hold(&mine, &[]).is_none() {
            holds.extend(doubted_hold(&mine, &nearby.active));
        }
    }

    if !nearby.art.is_empty() {
        let mine = art_time(r);
        // On its own it is `review`'s to hold.
        if art_hold(&mine, &[]).is_none() {
            holds.extend(art_hold(&mine, &nearby.art));
        }
    }

    // Long days and missing breaks, over the time the other receipts have
    // verified plus what this one would add.
    let credit = credited_intervals(r);
    holds.extend(held_elsewhere_hold(&credit, &nearby.held_elsewhere));
    let fresh = intervals::subtract(&credit, &nearby.verified);
    if !fresh.is_empty() && !nearby.verified.is_empty() {
        let all = intervals::merge(fresh.iter().chain(&nearby.verified).copied().collect());
        let (new_days, own_days) = (secs_by_date(&fresh), secs_by_date(&credit));
        for (date, secs) in secs_by_date(&all) {
            let alone = own_days.get(&date).copied().unwrap_or(0);
            if new_days.contains_key(&date) && alone <= LONG_DAY_SECS {
                holds.extend(long_day_hold(&date, secs));
            }
        }
        let alone = longest_unbroken(&credit).unwrap_or(0);
        if alone <= UNBROKEN_SECS {
            let longest = unbroken_stretches(&all)
                .into_iter()
                .filter(|(s, e)| fresh.iter().any(|(a, b)| a < e && s < b))
                .map(|(s, e)| e - s)
                .max();
            holds.extend(longest.and_then(unbroken_hold));
        }
    }
    holds
        .into_iter()
        .map(|h| format!("Counting this account's other receipts from around that time: {h}"))
        .collect()
}

/// `mine` plus the items of `theirs` closest to it in time, up to `target`.
fn with_nearest<T>(
    mut mine: Vec<T>,
    mut theirs: Vec<T>,
    target: usize,
    ts: impl Fn(&T) -> i64,
) -> Vec<T> {
    let first = mine.iter().map(&ts).min().unwrap_or(0);
    let last = mine.iter().map(&ts).max().unwrap_or(0);
    theirs.sort_by_key(|x| (first - ts(x)).max(ts(x) - last).max(0));
    theirs.truncate(target.saturating_sub(mine.len()));
    mine.append(&mut theirs);
    mine
}

/// Seconds of `intervals` (merged) on each UTC date.
fn secs_by_date(intervals: &[(i64, i64)]) -> BTreeMap<String, i64> {
    let mut days = BTreeMap::new();
    for &(start, end) in intervals {
        let mut at = start;
        while at < end {
            let stop = end.min((at.div_euclid(86_400) + 1) * 86_400);
            *days.entry(crate::day::utc_date(at)).or_default() += stop - at;
            at = stop;
        }
    }
    days
}

/// A day claiming more than this much credit is held.
const LONG_DAY_SECS: i64 = 16 * 3_600;

/// How many gaps in a row it takes to call activity regular.
const REGULAR_GAPS: usize = 20;

/// Credited time with no break of at least `BREAK_SECS` longer than this is
/// held: people stop for food and rest, scripts don't.
const UNBROKEN_SECS: i64 = 6 * 3_600;
const BREAK_SECS: i64 = 20 * 60;

/// Signs of scripted or implausible activity. Each one is a hold: the server
/// keeps the receipt's time out of verified time. They are not accusations; an
/// honest marathon can trip one.
fn hold_flags(r: &Receipt, ai: &[i64]) -> Vec<String> {
    let mut flags = Vec::new();
    let events = project_events(r);
    flags.extend(any_group(&event_groups(r), events_rhythm_hold));
    let mut per_day: BTreeMap<String, i64> = BTreeMap::new();
    for ((date, _), t) in credit_by_day(&events, Rules::default()) {
        *per_day.entry(date).or_default() += t.credited;
    }
    for (date, secs) in per_day {
        flags.extend(long_day_hold(&date, secs));
    }
    flags.extend(longest_unbroken(&credited_intervals(r)).and_then(unbroken_hold));
    flags.extend(doubted_hold(&doubted(r, ai), &[]));
    flags.extend(art_hold(&art_time(r), &[]));
    flags
}

/// Credited time joined into stretches: a new one starts after a gap of at
/// least `BREAK_SECS`. Each is the start of its first interval to the end of its last.
fn unbroken_stretches(intervals: &[(i64, i64)]) -> Vec<(i64, i64)> {
    let mut out: Vec<(i64, i64)> = Vec::new();
    for &(s, e) in intervals {
        match out.last_mut() {
            Some(last) if s - last.1 < BREAK_SECS => last.1 = last.1.max(e),
            _ => out.push((s, e)),
        }
    }
    out
}

/// The longest of the unbroken stretches, in seconds.
fn longest_unbroken(intervals: &[(i64, i64)]) -> Option<i64> {
    unbroken_stretches(intervals)
        .into_iter()
        .map(|(s, e)| e - s)
        .max()
}

/// Notes for a reviewer that are not problems on their own.
fn notes(r: &Receipt) -> Vec<String> {
    let events = project_events(r);
    let credited = recompute(r).credited;
    let art = intervals::total(&art_time(r));
    // Art changes no lines of code, so it isn't held against them.
    few_lines_note(&events, credited - art)
        .into_iter()
        .chain(browser_tick_note(r, credited))
        .chain(active_note(r, credited))
        .chain(own_program_note(r, credited))
        .chain(art_note(art, credited))
        .collect()
}

/// How far over what its entries earn a move's own number may be: the first
/// action's gap (up to 5 minutes) starts before anything shown here, and an
/// entry logged late can be missing from the middle.
const MOVE_SLACK_SECS: i64 = 600;

/// Moves that say they brought clearly more than their entries earn. Only a
/// move that lies wholly in the window can be judged: a longer one also moved
/// time this receipt doesn't show. A note, not a hold: the number only limits
/// what a move can earn, never adds to it, and entries logged late (read from
/// another tool, or a server) can honestly take some of the time.
fn overclaimed_moves(r: &Receipt) -> Option<String> {
    let earned: BTreeMap<u64, i64> = moves(r).into_iter().map(|m| (m.id, m.secs)).collect();
    let over = r
        .entries
        .iter()
        .filter_map(SegmentEntry::event)
        .filter(|e| match &e.kind {
            EventKind::MovedIn {
                id, start, secs, ..
            } => {
                e.project == r.project
                    && *start >= r.from
                    && earned.get(id).is_some_and(|got| {
                        *secs > got.saturating_mul(2).saturating_add(MOVE_SLACK_SECS)
                    })
            }
            _ => false,
        })
        .count();
    (over > 0).then(|| {
        format!("{over} moves into this project say they brought far more time than their log entries earn. Only what the entries earn is counted.")
    })
}

/// Moves listed one by one in the notes; the rest are added up.
const MOVES_LISTED: usize = 5;

/// A note for each move into or out of this project. The other project isn't
/// named: these notes are shown on public pages.
fn move_notes(r: &Receipt) -> Vec<String> {
    let all = moves(r);
    let mins = |secs: i64| (secs + 30) / 60;
    let when = crate::day::utc_minute;
    let mut out: Vec<String> = all
        .iter()
        .take(MOVES_LISTED)
        .map(|m| {
            let (n, span) = (mins(m.secs), format!("{} to {}", when(m.first), when(m.last)));
            match m.from {
                Some(_) => format!(
                    "{n} min of this time was logged under another project ({span}) and moved here by the submitter on {}. The log entries are unchanged; that they belong here is the submitter's word.",
                    when(m.at)
                ),
                None => format!(
                    "{n} min logged in this project ({span}) was moved to another project on {}. It is not counted here.",
                    when(m.at)
                ),
            }
        })
        .collect();
    let rest = all.get(MOVES_LISTED..).unwrap_or_default();
    if !rest.is_empty() {
        let sum = |came: bool| {
            let secs = rest.iter().filter(|m| m.from.is_some() == came);
            mins(secs.map(|m| m.secs).sum())
        };
        out.push(format!(
            "{} more moves between projects: {} min moved here, {} min moved away.",
            rest.len(),
            sum(true),
            sum(false)
        ));
    }
    out
}

/// Extension ticks are noted past this much credit, if they are also over half.
const TICK_NOTE_SECS: i64 = 30 * 60;

/// A note when most of the credit comes from extension ticks, which say someone
/// was on a page but nothing about what they made.
fn browser_tick_note(r: &Receipt, credited: i64) -> Option<String> {
    let ticks: i64 = tool_secs(r)
        .into_iter()
        .filter(|(tool, _)| is_tick_tool(tool))
        .map(|(_, secs)| secs)
        .sum();
    (ticks > TICK_NOTE_SECS && ticks > credited / 2).then(|| {
        format!(
            "{} min of {} come from browser ticks, which carry no evidence of work. Reviewers should check.",
            ticks / 60,
            credited / 60
        )
    })
}

/// Over this many seconds of credit per changed line is implausible...
const SECS_PER_LINE_LIMIT: i64 = 600;
/// ...but only once the project has at least this much credit.
const MIN_SECS_FOR_LINE_CHECK: i64 = 3_600;

/// Total lines changed by the person: the larger of what their logged edits
/// and their commits measured (the two overlap, so they are not added), and how
/// many events carried a diffstat at all.
fn lines_changed(events: &[Event]) -> (u64, usize) {
    let (mut edits, mut commits, mut measured) = (0u64, 0u64, 0usize);
    for e in events {
        let Some(d) = e.diff else { continue };
        match e.kind {
            EventKind::HumanEdit => edits += d.lines(),
            EventKind::Commit => commits += d.lines(),
            _ => continue,
        }
        measured += 1;
    }
    (edits.max(commits), measured)
}

/// A note when the credit per changed line is implausible: more than 10 minutes
/// a line over at least an hour. Nothing is said when no edit was measured, since
/// old logs and some tools carry no diffstat.
fn few_lines_note(events: &[Event], credited: i64) -> Option<String> {
    let (lines, measured) = lines_changed(events);
    if measured == 0 || credited < MIN_SECS_FOR_LINE_CHECK {
        return None;
    }
    if credited as u64 <= lines.saturating_mul(SECS_PER_LINE_LIMIT as u64) {
        return None;
    }
    Some(format!(
        "{} min credited for {lines} changed lines (over 10 min a line): the time doesn't match the amount of code changed. Reviewers should check.",
        credited / 60
    ))
}

/// What `regular_rhythm` found: how many events, the usual time in seconds
/// that one cycle takes, and how many gaps make up a cycle (1 = every gap the
/// same).
#[derive(Debug, PartialEq, Eq)]
struct Rhythm {
    events: usize,
    secs: i64,
    cycle: usize,
}

/// Longest repeating pattern looked for: a loop of up to this many events
/// (say two prompts and an edit) that comes round at the same pace.
const MAX_CYCLE: usize = 4;

/// If the gaps between `times` (see `rhythm_times`) are suspiciously even, says so. "Even"
/// means at least 20 gaps in a row where either the standard deviation is
/// under 3 s, or over 80% of them are within 2 s of one value. Gaps under 10 s
/// don't count as a rhythm: bursts of fast edits are normal for a person.
///
/// A script can vary single gaps (100 s, 100 s, 130 s, ...) and still loop. So
/// the same test runs on the time across 2, 3 and 4 gaps: a loop shows up as
/// one value there, while a person's spans of a few events still scatter.
/// Cycles must take at least a minute, so typing bursts don't count.
fn regular_rhythm(times: &[i64]) -> Option<Rhythm> {
    for cycle in 1..=MAX_CYCLE {
        let spans: Vec<i64> = times.windows(cycle + 1).map(|w| w[cycle] - w[0]).collect();
        let min_secs = if cycle == 1 { 10 } else { 60 };
        if let Some(secs) = even(&spans, cycle == 1).filter(|s| *s >= min_secs) {
            return Some(Rhythm {
                events: times.len(),
                secs,
                cycle,
            });
        }
    }
    None
}

/// The browser extension ticks on a 30 second timer, so ticks this close
/// together are one visit, not separate actions.
const TICK_RUN_GAP: i64 = 90;
/// Ticks stop after a minute without the person, so an unbroken run longer
/// than this is not treated as one visit.
const MAX_TICK_RUN: i64 = 3_600;

/// Whether `tool` is one the browser extension ticks as.
fn is_tick_tool(tool: &str) -> bool {
    crate::event::base_tool(tool) == "browser" || crate::event::is_chat_tool(tool)
}

/// The times of the human events, in order, with each unbroken run of browser
/// extension ticks up to `MAX_TICK_RUN` long counted once (at its start).
/// Without this a person on a page for 10 minutes looks like a script. Slower
/// "ticks" and longer runs stay in.
fn rhythm_times(events: &[Event]) -> Vec<i64> {
    let mut human: Vec<&Event> = events.iter().filter(|e| e.kind.is_human()).collect();
    human.sort_by_key(|e| e.ts);
    let mut times = Vec::with_capacity(human.len());
    let mut run: Vec<i64> = Vec::new();
    let flush = |run: &mut Vec<i64>, times: &mut Vec<i64>| {
        if let (Some(&first), Some(&last)) = (run.first(), run.last()) {
            if last - first > MAX_TICK_RUN {
                times.append(run);
            } else {
                times.push(first);
                run.clear();
            }
        }
    };
    for e in human {
        let tick =
            matches!(e.kind, EventKind::TestRun) && e.diff.is_none() && is_tick_tool(&e.tool);
        if !tick || run.last().is_some_and(|&t| e.ts - t > TICK_RUN_GAP) {
            flush(&mut run, &mut times);
        }
        if tick {
            run.push(e.ts);
        } else {
            times.push(e.ts);
        }
    }
    flush(&mut run, &mut times);
    times
}

/// The usual value of `spans` if they are suspiciously even (see
/// `regular_rhythm`). `by_spread` also accepts a standard deviation under 3 s.
fn even(spans: &[i64], by_spread: bool) -> Option<i64> {
    if spans.len() < REGULAR_GAPS {
        return None;
    }
    let n = spans.len() as f64;
    let mean = spans.iter().sum::<i64>() as f64 / n;
    let var = spans
        .iter()
        .map(|g| (*g as f64 - mean).powi(2))
        .sum::<f64>()
        / n;
    let mut sorted = spans.to_vec();
    sorted.sort_unstable();
    // The most spans inside any window of 4 s (within 2 s either side of one value).
    let (mut best, mut best_at, mut lo) = (0, 0, 0);
    for hi in 0..sorted.len() {
        while sorted[hi] - sorted[lo] > 4 {
            lo += 1;
        }
        if hi + 1 - lo > best {
            best = hi + 1 - lo;
            best_at = sorted[(lo + hi) / 2];
        }
    }
    if by_spread && var.sqrt() < 3.0 {
        Some(mean.round() as i64)
    } else if best * 10 > spans.len() * 8 {
        Some(best_at)
    } else {
        None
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
            diff: None,
            session: None,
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
                sim: None,
                bag: None,
                headless: false,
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
            stat: None,
        }]
    }

    /// Prompts every 10 minutes for `mins` from `from`, and the mouse always moving.
    fn jiggled(project: &str, from: i64, mins: i64) -> Vec<Event> {
        let mut events = Vec::new();
        for m in 0..mins {
            let ts = from + m * 60;
            if m % 10 == 0 {
                events.push(prompt(ts, project, false));
                events.push(ev(ts + 20 + m % 7, project, EventKind::AgentStop));
            }
            let mut e = ev(ts + 59, project, EventKind::Active { secs: 60 });
            e.tool = crate::event::ACTIVITY_TOOL.into();
            events.push(e);
        }
        events
    }

    #[test]
    fn time_in_the_projects_own_program_is_shown_to_the_reviewer() {
        let day = 86_400 * 100;
        // Two hours at the keyboard, with a commit every 20 minutes. The first `own`
        // minutes were spent in the game itself.
        let receipt = |own: i64| {
            let mut events = jiggled("game", day, 120);
            events.extend((1..6).map(|i| ev(day + i * 1_200 + i, "game", EventKind::Commit)));
            for e in &mut events {
                if matches!(e.kind, EventKind::Active { .. }) && e.ts <= day + own * 60 {
                    e.tool = crate::event::OWN_PROGRAM_TOOL.into();
                }
            }
            events.sort_by_key(|e| e.ts);
            build(&ledger(events), "game", day, day + 86_399, vec![])
        };
        let noted = |r: &Receipt| {
            let notes = review(r).notes;
            notes.iter().any(|n| n.contains("project's own program"))
        };
        let (none, some, most) = (receipt(0), receipt(30), receipt(90));
        assert_eq!(card_facts(&none).own_program_secs, 0);
        assert!((29 * 60..=30 * 60).contains(&card_facts(&some).own_program_secs));
        assert!((89 * 60..=90 * 60).contains(&card_facts(&most).own_program_secs));
        assert!(!noted(&none) && !noted(&some) && noted(&most));
        // It is only told apart: the same seconds count, and nothing more is held.
        assert_eq!(none.claimed_secs, most.claimed_secs);
        assert_eq!(review(&none).flags, review(&most).flags);
        assert_eq!(card_facts(&none).active_secs, card_facts(&most).active_secs);
        // Made-up entries can't show more than was credited.
        let mut log: Vec<Event> = (0..60)
            .map(|i| {
                ev(
                    day + 40_000 + i * 60,
                    "game",
                    EventKind::Active { secs: 60 },
                )
            })
            .collect();
        log.iter_mut()
            .for_each(|e| e.tool = crate::event::OWN_PROGRAM_TOOL.into());
        log.insert(0, prompt(day, "game", false));
        let r = build(&ledger(log), "game", day, day + 86_399, vec![]);
        assert_eq!(card_facts(&r).own_program_secs, 0);
    }

    #[test]
    fn a_receipt_of_art_alone_is_shown_to_the_reviewer_not_held() {
        let day = 86_400 * 100;
        // Two and a half hours in Blender, with a break.
        let events: Vec<Event> = (1..=75)
            .chain(91..=165)
            .map(|m| {
                let mut e = ev(day + m * 60, "game", EventKind::Active { secs: 60 });
                e.tool = "blender".into();
                e
            })
            .collect();
        let log = ledger(events);
        let r = build(&log, "game", day, day + 86_399, vec![]);
        let f = card_facts(&r);
        assert_eq!((f.art_secs, f.active_secs), (9_000, 0), "{f:?}");
        let review = review(&r);
        assert!(review.flags.is_empty(), "{:?}", review.flags);
        assert!(
            review
                .notes
                .iter()
                .any(|n| n.starts_with("150 min of 150 are in art apps")),
            "{:?}",
            review.notes
        );
        // Art time is not doubted time, so the 2-hour hold leaves it alone, on
        // this receipt and next to another one.
        assert!(doubted(&r, &[]).is_empty());
        let nearby = Nearby {
            active: doubted(&r, &[]),
            art: art_time(&r),
            ..Default::default()
        };
        let other = mouse_in_blender("other", day + 80_000, 1);
        let holds = nearby_holds(&other, &nearby);
        assert!(!holds
            .iter()
            .any(|h| h.contains("in one day count only because")));
    }

    /// A mouse mover over Blender: `runs` times 50 minutes on and 25 off.
    fn mouse_in_blender(project: &str, from: i64, runs: i64) -> Receipt {
        let events: Vec<Event> = (0..runs)
            .flat_map(|run| (1..=50).map(move |m| from + (run * 75 + m) * 60))
            .map(|ts| {
                let mut e = ev(ts, project, EventKind::Active { secs: 60 });
                e.tool = "blender".into();
                e
            })
            .collect();
        let day = from - from % 86_400;
        build(&ledger(events), project, day, day + 86_399, vec![])
    }

    #[test]
    fn a_long_day_of_art_alone_is_held_for_a_reviewer() {
        let day = 86_400 * 100;
        let r = mouse_in_blender("game", day, 18);
        assert_eq!(card_facts(&r).art_secs, 15 * 3_600);
        let flags = review(&r).flags;
        let hold = flags
            .iter()
            .find(|f| f.contains("art app time"))
            .expect("held");
        assert!(crate::holds::releasable(hold), "{hold}");
        // The person's own total still has it.
        assert_eq!(recompute(&r).credited, 15 * 3_600);
    }

    #[test]
    fn art_hours_split_over_two_projects_are_added_up() {
        let day = 86_400 * 100;
        let one = mouse_in_blender("game", day, 3);
        let two = mouse_in_blender("other", day + 40_000, 3);
        let held = |v: &[String]| v.iter().any(|f| f.contains("art app time"));
        assert!(!held(&review(&one).flags) && !held(&review(&two).flags));
        assert!(!held(&nearby_holds(&one, &Nearby::default())));
        let nearby = Nearby {
            art: art_time(&two),
            ..Default::default()
        };
        assert!(held(&nearby_holds(&one, &nearby)));
        // Another day's art doesn't count against this one.
        let later = mouse_in_blender("other", day + 86_400, 3);
        let nearby = Nearby {
            art: art_time(&later),
            ..Default::default()
        };
        assert!(!held(&nearby_holds(&one, &nearby)));
    }

    #[test]
    fn reviewers_see_active_time_with_no_work_near_it() {
        let day = 86_400 * 100;
        let one = |events: Vec<Event>, commits| {
            let log = ledger(events);
            build(&log, "game", day, day + 86_399, commits)
        };
        let r = one(jiggled("game", day, 100), vec![]);
        let f = card_facts(&r);
        assert!(f.active_secs > 85 * 60, "{f:?}");
        assert_eq!(f.active_secs, f.active_unbacked_secs);
        let says = |v: &[String]| v.iter().any(|n| n.contains("keyboard or mouse was in use"));
        let review_of = review(&r);
        assert!(says(&review_of.notes) && !says(&review_of.flags));
        // The rhythm check is about actions, and these aren't.
        assert!(!f.rhythm_checked);
        // A commit in git backs up the time around it.
        let mut c = commit();
        c[0].time = day + 50 * 60;
        let r = one(jiggled("game", day, 100), c);
        let f = card_facts(&r);
        assert!(f.active_unbacked_secs < f.active_secs / 2, "{f:?}");
        assert!(doubted(&r, &[]).is_empty());

        // Two projects with no work at all in one day are too much together.
        let other = {
            let log = ledger(jiggled("other", day + 20_000, 100));
            build(&log, "other", day, day + 86_399, vec![])
        };
        let r = one(jiggled("game", day, 100), vec![]);
        let nearby = Nearby {
            active: doubted(&other, &[]),
            ..Default::default()
        };
        let holds = nearby_holds(&r, &nearby);
        assert!(says(&holds), "{holds:?}");
        assert!(holds.iter().all(|h| crate::holds::releasable(h)));
        // And so is one that waits out the break.
        let mut events = jiggled("game", day, 110);
        events.extend(jiggled("game", day + 30_000, 110));
        assert!(says(&review(&one(events, vec![])).flags));
    }

    /// The mouse in use for `mins`, and a test run every 25 minutes. An AI is used
    /// every `ai` minutes.
    fn tested(project: &str, from: i64, mins: i64, ai: Option<i64>) -> Vec<Event> {
        let mut events = Vec::new();
        for m in 0..mins {
            let ts = from + m * 60;
            if ai.is_some_and(|every| m % every == 0) {
                let ts = ts + m * m % 50;
                let mut ask = prompt(ts, project, false);
                if let EventKind::Prompt(p) = &mut ask.kind {
                    p.chars += (m * 13 % 90) as u32;
                }
                events.push(ask);
                events.push(ev(ts + 20 + m % 7, project, EventKind::AgentStop));
            }
            if m % 25 == 0 {
                let mut run = ev(ts + 5 + m * 7 % 50, project, EventKind::TestRun);
                run.diff = Some(crate::event::DiffStat {
                    secs: 5,
                    ..Default::default()
                });
                events.push(run);
            }
            let mut e = ev(ts + 59, project, EventKind::Active { secs: 60 });
            e.tool = crate::event::ACTIVITY_TOOL.into();
            events.push(e);
        }
        events
    }

    #[test]
    fn active_time_ember_would_not_have_seen_is_held() {
        let day = 86_400 * 100;
        let one = |project: &str, events: Vec<Event>| {
            build(&ledger(events), project, day, day + 86_399, vec![])
        };
        let holds = |r: &Receipt| {
            let flags = review(r).flags;
            assert!(flags.iter().all(|h| crate::holds::releasable(h)));
            flags.iter().any(|f| f.contains("no AI tool used"))
        };
        assert!(holds(&one("game", tested("game", day, 180, None))));
        // Test runs alone earn time under rule 2, and need an AI near them as well.
        let runs = |ai: Option<bool>| {
            let mut events: Vec<Event> = (0..150)
                .map(|i| {
                    let mut e = ev(day + i * 80 + i * i % 37, "game", EventKind::TestRun);
                    e.diff = Some(crate::event::DiffStat {
                        secs: 5,
                        ..Default::default()
                    });
                    e
                })
                .collect();
            if let Some(prompted) = ai {
                events.extend((0..7).map(|i| ev(day + i * 1_800, "game", EventKind::AgentTool)));
                if prompted {
                    events.extend((0..4).map(|i| prompt(day + i * 3_500, "game", false)));
                }
                events.sort_by_key(|e| e.ts);
            }
            one("game", events)
        };
        assert!(holds(&runs(None)) && !holds(&runs(Some(true))));
        // An agent nobody prompted is no sign that a person used one.
        assert!(holds(&runs(Some(false))));
        // Two projects in one day are added up.
        let (a, b) = (
            one("a", tested("a", day, 100, None)),
            one("b", tested("b", day + 20_000, 100, None)),
        );
        assert!(!holds(&a) && !holds(&b));
        let nearby = Nearby {
            active: doubted(&b, &[]),
            ..Default::default()
        };
        assert_eq!(nearby_holds(&a, &nearby).len(), 1);
    }

    /// `runs` agent runs of `mins` minutes, each from one prompt, with the person at the
    /// keyboard. `kind` is what the agent logs, every `every` minutes.
    fn long_runs(runs: i64, mins: i64, every: usize, kind: EventKind) -> Receipt {
        let day = 86_400 * 100;
        let mut events = Vec::new();
        for k in 0..runs {
            let from = day + k * (mins + 40) * 60;
            events.extend(tested("game", from, mins, None));
            events.push(prompt(from, "game", false));
            for m in (1..mins).step_by(every) {
                events.push(ev(from + m * 60 + m * m % 41, "game", kind.clone()));
            }
            let mut edit = ev(from + mins * 60, "game", EventKind::HumanEdit);
            edit.diff = Some(crate::event::DiffStat {
                added: 12 + k as u32,
                ..Default::default()
            });
            events.push(edit);
        }
        events.sort_by_key(|e| e.ts);
        build(&ledger(events), "game", day, day + 86_399, vec![])
    }

    #[test]
    fn a_long_agent_run_from_one_prompt_is_ai_use_to_its_end() {
        for (runs, mins) in [(1, 180), (2, 180), (3, 120), (1, 300)] {
            let r = long_runs(runs, mins, 2, EventKind::AgentTool);
            assert!(r.claimed_secs > (runs * mins - 5) * 60);
            assert_eq!(doubted(&r, &[]), [], "{runs} runs of {mins} min");
        }
        // Stops alone don't show a run that goes on.
        assert!(is_doubted(
            &long_runs(2, 180, 25, EventKind::AgentStop),
            &[]
        ));
    }

    #[test]
    fn a_run_ends_when_its_tools_go_quiet() {
        let at = |mins: i64, kind| ev(86_400 * 100 + mins * 60, "game", kind);
        let mut events = vec![
            at(0, EventKind::AgentTool), // before any prompt
            prompt(86_400 * 100 + 300, "game", false),
        ];
        events.extend((60..=90).step_by(10).map(|m| at(m, EventKind::AgentTool)));
        events.push(at(95, EventKind::AgentStop));
        events.push(at(101, EventKind::AgentTool)); // 11 minutes after the last tool
        let r = build(
            &ledger(events),
            "game",
            86_400 * 100,
            86_400 * 101 - 1,
            vec![],
        );
        let mins: Vec<i64> = ai_times(&r)
            .map(|(_, ts)| (ts - 86_400 * 100) / 60)
            .collect();
        assert_eq!(mins, [5, 60, 70, 80, 90, 95]);
    }

    #[test]
    fn a_project_with_no_prompts_is_not_named_as_one_that_vouches() {
        let day = 86_400 * 100;
        let mut log: Vec<Event> = ai_in_another_project()
            .into_iter()
            .map(|e| e.event)
            .collect();
        log.retain(|e| !matches!(e.kind, EventKind::Prompt(_)));
        let log = ledger(log);
        let r = build(&log, "game", day, day + 86_399, vec![]);
        assert!(is_doubted(&r, &[]));
        assert!(projects_that_vouch(&r, &log).is_empty());
    }

    /// Three hours by hand in `game`, with the AI used in `site` all the while.
    fn ai_in_another_project() -> Vec<Entry> {
        let day = 86_400 * 100;
        let mut events = tested("game", day, 180, None);
        for i in 0..9 {
            events.push(prompt(day + i * 1_200 + i * i, "site", false));
            events.push(ev(
                day + i * 1_200 + 200 + i * i,
                "site",
                EventKind::AgentStop,
            ));
        }
        // `tested` moves the project on with every test run.
        events.sort_by_key(|e| e.ts);
        ledger(events)
    }

    #[test]
    fn ai_use_in_another_project_lifts_the_hold_once_it_is_known() {
        let day = 86_400 * 100;
        let log = ai_in_another_project();
        let r = build(&log, "game", day, day + 86_399, vec![]);
        let held = |v: &Review| v.flags.iter().any(|f| f.contains("no AI tool used"));
        let alone = review(&r);
        assert!(held(&alone), "{alone:?}");
        let told = |v: &Review, what: &str| v.notes.iter().any(|n| n.contains(what));
        assert!(told(&alone, "actions in the person's other projects"));
        // The receipt never names the other project.
        assert!(!serde_json::to_string(&alone).unwrap().contains("site"));

        let site = build(&log, "site", day, day + 86_399, vec![]);
        let ai: Vec<i64> = ai_times(&site).map(|(_, ts)| ts).collect();
        assert_eq!(ai.len(), 18);
        let beside = review_beside(&r, &ai);
        assert!(!held(&beside), "{beside:?}");
        assert!(told(&beside, "another receipt from this account shows one"));
        assert_eq!(beside.recomputed_secs, alone.recomputed_secs);
        // AI use at another time says nothing about this.
        let later: Vec<i64> = ai.iter().map(|ts| ts + 40_000).collect();
        assert!(held(&review_beside(&r, &later)));
        // On the person's own computer Ember can say which project it was.
        assert_eq!(projects_that_vouch(&r, &log), ["site"]);
        assert!(projects_that_vouch(&site, &log).is_empty());
    }

    #[test]
    fn ai_elsewhere_does_not_excuse_a_receipt_with_no_hand_work() {
        let day = 86_400 * 100;
        let mut events = jiggled("game", day, 110);
        events.extend(jiggled("game", day + 30_000, 110));
        let r = build(&ledger(events), "game", day, day + 86_399, vec![]);
        let ai: Vec<i64> = (0..100).map(|i| day + i * 600).collect();
        assert!(is_doubted(&r, &[]) && is_doubted(&r, &ai));
    }

    /// `hours` of an edit every 3 minutes and a test after every second one.
    /// `lines` is what an edit changed.
    fn edits_and_tests(hours: i64, lines: impl Fn(i64) -> u32) -> Receipt {
        let day = 86_400 * 100;
        let mut events = Vec::new();
        for i in 0..hours * 20 {
            // Half an hour off every three hours.
            let ts = day + i * 180 + i / 60 * 1_800 + i * i * 7 % 60;
            let mut edit = ev(ts, "game", EventKind::HumanEdit);
            edit.diff = Some(crate::event::DiffStat {
                added: lines(i),
                files: 1,
                ..Default::default()
            });
            events.push(edit);
            if i % 2 == 1 {
                let mut run = ev(ts + 70 + i * 11 % 45, "game", EventKind::TestRun);
                run.diff = Some(crate::event::DiffStat {
                    secs: 5,
                    ..Default::default()
                });
                events.push(run);
            }
        }
        build(&ledger(events), "game", day, day + 86_399, vec![])
    }

    #[test]
    fn testing_your_own_edits_is_not_doubted() {
        // No AI all day.
        let r = edits_and_tests(9, |i| 1 + (i * 7 % 23) as u32);
        assert!(doubted(&r, &[]).is_empty());
        assert_eq!(review(&r).flags, Vec::<String>::new());
        // Edits of the same size each time explain nothing.
        assert!(!doubted(&edits_and_tests(9, |_| 4), &[]).is_empty());
        // One edit explains one run, not a loop of them.
        let mut events = vec![];
        let mut edit = ev(0, "game", EventKind::HumanEdit);
        edit.diff = Some(crate::event::DiffStat {
            added: 9,
            ..Default::default()
        });
        events.push(edit);
        events.extend((1..5).map(|i| ev(i * 100, "game", EventKind::TestRun)));
        assert_eq!(tests_after_edits(&events), [100].into());
        events[0].diff = Some(Default::default());
        assert!(tests_after_edits(&events).is_empty(), "it changed nothing");
    }

    /// Six hours of the mouse in use, and an edit every `every` seconds or a bit more.
    fn by_hand(every: i64, lines: impl Fn(i64) -> u32) -> Receipt {
        let day = 86_400 * 100;
        let mut events = jiggled("game", day, 360);
        events.retain(|e| matches!(e.kind, EventKind::Active { .. }));
        for i in 0..21_000 / every {
            let mut edit = ev(day + i * every + i * i % 23, "game", EventKind::HumanEdit);
            edit.diff = Some(crate::event::DiffStat {
                added: lines(i),
                ..Default::default()
            });
            events.push(edit);
        }
        events.sort_by_key(|e| e.ts);
        build(&ledger(events), "game", day, day + 86_399, vec![])
    }

    #[test]
    fn coding_by_hand_without_ai_is_held_only_when_edits_are_rare() {
        let held = |r: &Receipt| {
            review(r)
                .flags
                .iter()
                .any(|f| f.contains("no AI tool used"))
        };
        let varied = |i: i64| 1 + (i * 7 % 23) as u32;
        assert!(!held(&by_hand(200, varied)));
        // A mouse mover with an edit now and then, or the same edit each time.
        assert!(held(&by_hand(400, varied)));
        assert!(held(&by_hand(1_500, varied)));
        // The same edit each time is no hand work, so the time itself runs out.
        for r in [by_hand(200, |_| 4), by_hand(200, |_| 0)] {
            assert!(recompute(&r).credited <= ACTIVE_ONLY_SECS + 300);
            assert!(between_edits(&project_events(&r)).is_empty());
        }
    }

    #[test]
    fn a_day_of_coding_by_hand_and_testing_is_not_held() {
        let day = 86_400 * 100;
        // Three stretches of 3 hours, asking the AI something every 20 minutes or so.
        let events: Vec<Event> = (0..3)
            .flat_map(|i| tested("game", day + i * 14_400, 180, Some(18 + i)))
            .collect();
        let r = build(&ledger(events), "game", day, day + 86_399, vec![]);
        let review = review(&r);
        assert!(review.recomputed_secs > 8 * 3_600, "{review:?}");
        assert!(doubted(&r, &[]).is_empty());
        assert_eq!(review.flags, Vec::<String>::new());
        // A lot of it still rests on the keyboard and mouse alone, so the
        // reviewer is told, commits or not.
        let commits = (0..18)
            .map(|i| Commit {
                time: day + i * 2_400,
                ..commit().remove(0)
            })
            .collect();
        for r in [r.clone(), Receipt { commits, ..r }] {
            let review = super::review(&r);
            assert_eq!(review.flags, Vec::<String>::new());
            let told = |n: &String| n.contains("logged actions");
            assert!(review.notes.iter().any(told), "{:?}", review.notes);
        }
    }

    #[test]
    fn pi_and_hermes_prompts_are_noted_not_held() {
        let events: Vec<Event> = (0..10)
            .map(|i| {
                let mut e = prompt(i * 300, "game", false);
                e.tool = if i % 2 == 0 { "pi" } else { "hermes" }.into();
                e
            })
            .collect();
        assert_eq!(prompts_from_unmarked_tools(&events), 10);
        assert_eq!(prompts_from_unmarked_tools(&session_events()), 0);
    }

    fn session_events() -> Vec<Event> {
        vec![prompt(0, "game", false)]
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

    /// One ledger that alternates between two projects every minute for an hour.
    fn alternating() -> Vec<Entry> {
        let mut events = Vec::new();
        for i in 0..60 {
            let project = if i % 2 == 0 { "a" } else { "b" };
            let mut e = ev(i * 60, project, EventKind::HumanEdit);
            // A real change, so the "no diffstat" cap doesn't apply.
            e.diff = Some(crate::event::DiffStat {
                added: 2,
                removed: 1,
                bytes: 40,
                ..Default::default()
            });
            events.push(e);
        }
        ledger(events)
    }

    fn strip_hints(r: &mut Receipt) {
        for e in &mut r.entries {
            if let SegmentEntry::Full(full) = e {
                if full.event.project != r.project {
                    *e = SegmentEntry::redact_bare(full);
                }
            }
        }
        for e in &mut r.entries {
            if let SegmentEntry::Redacted { ts, human, .. } = e {
                *ts = None;
                *human = None;
            }
        }
    }

    #[test]
    fn alternating_projects_cannot_each_claim_the_whole_hour() {
        // RT-07: one hour of wall time, every other minute in each project.
        let log = alternating();
        let a = build(&log, "a", 0, 3_600, vec![]);
        let b = build(&log, "b", 0, 3_600, vec![]);
        assert_eq!(a.version, VERSION_WITHOUT_MOVES);
        let (secs_a, secs_b) = (recompute(&a).credited, recompute(&b).credited);
        assert!(
            secs_a + secs_b <= 3_600,
            "an hour of clock, not two: {secs_a} + {secs_b}"
        );
        assert!(
            secs_a > 1_500 && secs_b > 1_400,
            "each still earns its own time"
        );
        assert_eq!(a.claimed_secs, secs_a, "the honest claim matches");
        // Their credited stretches never overlap.
        let (ia, ib) = (credited_intervals(&a), credited_intervals(&b));
        assert_eq!(intervals::overlap(&ia, &ib), 0);
        assert_eq!(intervals::total(&ia), secs_a);
    }

    #[test]
    fn without_the_hints_the_same_log_double_counts_which_is_why_the_server_dedups() {
        let log = alternating();
        let mut a = build(&log, "a", 0, 3_600, vec![]);
        let mut b = build(&log, "b", 0, 3_600, vec![]);
        strip_hints(&mut a);
        strip_hints(&mut b);
        // A version 2 receipt looks like this: it still verifies...
        assert!(review(&a).chain_ok);
        let (secs_a, secs_b) = (recompute(&a).credited, recompute(&b).credited);
        assert!(secs_a + secs_b > 3_600 + 1_000, "{secs_a} + {secs_b}");
        // ...but the real time they cover overlaps, and that is what the
        // server counts once.
        let (ia, ib) = (credited_intervals(&a), credited_intervals(&b));
        let overlap = intervals::overlap(&ia, &ib);
        assert!(overlap > 3_000, "{overlap}");
        let union = intervals::total(&intervals::merge([ia, ib].concat()));
        assert!(union <= 3_600, "{union}");
    }

    #[test]
    fn redacted_entries_carry_only_a_time_and_a_flag() {
        let log = alternating();
        let r = build(&log, "a", 0, 3_600, vec![]);
        let json = serde_json::to_value(&r).unwrap();
        let hidden = json["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e.get("event").is_none())
            .unwrap();
        let mut keys: Vec<&str> = hidden
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(keys, ["hash", "human", "prev", "seq", "ts"]);
        assert_eq!(hidden["human"], true);
        // A version 2 entry (links only) still reads.
        let old: SegmentEntry =
            serde_json::from_str(r#"{"seq":1,"prev":"aa","hash":"bb"}"#).unwrap();
        assert_eq!(old.human_time(), None);
        assert_eq!(old.seq(), 1);
    }

    fn salted(ts: i64, text: &str) -> Event {
        ev(
            ts,
            "game",
            EventKind::Prompt(PromptStats::from_text_salted(text, b"salt")),
        )
    }

    #[test]
    fn the_same_prompt_over_and_over_is_flagged() {
        // RT-04: events hold counts only, so repeats were invisible.
        let mut events = Vec::new();
        for i in 0..12 {
            events.push(salted(
                i * 100,
                "Refactor the whole renderer so that every draw call goes through the new batching queue",
            ));
            events.push(ev(i * 100 + 50, "game", EventKind::AgentStop));
        }
        let r = build(&ledger(events), "game", 0, 2_000, vec![]);
        let rev = review(&r);
        assert!(
            rev.flags.iter().any(|f| f.contains("near-duplicates")),
            "{:?}",
            rev.flags
        );
    }

    #[test]
    fn different_prompts_and_prompts_without_a_hash_are_not_flagged() {
        let texts = [
            "add a jump animation to the player sprite using the existing sprite sheet",
            "the database migration fails on the second run because the column already exists",
            "write a short readme section that explains how to run the tests locally",
            "profile the level loader, it spends most of its time parsing the tile json",
            "replace the hand written vector math with the glam crate throughout the physics code",
            "why does the camera jitter when the player stands on a moving platform",
            "turn the score counter into a component and show it in the top right corner",
        ];
        let mut events = Vec::new();
        for (i, t) in texts.iter().enumerate() {
            events.push(salted(i as i64 * 100, t));
            events.push(ev(i as i64 * 100 + 50, "game", EventKind::AgentStop));
        }
        let rev = review(&build(&ledger(events), "game", 0, 2_000, vec![]));
        assert!(
            !rev.flags.iter().any(|f| f.contains("near-duplicates")),
            "{:?}",
            rev.flags
        );

        // Old events have no SimHash: nothing to compare, nothing flagged.
        let mut events = Vec::new();
        for i in 0..12 {
            events.push(prompt(i * 100, "game", false));
            events.push(ev(i * 100 + 50, "game", EventKind::AgentStop));
        }
        let rev = review(&build(&ledger(events), "game", 0, 2_000, vec![]));
        assert!(!rev.flags.iter().any(|f| f.contains("near-duplicates")));
    }

    #[test]
    fn near_duplicates_are_found_without_comparing_everything() {
        let base = "add a jump animation to the player sprite using the existing sprite sheet, \
                    keep the frame rate at twelve, make the landing feel heavy, and update the \
                    tests for the player controller so they cover the new animation states";
        let mut events: Vec<Event> = (0..4)
            .map(|i| {
                salted(
                    i,
                    &base.replace("twelve", if i % 2 == 0 { "ten" } else { "twelve" }),
                )
            })
            .collect();
        events.push(salted(
            9,
            "something else entirely about the audio mixer and its buffers",
        ));
        assert_eq!(near_duplicate_prompts(&events), (4, 5));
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
    fn continue_spam_is_held_for_its_rhythm_and_noted_for_the_rest() {
        let mut events = Vec::new();
        for i in 0..40 {
            events.push(prompt(i * 100, "game", i % 2 == 0));
            events.push(ev(i * 100 + 10, "game", EventKind::AgentStop));
        }
        let r = build(&ledger(events), "game", 0, 10_000, vec![]);
        let rev = review(&r);
        assert!(
            rev.notes.iter().any(|f| f.contains("generic")),
            "{:?}",
            rev.notes
        );
        assert!(
            rev.notes.iter().any(|f| f.contains("No hand edits")),
            "{:?}",
            rev.notes
        );
        assert!(
            rev.flags.iter().any(|f| f.contains("scripted")),
            "{:?}",
            rev.flags
        );
        assert!(!rev.flags.iter().any(|f| f.contains("generic")));
        assert!(!rev.flags.iter().any(|f| f.contains("No hand edits")));
    }

    /// A person who works only through an AI tool in a terminal: many prompts,
    /// no hand edits, one commit, uneven gaps and prompt lengths.
    fn terminal_only() -> Receipt {
        let mut events = Vec::new();
        let mut t = 0;
        for i in 0..24i64 {
            let gap = 140 + (i * 37) % 90;
            events.push(ev(
                t,
                "game",
                EventKind::Prompt(PromptStats {
                    chars: 20 + ((i * 53) % 170) as u32,
                    words: 4 + ((i * 7) % 30) as u32,
                    generic: false,
                    sim: None,
                    bag: None,
                    headless: false,
                }),
            ));
            events.push(ev(t + gap / 2, "game", EventKind::AgentStop));
            t += gap;
        }
        events.push(ev(t, "game", EventKind::Commit));
        let commits = vec![Commit {
            hash: "abc".into(),
            time: t,
            subject: "Add jump".into(),
            stat: None,
        }];
        build(&ledger(events), "game", 0, t + 1, commits)
    }

    #[test]
    fn a_terminal_only_session_is_noted_not_held() {
        let rev = review(&terminal_only());
        assert!(rev.flags.is_empty(), "{:?}", rev.flags);
        assert!(
            rev.notes.iter().any(|n| n == "No hand edits logged."),
            "{:?}",
            rev.notes
        );
        assert!(rev.recomputed_secs > 0);
    }

    #[test]
    fn the_four_ways_of_working_are_notes_not_holds() {
        // Generic prompts, an hour with no commits and the AI running alone.
        let mut events = Vec::new();
        let mut t = 0;
        for i in 0..30i64 {
            let gap = 170 + (i * 41) % 80;
            events.push(ev(
                t,
                "game",
                EventKind::Prompt(PromptStats {
                    chars: 10 + ((i * 29) % 140) as u32,
                    words: 2 + ((i * 5) % 20) as u32,
                    generic: i % 2 == 0,
                    sim: None,
                    bag: None,
                    headless: false,
                }),
            ));
            events.push(ev(t + 5, "game", EventKind::AgentStop));
            t += gap;
        }
        let r = build(&ledger(events), "game", 0, t + 1, vec![]);
        let rev = review(&r);
        for want in ["generic", "No hand edits logged."] {
            assert!(
                rev.notes.iter().any(|n| n.contains(want)),
                "{want}: {rev:?}"
            );
            assert!(
                !rev.flags.iter().any(|n| n.contains(want)),
                "{want}: {rev:?}"
            );
        }
        // Over an hour of hand edits with no commits.
        let mut events = Vec::new();
        let mut t = 0;
        for i in 0..80i64 {
            let mut e = ev(t, "game", EventKind::HumanEdit);
            e.diff = Some(crate::event::DiffStat {
                added: 3 + (i % 7) as u32,
                removed: (i % 3) as u32,
                bytes: 40 + (i * 13 % 200) as u64,
                ..Default::default()
            });
            events.push(e);
            t += 30 + (i * 47) % 85;
        }
        let r = build(&ledger(events), "game", 0, t + 1, vec![]);
        let rev = review(&r);
        assert!(rev.recomputed_secs >= 3_600, "{rev:?}");
        assert!(
            rev.notes.iter().any(|n| n.contains("no commits")),
            "{rev:?}"
        );
        assert!(!rev.flags.iter().any(|n| n.contains("no commits")));
        // The AI running alone for long stretches.
        let mut events = Vec::new();
        for i in 0..4i64 {
            events.push(prompt(i * 3_000, "game", false));
            events.push(ev(i * 3_000 + 30, "game", EventKind::HumanEdit));
            events.push(ev(i * 3_000 + 2_900, "game", EventKind::AgentStop));
        }
        let r = build(&ledger(events), "game", 0, 12_000, commit());
        let rev = review(&r);
        assert!(rev.notes.iter().any(|n| n.contains("ran alone")), "{rev:?}");
        assert!(!rev.flags.iter().any(|n| n.contains("ran alone")));
    }

    #[test]
    fn card_facts_count_the_same_events_as_the_review() {
        let r = build(&session(), "game", 0, 600, commit());
        let f = card_facts(&r);
        assert_eq!(f.prompts, 2);
        assert_eq!(f.hand_edits, 1, "the other project's edit is not counted");
        assert_eq!(f.commit_events, 1);
        assert_eq!(f.human_events, 4);
        assert_eq!(f.days, 1);
        assert!(!f.rhythm_checked && !f.rhythm_found);
        assert_eq!(f.commit_sizes, None);
        assert_eq!(f.commit_check, None);
        // A long terminal-only session is checked for rhythm.
        let f = card_facts(&terminal_only());
        assert!(f.rhythm_checked && !f.rhythm_found);
        // Commit sizes, and the check that uses them.
        let mut commits = commit();
        commits[0].stat = Some(CommitStat {
            added: 5,
            removed: 1,
            files: 2,
        });
        let f = card_facts(&build(&session(), "game", 0, 600, commits));
        assert_eq!(
            f.commit_sizes,
            Some(CommitSizes {
                commits: 1,
                added: 5,
                removed: 1,
                files: 2
            })
        );
        assert_eq!(f.commit_check, Some(CommitCheck::NoHold));
        let mut t = ev(10, "game", EventKind::TestRun);
        t.diff = Some(crate::event::DiffStat {
            secs: 4,
            ..Default::default()
        });
        let events = vec![t, ev(20, "game", EventKind::TestRun)];
        let f = card_facts(&build(&ledger(events), "game", 0, 30, vec![]));
        assert_eq!((f.test_runs, f.test_runs_with_evidence), (2, 1));
    }

    #[test]
    fn no_hold_promises_a_reviewer_will_clear_it() {
        let src = include_str!("receipt.rs");
        let banned = ["reviewer clears", "person has looked"];
        for b in banned {
            // Only this test's own list may hold the words.
            assert_eq!(src.matches(b).count(), 1, "{b}");
        }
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
    fn clocks_running_backwards_are_held_except_for_imported_tools() {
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

        // A late import from a tool read after the fact may be out of order.
        for tool in [
            "codex",
            "pi",
            "hermes",
            "freebuff",
            "cline",
            "roo-code",
            "kilo-code",
            "claude-code@ssh",
        ] {
            let mut events = events.clone();
            events.last_mut().unwrap().tool = tool.into();
            let r = build(&ledger(events), "game", 0, 9_999, vec![]);
            assert!(
                review(&r).flags.is_empty(),
                "{tool}: {:?}",
                review(&r).flags
            );
        }
        // Every imported tool is a known one.
        for tool in crate::event::IMPORTED_TOOLS {
            assert!(crate::event::is_known_tool(tool), "{tool}");
        }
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
        assert_eq!(r.version, VERSION_WITHOUT_MOVES);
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

    const DAY: i64 = 1_700_006_400; // a UTC midnight

    fn notes_for(events: Vec<Event>) -> Vec<String> {
        let last = events.last().map_or(0, |e| e.ts);
        let r = build(&ledger(events), "game", DAY, last + 1, vec![]);
        review(&r).notes
    }

    /// The holds from `hold_flags`.
    fn holds_for(events: Vec<Event>) -> Vec<String> {
        let last = events.last().map_or(0, |e| e.ts);
        let r = build(&ledger(events), "game", DAY, last + 1, vec![]);
        hold_flags(&r, &[])
    }

    #[test]
    fn edits_that_changed_nothing_are_not_a_repeated_diffstat() {
        let mut events = Vec::new();
        for i in 0..20 {
            let mut e = ev(DAY + i * 97, "game", EventKind::HumanEdit);
            e.diff = Some(crate::event::DiffStat {
                added: 0,
                removed: 0,
                bytes: 0,
                ..Default::default()
            });
            events.push(e);
        }
        assert_eq!(repeated_diffstat(&events), None);
    }

    #[test]
    fn an_edit_every_119_seconds_looks_scripted() {
        let events = (0..60)
            .map(|i| ev(DAY + 100 + i * 119, "game", EventKind::HumanEdit))
            .collect();
        let notes = holds_for(events);
        assert!(
            notes.iter().any(|n| n.starts_with("Activity is unusually regular (60 events about 119 s apart): this looks scripted. Held out of verified time")),
            "{notes:?}"
        );
    }

    #[test]
    fn a_prompt_every_4m50_looks_scripted() {
        let mut events = Vec::new();
        for i in 0..40 {
            events.push(prompt(DAY + i * 290, "game", false));
            events.push(ev(DAY + i * 290 + 10, "game", EventKind::AgentStop));
        }
        let notes = holds_for(events);
        assert!(
            notes
                .iter()
                .any(|n| n.contains("40 events about 290 s apart")),
            "{notes:?}"
        );
    }

    #[test]
    fn mostly_even_gaps_with_a_few_odd_ones_are_still_noticed() {
        // 90% of gaps within 2 s of 100, but a wide spread overall.
        let mut ts = DAY;
        let mut events = Vec::new();
        for i in 0..30 {
            events.push(ev(ts, "game", EventKind::HumanEdit));
            ts += if i % 10 == 9 { 900 } else { 99 + (i % 3) };
        }
        let notes = holds_for(events);
        assert!(
            notes.iter().any(|n| n.contains("about 100 s apart")),
            "{notes:?}"
        );
    }

    #[test]
    fn a_human_session_is_not_called_regular() {
        // Irregular gaps, bursts of quick edits, thinking pauses and a break.
        let gaps = [
            4, 7, 35, 12, 90, 3, 5, 61, 118, 9, 22, 47, 6, 3, 75, 110, 15, 8, 29, 52, 5, 4, 96, 31,
            18, 7, 64, 11, 105, 26, 13, 58, 6, 44, 20, 87, 9, 33, 70, 16,
        ];
        let mut ts = DAY + 3_600;
        let mut events = Vec::new();
        for (i, g) in gaps.iter().enumerate() {
            let kind = match i % 5 {
                0 => EventKind::TestRun,
                _ => EventKind::HumanEdit,
            };
            events.push(ev(ts, "game", kind));
            ts += g;
        }
        let notes = notes_for(events.clone());
        assert!(notes.is_empty(), "{notes:?}");
        let holds = holds_for(events);
        assert!(holds.is_empty(), "{holds:?}");
        // The honest sample session from the other tests is fine too.
        let r = build(&session(), "game", 0, 600, commit());
        assert!(review(&r).notes.is_empty());
        assert!(hold_flags(&r, &[]).is_empty());
    }

    #[test]
    fn a_day_with_over_16_hours_of_credit_is_noted() {
        // Irregular but constant work: an edit every 60-119 s for 17 hours.
        let mut events = Vec::new();
        let mut ts = DAY;
        let mut i: i64 = 0;
        while ts < DAY + 17 * 3_600 {
            // Measured edits: a long run of unmeasured ones is capped.
            let mut edit = ev(ts, "game", EventKind::HumanEdit);
            edit.diff = stat(3);
            events.push(edit);
            ts += 60 + (i * 37) % 60;
            i += 1;
        }
        let notes = holds_for(events);
        assert!(
            notes.iter().any(
                |n| n.contains("claims 16 hours of credit in one day (over 16)")
                    || n.contains("claims 17 hours of credit in one day (over 16)")
            ),
            "{notes:?}"
        );
        assert!(
            !notes.iter().any(|n| n.contains("unusually regular")),
            "{notes:?}"
        );
    }

    #[test]
    fn a_loop_of_two_prompts_and_an_edit_looks_scripted() {
        // Gaps of 100, 100, 130 s: no single gap dominates, but the loop
        // comes round every 330 s.
        let mut events = Vec::new();
        for i in 0..30 {
            let t = DAY + i * 330;
            events.push(prompt(t, "game", false));
            events.push(ev(t + 1, "game", EventKind::AgentStop));
            events.push(ev(t + 100, "game", EventKind::HumanEdit));
            events.push(prompt(t + 200, "game", false));
            events.push(ev(t + 201, "game", EventKind::AgentStop));
        }
        let holds = holds_for(events);
        assert!(
            holds
                .iter()
                .any(|n| n.contains("same pattern of 3 events every 330 s")),
            "{holds:?}"
        );
    }

    #[test]
    fn six_hours_without_a_real_break_is_held() {
        // Irregular edits (60-119 s apart) for 7 hours, never a 20 min break.
        let mut events = Vec::new();
        let mut ts = DAY;
        let mut i: i64 = 0;
        while ts < DAY + 7 * 3_600 {
            let mut edit = ev(ts, "game", EventKind::HumanEdit);
            edit.diff = stat(3);
            events.push(edit);
            ts += 60 + (i * 37) % 60;
            i += 1;
        }
        let holds = holds_for(events);
        assert!(
            holds.iter().any(|n| n.contains("no break of 20 minutes")),
            "{holds:?}"
        );
    }

    #[test]
    fn a_long_day_with_breaks_is_not_held() {
        // Three 3 h blocks of irregular edits with an hour off between them.
        let mut events = Vec::new();
        let mut i: i64 = 0;
        for block in 0..3 {
            let start = DAY + block * 4 * 3_600;
            let mut ts = start;
            while ts < start + 3 * 3_600 {
                let mut edit = ev(ts, "game", EventKind::HumanEdit);
                edit.diff = stat(3);
                events.push(edit);
                ts += 60 + (i * 37) % 60;
                i += 1;
            }
        }
        let holds = holds_for(events);
        assert!(holds.is_empty(), "{holds:?}");
    }

    #[test]
    fn longest_unbroken_joins_short_pauses_only() {
        assert_eq!(longest_unbroken(&[]), None);
        // 10 min pause joins; 20 min pause splits.
        let iv = [(0, 3_600), (4_200, 7_200), (8_400, 9_000)];
        assert_eq!(longest_unbroken(&iv), Some(7_200));
    }

    // ---- changed lines ----------------------------------------------------------

    fn stat(added: u32) -> Option<crate::event::DiffStat> {
        Some(crate::event::DiffStat {
            added,
            removed: 0,
            bytes: 10,
            ..Default::default()
        })
    }

    /// Two hours of test runs (one every 100 s), plus one measured edit that
    /// changed `lines` lines, or none when `lines` is `None`.
    fn two_hours(lines: Option<u32>) -> Vec<Event> {
        let mut events: Vec<Event> = (0..72)
            .map(|i| ev(DAY + 100 + i * 100, "game", EventKind::TestRun))
            .collect();
        if let Some(n) = lines {
            let mut edit = ev(DAY + 50, "game", EventKind::HumanEdit);
            edit.diff = stat(n);
            events.insert(0, edit);
        }
        events
    }

    #[test]
    fn hours_of_credit_for_a_handful_of_lines_is_noted_not_flagged() {
        let events = two_hours(Some(1));
        let last = events.last().unwrap().ts;
        let r = build(&ledger(events), "game", DAY, last + 1, vec![]);
        let result = review(&r);
        let note = result
            .notes
            .iter()
            .find(|n| n.contains("changed lines"))
            .unwrap_or_else(|| panic!("{:?}", result.notes));
        assert!(note.contains("for 1 changed lines"), "{note}");
        assert!(note.contains("over 10 min a line"), "{note}");
        assert!(
            !result.flags.iter().any(|f| f.contains("changed lines")),
            "a note, never a flag"
        );
    }

    #[test]
    fn a_plausible_amount_of_code_gets_no_line_note() {
        // 20 lines for about 2 hours is 6 min a line.
        let notes = notes_for(two_hours(Some(20)));
        assert!(
            !notes.iter().any(|n| n.contains("changed lines")),
            "{notes:?}"
        );
    }

    #[test]
    fn no_line_note_without_a_diffstat_or_under_an_hour() {
        let notes = notes_for(two_hours(None));
        assert!(
            !notes.iter().any(|n| n.contains("changed lines")),
            "{notes:?}"
        );
        let short: Vec<Event> = two_hours(Some(1)).into_iter().take(20).collect();
        assert!(short.len() == 20);
        let notes = notes_for(short);
        assert!(
            !notes.iter().any(|n| n.contains("changed lines")),
            "{notes:?}"
        );
    }

    #[test]
    fn the_receipt_cron_attack_is_now_nearly_worthless() {
        // 8 hours of edits every 119 s, none changing anything.
        let events: Vec<Event> = (0..(8 * 3600 / 119))
            .map(|i| {
                let mut e = ev(DAY + 100 + i * 119, "game", EventKind::HumanEdit);
                e.diff = Some(crate::event::DiffStat::default());
                e
            })
            .collect();
        let last = events.last().unwrap().ts;
        let r = build(&ledger(events), "game", DAY, last + 1, vec![]);
        assert_eq!(recompute(&r).credited, 0);
    }

    #[test]
    fn extension_ticks_are_not_a_script_rhythm() {
        let tick = |ts, tool: &str| {
            let mut e = ev(ts, "game", EventKind::TestRun);
            e.tool = tool.into();
            e
        };
        // 20 minutes of one chat: a tick every 30 s.
        for tool in ["claude-web", "chatgpt-web", "browser"] {
            let visit: Vec<Event> = (0..40).map(|i| tick(1000 + i * 30, tool)).collect();
            assert_eq!(regular_rhythm(&rhythm_times(&visit)), None, "{tool}");
        }
        // A script that uses the tick's name on a slower timer is still seen,
        let slow: Vec<Event> = (0..40)
            .map(|i| tick(1000 + i * 100, "claude-web"))
            .collect();
        assert!(regular_rhythm(&rhythm_times(&slow)).is_some());
        // and so is any other tool at 30 s.
        let other: Vec<Event> = (0..40).map(|i| tick(1000 + i * 30, "cli")).collect();
        assert!(regular_rhythm(&rhythm_times(&other)).is_some());
    }

    fn visit(from: i64, secs: i64, tool: &str) -> Vec<Event> {
        (0..=secs / 30)
            .map(|i| {
                let mut e = ev(from + i * 30, "game", EventKind::TestRun);
                e.tool = tool.into();
                e
            })
            .collect()
    }

    fn reviewed(events: Vec<Event>) -> Review {
        let to = events.last().unwrap().ts + 1;
        review(&build(&ledger(events), "game", 0, to, vec![]))
    }

    #[test]
    fn a_tick_run_over_an_hour_is_held() {
        let held = |r: &Review| {
            r.flags
                .iter()
                .any(|f| f.contains("rhythm") || f.contains("even"))
        };
        for mins in [20, 50] {
            let r = reviewed(visit(1000, mins * 60, "claude-web"));
            assert!(r.flags.is_empty(), "{mins}: {:?}", r.flags);
        }
        for hours in [2, 5] {
            let r = reviewed(visit(1000, hours * 3600, "claude-web"));
            assert!(held(&r), "{hours}: {:?}", r.flags);
        }
        // Changing the tick's name part way doesn't start a new run.
        let mut mixed = visit(1000, 2400, "claude-web");
        mixed.extend(visit(1000 + 2430, 2400, "chatgpt-web"));
        assert!(held(&reviewed(mixed)));
    }

    #[test]
    fn mostly_tick_credit_gets_a_note() {
        let noted = |r: &Review| r.notes.iter().any(|n| n.contains("browser ticks"));
        // Runs with breaks between them are not held, but are pointed out.
        let mut runs = visit(1000, 2400, "claude-web");
        runs.extend(visit(5000, 2400, "browser"));
        let r = reviewed(runs);
        assert!(noted(&r), "{:?}", r.notes);
        assert!(r.flags.is_empty(), "{:?}", r.flags);
        // Under half an hour of ticks: nothing to say.
        assert!(!noted(&reviewed(visit(1000, 1500, "claude-web"))));
        // Under half of the credit: nothing to say.
        let mut mostly_work = visit(1000, 2400, "claude-web");
        mostly_work.extend(visit(5000, 3000, "cli"));
        assert!(!noted(&reviewed(mostly_work)));
    }

    /// Ticks read from a server over SSH are ticks like any other.
    #[test]
    fn ticks_from_a_server_get_the_same_checks() {
        for tool in ["claude-web@ssh", "chatgpt-web@ssh", "browser@ssh"] {
            // Two visits of 40 minutes: noted, and not a script's rhythm.
            let mut runs = visit(1000, 2400, tool);
            runs.extend(visit(5000, 2400, tool));
            let r = reviewed(runs);
            assert!(
                r.notes.iter().any(|n| n.contains("browser ticks")),
                "{tool}: {:?}",
                r.notes
            );
            assert!(r.flags.is_empty(), "{tool}: {:?}", r.flags);
        }
        let chat = visit(1000, 60, "claude-web@ssh");
        let f = card_facts(&build(&ledger(chat), "game", 0, 9_999, vec![]));
        assert_eq!((f.test_runs, f.human_events), (0, 3));
    }

    #[test]
    fn chat_ticks_are_not_counted_as_test_runs() {
        let mut chat = ev(10, "game", EventKind::TestRun);
        chat.tool = "claude-web".into();
        let events = vec![chat, ev(40, "game", EventKind::TestRun)];
        let f = card_facts(&build(&ledger(events), "game", 0, 60, vec![]));
        assert_eq!((f.test_runs, f.human_events), (1, 2));
    }
}

#[cfg(test)]
mod review_core_repro {
    use super::*;
    use crate::credit::credit;
    use crate::event::DiffStat;

    fn led(events: Vec<Event>) -> Vec<Entry> {
        let mut out: Vec<Entry> = Vec::new();
        for e in events {
            let next = Entry::next(out.last(), e);
            out.push(next);
        }
        out
    }
    fn edit(ts: i64, project: &str, added: u32) -> Event {
        Event {
            session: None,
            ts,
            project: project.into(),
            tool: "vscode".into(),
            kind: EventKind::HumanEdit,
            diff: Some(DiffStat {
                added,
                removed: 0,
                bytes: u64::from(added) * 40,
                ..Default::default()
            }),
        }
    }

    /// Rule 9: an edit that changed nothing is "not a sign of presence" and is
    /// "ignored completely". A receipt for project `a` should credit what the
    /// whole log credits `a`.
    #[test]
    fn zero_line_edit_in_other_project_is_not_presence_in_a_receipt() {
        let events = vec![
            edit(1_800_000_000, "a", 3),
            edit(1_800_000_060, "b", 0), // saved an unchanged file in b
            edit(1_800_000_100, "a", 3),
        ];
        let full = credit(&events, Rules::default())["a"].credited;
        let r = build(&led(events), "a", 1_800_000_000, 1_800_000_200, vec![]);
        let receipt = recompute(&r).credited;
        assert_eq!(full, 100);
        assert_eq!(
            receipt, full,
            "receipt credits {receipt}, full log credits {full}"
        );
    }

    /// Same second in two projects: the full log keeps ledger order, the
    /// receipt puts the stand-ins after the project's own events.
    #[test]
    fn same_second_in_two_projects_receipt_matches_full_log() {
        let events = vec![
            edit(1_800_000_000, "a", 3),
            edit(1_800_000_030, "b", 3),
            edit(1_800_000_060, "b", 3),
            edit(1_800_000_060, "a", 3),
        ];
        let full = credit(&events, Rules::default());
        let ra = build(
            &led(events.clone()),
            "a",
            1_800_000_000,
            1_800_000_100,
            vec![],
        );
        let rb = build(&led(events), "b", 1_800_000_000, 1_800_000_100, vec![]);
        let (ca, cb) = (recompute(&ra).credited, recompute(&rb).credited);
        let full_a = full.get("a").map_or(0, |t| t.credited);
        let full_b = full.get("b").map_or(0, |t| t.credited);
        assert_eq!((ca, cb), (full_a, full_b));
    }
}
