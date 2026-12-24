// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Credit rules: turn a stream of events into credited human time.
//!
//! The rules, in plain words:
//!
//! 1. Only the gap *before* a human event can earn credit. A lone event earns nothing.
//! 2. Two human events in the same project less than [`Rules::heartbeat_gap`] apart:
//!    the whole gap counts (you were working).
//! 3. After the agent finishes, if you act again within [`Rules::reply_window`], that gap
//!    counts as reading, testing and deciding. It is marked *inferred*. Only a stop
//!    that ends a run you started with a prompt counts; a stop with no run before it
//!    unlocks nothing. If that next action is only a prompt, the credit is capped at
//!    [`Rules::prompt_read_base`] plus [`Rules::prompt_secs_per_word`] per word of it.
//! 4. Time between your prompt and the agent finishing is agent time and never counts,
//!    unless you were also doing something yourself (rule 2 still applies).
//! 5. A generic prompt like "continue" can claim at most [`Rules::generic_cap`].
//! 6. A prompt sent while the agent is still running, right after another prompt,
//!    can claim at most [`Rules::busy_prompt_cap`]. Scripts that re-prompt in a loop
//!    earn almost nothing this way. Prompts after an agent stop, an edit or a test
//!    keep full credit.
//! 7. At most one commit per project per [`Rules::commit_gap`] earns credit. Later
//!    ones still count as presence but earn 0.
//! 8. After [`Rules::prompt_streak_len`] prompts in a row with no edit, test or commit
//!    between them, each further prompt can claim at most [`Rules::prompt_streak_cap`].
//!    A person steering an AI still does hand work now and then; a script that only
//!    sends prompts does not. A test or commit starts the count again, and so does
//!    an edit, unless the edit is a token one: one with no diffstat (nothing says
//!    it changed anything), a measured edit of fewer than
//!    [`Rules::streak_reset_lines`] lines, or one whose diffstat is exactly the
//!    previous edit's (a script logging the same fake edit every time). A test run
//!    only counts if it carries evidence, a duration or a changed-files count in its
//!    diffstat; a bare one does nothing. A commit whose diffstat says nothing
//!    changed does nothing either.
//! 9. A hand edit whose diffstat says no lines changed earns nothing and is ignored
//!    completely: it is not a sign of presence. (A cron job that logs an edit every
//!    two minutes is the case this is for.)
//! 10. A hand edit with no diffstat is capped at [`Rules::blind_edit_cap`] once it
//!     follows more than [`Rules::blind_edit_limit`] other no-diffstat edits with no
//!     other human event (prompt, test, commit, or an edit with a diffstat) between.
//!     Old logs and tools that can't measure edits are fine in short runs; a long
//!     unbroken run of unmeasured edits is not.
//! 11. Time is never counted twice: when you switch projects, the new project's
//!     stretch starts from your last action anywhere.
//! 12. Time moved to another project (`ember move`) is worked out under the
//!     project it was logged in, then counted for the one it was moved to.

use std::collections::BTreeMap;

use crate::event::{Event, EventKind};
use crate::moves::Filing;

/// Tunable limits, in seconds.
#[derive(Debug, Clone, Copy)]
pub struct Rules {
    pub heartbeat_gap: i64,
    pub reply_window: i64,
    pub generic_cap: i64,
    /// When the next thing you do after the AI stops is only another prompt,
    /// reading time is capped at `prompt_read_base` plus `prompt_secs_per_word`
    /// for each word of that prompt (never more than `reply_window`). A short
    /// "ok now do X" earns about a minute; a long, thought-out reply earns the
    /// full window. An edit, test or commit always unlocks the full window.
    pub prompt_read_base: i64,
    pub prompt_secs_per_word: i64,
    pub busy_prompt_cap: i64,
    pub commit_gap: i64,
    /// How many prompts in a row (no edit, test or commit between) are credited
    /// normally. Every prompt after that is capped at `prompt_streak_cap`.
    pub prompt_streak_len: u32,
    pub prompt_streak_cap: i64,
    /// An edit with a diffstat starts the prompt streak again only if it
    /// changed at least this many lines, and not if its diffstat is exactly
    /// the previous edit's.
    pub streak_reset_lines: u64,
    /// A receipt is held when its measured edits claim at least
    /// `commit_min_edit_lines` lines and more than `commit_ratio` times as
    /// many lines as the commits (that report a size) show...
    pub commit_ratio: u64,
    pub commit_min_edit_lines: u64,
    /// A receipt gets a note (not a hold) when it credits at least
    /// `commit_min_secs` and those commits show more than
    /// `commit_secs_per_line` seconds of credit per changed line.
    pub commit_min_secs: i64,
    pub commit_secs_per_line: i64,
    /// More than this many edits in a row with no diffstat (and no other human
    /// event between) and each further one is capped at `blind_edit_cap`.
    pub blind_edit_limit: u32,
    pub blind_edit_cap: i64,
}

impl ProjectState {
    /// Where the part of a turn that the agent spends alone begins now, for a
    /// turn that began at `start`: after your last action and the last wait.
    fn alone_since(&self, start: i64) -> i64 {
        start
            .max(self.last_human.unwrap_or(start))
            .max(self.alone_from.unwrap_or(start))
    }

    /// Forget the turn that was running.
    fn forget_turn(&mut self) {
        self.resumed = None;
        self.alone.clear();
        self.alone_from = None;
    }
}

impl Default for Rules {
    fn default() -> Self {
        Rules {
            heartbeat_gap: 120,
            reply_window: 300,
            generic_cap: 60,
            prompt_read_base: 60,
            prompt_secs_per_word: 3,
            busy_prompt_cap: 15,
            commit_gap: 300,
            prompt_streak_len: 3,
            prompt_streak_cap: 15,
            streak_reset_lines: 2,
            commit_ratio: 8,
            commit_min_edit_lines: 400,
            commit_min_secs: 3 * 3_600,
            commit_secs_per_line: 600,
            blind_edit_limit: 10,
            blind_edit_cap: 15,
        }
    }
}

/// Totals for one project, in seconds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProjectTotals {
    /// All credited human time, including inferred time.
    pub credited: i64,
    /// The part of `credited` that came from rule 3 (reading after the agent stopped).
    pub inferred: i64,
    /// Time the agent ran with no sign of you. Shown, never credited.
    pub agent_alone: i64,
    pub prompts: u32,
    pub generic_prompts: u32,
}

