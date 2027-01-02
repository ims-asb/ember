// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember pause` / `resume` / `exclude` / `include`: switches that stop Ember
//! from recording, kept in `control.json` next to the log.
//!
//! The check happens in one place, where events are written to the log
//! (`store::append_all`), so every source obeys it: hooks, the git hook,
//! `ember event` and the Codex import. Events that are dropped are simply
//! never written; resuming does not bring them back.
//!
//! An excluded folder drops an event when either the program was started
//! inside that folder, or the event's project has the same name as the
//! folder's project. (Events carry a project name, not a path, so the name is
//! the only thing a hook that runs elsewhere can be matched on.)
//!
//! Events imported from another tool's logs (Codex, Cline, Pi, Hermes,
//! Freebuff) are not matched on where `ember` runs, which says nothing about the
//! folder those sessions ran in. Whoever reads a session, or a hook's payload,
//! asks `logged_project` instead, which knows the excluded folders.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use ember_core::Event;
use serde::{Deserialize, Serialize};

use crate::{hooks, store};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Excluded {
    pub path: String,
    pub project: String,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Control {
    #[serde(default)]
    pub paused: bool,
    /// When a pause with an end is over. `load` resumes then, on its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_at: Option<i64>,
    #[serde(default)]
    pub excluded: Vec<Excluded>,
    /// Read daily totals from Hackatime at each sync. `None` means never
    /// asked, and acts as off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hackatime: Option<bool>,
    /// When you were told that Ember will add your Hackatime time to one total.
    /// It does so a day later, unless you said no.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hackatime_told: Option<i64>,
    /// Watch for code you change yourself (`handedits`). `None` means you never
    /// chose, and acts as on once `hand_told` is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hand_edits: Option<bool>,
    /// Count coding by hand with no AI tool in use (`activity`). `None` is like
    /// that of `hand_edits`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hand_coding: Option<bool>,
    /// You were shown what those two see and how to turn them off.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hand_told: bool,
    /// Count the time you use the keyboard or mouse in a work app (`activity`).
    /// `None` means you never chose, and acts as on once `activity_told` is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<bool>,
    /// You were shown what `activity` sees and how to turn it off.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub activity_told: bool,
    /// The same for what came later: browsers, and the app under the mouse. Until
    /// then only what you were told about at first is looked at.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub activity_more: bool,
    /// The same again: whether the program in front was started from your project.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub activity_programs: bool,
    /// Art apps whose active time is counted (`ember apps`): id to project,
    /// empty for the app's own name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub apps: BTreeMap<String, String>,
    /// Notice servers you use over SSH and offer to count them (`ssh_seen`).
    /// `None` acts as on: nothing is sent anywhere or set up before you say yes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub servers: Option<bool>,
    /// Start a timelapse on its own when a creative app is in front
    /// (`ember kindle auto`). Only your yes turns it on: `None` means you were
    /// never asked, and acts as off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_timelapse: Option<bool>,
    /// Show today's time as text beside the desktop app's tray icon.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tray_time: bool,
}

fn path(dir: &Path) -> PathBuf {
    dir.join("control.json")
}

/// A missing file means nothing is paused or excluded; a damaged one is an error.
pub fn load(dir: &Path) -> Result<Control, String> {
    let c = read(dir)?;
    if c.pause_over(store::now()).is_none() {
        return Ok(c);
    }
    change(dir, |c| Ok(c.clone()))
}

fn read(dir: &Path) -> Result<Control, String> {
    let text = match std::fs::read_to_string(path(dir)) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Control::default()),
        Err(e) => return Err(format!("cannot read {}: {e}", path(dir).display())),
    };
    serde_json::from_str(&text).map_err(|e| format!("{} is damaged: {e}", path(dir).display()))
}

/// Change the settings. The app, the command line and the hooks can all do this at
/// the same moment, so it happens under a lock, or one change would undo another.
/// The file is replaced in one step: a hook that read half of it would record
/// nothing.
pub(crate) fn change<T>(
    dir: &Path,
    f: impl FnOnce(&mut Control) -> Result<T, String>,
) -> Result<T, String> {
    // Pausing can be the first thing you ever ask of Ember.
    store::create_private_dir(dir).map_err(|e| e.to_string())?;
    store::locked_in(dir, "control", || {
        let mut c = read(dir)?;
        let before = c.clone();
        end_pause(dir, &mut c, store::now())?;
        let out = f(&mut c)?;
        if c != before {
            let text = serde_json::to_string_pretty(&c).expect("json");
            store::write_private(&path(dir), &text)?;
        }
        Ok(out)
    })
}

