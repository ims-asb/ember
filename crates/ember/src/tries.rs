// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember tries`: how many times your tests or program failed before they worked.
//!
//! The shell hook (`tries.sh`, put in by `ember setup terminal`) says which of
//! four kinds of command ended, how long it took and its exit code. That goes in
//! `tries.jsonl`, away from the log: nothing here is an event, so nothing here
//! can earn, carry on or hold time. Running a command is too easy for that to
//! count for anything, so a receipt says the numbers weren't checked.

use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::Path;

use ember_core::receipt::{Stuck, Tried, Tries};
use serde::{Deserialize, Serialize};

use crate::cli::{days_flag, flag};
use crate::explain::clock;
use crate::{control, hooks, store, tz};

const DAY: i64 = 86_400;
const KEEP_SECS: i64 = 91 * DAY;
/// More than this is no longer one try after another.
const GAP: i64 = 90 * 60;
/// About 50,000 notes. Past that the older half goes.
const MAX_BYTES: u64 = 4 * 1024 * 1024;

/// One command that ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Note {
    /// When it started.
    ts: i64,
    project: String,
    what: What,
    secs: i64,
    ok: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum What {
    Test,
    Run,
    Build,
    Flash,
}

impl What {
    fn parse(s: &str) -> Option<What> {
        serde_json::from_value(s.into()).ok()
    }

    /// A build that fails and a run that fails are the same thing not working yet.
    fn tried(self) -> Tried {
        match self {
            What::Test => Tried::Tests,
            What::Run | What::Build => Tried::Program,
            What::Flash => Tried::Board,
        }
    }

    /// Whether it worked, or `None` when the exit code doesn't say.
    fn worked(self, code: i32) -> Option<bool> {
        match code {
            0 => Some(true),
            // Ctrl+C: how you end a game or a server, but not a test.
            130 => (self == What::Run).then_some(true),
            // Not found or not allowed to run, ended from outside, or paused.
            126 | 127 | 143 | 145..=150 => None,
            _ => Some(false),
        }
    }
}

/// From the first failure to the next time it worked.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Story {
    project: String,
    what: Tried,
    start: i64,
    end: i64,
    failed: u32,
    worked: bool,
}

impl Story {
    fn stuck(&self) -> Stuck {
        Stuck {
            what: self.what,
            failed: self.failed,
            mins: u32::try_from((self.end - self.start) / 60).unwrap_or(0),
            worked: self.worked,
        }
    }
}

fn stories(notes: &[Note]) -> Vec<Story> {
    let mut sorted: Vec<&Note> = notes.iter().collect();
    sorted.sort_by_key(|n| n.ts);
    let mut open: BTreeMap<(&str, Tried), Story> = BTreeMap::new();
    let mut done = Vec::new();
    for n in sorted {
        let key = (n.project.as_str(), n.what.tried());
        if open.get(&key).is_some_and(|s| n.ts - s.end > GAP) {
            done.extend(open.remove(&key));
        }
        let end = n.ts + n.secs;
        match (open.get_mut(&key), n.ok) {
            (Some(s), ok) => {
                s.end = s.end.max(end);
                if ok {
                    s.worked = true;
                    done.extend(open.remove(&key));
                } else {
                    s.failed += 1;
                }
            }
            (None, true) => {}
            (None, false) => {
                let story = Story {
                    project: n.project.clone(),
                    what: key.1,
                    start: n.ts,
                    end,
                    failed: 1,
                    worked: false,
                };
                open.insert(key, story);
            }
        }
    }
    done.extend(open.into_values());
    done.sort_by_key(|s| s.start);
    done
}

/// The numbers for a receipt, or `None` when nothing was noted.
fn tally(notes: &[Note]) -> Option<Tries> {
    let stories = stories(notes);
    let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    let tries = Tries {
        runs: count(notes.len()),
        failed: count(notes.iter().filter(|n| !n.ok).count()),
        fixed: count(stories.iter().filter(|s| s.worked).count()),
        // The first of them, when two are as long.
        longest: stories
            .iter()
            .rev()
            .max_by_key(|s| s.failed)
            .map(Story::stuck),
    };
    tries.is_plausible().then_some(tries)
}

