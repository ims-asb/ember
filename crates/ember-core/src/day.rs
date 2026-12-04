//! Calendar days and per-day totals, without a date library.

use std::collections::BTreeMap;

use crate::credit::{credit, ProjectTotals, Rules};
use crate::event::Event;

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

/// Credit events day by day (UTC). Keys are `(date, project)`.
///
/// Each day is credited on its own, so a stretch running past midnight is split
/// at the first event after midnight. That loses at most a couple of minutes.
pub fn credit_by_day(events: &[Event], rules: Rules) -> BTreeMap<(String, String), ProjectTotals> {
    let mut days: BTreeMap<String, Vec<Event>> = BTreeMap::new();
    for e in events {
        days.entry(utc_date(e.ts)).or_default().push(e.clone());
    }
    let mut out = BTreeMap::new();
    for (date, evs) in days {
        for (project, totals) in credit(&evs, rules) {
            out.insert((date.clone(), project), totals);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::EventKind;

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
}
