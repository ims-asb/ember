// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember read-check`: how many AI lines were on your screen in VS Code before
//! you committed them.
//!
//! The VS Code extension does the looking and gives two numbers a commit. They
//! are kept per project and day in `read-check.json`, away from the log: nothing
//! here is an event, so nothing here can earn, change or hold time. No file
//! names and no code reach this program.

use std::collections::BTreeMap;
use std::path::Path;

use ember_core::receipt::ReadCheck;
use serde::{Deserialize, Serialize};

use crate::cli::{days_flag, flag, truncate};
use crate::{control, hooks, store, tz};

const DAY: i64 = 86_400;
/// A receipt covers 90 days at most, and its first day may be a part of one.
const KEEP_DAYS: i64 = 91;
/// Lines are marked while an AI tool was used in the project this recently.
const AI_DAYS: i64 = 7;
/// How much of the end of the log is looked at for that.
const TAIL: u64 = 1024 * 1024;

#[derive(Default, Serialize, Deserialize)]
struct File {
    /// By project, then by your own day (days since 1970).
    #[serde(default)]
    projects: BTreeMap<String, BTreeMap<i64, ReadCheck>>,
}

impl File {
    /// What `project` has for the days that `[from, to]` touches.
    fn sum(&self, project: &str, from: i64, to: i64, offset: i64) -> ReadCheck {
        let days = day(from, offset)..=day(to, offset);
        let mut sum = ReadCheck::default();
        for c in self
            .projects
            .get(project)
            .into_iter()
            .flat_map(|p| p.range(days.clone()))
            .map(|(_, c)| c)
        {
            sum.lines = sum.lines.saturating_add(c.lines);
            sum.seen = sum.seen.saturating_add(c.seen);
        }
        sum
    }
}

fn day(ts: i64, offset: i64) -> i64 {
    (ts + offset).div_euclid(DAY)
}

fn offset() -> i64 {
    i64::from(tz::utc_offset_minutes()) * 60
}

fn load(dir: &Path) -> Result<File, String> {
    let path = dir.join("read-check.json");
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(File::default()),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    serde_json::from_str(&text).map_err(|e| format!("{} is damaged: {e}", path.display()))
}

pub fn run(rest: &[&str]) -> Result<(), String> {
    let dir = store::data_dir()?;
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let now = store::now();
    if rest.contains(&"--check") {
        let on = allowed(&dir, &cwd)? && ai_used(&hooks::project_name(&cwd), now)?;
        println!("{}", if on { "on" } else { "off" });
        return Ok(());
    }
    match (flag(rest, "--lines")?, flag(rest, "--seen")?) {
        (None, None) => show(&dir, now, days_flag(rest, 7)?),
        (Some(lines), Some(seen)) => {
            let number = |s: &str| {
                s.parse::<u32>()
                    .map_err(|_| format!("expected a number, got `{s}`"))
            };
            let count = ReadCheck {
                lines: number(lines)?,
                seen: number(seen)?,
            };
            if !allowed(&dir, &cwd)? {
                return Err("nothing was kept: Ember is paused, or this folder is excluded".into());
            }
            add(&dir, &hooks::project_name(&cwd), count, now, offset())
        }
        _ => Err("--lines and --seen go together".into()),
    }
}

/// Whether Ember may keep anything about work in this folder.
fn allowed(dir: &Path, cwd: &Path) -> Result<bool, String> {
    let project = hooks::project_name(cwd);
    Ok(!control::load(dir)?.blocks_project(&project, Some(cwd)))
}

fn ai_used(project: &str, now: i64) -> Result<bool, String> {
    Ok(store::recent(TAIL)?
        .iter()
        .any(|e| e.kind.is_ai() && e.project == project && now - e.ts <= AI_DAYS * DAY))
}

