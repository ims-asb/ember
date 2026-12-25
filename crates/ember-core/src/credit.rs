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
//!    can claim the time it takes to type: [`Rules::typing_base`] plus its length at
//!    your own typing pace, never less than [`Rules::busy_prompt_floor`] and never
//!    more than [`Rules::busy_prompt_cap`]. The pace is learned from this project's
//!    earlier prompts in the log (see [`Rules::typing_start_ms`]), so anyone with the
//!    same log gets the same number. The same estimate counts when your last action
//!    was over [`Rules::heartbeat_gap`] ago but within [`Rules::typing_window`]: the
//!    wait was not work we can see, typing the prompt was. Generic prompts, prompts
//!    no person typed and pasted ones get no estimate, only the floor, and nothing
//!    after a long gap. What typing time adds on top of that floor comes out of
//!    an allowance of [`Rules::typing_allowance`] a project. Hand work (rule 8 says
//!    what counts) fills it up again, at most once in [`Rules::typing_refill_gap`],
//!    and so does a break of [`Rules::typing_break`]; until then busy prompts are
//!    back to the floor. Someone steering an AI does hand work now and then, a loop
//!    of prompts never does. Prompts after an agent stop, an edit or a test keep full
//!    credit.
//! 7. At most one commit per project per [`Rules::commit_gap`] earns credit. Later
//!    ones still count as presence but earn 0.
//! 8. After [`Rules::prompt_streak_len`] prompts in a row with no edit, test or commit
//!    between them, each further prompt can claim at most [`Rules::prompt_streak_cap`],
//!    or its typing time when it was sent while the agent was running (rule 6).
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
//!     stretch starts from your last action anywhere. The same goes for two AI
//!     sessions in one project: when you come back to one that finished, only the
//!     time since your last action in any of them can count, by rule 3. The other
//!     limits stay per project, so more sessions never earn more.
//! 12. Time moved to another project (`ember move`) is worked out under the
//!     project it was logged in, then counted for the one it was moved to.
//! 13. While you use the keyboard or mouse with a terminal, editor or AI app in
//!     front ([`EventKind::Active`]), that time counts even where rules 2 to 8 give
//!     less: reading for longer than the reply window, coding by hand, one prompt
//!     after another. It only adds seconds no other rule counted. Something that
//!     moves the mouse looks the same, so it stops [`Rules::active_reach`] after
//!     your last action or the agent's last stop, and after
//!     [`Rules::active_allowance`] of it with no hand work (rule 8 says what
//!     counts) or a break of [`Rules::typing_break`]. It is not an action: it
//!     starts nothing and lifts no other rule's limit.
//! 14. In an art app you chose (`ember apps`, [`is_art_tool`]) there are no
//!     prompts or commits, so the same keyboard and mouse use counts with no
//!     action near it. After [`Rules::art_allowance`] of it with no break of
//!     [`Rules::art_break`] it stops until you take one.
//! 15. A prompt sent from your phone ([`PromptStats::phone`]) after the agent
//!     finished counts at least [`Rules::phone_read`] plus
//!     [`Rules::prompt_secs_per_word`] a word, at most [`Rules::phone_cap`], also
//!     when you came back later than the reply window or rule 8 gives less:
//!     nobody can see you read on a phone, and there is no hand work to do there.
//!     What this adds is limited to [`Rules::phone_allowance`] a project until
//!     some hand work or a break of [`Rules::typing_break`]. A generic prompt gets
//!     nothing from it.

use std::collections::BTreeMap;

use crate::event::{is_art_tool, Event, EventKind, PromptStats};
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
    /// The most a prompt sent while the agent runs can claim as typing time.
    pub busy_prompt_cap: i64,
    /// What it can always claim after a short gap, however little was typed.
    pub busy_prompt_floor: i64,
    /// Seconds to think of a prompt and start typing it.
    pub typing_base: i64,
    /// A prompt sent while the agent runs still earns its typing time when your
    /// last action was at most this long ago. Later than that, the run's end was
    /// probably missed.
    pub typing_window: i64,
    /// Seconds of typing time a project can earn beyond what the gap and
    /// `busy_prompt_floor` give, until some hand work (the kind that starts the
    /// prompt streak again) or a break of `typing_break` fills it up again.
    /// This is what bounds a script that only sends prompts.
    pub typing_allowance: i64,
    /// Hand work fills it at most once in this many seconds.
    pub typing_refill_gap: i64,
    pub typing_break: i64,
    /// The typing pace a project starts with, in milliseconds a character (300 is
    /// 40 words a minute). Each prompt whose gap looks like typing moves it: a
    /// quarter of the way when you were faster, an eighth when you were slower,
    /// because a gap can hide a pause but not extra speed.
    pub typing_start_ms: i64,
    /// The pace never goes outside these: 100 and 25 words a minute.
    pub typing_fastest_ms: i64,
    pub typing_slowest_ms: i64,
    /// Anything quicker than this many milliseconds a character (150 words a
    /// minute) was pasted.
    pub paste_ms: i64,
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
    /// The most one [`EventKind::Active`] event can speak for.
    pub active_span: i64,
    /// Active time counts until this long after your last action in the project,
    /// or after the agent finished.
    pub active_reach: i64,
    /// What active time can add to a project before some hand work, or a break
    /// of `typing_break`, is needed again.
    pub active_allowance: i64,
    /// Rule 14: art app time that counts before a break is needed.
    pub art_allowance: i64,
    /// Rule 14: how long a pause has to be to count as that break.
    pub art_break: i64,
    /// Rule 15: reading time a prompt from a phone gets, before its words. Half of
    /// `prompt_read_base`: after a long gap nothing says you read for longer.
    pub phone_read: i64,
    /// Rule 15: the most a prompt from a phone can claim by it.
    pub phone_cap: i64,
    /// Rule 15: what phone prompts can add to a project beyond the other rules
    /// before some hand work, or a break of `typing_break`, is needed.
    pub phone_allowance: i64,
}

impl Run {
    /// Where the part of a turn that the agent spends alone begins now, for a
    /// turn that began at `start`: after `last_human` and the last wait.
    fn alone_since(&self, start: i64, last_human: Option<i64>) -> i64 {
        start
            .max(last_human.unwrap_or(start))
            .max(self.alone_from.unwrap_or(start))
    }

    /// Forget the turn that was running.
    fn forget_turn(&mut self) {
        self.resumed = None;
        self.alone.clear();
        self.alone_from = None;
    }
}

impl<'a> ProjectState<'a> {
    /// Set `agent_started` and `last_stop` for your action at `ts`: a prompt to
    /// a session, or (`None`) an edit, test or commit.
    fn look(&mut self, ts: i64, prompted: Option<Session<'a>>) {
        let shared = self.runs.get(&None).and_then(|r| r.started);
        let busy = || {
            let mut live = self
                .runs
                .iter()
                .filter(|(s, r)| s.is_none() || ts.saturating_sub(r.seen) <= RUN_STALE);
            live.find_map(|(_, r)| r.started)
        };
        let run = prompted.and_then(|s| self.runs.get(&s));
        (self.agent_started, self.last_stop) = match (prompted, run) {
            (Some(_), Some(run)) if run.started.is_some() => (run.started, self.any_stop),
            // Back to a session that finished. If you prompted another one
            // since, you can only have been reading this one after that.
            (Some(Some(_)), Some(run)) if self.last_was_prompt && run.stopped.is_some() => {
                (None, run.stopped.max(self.last_human))
            }
            (Some(_), Some(_)) => (None, self.any_stop),
            // One of them finished since your last action.
            (None, _) if shared.is_none() && self.any_stop >= self.last_human => {
                (None, self.any_stop)
            }
            _ => (busy(), self.any_stop),
        };
    }

    /// The session you prompt now.
    fn run(&mut self, session: Session<'a>) -> &mut Run {
        if self.runs.len() >= MAX_RUNS && !self.runs.contains_key(&session) {
            let oldest = self.runs.iter().min_by_key(|(_, r)| r.seen);
            if let Some(oldest) = oldest.map(|(s, _)| *s) {
                self.runs.remove(&oldest);
            }
        }
        self.runs.entry(session).or_default()
    }
}