pub fn set_paused(dir: &Path, paused: bool) -> Result<bool, String> {
    change(dir, |c| {
        let changed = c.paused != paused;
        c.paused = paused;
        c.resume_at = None;
        if changed {
            crate::remote::note_pause(dir, paused, store::now())?;
        }
        Ok(changed)
    })
}

/// Pause until `at`, also when already paused. Returns false if it was.
pub fn pause_until(dir: &Path, at: i64) -> Result<bool, String> {
    let now = store::now();
    if at <= now {
        return Err("a pause has to end later than now".into());
    }
    change(dir, |c| {
        let changed = !c.paused;
        c.paused = true;
        c.resume_at = Some(at);
        if changed {
            crate::remote::note_pause(dir, true, now)?;
        }
        Ok(changed)
    })
}

/// When a pause of `90m`, `2h` or until `tomorrow` ends. At most a week: a
/// longer one is a forgotten one.
pub fn pause_end(how_long: &str, now: i64, offset_secs: i64) -> Result<i64, String> {
    const DAY: i64 = 86_400;
    if how_long == "tomorrow" {
        return Ok(((now + offset_secs).div_euclid(DAY) + 1) * DAY - offset_secs);
    }
    let bad = || format!("expected a time like 30m, 2h or tomorrow, got `{how_long}`");
    let unit = match how_long.chars().last() {
        Some('m') => 60,
        Some('h') => 3_600,
        _ => return Err(bad()),
    };
    let n: i64 = how_long[..how_long.len() - 1].parse().map_err(|_| bad())?;
    match n.checked_mul(unit) {
        Some(secs) if secs > 0 && secs <= 7 * DAY => Ok(now + secs),
        _ => Err("a pause can last from 1 minute to 7 days".into()),
    }
}

/// End a pause whose time is up, from when it was up and not from now: nobody
/// may have looked for hours. Call it with the lock held.
fn end_pause(dir: &Path, c: &mut Control, now: i64) -> Result<(), String> {
    let Some(at) = c.pause_over(now) else {
        return Ok(());
    };
    c.paused = false;
    c.resume_at = None;
    crate::remote::note_pause(dir, false, at)
}

/// Turn reading Hackatime on or off.
pub fn set_hackatime(dir: &Path, on: bool) -> Result<(), String> {
    change(dir, |c| {
        c.hackatime = Some(on);
        Ok(())
    })
}

/// Turn watching for hand edits on or off.
pub fn set_hand_edits(dir: &Path, on: bool) -> Result<(), String> {
    change(dir, |c| {
        c.hand_edits = Some(on);
        Ok(())
    })
}

/// Turn counting hand coding with no AI around on or off. It can't work without
/// the other two, so on turns those on as well.
pub fn set_hand_coding(dir: &Path, on: bool) -> Result<(), String> {
    change(dir, |c| {
        c.hand_coding = Some(on);
        if on {
            c.hand_edits = Some(true);
            c.activity = Some(true);
            c.activity_told = true;
            c.activity_more = true;
            c.activity_programs = true;
            c.hand_told = true;
        }
        Ok(())
    })
}

/// The desktop app's one switch: reading, hand edits and hand coding together.
/// Off forgets that you were told, so nothing here is on by default any more. What
/// you turned off by name stays off.
pub fn set_counting(dir: &Path, on: bool) -> Result<(), String> {
    change(dir, |c| {
        c.count_activity(on);
        if !on {
            c.hand_told = false;
            c.hand_edits = c.hand_edits.filter(|on| !on);
            c.hand_coding = c.hand_coding.filter(|on| !on);
        }
        Ok(())
    })
}

/// Ember was removed from every tool: stop looking at code with no AI around, and
/// say so again before it ever starts anew.
pub fn forget_hand_told(dir: &Path) -> Result<(), String> {
    change(dir, |c| {
        c.hand_told = false;
        c.hand_coding = c.hand_coding.filter(|on| !on);
        Ok(())
    })
}