#[derive(Default)]
struct ProjectState {
    last_human: Option<i64>,
    agent_started: Option<i64>,
    last_stop: Option<i64>,
    /// When the agent went on by itself after its last stop (a background job
    /// finished, for one). Only AI-alone time uses this, never credit.
    resumed: Option<i64>,
    /// Parts of the running turn already known to be the agent alone, and
    /// where the next part begins. A turn has more than one part when the
    /// agent had to wait for you in between.
    alone: Vec<(i64, i64)>,
    alone_from: Option<i64>,
    /// Whether the last human event was a prompt.
    last_was_prompt: bool,
    /// When the last commit that was allowed to earn credit happened.
    last_credited_commit: Option<i64>,
    /// Prompts in a row since the last edit, test or commit.
    prompt_streak: u32,
    /// The diffstat of the last edit that had one.
    last_edit_diff: Option<crate::event::DiffStat>,
    /// Edits in a row with no diffstat since any other human event.
    blind_edits: u32,
    /// Seconds it may still earn, when a move limits it.
    budget: Option<i64>,
}

/// Credit a set of events. They do not need to be sorted.
pub fn credit<E: Filing>(events: &[E], rules: Rules) -> BTreeMap<String, ProjectTotals> {
    credit_with_tools(events, rules).0
}

/// Like [`credit`], and also says how much credited time each tool earned
/// (summed over every project in `events`). The time goes to the tool of the
/// event that ended the gap, and the parts add up to the projects' total.
pub fn credit_with_tools<E: Filing>(
    events: &[E],
    rules: Rules,
) -> (BTreeMap<String, ProjectTotals>, BTreeMap<String, i64>) {
    credit_spans(events, rules, &mut Vec::new(), None)
}

/// Which rule decided what one action earned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// Nothing before it in this project to count from.
    First,
    /// Rule 2: you were working, the whole short gap counts.
    Working,
    /// Rule 3: you came back after the AI finished; the gap is reading time.
    Reading,
    /// The gap before it was too long to count (a break), in seconds.
    Break(i64),
    /// Rule 3: a prompt right after the AI stopped, capped by its length.
    ReadCap,
    /// Rule 5: a generic prompt like "continue".
    Generic,
    /// Rule 6: a prompt sent while the AI was still busy.
    Busy,
    /// Rule 8: one prompt after another with no hand work between.
    Streak,
    /// Rule 9: an edit that changed nothing. It is ignored.
    EmptyEdit,
    /// Rule 10: a long run of edits nobody measured.
    Blind,
    /// Rule 7: another commit too soon after the last one.
    CommitTooSoon,
}

/// What one human action earned and why, for `explain`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Why {
    pub ts: i64,
    pub project: String,
    pub tool: String,
    /// "prompt", "edit", "test", "commit" or "chat" (a web chat tick).
    pub action: &'static str,
    /// Seconds it earned.
    pub earned: i64,
    /// Seconds it would have earned with no cap (rules 3, 5 to 8, 10).
    pub uncapped: i64,
    pub reason: Reason,
    /// Whether what it earned is reading after the AI finished: the time
    /// `ember report` shows as inferred. A cap can change `reason` but not this.
    pub inferred: bool,
}

/// Every human action in `events` with what it earned and the rule that
/// decided it, in time order. The earned seconds add up to [`credit`]'s
/// totals. Nothing here leaves the computer: it is for `ember explain`.
pub fn explain<E: Filing>(events: &[E], rules: Rules) -> Vec<Why> {
    let mut whys = Vec::new();
    credit_spans(events, rules, &mut Vec::new(), Some(&mut whys));
    whys
}

fn action_name(kind: &EventKind) -> &'static str {
    match kind {
        EventKind::Prompt(_) => "prompt",
        EventKind::HumanEdit => "edit",
        EventKind::TestRun => "test",
        EventKind::Commit => "commit",
        EventKind::AgentStop | EventKind::AgentTool => "agent",
        EventKind::MovedOut { .. } | EventKind::MovedIn { .. } | EventKind::MoveUndone { .. } => {
            "move"
        }
    }
}

