// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! A year of verified days on the profile page: one square per day, on the
//! user's own clock, darker with more receipt-backed time. Only verified time
//! is drawn, and only as a total per day: no project, tool or time of day.

use std::collections::HashMap;

use rusqlite::Connection;

use crate::api::hours;
use crate::graphics::{day_start, local_day};

/// Columns in the map. The last one is this week, so it shows 52 full weeks
/// and the days of this week so far.
const WEEKS: i64 = 53;
const CELL: i64 = 10;
const STEP: i64 = 12;
/// Room for the weekday and month labels.
const LEFT: i64 = 28;
const TOP: i64 = 16;
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
/// Fill strength for a little, 1h, 2h and 4h or more.
const LEVELS: [(i64, &str); 4] = [(14_400, "1"), (7_200, ".75"), (3_600, ".55"), (1, ".35")];

/// Verified seconds per local day number.
fn per_day(stretches: &[(i64, i64)], offset: i32) -> HashMap<i64, i64> {
    let mut days = HashMap::new();
    for &(mut from, to) in stretches {
        while from < to {
            let day = local_day(from, offset);
            let end = day_start(day + 1, offset).min(to);
            *days.entry(day).or_insert(0) += end - from;
            from = end;
        }
    }
    days
}

fn rect(x: i64, y: i64, secs: i64, title: &str) -> String {
    let fill = match LEVELS.iter().find(|(min, _)| secs >= *min) {
        Some((_, opacity)) => format!("fill='var(--bar)' fill-opacity='{opacity}'"),
        None => "fill='var(--track)'".into(),
    };
    let title = if title.is_empty() {
        String::new()
    } else {
        format!("<title>{title}</title>")
    };
    format!("<rect x='{x}' y='{y}' width='{CELL}' height='{CELL}' rx='2' {fill}>{title}</rect>")
}

fn svg(days: &HashMap<i64, i64>, today: i64) -> String {
    // 1970-01-01 was a Thursday; weeks start on Monday.
    let monday = today - (today + 3).rem_euclid(7);
    let first = monday - (WEEKS - 1) * 7;
    let shown: Vec<i64> = (first..=today)
        .filter_map(|d| days.get(&d).copied())
        .filter(|s| *s > 0)
        .collect();
    if shown.is_empty() {
        return String::new();
    }
    let total: i64 = shown.iter().sum();
    let summary = format!(
        "{} verified {} in the last year, {} in all",
        shown.len(),
        if shown.len() == 1 { "day" } else { "days" },
        hours(total)
    );

    let mut body = String::new();
    for (row, name) in [(0, "Mon"), (2, "Wed"), (4, "Fri")] {
        body.push_str(&format!(
            "<text class=lbl x='0' y='{}'>{name}</text>",
            TOP + row * STEP + 9
        ));
    }
    let mut last_label = -3;
    for week in 0..WEEKS {
        let x = LEFT + week * STEP;
        // A month is named over the column that holds its first day.
        let month = (0..7).find_map(|i| {
            let date = ember_core::utc_date((first + week * 7 + i) * 86_400);
            (date.get(8..) == Some("01"))
                .then(|| date.get(5..7)?.parse::<usize>().ok())
                .flatten()
        });
        if let Some(m) = month {
            // Keep names apart and inside the picture.
            if week - last_label >= 3 && week < WEEKS - 1 {
                body.push_str(&format!(
                    "<text class=lbl x='{x}' y='10'>{}</text>",
                    MONTHS[m - 1]
                ));
                last_label = week;
            }
        }
        for row in 0..7 {
            let day = first + week * 7 + row;
            if day > today {
                break;
            }
            let secs = days.get(&day).copied().unwrap_or(0);
            let title = if secs > 0 {
                format!(
                    "{}: {} verified",
                    ember_core::utc_date(day * 86_400),
                    hours(secs)
                )
            } else {
                String::new()
            };
            body.push_str(&rect(x, TOP + row * STEP, secs, &title));
        }
    }
    let key: String = [0, 1, 3_600, 7_200, 14_400]
        .iter()
        .enumerate()
        .map(|(i, secs)| rect(i as i64 * STEP, 0, *secs, ""))
        .collect();
    let (w, h) = (LEFT + WEEKS * STEP, TOP + 7 * STEP);
    // On a narrow screen the map scrolls, and `rtl` starts it at today.
    format!(
        "<h2>Verified days</h2>\
         <div style='overflow-x:auto;direction:rtl' tabindex=0 role=region aria-label='Verified days, scrollable'>\
         <svg viewBox='0 0 {w} {h}' style='display:block;width:100%;min-width:600px;max-width:none;height:auto;direction:ltr' \
         role=img aria-label='{summary}'>{body}</svg></div>\
         <p class=muted>{summary}. A darker square is more time (1h, 2h, 4h). \
         <svg viewBox='0 0 {kw} {CELL}' width='{kw}' height='{CELL}' aria-hidden=true>{key}</svg></p>",
        kw = 5 * STEP - (STEP - CELL),
    )
}

