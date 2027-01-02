// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember move`: put time that was logged under the wrong project under the
//! right one. The log is never edited: a move is two new entries at its end,
//! and so is an undo (see `ember_core::moves`).
//!
//! Time that is already on a submitted receipt can't be moved, in either
//! direction. This computer keeps its own list of what it submitted, and a
//! signed-in account also asks the server, which knows about older ones.

use std::path::Path;

use ember_core::moves::{self, Move};
use serde::{Deserialize, Serialize};

use crate::cli::{duration, flag, valid_date};
use crate::{device, remote, store, sync, tz};

const DAY: i64 = 86_400;

/// A submitted receipt: whose time it holds, and from when to when.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Submitted {
    pub project: String,
    pub from: i64,
    pub to: i64,
    /// When it was submitted.
    pub created_at: i64,
    /// Which computer's log it came from. Empty when that isn't known.
    #[serde(default)]
    pub device: String,
}

fn submitted_path(dir: &Path) -> std::path::PathBuf {
    dir.join("submitted.jsonl")
}

/// Remember a receipt that was just submitted from this computer.
pub fn record_submitted(dir: &Path, s: &Submitted) -> Result<(), String> {
    use std::io::Write;
    let path = submitted_path(dir);
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    writeln!(file, "{}", serde_json::to_string(s).expect("json")).map_err(|e| e.to_string())
}

fn load_submitted(dir: &Path) -> Vec<Submitted> {
    std::fs::read_to_string(submitted_path(dir))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// The end of the last receipt for `project` sent from this computer.
pub fn submitted_until(dir: &Path, project: &str) -> Option<i64> {
    let sent = load_submitted(dir).into_iter();
    sent.filter(|s| s.project == project).map(|s| s.to).max()
}

/// Every receipt that could hold this computer's time.
fn all_submitted() -> Result<Vec<Submitted>, String> {
    let mut all = load_submitted(&store::data_dir()?);
    if let Ok(cfg) = sync::load_config() {
        let list = sync::submitted(&cfg).map_err(|e| {
            format!(
                "couldn't check which time is already on a submitted receipt, so nothing was moved ({e})"
            )
        })?;
        all.extend(list);
    }
    let me = device::current().unwrap_or_default();
    all.retain(|s| s.device.is_empty() || s.device == me);
    Ok(all)
}

/// The receipt for `project`, submitted at `since` or later, whose window
/// holds one of `times`.
fn on_receipt<'a>(
    receipts: &'a [Submitted],
    project: &str,
    times: &[i64],
    since: i64,
) -> Option<&'a Submitted> {
    receipts.iter().find(|s| {
        s.project == project
            && s.created_at >= since
            && times.iter().any(|t| (s.from..=s.to).contains(t))
    })
}

/// `YYYY-MM-DD HH:MM` on the user's clock.
fn local(ts: i64, offset: i64) -> String {
    let text = ember_core::utc_minute(ts + offset);
    text.trim_end_matches(" UTC").to_string()
}

/// `HH:MM` as seconds into the day. `24:00` is the day's end.
pub(crate) fn clock(text: &str) -> Result<i64, String> {
    let bad = || format!("times look like 14:30, got `{text}`");
    let (h, m) = text.split_once(':').ok_or_else(bad)?;
    let digits = |s: &str| !s.is_empty() && s.len() <= 2 && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(h) || m.len() != 2 || !digits(m) {
        return Err(bad());
    }
    let (h, m): (i64, i64) = (h.parse().map_err(|_| bad())?, m.parse().map_err(|_| bad())?);
    let secs = h * 3_600 + m * 60;
    if m > 59 || secs > DAY {
        return Err(bad());
    }
    Ok(secs)
}

/// The time range asked for, first and last second included.
fn range(rest: &[&str], now: i64, offset: i64) -> Result<(i64, i64), String> {
    let (start, end) = (flag(rest, "--start")?, flag(rest, "--end")?);
    let Some(date) = flag(rest, "--date")? else {
        if start.is_some() || end.is_some() {
            return Err("--start and --end need a day: add --date YYYY-MM-DD".into());
        }
        return Ok((0, now));
    };
    let midnight = Some(date)
        .filter(|d| valid_date(d))
        .and_then(|d| ember_core::parse_rfc3339(&format!("{d}T00:00:00Z")))
        .ok_or(format!("--date needs YYYY-MM-DD, got `{date}`"))?
        - offset;
    let first = midnight + start.map_or(Ok(0), clock)?;
    let last = midnight + end.map_or(Ok(DAY), clock)? - 1;
    if last < first {
        return Err("--end has to be later than --start".into());
    }
    if first > now {
        return Err("that time hasn't happened yet".into());
    }
    Ok((first, last.min(now)))
}

