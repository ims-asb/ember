// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! The desktop app's main screen as data: today's time, the day strip, the
//! week, time per tool and the agents running now. `ember live` prints it as
//! JSON; the app calls [`snapshot`] directly.
//!
//! Everything here is derived from the local log with the same rules as
//! `ember report`, so the app and the command line cannot disagree.

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};

use ember_core::{BlockKind, Event, EventKind, Filing, Rules};
use serde::Serialize;

use crate::follow::Follower;
use crate::{control, goals, store, sync, tz};

const DAY: i64 = 86_400;
/// An agent with no sign of life for this long no longer counts as running.
pub const STALE_SECS: i64 = 300;
/// Idle agents are listed for this long after their last sign of life.
const IDLE_SHOWN_SECS: i64 = 6 * 3600;
const MAX_AGENTS: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Agent {
    pub tool: String,
    pub project: String,
    pub running: bool,
    /// When the current run started (running), or when the last one ended.
    pub since: i64,
    pub last_seen: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Piece {
    /// Seconds into the local day.
    pub start: i64,
    pub len: i64,
    /// `you` (credited) or `ai` (the agent on its own).
    pub who: &'static str,
    pub tool: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DayTotal {
    pub date: String,
    pub you: i64,
    pub ai: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ToolTime {
    pub tool: String,
    pub secs: i64,
    pub commits: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProjectTime {
    pub project: String,
    pub you: i64,
    pub ai: i64,
}

/// A goal and how far along it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GoalNow {
    pub period: goals::Period,
    pub project: Option<String>,
    pub secs: i64,
    pub done: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Snapshot {
    pub now: i64,
    pub paused: bool,
    /// When a pause ends on its own.
    pub resume_at: Option<i64>,
    /// Whether to tell the person about active time before it starts.
    pub tell_activity: bool,
    /// Whether they still have to be told that Hackatime joins the total.
    pub tell_hackatime: bool,
    /// Nothing set up or recorded yet: open on the welcome screen.
    pub first_run: bool,
    pub signed_in: bool,
    pub you: i64,
    pub ai: i64,
    pub agents: Vec<Agent>,
    pub today: Vec<Piece>,
    pub week: Vec<DayTotal>,
    pub tools: Vec<ToolTime>,
    /// Today's time per project, most first.
    pub projects: Vec<ProjectTime>,
    pub goals: Vec<GoalNow>,
    /// Actions logged in the last 7 days: tells "nothing yet" from "no time yet".
    pub actions: usize,
    /// The tools that are hooked up or read on their own. Only filled in when
    /// nothing has been logged, for the app's first-run message.
    pub connected: Vec<String>,
}

/// The agents that showed a sign of life recently, running ones first.
///
/// An agent is running when its newest event is a prompt or a tool use and is
/// less than [`STALE_SECS`] old. Two agents in the same tool and project
/// show as one row.
pub fn agents<E: Filing>(events: &[E], now: i64) -> Vec<Agent> {
    let mut by: BTreeMap<(&str, &str), Vec<&Event>> = BTreeMap::new();
    for filed in events {
        let e = filed.event();
        if matches!(
            e.kind,
            EventKind::Prompt(_) | EventKind::AgentTool | EventKind::AgentStop
        ) && now - e.ts <= IDLE_SHOWN_SECS
        {
            by.entry((e.tool.as_str(), filed.owner()))
                .or_default()
                .push(e);
        }
    }
    let mut out = Vec::new();
    for ((tool, project), mut evs) in by {
        evs.sort_by_key(|e| e.ts);
        let last = evs[evs.len() - 1];
        let running = !matches!(last.kind, EventKind::AgentStop) && now - last.ts <= STALE_SECS;
        let since = if running {
            // The prompt that began this run: the first event after the last stop.
            evs.iter()
                .rposition(|e| matches!(e.kind, EventKind::AgentStop))
                .map_or(evs[0].ts, |i| evs.get(i + 1).map_or(last.ts, |e| e.ts))
        } else {
            last.ts
        };
        out.push(Agent {
            tool: tool.to_string(),
            project: project.to_string(),
            running,
            since,
            last_seen: last.ts,
        });
    }
    out.sort_by_key(|a| (!a.running, -a.last_seen));
    out.truncate(MAX_AGENTS);
    out
}

fn local_midnight(ts: i64, offset: i64) -> i64 {
    (ts + offset).div_euclid(DAY) * DAY - offset
}

fn date_of(midnight: i64, offset: i64) -> String {
    ember_core::day::utc_date(midnight + offset)
}

pub fn build<E: Filing + Clone>(
    events: &[E],
    control: &control::Control,
    signed_in: bool,
    now: i64,
    offset: i64,
) -> Snapshot {
    let today = local_midnight(now, offset);
    let first = today - 6 * DAY;
    let recent: Vec<E> = events
        .iter()
        .filter(|e| e.event().ts >= first - 3600)
        .cloned()
        .collect();
    // Unjoined stretches: joining fills short gaps no rule credited, and the
    // totals here must match `ember report`.
    let all = ember_core::pieces(&recent, Rules::default());

    let mut week: Vec<DayTotal> = (0..7)
        .map(|i| DayTotal {
            date: date_of(first + i * DAY, offset),
            you: 0,
            ai: 0,
        })
        .collect();
    let mut tool_secs: BTreeMap<String, i64> = BTreeMap::new();
    let mut projects: BTreeMap<String, (i64, i64)> = BTreeMap::new();
    let mut pieces = Vec::new();
    for b in &all {
        let who = if b.kind == BlockKind::Agent {
            "ai"
        } else {
            "you"
        };
        for (i, day) in week.iter_mut().enumerate() {
            let d0 = first + i as i64 * DAY;
            let (s, e) = (b.start.max(d0), b.end.min(d0 + DAY));
            if e <= s {
                continue;
            }
            if who == "you" {
                day.you += e - s;
            } else {
                day.ai += e - s;
            }
            if d0 == today {
                pieces.push(Piece {
                    start: s - d0,
                    len: e - s,
                    who,
                    tool: b.tool.clone(),
                });
                *tool_secs.entry(b.tool.clone()).or_default() += e - s;
                let p = projects.entry(b.project.clone()).or_default();
                if who == "you" {
                    p.0 += e - s;
                } else {
                    p.1 += e - s;
                }
            }
        }
    }
    let mut commits: BTreeMap<String, u32> = BTreeMap::new();
    for e in events.iter().map(E::event).filter(|e| e.ts >= today) {
        if matches!(e.kind, EventKind::Commit) {
            *commits.entry(e.tool.clone()).or_default() += 1;
        }
    }
    let mut tools: Vec<ToolTime> = Vec::new();
    for (tool, secs) in tool_secs {
        let n = commits.remove(&tool).unwrap_or(0);
        tools.push(ToolTime {
            tool,
            secs,
            commits: n,
        });
    }
    for (tool, n) in commits {
        tools.push(ToolTime {
            tool,
            secs: 0,
            commits: n,
        });
    }
    tools.sort_by_key(|t| (-t.secs, -i64::from(t.commits)));

    let mut projects: Vec<ProjectTime> = projects
        .into_iter()
        .map(|(project, (you, ai))| ProjectTime { project, you, ai })
        .collect();
    projects.sort_by_key(|p| (-p.you, -p.ai));

    let t = &week[6];
    Snapshot {
        now,
        paused: control.paused,
        resume_at: control.resume_at.filter(|_| control.paused),
        tell_activity: crate::activity::must_tell(control),
        tell_hackatime: crate::hackatime::must_tell(control, signed_in),
        first_run: false,
        signed_in,
        you: t.you,
        ai: t.ai,
        agents: agents(events, now),
        today: pieces,
        week,
        tools,
        projects,
        goals: Vec::new(),
        actions: recent.len(),
        connected: Vec::new(),
    }
}

/// The snapshot for right now, from the local log.
pub fn snapshot() -> Result<Snapshot, String> {
    // The app asks every few seconds, so what was read is kept.
    static LOG: Mutex<Option<Follower>> = Mutex::new(None);
    let dir = store::data_dir()?;
    let c = control::load(&dir)?;
    let mut log = LOG.lock().unwrap_or_else(PoisonError::into_inner);
    // Nothing on the screen goes further back than the week shown.
    let events = log
        .get_or_insert_with(Follower::default)
        .read(&dir.join("ledger.jsonl"), store::now() - 8 * DAY)?;
    crate::activity::start_if_wanted(events.iter().map(|e| &e.event), store::now());
    crate::relay::start_if_wanted();
    let offset = i64::from(tz::utc_offset_minutes()) * 60;
    let mut snap = build(
        events,
        &c,
        sync::load_config().is_ok(),
        store::now(),
        offset,
    );
    // A damaged goals file is no reason to show no time: `ember goal` says so.
    snap.goals = goals::load(&dir)
        .unwrap_or_default()
        .into_iter()
        .map(|g| GoalNow {
            done: goals::progress(&g, events, snap.now, offset),
            period: g.period,
            project: g.project,
            secs: g.secs,
        })
        .collect();
    if snap.actions == 0 {
        snap.connected = crate::appctl::connected()?;
        let tools = crate::appctl::tools_at(&crate::setup::home()?, &store::self_path());
        snap.first_run = crate::appctl::first_run(snap.actions, snap.signed_in, &c, &tools);
    }
    Ok(snap)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ember_core::PromptStats;

    fn ev(ts: i64, project: &str, tool: &str, kind: EventKind) -> Event {
        Event {
            ts,
            project: project.into(),
            tool: tool.into(),
            kind,
            diff: None,
            session: None,
        }
    }
    fn prompt() -> EventKind {
        EventKind::Prompt(PromptStats::default())
    }

    #[test]
    fn a_prompt_with_no_stop_is_running_until_it_goes_stale() {
        let now = 100_000;
        let e = vec![ev(now - 60, "p", "claude-code", prompt())];
        let a = agents(&e, now);
        assert!(a[0].running);
        assert_eq!(a[0].since, now - 60);
        assert!(!agents(&e, now + STALE_SECS + 1)[0].running);
    }

    #[test]
    fn a_stop_makes_it_idle_and_running_agents_sort_first() {
        let now = 100_000;
        let e = vec![
            ev(now - 100, "a", "codex", prompt()),
            ev(now - 50, "a", "codex", EventKind::AgentStop),
            ev(now - 200, "b", "cursor", prompt()),
            ev(now - 20, "b", "cursor", EventKind::AgentTool),
        ];
        let a = agents(&e, now);
        assert_eq!((a[0].tool.as_str(), a[0].running), ("cursor", true));
        assert_eq!((a[1].tool.as_str(), a[1].running), ("codex", false));
        assert_eq!(a[0].since, now - 200);
    }

    #[test]
    fn old_agents_and_human_events_are_not_listed() {
        let now = 1_000_000;
        let e = vec![
            ev(now - IDLE_SHOWN_SECS - 1, "p", "codex", prompt()),
            ev(now - 5, "p", "git", EventKind::Commit),
        ];
        assert!(agents(&e, now).is_empty());
    }

    #[test]
    fn the_snapshot_splits_you_from_the_ai_and_counts_commits() {
        let now = 10 * DAY + 12 * 3600;
        let e = vec![
            ev(now - 600, "p", "claude-code", prompt()),
            ev(now - 580, "p", "claude-code", EventKind::AgentTool),
            ev(now - 300, "p", "claude-code", EventKind::AgentStop),
            ev(now - 100, "p", "git", EventKind::Commit),
        ];
        let s = build(&e, &control::Control::default(), false, now, 0);
        assert_eq!(s.week.len(), 7);
        assert!(s.you > 0, "you {}", s.you);
        assert_eq!(s.you, s.week[6].you);
        assert_eq!(s.projects.len(), 1);
        assert_eq!((s.projects[0].you, s.projects[0].ai), (s.you, s.ai));
        assert!(s.tools.iter().any(|t| t.tool == "git" && t.commits == 1));
        assert!(!s.paused && !s.signed_in);
        assert!(s.today.iter().all(|p| p.start + p.len <= DAY));
    }

    #[test]
    fn an_empty_log_is_an_empty_snapshot() {
        let s = build::<Event>(&[], &control::Control::default(), false, 5 * DAY + 5, 3600);
        assert_eq!((s.you, s.ai), (0, 0));
        assert!(s.agents.is_empty() && s.today.is_empty() && s.tools.is_empty());
    }
}

#[cfg(test)]
mod totals_match_report {
    use super::*;
    use ember_core::{credit, DiffStat, PromptStats};

    fn ev(ts: i64, tool: &str, kind: EventKind, diff: Option<DiffStat>) -> Event {
        Event {
            ts,
            project: "game".into(),
            tool: tool.into(),
            kind,
            diff,
            session: None,
        }
    }

    /// The app's "today" must match `ember report`'s credited time for today.
    #[test]
    fn todays_time_matches_the_credited_time() {
        let day = 20_000 * DAY;
        let now = day + 12 * 3600;
        // From 10:00: a hand edit, then "continue" to the agent 90 s later,
        // ten times over. Each "continue" is capped at 60 s (rule 5).
        let mut events = Vec::new();
        for i in 0..10 {
            let t = day + 10 * 3600 + i * 200;
            let lines = DiffStat {
                added: 5 + i as u32,
                removed: 1,
                bytes: 100,
                ..Default::default()
            };
            events.push(ev(t, "vscode", EventKind::HumanEdit, Some(lines)));
            events.push(ev(
                t + 90,
                "claude-code",
                EventKind::Prompt(PromptStats::from_text("continue")),
                None,
            ));
        }
        let credited: i64 = credit(&events, Rules::default())
            .values()
            .map(|t| t.credited)
            .sum();
        let s = build(&events, &control::Control::default(), false, now, 0);
        assert_eq!(
            s.you, credited,
            "app shows {}s, report credits {}s",
            s.you, credited
        );
    }
}
