//! `ember goal`: a daily or weekly time goal, overall or for one project.
//!
//! Goals are kept on this computer in `goals.json`, and progress is worked out
//! from the local log. The live dashboard (PR #38) will add a server goals API
//! (`PUT /api/goals` with `daily_secs` and `weekly_secs`, no per-project
//! goals). When that is merged, only `load`, `save` and the two `*_secs`
//! lookups in `main.rs`'s `goal` command need to change: everything else here
//! works on the plain `Goal` list.

use std::path::Path;

use ember_core::{credit, Filing, Rules};
use serde::{Deserialize, Serialize};

use crate::store;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Period {
    Daily,
    Weekly,
}

impl Period {
    pub fn name(self) -> &'static str {
        match self {
            Period::Daily => "daily",
            Period::Weekly => "weekly",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Goal {
    pub period: Period,
    /// `None` means all projects together.
    pub project: Option<String>,
    pub secs: i64,
}

#[derive(Default, Serialize, Deserialize)]
struct File {
    #[serde(default)]
    goals: Vec<Goal>,
}

fn path(dir: &Path) -> std::path::PathBuf {
    dir.join("goals.json")
}

/// The saved goals. A missing file means none; a damaged one is an error.
pub fn load(dir: &Path) -> Result<Vec<Goal>, String> {
    let text = match std::fs::read_to_string(path(dir)) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("cannot read {}: {e}", path(dir).display())),
    };
    let file: File = serde_json::from_str(&text)
        .map_err(|e| format!("{} is damaged: {e}", path(dir).display()))?;
    Ok(file.goals)
}

fn save(dir: &Path, goals: Vec<Goal>) -> Result<(), String> {
    store::create_private_dir(dir).map_err(|e| e.to_string())?;
    let text = serde_json::to_string_pretty(&File { goals }).expect("json");
    store::write_private(&path(dir), &text)
}

/// Add a goal, replacing the one for the same period and project.
pub fn set(dir: &Path, goal: Goal) -> Result<(), String> {
    let mut goals = load(dir)?;
    goals.retain(|g| !(g.period == goal.period && g.project == goal.project));
    goals.push(goal);
    save(dir, goals)
}

/// Remove the goals that match. `None` matches everything, so
/// `clear(dir, None, None)` removes them all. Returns how many went.
pub fn clear(dir: &Path, period: Option<Period>, project: Option<&str>) -> Result<usize, String> {
    let goals = load(dir)?;
    let before = goals.len();
    let kept: Vec<Goal> = goals
        .into_iter()
        .filter(|g| {
            let period_hit = period.is_none_or(|p| p == g.period);
            let project_hit = project.is_none_or(|p| g.project.as_deref() == Some(p));
            !(period_hit && project_hit)
        })
        .collect();
    let removed = before - kept.len();
    if removed > 0 {
        save(dir, kept)?;
    }
    Ok(removed)
}

/// Hours like `2`, `1.5` or `0.25` as seconds. At most 24 a day, 168 a week.
pub fn parse_hours(text: &str, period: Period) -> Result<i64, String> {
    let max = match period {
        Period::Daily => 24.0,
        Period::Weekly => 168.0,
    };
    let hours: f64 = text
        .parse()
        .ok()
        .filter(|h: &f64| h.is_finite() && *h > 0.0 && *h <= max)
        .ok_or(format!(
            "hours must be a number above 0 and at most {max}, got `{text}`"
        ))?;
    Ok((hours * 3600.0).round() as i64)
}

/// Unix time when the day (or Monday-start week) containing `now` began on
/// the user's clock (`offset_secs` east of UTC).
pub fn period_start(period: Period, now: i64, offset_secs: i64) -> i64 {
    let day = (now + offset_secs).div_euclid(86_400);
    let first = match period {
        Period::Daily => day,
        // 1970-01-01 was a Thursday, so day 0 is 3 days after a Monday.
        Period::Weekly => day - (day + 3).rem_euclid(7),
    };
    first * 86_400 - offset_secs
}

/// Credited seconds towards a goal, from `events` (any period).
pub fn progress<E: Filing + Clone>(goal: &Goal, events: &[E], now: i64, offset_secs: i64) -> i64 {
    let since = period_start(goal.period, now, offset_secs);
    let recent: Vec<E> = events
        .iter()
        .filter(|e| (since..=now).contains(&e.event().ts))
        .cloned()
        .collect();
    let totals = credit(&recent, Rules::default());
    match &goal.project {
        Some(p) => totals.get(p).map_or(0, |t| t.credited),
        None => totals.values().map(|t| t.credited).sum(),
    }
}

