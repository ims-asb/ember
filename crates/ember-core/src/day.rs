// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Calendar days and per-day totals, without a date library.

use std::collections::BTreeMap;

use crate::blocks::Block;
use crate::credit::{credit, ProjectTotals, Rules};
use crate::moves::Filing;

/// `YYYY-MM-DD` (UTC) for a unix time, without pulling in a date library.
pub fn utc_date(ts: i64) -> String {
    // Howard Hinnant's days-to-civil algorithm.
    let z = ts.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// `YYYY-MM-DD HH:MM UTC` for a unix time.
pub fn utc_minute(ts: i64) -> String {
    let secs = ts.rem_euclid(86_400);
    format!(
        "{} {:02}:{:02} UTC",
        utc_date(ts),
        secs / 3_600,
        secs % 3_600 / 60
    )
}

/// `YYYY-MM-DDTHH:MM:SSZ` (RFC 3339, UTC) for a unix time.
pub fn utc_rfc3339(ts: i64) -> String {
    let secs = ts.rem_euclid(86_400);
    format!(
        "{}T{:02}:{:02}:{:02}Z",
        utc_date(ts),
        secs / 3_600,
        secs % 3_600 / 60,
        secs % 60
    )
}

/// Unix seconds for an RFC 3339 time like `2026-11-19T10:00:01.123Z` or
/// `2026-11-19T02:00:01-08:00`. Fractions of a second are dropped.
pub fn parse_rfc3339(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b't' | b' ') {
        return None;
    }
    let num = |r: std::ops::Range<usize>| -> Option<i64> {
        let part = s.get(r)?;
        part.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| part.parse().ok())
            .flatten()
    };
    let (y, m, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    if b[13] != b':' || b[16] != b':' {
        return None;
    }
    let (hh, mm, ss) = (num(11..13)?, num(14..16)?, num(17..19)?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    let mut rest = &s[19..];
    if let Some(frac) = rest.strip_prefix('.') {
        let digits = frac.bytes().take_while(u8::is_ascii_digit).count();
        rest = &frac[digits..];
    }
    let offset = match rest {
        "Z" | "z" => 0,
        _ if rest.len() == 6 && rest.as_bytes()[3] == b':' => {
            let sign = match rest.as_bytes()[0] {
                b'+' => 1,
                b'-' => -1,
                _ => return None,
            };
            let oh: i64 = rest[1..3].parse().ok()?;
            let om: i64 = rest[4..6].parse().ok()?;
            sign * (oh * 3_600 + om * 60)
        }
        _ => return None,
    };
    // Howard Hinnant's days-from-civil algorithm.
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hh * 3_600 + mm * 60 + ss - offset)
}

/// Credit events day by day (UTC). Keys are `(date, project)`.
///
/// Your time is credited for each day on its own, so a stretch running past midnight
/// is split at the first event after midnight. That loses at most a couple of
/// minutes. An AI can work alone all night, so that time is cut at midnight instead.
pub fn credit_by_day<E: Filing + Clone>(
    events: &[E],
    rules: Rules,
) -> BTreeMap<(String, String), ProjectTotals> {
    credit_by_day_at(events, rules, 0)
}

/// Like `credit_by_day`, but days are the person's own days: midnight comes
/// `offset_secs` ahead of UTC (positive east of Greenwich).
pub fn credit_by_day_at<E: Filing + Clone>(
    events: &[E],
    rules: Rules,
    offset_secs: i64,
) -> BTreeMap<(String, String), ProjectTotals> {
    let mut days: BTreeMap<String, Vec<E>> = BTreeMap::new();
    for e in events {
        days.entry(utc_date(e.event().ts.saturating_add(offset_secs)))
            .or_default()
            .push(e.clone());
    }
    let mut out = BTreeMap::new();
    for (date, evs) in days {
        for (project, totals) in credit(&evs, rules) {
            let agent_alone = 0;
            out.insert(
                (date.clone(), project),
                ProjectTotals {
                    agent_alone,
                    ..totals
                },
            );
        }
    }
    for (date, stretches) in agent_alone_by_day_at(events, rules, offset_secs) {
        for b in stretches {
            let day = out.entry((date.clone(), b.project)).or_default();
            day.agent_alone += b.end - b.start;
        }
    }
    out
}

