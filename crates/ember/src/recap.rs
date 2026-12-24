// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember recap`: one Monday-to-Sunday week from the local log. Each day is
//! credited on its own, like a sync does, so it matches the web recap.

use std::collections::BTreeMap;

use ember_core::{credit_by_day_at, Filing, Rules};

use crate::cli::duration;

const DAY: i64 = 86_400;
const DAY_NAMES: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

/// The Monday of the week holding day number `day` (1970-01-01 was a Thursday).
fn monday_of(day: i64) -> i64 {
    day - (day + 3).rem_euclid(7)
}

fn date(day: i64) -> String {
    ember_core::utc_date(day * DAY)
}

/// The text to print. `asked` is a day number inside the wanted week; without
/// it, last week, or this week when last week is empty. `offset` is in seconds.
pub fn render<E: Filing + Clone>(
    events: &[E],
    asked: Option<i64>,
    now: i64,
    offset: i64,
) -> String {
    let totals = credit_by_day_at(events, Rules::default(), offset);
    let today = (now + offset).div_euclid(DAY);
    let week = |monday: i64| {
        let mut days = [0i64; 7];
        let mut alone = 0;
        let mut projects: BTreeMap<&str, i64> = BTreeMap::new();
        for (i, slot) in days.iter_mut().enumerate() {
            let day = date(monday + i as i64);
            for ((d, project), t) in &totals {
                if *d == day {
                    *slot += t.credited;
                    alone += t.agent_alone;
                    *projects.entry(project).or_insert(0) += t.credited;
                }
            }
        }
        (days, alone, projects)
    };
    let monday = match asked {
        Some(d) => monday_of(d),
        None => {
            let last = monday_of(today) - 7;
            if week(last).0.iter().sum::<i64>() > 0 {
                last
            } else {
                monday_of(today)
            }
        }
    };
    let (days, alone, projects) = week(monday);
    let own: i64 = days.iter().sum();
    let before: i64 = week(monday - 7).0.iter().sum();
    let so_far = if monday <= today && today <= monday + 6 {
        ", so far"
    } else {
        ""
    };
    let mut out = format!("Week {} to {}{so_far}\n\n", date(monday), date(monday + 6));
    if own == 0 && alone == 0 {
        out.push_str("No tracked time in this week.\n");
        return out;
    }
    for (i, secs) in days.iter().enumerate() {
        let day = monday + i as i64;
        if day > today {
            break;
        }
        out.push_str(&format!(
            "{} {}  {}\n",
            DAY_NAMES[i],
            &date(day)[5..],
            duration(*secs)
        ));
    }
    let mut projects: Vec<_> = projects.into_iter().filter(|p| p.1 > 0).collect();
    projects.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    if !projects.is_empty() {
        out.push('\n');
        for (project, secs) in projects {
            out.push_str(&format!("{:<24} {}\n", project, duration(secs)));
        }
    }
    out.push_str(&format!(
        "\nYou: {}\nWeek before: {}\nAI alone (not counted): {}\n",
        duration(own),
        duration(before),
        duration(alone)
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ember_core::{Event, EventKind};

    /// 2026-12-23, a Wednesday.
    const TODAY: i64 = 20_810;

    fn edits(day: i64) -> Vec<Event> {
        [0, 60]
            .iter()
            .map(|s| Event {
                session: None,
                ts: day * DAY + 43_200 + s,
                project: "game".into(),
                tool: "vscode".into(),
                diff: None,
                kind: EventKind::HumanEdit,
            })
            .collect()
    }

    #[test]
    fn defaults_to_last_week_when_it_has_time() {
        let out = render(&edits(TODAY - 7), None, TODAY * DAY, 0);
        assert!(out.starts_with("Week 2026-12-14 to 2026-12-20\n"), "{out}");
        assert!(out.contains("Wed 12-16  1m\n"), "{out}");
        assert!(out.contains("game") && out.contains("You: 1m\n"), "{out}");
    }

    #[test]
    fn otherwise_shows_this_week_up_to_today() {
        let out = render(&edits(TODAY), None, TODAY * DAY + 50_000, 0);
        assert!(out.contains("2026-12-27, so far"), "{out}");
        assert!(!out.contains("Thu"), "{out}");
    }

    #[test]
    fn an_empty_week_says_so() {
        let out = render::<Event>(&[], Some(TODAY), TODAY * DAY, 0);
        assert!(out.contains("No tracked time in this week."), "{out}");
    }
}