fn add(dir: &Path, project: &str, c: ReadCheck, now: i64, offset: i64) -> Result<(), String> {
    if !c.is_plausible() {
        return Err("those numbers don't add up".into());
    }
    store::create_private_dir(dir).map_err(|e| e.to_string())?;
    store::locked_in(dir, "read-check", || {
        let mut file = load(dir)?;
        let today = day(now, offset);
        for days in file.projects.values_mut() {
            days.retain(|d, _| (today - KEEP_DAYS..=today + 1).contains(d));
        }
        file.projects.retain(|_, days| !days.is_empty());
        let sum = file
            .projects
            .entry(project.to_string())
            .or_default()
            .entry(today)
            .or_default();
        sum.lines = sum.lines.saturating_add(c.lines);
        sum.seen = sum.seen.saturating_add(c.seen);
        let text = serde_json::to_string_pretty(&file).expect("json");
        store::write_private(&dir.join("read-check.json"), &text)
    })
}

/// For a receipt of `project` from `from` to `to`. Counts are kept by day, so
/// the whole of the first day is in it.
pub fn summary(project: &str, from: i64, to: i64) -> Result<ReadCheck, String> {
    let sum = load(&store::data_dir()?)?.sum(project, from, to, offset());
    if sum.is_plausible() {
        return Ok(sum);
    }
    Err(format!(
        "there is no read check for `{project}` in that time. VS Code counts AI lines when you commit: \
         see `ember read-check`, or leave out --read-check"
    ))
}

fn show(dir: &Path, now: i64, days: i64) -> Result<(), String> {
    let file = load(dir)?;
    let days = days.min(KEEP_DAYS);
    let rows: Vec<(&String, ReadCheck)> = file
        .projects
        .keys()
        .map(|p| (p, file.sum(p, now - (days - 1) * DAY, now, offset())))
        .filter(|(_, c)| c.lines > 0)
        .collect();
    if rows.is_empty() {
        println!(
            "Nothing counted in the last {days} days.\n\
             With Ember's VS Code extension open, AI lines get a mark until they were on your \
             screen long enough to read, and are counted when you commit."
        );
        return Ok(());
    }
    println!("AI lines you committed (last {days} days)\n");
    println!("{:<24} {:>9} {:>10}", "project", "lines", "on screen");
    for (project, c) in rows {
        println!(
            "{:<24} {:>9} {:>10}",
            truncate(project, 24),
            c.lines,
            c.seen
        );
    }
    println!(
        "\nOnly what VS Code showed. Ember can't tell whether you read it, or what you read in an\n\
         AI tool's own window. It never changes your time."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_798_880_000;

    fn temp(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ember-readcheck-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn count(lines: u32, seen: u32) -> ReadCheck {
        ReadCheck { lines, seen }
    }

    #[test]
    fn counts_add_up_by_project_and_day() {
        let dir = temp("add");
        add(&dir, "game", count(10, 4), NOW - 3 * DAY, 0).unwrap();
        add(&dir, "game", count(5, 5), NOW, 0).unwrap();
        add(&dir, "game", count(1, 0), NOW, 0).unwrap();
        add(&dir, "site", count(7, 7), NOW, 0).unwrap();
        let file = load(&dir).unwrap();
        assert_eq!(file.sum("game", NOW - DAY, NOW, 0), count(6, 5));
        assert_eq!(file.sum("game", NOW - 5 * DAY, NOW, 0), count(16, 9));
        assert_eq!(file.sum("other", 0, NOW, 0), count(0, 0));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn old_days_go_and_numbers_that_dont_fit_are_refused() {
        let dir = temp("old");
        add(&dir, "old", count(10, 4), NOW - 100 * DAY, 0).unwrap();
        for bad in [count(0, 0), count(3, 4)] {
            assert!(add(&dir, "game", bad, NOW, 0).is_err());
        }
        add(&dir, "game", count(1, 1), NOW, 0).unwrap();
        assert_eq!(load(&dir).unwrap().projects.len(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_file_holds_a_project_a_day_and_two_numbers() {
        let dir = temp("file");
        add(&dir, "game", count(10, 4), NOW, 0).unwrap();
        let text = std::fs::read_to_string(dir.join("read-check.json")).unwrap();
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        let day = (NOW / DAY).to_string();
        assert_eq!(
            v,
            serde_json::json!({"projects": {"game": {day: {"lines": 10, "seen": 4}}}})
        );
        assert!(!dir.join("ledger.jsonl").exists(), "no event is logged");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