/// One line for `ember goal`.
pub fn describe(goal: &Goal, done: i64) -> String {
    let what = goal.project.as_deref().unwrap_or("all projects");
    let percent = done * 100 / goal.secs.max(1);
    let state = if done >= goal.secs { " (reached)" } else { "" };
    format!(
        "{:<7} {:<24} {} of {} ({percent}%){state}",
        goal.period.name(),
        what,
        crate::cli::duration(done),
        crate::cli::duration(goal.secs),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ember_core::{Event, EventKind};

    fn temp() -> std::path::PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "ember-goals-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn goal(period: Period, project: Option<&str>, secs: i64) -> Goal {
        Goal {
            period,
            project: project.map(String::from),
            secs,
        }
    }

    fn edit(ts: i64, project: &str) -> Event {
        Event {
            session: None,
            ts,
            project: project.into(),
            tool: "vscode".into(),
            diff: None,
            kind: EventKind::HumanEdit,
        }
    }

    #[test]
    fn no_file_means_no_goals() {
        assert!(load(&temp()).unwrap().is_empty());
    }

    #[test]
    fn set_replaces_the_same_goal_and_keeps_others() {
        let dir = temp();
        set(&dir, goal(Period::Daily, None, 3600)).unwrap();
        set(&dir, goal(Period::Weekly, None, 7200)).unwrap();
        set(&dir, goal(Period::Daily, Some("game"), 1800)).unwrap();
        set(&dir, goal(Period::Daily, None, 5400)).unwrap();
        let goals = load(&dir).unwrap();
        assert_eq!(goals.len(), 3);
        assert!(goals.contains(&goal(Period::Daily, None, 5400)));
        assert!(!goals.contains(&goal(Period::Daily, None, 3600)));
    }

    #[test]
    fn clear_matches_period_and_project() {
        let dir = temp();
        set(&dir, goal(Period::Daily, None, 3600)).unwrap();
        set(&dir, goal(Period::Weekly, None, 7200)).unwrap();
        set(&dir, goal(Period::Daily, Some("game"), 1800)).unwrap();
        assert_eq!(clear(&dir, Some(Period::Weekly), None).unwrap(), 1);
        assert_eq!(clear(&dir, None, Some("game")).unwrap(), 1);
        assert_eq!(load(&dir).unwrap().len(), 1);
        assert_eq!(clear(&dir, None, Some("nope")).unwrap(), 0);
        assert_eq!(clear(&dir, None, None).unwrap(), 1);
        assert!(load(&dir).unwrap().is_empty());
    }

    #[test]
    fn a_damaged_file_is_an_error_not_a_reset() {
        let dir = temp();
        std::fs::write(dir.join("goals.json"), "{nope").unwrap();
        assert!(load(&dir).unwrap_err().contains("damaged"));
        assert!(set(&dir, goal(Period::Daily, None, 60)).is_err());
    }

    #[test]
    fn hours_are_checked() {
        assert_eq!(parse_hours("2", Period::Daily), Ok(7200));
        assert_eq!(parse_hours("1.5", Period::Weekly), Ok(5400));
        assert_eq!(parse_hours("24", Period::Daily), Ok(86_400));
        for bad in ["0", "-1", "25", "abc", "", "NaN", "inf"] {
            assert!(parse_hours(bad, Period::Daily).is_err(), "{bad}");
        }
        assert!(parse_hours("100", Period::Weekly).is_ok());
        assert!(parse_hours("169", Period::Weekly).is_err());
    }

    #[test]
    fn periods_start_at_the_users_midnight_and_monday() {
        let now = 1_796_360_508; // Friday 2026-12-04 05:01 UTC
        let day = period_start(Period::Daily, now, 0);
        assert_eq!(ember_core::utc_minute(day), "2026-12-04 00:00 UTC");
        let week = period_start(Period::Weekly, now, 0);
        assert_eq!(ember_core::utc_minute(week), "2026-11-30 00:00 UTC"); // Monday
                                                                          // At UTC-8 it is still Thursday evening.
        let day = period_start(Period::Daily, now, -8 * 3600);
        assert_eq!(ember_core::utc_minute(day), "2026-12-03 08:00 UTC");
        // On a Monday the week starts that day.
        let monday = 1_796_342_400 - 4 * 86_400 + 3_600; // 2026-11-30 01:00 UTC
        assert_eq!(period_start(Period::Weekly, monday, 0), monday - 3_600);
        // On a Sunday it started six days before.
        let sunday = monday + 6 * 86_400;
        assert_eq!(period_start(Period::Weekly, sunday, 0), monday - 3_600);
    }

    #[test]
    fn progress_counts_only_this_period_and_project() {
        let now = 1_796_360_508; // 05:01 UTC Friday
        let midnight = period_start(Period::Daily, now, 0);
        let events = vec![
            // Yesterday: counts for the week, not the day.
            edit(midnight - 3_600, "game"),
            edit(midnight - 3_540, "game"),
            // Today, 60s in "game" and 60s in "site".
            edit(midnight + 100, "game"),
            edit(midnight + 160, "game"),
            edit(midnight + 4_000, "site"),
            edit(midnight + 4_060, "site"),
        ];
        let d = |project: Option<&str>| goal(Period::Daily, project, 3600);
        assert_eq!(progress(&d(None), &events, now, 0), 120);
        assert_eq!(progress(&d(Some("game")), &events, now, 0), 60);
        assert_eq!(progress(&d(Some("none")), &events, now, 0), 0);
        let w = goal(Period::Weekly, None, 3600);
        assert_eq!(progress(&w, &events, now, 0), 180);
    }

    #[test]
    fn descriptions_show_progress_and_reaching_the_goal() {
        let g = goal(Period::Daily, Some("game"), 7200);
        let line = describe(&g, 3600);
        assert!(line.contains("daily") && line.contains("game"), "{line}");
        assert!(line.contains("1h 00m of 2h 00m (50%)"), "{line}");
        assert!(!line.contains("reached"));
        assert!(describe(&g, 7300).contains("reached"));
        assert!(describe(&goal(Period::Weekly, None, 60), 0).contains("all projects"));
    }
}