/// A stretch an agent worked in, before your own time is taken out.
struct Worked {
    start: i64,
    end: i64,
    owner: String,
    tool: String,
}

/// The time agents in separate sessions worked while you did not: every second
/// once, however many of them ran, and none that you got credit for.
fn alone_spans(mut worked: Vec<Worked>, yours: &[crate::blocks::Span]) -> Vec<crate::blocks::Span> {
    use crate::blocks::{BlockKind, Span};
    worked.sort_by(|a, b| (&a.owner, a.start, a.end).cmp(&(&b.owner, b.start, b.end)));
    let mut credited: BTreeMap<&str, Vec<(i64, i64)>> = BTreeMap::new();
    for s in yours.iter().filter(|s| s.kind.is_credited()) {
        let of = credited.entry(s.project.as_str()).or_default();
        of.push((s.start, s.end));
    }
    credited.values_mut().for_each(|c| c.sort_unstable());
    let mut out = Vec::new();
    // How far this project is done, and which of your stretches come next.
    let (mut owner, mut done, mut next) = (String::new(), i64::MIN, 0);
    for w in worked {
        if w.owner != owner {
            (owner, done, next) = (w.owner.clone(), i64::MIN, 0);
        }
        let yours = credited.get(owner.as_str()).map_or(&[][..], Vec::as_slice);
        let mut push = |start: i64, end: i64| {
            if end > start {
                out.push(Span {
                    start,
                    end,
                    project: w.owner.clone(),
                    tool: w.tool.clone(),
                    kind: BlockKind::Agent,
                });
            }
        };
        let mut from = w.start.max(done);
        while let Some(&(a, b)) = yours.get(next).filter(|(a, _)| *a < w.end) {
            push(from, a.min(w.end));
            from = from.max(b);
            if b > w.end {
                break;
            }
            next += 1;
        }
        push(from, w.end);
        done = done.max(from).max(w.end);
    }
    out
}

/// One [`EventKind::Active`] event, or a part of it.
#[derive(Clone)]
struct Active<'a> {
    start: i64,
    end: i64,
    /// The project it was logged under, which its limits follow.
    project: &'a str,
    owner: String,
    tool: &'a str,
    /// Whether the allowance starts again here.
    rested: bool,
}

/// Rule 13: the parts of `active` (in time order) that `spans` doesn't have yet,
/// and whether each one counts. No second comes back twice.
fn active_pieces<'a>(
    active: Vec<Active<'a>>,
    spans: &[crate::blocks::Span],
    mut budgets: BTreeMap<&'a str, Option<i64>>,
    rules: &Rules,
) -> Vec<(Active<'a>, bool)> {
    if active.is_empty() {
        return Vec::new();
    }
    let credited = spans.iter().filter(|s| s.kind.is_credited());
    let taken = crate::intervals::merge(credited.map(|s| (s.start, s.end)).collect());
    let mut used: BTreeMap<&str, i64> = BTreeMap::new();
    let mut out = Vec::new();
    // How far the clock is done, and which of `taken` comes next.
    let (mut done, mut next) = (i64::MIN, 0);
    for a in active {
        let used = used.entry(a.project).or_default();
        if a.rested {
            *used = 0;
        }
        let mut from = a.start.max(done);
        done = done.max(a.end);
        while from < a.end {
            while taken.get(next).is_some_and(|t| t.1 <= from) {
                next += 1;
            }
            let (start, end) = taken.get(next).copied().unwrap_or((a.end, a.end));
            let to = start.min(a.end);
            if to > from {
                let budget = budgets.entry(a.project).or_default();
                let left = (rules.active_allowance - *used)
                    .min(budget.unwrap_or(i64::MAX))
                    .clamp(0, to - from);
                *used += left;
                if let Some(b) = budget {
                    *b -= left;
                }
                let part = |start, end| Active {
                    start,
                    end,
                    ..a.clone()
                };
                if left > 0 {
                    out.push((part(from, from + left), true));
                }
                if from + left < to {
                    out.push((part(from + left, to), false));
                }
            }
            from = to.max(end);
        }
    }
    out
}

/// Count one piece of rules 13 and 14, or note that it went uncounted.
fn add_piece(
    piece: Active,
    reason: Reason,
    spans: &mut Vec<crate::blocks::Span>,
    totals: &mut BTreeMap<String, ProjectTotals>,
    by_tool: &mut BTreeMap<String, i64>,
    whys: &mut Option<&mut Vec<Why>>,
) {
    let secs = piece.end - piece.start;
    let earned = matches!(reason, Reason::Active | Reason::Art);
    if earned {
        let total = totals.entry(piece.owner.clone()).or_default();
        total.credited = total.credited.saturating_add(secs);
        *by_tool.entry(piece.tool.to_string()).or_default() += secs;
        spans.push(crate::blocks::Span {
            start: piece.start,
            end: piece.end,
            project: piece.owner.clone(),
            tool: piece.tool.to_string(),
            kind: crate::blocks::BlockKind::Human,
        });
    }
    if let Some(w) = whys.as_deref_mut() {
        w.push(Why {
            ts: piece.end,
            project: piece.owner,
            tool: piece.tool.to_string(),
            action: "active",
            earned: if earned { secs } else { 0 },
            uncapped: secs,
            reason,
            inferred: false,
        });
    }
}

/// Take the time you got credit for out of the agent's time alone.
fn cut_alone(spans: &mut Vec<crate::blocks::Span>, totals: &mut BTreeMap<String, ProjectTotals>) {
    use crate::blocks::{BlockKind, Span};
    let (alone, yours): (Vec<Span>, Vec<Span>) =
        spans.drain(..).partition(|s| s.kind == BlockKind::Agent);
    let secs = |v: &[Span]| {
        let mut by: BTreeMap<String, i64> = BTreeMap::new();
        for s in v {
            *by.entry(s.project.clone()).or_default() += s.end - s.start;
        }
        by
    };
    let before = secs(&alone);
    let alone = alone.into_iter().map(|s| Worked {
        start: s.start,
        end: s.end,
        owner: s.project,
        tool: s.tool,
    });
    let alone = alone_spans(alone.collect(), &yours);
    let after = secs(&alone);
    for (project, secs) in before {
        if let Some(t) = totals.get_mut(&project) {
            t.agent_alone -= secs - after.get(&project).copied().unwrap_or(0);
        }
    }
    *spans = yours;
    spans.extend(alone);
}

