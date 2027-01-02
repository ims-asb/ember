//! Receipt analyzer: the reviewer-side defense.
//!
//! The credit rules decide how much time a receipt *earns*. This module asks a
//! different question: does the activity behind it look like a person? It scores
//! every clock hour of a receipt from 0 (nothing odd) to 100 (almost certainly
//! faked) and says why, in plain words.
//!
//! It never changes credit. Scores are hints for a human reviewer, like the
//! flags in `receipt::review`. It only reads what a receipt already shows, so it
//! cannot leak other projects: redacted entries are counted, never read.
//!
//! What it looks for:
//! - **Bot-like timing**: gaps between actions that are nearly all the same.
//! - **Bursts**: more actions in a few seconds than a hand can make.
//! - **Impossible days**: more than 16 h credited, or activity in nearly every
//!   quarter-hour of a day.
//! - **Copies and replays**: entries or whole hours that also appear in another
//!   submission, or the same hour pasted twice with a shifted clock.
//! - **Git mismatch**: commit events with no real commit, real commits with no
//!   activity around them, commits batched in a minute, hours of work with no commit.
//! - **Clock tricks**: entries stamped far in the past or the future.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::credit::{credit, Rules};
use crate::day::utc_date;
use crate::event::{Event, EventKind};
use crate::receipt::Receipt;

const HOUR: i64 = 3_600;
const DAY_MAX_SECS: i64 = 16 * HOUR;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Note,
    Warn,
    High,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    /// Stable machine name, for example `regular_timing`. Safe to match on.
    pub code: String,
    pub severity: Severity,
    /// How much this adds to the 0 to 100 score.
    pub points: u32,
    /// Plain-language sentence for a reviewer.
    pub message: String,
}

