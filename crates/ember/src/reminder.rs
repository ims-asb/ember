// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! The desktop app's streak reminder.
//!
//! At most one a day, only between [`FROM_HOUR`] and [`TO_HOUR`] on your own
//! clock, only when a streak of at least [`MIN_STREAK`] days would end at
//! midnight, and never while tracking is paused. It is worked out from the
//! local log, so it needs no server, and it can be turned off in the app.

use std::collections::BTreeMap;
use std::path::Path;

use ember_core::{blocks, BlockKind, Filing, Rules};
use serde::{Deserialize, Serialize};

use crate::{control, store, tz};

const DAY: i64 = 86_400;
/// A day counts toward the streak with this much of your own time (the same
/// bar as the server's profile).
pub const DAY_MIN_SECS: i64 = 600;
pub const MIN_STREAK: i64 = 2;
pub const FROM_HOUR: i64 = 17;
pub const TO_HOUR: i64 = 21;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    /// Turned off by the user. Reminders are on until then.
    #[serde(default)]
    pub off: bool,
    /// The local day (days since 1970) of the last reminder.
    #[serde(default)]
    pub last_day: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub title: String,
    pub body: String,
}

fn path(dir: &Path) -> std::path::PathBuf {
    dir.join("reminder.json")
}

/// A missing file is the default. A damaged one is an error, so that a broken
/// file can't turn reminders back on for someone who turned them off.
pub fn load(dir: &Path) -> Result<State, String> {
    match std::fs::read_to_string(path(dir)) {
        Ok(t) => {
            serde_json::from_str(&t).map_err(|e| format!("{} is damaged: {e}", path(dir).display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(State::default()),
        Err(e) => Err(format!("cannot read {}: {e}", path(dir).display())),
    }
}

fn save(dir: &Path, state: &State) -> Result<(), String> {
    store::create_private_dir(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let text = serde_json::to_string(state).expect("json");
    store::write_private(&path(dir), &text)
}

/// Whether reminders are on.
pub fn is_on() -> Result<bool, String> {
    Ok(!load(&store::data_dir()?)?.off)
}

/// Turn reminders on or off.
pub fn set_on(on: bool) -> Result<(), String> {
    let dir = store::data_dir()?;
    // Turning them off must work even if the file is damaged.
    let mut state = load(&dir).unwrap_or_default();
    state.off = !on;
    save(&dir, &state)
}

/// Seconds of your own time per local day.
fn own_secs_by_day<E: Filing>(events: &[E], offset: i64) -> BTreeMap<i64, i64> {
    let mut days = BTreeMap::new();
    for b in blocks(events, Rules::default()) {
        if b.kind == BlockKind::Agent {
            continue;
        }
        let mut start = b.start + offset;
        let end = b.end + offset;
        while start < end {
            let day = start.div_euclid(DAY);
            let stop = end.min((day + 1) * DAY);
            *days.entry(day).or_insert(0) += stop - start;
            start = stop;
        }
    }
    days
}

fn in_window(now: i64, offset: i64) -> bool {
    let hour = (now + offset).rem_euclid(DAY) / 3_600;
    (FROM_HOUR..TO_HOUR).contains(&hour)
}

/// The reminder to show at `now`, if any.
pub fn note<E: Filing>(events: &[E], state: &State, now: i64, offset: i64) -> Option<Note> {
    let today = (now + offset).div_euclid(DAY);
    if state.off || state.last_day == Some(today) || !in_window(now, offset) {
        return None;
    }
    let days = own_secs_by_day(events, offset);
    let counted = |day: i64| days.get(&day).is_some_and(|s| *s >= DAY_MIN_SECS);
    if counted(today) {
        return None;
    }
    let streak = (1..).take_while(|back| counted(today - back)).count() as i64;
    if streak < MIN_STREAK {
        return None;
    }
    let done = days.get(&today).copied().unwrap_or(0) / 60;
    Some(Note {
        title: format!("{streak}-day streak"),
        body: format!(
            "{done} of {} minutes today. Reminders can be turned off in ember's setup.",
            DAY_MIN_SECS / 60
        ),
    })
}

/// The reminder due right now, if any, marked as shown so it comes only once.
pub fn take() -> Result<Option<Note>, String> {
    let dir = store::data_dir()?;
    let mut state = load(&dir)?;
    let now = store::now();
    let offset = i64::from(tz::utc_offset_minutes()) * 60;
    // Cheap checks first: most of the day there is no need to read the log.
    if state.off || !in_window(now, offset) || control::load(&dir)?.paused {
        return Ok(None);
    }
    let events = store::load_filed()?;
    let found = note(&events, &state, now, offset);
    if found.is_some() {
        state.last_day = Some((now + offset).div_euclid(DAY));
        save(&dir, &state)?;
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ember_core::{moves, Entry, Event, EventKind};

    const TODAY: i64 = 20_000;

    fn at(day: i64, hour: i64) -> i64 {
        day * DAY + hour * 3_600
    }

    /// Hand edits a minute apart, `minutes` long, starting at noon.
    fn work(day: i64, minutes: i64) -> Vec<Event> {
        (0..=minutes)
            .map(|m| Event {
                session: None,
                ts: at(day, 12) + m * 60,
                project: "p".into(),
                tool: "vscode".into(),
                diff: None,
                kind: EventKind::HumanEdit,
            })
            .collect()
    }

    fn three_days() -> Vec<Event> {
        (1..=3).flat_map(|b| work(TODAY - b, 20)).collect()
    }

    #[test]
    fn a_streak_that_would_end_tonight_gets_one_reminder() {
        let n = note(&three_days(), &State::default(), at(TODAY, 18), 0).unwrap();
        assert_eq!(n.title, "3-day streak");
        assert!(n.body.starts_with("0 of 10 minutes today."), "{}", n.body);
        let shown = State {
            last_day: Some(TODAY),
            ..State::default()
        };
        assert_eq!(note(&three_days(), &shown, at(TODAY, 19), 0), None);
    }

    #[test]
    fn quiet_outside_the_evening_when_off_done_or_without_a_streak() {
        let events = three_days();
        let on = State::default();
        for hour in [0, 3, 9, 16, 21, 23] {
            assert_eq!(note(&events, &on, at(TODAY, hour), 0), None, "{hour}");
        }
        let off = State {
            off: true,
            ..State::default()
        };
        assert_eq!(note(&events, &off, at(TODAY, 18), 0), None);
        let mut done = events.clone();
        done.extend(work(TODAY, 15));
        assert_eq!(note(&done, &on, at(TODAY, 18), 0), None);
        assert_eq!(note(&work(TODAY - 1, 20), &on, at(TODAY, 18), 0), None);
        assert_eq!(note::<Event>(&[], &on, at(TODAY, 18), 0), None);
    }

    #[test]
    fn moved_time_counts_toward_the_streak_once() {
        let mut log: Vec<Entry> = Vec::new();
        for e in three_days() {
            log.push(Entry::next(log.last(), e));
        }
        let before = own_secs_by_day(&moves::filed(&log), 0);
        assert_eq!(before.len(), 3);
        // Yesterday and half of the day before go to another project, tonight.
        let (from, to) = (at(TODAY - 2, 12) + 600, at(TODAY, 0));
        let secs = moves::plan(&log, "p", from, to).secs;
        let id = log.len() as u64;
        let now = at(TODAY, 18);
        for e in moves::move_events(id, now, ("p", "q"), (from, to), secs) {
            log.push(Entry::next(log.last(), e));
        }
        let filed = moves::filed(&log);
        assert!(filed.iter().any(|f| f.project == "q"));
        // The same time, once. Where a day is split between two projects, the
        // uncounted seconds between the two parts are no longer joined in.
        for (day, secs) in own_secs_by_day(&filed, 0) {
            assert!((before[&day] - 60..=before[&day]).contains(&secs), "{day}");
        }
        let n = note(&filed, &State::default(), now, 0).unwrap();
        assert_eq!(n.title, "3-day streak");
        // Making the move is not work: today still has nothing.
        assert!(n.body.starts_with("0 of 10 minutes today."), "{}", n.body);
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_made_by_saving_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("ember-reminder-mode-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join(".ember");
        save(&dir, &State::default()).unwrap();
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_evening_is_the_users_own() {
        // 10:00 UTC is 18:00 at UTC+8.
        let events = three_days();
        assert!(note(&events, &State::default(), at(TODAY, 10), 8 * 3_600).is_some());
        assert!(note(&events, &State::default(), at(TODAY, 18), 8 * 3_600).is_none());
    }
}