/// Remember when the person was told about the Hackatime total.
pub fn set_hackatime_told(dir: &Path, now: i64) -> Result<(), String> {
    change(dir, |c| {
        c.hackatime_told = Some(now);
        Ok(())
    })
}

/// Turn counting active time on or off.
pub fn set_activity(dir: &Path, on: bool) -> Result<(), String> {
    change(dir, |c| {
        c.count_activity(on);
        Ok(())
    })
}

/// Turn timelapses that start on their own on or off.
pub fn set_auto_timelapse(dir: &Path, on: bool) -> Result<(), String> {
    change(dir, |c| {
        c.auto_timelapse = Some(on);
        Ok(())
    })
}

/// Turn noticing servers on or off.
pub fn set_servers(dir: &Path, on: bool) -> Result<(), String> {
    change(dir, |c| {
        c.servers = Some(on);
        Ok(())
    })
}

/// Remember that the person was told about it.
pub fn set_activity_told(dir: &Path) -> Result<(), String> {
    change(dir, |c| {
        c.activity_told = true;
        c.activity_more = true;
        c.activity_programs = true;
        c.hand_told = true;
        Ok(())
    })
}

/// The folder as an absolute path, resolving symlinks when it exists.
fn absolute(p: &Path) -> Result<PathBuf, String> {
    if let Ok(real) = p.canonicalize() {
        return Ok(real);
    }
    if p.is_absolute() {
        return Ok(p.to_path_buf());
    }
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    Ok(cwd.join(p))
}

/// Exclude a folder. Returns false if it already was.
pub fn exclude(dir: &Path, folder: &Path) -> Result<(bool, Excluded), String> {
    let abs = absolute(folder)?;
    let entry = Excluded {
        path: abs.to_string_lossy().into_owned(),
        project: hooks::project_name(&abs),
    };
    change(dir, |c| {
        let new = c.excluded.iter().all(|e| e.path != entry.path);
        if new {
            c.excluded.push(entry.clone());
        }
        Ok((new, entry))
    })
}

/// Stop excluding a folder. Returns the entry that was removed, if any.
pub fn include(dir: &Path, folder: &Path) -> Result<Option<Excluded>, String> {
    let abs = absolute(folder)?.to_string_lossy().into_owned();
    change(dir, |c| {
        let at = c.excluded.iter().position(|e| e.path == abs);
        Ok(at.map(|i| c.excluded.remove(i)))
    })
}

/// With links resolved, as excluded folders are kept. For a file that is gone, the
/// nearest folder that is still there counts.
pub(crate) fn real_path(path: &Path) -> PathBuf {
    for a in path.ancestors() {
        if let Ok(real) = a.canonicalize() {
            return match path.strip_prefix(a) {
                Ok(rest) if !rest.as_os_str().is_empty() => real.join(rest),
                _ => real,
            };
        }
    }
    path.to_path_buf()
}

/// The project to log work in `folder` under. In an excluded folder that is the
/// excluded folder's own, which `filter` drops. Its real name wouldn't do: with
/// `~/work` excluded, nothing in an event for `client-a` says it was in there.
pub(crate) fn logged_project(folder: &Path) -> String {
    excluded_project(folder).unwrap_or_else(|| hooks::project_name(folder))
}

/// The project of the excluded folder that `folder` is in, if any.
pub(crate) fn excluded_project(folder: &Path) -> Option<String> {
    // With a damaged file nothing is recorded at all: see `filter`.
    load(&store::data_dir().ok()?).ok()?.excluded_around(folder)
}

impl Control {
    /// When the pause ended, if it had an end and that has passed.
    fn pause_over(&self, now: i64) -> Option<i64> {
        self.resume_at.filter(|at| self.paused && *at <= now)
    }

    fn excluded_around(&self, folder: &Path) -> Option<String> {
        if self.excluded.is_empty() {
            return None;
        }
        let real = real_path(folder);
        self.excluded
            .iter()
            .find(|x| folder.starts_with(&x.path) || real.starts_with(&x.path))
            .map(|x| x.project.clone())
    }

    fn count_activity(&mut self, on: bool) {
        self.activity = Some(on);
        self.activity_told = true;
        self.activity_more = true;
        self.activity_programs = true;
        // On says what all of it does. Off says nothing about hand edits.
        self.hand_told |= on;
    }