/// Put the reasons in time order, and don't let one say that time was a break or
/// was held back when active time counted it.
fn settle_whys(whys: &mut [Why], rules: &Rules) {
    whys.sort_by_key(|w| w.ts);
    let mut counted: BTreeMap<String, Vec<(i64, i64)>> = BTreeMap::new();
    let counts = |w: &&Why| matches!(w.reason, Reason::Active | Reason::Art);
    for w in whys.iter().filter(counts) {
        let of = counted.entry(w.project.clone()).or_default();
        of.push((w.ts - w.earned, w.ts));
    }
    for w in whys.iter_mut().filter(|w| w.action != "active") {
        let Some(counted) = counted.get(&w.project) else {
            continue;
        };
        let (len, is_break) = match w.reason {
            Reason::Break(gap) => (gap, true),
            _ => (w.uncapped, false),
        };
        let (from, to) = (w.ts.saturating_sub(len), w.ts.saturating_sub(w.earned));
        let first = counted.partition_point(|(_, end)| *end <= from);
        let inside = counted[first..].iter().take_while(|(start, _)| *start < to);
        let (mut secs, mut last) = (0, from);
        for (start, end) in inside {
            secs += end.min(&to) - start.max(&from);
            last = *end;
        }
        if secs == 0 {
            continue;
        }
        if is_break {
            let gap = w.ts - last;
            w.reason = if gap > rules.heartbeat_gap {
                Reason::Break(gap)
            } else {
                Reason::Working
            };
        } else {
            w.uncapped -= secs;
            if w.uncapped <= w.earned {
                w.reason = Reason::Working;
            }
        }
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
            busy_prompt_cap: 60,
            busy_prompt_floor: 15,
            typing_base: 10,
            typing_window: 1_800,
            typing_allowance: 600,
            typing_refill_gap: 3_600,
            typing_break: 4 * 3_600,
            typing_start_ms: 300,
            typing_fastest_ms: 120,
            typing_slowest_ms: 480,
            paste_ms: 80,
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
            active_span: 180,
            active_reach: 1_800,
            active_allowance: 2 * 3_600,
            art_allowance: 3 * 3_600,
            art_break: 10 * 60,
            phone_read: 30,
            phone_cap: 120,
            phone_allowance: 3_600,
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

/// One AI session in a project. Events that don't name one share `None`.
type Session<'a> = Option<(&'a str, u32)>;

/// What is known of one session's turns.
#[derive(Default)]
struct Run {
    started: Option<i64>,
    stopped: Option<i64>,
    /// When the agent went on by itself after its last stop (a background job
    /// finished, for one). Only AI-alone time uses this, never credit.
    resumed: Option<i64>,
    /// Parts of the running turn already known to be the agent alone, and
    /// where the next part begins. A turn has more than one part when the
    /// agent had to wait for you in between.
    alone: Vec<(i64, i64)>,
    alone_from: Option<i64>,
    /// The last sign of it.
    seen: i64,
}

/// A session with no sign of life for this long no longer makes the agent look
/// busy to the others: it was probably killed.
const RUN_STALE: i64 = 1_800;
/// Only this many sessions are remembered in a project at once.
const MAX_RUNS: usize = 32;

#[derive(Default)]
struct ProjectState<'a> {
    last_human: Option<i64>,
    /// Your first action.
    first_human: Option<i64>,
    /// Whether there was hand work or a long break since the last active time.
    rested: bool,
    /// Whether the agent is busy and when it last stopped, as far as it matters
    /// for the action being worked out (see [`ProjectState::look`]).
    agent_started: Option<i64>,
    last_stop: Option<i64>,
    runs: BTreeMap<Session<'a>, Run>,
    /// The last stop in any session.
    any_stop: Option<i64>,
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
    /// The typing pace learned so far, in milliseconds a character.
    typing_ms: Option<i64>,
    /// Seconds used of [`Rules::typing_allowance`].
    typing_used: i64,
    /// When the allowance now in use was first used.
    typing_since: Option<i64>,
    /// Whether there was hand work since then.
    worked: bool,
    /// Seconds used of [`Rules::phone_allowance`].
    phone_used: i64,
}

/// Characters a word that count as typed. Longer "words" are links, paths and
/// other things people paste.
const MAX_CHARS_PER_WORD: i64 = 12;

/// Fewest characters a prompt needs to say anything about typing pace.
const MIN_CHARS_FOR_PACE: i64 = 40;

fn typed_chars(p: &PromptStats) -> i64 {
    i64::from(p.chars).min(i64::from(p.words) * MAX_CHARS_PER_WORD)
}

/// Whether a person can have typed all of `p` in the `gap` seconds before it.
fn was_typed(p: &PromptStats, gap: i64, rules: &Rules) -> bool {
    !p.headless && i64::from(p.chars) * rules.paste_ms <= gap.saturating_mul(1_000)
}

impl ProjectState<'_> {
    /// Rule 6: seconds it took to type `p`, sent `gap` seconds after your last
    /// action, or `None` when nothing says a person typed it.
    fn typing_time(&self, p: &PromptStats, gap: i64, rules: &Rules) -> Option<i64> {
        if p.generic || !was_typed(p, gap, rules) {
            return None;
        }
        let pace = self.typing_ms.unwrap_or(rules.typing_start_ms);
        let secs = rules.typing_base + typed_chars(p) * pace / 1_000;
        Some(secs.min(rules.busy_prompt_cap))
    }

    /// Learn from a prompt sent `gap` seconds after your last action. A gap too
    /// long to be only typing says nothing about pace.
    fn learn_typing(&mut self, p: &PromptStats, gap: i64, rules: &Rules) {
        let chars = typed_chars(p);
        if p.generic
            || p.phone // another keyboard
            || chars < MIN_CHARS_FOR_PACE
            || !(0..=rules.heartbeat_gap).contains(&gap)
            || !was_typed(p, gap, rules)
        {
            return;
        }
        let seen = (gap - rules.typing_base).max(0) * 1_000 / chars;
        if seen > rules.typing_slowest_ms {
            return;
        }
        let seen = seen.max(rules.typing_fastest_ms);
        let pace = self.typing_ms.unwrap_or(rules.typing_start_ms);
        let step = if seen < pace { 4 } else { 8 };
        self.typing_ms = Some(pace + (seen - pace) / step);
    }
}

/// Whether `e` is hand work: an edit, test or commit that isn't a token one. A
/// token one is an edit with no diffstat, too small to count or repeating
/// `last_edit`, the diffstat before it, a test run with no duration and no
/// changed files, or a commit that reports nothing changed.
fn is_hand_work(e: &Event, last_edit: Option<crate::event::DiffStat>, rules: &Rules) -> bool {
    match e.kind {
        EventKind::HumanEdit => e
            .diff
            .is_some_and(|d| d.lines() >= rules.streak_reset_lines && last_edit != Some(d)),
        EventKind::TestRun => e.diff.is_some_and(|d| d.secs > 0 || d.files > 0),
        EventKind::Commit => e.diff.is_none_or(|d| d.lines() > 0 || d.files > 0),
        _ => false,
    }
}

/// The typing time (rule 6) each prompt in `events` earned from its project's
/// allowance, as (time, seconds). Nothing when any of the events is hand work.
pub(crate) fn typing_without_work<E: Filing>(events: &[E], rules: Rules) -> Vec<(i64, i64)> {
    if events.iter().any(|f| is_hand_work(f.event(), None, &rules)) {
        return Vec::new();
    }
    let none = Rules {
        typing_allowance: 0,
        ..rules
    };
    explain(events, rules)
        .iter()
        .zip(explain(events, none))
        .map(|(with, without)| (with.ts, with.earned - without.earned))
        .filter(|(_, secs)| *secs > 0)
        .collect()
}

/// The time rule 13 added for `project`, as merged intervals.
pub(crate) fn active_time<E: Filing>(events: &[E], project: &str, rules: Rules) -> Vec<(i64, i64)> {
    earned_by(events, project, rules, |w| w.reason == Reason::Active)
}

/// The time test runs earned for `project`, browser ticks left out.
pub(crate) fn test_time<E: Filing>(events: &[E], project: &str, rules: Rules) -> Vec<(i64, i64)> {
    earned_by(events, project, rules, |w| {
        w.action == "test" && crate::event::base_tool(&w.tool) != "browser"
    })
}

fn earned_by<E: Filing>(
    events: &[E],
    project: &str,
    rules: Rules,
    which: impl Fn(&Why) -> bool,
) -> Vec<(i64, i64)> {
    let pieces = explain(events, rules)
        .into_iter()
        .filter(|w| w.earned > 0 && w.project == project && which(w))
        .map(|w| (w.ts - w.earned, w.ts))
        .collect();
    crate::intervals::merge(pieces)
}

/// The time rule 14 counted for `project`, as merged intervals.
pub(crate) fn art_time<E: Filing>(events: &[E], project: &str, rules: Rules) -> Vec<(i64, i64)> {
    let pieces = explain(events, rules)
        .into_iter()
        .filter(|w| w.reason == Reason::Art && w.project == project)
        .map(|w| (w.ts - w.earned, w.ts))
        .collect();
    crate::intervals::merge(pieces)
}

/// The time prompts from a phone earned for `project`, as merged intervals. With
/// `late`, only those that rule 15 gave more than the other rules do.
pub(crate) fn phone_time<E: Filing>(
    events: &[E],
    project: &str,
    rules: Rules,
    late: bool,
) -> Vec<(i64, i64)> {
    earned_by(events, project, rules, |w| {
        w.action == PHONE && (!late || w.reason == Reason::Phone)
    })
}