fn finding(code: &str, severity: Severity, points: u32, message: String) -> Finding {
    Finding {
        code: code.into(),
        severity,
        points,
        message,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HourScore {
    /// Start of the UTC clock hour, unix seconds.
    pub hour_start: i64,
    /// Human events in this hour.
    pub human_events: u32,
    /// Time the credit rules give this hour on its own (an estimate).
    pub credited_secs: i64,
    /// 0 to 100.
    pub score: u32,
    pub findings: Vec<Finding>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Nothing stood out.
    Clean,
    /// A reviewer should read the flags before accepting.
    LookCloser,
    /// Hold the hours until a person has checked.
    Suspicious,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Analysis {
    /// 0 to 100 for the whole receipt.
    pub score: u32,
    pub verdict: Verdict,
    pub hours: Vec<HourScore>,
    /// Problems that belong to the whole receipt or a whole day, not one hour.
    pub receipt_findings: Vec<Finding>,
    /// Entries shown as hidden hash links (other projects). Counted, never read.
    pub hidden_entries: usize,
}

/// A receipt submitted earlier, reduced to what is needed to spot copies.
/// Holds hashes only: no project names, no events.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Prior {
    pub id: String,
    /// True when the same account submitted it.
    pub same_user: bool,
    pub entry_hashes: BTreeSet<String>,
    pub hour_patterns: BTreeSet<String>,
    /// When the person was active in that submission's project: merged
    /// `(start, end)` stretches. Times only, no content.
    #[serde(default)]
    pub spans: Vec<(i64, i64)>,
}

/// Merge events into stretches of activity (gaps over 5 minutes split them).
fn spans_of(events: &[Event]) -> Vec<(i64, i64)> {
    let mut ts: Vec<i64> = events
        .iter()
        .filter(|e| e.kind.is_human())
        .map(|e| e.ts)
        .collect();
    ts.sort_unstable();
    let mut out: Vec<(i64, i64)> = Vec::new();
    for t in ts {
        match out.last_mut() {
            Some(last) if t - last.1 <= 300 => last.1 = t,
            _ => out.push((t, t)),
        }
    }
    out
}

fn overlap_secs(a: &[(i64, i64)], b: &[(i64, i64)]) -> i64 {
    let mut total = 0;
    for (s1, e1) in a {
        for (s2, e2) in b {
            total += (e1.min(e2) - s1.max(s2)).max(0);
        }
    }
    total
}

impl Prior {
    pub fn from_receipt(id: &str, same_user: bool, r: &Receipt) -> Prior {
        Prior {
            id: id.into(),
            same_user,
            entry_hashes: r.entries.iter().map(|e| e.hash().to_string()).collect(),
            hour_patterns: hour_patterns(&crate::receipt::own_events(r))
                .into_iter()
                .map(|(_, p)| p)
                .collect(),
            spans: spans_of(&crate::receipt::own_events(r)),
        }
    }
}

/// What the analyzer knows beyond the receipt itself.
#[derive(Debug, Clone, Default)]
pub struct Context {
    /// The server's clock, unix seconds. Events later than this are impossible.
    pub now: Option<i64>,
    /// Earlier submissions to compare against.
    pub prior: Vec<Prior>,
}

fn hour_of(ts: i64) -> i64 {
    ts.div_euclid(HOUR) * HOUR
}

/// A fingerprint of how an hour *moved*: the kind of each event and its offset
/// from the hour's first human event. Two hours with the same fingerprint have
/// the same rhythm to the second, which real work never does.
fn hour_patterns(events: &[Event]) -> Vec<(i64, String)> {
    let mut by_hour: BTreeMap<i64, Vec<&Event>> = BTreeMap::new();
    for e in events {
        by_hour.entry(hour_of(e.ts)).or_default().push(e);
    }
    let mut out = Vec::new();
    for (hour, mut evs) in by_hour {
        evs.sort_by_key(|e| e.ts);
        let Some(first) = evs.iter().find(|e| e.kind.is_human()).map(|e| e.ts) else {
            continue;
        };
        if evs.len() < 10 {
            continue;
        }
        let mut h = Sha256::new();
        for e in evs {
            h.update((e.ts - first).to_le_bytes());
            h.update(kind_label(&e.kind).as_bytes());
            if let EventKind::Prompt(p) = &e.kind {
                h.update(p.chars.to_le_bytes());
            }
        }
        out.push((hour, format!("{:x}", h.finalize())));
    }
    out
}

fn kind_label(k: &EventKind) -> &'static str {
    match k {
        EventKind::Prompt(_) => "prompt",
        EventKind::AgentStop => "agent_stop",
        EventKind::AgentTool => "agent_tool",
        EventKind::HumanEdit => "human_edit",
        EventKind::TestRun => "test_run",
        EventKind::Commit => "commit",
        EventKind::Active { .. } => "active",
        EventKind::MovedOut { .. } | EventKind::MovedIn { .. } | EventKind::MoveUndone { .. } => {
            "move"
        }
    }
}

fn mins(secs: i64) -> i64 {
    secs.saturating_add(30) / 60
}

fn clock(ts: i64) -> String {
    let day = ts.rem_euclid(86_400);
    format!(
        "{} {:02}:{:02} UTC",
        utc_date(ts),
        day / 3600,
        (day % 3600) / 60
    )
}

/// Analyze a receipt. Pure: same input, same output.
pub fn analyze(r: &Receipt, ctx: &Context) -> Analysis {
    let events = crate::receipt::own_events(r);
    let hidden_entries = r.entries.iter().filter(|e| e.event().is_none()).count();

    let mut hours: BTreeMap<i64, Vec<&Event>> = BTreeMap::new();
    for e in &events {
        hours.entry(hour_of(e.ts)).or_default().push(e);
    }
    let patterns: HashMap<i64, String> = hour_patterns(&events).into_iter().collect();
    let mut same_rhythm: HashMap<&str, usize> = HashMap::new();
    for p in patterns.values() {
        *same_rhythm.entry(p).or_default() += 1;
    }

    let mut scores = Vec::new();
    for (&hour_start, evs) in &hours {
        let mut sorted: Vec<&Event> = evs.clone();
        sorted.sort_by_key(|e| e.ts);
        let human: Vec<&Event> = sorted
            .iter()
            .copied()
            .filter(|e| e.kind.is_human())
            .collect();
        let owned: Vec<Event> = sorted.iter().map(|e| (*e).clone()).collect();
        let totals = credit(&owned, Rules::default())
            .remove(&r.project)
            .unwrap_or_default();
        let credited_secs = totals.credited;

        let mut findings = Vec::new();
        regular_timing(&human, &mut findings);
        bursts(&human, &mut findings);
        repeated_prompts(&sorted, &mut findings);
        no_commit(r, hour_start, credited_secs, &mut findings);
        if totals.credited >= 1_800 && totals.inferred * 10 > totals.credited * 7 {
            findings.push(finding(
                "mostly_inferred",
                Severity::Warn,
                20,
                format!(
                    "{}% of this hour's credit is \"reading time after the AI stopped\", \
                     with little hands-on work. A prompt loop looks like this.",
                    totals.inferred * 100 / totals.credited
                ),
            ));
        }
        if let Some(p) = patterns.get(&hour_start) {
            if same_rhythm.get(p.as_str()).is_some_and(|hours| *hours > 1) {
                findings.push(finding(
                    "replayed_hour",
                    Severity::High,
                    55,
                    "This hour has exactly the same rhythm, to the second, as another hour \
                     in this receipt. It looks pasted or replayed."
                        .into(),
                ));
            }
            for prior in &ctx.prior {
                if prior.hour_patterns.contains(p) {
                    findings.push(if prior.same_user {
                        finding(
                            "replayed_hour",
                            Severity::Warn,
                            30,
                            format!(
                                "This hour matches an hour in the same account's earlier \
                                 submission {} move for move, so it may be counted twice.",
                                prior.id
                            ),
                        )
                    } else {
                        finding(
                            "copied_hour",
                            Severity::High,
                            70,
                            format!(
                                "This hour matches an hour in submission {} from a \
                                 different account move for move. It looks copied.",
                                prior.id
                            ),
                        )
                    });
                }
            }
        }
        let score = findings.iter().map(|f| f.points).sum::<u32>().min(100);
        scores.push(HourScore {
            hour_start,
            human_events: human.len() as u32,
            credited_secs,
            score,
            findings,
        });
    }

    let mut rf = Vec::new();
    impossible_days(r, &events, &mut rf);
    claim_vs_window(r, &mut rf);
    overlaps(r, ctx, &mut rf);
    double_booked(&events, ctx, &mut rf);
    no_breaks(&events, &mut rf);
    git_mismatch(r, &events, &mut rf);
    clock_tricks(r, ctx, &mut rf);

    let worst_hour = scores.iter().map(|h| h.score).max().unwrap_or(0);
    let extra: u32 = rf.iter().map(|f| f.points).sum();
    let score = (worst_hour + extra).min(100);
    let verdict = if score >= 60 {
        Verdict::Suspicious
    } else if score >= 25 {
        Verdict::LookCloser
    } else {
        Verdict::Clean
    };
    Analysis {
        score,
        verdict,
        hours: scores,
        receipt_findings: rf,
        hidden_entries,
    }
}

fn regular_timing(human: &[&Event], out: &mut Vec<Finding>) {
    let gaps: Vec<i64> = human.windows(2).map(|w| w[1].ts - w[0].ts).collect();
    if gaps.len() < 10 {
        return;
    }
    let n = gaps.len() as f64;
    let mean = gaps.iter().sum::<i64>() as f64 / n;
    if mean <= 0.0 {
        return;
    }
    let var = gaps.iter().map(|g| (*g as f64 - mean).powi(2)).sum::<f64>() / n;
    let cv = var.sqrt() / mean;
    let mut counts: HashMap<i64, usize> = HashMap::new();
    for g in &gaps {
        *counts.entry(*g).or_default() += 1;
    }
    let (mode_gap, mode_n) = counts
        .iter()
        .map(|(g, c)| (*g, *c))
        .max_by_key(|(g, c)| (*c, -*g))
        .unwrap();
    if cv < 0.08 || (mode_n as f64) / n >= 0.7 {
        out.push(finding(
            "regular_timing",
            Severity::High,
            45,
            format!(
                "{} of {} gaps between actions were {} s. People are not that even; \
                 this looks like a script on a timer.",
                mode_n,
                gaps.len(),
                mode_gap
            ),
        ));
    } else if cv < 0.15 {
        out.push(finding(
            "regular_timing",
            Severity::Warn,
            20,
            format!(
                "Gaps between actions are unusually even (they vary by only {:.0}%).",
                cv * 100.0
            ),
        ));
    }
}

fn bursts(human: &[&Event], out: &mut Vec<Finding>) {
    // Prompts less than 3 s apart, three in a row: too fast to read or type.
    let prompts: Vec<i64> = human
        .iter()
        .filter(|e| matches!(e.kind, EventKind::Prompt(_)))
        .map(|e| e.ts)
        .collect();
    let rapid = prompts.windows(3).filter(|w| w[2] - w[0] < 6).count();
    if rapid > 0 {
        out.push(finding(
            "rapid_prompts",
            Severity::High,
            40,
            "Three or more prompts were sent within a few seconds of each other.".into(),
        ));
    }
    // Sliding 10 s window.
    let ts: Vec<i64> = human.iter().map(|e| e.ts).collect();
    let mut worst = 0;
    let mut lo = 0;
    for hi in 0..ts.len() {
        while ts[hi] - ts[lo] >= 10 {
            lo += 1;
        }
        worst = worst.max(hi - lo + 1);
    }
    if worst >= 20 {
        out.push(finding(
            "burst",
            Severity::High,
            35,
            format!("{worst} actions happened inside 10 seconds. A hand cannot do that."),
        ));
    } else if worst >= 8 {
        out.push(finding(
            "burst",
            Severity::Warn,
            20,
            format!("{worst} actions happened inside 10 seconds, a very fast burst."),
        ));
    }
}

fn repeated_prompts(events: &[&Event], out: &mut Vec<Finding>) {
    let mut counts: HashMap<(u32, u32), usize> = HashMap::new();
    let mut total = 0;
    for e in events {
        if let EventKind::Prompt(p) = &e.kind {
            total += 1;
            *counts.entry((p.chars, p.words)).or_default() += 1;
        }
    }
    if let Some(((chars, _), n)) = counts.iter().max_by_key(|(k, c)| (**c, k.0)) {
        if total >= 6 && *n >= 6 && *n * 10 >= total * 6 {
            out.push(finding(
                "repeated_prompts",
                Severity::Warn,
                20,
                format!(
                    "{n} of {total} prompts were exactly {chars} characters long, \
                     as if the same message was sent over and over."
                ),
            ));
        }
    }
}

fn no_commit(r: &Receipt, hour_start: i64, credited: i64, out: &mut Vec<Finding>) {
    if credited < 45 * 60 || r.commits.is_empty() {
        return;
    }
    let near = r
        .commits
        .iter()
        .any(|c| c.time >= hour_start - 90 * 60 && c.time < hour_start + HOUR + 90 * 60);
    if !near {
        out.push(finding(
            "no_commit_nearby",
            Severity::Warn,
            15,
            format!(
                "{} min of work in this hour, but no git commit within 90 minutes of it.",
                mins(credited)
            ),
        ));
    }
}

fn impossible_days(r: &Receipt, events: &[Event], out: &mut Vec<Finding>) {
    let mut by_day: BTreeMap<String, Vec<Event>> = BTreeMap::new();
    for e in events {
        by_day.entry(utc_date(e.ts)).or_default().push(e.clone());
    }
    for (date, evs) in by_day {
        let credited = credit(&evs, Rules::default())
            .remove(&r.project)
            .map(|t| t.credited)
            .unwrap_or(0);
        if credited > 12 * HOUR && credited <= DAY_MAX_SECS {
            out.push(finding(
                "very_long_day",
                Severity::Warn,
                25,
                format!(
                    "{date}: {:.1} hours credited in one day. Possible, but rare; \
                     worth a look.",
                    credited as f64 / HOUR as f64
                ),
            ));
        }
        if credited > DAY_MAX_SECS {
            out.push(finding(
                "impossible_day",
                Severity::High,
                60,
                format!(
                    "{date}: {:.1} hours credited in one day. More than 16 hours of \
                     hands-on work is not believable.",
                    credited as f64 / HOUR as f64
                ),
            ));
        }
        let slots: BTreeSet<i64> = evs
            .iter()
            .filter(|e| e.kind.is_human())
            .map(|e| e.ts.rem_euclid(86_400) / 900)
            .collect();
        if slots.len() >= 88 {
            out.push(finding(
                "no_sleep",
                Severity::High,
                50,
                format!(
                    "{date}: there is human activity in {} of the day's 96 quarter-hours, \
                     which leaves no time to sleep or eat.",
                    slots.len()
                ),
            ));
        }
    }
}

fn claim_vs_window(r: &Receipt, out: &mut Vec<Finding>) {
    let window = r.to.saturating_sub(r.from).max(0);
    if r.claimed_secs > window {
        out.push(finding(
            "claim_exceeds_window",
            Severity::High,
            60,
            format!(
                "Claims {} min inside a window that is only {} min long.",
                mins(r.claimed_secs),
                mins(window)
            ),
        ));
    }
}

fn overlaps(r: &Receipt, ctx: &Context, out: &mut Vec<Finding>) {
    let mine: BTreeSet<&str> = r.entries.iter().map(|e| e.hash()).collect();
    for p in &ctx.prior {
        let shared = p
            .entry_hashes
            .iter()
            .filter(|h| mine.contains(h.as_str()))
            .count();
        if shared == 0 {
            continue;
        }
        if p.same_user {
            out.push(finding(
                "overlaps_own_submission",
                Severity::Warn,
                20,
                format!(
                    "{shared} entries are also in this account's submission {}. \
                     Make sure the same hours are not paid twice.",
                    p.id
                ),
            ));
        } else {
            out.push(finding(
                "copied_entries",
                Severity::High,
                80,
                format!(
                    "{shared} log entries are identical to ones in submission {} from \
                     a different account. Entries are signed by their position in a \
                     private chain, so two people cannot honestly share them.",
                    p.id
                ),
            ));
        }
    }
}

/// The same person cannot work on two projects at once. Receipts hide other
/// projects, so this compares *when* the person was active, not what they did.
fn double_booked(events: &[Event], ctx: &Context, out: &mut Vec<Finding>) {
    let mine = spans_of(events);
    for p in ctx.prior.iter().filter(|p| p.same_user) {
        let shared = overlap_secs(&mine, &p.spans);
        if shared >= 600 {
            out.push(finding(
                "double_booked",
                if shared >= 3_600 {
                    Severity::High
                } else {
                    Severity::Warn
                },
                if shared >= 3_600 { 45 } else { 20 },
                format!(
                    "{} min of activity here happened at the same time as activity in \
                     this account's submission {}. One person cannot be hands-on in two \
                     projects at once, so the same hour may be paid twice.",
                    mins(shared),
                    p.id
                ),
            ));
        }
    }
}

/// Real people stop. A long stretch with no break of 20 minutes or more is a
/// timer, not a person.
fn no_breaks(events: &[Event], out: &mut Vec<Finding>) {
    let mut ts: Vec<i64> = events
        .iter()
        .filter(|e| e.kind.is_human())
        .map(|e| e.ts)
        .collect();
    ts.sort_unstable();
    let mut start = match ts.first() {
        Some(t) => *t,
        None => return,
    };
    let mut worst = 0;
    let mut prev = start;
    for &t in &ts[1..] {
        if t - prev >= 20 * 60 {
            worst = worst.max(prev - start);
            start = t;
        }
        prev = t;
    }
    worst = worst.max(prev - start);
    if worst >= 5 * HOUR {
        out.push(finding(
            "no_breaks",
            Severity::Warn,
            25,
            format!(
                "{:.1} hours in a row without a single 20-minute break.",
                worst as f64 / HOUR as f64
            ),
        ));
    }
}

/// Whether any of `times` (sorted) is at most `secs` away from `t`.
fn any_within(times: &[i64], t: i64, secs: i64) -> bool {
    let first = times.partition_point(|x| *x < t.saturating_sub(secs));
    times
        .get(first)
        .is_some_and(|x| *x <= t.saturating_add(secs))
}

/// The most of `times` (sorted) that fall in any stretch shorter than `secs`.
fn most_within(times: &[i64], secs: u64) -> usize {
    let mut most = 0;
    let mut first = 0;
    for (i, t) in times.iter().enumerate() {
        while t.abs_diff(times[first]) >= secs {
            first += 1;
        }
        most = most.max(i + 1 - first);
    }
    most
}

fn git_mismatch(r: &Receipt, events: &[Event], out: &mut Vec<Finding>) {
    let commit_events: Vec<i64> = events
        .iter()
        .filter(|e| matches!(e.kind, EventKind::Commit))
        .map(|e| e.ts)
        .collect();
    // In time order, so each look-up below is a binary search: one receipt can
    // carry hundreds of thousands of commits.
    let mut times: Vec<i64> = r.commits.iter().map(|c| c.time).collect();
    times.sort_unstable();
    if commit_events.len() >= 3 && !r.commits.is_empty() {
        let matched = commit_events
            .iter()
            .filter(|t| any_within(&times, **t, 120))
            .count();
        if matched * 2 < commit_events.len() {
            out.push(finding(
                "commit_events_without_commits",
                Severity::High,
                40,
                format!(
                    "The log says {} commits happened, but only {} match a real git \
                     commit within 2 minutes.",
                    commit_events.len(),
                    matched
                ),
            ));
        }
    }
    let mut human: Vec<i64> = events
        .iter()
        .filter(|e| e.kind.is_human())
        .map(|e| e.ts)
        .collect();
    human.sort_unstable();
    let lonely = times
        .iter()
        .filter(|t| !any_within(&human, **t, 600))
        .count();
    if lonely > 0 && !human.is_empty() {
        out.push(finding(
            "commits_without_activity",
            Severity::Warn,
            20,
            format!(
                "{} of {} commits have no logged activity within 10 minutes. The \
                 code may have been written somewhere Ember was not watching.",
                lonely,
                r.commits.len()
            ),
        ));
    }
    let packed = most_within(&times, 60);
    if packed >= 5 {
        out.push(finding(
            "commit_batch",
            Severity::Warn,
            20,
            format!("{packed} commits landed within one minute, like a batch of fillers."),
        ));
    }
    if times.len() >= 8 {
        let gaps: Vec<f64> = times
            .windows(2)
            .map(|w| w[1].abs_diff(w[0]) as f64)
            .collect();
        let mean = gaps.iter().sum::<f64>() / gaps.len() as f64;
        if mean > 0.0 {
            let sd =
                (gaps.iter().map(|g| (g - mean).powi(2)).sum::<f64>() / gaps.len() as f64).sqrt();
            if sd / mean < 0.1 {
                out.push(finding(
                    "commit_cadence",
                    Severity::High,
                    35,
                    format!(
                        "{} commits arrived on a near-perfect timer (every {:.0} s). \
                         Check for empty commits made by a script.",
                        times.len(),
                        mean
                    ),
                ));
            }
        }
    }
    let mut subjects: HashMap<&str, usize> = HashMap::new();
    for c in &r.commits {
        *subjects.entry(c.subject.as_str()).or_default() += 1;
    }
    if let Some((s, n)) = subjects.iter().max_by_key(|(s, n)| (**n, **s)) {
        if *n >= 4 {
            out.push(finding(
                "repeated_commit_subject",
                Severity::Warn,
                10,
                format!("The commit message \"{s}\" appears {n} times."),
            ));
        }
    }
}

fn clock_tricks(r: &Receipt, ctx: &Context, out: &mut Vec<Finding>) {
    // Entries are in ledger order. A project event stamped well before an
    // earlier entry means the clock went back, or old history was added late.
    let mut max_seen = i64::MIN;
    let mut back_jumps = 0;
    let mut worst_back = 0;
    for e in r.entries.iter().filter_map(|e| e.event()) {
        if max_seen != i64::MIN && max_seen - e.ts > 600 {
            back_jumps += 1;
            worst_back = worst_back.max(max_seen - e.ts);
        }
        max_seen = max_seen.max(e.ts);
    }
    if back_jumps > 0 {
        let high = worst_back > 86_400;
        out.push(finding(
            "backdated_entries",
            if high { Severity::High } else { Severity::Warn },
            if high { 45 } else { 20 },
            format!(
                "{back_jumps} entries are dated before entries written earlier in the \
                 log (up to {:.1} h back). Either the clock moved or old events were \
                 added later.",
                worst_back as f64 / HOUR as f64
            ),
        ));
    }
    if let Some(now) = ctx.now {
        let future = r
            .entries
            .iter()
            .filter_map(|e| e.event())
            .filter(|e| e.ts > now + 300)
            .count();
        if future > 0 {
            out.push(finding(
                "future_entries",
                Severity::High,
                60,
                format!(
                    "{future} entries are dated after the server's clock ({}).",
                    clock(now)
                ),
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::PromptStats;
    use crate::ledger::Entry;
    use crate::receipt::{build, Commit};

    // 2026-12-04 00:00 UTC
    const T0: i64 = 1_796_342_400;

    fn ev(ts: i64, kind: EventKind) -> Event {
        Event {
            session: None,
            diff: None,
            ts,
            project: "game".into(),
            tool: "t".into(),
            kind,
        }
    }

    /// A hand edit whose diffstat says `lines` lines changed, so the credit
    /// rules count it as real work.
    fn measured_edit(ts: i64, lines: u32) -> Event {
        let mut e = ev(ts, EventKind::HumanEdit);
        e.diff = Some(crate::event::DiffStat {
            added: lines,
            removed: 0,
            bytes: lines as u64 * 30,
            ..Default::default()
        });
        e
    }

    fn prompt(ts: i64, chars: u32) -> Event {
        ev(
            ts,
            EventKind::Prompt(PromptStats {
                chars,
                words: chars / 5,
                generic: false,
                ..Default::default()
            }),
        )
    }

    fn ledger(events: Vec<Event>) -> Vec<Entry> {
        let mut out: Vec<Entry> = Vec::new();
        for e in events {
            let n = Entry::next(out.last(), e);
            out.push(n);
        }
        out
    }

    fn receipt(events: Vec<Event>, commits: Vec<Commit>, from: i64, to: i64) -> Receipt {
        build(&ledger(events), "game", from, to, commits)
    }

    fn commit(t: i64, s: &str) -> Commit {
        Commit {
            hash: format!("h{t}"),
            time: t,
            subject: s.into(),
            stat: None,
        }
    }

    /// A believable hour: uneven gaps, hand edits, tests, a commit.
    fn human_hour(start: i64, seed: i64) -> Vec<Event> {
        let mut v = Vec::new();
        let mut t = start;
        let gaps = [23, 71, 8, 95, 41, 17, 110, 33, 64, 5, 88, 29, 52, 14, 77];
        for (i, g) in gaps.iter().enumerate() {
            t += g + seed % 7;
            v.push(match i % 5 {
                0 => prompt(t, 40 + (i as u32 * 13 + seed as u32) % 90),
                1 => ev(t, EventKind::HumanEdit),
                2 => ev(t, EventKind::AgentStop),
                3 => ev(t, EventKind::TestRun),
                _ => ev(t, EventKind::HumanEdit),
            });
        }
        v
    }

    fn codes(a: &Analysis) -> Vec<String> {
        let mut c: Vec<String> = a
            .receipt_findings
            .iter()
            .chain(a.hours.iter().flat_map(|h| h.findings.iter()))
            .map(|f| f.code.clone())
            .collect();
        c.sort();
        c
    }

    #[test]
    fn honest_hour_is_clean() {
        let ev = human_hour(T0 + 3_600 * 10, 3);
        let end = ev.last().unwrap().ts;
        let r = receipt(ev, vec![commit(end - 30, "Add jump")], T0, T0 + 86_400);
        let a = analyze(&r, &Context::default());
        assert_eq!(a.verdict, Verdict::Clean, "{:?}", codes(&a));
        assert_eq!(a.score, 0);
    }

    #[test]
    fn metronome_script_is_caught() {
        // A fresh prompt every 4m50s: the known cheat.
        let events: Vec<Event> = (0..30).map(|i| prompt(T0 + i * 290, 60)).collect();
        let r = receipt(events, vec![], T0, T0 + 10_000);
        let a = analyze(&r, &Context::default());
        let c = codes(&a);
        assert!(c.contains(&"regular_timing".to_string()), "{c:?}");
        assert!(c.contains(&"repeated_prompts".to_string()), "{c:?}");
    }

    #[test]
    fn fake_edit_every_119_seconds_is_caught() {
        let events: Vec<Event> = (0..60)
            .map(|i| ev(T0 + i * 119, EventKind::HumanEdit))
            .collect();
        let r = receipt(events, vec![], T0, T0 + 8_000);
        let a = analyze(&r, &Context::default());
        assert!(codes(&a).contains(&"regular_timing".to_string()));
        assert!(a.score >= 45);
    }

    #[test]
    fn bursts_are_caught() {
        let mut events = vec![ev(T0, EventKind::HumanEdit)];
        for i in 0..25 {
            events.push(ev(T0 + 100 + i / 5, EventKind::HumanEdit));
        }
        let r = receipt(events, vec![], T0, T0 + 600);
        assert!(codes(&analyze(&r, &Context::default())).contains(&"burst".to_string()));
        let events = vec![prompt(T0, 50), prompt(T0 + 2, 51), prompt(T0 + 4, 52)];
        let r = receipt(events, vec![], T0, T0 + 600);
        assert!(codes(&analyze(&r, &Context::default())).contains(&"rapid_prompts".to_string()));
    }

    #[test]
    fn a_day_with_no_sleep_is_impossible() {
        // An edit every 100 s for 24 h.
        let events: Vec<Event> = (0..864)
            .map(|i| measured_edit(T0 + i * 100, 3 + (i as u32 % 7)))
            .collect();
        let r = receipt(events, vec![], T0, T0 + 86_400);
        let c = codes(&analyze(&r, &Context::default()));
        assert!(c.contains(&"impossible_day".to_string()), "{c:?}");
        assert!(c.contains(&"no_sleep".to_string()), "{c:?}");
        assert_eq!(
            analyze(&r, &Context::default()).verdict,
            Verdict::Suspicious
        );
    }

    #[test]
    fn claim_longer_than_window_is_flagged() {
        let mut r = receipt(human_hour(T0 + 100, 1), vec![], T0, T0 + 1_800);
        r.claimed_secs = 7_200;
        assert!(
            codes(&analyze(&r, &Context::default())).contains(&"claim_exceeds_window".to_string())
        );
    }

    #[test]
    fn same_hour_pasted_twice_is_caught() {
        let a = human_hour(T0 + 3_600 * 8, 2);
        // Shift the whole hour by exactly 3 h: same rhythm.
        let b: Vec<Event> = a
            .iter()
            .map(|e| Event {
                diff: None,
                ts: e.ts + 3 * 3_600,
                ..e.clone()
            })
            .collect();
        let mut events = a;
        events.extend(b);
        let r = receipt(events, vec![], T0, T0 + 86_400);
        assert!(codes(&analyze(&r, &Context::default())).contains(&"replayed_hour".to_string()));
    }

    #[test]
    fn copy_from_another_account_is_high() {
        let events = human_hour(T0 + 3_600 * 9, 5);
        let theirs = receipt(events.clone(), vec![], T0, T0 + 86_400);
        let ctx = Context {
            now: None,
            prior: vec![Prior::from_receipt("abc123", false, &theirs)],
        };
        let a = analyze(&theirs, &ctx);
        let c = codes(&a);
        assert!(c.contains(&"copied_entries".to_string()), "{c:?}");
        assert!(c.contains(&"copied_hour".to_string()), "{c:?}");
        assert_eq!(a.verdict, Verdict::Suspicious);
    }

    #[test]
    fn resubmitting_own_hours_is_a_warning_not_theft() {
        let events = human_hour(T0 + 3_600 * 9, 5);
        let first = receipt(events, vec![], T0, T0 + 86_400);
        let ctx = Context {
            now: None,
            prior: vec![Prior::from_receipt("mine1", true, &first)],
        };
        let a = analyze(&first, &ctx);
        let c = codes(&a);
        assert!(c.contains(&"overlaps_own_submission".to_string()));
        assert!(!c.contains(&"copied_entries".to_string()));
    }

    #[test]
    fn fake_commit_events_are_caught() {
        let mut events = human_hour(T0 + 3_600 * 9, 1);
        for i in 0..4 {
            events.push(ev(T0 + 3_600 * 9 + 3_000 + i * 20, EventKind::Commit));
        }
        let real = vec![commit(T0 + 3_600 * 9 + 100, "real")];
        let r = receipt(events, real, T0, T0 + 86_400);
        assert!(codes(&analyze(&r, &Context::default()))
            .contains(&"commit_events_without_commits".to_string()));
    }

    #[test]
    fn commits_with_no_activity_and_batches_are_flagged() {
        let events = human_hour(T0 + 3_600 * 9, 1);
        let far = T0 + 3_600 * 20;
        let commits: Vec<Commit> = (0..5).map(|i| commit(far + i * 5, "wip")).collect();
        let r = receipt(events, commits, T0, T0 + 86_400);
        let c = codes(&analyze(&r, &Context::default()));
        assert!(c.contains(&"commits_without_activity".to_string()), "{c:?}");
        assert!(c.contains(&"commit_batch".to_string()), "{c:?}");
    }

    #[test]
    fn backdated_and_future_entries_are_caught() {
        let mut events = human_hour(T0 + 3_600 * 9, 1);
        events.push(ev(T0 - 3 * 86_400, EventKind::HumanEdit));
        let r = receipt(events, vec![], T0 - 4 * 86_400, T0 + 86_400);
        assert!(codes(&analyze(&r, &Context::default())).contains(&"backdated_entries".to_string()));
        let r = receipt(human_hour(T0 + 3_600 * 9, 1), vec![], T0, T0 + 86_400);
        let ctx = Context {
            now: Some(T0 + 3_600 * 9),
            prior: vec![],
        };
        assert!(codes(&analyze(&r, &ctx)).contains(&"future_entries".to_string()));
    }

    #[test]
    fn other_projects_are_counted_but_never_read() {
        let mut events = human_hour(T0 + 3_600 * 9, 1);
        events.insert(
            3,
            Event {
                session: None,
                diff: None,
                ts: T0 + 3_600 * 9 + 30,
                project: "secret-project".into(),
                tool: "t".into(),
                kind: EventKind::HumanEdit,
            },
        );
        let r = receipt(events, vec![], T0, T0 + 86_400);
        let a = analyze(&r, &Context::default());
        assert_eq!(a.hidden_entries, 1);
        assert!(!serde_json::to_string(&a)
            .unwrap()
            .contains("secret-project"));
    }

    #[test]
    fn analyzing_does_not_change_the_receipt_or_credit() {
        let r = receipt(human_hour(T0 + 3_600 * 9, 1), vec![], T0, T0 + 86_400);
        let before = r.clone();
        let _ = analyze(&r, &Context::default());
        assert_eq!(r, before);
    }

    #[test]
    fn timer_commits_are_caught() {
        let commits: Vec<Commit> = (0..12)
            .map(|i| commit(T0 + 36_000 + i * 119, &format!("c{i}")))
            .collect();
        let r = receipt(human_hour(T0 + 36_000, 1), commits, T0, T0 + 86_400);
        assert!(codes(&analyze(&r, &Context::default())).contains(&"commit_cadence".to_string()));
    }

    #[test]
    fn prompt_loop_is_mostly_inferred() {
        // A pure prompt loop is capped by the credit rules now (see the red-team
        // control `control_pure_prompt_loop_is_held`), so this uses a measured edit
        // every other round to reach the "mostly reading" case.
        // Fresh long prompt every 4m50s, one measured edit every other round so
        // the prompt streak never caps it: nearly all credit is "reading".
        let events: Vec<Event> = (0..14)
            .flat_map(|i| {
                let t = T0 + 36_000 + i * 290;
                let mut v = vec![prompt(t, 400 + i as u32)];
                if i % 2 == 1 {
                    v.push(measured_edit(t + 10, 3 + i as u32));
                }
                v.push(ev(t + 20, EventKind::AgentStop));
                v
            })
            .collect();
        let r = receipt(events, vec![], T0, T0 + 86_400);
        let c = codes(&analyze(&r, &Context::default()));
        assert!(c.contains(&"mostly_inferred".to_string()), "{c:?}");
    }

    #[test]
    fn working_straight_through_with_no_breaks_is_flagged() {
        // Irregular but never stops for 6 hours.
        let mut t = T0 + 3_600;
        let mut events = Vec::new();
        let mut i = 0i64;
        while t < T0 + 3_600 + 6 * 3_600 {
            events.push(ev(t, EventKind::HumanEdit));
            t += 30 + (i * 37) % 170;
            i += 1;
        }
        let r = receipt(events, vec![], T0, T0 + 86_400);
        assert!(codes(&analyze(&r, &Context::default())).contains(&"no_breaks".to_string()));
    }

    #[test]
    fn same_time_in_two_projects_is_double_booked() {
        // Same person, same hour, two different project names.
        let a_events = human_hour(T0 + 36_000, 1);
        let first = receipt(a_events.clone(), vec![], T0, T0 + 86_400);
        let renamed: Vec<Event> = a_events
            .iter()
            .map(|e| Event {
                diff: None,
                project: "other".into(),
                ts: e.ts + 7,
                ..e.clone()
            })
            .collect();
        let second = build(&ledger(renamed), "other", T0, T0 + 86_400, vec![]);
        let ctx = Context {
            now: None,
            prior: vec![Prior::from_receipt("first1", true, &first)],
        };
        let c = codes(&analyze(&second, &ctx));
        assert!(c.contains(&"double_booked".to_string()), "{c:?}");
        // A different person working at the same time is not a problem.
        let ctx = Context {
            now: None,
            prior: vec![Prior::from_receipt("first1", false, &first)],
        };
        assert!(!codes(&analyze(&second, &ctx)).contains(&"double_booked".to_string()));
    }
}
