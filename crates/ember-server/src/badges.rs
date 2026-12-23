// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Milestone badges on a profile.
//!
//! They are worked out from data the profile already shows (days logged,
//! streaks, verified receipts), each time the page is loaded. Nothing is
//! stored. None of them is for hours, so leaving a tool running earns nothing.

use rusqlite::{params, Connection};

use crate::live;

/// Days with enough of your own time to count (see [`live::STREAK_MIN_SECS`]).
const DAYS: [i64; 3] = [10, 50, 100];
/// Longest streak, in days.
const STREAKS: [i64; 3] = [7, 30, 100];
/// Public projects with a receipt the server verified.
const PROJECTS: [i64; 3] = [1, 3, 10];

/// The highest step of `ladder` that `have` reaches.
fn step(ladder: &[i64], have: i64) -> Option<i64> {
    ladder.iter().rev().copied().find(|s| have >= *s)
}

fn labels(days: i64, longest: i64, projects: i64) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(n) = step(&PROJECTS, projects) {
        out.push(match n {
            1 => "First verified project".to_string(),
            _ => format!("{n} verified projects"),
        });
    }
    if let Some(n) = step(&STREAKS, longest) {
        out.push(format!("{n}-day streak"));
    }
    if let Some(n) = step(&DAYS, days) {
        out.push(format!("{n} days building"));
    }
    out
}

/// The badges `user` has earned, as of `today` (days since 1970).
pub fn earned(conn: &Connection, user: i64, today: i64) -> rusqlite::Result<Vec<String>> {
    let dates = live::qualifying_dates(conn, user)?;
    let (_, longest) = live::streaks(&dates, today);
    let projects: i64 = conn.query_row(
        "SELECT COUNT(DISTINCT project) FROM submissions
         WHERE user_id = ?1 AND verified_secs > 0 AND project NOT IN
               (SELECT project FROM private_projects WHERE user_id = ?1)",
        params![user],
        |r| r.get(0),
    )?;
    Ok(labels(dates.len() as i64, longest, projects))
}

/// The row under a profile's name. Empty when nothing is earned yet.
pub fn html(badges: &[String]) -> String {
    if badges.is_empty() {
        return String::new();
    }
    let items: String = badges
        .iter()
        .map(|b| format!("<li>{}</li>", crate::api::escape(b)))
        .collect();
    format!("<style>{CSS}</style><ul class=badges aria-label='Milestones'>{items}</ul>")
}

const CSS: &str = ".badges{display:flex;flex-wrap:wrap;gap:6px;list-style:none;\
    margin:.4rem 0 1rem;padding:0;font-size:.9rem;font-weight:600}\
    .badges li{border-left:4px solid #ff8c37;border-radius:6px;background:var(--track);\
    padding:.15rem .6rem}";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_highest_step_of_each_kind_shows() {
        assert!(labels(9, 6, 0).is_empty());
        assert_eq!(
            labels(10, 7, 1),
            ["First verified project", "7-day streak", "10 days building"]
        );
        assert_eq!(
            labels(120, 31, 4),
            ["3 verified projects", "30-day streak", "100 days building"]
        );
    }

    #[test]
    fn short_days_and_private_projects_earn_nothing() {
        let conn = crate::db::open(":memory:").unwrap();
        conn.execute_batch(
            "INSERT INTO users (id, username, token_hash, created_at) VALUES (1, 'a', 'h', 0);
             INSERT INTO private_projects VALUES (1, 'secret');
             INSERT INTO submissions (id, user_id, project, created_at, claimed_secs, receipt,
                 review, verified_secs) VALUES ('s', 1, 'secret', 0, 60, '{}', '{}', 60);",
        )
        .unwrap();
        for i in 0..12 {
            // Ten real days, then two too short to count.
            let secs = if i < 10 { 3_600 } else { 60 };
            conn.execute(
                "INSERT INTO days (user_id, project, date, credited_secs, inferred_secs,
                     agent_alone_secs, prompts, generic_prompts)
                 VALUES (1, 'p', ?1, ?2, 0, 0, 0, 0)",
                params![ember_core::utc_date((20_000 + i) * 86_400), secs],
            )
            .unwrap();
        }
        let got = earned(&conn, 1, 20_020).unwrap();
        assert_eq!(got, ["7-day streak", "10 days building"]);
    }
}