/// When there was hand work in `events` (rule 8 says what counts).
pub(crate) fn hand_work_times(events: &[Event], rules: &Rules) -> Vec<i64> {
    events
        .iter()
        .filter(|e| is_hand_work(e, None, rules))
        .map(|e| e.ts)
        .collect()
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
    /// Rule 6: a prompt sent while the AI was still busy earned its typing time.
    Busy,
    /// Rule 6: the same, but the project's typing allowance is used up.
    TypingSpent,
    /// Rule 8: one prompt after another with no hand work between.
    Streak,
    /// Rule 9: an edit that changed nothing. It is ignored.
    EmptyEdit,
    /// Rule 10: a long run of edits nobody measured.
    Blind,
    /// Rule 7: another commit too soon after the last one.
    CommitTooSoon,
    /// Rule 13: you were using the keyboard or mouse in a work app.
    Active,
    /// Rule 13: the same, but too long with no hand work.
    ActiveSpent,
    /// Rule 14: you were using the keyboard or mouse in an art app you chose.
    Art,
    /// Rule 14: the same, but too long without a break.
    ArtSpent,
    /// Rule 15: a prompt from your phone, read and typed after the AI finished.
    Phone,
}

/// What one human action earned and why, for `explain`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Why {
    pub ts: i64,
    pub project: String,
    pub tool: String,
    /// "prompt", "phone" (a prompt sent from one), "edit", "test", "commit",
    /// "chat" (a web chat tick) or "active"
    /// (rule 13, which is not an action).
    pub action: &'static str,
    /// Seconds it earned.
    pub earned: i64,
    /// Seconds it would have earned with no cap (rules 3, 5 to 8, 10). Typing
    /// time after a long gap (rule 6) is not capped: the gap alone earns nothing.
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

/// [`Why::action`] of a prompt sent from a phone.
pub const PHONE: &str = "phone";

