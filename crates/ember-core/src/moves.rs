// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Moving time from one project to another without touching the log.
//!
//! The log is never edited. A move adds two entries at its end: `moved_out`
//! under the old project and `moved_in` under the new one (two, so a receipt
//! for the old project never has to name the new one). An undo adds two
//! `move_undone` entries. All of them are hash-chained like any other entry.
//!
//! The credit rules always run on the project an event was *logged* under.
//! Only then is what it earned *filed* under the project it was moved to. So a
//! move changes whose time it is, never how much there is: joining two
//! projects' events into one stream could otherwise close gaps, and splitting
//! one could restart a cap.

use std::ops::Deref;

use crate::event::{Event, EventKind};
use crate::ledger::Entry;

/// An event the credit rules can read, and the project its time belongs to.
pub trait Filing {
    fn event(&self) -> &Event;
    /// The project the time goes to.
    fn owner(&self) -> &str;
    /// The most the events logged under this event's project may earn
    /// together, when something limits it (see [`Filed::budget`]).
    fn budget(&self) -> Option<i64> {
        None
    }
}

impl Filing for Event {
    fn event(&self) -> &Event {
        self
    }
    fn owner(&self) -> &str {
        &self.project
    }
}

/// An event with the project its time is filed under after moves. Reads like
/// an [`Event`], except that `project` is that project; the one it was logged
/// under is `event.project`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filed {
    pub event: Event,
    pub project: String,
    /// On a receipt, moved time can earn at most what the move recorded: the
    /// receipt doesn't show the rest of the old project, so the rules can't
    /// see everything that capped it there.
    pub budget: Option<i64>,
}

impl Deref for Filed {
    type Target = Event;
    fn deref(&self) -> &Event {
        &self.event
    }
}

impl Filing for Filed {
    fn event(&self) -> &Event {
        &self.event
    }
    fn owner(&self) -> &str {
        &self.project
    }
    fn budget(&self) -> Option<i64> {
        self.budget
    }
}

/// The move an event is under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Claim<'a> {
    pub id: u64,
    /// The new project. `None` when only the `moved_out` side is visible.
    pub to: Option<&'a str>,
}

/// Which move each event is under, if any. `events` must be in log order;
/// `None` stands for an entry that can't be read (redacted).
///
/// A move takes events logged *before* it, under the old project, with a time
/// from `start` to `end`, that no other move holds. An undo lets go of exactly
/// the events its move holds.
pub fn claims<'a>(events: &[Option<&'a Event>]) -> Vec<Option<Claim<'a>>> {
    let mut held: Vec<Option<Claim<'a>>> = vec![None; events.len()];
    for (i, e) in events.iter().enumerate() {
        let Some(e) = e else { continue };
        let (id, from, start, end, to) = match &e.kind {
            EventKind::MovedOut { id, start, end, .. } => (*id, &e.project, *start, *end, None),
            EventKind::MovedIn {
                id,
                from,
                start,
                end,
                ..
            } => (*id, from, *start, *end, Some(e.project.as_str())),
            EventKind::MoveUndone { id } => {
                for h in held[..i].iter_mut() {
                    if h.is_some_and(|c| c.id == *id) {
                        *h = None;
                    }
                }
                continue;
            }
            _ => continue,
        };
        for (h, old) in held[..i].iter_mut().zip(events) {
            let free = match h {
                None => true,
                // The other half of the same move.
                Some(c) => c.id == id && c.to.is_none() && to.is_some(),
            };
            let takes = |o: &Event| {
                !o.kind.is_move() && o.project == *from && (start..=end).contains(&o.ts)
            };
            if free && old.is_some_and(takes) {
                *h = Some(Claim { id, to });
            }
        }
    }
    held
}

/// Every event in the log, in order, filed under the project it belongs to
/// now. The move entries themselves are left out.
pub fn filed(entries: &[Entry]) -> Vec<Filed> {
    let events: Vec<Option<&Event>> = entries.iter().map(|e| Some(&e.event)).collect();
    file(&events, &claims(&events))
        .into_iter()
        .map(|(f, _)| f)
        .collect()
}

/// [`filed`] when the entries aren't needed afterwards, so that a long log
/// isn't held in memory twice.
pub fn into_filed(entries: Vec<Entry>) -> Vec<Filed> {
    let events: Vec<Option<&Event>> = entries.iter().map(|e| Some(&e.event)).collect();
    let moved: Vec<Option<String>> = claims(&events)
        .into_iter()
        .map(|c| c.and_then(|c| c.to).map(str::to_string))
        .collect();
    drop(events);
    entries
        .into_iter()
        .zip(moved)
        .filter(|(e, _)| !e.event.kind.is_move())
        .map(|(e, to)| Filed {
            project: to.unwrap_or_else(|| e.event.project.clone()),
            event: e.event,
            budget: None,
        })
        .collect()
}