/// [`credit_with_tools`] that also pushes every stretch of time it counted
/// (or saw the agent run alone) into `spans`, for `blocks`.
pub(crate) fn credit_spans<E: Filing>(
    events: &[E],
    rules: Rules,
    spans: &mut Vec<crate::blocks::Span>,
    mut whys: Option<&mut Vec<Why>>,
) -> (BTreeMap<String, ProjectTotals>, BTreeMap<String, i64>) {
    use crate::blocks::{BlockKind, Span};
    let mut by_tool: BTreeMap<String, i64> = BTreeMap::new();
    // Move entries say where time belongs; nothing happened at their own time.
    let mut sorted: Vec<&E> = events
        .iter()
        .filter(|f| !f.event().kind.is_move())
        .collect();
    sorted.sort_by_key(|f| f.event().ts);

    let mut states: BTreeMap<&str, ProjectState> = BTreeMap::new();
    let mut totals: BTreeMap<String, ProjectTotals> = BTreeMap::new();
    // Last human action in any project: credit never reaches back past it (rule 9).
    let mut last_human_anywhere: Option<i64> = None;

    for filed in sorted {
        let e: &Event = filed.event();
        // The rules follow the project it was logged under; what it earns
        // goes to its owner.
        let state = states
            .entry(e.project.as_str())
            .or_insert_with(|| ProjectState {
                budget: filed.budget(),
                ..Default::default()
            });
        let owner = filed.owner();
        let total = totals.entry(owner.to_string()).or_default();

        match &e.kind {
            EventKind::AgentStop => {
                let started = state.agent_started.take();
                if let Some(start) = started.or(state.resumed) {
                    // Count only the stretch after your last action as agent-alone,
                    // and at most the last day of it: a turn left waiting overnight
                    // must not make a block longer than the server takes.
                    let since = state.alone_since(start);
                    state.alone.push((since, e.ts));
                    let earliest = e.ts.saturating_sub(crate::blocks::MAX_BLOCK_SECS);
                    for (from, to) in state.alone.drain(..) {
                        let from = from.max(earliest);
                        if to <= from {
                            continue;
                        }
                        total.agent_alone = total.agent_alone.saturating_add(to - from);
                        spans.push(Span {
                            start: from,
                            end: to,
                            project: owner.to_string(),
                            tool: e.tool.clone(),
                            kind: BlockKind::Agent,
                        });
                    }
                }
                state.forget_turn();
                if started.is_some() {
                    state.last_stop = Some(e.ts);
                } else if state
                    .last_stop
                    .is_some_and(|stop| state.last_human.is_none_or(|h| stop >= h))
                {
                    // A second stop for the same run (some tools log a result
                    // and then a wait for input): the later one counts.
                    state.last_stop = Some(e.ts);
                }
                // Any other stop had no run before it: nothing was started,
                // so it unlocks no reading credit (rule 3).
                continue;
            }
            EventKind::AgentTool => {
                // `secs` is how long the agent waited for you to allow it.
                let waited = e.diff.map_or(0, |d| i64::from(d.secs));
                match state.agent_started.or(state.resumed) {
                    Some(start) if waited > 0 => {
                        let since = state.alone_since(start);
                        state.alone.push((since, e.ts.saturating_sub(waited)));
                        state.alone_from = Some(e.ts);
                    }
                    Some(_) => {}
                    None if state.last_stop.is_some() => state.resumed = Some(e.ts),
                    None => {}
                }
                continue;
            }
            _ => {}
        }

        // Rule 9: an edit that changed nothing is not an event at all.
        if matches!(e.kind, EventKind::HumanEdit) && e.diff.is_some_and(|d| d.lines() == 0) {
            if let Some(w) = whys.as_deref_mut() {
                w.push(Why {
                    ts: e.ts,
                    project: owner.to_string(),
                    tool: e.tool.clone(),
                    action: "edit",
                    earned: 0,
                    uncapped: 0,
                    reason: Reason::EmptyEdit,
                    inferred: false,
                });
            }
            continue;
        }

        // Human event from here on.
        let mut earned = 0;
        let mut inferred = false;
        let mut reason = Reason::First;

        let stopped_since_last_action = match (state.last_stop, state.last_human) {
            (Some(stop), Some(human)) => stop >= human,
            (Some(_), None) => true,
            _ => false,
        };

        if stopped_since_last_action && state.agent_started.is_none() {
            // Rule 3: you came back after the agent finished.
            let stop = state.last_stop.unwrap_or(e.ts);
            let from = clamp_from(stop, last_human_anywhere);
            let gap = e.ts.saturating_sub(from);
            if state.last_human.is_none() {
                // Nothing of yours before it in this project.
            } else if (0..=rules.reply_window).contains(&gap) {
                earned = gap;
                inferred = true;
                reason = Reason::Reading;
                if let EventKind::Prompt(stats) = &e.kind {
                    let cap = rules.prompt_read_base
                        + rules.prompt_secs_per_word * i64::from(stats.words);
                    if cap < earned {
                        earned = cap;
                        reason = Reason::ReadCap;
                    }
                }
            } else {
                reason = Reason::Break(gap);
            }
        } else if let Some(prev) = state.last_human {
            // Rule 2: ordinary working gap.
            let from = clamp_from(prev, last_human_anywhere);
            let gap = e.ts.saturating_sub(from);
            if (0..=rules.heartbeat_gap).contains(&gap) {
                earned = gap;
                reason = Reason::Working;
            } else {
                reason = Reason::Break(gap);
            }
            // Rule 4: the part of the gap while the agent was running is agent time,
            // but you acted during it, so the short gap above already proves presence.
        }

        // What the gap alone would earn, before any cap below.
        let uncapped = if reason == Reason::ReadCap {
            e.ts.saturating_sub(clamp_from(
                state.last_stop.unwrap_or(e.ts),
                last_human_anywhere,
            ))
        } else {
            earned
        };
        // Lower `earned` to `cap` and remember which rule did it.
        let mut cap_at = |earned: &mut i64, cap: i64, why: Reason| {
            if cap < *earned {
                *earned = cap;
                reason = why;
            }
        };

        if let EventKind::Prompt(stats) = &e.kind {
            total.prompts += 1;
            if state.agent_started.is_some() && state.last_was_prompt {
                cap_at(&mut earned, rules.busy_prompt_cap, Reason::Busy); // Rule 6
            }
            if state.prompt_streak >= rules.prompt_streak_len {
                cap_at(&mut earned, rules.prompt_streak_cap, Reason::Streak); // Rule 8
            }
            state.prompt_streak = state.prompt_streak.saturating_add(1);
            if stats.generic {
                total.generic_prompts += 1;
                cap_at(&mut earned, rules.generic_cap, Reason::Generic); // Rule 5
            }
            // A new prompt while the agent still "runs" means its stop was never seen
            // (for example you interrupted it). We don't know how long it really ran,
            // so that run adds no agent-alone time rather than a guess.
            state.agent_started = Some(e.ts);
            state.forget_turn();
        }

        if !matches!(e.kind, EventKind::Prompt(_)) {
            // An edit, test or commit is hand work, unless it is a token one:
            // an edit with no diffstat, too small to count or repeating the
            // last diffstat, a test run with no duration and no changed
            // files, or a commit that reports nothing changed.
            let token = match e.kind {
                EventKind::HumanEdit => e.diff.is_none_or(|d| {
                    d.lines() < rules.streak_reset_lines || state.last_edit_diff == Some(d)
                }),
                EventKind::TestRun => !e.diff.is_some_and(|d| d.secs > 0 || d.files > 0),
                EventKind::Commit => e.diff.is_some_and(|d| d.lines() == 0 && d.files == 0),
                _ => false,
            };
            if !token {
                state.prompt_streak = 0;
            }
        }
        if matches!(e.kind, EventKind::HumanEdit) && e.diff.is_some() {
            state.last_edit_diff = e.diff;
        }

        // Rule 10: a long run of edits nobody measured.
        if matches!(e.kind, EventKind::HumanEdit) && e.diff.is_none() {
            if state.blind_edits > rules.blind_edit_limit {
                cap_at(&mut earned, rules.blind_edit_cap, Reason::Blind);
            }
            state.blind_edits = state.blind_edits.saturating_add(1);
        } else {
            state.blind_edits = 0;
        }

        if matches!(e.kind, EventKind::Commit) {
            let recent = state
                .last_credited_commit
                .is_some_and(|t| e.ts.saturating_sub(t) < rules.commit_gap);
            if recent {
                cap_at(&mut earned, 0, Reason::CommitTooSoon); // Rule 7
                inferred = false;
            } else {
                state.last_credited_commit = Some(e.ts);
            }
        }

        if let Some(left) = &mut state.budget {
            earned = earned.min((*left).max(0));
            *left = left.saturating_sub(earned);
        }

        total.credited = total.credited.saturating_add(earned);
        if earned > 0 {
            let tool = by_tool.entry(e.tool.clone()).or_default();
            *tool = tool.saturating_add(earned);
            spans.push(Span {
                start: e.ts.saturating_sub(earned),
                end: e.ts,
                project: owner.to_string(),
                tool: e.tool.clone(),
                kind: if inferred {
                    BlockKind::Inferred
                } else {
                    BlockKind::Human
                },
            });
        }
        if inferred {
            total.inferred = total.inferred.saturating_add(earned);
        }
        if let Some(w) = whys.as_deref_mut() {
            w.push(Why {
                ts: e.ts,
                project: owner.to_string(),
                tool: e.tool.clone(),
                action: if crate::event::is_chat_tool(&e.tool) {
                    "chat"
                } else {
                    action_name(&e.kind)
                },
                earned,
                uncapped,
                reason,
                inferred,
            });
        }
        state.last_human = Some(e.ts);
        state.last_was_prompt = matches!(e.kind, EventKind::Prompt(_));
        last_human_anywhere = Some(e.ts);
    }

    totals.retain(|_, t| *t != ProjectTotals::default());
    (totals, by_tool)
}