/// The rules the server has for project names, so a move can't stop a sync.
fn check_name(name: &str) -> Result<(), String> {
    if name.trim().is_empty() || name.len() > 100 || name.chars().any(char::is_control) {
        return Err("a project name is 1 to 100 characters, with no line breaks".into());
    }
    Ok(())
}

pub fn run(rest: &[&str]) -> Result<(), String> {
    match rest {
        ["list"] => list(),
        ["undo"] => undo(None),
        ["undo", id] if !id.starts_with('-') => undo(Some(
            id.parse()
                .map_err(|_| format!("`{id}` isn't a move number (see `ember move list`)"))?,
        )),
        [first, ..] if first.starts_with("--") => make(rest),
        _ => Err(
            "use `ember move --from OLD --to NEW [--date YYYY-MM-DD [--start HH:MM] [--end HH:MM]]`, \
             `ember move list` or `ember move undo [NUMBER]`"
                .into(),
        ),
    }
}

fn make(rest: &[&str]) -> Result<(), String> {
    remote::check_may_move()?;
    let from =
        flag(rest, "--from")?.ok_or("say which project the time is under now: --from OLD")?;
    let to = flag(rest, "--to")?.ok_or("say which project it belongs to: --to NEW")?;
    check_name(to)?;
    if from == to {
        return Err("--from and --to are the same project".into());
    }
    let offset = i64::from(tz::utc_offset_minutes()) * 60;
    let now = store::now();
    let (start, end) = range(rest, now, offset)?;
    let receipts = all_submitted()?;
    let mut known = false;
    let mut done = (0, 0, 0);
    store::append_from(|entries| {
        let plan = moves::plan(entries, from, start, end);
        let (Some(&first), Some(&last)) = (plan.times.iter().min(), plan.times.iter().max()) else {
            return Err(nothing_to_move(entries, from));
        };
        if let Some(r) = on_receipt(&receipts, from, &plan.times, 0) {
            return Err(format!(
                "nothing was moved: some of that time is on a receipt already submitted for `{from}` \
                 ({} to {}). Pick time outside it with --date, --start and --end.",
                local(r.from, offset),
                local(r.to, offset)
            ));
        }
        known = entries.iter().any(|e| e.event.project == to);
        let id = entries.len() as u64;
        done = (id, plan.secs, first);
        Ok(moves::move_events(
            id,
            now,
            (from, to),
            (first, last),
            plan.secs,
        ))
    })?;
    let (id, secs, first) = done;
    println!(
        "Moved {} from `{from}` to `{to}` (move {id}).",
        duration(secs)
    );
    if !known {
        println!("`{to}` is a new project name here. If that's a typo: `ember move undo {id}`.");
    }
    println!(
        "Your log wasn't changed: the move is a new entry in it, and `ember move undo {id}` takes it back.\n\
         A receipt for `{to}` that includes this time will show the move and name `{from}`."
    );
    resend(first);
    Ok(())
}

fn nothing_to_move(entries: &[ember_core::Entry], from: &str) -> String {
    if moves::list(entries)
        .iter()
        .any(|m| !m.undone && m.to == from)
    {
        format!(
            "nothing logged under `{from}` then that isn't moved already. Time that was moved into \
             `{from}` can't be moved on: undo that move first (`ember move list`)."
        )
    } else {
        format!("nothing logged under `{from}` then (see `ember report` for your projects)")
    }
}

fn list() -> Result<(), String> {
    let all = moves::list(&store::load()?);
    if all.is_empty() {
        println!("No moves yet. `ember move --from OLD --to NEW` makes one.");
        return Ok(());
    }
    let offset = i64::from(tz::utc_offset_minutes()) * 60;
    for m in all {
        println!("{}", line(&m, offset));
    }
    Ok(())
}