    /// Whether code you change yourself is looked for.
    pub fn hand_edits_on(&self) -> bool {
        self.hand_edits.unwrap_or(self.hand_told)
    }

    /// Whether this event must not be recorded. `cwd` is where the program runs.
    pub fn blocks(&self, event: &Event, cwd: Option<&Path>) -> bool {
        self.blocks_project(&event.project, cwd)
    }

    /// The same for anything else kept about a project.
    pub fn blocks_project(&self, project: &str, cwd: Option<&Path>) -> bool {
        self.paused
            || self.excluded.iter().any(|x| {
                project == x.project || cwd.is_some_and(|c| c.starts_with(Path::new(&x.path)))
            })
    }
}

/// The events that may be recorded. Fails (so nothing is written) if the
/// control file is damaged: when in doubt, don't record.
///
/// `here` says whether the events happened where this program runs (a hook,
/// `ember event`), so the working folder counts too. Imported events pass
/// false and are matched on their own project only.
pub fn filter(dir: &Path, events: Vec<Event>, here: bool) -> Result<Vec<Event>, String> {
    let c = load(dir)?;
    if !c.paused && c.excluded.is_empty() {
        return Ok(events);
    }
    let cwd = if here {
        std::env::current_dir()
            .ok()
            .and_then(|d| d.canonicalize().ok())
    } else {
        None
    };
    let (dropped, kept): (Vec<Event>, Vec<Event>) = events
        .into_iter()
        .partition(|e| c.blocks(e, cwd.as_deref()));
    if !c.paused {
        crate::activity::note_excluded(dir, dropped.iter());
    }
    Ok(kept)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ember_core::EventKind;

    fn ev(project: &str) -> Event {
        Event {
            ts: 1,
            project: project.into(),
            tool: "cli".into(),
            kind: EventKind::HumanEdit,
            diff: None,
            session: None,
        }
    }

    fn filter_here(dir: &Path, events: Vec<Event>) -> Result<Vec<Event>, String> {
        filter(dir, events, true)
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ember-control-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn nothing_is_blocked_by_default() {
        let dir = tmp("default");
        assert_eq!(load(&dir).unwrap(), Control::default());
        assert_eq!(filter_here(&dir, vec![ev("a")]).unwrap().len(), 1);
    }

    #[test]
    fn pause_works_before_ember_has_a_folder() {
        let dir = tmp("pause-first").join("not-yet");
        assert!(set_paused(&dir, true).unwrap());
        assert!(load(&dir).unwrap().paused);
    }

    #[test]
    fn pause_blocks_everything_until_resume() {
        let dir = tmp("pause");
        assert!(set_paused(&dir, true).unwrap());
        assert!(!set_paused(&dir, true).unwrap());
        assert!(filter_here(&dir, vec![ev("a"), ev("b")])
            .unwrap()
            .is_empty());
        assert!(set_paused(&dir, false).unwrap());
        assert_eq!(filter_here(&dir, vec![ev("a")]).unwrap().len(), 1);
    }

    #[test]
    fn a_pause_with_an_end_ends_on_its_own() {
        let dir = tmp("pause-until");
        let now = store::now();
        assert!(pause_until(&dir, now).is_err());
        assert!(pause_until(&dir, now + 3_600).unwrap());
        assert!(!pause_until(&dir, now + 7_200).unwrap(), "was paused");
        assert_eq!(load(&dir).unwrap().resume_at, Some(now + 7_200));
        assert!(filter_here(&dir, vec![ev("a")]).unwrap().is_empty());

        // As if the end came 10 minutes ago and nothing looked since.
        let over = Control {
            paused: true,
            resume_at: Some(now - 600),
            ..Default::default()
        };
        std::fs::write(path(&dir), serde_json::to_string(&over).unwrap()).unwrap();
        assert_eq!(filter_here(&dir, vec![ev("a")]).unwrap().len(), 1);
        assert_eq!(read(&dir).unwrap(), Control::default());
        // The pause is noted as over when it was, not when somebody looked.
        assert_eq!(crate::remote::pauses(&dir)[0].1, Some(now - 600));
    }

    #[test]
    fn how_long_a_pause_lasts() {
        let end = |t| pause_end(t, 100_000, 3_600);
        assert_eq!(end("30m"), Ok(101_800));
        assert_eq!(end("2h"), Ok(107_200));
        // Local midnight, an hour east of UTC.
        assert_eq!(end("tomorrow"), Ok(2 * 86_400 - 3_600));
        for bad in [
            "",
            "m",
            "0h",
            "-1h",
            "2",
            "2d",
            "1.5h",
            "999h",
            "9999999999999999999h",
            "1é",
        ] {
            assert!(end(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn pausing_again_after_a_pause_ran_out_is_a_new_pause() {
        let dir = tmp("pause-again");
        let over = Control {
            paused: true,
            resume_at: Some(store::now() - 600),
            ..Default::default()
        };
        std::fs::write(path(&dir), serde_json::to_string(&over).unwrap()).unwrap();
        assert!(set_paused(&dir, true).unwrap());
        let c = load(&dir).unwrap();
        assert!(c.paused && c.resume_at.is_none());
    }

    #[test]
    fn exclude_drops_that_project_only() {
        let dir = tmp("exclude");
        let proj = dir.join("secret-game");
        std::fs::create_dir_all(&proj).unwrap();
        let (added, entry) = exclude(&dir, &proj).unwrap();
        assert!(added);
        assert_eq!(entry.project, "secret-game");
        assert!(!exclude(&dir, &proj).unwrap().0);
        let kept = filter_here(&dir, vec![ev("secret-game"), ev("other")]).unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].project, "other");
    }

    #[test]
    fn running_inside_an_excluded_folder_blocks_any_project_name() {
        let c = Control {
            paused: false,
            excluded: vec![Excluded {
                path: "/work/secret".into(),
                project: "secret".into(),
            }],
            ..Default::default()
        };
        assert!(c.blocks(&ev("whatever"), Some(Path::new("/work/secret/src"))));
        assert!(!c.blocks(&ev("whatever"), Some(Path::new("/work/secretary"))));
        assert!(!c.blocks(&ev("whatever"), None));
    }

    #[test]
    fn include_undoes_exclude() {
        let dir = tmp("include");
        let proj = dir.join("p");
        std::fs::create_dir_all(&proj).unwrap();
        exclude(&dir, &proj).unwrap();
        assert!(include(&dir, &proj).unwrap().is_some());
        assert!(include(&dir, &proj).unwrap().is_none());
        assert_eq!(filter_here(&dir, vec![ev("p")]).unwrap().len(), 1);
    }

    /// The app, a terminal and the hooks each change one setting at the same time.
    #[test]
    fn changes_made_at_the_same_time_are_all_kept() {
        let dir = tmp("same-time");
        std::thread::scope(|s| {
            for n in 0..8 {
                let dir = &dir;
                s.spawn(move || {
                    for i in 0..10 {
                        exclude(dir, &dir.join(format!("p{n}-{i}"))).unwrap();
                    }
                });
            }
        });
        assert_eq!(load(&dir).unwrap().excluded.len(), 80);
    }

    #[test]
    fn a_hook_never_reads_half_a_file() {
        let dir = tmp("half");
        set_paused(&dir, true).unwrap();
        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|s| {
            s.spawn(|| {
                for i in 0..300 {
                    set_servers(&dir, i % 2 == 0).unwrap();
                }
                done.store(true, std::sync::atomic::Ordering::Relaxed);
            });
            while !done.load(std::sync::atomic::Ordering::Relaxed) {
                assert!(load(&dir).unwrap().paused);
            }
        });
    }

    #[test]
    fn a_damaged_file_stops_recording() {
        let dir = tmp("damaged");
        std::fs::write(path(&dir), "{nope").unwrap();
        assert!(filter_here(&dir, vec![ev("a")]).is_err());
    }

    #[test]
    fn imported_events_ignore_where_ember_runs() {
        let dir = tmp("imported");
        // Exclude the folder this test runs in, as if `ember status` or a
        // hook's auto-sync ran inside an excluded folder.
        let here = std::env::current_dir().unwrap();
        let (_, entry) = exclude(&dir, &here).unwrap();
        let imported = filter(&dir, vec![ev("game"), ev(&entry.project)], false).unwrap();
        assert_eq!(imported.len(), 1, "{imported:?}");
        assert_eq!(imported[0].project, "game");
        assert!(filter(&dir, vec![ev("game")], true).unwrap().is_empty());
    }
}