/// Everything the credit rules work out.
pub struct Detail {
    pub totals: BTreeMap<String, ProjectTotals>,
    /// Credited seconds per tool, over every project.
    pub by_tool: BTreeMap<String, i64>,
    /// The wall-clock time each project's credit covers, as `(start, end)`
    /// pairs (not merged). Each credited gap ends at the event that earned it,
    /// so the lengths add up to the project's `credited`.
    pub intervals: BTreeMap<String, Vec<(i64, i64)>>,
}

/// Like [`credit_with_tools`], and also says which stretches of the clock the
/// credit covers, so the same real time can be counted once across receipts.
/// These are the credited (not agent-alone) spans that `blocks` also uses.
pub fn credit_detail<E: Filing>(events: &[E], rules: Rules) -> Detail {
    let mut spans = Vec::new();
    let (totals, by_tool) = credit_spans(events, rules, &mut spans, None);
    let mut intervals: BTreeMap<String, Vec<(i64, i64)>> = BTreeMap::new();
    for sp in spans {
        if !matches!(sp.kind, crate::blocks::BlockKind::Agent) {
            intervals
                .entry(sp.project)
                .or_default()
                .push((sp.start, sp.end));
        }
    }
    Detail {
        totals,
        by_tool,
        intervals,
    }
}