fn read(dir: &Path) -> Result<Vec<Note>, String> {
    let path = dir.join("tries.jsonl");
    match std::fs::read_to_string(&path) {
        // A line that was cut off by a full disk is no reason to lose the rest.
        Ok(t) => Ok(t
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

/// Add `note`, and now and then drop what is too old.
fn add(dir: &Path, note: &Note, now: i64) -> Result<(), String> {
    store::create_private_dir(dir).map_err(|e| e.to_string())?;
    store::locked_in(dir, "tries", || {
        let path = dir.join("tries.jsonl");
        let long = std::fs::metadata(&path).is_ok_and(|m| m.len() > MAX_BYTES);
        if long || first(&path).is_some_and(|n| now - n.ts > KEEP_SECS + DAY) {
            let mut kept = read(dir)?;
            kept.retain(|n| now - n.ts <= KEEP_SECS);
            if long {
                kept.drain(..kept.len() / 2);
            }
            let text: String = kept.iter().map(line).collect();
            store::write_private(&path, &text)?;
        }
        let mut options = std::fs::OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options
            .open(&path)
            .and_then(|mut f| f.write_all(line(note).as_bytes()))
            .map_err(|e| format!("cannot write {}: {e}", path.display()))
    })
}

fn line(note: &Note) -> String {
    format!("{}\n", serde_json::to_string(note).expect("json"))
}

fn first(path: &Path) -> Option<Note> {
    let mut line = String::new();
    std::io::BufReader::new(std::fs::File::open(path).ok()?)
        .read_line(&mut line)
        .ok()?;
    serde_json::from_str(&line).ok()
}

/// `ember tries-note KIND --secs N --code N`, from the shell hook. It has no
/// terminal to say anything to.
pub fn note(what: &str, rest: &[&str]) -> Result<(), String> {
    let what = What::parse(what).ok_or_else(|| format!("unknown kind `{what}`"))?;
    let number = |name: &str| -> Result<i64, String> {
        flag(rest, name)?
            .and_then(|v| v.parse().ok())
            .ok_or_else(|| format!("{name} needs a number"))
    };
    let secs = number("--secs")?.clamp(0, 7 * DAY);
    let code = i32::try_from(number("--code")?).map_err(|e| e.to_string())?;
    let Some(ok) = what.worked(code) else {
        return Ok(());
    };
    let dir = store::data_dir()?;
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let now = store::now();
    let project = hooks::project_name(&cwd);
    if control::load(&dir)?.blocks_project(&project, Some(&cwd)) {
        return Ok(());
    }
    let note = Note {
        ts: now - secs,
        project,
        what,
        secs,
        ok,
    };
    add(&dir, &note, now)
}

/// For a receipt of `project` from `from` to `to`.
pub fn summary(project: &str, from: i64, to: i64) -> Result<Tries, String> {
    let mut notes = read(&store::data_dir()?)?;
    notes.retain(|n| n.project == project && (from..=to).contains(&n.ts));
    tally(&notes).ok_or_else(|| {
        format!(
            "no tries were noted for `{project}` in that time. `ember setup terminal` turns them on for \
             your terminal: see `ember tries`, or leave out --tries"
        )
    })
}

/// `ember tries [--days N]`.
pub fn run(rest: &[&str]) -> Result<(), String> {
    let days = days_flag(rest, 7)?.min(KEEP_SECS / DAY);
    let mut notes = read(&store::data_dir()?)?;
    notes.retain(|n| store::now() - n.ts <= days * DAY);
    if notes.is_empty() {
        println!("Nothing noted in the last {days} days.");
        if !crate::terminal::is_on(&crate::setup::home()?) {
            println!("To note when your tests or program fail in a terminal: ember setup terminal");
        }
        return Ok(());
    }
    let stories = stories(&notes);
    println!("Tries in your terminal (last {days} days)\n");
    let offset = i64::from(tz::utc_offset_minutes()) * 60;
    for s in &stories {
        let at = s.start + offset;
        println!(
            "  {} {}  {}: {}",
            ember_core::utc_date(at),
            clock(at),
            s.project,
            s.stuck()
        );
    }
    if stories.is_empty() {
        println!("  Nothing failed.");
    }
    println!(
        "\n{} noted. Only what ran in a terminal with Ember's line in it. It never changes your time.",
        ember_core::receipt::runs(u32::try_from(notes.len()).unwrap_or(u32::MAX))
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_798_880_000;

    fn note(min: i64, what: What, ok: bool) -> Note {
        Note {
            ts: NOW + min * 60,
            project: "game".into(),
            what,
            secs: 60,
            ok,
        }
    }

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ember-tries-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_story_runs_from_the_first_failure_until_it_works() {
        let notes = [
            note(0, What::Test, true),
            note(1, What::Test, false),
            note(5, What::Run, false),
            note(10, What::Test, false),
            note(20, What::Test, false),
            note(37, What::Test, false),
            // A build that works ends what a run that failed began.
            note(38, What::Build, true),
            note(38, What::Test, true),
            note(50, What::Test, true),
            note(60, What::Flash, false),
        ];
        let said: Vec<String> = stories(&notes)
            .iter()
            .map(|s| s.stuck().to_string())
            .collect();
        assert_eq!(
            said,
            [
                "tests failed 4 times over 38 min, then worked",
                "the program failed once over 34 min, then worked",
                "flashing the board failed once over 1 min, and didn't work yet",
            ]
        );
        let t = tally(&notes).unwrap();
        assert_eq!((t.runs, t.failed, t.fixed), (10, 6, 2));
        assert_eq!(t.longest.unwrap().failed, 4);
    }

    #[test]
    fn a_long_break_or_another_project_is_another_story() {
        let mut other = note(3, What::Test, true);
        other.project = "site".into();
        let notes = [
            note(0, What::Test, false),
            other,
            note(1 + 90, What::Test, false),
            note(3 + 2 * 90, What::Test, true),
        ];
        let got: Vec<(u32, bool)> = stories(&notes)
            .iter()
            .map(|s| (s.failed, s.worked))
            .collect();
        assert_eq!(got, [(2, false)]);
        assert_eq!(tally(&[]), None);
        // With nothing that failed there is nothing longest.
        assert_eq!(tally(&notes[1..2]).unwrap().longest, None);
    }

    #[test]
    fn an_exit_code_that_says_nothing_is_left_out() {
        for what in [What::Test, What::Run, What::Build, What::Flash] {
            assert_eq!(what.worked(0), Some(true));
            for code in [1, 2, 101, 134, 139] {
                assert_eq!(what.worked(code), Some(false), "{code}");
            }
            for code in [126, 127, 143, 148] {
                assert_eq!(what.worked(code), None, "{code}");
            }
        }
        assert_eq!(What::Run.worked(130), Some(true));
        assert_eq!(What::Test.worked(130), None);
    }

    #[test]
    fn old_notes_go() {
        let dir = temp("old");
        let (mut old, new) = (note(0, What::Test, false), note(0, What::Run, true));
        old.ts -= 100 * DAY;
        add(&dir, &old, old.ts).unwrap();
        add(&dir, &new, NOW).unwrap();
        add(&dir, &new, NOW).unwrap();
        assert_eq!(read(&dir).unwrap(), [new.clone(), new]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