/// One move in the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Move {
    pub id: u64,
    /// When it was made.
    pub at: i64,
    pub from: String,
    pub to: String,
    pub start: i64,
    pub end: i64,
    /// Credited seconds it moved.
    pub secs: i64,
    pub undone: bool,
}

/// Every move in the log, oldest first.
pub fn list(entries: &[Entry]) -> Vec<Move> {
    let mut out: Vec<Move> = Vec::new();
    for e in entries.iter().map(|e| &e.event) {
        match &e.kind {
            EventKind::MovedIn {
                id,
                from,
                start,
                end,
                secs,
            } => out.push(Move {
                id: *id,
                at: e.ts,
                from: from.clone(),
                to: e.project.clone(),
                start: *start,
                end: *end,
                secs: *secs,
                undone: false,
            }),
            EventKind::MoveUndone { id } => {
                for m in out.iter_mut().filter(|m| m.id == *id) {
                    m.undone = true;
                }
            }
            _ => {}
        }
    }
    out
}

/// What a new move would take.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// Times of the events it takes, in log order.
    pub times: Vec<i64>,
    /// Credited seconds they earn.
    pub secs: i64,
}

/// Work out what moving `from`'s events between `start` and `end` would take.
/// Time already moved out of `from` is skipped, and so is time moved into it:
/// undo that move first.
pub fn plan(entries: &[Entry], from: &str, start: i64, end: i64) -> Plan {
    // A name no real project can have, so the total is only this move's.
    let marker = "\0moving";
    let events: Vec<Option<&Event>> = entries.iter().map(|e| Some(&e.event)).collect();
    let held = claims(&events);
    let mut all = file(&events, &held);
    let mut times = Vec::new();
    for (f, claimed) in &mut all {
        if !*claimed && f.event.project == from && (start..=end).contains(&f.event.ts) {
            f.project = marker.into();
            times.push(f.event.ts);
        }
    }
    let all: Vec<Filed> = all.into_iter().map(|(f, _)| f).collect();
    let secs = crate::credit::credit(&all, Default::default())
        .get(marker)
        .map_or(0, |t| t.credited);
    Plan { times, secs }
}

/// Times of the events a move holds right now, in log order.
pub fn held_times(entries: &[Entry], id: u64) -> Vec<i64> {
    let events: Vec<Option<&Event>> = entries.iter().map(|e| Some(&e.event)).collect();
    claims(&events)
        .iter()
        .zip(entries)
        .filter(|(c, _)| c.is_some_and(|c| c.id == id))
        .map(|(_, e)| e.event.ts)
        .collect()
}

/// Each event that isn't a move entry, filed, and whether a move holds it.
fn file(events: &[Option<&Event>], held: &[Option<Claim<'_>>]) -> Vec<(Filed, bool)> {
    events
        .iter()
        .zip(held)
        .filter_map(|(e, c)| Some(((*e)?, c)))
        .filter(|(e, _)| !e.kind.is_move())
        .map(|(e, c)| {
            let to = c.and_then(|c| c.to).unwrap_or(&e.project);
            (
                Filed {
                    event: e.clone(),
                    project: to.to_string(),
                    budget: None,
                },
                c.is_some(),
            )
        })
        .collect()
}

/// The two entries that move time. `id` must be new: the CLI uses the first
/// one's place in the log.
pub fn move_events(
    id: u64,
    at: i64,
    (from, to): (&str, &str),
    (start, end): (i64, i64),
    secs: i64,
) -> Vec<Event> {
    vec![
        note(
            at,
            from,
            EventKind::MovedOut {
                id,
                start,
                end,
                secs,
            },
        ),
        note(
            at,
            to,
            EventKind::MovedIn {
                id,
                from: from.into(),
                start,
                end,
                secs,
            },
        ),
    ]
}

/// The two entries that undo a move.
pub fn undo_events(m: &Move, at: i64) -> Vec<Event> {
    [&m.from, &m.to]
        .into_iter()
        .map(|p| note(at, p, EventKind::MoveUndone { id: m.id }))
        .collect()
}

fn note(ts: i64, project: &str, kind: EventKind) -> Event {
    Event {
        ts,
        project: project.into(),
        tool: "cli".into(),
        kind,
        diff: None,
        session: None,
    }
}