fn action_name(kind: &EventKind) -> &'static str {
    match kind {
        EventKind::Prompt(p) if p.phone => PHONE,
        EventKind::Prompt(_) => "prompt",
        EventKind::HumanEdit => "edit",
        EventKind::TestRun => "test",
        EventKind::Commit => "commit",
        EventKind::Active { .. } => "active",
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
    let mut worked: Vec<Worked> = Vec::new();
    let mut active: Vec<Active> = Vec::new();
    // Rule 14, and when the art app time so far ends.
    let mut art: Vec<Active> = Vec::new();
    let mut art_until: Option<i64> = None;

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
        let session: Session = e.session.map(|s| (e.tool.as_str(), s));

        match &e.kind {
            EventKind::AgentStop => {
                let last_human = state.last_human;
                let Some(run) = state.runs.get_mut(&session) else {
                    continue;
                };
                run.seen = e.ts;
                let started = run.started.take();
                if let Some(start) = started.or(run.resumed) {
                    // Count only the stretch after your last action as agent-alone,
                    // and at most the last day of it: a turn left waiting overnight
                    // must not make a block longer than the server takes.
                    // With more sessions, your last action may have been in another
                    // one, so your time is taken out at the end instead.
                    let since = run.alone_since(start, last_human.filter(|_| session.is_none()));
                    run.alone.push((since, e.ts));
                    let parts = run.alone.len();
                    let earliest = e.ts.saturating_sub(crate::blocks::MAX_BLOCK_SECS);
                    for (i, (from, to)) in run.alone.drain(..).enumerate() {
                        let from = from.max(earliest);
                        if to <= from {
                            continue;
                        }
                        // The parts before a wait were saved before it was known
                        // what you did next, so they need the same.
                        if session.is_some() || i + 1 < parts {
                            worked.push(Worked {
                                start: from,
                                end: to,
                                owner: owner.to_string(),
                                tool: e.tool.clone(),
                            });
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
                run.forget_turn();
                if started.is_some() {
                    run.stopped = Some(e.ts);
                    state.any_stop = Some(e.ts);
                } else if run
                    .stopped
                    .is_some_and(|stop| last_human.is_none_or(|h| stop >= h))
                {
                    // A second stop for the same run (some tools log a result
                    // and then a wait for input): the later one counts.
                    run.stopped = Some(e.ts);
                    state.any_stop = Some(e.ts);
                }
                // Any other stop had no run before it: nothing was started,
                // so it unlocks no reading credit (rule 3).
                continue;
            }
            EventKind::AgentTool => {
                // `secs` is how long the agent waited for you to allow it.
                let waited = e.diff.map_or(0, |d| i64::from(d.secs));
                let last_human = state.last_human.filter(|_| session.is_none());
                let Some(run) = state.runs.get_mut(&session) else {
                    continue;
                };
                run.seen = e.ts;
                match run.started.or(run.resumed) {
                    Some(start) if waited > 0 => {
                        let since = run.alone_since(start, last_human);
                        run.alone.push((since, e.ts.saturating_sub(waited)));
                        run.alone_from = Some(e.ts);
                    }
                    Some(_) => {}
                    None if run.stopped.is_some() => run.resumed = Some(e.ts),
                    None => {}
                }
                continue;
            }
            EventKind::Active { secs } if is_art_tool(&e.tool) => {
                let start = e.ts.saturating_sub(i64::from(*secs).min(rules.active_span));
                art.push(Active {
                    start,
                    end: e.ts,
                    // One allowance for all art apps, whatever their projects.
                    project: "",
                    owner: owner.to_string(),
                    tool: e.tool.as_str(),
                    rested: art_until.is_some_and(|t| start.saturating_sub(t) >= rules.art_break),
                });
                art_until = art_until.max(Some(e.ts));
                continue;
            }
            EventKind::Active { secs } => {
                // Rule 13. What it adds is worked out at the end, once all that
                // the other rules count is known.
                let (Some(first), Some(last)) = (state.first_human, state.last_human) else {
                    continue;
                };
                let reach = last.max(state.any_stop.unwrap_or(last));
                if e.ts.saturating_sub(reach) > rules.active_reach {
                    continue;
                }
                let secs = i64::from(*secs).min(rules.active_span);
                // Before you turned to this project, you were in another one.
                let elsewhere = last_human_anywhere.filter(|t| *t > last);
                active.push(Active {
                    start: e
                        .ts
                        .saturating_sub(secs)
                        .max(first)
                        .max(elsewhere.unwrap_or(first)),
                    end: e.ts,
                    project: e.project.as_str(),
                    owner: owner.to_string(),
                    tool: e.tool.as_str(),
                    rested: std::mem::take(&mut state.rested),
                });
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
        let prompted = matches!(e.kind, EventKind::Prompt(_)).then_some(session);
        state.look(e.ts, prompted);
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

        // How long this prompt took to type, and what it says about your pace.
        // Only earlier prompts set the pace it is judged by.
        let mut typing = None;
        // What it earns with no typing time at all, whether the gap is too long
        // to count, and whether the allowance (not the typing) set the limit.
        let (mut plain, mut waited, mut spent) = (0, false, false);
        if let (EventKind::Prompt(p), Some(prev)) = (&e.kind, state.last_human) {
            let gap = e.ts.saturating_sub(clamp_from(prev, last_human_anywhere));
            let refill = state.worked
                && state
                    .typing_since
                    .is_some_and(|t| e.ts.saturating_sub(t) >= rules.typing_refill_gap);
            if refill || e.ts.saturating_sub(prev) >= rules.typing_break {
                state.typing_used = 0;
                state.typing_since = None;
            }
            waited = gap > rules.heartbeat_gap;
            if !waited {
                plain = gap.clamp(0, rules.busy_prompt_floor);
            }
            let most = plain + (rules.typing_allowance - state.typing_used).max(0);
            typing = state.typing_time(p, gap, &rules);
            spent = typing.is_some_and(|secs| secs.min(gap) > most);
            typing = typing.map(|secs| secs.min(most));
            state.learn_typing(p, gap, &rules);
            // Rule 6: too long since your last action to count the whole gap, but
            // the agent was running and you did type this.
            if state.agent_started.is_some() && waited && gap <= rules.typing_window {
                if let Some(secs) = typing {
                    if secs > 0 {
                        earned = secs;
                        reason = Reason::Busy;
                    }
                }
            }
        }

        // What the gap alone would earn, before any cap below.
        let mut uncapped = if reason == Reason::ReadCap {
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

        let mut phoned = false;
        if let EventKind::Prompt(stats) = &e.kind {
            total.prompts += 1;
            let mut streak_cap = rules.prompt_streak_cap;
            let streak = state.prompt_streak >= rules.prompt_streak_len;
            let busy = state.agent_started.is_some();
            if busy {
                // Rule 6: capped at its typing time, floor included.
                let typing = typing.unwrap_or(0).max(rules.busy_prompt_floor);
                if state.last_was_prompt {
                    cap_at(&mut earned, typing, Reason::Busy);
                }
                streak_cap = streak_cap.max(typing);
            }
            if streak {
                cap_at(&mut earned, streak_cap, Reason::Streak); // Rule 8
            }
            state.prompt_streak = state.prompt_streak.saturating_add(1);
            if stats.generic {
                total.generic_prompts += 1;
                cap_at(&mut earned, rules.generic_cap, Reason::Generic); // Rule 5
            }
            if busy && (streak || waited || state.last_was_prompt) {
                let extra = (earned - plain).max(0);
                if extra > 0 && state.typing_since.is_none() {
                    state.typing_since = Some(e.ts);
                    state.worked = false;
                }
                state.typing_used += extra;
            } else {
                spent = false;
            }
            // Rule 15: from your phone, however long after the agent finished.
            if state
                .last_human
                .is_some_and(|t| e.ts.saturating_sub(t) >= rules.typing_break)
            {
                state.phone_used = 0;
            }
            if let (true, Some(stop), Some(_)) = (
                stats.phone && !stats.generic && !stats.headless && !busy,
                state.last_stop.filter(|_| stopped_since_last_action),
                state.last_human,
            ) {
                let gap = e.ts.saturating_sub(clamp_from(stop, last_human_anywhere));
                let cap = rules.phone_read + rules.prompt_secs_per_word * i64::from(stats.words);
                let left = (rules.phone_allowance - state.phone_used).max(0);
                let extra = (gap.min(cap).min(rules.phone_cap) - earned).min(left);
                if extra > 0 {
                    earned += extra;
                    state.phone_used += extra;
                    uncapped = uncapped.max(earned);
                    inferred = true;
                    phoned = true;
                }
            }
            // A new prompt while the agent still "runs" means its stop was never seen
            // (for example you interrupted it). We don't know how long it really ran,
            // so that run adds no agent-alone time rather than a guess.
            let run = state.run(session);
            run.started = Some(e.ts);
            run.seen = e.ts;
            run.forget_turn();
        }

        if is_hand_work(e, state.last_edit_diff, &rules) {
            state.prompt_streak = 0;
            state.worked = true;
            state.rested = true;
            state.phone_used = 0;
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

        if phoned {
            reason = Reason::Phone;
        }
        if spent && reason == Reason::Busy {
            reason = Reason::TypingSpent;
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
        state.rested |= state
            .last_human
            .is_some_and(|t| e.ts.saturating_sub(t) >= rules.typing_break);
        state.first_human.get_or_insert(e.ts);
        state.last_human = Some(e.ts);
        state.last_was_prompt = matches!(e.kind, EventKind::Prompt(_));
        last_human_anywhere = Some(e.ts);
    }

    let had_active = !active.is_empty() || !art.is_empty();
    let budgets = states.iter().map(|(p, s)| (*p, s.budget)).collect();
    for (piece, earned) in active_pieces(active, spans, budgets, &rules) {
        let reason = if earned {
            Reason::Active
        } else {
            Reason::ActiveSpent
        };
        add_piece(piece, reason, spans, &mut totals, &mut by_tool, &mut whys);
    }
    // After rule 13, so the two can't count one second twice.
    let art_rules = Rules {
        active_allowance: rules.art_allowance,
        ..rules
    };
    for (piece, earned) in active_pieces(art, spans, BTreeMap::new(), &art_rules) {
        let reason = if earned {
            Reason::Art
        } else {
            Reason::ArtSpent
        };
        add_piece(piece, reason, spans, &mut totals, &mut by_tool, &mut whys);
    }
    if had_active {
        cut_alone(spans, &mut totals);
        if let Some(w) = whys {
            settle_whys(w, &rules);
        }
    }

    for span in alone_spans(worked, spans) {
        let total = totals.entry(span.project.clone()).or_default();
        total.agent_alone = total.agent_alone.saturating_add(span.end - span.start);
        spans.push(span);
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
            session: None,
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
                phone: false,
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
                phone: false,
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

    fn from_phone(ts: i64, words: u32) -> Event {
        ev(
            ts,
            "a",
            EventKind::Prompt(PromptStats {
                chars: words * 5,
                words,
                phone: true,
                ..Default::default()
            }),
        )
    }

    /// `n` turns, each answered by `next` ten minutes after the agent finished.
    fn late_answers(n: i64, next: impl Fn(i64) -> Event) -> Vec<Event> {
        let mut events = vec![prompt(0, "a")];
        for i in 1..=n {
            events.push(stop(i * 700 - 600, "a"));
            events.push(next(i * 700));
        }
        events
    }

    #[test]
    fn a_late_prompt_from_a_phone_counts_reading_and_typing() {
        // At the computer, ten minutes later was a break.
        assert_eq!(run(late_answers(1, |t| prompt(t, "a")))["a"].credited, 0);
        let whys = explain(&late_answers(1, |t| from_phone(t, 10)), Rules::default());
        assert_eq!(
            (whys[1].earned, whys[1].reason, whys[1].action),
            (30 + 30, Reason::Phone, PHONE)
        );
        assert!(whys[1].inferred);
        // Never more than two minutes, or than there was since the agent stopped.
        let t = run(late_answers(1, |t| from_phone(t, 200)));
        assert_eq!((t["a"].credited, t["a"].agent_alone), (120, 100));
        let quick = vec![prompt(0, "a"), stop(100, "a"), from_phone(140, 10)];
        assert_eq!(run(quick)["a"].credited, 40);
        // Prompts from a phone in a row are not held back like others.
        let t = run(late_answers(10, |t| from_phone(t, 10)));
        assert_eq!(t["a"].credited, 10 * 60);
    }

    #[test]
    fn a_phone_prompt_counts_nothing_with_no_answer_to_read() {
        // The agent is still working: only the time to type it (rule 6).
        let busy = |p: Event| run(vec![prompt(0, "a"), p])["a"].credited;
        assert_eq!(busy(from_phone(600, 8)), busy(prompt(600, "a")));
        // Your first action, "continue", and a script earn nothing extra.
        assert!(!run(vec![stop(0, "a"), from_phone(600, 10)])
            .get("a")
            .is_some_and(|t| t.credited > 0));
        for (generic, headless) in [(true, false), (false, true)] {
            let events = late_answers(1, |t| {
                let mut e = from_phone(t, 3);
                if let EventKind::Prompt(p) = &mut e.kind {
                    (p.generic, p.headless) = (generic, headless);
                }
                e
            });
            assert_eq!(run(events)["a"].credited, 0);
        }
    }

    #[test]
    fn phone_time_runs_out_until_there_is_hand_work() {
        let limit = Rules::default().phone_allowance;
        let mut events = late_answers(60, |t| from_phone(t, 200));
        assert_eq!(run(events.clone())["a"].credited, limit);
        events.push(commit(60 * 700 + 10, "a"));
        let before = run(events.clone())["a"].credited;
        events.push(prompt(60 * 700 + 20, "a"));
        events.push(stop(60 * 700 + 100, "a"));
        events.push(from_phone(60 * 700 + 1_000, 200));
        assert_eq!(run(events)["a"].credited, before + 10 + 120);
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
                    phone: false,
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

    /// An event of session `session` of one tool.
    fn of(session: u32, e: Event) -> Event {
        Event {
            session: Some(session),
            ..e
        }
    }

    #[test]
    fn work_before_a_wait_is_not_also_yours() {
        // It waited 10 s for you to allow a command, and then you edited.
        let mut allowed = ev(100, "a", EventKind::AgentTool);
        allowed.diff = Some(crate::event::DiffStat {
            secs: 10,
            ..Default::default()
        });
        let events = [
            prompt(0, "a"),
            allowed,
            ev(110, "a", EventKind::HumanEdit),
            stop(300, "a"),
        ];
        let named = events.clone().map(|e| of(1, e));
        for log in [events, named] {
            let t = credit(&log, Rules::default())["a"];
            assert_eq!((t.credited, t.agent_alone), (110, 190));
        }
    }

    #[test]
    fn coming_back_to_one_of_two_sessions_counts() {
        let events = [
            of(1, prompt(0, "a")),
            of(2, prompt(30, "a")),
            of(1, stop(100, "a")),
            // You read what the first did while the second still works.
            of(1, prompt(140, "a")),
            of(2, stop(150, "a")),
            // Read since your last prompt, not since its stop.
            of(2, prompt(200, "a")),
            of(1, stop(400, "a")),
            of(2, stop(500, "a")),
        ];
        let t = credit(&events, Rules::default())["a"];
        // 15 s for opening the second while the first ran, then 40 s, then typing
        // time (rule 6), because rule 8 counts prompts in all sessions together.
        assert_eq!((t.credited, t.inferred), (15 + 40 + 22, 40 + 15));
        // Every second an agent worked, once, minus what you got.
        assert_eq!(t.agent_alone, 500 - 77);
        // Here one shared session gets the same.
        let shared: Vec<Event> = events
            .iter()
            .map(|e| Event {
                session: None,
                ..e.clone()
            })
            .collect();
        assert_eq!(
            credit(&shared, Rules::default())["a"].credited,
            15 + 40 + 22
        );
        // Both finished: you answer one, then the other.
        let both = |session: bool| {
            let log = [
                prompt(0, "a"),
                prompt(0, "a"),
                stop(200, "a"),
                stop(200, "a"),
            ];
            // A commit, so rule 8 stays out of it.
            let again = [
                ev(200, "a", EventKind::Commit),
                prompt(250, "a"),
                prompt(300, "a"),
            ];
            let events: Vec<Event> = log
                .into_iter()
                .chain(again)
                .enumerate()
                .map(|(i, e)| Event {
                    session: session.then_some([0, 1, 0, 1, 9, 0, 1][i]),
                    ..e
                })
                .collect();
            credit(&events, Rules::default())["a"].credited
        };
        assert_eq!((both(false), both(true)), (50 + 22, 50 + 50));
    }

    #[test]
    fn a_session_that_was_killed_does_not_hold_the_others_back() {
        let events = [
            of(1, prompt(0, "a")),
            of(2, prompt(5_000, "a")),
            of(2, stop(5_100, "a")),
            of(2, prompt(5_150, "a")),
        ];
        assert_eq!(credit(&events, Rules::default())["a"].credited, 50);
    }

    /// Random days with up to four sessions, honest or not: stops nobody
    /// started, prompts to busy agents, edits and commits in between.
    fn random_day(seed: u64) -> Vec<Event> {
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut next = |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % n) as i64
        };
        let mut ts = 0;
        (0..60)
            .map(|_| {
                ts += [next(5), next(60), next(200), next(700)][next(4) as usize];
                let s = next(4) as u32;
                match next(10) {
                    0..=3 => of(s, prompt(ts, "a")),
                    4..=6 => of(s, stop(ts, "a")),
                    7 => of(s, ev(ts, "a", EventKind::AgentTool)),
                    8 => ev(ts, "a", EventKind::Commit),
                    _ => Event {
                        diff: Some(crate::event::DiffStat {
                            added: 1 + next(9) as u32,
                            ..Default::default()
                        }),
                        ..ev(ts, "a", EventKind::HumanEdit)
                    },
                }
            })
            .collect()
    }

    #[test]
    fn many_sessions_never_earn_more_than_one_or_the_same_second_twice() {
        for seed in 1..3_000 {
            let events = random_day(seed);
            let detail = credit_detail(&events, Rules::default());
            let t = detail.totals["a"];
            let mut spans = detail.intervals.get("a").cloned().unwrap_or_default();
            spans.sort_unstable();
            for w in spans.windows(2) {
                assert!(w[0].1 <= w[1].0, "seed {seed}: {w:?}");
            }
            let best = best_with_one(&events);
            assert!(t.credited <= best, "seed {seed}: {} > {best}", t.credited);
            // The agents' time is counted once and never where yours is.
            let end = events[events.len() - 1].ts - events[0].ts;
            assert!(t.credited + t.agent_alone <= end, "seed {seed}");
            let mut all = crate::blocks::pieces(&events, Rules::default());
            all.sort_by_key(|b| b.start);
            assert!(all.windows(2).all(|w| w[0].end <= w[1].start));
            let total: i64 = all.iter().map(|b| b.end - b.start).sum();
            assert_eq!(total, t.credited + t.agent_alone, "seed {seed}");
        }
    }

    /// The most one session could earn from these actions, if its agent always
    /// stopped at the best moment.
    fn best_with_one(events: &[Event]) -> i64 {
        let rules = Rules::default();
        let (mut sum, mut streak, mut last) = (0, 0, None);
        for e in events.iter().filter(|e| e.kind.is_human()) {
            let gap = last.map_or(0, |l| e.ts - l).min(rules.reply_window);
            sum += match &e.kind {
                EventKind::Prompt(p) => {
                    let read =
                        rules.prompt_read_base + rules.prompt_secs_per_word * i64::from(p.words);
                    // Rule 2 has no cap of its own up to two minutes.
                    let cap = if streak >= rules.prompt_streak_len {
                        rules.prompt_streak_cap
                    } else {
                        read.max(rules.heartbeat_gap)
                    };
                    streak += 1;
                    gap.min(cap)
                }
                _ => {
                    if !matches!(&e.diff, Some(d) if d.lines() < rules.streak_reset_lines) {
                        streak = 0;
                    }
                    gap
                }
            };
            last = Some(e.ts);
        }
        sum
    }

    #[test]
    fn a_script_gains_nothing_from_more_sessions() {
        // A script prompts every 90 s and writes a stop 1 s after each prompt.
        let loop_of = |sessions: u32| {
            let mut events = Vec::new();
            for i in 0..400u32 {
                let ts = i64::from(i) * 90;
                events.push(of(i % sessions, prompt(ts, "a")));
                events.push(of(i % sessions, stop(ts + 1, "a")));
            }
            credit(&events, Rules::default())["a"].credited
        };
        let one = loop_of(1);
        for sessions in [2, 3, 5, 40] {
            assert!(
                loop_of(sessions) <= one + 3,
                "{sessions}: {}",
                loop_of(sessions)
            );
        }
    }

    fn active(ts: i64, secs: u32) -> Event {
        Event {
            tool: crate::event::ACTIVITY_TOOL.into(),
            ..ev(ts, "a", EventKind::Active { secs })
        }
    }

    /// One event a minute, from `from` to `to`.
    fn active_from(from: i64, to: i64) -> impl Iterator<Item = Event> {
        (1..=(to - from) / 60).map(move |i| active(from + i * 60, 60))
    }

    #[test]
    fn a_long_read_counts_while_you_are_active() {
        let mut events = vec![prompt(0, "a"), stop(100, "a"), prompt(100 + 520, "a")];
        assert_eq!(credit(&events, Rules::default())["a"].credited, 0);
        events.extend(active_from(100, 100 + 480));
        let t = credit(&events, Rules::default())["a"];
        assert_eq!((t.credited, t.agent_alone), (480, 100));
        // Nothing says that part was a break any more.
        let whys = explain(&events, Rules::default());
        assert!(whys.iter().all(|w| !matches!(w.reason, Reason::Break(_))));
        // Gone for most of it: only the time you were there.
        let mut events = vec![prompt(0, "a"), stop(100, "a"), prompt(1_500, "a")];
        events.extend(active_from(1_200, 1_500));
        assert_eq!(credit(&events, Rules::default())["a"].credited, 300);
    }

    #[test]
    fn active_time_eases_the_prompt_streak_but_adds_no_second_twice() {
        let mut events = Vec::new();
        for i in 0..10 {
            events.push(prompt(i * 100, "a"));
            events.push(stop(i * 100 + 10, "a"));
        }
        let strict = credit(&events, Rules::default())["a"].credited;
        assert!(strict < 500, "{strict}");
        events.extend(active_from(0, 900));
        let t = credit(&events, Rules::default())["a"];
        // The last run ends 10 s after you were last seen.
        assert_eq!((t.credited, t.agent_alone), (900, 10));
    }

    #[test]
    fn active_time_needs_an_action_near_it() {
        // Alone it is nothing, and neither is what came before the first action.
        let only: Vec<Event> = active_from(0, 7_200).collect();
        assert!(credit(&only, Rules::default()).is_empty());
        let mut events = only.clone();
        events.push(prompt(3_570, "a"));
        // Half an hour after it, and no more.
        let t = credit(&events, Rules::default())["a"];
        assert_eq!(t.credited, 1_770);
        // The agent finishing is a reason to read, so it counts from there.
        events.push(stop(3_570 + 1_200, "a"));
        let t = credit(&events, Rules::default())["a"];
        assert!((2_900..=3_000).contains(&t.credited), "{}", t.credited);
    }

    #[test]
    fn a_mouse_jiggler_runs_out() {
        // A script prompts every 10 minutes for 10 hours, and the mouse moves.
        let day = 36_000;
        let mut events: Vec<Event> = active_from(0, day).collect();
        for i in 0..60 {
            events.push(prompt(i * 600, "a"));
            events.push(stop(i * 600 + 60, "a"));
        }
        let t = credit(&events, Rules::default())["a"];
        assert_eq!(t.credited, 7_200);
        // Hand work starts it again.
        events.push(ev(18_000, "a", EventKind::Commit));
        let t = credit(&events, Rules::default())["a"];
        assert!((14_300..=14_400).contains(&t.credited), "{}", t.credited);
        // One event can't speak for more than three minutes.
        let events = [prompt(0, "a"), active(1_000, u32::MAX)];
        assert_eq!(credit(&events, Rules::default())["a"].credited, 180);
    }

    #[test]
    fn active_time_never_takes_any_away_and_no_second_counts_twice() {
        let rules = Rules::default();
        for seed in 1..2_000u64 {
            let mut events = random_day(seed);
            let before = credit(&events, rules)["a"];
            let mut x = seed;
            let mut ts = 0;
            while ts < events.last().map_or(0, |e| e.ts) {
                x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                ts += (x >> 40) as i64 % 400;
                events.push(active(ts, (x >> 50) as u32 % 300));
                if x >> 61 == 5 {
                    events.push(Event {
                        tool: "krita".into(),
                        ..active(ts + 7, 60)
                    });
                }
                if x >> 60 == 0 {
                    events.push(edit(ts, "b"));
                }
            }
            events.sort_by_key(|e| e.ts);
            let (after, by_tool) = credit_with_tools(&events, rules);
            let whys = explain(&events, rules);
            let earned: i64 = whys.iter().map(|w| w.earned).sum();
            let all: i64 = after.values().map(|t| t.credited).sum();
            assert_eq!(earned, all, "seed {seed}");
            assert_eq!(by_tool.values().sum::<i64>(), all, "seed {seed}");
            assert!(whys.windows(2).all(|w| w[0].ts <= w[1].ts));
            assert!(whys.iter().all(|w| w.uncapped >= w.earned));
            if !events.iter().any(|e| e.project == "b") {
                assert!(after["a"].credited >= before.credited, "seed {seed}");
                let pieces = crate::blocks::pieces(&events, rules);
                assert!(pieces.windows(2).all(|w| w[0].end <= w[1].start));
                let total: i64 = pieces.iter().map(|b| b.end - b.start).sum();
                let t = after["a"];
                assert_eq!(total, t.credited + t.agent_alone, "seed {seed}");
            }
        }
    }

    fn art(from: i64, to: i64) -> impl Iterator<Item = Event> {
        active_from(from, to).map(|e| Event {
            tool: "blender".into(),
            ..e
        })
    }

    #[test]
    fn art_app_time_counts_with_nothing_else() {
        let events: Vec<Event> = art(0, 3_600).collect();
        let (t, by_tool) = credit_with_tools(&events, Rules::default());
        assert_eq!((t["a"].credited, by_tool["blender"]), (3_600, 3_600));
        let whys = explain(&events, Rules::default());
        assert!(whys.iter().all(|w| w.reason == Reason::Art), "{whys:?}");
        // The same events from the work-app watcher need an action near them.
        let events: Vec<Event> = active_from(0, 3_600).collect();
        assert!(credit(&events, Rules::default()).is_empty());
    }

    #[test]
    fn art_app_time_stops_without_a_break() {
        // Something moves the mouse over Blender all day.
        let mut events: Vec<Event> = art(0, 36_000).collect();
        assert_eq!(credit(&events, Rules::default())["a"].credited, 3 * 3_600);
        // Renaming the project part way doesn't start it again.
        for e in events.iter_mut().skip(200) {
            e.project = "b".into();
        }
        let all = |events: &[Event]| -> i64 {
            credit(events, Rules::default())
                .values()
                .map(|t| t.credited)
                .sum()
        };
        assert_eq!(all(&events), 3 * 3_600);
        // A ten minute break does.
        let events: Vec<Event> = art(0, 4 * 3_600)
            .chain(art(4 * 3_600 + 600, 5 * 3_600 + 600))
            .collect();
        assert_eq!(all(&events), 4 * 3_600);
    }

    #[test]
    fn art_app_time_adds_no_second_twice() {
        let mut events = vec![prompt(0, "a"), stop(30, "a"), prompt(120, "a")];
        events.extend(art(0, 600));
        let t = credit(&events, Rules::default())["a"];
        assert_eq!((t.credited, t.agent_alone), (600, 0));
    }

    #[test]
    fn active_time_stops_where_another_project_begins() {
        let events = [prompt(0, "a"), prompt(100, "b"), active(130, 100)];
        let t = credit(&events, Rules::default());
        // 100 to 130 only: before that you were writing the prompt for b.
        assert_eq!(t["a"].credited, 30);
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
                    phone: false,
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
        // Typing time for 40 characters each: 10 s + 40 x 0.3 s (rule 6).
        assert_eq!(t["a"].credited, 3 * 22);
    }

    fn typed(ts: i64, chars: u32) -> Event {
        ev(
            ts,
            "a",
            EventKind::Prompt(PromptStats {
                chars,
                words: chars.div_ceil(6),
                ..Default::default()
            }),
        )
    }

    /// What the last of `events` earned.
    fn last(events: Vec<Event>) -> i64 {
        explain(&events, Rules::default()).last().unwrap().earned
    }

    /// The rules as they were when rule 6 was a flat 15 seconds.
    fn flat_15() -> Rules {
        Rules {
            busy_prompt_cap: 15,
            typing_window: 120,
            ..Rules::default()
        }
    }

    #[test]
    fn a_busy_prompt_earns_the_time_it_takes_to_type() {
        let after = |gap, chars| last(vec![typed(0, 90), typed(gap, chars)]);
        // Short, medium and long, a minute and a half into the run.
        assert_eq!(after(90, 30), 19);
        assert_eq!(after(90, 90), 37);
        assert_eq!(after(90, 160), 58);
        assert_eq!(after(90, 1_000), 60);
        // Never more than the gap itself, never less than the old 15 s.
        assert_eq!(after(25, 90), 25);
        assert_eq!(after(90, 5), 15);
    }

    #[test]
    fn typing_counts_even_after_a_long_wait_for_the_agent() {
        let after = |gap| last(vec![typed(0, 90), typed(gap, 90)]);
        assert_eq!(after(120), 37);
        assert_eq!(after(121), 37);
        assert_eq!(after(1_800), 37);
        // By then the end of the run was probably missed.
        assert_eq!(after(1_801), 0);
        // The same when your last action was an edit during the run.
        assert_eq!(last(vec![typed(0, 90), edit(60, "a"), typed(400, 90)]), 37);
        // But not once the agent stopped: that is rule 3's break.
        assert_eq!(last(vec![typed(0, 90), stop(60, "a"), typed(400, 90)]), 0);
    }

    #[test]
    fn what_nobody_typed_gets_no_typing_time() {
        let after =
            |gap, p: PromptStats| last(vec![typed(0, 90), ev(gap, "a", EventKind::Prompt(p))]);
        let long = PromptStats {
            chars: 600,
            words: 100,
            ..Default::default()
        };
        // 600 characters in 40 s is faster than anyone types: pasted.
        assert_eq!(after(40, long), 15);
        assert_eq!(after(60, long), 60);
        let run_by_script = PromptStats {
            headless: true,
            phone: false,
            ..long
        };
        assert_eq!(
            (after(90, run_by_script), after(300, run_by_script)),
            (15, 0)
        );
        let padded = PromptStats {
            generic: true,
            ..long
        };
        assert_eq!((after(90, padded), after(300, padded)), (15, 0));
        // One long link is not 200 typed characters.
        let link = PromptStats {
            chars: 200,
            words: 2,
            ..Default::default()
        };
        assert_eq!(after(90, link), 17);
    }

    #[test]
    fn the_typing_pace_follows_the_person() {
        // Prompts of 100 characters, each `gap` after the last, then one with
        // time to spare. The first is judged at the starting pace (40 s).
        let learned = |gap: i64| {
            let mut events: Vec<Event> = (0..30).map(|i| typed(i * gap, 100)).collect();
            events.push(typed(29 * gap + 110, 100));
            // Pace only: the allowance has its own test.
            let rules = Rules {
                typing_allowance: 100_000,
                ..Rules::default()
            };
            explain(&events, rules).last().unwrap().earned
        };
        assert_eq!(learned(40), 40, "at the starting pace nothing moves");
        assert!((26..=30).contains(&learned(28)), "fast: {}", learned(28));
        assert!((52..=58).contains(&learned(57)), "slow: {}", learned(57));
        // Gaps with a long think in them say nothing about pace.
        assert_eq!(learned(110), 40);
        // Bounded both ways: 100 and 25 words a minute.
        assert!(learned(10) >= 10 + 12, "{}", learned(10));
        for gap in 0..=120 {
            assert!(learned(gap) <= 10 + 48, "{gap}: {}", learned(gap));
        }
        // Another project's pace is its own: a receipt shows only one project,
        // so what was typed elsewhere must not change its number.
        let mut events: Vec<Event> = (0..30)
            .map(|i| Event {
                project: "b".into(),
                ..typed(i * 28, 100)
            })
            .collect();
        events.extend([typed(1_000, 100), typed(1_110, 100)]);
        assert_eq!(last(events), 40);
    }

    #[test]
    fn typing_time_reaches_past_the_prompt_streak() {
        // Five prompts in a row while the agent runs: the 4th and 5th are past
        // the streak limit and still earn their typing time (37 s each).
        let events: Vec<Event> = (0..6).map(|i| typed(i * 100, 90)).collect();
        assert_eq!(run(events)["a"].credited, 5 * 37);
        // After a stop the streak cap is what it was.
        let mut events: Vec<Event> = (0..5).map(|i| typed(i * 100, 90)).collect();
        events.extend([stop(450, "a"), typed(500, 90)]);
        assert_eq!(last(events), 15);
    }

    #[test]
    fn typing_time_runs_out_without_hand_work() {
        // 160 characters earn 58 s, 43 of them on top of the floor. 13 such
        // prompts leave 41 of the 600 s, and after the 14th it is the floor.
        let prompts = |from: i64, n: i64| (0..n).map(move |i| typed(from + i * 100, 160));
        let earned = |events: &[Event]| -> Vec<i64> {
            explain(events, Rules::default())
                .iter()
                .filter(|w| w.action == "prompt")
                .map(|w| w.earned)
                .collect()
        };
        let mut events: Vec<Event> = prompts(0, 40).collect();
        let whys = explain(&events, Rules::default());
        assert_eq!(whys[1].reason, Reason::Busy);
        assert_eq!(whys[39].reason, Reason::TypingSpent);
        let e = earned(&events);
        assert!(e[1..14].iter().all(|s| *s >= 56), "{e:?}");
        assert!(e[16..].iter().all(|s| *s == 15), "{e:?}");
        let extra: i64 = e[1..].iter().map(|s| s - 15).sum();
        assert_eq!(extra, 600);
        // Nothing after a long gap either.
        events.push(typed(3_900 + 300, 160));
        assert_eq!(last(events.clone()), 0);
        events.pop();

        // A commit fills it up, but not twice within the hour.
        let more = |at: i64| {
            let mut v = events.clone();
            v.push(ev(at, "a", EventKind::Commit));
            v.extend(prompts(at + 10, 3));
            *earned(&v).last().unwrap()
        };
        assert!(more(4_000) >= 56);
        let mut soon: Vec<Event> = prompts(0, 20).collect();
        soon.push(ev(1_950, "a", EventKind::Commit));
        soon.extend(prompts(1_960, 6));
        assert_eq!(*earned(&soon).last().unwrap(), 15);
        // The work still counts once the hour is over.
        soon.extend(prompts(3_700, 2));
        assert!(*earned(&soon).last().unwrap() >= 56);

        // A token edit doesn't fill it. A long break does.
        let mut v = events.clone();
        v.push(edit(4_000, "a"));
        v.extend(prompts(4_010, 3));
        assert_eq!(*earned(&v).last().unwrap(), 15);
        let mut v = events.clone();
        v.extend(prompts(3_900 + 4 * 3_600, 2));
        assert!(*earned(&v).last().unwrap() >= 56);
    }

    #[test]
    fn typing_time_never_takes_credit_away_or_counts_twice() {
        // Old receipts are recomputed with these rules. One that claims more
        // than the log supports is held, so no log may earn less than before.
        let mut seed = 5u64;
        let mut rnd = |n: u64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        for _ in 0..3_000 {
            let mut t = 0;
            let events: Vec<Event> = (0..40)
                .map(|_| {
                    t += [rnd(20), rnd(130), rnd(400), rnd(2_500)][rnd(4) as usize] as i64;
                    let kind = match rnd(8) {
                        0 | 1 => EventKind::AgentStop,
                        2 => EventKind::HumanEdit,
                        3 => EventKind::Commit,
                        _ => EventKind::Prompt(PromptStats {
                            chars: rnd(500) as u32,
                            words: 1 + rnd(80) as u32,
                            generic: rnd(6) == 0,
                            headless: rnd(9) == 0,
                            phone: false,
                            ..Default::default()
                        }),
                    };
                    let project = ["a", "b"][rnd(2) as usize];
                    let diff = (rnd(2) == 0 && kind == EventKind::HumanEdit).then_some(
                        crate::event::DiffStat {
                            added: rnd(9) as u32,
                            bytes: rnd(300),
                            ..Default::default()
                        },
                    );
                    Event {
                        diff,
                        ..ev(t, project, kind)
                    }
                })
                .collect();
            let (new, old) = (
                explain(&events, Rules::default()),
                explain(&events, flat_15()),
            );
            assert_eq!(new.len(), old.len());
            for (n, o) in new.iter().zip(&old) {
                assert!(n.earned >= o.earned, "{n:?} was {o:?} in {events:?}");
            }
            // Every credited second belongs to one action only.
            let detail = credit_detail(&events, Rules::default());
            let mut all: Vec<(i64, i64)> = detail.intervals.into_values().flatten().collect();
            all.sort();
            assert!(all.windows(2).all(|w| w[0].1 <= w[1].0), "{all:?}");
        }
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
            session: None,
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
        // 24 (typing 48 characters: 10 s + 48 x 0.3 s) + 50 reading
        assert_eq!((t.credited, t.inferred), (74, 50));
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