/// The time the AI ran on its own, cut at each midnight, by date.
pub fn agent_alone_by_day_at<E: Filing>(
    events: &[E],
    rules: Rules,
    offset_secs: i64,
) -> BTreeMap<String, Vec<Block>> {
    let mut days: BTreeMap<String, Vec<Block>> = BTreeMap::new();
    for mut b in crate::blocks::agent_alone(events, rules) {
        while b.start < b.end {
            let local = b.start.saturating_add(offset_secs);
            // From the start, so it can't pass the end or stand still, whatever
            // the clock said.
            let left = 86_400 - local.rem_euclid(86_400);
            let cut = b.end.min(b.start.saturating_add(left));
            days.entry(utc_date(local)).or_default().push(Block {
                end: cut,
                ..b.clone()
            });
            b.start = cut;
        }
    }
    days
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Event, EventKind};

    #[test]
    fn utc_rfc3339_round_trips() {
        assert_eq!(utc_rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc_rfc3339(1_796_360_508), "2026-12-04T05:01:48Z");
        for ts in [0, 1_796_360_508, 1_800_000_001] {
            assert_eq!(parse_rfc3339(&utc_rfc3339(ts)), Some(ts));
        }
    }

    #[test]
    fn utc_minutes() {
        assert_eq!(utc_minute(0), "1970-01-01 00:00 UTC");
        assert_eq!(utc_minute(1_796_360_508), "2026-12-04 05:01 UTC");
        assert_eq!(utc_minute(-1), "1969-12-31 23:59 UTC");
    }

    #[test]
    fn utc_dates() {
        assert_eq!(utc_date(0), "1970-01-01");
        assert_eq!(utc_date(951_782_400), "2000-02-29");
        assert_eq!(utc_date(1_796_360_508), "2026-12-04");
        assert_eq!(utc_date(-1), "1969-12-31");
    }

    #[test]
    fn totals_split_by_day() {
        let ev = |ts| Event {
            ts,
            project: "p".into(),
            tool: "t".into(),
            kind: EventKind::HumanEdit,
            diff: None,
            session: None,
        };
        let midnight = 1_796_342_400; // 2026-12-04 00:00 UTC
        let events = vec![
            ev(midnight - 120),
            ev(midnight - 60),
            ev(midnight + 60),
            ev(midnight + 120),
        ];
        let by_day = credit_by_day(&events, Rules::default());
        assert_eq!(
            by_day[&("2026-12-03".to_string(), "p".to_string())].credited,
            60
        );
        assert_eq!(
            by_day[&("2026-12-04".to_string(), "p".to_string())].credited,
            60
        );
    }

    #[test]
    fn days_follow_the_offset() {
        let ev = |ts| Event {
            ts,
            project: "p".into(),
            tool: "t".into(),
            kind: EventKind::HumanEdit,
            diff: None,
            session: None,
        };
        let midnight = 1_796_342_400; // 2026-12-04 00:00 UTC
        let events = vec![ev(midnight + 60), ev(midnight + 120)];
        let key = |d: &str| (d.to_string(), "p".to_string());
        // At +14:00 it is already the 4th afternoon; at -12:00 it is still the 3rd.
        let east = credit_by_day_at(&events, Rules::default(), 14 * 3600);
        assert!(east.contains_key(&key("2026-12-04")));
        let west = credit_by_day_at(&events, Rules::default(), -12 * 3600);
        assert!(west.contains_key(&key("2026-12-03")));
        assert!(!west.contains_key(&key("2026-12-04")));
    }

    #[test]
    fn an_ai_that_works_past_midnight_is_split_there() {
        let midnight = 1_796_342_400; // 2026-12-04 00:00 UTC
        let ev = |ts: i64, kind| Event {
            ts: midnight + ts,
            project: "p".into(),
            tool: "t".into(),
            kind,
            diff: None,
            session: None,
        };
        let prompt = EventKind::Prompt(crate::event::PromptStats::from_text(
            "write the whole level editor please",
        ));
        let events = [ev(-3_600, prompt), ev(7_200, EventKind::AgentStop)];
        let alone = |offset| -> Vec<(String, i64)> {
            credit_by_day_at(&events, Rules::default(), offset)
                .into_iter()
                .map(|((date, _), t)| (date, t.agent_alone))
                .collect()
        };
        let days = |a, b| vec![("2026-12-03".into(), a), ("2026-12-04".into(), b)];
        assert_eq!(alone(0), days(3_600, 7_200));
        assert_eq!(alone(-1_800), days(5_400, 5_400));
        // The whole run on one day.
        assert_eq!(alone(-7_200), vec![("2026-12-03".into(), 10_800)]);
    }

    #[test]
    fn rfc3339_round_trips() {
        let t = parse_rfc3339("2026-11-19T10:00:01.123Z").unwrap();
        assert_eq!(t, 1_795_082_401);
        assert_eq!(utc_date(t), "2026-11-19");
        assert_eq!(parse_rfc3339("2026-11-19T02:00:01-08:00"), Some(t));
        assert_eq!(
            parse_rfc3339("2024-02-29T00:00:00Z")
                .map(utc_date)
                .as_deref(),
            Some("2024-02-29")
        );
        assert_eq!(parse_rfc3339("1970-01-01T00:00:00Z"), Some(0));
        for bad in [
            "",
            "2026-11-19",
            "2026-13-01T00:00:00Z",
            "2026-11-19T10:00:01",
            "nope-11-19T10:00:01Z",
        ] {
            assert_eq!(parse_rfc3339(bad), None, "{bad}");
        }
    }
}