fn line(m: &Move, offset: i64) -> String {
    let span = format!("{} to {}", local(m.start, offset), local(m.end, offset));
    format!(
        "{:>6}  {} from `{}` to `{}`, {span}, made {}{}",
        m.id,
        duration(m.secs),
        m.from,
        m.to,
        local(m.at, offset),
        if m.undone { " (undone)" } else { "" }
    )
}

/// Undo move `id`, or the newest one that still stands.
fn undo(id: Option<u64>) -> Result<(), String> {
    remote::check_may_move()?;
    let receipts = all_submitted()?;
    let now = store::now();
    let mut done = None;
    store::append_from(|entries| {
        let all = moves::list(entries);
        let m = match id {
            Some(id) => all
                .iter()
                .find(|m| m.id == id)
                .ok_or(format!("there is no move {id} (see `ember move list`)"))?,
            None => all
                .iter()
                .rev()
                .find(|m| !m.undone)
                .ok_or("there is no move to undo")?,
        };
        if m.undone {
            return Err(format!("move {} is already undone", m.id));
        }
        let times = moves::held_times(entries, m.id);
        // A receipt from before the move can't have this time on it.
        if on_receipt(&receipts, &m.to, &times, m.at).is_some() {
            return Err(format!(
                "move {} stays: its time is on a receipt already submitted for `{}`",
                m.id, m.to
            ));
        }
        done = Some((m.clone(), times.iter().min().copied()));
        Ok(moves::undo_events(m, now))
    })?;
    if let Some((m, first)) = done {
        println!(
            "Undid move {}: {} is back in `{}`.",
            m.id,
            duration(m.secs),
            m.from
        );
        if let Some(first) = first {
            resend(first);
        }
    }
    Ok(())
}

/// Days that were already synced changed, so the next sync has to reach back
/// to `first`. If you're signed in, sync now; if that fails, a later one will.
fn resend(first: i64) {
    let Ok(dir) = store::data_dir() else { return };
    sync::want_resend(&dir, first);
    if sync::load_config().is_ok() {
        if let Err(e) = crate::cli::run_sync(&[]) {
            eprintln!("ember: your profile will catch up on the next sync ({e})");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOON: i64 = 1_796_385_600; // 2026-12-04 12:00 UTC

    #[test]
    fn a_range_is_a_local_day_or_part_of_one() {
        let day = NOON - DAY / 2;
        assert_eq!(range(&[], NOON, 0), Ok((0, NOON)));
        let d = ["--date", "2026-12-03"];
        assert_eq!(range(&d, NOON, 0), Ok((day - DAY, day - 1)));
        // At UTC+8 that day began eight hours earlier.
        let east = 8 * 3_600;
        assert_eq!(
            range(&d, NOON, east),
            Ok((day - DAY - east, day - 1 - east))
        );
        let part = ["--date", "2026-12-03", "--start", "9:30", "--end", "11:00"];
        assert_eq!(
            range(&part, NOON, 0),
            Ok((day - DAY + 34_200, day - DAY + 39_599))
        );
        // Today only reaches up to now.
        assert_eq!(range(&["--date", "2026-12-04"], NOON, 0), Ok((day, NOON)));
    }

    #[test]
    fn bad_ranges_are_refused() {
        for bad in [
            &["--start", "09:00"][..],
            &["--date", "2026-13-40"],
            &["--date", "yesterday"],
            &["--date", "2026-12-05"],
            &["--date", "2026-12-03", "--start", "25:00"],
            &["--date", "2026-12-03", "--start", "9"],
            &["--date", "2026-12-03", "--start", "10:00", "--end", "10:00"],
        ] {
            assert!(range(bad, NOON, 0).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_receipt_blocks_only_its_own_project_and_window() {
        let r = [Submitted {
            project: "game".into(),
            from: 100,
            to: 200,
            created_at: 210,
            device: String::new(),
        }];
        assert!(on_receipt(&r, "game", &[50, 150], 0).is_some());
        assert!(on_receipt(&r, "game", &[50, 201], 0).is_none());
        assert!(on_receipt(&r, "site", &[150], 0).is_none());
        assert!(on_receipt(&r, "game", &[150], 211).is_none());
    }

    #[test]
    fn names_the_server_would_refuse_are_refused_here() {
        assert!(check_name("my game").is_ok());
        for bad in ["", "  ", "a\nb", "a\0b", &"x".repeat(101)] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
    }
}