fn clamp_from(anchor: i64, last_human_anywhere: Option<i64>) -> i64 {
    match last_human_anywhere {
        Some(t) if t > anchor => t,
        _ => anchor,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::PromptStats;

    fn ev(ts: i64, project: &str, kind: EventKind) -> Event {
        Event {
            ts,
            project: project.into(),
            tool: "test".into(),
            kind,
            diff: None,
        }
    }
    fn prompt(ts: i64, project: &str) -> Event {
        ev(
            ts,
            project,
            EventKind::Prompt(PromptStats {
                chars: 40,
                words: 8,
                generic: false,
                sim: None,
                bag: None,
                headless: false,
            }),
        )
    }
    fn generic(ts: i64, project: &str) -> Event {
        ev(
            ts,
            project,
            EventKind::Prompt(PromptStats {
                chars: 8,
                words: 1,
                generic: true,
                sim: None,
                bag: None,
                headless: false,
            }),
        )
    }
    fn stop(ts: i64, project: &str) -> Event {
        ev(ts, project, EventKind::AgentStop)
    }
    fn edit(ts: i64, project: &str) -> Event {
        ev(ts, project, EventKind::HumanEdit)
    }

    fn commit(ts: i64, project: &str) -> Event {
        ev(ts, project, EventKind::Commit)
    }

    fn run(events: Vec<Event>) -> BTreeMap<String, ProjectTotals> {
        credit(&events, Rules::default())
    }

    #[test]
    fn credited_time_is_split_by_tool() {
        let mut events = vec![edit(0, "a"), edit(60, "a"), edit(100, "a")];
        events[1].tool = "cursor".into();
        events[2].tool = "git".into();
        let (totals, by_tool) = credit_with_tools(&events, Rules::default());
        assert_eq!(by_tool["cursor"], 60);
        assert_eq!(by_tool["git"], 40);
        assert!(
            !by_tool.contains_key("test"),
            "the first event earns nothing"
        );
        assert_eq!(by_tool.values().sum::<i64>(), totals["a"].credited);
    }

    #[test]
    fn extreme_timestamps_cannot_overflow() {
        let t = run(vec![
            edit(i64::MIN, "a"),
            edit(i64::MAX, "a"),
            prompt(i64::MIN + 1, "a"),
            stop(i64::MAX, "a"),
            edit(i64::MAX, "a"),
        ]);
        for totals in t.values() {
            assert!(totals.credited >= 0 && totals.credited <= 120);
            assert!(totals.agent_alone >= 0);
        }
    }

    /// A script that sends a fresh long prompt every `every` seconds, with the
    /// agent finishing a few seconds after each one.
    fn prompt_script(every: i64, n: i64) -> Vec<Event> {
        let long = |ts| {
            ev(
                ts,
                "a",
                EventKind::Prompt(PromptStats {
                    chars: 400,
                    words: 80,
                    generic: false,
                    sim: None,
                    bag: None,
                    headless: false,
                }),
            )
        };
        let mut events = Vec::new();
        for i in 0..n {
            events.push(long(i * every));
            events.push(stop(i * every + 10, "a"));
        }
        events
    }

    #[test]
    fn a_prompt_only_script_earns_little() {
        // Every 4m50s for 8 hours used to earn about 98% of the time.
        let n = 8 * 3600 / 290;
        let t = run(prompt_script(290, n));
        let wall = n * 290;
        assert!(t["a"].credited * 10 < wall, "{} of {wall}", t["a"].credited);
        // The first three prompts are normal, then 15s each.
        let t = run(prompt_script(290, 6));
        assert!(t["a"].credited <= 2 * 290 + 3 * 15, "{}", t["a"].credited);
    }

    fn measured(ts: i64, added: u32, bytes: u64) -> Event {
        Event {
            diff: Some(crate::event::DiffStat {
                added,
                removed: 0,
                bytes,
                ..Default::default()
            }),
            ..ev(ts, "game", EventKind::HumanEdit)
        }
    }

    /// Two prompts every 100 s, then `between` where an edit goes after each pair.
    fn pairs_with(between: impl Fn(i64, usize) -> Event) -> i64 {
        let mut events = Vec::new();
        let mut t = 1_000;
        for i in 0..20 {
            for _ in 0..2 {
                events.push(prompt(t, "game"));
                events.push(ev(t + 5, "game", EventKind::AgentStop));
                t += 100;
            }
            events.push(between(t, i));
            t += 100;
        }
        credit(&events, Rules::default())["game"].credited
    }

    #[test]
    fn a_tiny_or_repeated_edit_does_not_reset_the_prompt_streak() {
        let real = pairs_with(|t, i| measured(t, 8 + i as u32, 300 + i as u64));
        let tiny = pairs_with(|t, i| measured(t, 1, 40 + i as u64));
        // An edit that changed nothing we can see (no diffstat) is no better.
        let unmeasured = pairs_with(|t, _| ev(t, "game", EventKind::HumanEdit));
        assert!(
            unmeasured < real / 2,
            "unmeasured {unmeasured} vs real {real}"
        );
        // A one-line change and its replacement (+1/-1) is a real tweak.
        let tweak = pairs_with(|t, i| Event {
            diff: Some(crate::event::DiffStat {
                added: 1,
                removed: 1,
                bytes: 30 + i as u64,
                ..Default::default()
            }),
            ..ev(t, "game", EventKind::HumanEdit)
        });
        assert!(tweak > real * 9 / 10, "tweak {tweak} vs real {real}");
        let same = pairs_with(|t, _| measured(t, 8, 300));
        assert!(tiny < real / 2, "tiny {tiny} vs real {real}");
        // The first copy counts; the identical ones after it do not.
        assert!(same < real * 3 / 4, "same {same} vs real {real}");
    }

    #[test]
    fn hand_work_resets_the_prompt_streak() {
        // Three prompts, then an edit, over and over: the count never passes
        // three, so the streak cap never applies.
        let mut events = Vec::new();
        let mut ts = 0;
        for _ in 0..4 {
            for _ in 0..3 {
                events.push(prompt(ts, "a"));
                events.push(stop(ts + 10, "a"));
                ts += 100;
            }
            events.push(Event {
                diff: Some(crate::event::DiffStat {
                    added: 5,
                    removed: 1,
                    bytes: 100 + ts as u64,
                    ..Default::default()
                }),
                ..edit(ts, "a")
            });
            ts += 100;
        }
        let strict = Rules {
            prompt_streak_cap: 0,
            ..Rules::default()
        };
        assert_eq!(
            credit(&events, strict)["a"].credited,
            run(events)["a"].credited
        );
        // Four prompts in a row do hit it.
        let four = vec![
            prompt(0, "a"),
            stop(10, "a"),
            prompt(100, "a"),
            stop(110, "a"),
            prompt(200, "a"),
            stop(210, "a"),
            prompt(300, "a"),
            stop(310, "a"),
            prompt(400, "a"),
        ];
        let strict = Rules {
            prompt_streak_cap: 0,
            ..Rules::default()
        };
        let capped = credit(&four, strict)["a"].credited;
        assert!(capped < run(four)["a"].credited);
    }

    #[test]
    fn steady_editing_counts() {
        let t = run(vec![
            edit(0, "a"),
            edit(60, "a"),
            edit(120, "a"),
            edit(180, "a"),
        ]);
        assert_eq!(t["a"].credited, 180);
        assert_eq!(t["a"].inferred, 0);
    }

    #[test]
    fn a_long_break_ends_the_stretch() {
        let t = run(vec![
            edit(0, "a"),
            edit(60, "a"),
            edit(60 + 3600, "a"),
            edit(60 + 3660, "a"),
        ]);
        assert_eq!(t["a"].credited, 120);
    }

    #[test]
    fn agent_waits_and_work_after_a_stop_only_change_agent_alone() {
        let waited = |ts, secs| Event {
            diff: Some(crate::event::DiffStat {
                secs,
                ..Default::default()
            }),
            ..ev(ts, "a", EventKind::AgentTool)
        };
        let mut events = vec![
            prompt(0, "a"),
            waited(500, 300),
            ev(600, "a", EventKind::AgentStop),
            // Something it started has finished, and it goes on.
            ev(1000, "a", EventKind::AgentTool),
            ev(1200, "a", EventKind::AgentStop),
            prompt(1250, "a"),
        ];
        let t = credit(&events, Rules::default())["a"];
        assert_eq!((t.credited, t.agent_alone), (50, 200 + 100 + 200));
        // A made-up wait can't make the number negative.
        events[1] = waited(500, u32::MAX);
        let t = credit(&events, Rules::default())["a"];
        assert_eq!((t.credited, t.agent_alone), (50, 100 + 200));
        // Without a stop, nothing says how long it went on.
        events.truncate(4);
        events.push(prompt(1250, "a"));
        assert_eq!(credit(&events, Rules::default())["a"].agent_alone, 100);
    }

    #[test]
    fn agent_alone_time_does_not_count() {
        // Prompt, agent works 20 minutes alone, you edit 2 minutes after it stops.
        let t = run(vec![prompt(0, "a"), stop(1200, "a"), edit(1320, "a")]);
        assert_eq!(t["a"].credited, 120);
        assert_eq!(t["a"].inferred, 120);
        assert_eq!(t["a"].agent_alone, 1200);
    }

    #[test]
    fn reading_credit_scales_with_the_next_prompt() {
        let words = |ts, n| {
            ev(
                ts,
                "a",
                EventKind::Prompt(PromptStats {
                    chars: n * 5,
                    words: n,
                    generic: false,
                    sim: None,
                    bag: None,
                    headless: false,
                }),
            )
        };
        // 4 minutes after the AI stops, then a 5-word prompt: 60 + 5*3 = 75 s.
        let t = run(vec![prompt(0, "a"), stop(60, "a"), words(300, 5)]);
        assert_eq!(t["a"].credited, 75);
        // A 60-word reply earns the whole 4 minutes (cap 240 s).
        let t = run(vec![prompt(0, "a"), stop(60, "a"), words(300, 60)]);
        assert_eq!(t["a"].credited, 240);
        // An edit always earns the whole gap.
        let t = run(vec![prompt(0, "a"), stop(60, "a"), edit(300, "a")]);
        assert_eq!(t["a"].credited, 240);
    }

    #[test]
    fn walking_away_after_the_agent_stops_counts_nothing() {
        let t = run(vec![prompt(0, "a"), stop(60, "a"), prompt(60 + 1800, "a")]);
        assert_eq!(t["a"].credited, 0);
    }

    #[test]
    fn generic_prompts_are_capped() {
        let t = run(vec![prompt(0, "a"), stop(10, "a"), generic(250, "a")]);
        assert_eq!(t["a"].credited, 60);
        assert_eq!(t["a"].generic_prompts, 1);
    }

    #[test]
    fn editing_while_the_agent_runs_counts() {
        let t = run(vec![
            prompt(0, "a"),
            edit(60, "a"),
            edit(120, "a"),
            stop(600, "a"),
        ]);
        assert_eq!(t["a"].credited, 120);
        assert_eq!(t["a"].agent_alone, 480);
    }

    #[test]
    fn switching_projects_never_double_counts() {
        // Work on a, jump to b for a minute, back to a. The switch itself
        // (0 to 60) is not credited to either project.
        let t = run(vec![
            edit(0, "a"),
            edit(60, "b"),
            edit(100, "b"),
            edit(160, "a"),
        ]);
        let total: i64 = t.values().map(|p| p.credited).sum();
        assert!(total <= 160);
        assert_eq!(total, 100);
        assert_eq!(t["b"].credited, 40);
        assert_eq!(t["a"].credited, 60);
    }

    #[test]
    fn order_of_input_does_not_matter() {
        let mut events = vec![
            prompt(0, "a"),
            stop(100, "a"),
            prompt(200, "a"),
            edit(260, "a"),
        ];
        let forward = run(events.clone());
        events.reverse();
        assert_eq!(run(events), forward);
    }

    #[test]
    fn an_interrupted_run_adds_no_made_up_agent_time() {
        // Prompt, no Stop ever arrives, next prompt an hour later.
        let t = run(vec![prompt(0, "a"), prompt(3600, "a"), stop(3700, "a")]);
        assert_eq!(t["a"].agent_alone, 100);
        assert_eq!(t["a"].credited, 0);
    }

    #[test]
    fn a_single_event_earns_nothing() {
        let t = run(vec![prompt(0, "a")]);
        assert_eq!(t["a"].credited, 0);
    }

    #[test]
    fn prompts_sent_while_the_agent_runs_earn_little() {
        // A script re-prompts every 110 seconds and never sees a stop.
        let t = run(vec![
            prompt(0, "a"),
            prompt(110, "a"),
            prompt(220, "a"),
            prompt(330, "a"),
        ]);
        assert_eq!(t["a"].credited, 45);
    }

    #[test]
    fn a_prompt_after_an_edit_keeps_full_credit() {
        let t = run(vec![prompt(0, "a"), edit(60, "a"), prompt(150, "a")]);
        assert_eq!(t["a"].credited, 150);
    }

    #[test]
    fn a_stop_with_no_run_before_it_unlocks_no_reading_credit() {
        // Ten edits 250 s apart: each gap is longer than the heartbeat, so
        // none of them counts. A fake agent stop logged right after each edit,
        // with no prompt starting a run, must not turn those gaps into reading
        // credit.
        let mut events = Vec::new();
        for i in 0..10 {
            let t = i * 250;
            events.push(edit(t, "a"));
            events.push(stop(t + 1, "a"));
        }
        // A project that earned nothing at all is left out of the totals.
        let t = run(events).get("a").copied().unwrap_or_default();
        assert_eq!(t.credited, 0);
        assert_eq!(t.inferred, 0);
    }

    #[test]
    fn a_stray_stop_after_a_real_run_adds_nothing() {
        // A real run earns its reading time once. A second stop after you
        // already acted, with no new prompt, starts no new reading window.
        let t = run(vec![
            prompt(0, "a"),
            stop(60, "a"),
            edit(300, "a"),
            stop(310, "a"),
            edit(560, "a"),
        ]);
        assert_eq!(t["a"].credited, 240);
        assert_eq!(t["a"].inferred, 240);
    }

    #[test]
    fn a_repeated_stop_for_the_same_run_moves_the_stop_later() {
        // Some tools log two stops for one run (a result, then a wait for
        // input). The later one counts, as before.
        let t = run(vec![
            prompt(0, "a"),
            stop(60, "a"),
            stop(100, "a"),
            edit(300, "a"),
        ]);
        assert_eq!(t["a"].credited, 200);
        assert_eq!(t["a"].inferred, 200);
    }

    #[test]
    fn a_prompt_after_a_stop_keeps_full_reading_credit() {
        // Not capped at the busy 15s. (An 8-word prompt's reading cap is 60 + 8 * 3 = 84s,
        // so the 80s gap is kept in full.)
        let t = run(vec![prompt(0, "a"), stop(100, "a"), prompt(180, "a")]);
        assert_eq!(t["a"].credited, 80);
        assert_eq!(t["a"].inferred, 80);
    }

    #[test]
    fn only_one_commit_per_five_minutes_earns() {
        let t = run(vec![
            edit(0, "a"),
            commit(60, "a"),
            commit(120, "a"),
            commit(180, "a"),
        ]);
        // The first commit earns its 60s; the next two earn nothing.
        assert_eq!(t["a"].credited, 60);
        let t = run(vec![
            edit(0, "a"),
            commit(60, "a"),
            commit(120, "a"),
            commit(400, "a"),
            commit(460, "a"),
        ]);
        assert_eq!(t["a"].credited, 60);
    }

    #[test]
    fn a_commit_after_the_gap_earns_again() {
        let t = run(vec![
            commit(0, "a"),
            edit(100, "a"),
            edit(200, "a"),
            commit(310, "a"),
        ]);
        assert_eq!(t["a"].credited, 310);
    }

    // ---- diffstat rules -------------------------------------------------------

    fn edit_with(ts: i64, project: &str, added: u32, removed: u32) -> Event {
        let mut e = edit(ts, project);
        e.diff = Some(crate::event::DiffStat {
            added,
            removed,
            bytes: u64::from(added + removed) * 40,
            ..Default::default()
        });
        e
    }

    /// The cron attack: `ember event human_edit` every 119 s for 8 hours.
    fn cron(n: i64, diff: Option<(u32, u32)>) -> Vec<Event> {
        (0..n)
            .map(|i| match diff {
                Some((a, r)) => edit_with(i * 119, "a", a, r),
                None => edit(i * 119, "a"),
            })
            .collect()
    }

    #[test]
    fn the_119_second_cron_earns_nothing_when_edits_change_nothing() {
        let t = run(cron(8 * 3600 / 119, Some((0, 0))));
        assert!(t.get("a").is_none_or(|t| t.credited == 0), "{t:?}");
        // The same cron before these rules: every gap counted.
        let before = Rules {
            blind_edit_limit: u32::MAX,
            ..Rules::default()
        };
        let events: Vec<Event> = cron(8 * 3600 / 119, None);
        assert!(credit(&events, before)["a"].credited > 8 * 3600 - 300);
    }

    #[test]
    fn the_119_second_cron_with_no_diffstat_is_capped_after_ten() {
        let n = 8 * 3600 / 119; // 242 edits
        let t = run(cron(n, None));
        // The first edit earns nothing, edits 2 to 11 earn their 119 s, and
        // every edit after that earns 15 s.
        let expected = 10 * 119 + (n - 11) * 15;
        assert_eq!(t["a"].credited, expected);
        assert!(t["a"].credited < 8 * 3600 / 5, "under a fifth of 8 hours");
    }

    #[test]
    fn a_zero_edit_is_not_presence_for_the_edit_after_it() {
        // A real edit at 0, a do-nothing edit at 100, a real edit at 200: the
        // gap from 0 is too long, and the do-nothing edit doesn't bridge it.
        let t = run(vec![
            edit_with(0, "a", 3, 0),
            edit_with(100, "a", 0, 0),
            edit_with(200, "a", 2, 1),
        ]);
        assert!(t.get("a").is_none_or(|t| t.credited == 0), "{t:?}");
    }

    #[test]
    fn a_real_session_is_unaffected() {
        // An hour of real edits every 90 s with diffstats, a test run, and a commit.
        let mut real: Vec<Event> = (0..40)
            .map(|i| edit_with(i * 90, "a", 4 + (i % 5) as u32, 1))
            .collect();
        real.push(ev(40 * 90, "a", EventKind::TestRun));
        real.push(commit(41 * 90, "a"));
        let with_rules = run(real.clone());
        let without = credit(
            &real,
            Rules {
                blind_edit_limit: u32::MAX,
                ..Rules::default()
            },
        );
        assert_eq!(with_rules, without);
        assert_eq!(with_rules["a"].credited, 41 * 90);
    }

    #[test]
    fn short_runs_without_a_diffstat_and_old_logs_still_earn_in_full() {
        // Eleven edits with no diffstat in a row: ten gaps, all earn in full.
        let t = run((0..11).map(|i| edit(i * 100, "a")).collect());
        assert_eq!(t["a"].credited, 1_000);
        // A test run between starts the count over, so long sessions of
        // unmeasured edits with tests in them are never capped.
        let mut events = Vec::new();
        for round in 0..3 {
            let base = round * 2_000;
            events.extend((0..8).map(|i| edit(base + i * 100, "a")));
            events.push(ev(base + 800, "a", EventKind::TestRun));
        }
        let t = run(events);
        assert_eq!(t["a"].credited, 3 * 800, "no gap spans a round");
    }

    #[test]
    fn an_edit_with_a_diffstat_resets_the_blind_run() {
        let mut events: Vec<Event> = (0..11).map(|i| edit(i * 100, "a")).collect();
        events.push(edit_with(1_100, "a", 1, 0));
        events.push(edit(1_200, "a"));
        let t = run(events);
        // Nothing is capped: the 12th edit has a diffstat and the 13th starts a new run.
        assert_eq!(t["a"].credited, 1_200);
    }

    #[test]
    fn the_new_limits_are_rules_fields() {
        let r = Rules::default();
        assert_eq!((r.blind_edit_limit, r.blind_edit_cap), (10, 15));
        let strict = Rules {
            blind_edit_limit: 0,
            blind_edit_cap: 5,
            ..r
        };
        let t = credit(&[edit(0, "a"), edit(60, "a"), edit(120, "a")], strict);
        // The 2nd edit follows one unmeasured edit (1 > 0), so it is capped too.
        assert_eq!(t["a"].credited, 10);
    }

    #[test]
    fn explain_adds_up_to_the_credit_and_names_each_rule() {
        let events = vec![
            edit(0, "a"),       // first: nothing before it
            edit(60, "a"),      // working gap
            edit(1_000, "a"),   // a break
            prompt(1_010, "a"), // working gap
            stop(1_100, "a"),   // agent ran
            prompt(1_400, "a"), // 300 s after the stop: read cap 60 + 3 * 8
            stop(1_402, "a"),
            generic(1_480, "a"),         // reading, then the generic cap
            commit(1_550, "a"),          // working
            commit(1_600, "a"),          // too soon after the last commit
            edit_with(1_610, "a", 0, 0), // changed nothing: ignored
        ];
        let whys = explain(&events, Rules::default());
        let sum: i64 = whys.iter().map(|w| w.earned).sum();
        assert_eq!(sum, credit(&events, Rules::default())["a"].credited);
        let reasons: Vec<Reason> = whys.iter().map(|w| w.reason).collect();
        assert_eq!(
            reasons,
            vec![
                Reason::First,
                Reason::Working,
                Reason::Break(940),
                Reason::Working,
                Reason::ReadCap,
                Reason::Generic,
                Reason::Working,
                Reason::CommitTooSoon,
                Reason::EmptyEdit,
            ]
        );
        assert_eq!((whys[4].earned, whys[4].uncapped), (84, 300));
        assert_eq!((whys[5].earned, whys[5].uncapped), (60, 78));
        assert_eq!((whys[7].earned, whys[7].uncapped), (0, 50));
        assert_eq!(whys[8].action, "edit");
    }

    #[test]
    fn explain_shows_the_cap_that_bit() {
        // Four prompts in a row with no hand work: the fourth hits the streak cap.
        let events = vec![
            edit(0, "a"),
            prompt(60, "a"),
            stop(70, "a"),
            prompt(130, "a"),
            stop(140, "a"),
            prompt(200, "a"),
            stop(210, "a"),
            prompt(270, "a"),
        ];
        let whys = explain(&events, Rules::default());
        let last = whys.last().unwrap();
        assert_eq!(last.reason, Reason::Streak);
        assert_eq!((last.earned, last.uncapped), (15, 60));
    }

    #[test]
    fn chat_ticks_never_count_time_twice() {
        // A chat open beside a coding agent in the same project, and one for
        // another project: each second of the clock is counted once.
        let mut events = vec![prompt(1000, "game"), ev(1010, "game", EventKind::AgentTool)];
        for i in 1..=10 {
            let project = if i > 5 { "site" } else { "game" };
            let mut tick = ev(1000 + i * 30, project, EventKind::TestRun);
            tick.tool = "claude-web".into();
            events.push(tick);
        }
        events.push(ev(1200, "game", EventKind::AgentStop));
        events.push(prompt(1330, "game"));
        let totals = credit(&events, Rules::default());
        let sum: i64 = totals.values().map(|t| t.credited).sum();
        assert!(sum <= 330, "{sum}");
        assert!(explain(&events, Rules::default())
            .iter()
            .any(|w| w.action == "chat"));
    }
}

#[cfg(test)]
mod review_core_pr115 {
    use super::*;
    use crate::event::{DiffStat, PromptStats};

    fn ev(ts: i64, kind: EventKind) -> Event {
        Event {
            ts,
            project: "a".into(),
            tool: "t".into(),
            kind,
            diff: None,
        }
    }
    fn p(ts: i64, words: u32) -> Event {
        ev(
            ts,
            EventKind::Prompt(PromptStats {
                chars: words * 6,
                words,
                generic: words <= 1,
                ..Default::default()
            }),
        )
    }
    fn s(ts: i64) -> Event {
        ev(ts, EventKind::AgentStop)
    }
    fn e(ts: i64) -> Event {
        Event {
            diff: Some(DiffStat {
                added: 4,
                removed: 1,
                bytes: 90 + ts as u64,
                ..Default::default()
            }),
            ..ev(ts, EventKind::HumanEdit)
        }
    }
    fn c(evs: Vec<Event>) -> ProjectTotals {
        credit(&evs, Rules::default())
            .get("a")
            .copied()
            .unwrap_or_default()
    }

    #[test]
    fn doc_examples_table() {
        // Prompt, agent runs 20 min, prompt again 2 min after it stops: 2 min inferred (long prompt).
        let t = c(vec![p(0, 40), s(1200), p(1320, 40)]);
        assert_eq!((t.credited, t.inferred, t.agent_alone), (120, 120, 1200));
        // back after 30 min: 0
        assert_eq!(c(vec![p(0, 8), s(60), p(1860, 8)]).credited, 0);
        // edits at 1:00 and 2:00, stop at 10:00 -> 2 min, 8 min AI alone
        let t = c(vec![p(0, 8), e(60), e(120), s(600)]);
        assert_eq!((t.credited, t.agent_alone), (120, 480));
        // continue 4 min after stop -> 1 min
        assert_eq!(c(vec![p(0, 8), s(60), p(300, 1)]).credited, 60);
        // 10-word prompt 4 min after -> 90 s
        assert_eq!(c(vec![p(0, 8), s(60), p(300, 10)]).credited, 90);
        // edit 4 min after -> 240 inferred
        let t = c(vec![p(0, 8), s(60), e(300)]);
        assert_eq!((t.credited, t.inferred), (240, 240));
        // exactly at the boundaries
        assert_eq!(c(vec![p(0, 8), s(60), e(360)]).credited, 300);
        assert_eq!(c(vec![p(0, 8), s(60), e(361)]).credited, 0);
        assert_eq!(c(vec![e(0), e(120)]).credited, 120);
        assert_eq!(c(vec![e(0), e(121)]).credited, 0);
    }

    #[test]
    fn cline_double_stop_then_reply() {
        // taskui: say completion_result then ask completion_result: two stops.
        let t = c(vec![p(0, 8), s(500), s(501), e(600)]);
        assert_eq!((t.credited, t.inferred, t.agent_alone), (99, 99, 500));
        let t = c(vec![p(0, 8), s(500), s(501), p(560, 8)]);
        assert_eq!((t.credited, t.inferred), (59, 59));
    }

    #[test]
    fn busy_reprompt_then_stop_then_read() {
        let t = c(vec![p(0, 8), p(30, 8), s(100), e(150)]);
        // 15 (busy cap) + 50 reading
        assert_eq!((t.credited, t.inferred), (65, 50));
    }

    #[test]
    fn edits_during_run_then_double_stop() {
        let t = c(vec![p(0, 8), e(60), s(600), s(610), e(700)]);
        assert_eq!((t.credited, t.inferred, t.agent_alone), (60 + 90, 90, 540));
    }

    #[test]
    fn hermes_unfinished_turn_closed_before_next_prompt() {
        // Turn 1 never got a final reply: reader logs stop at last activity (200),
        // just before the next prompt at 260.
        let t = c(vec![p(0, 8), s(200), p(260, 8), s(400), e(450)]);
        assert_eq!((t.credited, t.agent_alone), (60 + 50, 200 + 140));
    }

    #[test]
    fn several_real_runs_each_earn_reading() {
        let mut evs = Vec::new();
        let mut t = 0;
        for _ in 0..5 {
            evs.push(p(t, 30));
            evs.push(s(t + 300));
            evs.push(e(t + 400));
            t += 1000;
        }
        let r = c(evs.clone());
        assert_eq!((r.credited, r.inferred), (500, 500));
        assert_eq!(
            explain(&evs, Rules::default())
                .iter()
                .map(|w| w.earned)
                .sum::<i64>(),
            500
        );
    }
}