/// The section for a profile page. Empty when the last year has no verified day.
pub fn profile_heatmap(conn: &Connection, user: i64, at: i64) -> rusqlite::Result<String> {
    let offset = crate::db::user_offset(conn, user)?;
    let today = local_day(at, offset);
    let from = day_start(today - WEEKS * 7, offset);
    let stretches = crate::db::verified_stretches(conn, user, from)?;
    Ok(svg(&per_day(&stretches, offset), today))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-23, a Wednesday.
    const TODAY: i64 = 20_810;
    const DAY: i64 = 86_400;

    #[test]
    fn a_stretch_over_local_midnight_is_split() {
        // UTC+1: local midnight is 23:00 UTC the day before.
        let midnight = TODAY * DAY - 3_600;
        let days = per_day(&[(midnight - 600, midnight + 1_200)], 60);
        assert_eq!(days[&(TODAY - 1)], 600);
        assert_eq!(days[&TODAY], 1_200);
    }

    #[test]
    fn nothing_verified_draws_nothing() {
        assert_eq!(svg(&HashMap::new(), TODAY), "");
        // More than a year old.
        assert_eq!(svg(&HashMap::from([(TODAY - 400, 3_600)]), TODAY), "");
    }

    #[test]
    fn the_map_ends_today_and_names_verified_days_only() {
        assert_eq!(ember_core::utc_date(TODAY * DAY), "2026-12-23");
        let days = HashMap::from([(TODAY, 5 * 3_600), (TODAY - 1, 60), (TODAY + 1, 60)]);
        let out = svg(&days, TODAY);
        assert!(
            out.contains("2 verified days in the last year, 5h 01m in all"),
            "{out}"
        );
        assert!(out.contains("<title>2026-12-23: 5h 00m verified</title>"));
        assert!(!out.contains("2026-12-24"));
        assert_eq!(out.matches("<title>").count(), 2);
        // 52 full weeks, Monday to Wednesday of this one, and 5 key squares.
        assert_eq!(out.matches("<rect").count(), 52 * 7 + 3 + 5);
    }

    #[test]
    fn reads_receipt_times_from_the_database() {
        let conn = crate::db::open(":memory:").unwrap();
        crate::db::create_user(&conn, "luke", "t", 1).unwrap();
        let at = TODAY * DAY + 43_200;
        let sql =
            "INSERT INTO submissions (id, user_id, project, created_at, claimed_secs, receipt,
                   review, win_from, win_to, verified_secs, verified_intervals)
                   VALUES (?1, 1, ?1, 1, 600, '{}', '{}', ?2, ?3, 600, ?4)";
        // Two receipts over the same ten minutes count once.
        for id in ["a", "b"] {
            conn.execute(
                sql,
                rusqlite::params![id, at - 600, at, format!("[[{},{at}]]", at - 600)],
            )
            .unwrap();
        }
        let out = profile_heatmap(&conn, 1, at).unwrap();
        assert!(out.contains("2026-12-23: 10m verified"), "{out}");
    }
}
