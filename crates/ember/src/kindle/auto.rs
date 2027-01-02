// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Timelapses that start by themselves when a creative app is in front.
//!
//! Nothing is pictured until you said yes to [`NOTICE`], in the app or with
//! `ember kindle auto on`. It runs only inside the desktop app, so the red bar
//! and the tray icon can say that it records, and quitting the app ends it.
//!
//! A picture is kept only while a creative app (the list of `ember apps`) is in
//! front and you are there, checked before and after it is taken.

use super::desktop::{self, Recording};
use super::*;
use crate::apps::{self, App};
use crate::control::Control;
use crate::{activity, control, desk, window_shot};
use std::cell::Cell;

/// Seconds between pictures.
pub const EVERY: i64 = 15;
/// How often the desktop app should call [`AutoWatch::tick`].
pub const LOOK_EVERY: u64 = 5;
/// A creative app has to stay in front this long before a timelapse starts.
const ARM: i64 = 10;
/// Without one for this long, the timelapse is over.
const GONE: i64 = 10 * 60;
/// No key and no mouse for longer than this, and you were away.
const AWAY: i64 = 2 * 60;
/// Automatic timelapses may fill this much disk, then no more are made.
const FULL: u64 = 5_000_000_000;
/// What their names start with.
const PREFIX: &str = "auto";

/// What the desktop app and `ember kindle auto on` say before the yes.
pub const NOTICE: &str = "\
While the Ember desktop app is open (the tray is enough), it records a timelapse when you
work in a creative app: Blender, Krita, GIMP, Figma and the others `ember apps` lists.
  - Every 15 seconds it saves a picture of that app's window, not the rest of the screen,
    only while it is in front and you are using the keyboard or mouse. On some desktops
    something on top of the window, such as a notification, is in the picture too.
  - To know when, it checks every 5 seconds which app is in front and how long ago you
    used the keyboard or mouse.
  - Pictures stay on this computer. Nothing is uploaded or added to a receipt on its own.
    They can take up to 5 GB of disk; then no more are made until you delete some.
  - Ember can't tell which file is open, so files from folders you excluded are pictured
    too. Pause Ember first.
  - A red bar in Ember and a red tray icon say when it is recording.";

const HOW_TO_STOP: &str = "Turn it off any time with: ember kindle auto off";

/// Whether you said yes, and nothing holds it back right now.
fn on(c: &Control) -> bool {
    c.auto_timelapse == Some(true) && !c.paused
}

/// Whether Ember leaves the folder or project alone that this time would be for.
fn excluded(c: &Control, app: &App) -> bool {
    let project = match c.apps.get(app.id) {
        Some(p) if !p.is_empty() => p,
        _ => app.name,
    };
    c.excluded
        .iter()
        .any(|x| x.project.eq_ignore_ascii_case(project))
}

/// The creative app a picture may be taken of, from what the computer shows.
/// Anything that can't be told means no.
fn pictured(c: &Control, front: Option<&str>, idle: Option<i64>) -> Option<&'static App> {
    if !on(c) || !idle.is_some_and(|s| s < AWAY) {
        return None;
    }
    apps::find(front?).filter(|app| !excluded(c, app))
}

/// Whether your last prompt, edit or commit was in an excluded folder, which a
/// terminal beside the app may still be showing.
fn in_excluded(data: &Path, now: i64) -> bool {
    // The log is only read when there is something to compare with.
    if !activity::excluded_at(data).is_some_and(|at| now - at <= 30 * 60) {
        return false;
    }
    match store::recent(512 * 1024) {
        Ok(log) => activity::in_excluded(data, &log, now),
        Err(_) => true,
    }
}

fn front_now(data: &Path) -> Option<&'static App> {
    let c = control::load(data).ok()?;
    // Not even looked at before the yes.
    if !on(&c) {
        return None;
    }
    let app = pictured(&c, desk::front_app().as_deref(), desk::idle_secs())?;
    (!in_excluded(data, store::now())).then_some(app)
}

/// The creative app the window in front belongs to, by its program's names, if it isn't
/// excluded. Asked about the very window that is pictured.
fn may_picture(data: &Path, names: &[String]) -> Option<&'static App> {
    let c = control::load(data).ok()?;
    names.iter().find_map(|n| pictured(&c, Some(n), Some(0)))
}

/// Add the app to the ones its timelapse shows, which `ember kindle share` names.
fn note_app(picture: &Path, app: &App) -> Result<(), String> {
    let dir = picture.parent().and_then(Path::parent).ok_or("no folder")?;
    let mut all = saved_apps(dir)?.unwrap_or_default();
    if all.iter().any(|a| a == app.id) {
        return Ok(());
    }
    all.push(app.id.to_string());
    fs::write(dir.join("apps"), all.join(",")).map_err(|e| e.to_string())
}

/// Take a picture with `grab` and keep it only if `allowed` says yes before and
/// after: you may have switched to something private meanwhile.
fn keep_if(allowed: &mut dyn FnMut() -> bool, grab: &mut Grab, path: &Path) -> Result<(), String> {
    if !allowed() {
        return Err(kindle_app::SKIPPED.into());
    }
    let taken = grab(path);
    if !allowed() {
        let _ = fs::remove_file(path);
        return Err(kindle_app::SKIPPED.into());
    }
    taken
}

/// How much disk the automatic timelapses take.
fn used(root: &Path) -> u64 {
    desktop::sessions_in(root)
        .iter()
        .filter(|s| s.name.starts_with("auto-"))
        .map(|s| s.bytes)
        .sum()
}

#[derive(Debug, Default)]
struct Watching {
    /// Since when a creative app has been in front.
    since: Option<i64>,
    /// The last time one was, or a timelapse of ours was paused.
    seen: i64,
    /// A timelapse we started was recording at the last look.
    ours: bool,
    /// You stopped one, or it failed: none starts until you left creative apps.
    snoozed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Wait,
    Start,
    Stop,
}

impl Watching {
    /// `allowed` is that you said yes and didn't pause; `front` that a picture
    /// may be taken now.
    fn step(&mut self, now: i64, allowed: bool, front: bool, recording: Recording) -> Step {
        if !allowed {
            self.since = None;
            let ours = std::mem::take(&mut self.ours);
            return match recording {
                Recording::Auto { .. } if ours => Step::Stop,
                _ => Step::Wait,
            };
        }
        if self.ours && !matches!(recording, Recording::Auto { .. }) {
            self.ours = false;
            self.snoozed = true;
            self.seen = now;
        }
        if front {
            self.seen = now;
        } else if now - self.seen >= GONE {
            self.snoozed = false;
        }
        match recording {
            Recording::Auto { paused } => {
                self.ours = true;
                self.since = None;
                if paused {
                    self.seen = now;
                } else if now - self.seen >= GONE {
                    self.ours = false;
                    return Step::Stop;
                }
            }
            Recording::Other => self.since = None,
            Recording::None => {
                if !front || self.snoozed {
                    self.since = None;
                } else if now - *self.since.get_or_insert(now) >= ARM {
                    self.since = None;
                    return Step::Start;
                }
            }
        }
        Step::Wait
    }
}

/// Something the desktop app should tell the person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub title: String,
    pub body: String,
}

fn notice(title: &str, body: impl Into<String>) -> Option<Notice> {
    Some(Notice {
        title: title.into(),
        body: body.into(),
    })
}

/// Watches for creative apps, inside the desktop app.
#[derive(Debug, Default)]
pub struct AutoWatch {
    watching: Watching,
    told_full: bool,
    checked_disk: i64,
}

impl AutoWatch {
    /// Look once. `may_capture` is whether the system lets this program picture
    /// the screen.
    pub fn tick(&mut self, may_capture: bool) -> Option<Notice> {
        let data = store::data_dir().ok()?;
        let now = store::now();
        // A damaged file reads as off.
        let c = control::load(&data).unwrap_or_default();
        let allowed = on(&c) && may_capture;
        if !allowed && !self.watching.ours {
            return None;
        }
        let app = if allowed { front_now(&data) } else { None };
        let recording = desktop::recording(&data);
        let step = self.watching.step(now, allowed, app.is_some(), recording);
        let root = data.join("kindle");
        // Looking at every file's size isn't free.
        let full = match (step, recording) {
            (Step::Start, _) => used(&root) >= FULL,
            (Step::Wait, Recording::Auto { .. }) if now - self.checked_disk >= 5 * 60 => {
                self.checked_disk = now;
                used(&root) >= FULL
            }
            _ => false,
        };
        if full {
            desktop::stop();
            self.watching.ours = false;
            self.watching.snoozed = true;
            if std::mem::replace(&mut self.told_full, true) {
                return None;
            }
            return notice(
                "No more automatic timelapses",
                "They take 5 GB now. Delete some on Ember's timelapse screen.",
            );
        }
        match (step, app) {
            (Step::Stop, _) => {
                desktop::stop();
                None
            }
            (Step::Start, Some(app)) => self.start(data, app),
            _ => None,
        }
    }

    fn start(&mut self, data: PathBuf, app: &App) -> Option<Notice> {
        let folder = data.clone();
        // While it waits for you the recorder asks every second. Asking the
        // computer isn't free (a Mac starts two programs for it), so after a no
        // it waits as long as the watcher does.
        let mut no_until = 0;
        let grab = Box::new(move |path: &Path| {
            if store::now() < no_until {
                return Err(kindle_app::SKIPPED.into());
            }
            let got = keep_if(
                &mut || front_now(&folder).is_some(),
                &mut |p| {
                    let app = Cell::new(None);
                    let allowed = |names: &[String]| {
                        app.set(may_picture(&folder, names));
                        app.get().is_some()
                    };
                    window_shot::save(&allowed, p)?;
                    app.get().map_or(Ok(()), |app| note_app(p, app))
                },
                path,
            );
            if got.is_err() {
                no_until = store::now() + LOOK_EVERY as i64;
            }
            got
        });
        match desktop::start_named(data, PREFIX, EVERY, grab) {
            Ok(_) => {
                self.watching.ours = true;
                notice(
                    "Timelapse started",
                    format!(
                        "{} is in front. Stop it from the tray, or turn this off: ember kindle auto off",
                        app.name
                    ),
                )
            }
            // You switched away just then: try again when you are back.
            Err(e) if e == kindle_app::SKIPPED => None,
            Err(e) => {
                self.watching.snoozed = true;
                notice("Timelapse didn't start", e)
            }
        }
    }
}

/// What the desktop app needs to ask or show.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Choice {
    /// Nothing means never asked.
    pub on: Option<bool>,
    /// This computer can tell which app is in front.
    pub supported: bool,
}

pub fn auto_choice() -> Result<Choice, String> {
    let c = control::load(&store::data_dir()?)?;
    Ok(Choice {
        on: c.auto_timelapse,
        supported: desk::supported(),
    })
}

pub fn set_auto(on: bool) -> Result<(), String> {
    if on && !desk::supported() {
        return Err(
            "this can't work here: Ember can't see which app is in front (on GNOME, run `ember auto on activity` first)"
                .into(),
        );
    }
    if on {
        window_shot::supported().map_err(|e| format!("this can't work here: {e}"))?;
    }
    control::set_auto_timelapse(&store::ensure_dir()?, on)
}

/// `ember kindle auto [on|off]`.
pub(super) fn auto_cmd(args: &[&str]) -> Result<(), String> {
    use std::io::IsTerminal;
    match args {
        [] => {
            let c = control::load(&store::data_dir()?)?;
            let state = if c.auto_timelapse == Some(true) {
                "on"
            } else {
                "off"
            };
            println!("Automatic timelapses: {state}\n\n{NOTICE}\n\nTurn it on or off: ember kindle auto on|off");
            Ok(())
        }
        ["on"] => {
            // A yes to taking pictures comes from a person, not a script.
            if !std::io::stdout().is_terminal() {
                return Err("run `ember kindle auto on` yourself in a terminal".into());
            }
            set_auto(true)?;
            println!("Automatic timelapses: on.\n\n{NOTICE}\n\n{HOW_TO_STOP}");
            if cfg!(target_os = "macos") {
                println!("The first time, the Ember app may need Screen Recording allowed in System Settings.");
            }
            Ok(())
        }
        ["off"] => {
            set_auto(false)?;
            println!(
                "Automatic timelapses: off. Ones already recorded stay on the timelapse screen."
            );
            Ok(())
        }
        _ => Err("usage: ember kindle auto [on|off]".into()),
    }
}

/// What `ember status` says, once it is on.
pub fn auto_status(c: &Control) -> Option<&'static str> {
    (c.auto_timelapse == Some(true))
        .then_some("Automatic timelapses: on (while the Ember app is open)")
}

#[cfg(test)]
mod tests {
    use super::*;

    const AUTO: Recording = Recording::Auto { paused: false };

    fn yes() -> Control {
        Control {
            auto_timelapse: Some(true),
            ..Default::default()
        }
    }

    #[test]
    fn a_picture_needs_a_yes_a_creative_app_and_you() {
        let front = |c: &Control, app, idle| pictured(c, Some(app), idle).map(|a| a.id);
        assert_eq!(front(&yes(), "blender.exe", Some(0)), Some("blender"));
        assert_eq!(front(&yes(), "org.kde.krita", Some(119)), Some("krita"));
        // Never asked, or said no.
        assert_eq!(front(&Control::default(), "blender", Some(0)), None);
        let no = Control {
            auto_timelapse: Some(false),
            ..Default::default()
        };
        assert_eq!(front(&no, "blender", Some(0)), None);
        // Coding, browsing, away, or not known.
        assert_eq!(front(&yes(), "code", Some(0)), None);
        assert_eq!(front(&yes(), "firefox", Some(0)), None);
        assert_eq!(front(&yes(), "blender", Some(AWAY)), None);
        assert_eq!(front(&yes(), "blender", None), None);
        assert_eq!(pictured(&yes(), None, Some(0)), None);
        let paused = Control {
            paused: true,
            ..yes()
        };
        assert_eq!(front(&paused, "blender", Some(0)), None);
    }

    #[test]
    fn an_excluded_project_is_not_pictured() {
        let mut c = yes();
        c.excluded.push(control::Excluded {
            path: "/work/secret".into(),
            project: "Secret".into(),
        });
        assert!(pictured(&c, Some("blender"), Some(0)).is_some());
        c.apps.insert("blender".into(), "secret".into());
        assert_eq!(pictured(&c, Some("blender"), Some(0)), None);
        assert!(pictured(&c, Some("krita"), Some(0)).is_some());
    }

    #[test]
    fn a_timelapse_names_the_apps_it_shows() {
        let dir = std::env::temp_dir().join(format!("ember-auto-apps-{}", std::process::id()));
        fs::create_dir_all(dir.join("frames")).unwrap();
        let picture = dir.join("frames/000000.png");
        for id in ["blender", "paint.net", "blender"] {
            note_app(&picture, apps::by_id(id).unwrap()).unwrap();
        }
        let all = saved_apps(&dir).unwrap().unwrap();
        assert_eq!(all, ["blender", "paint.net"]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_picture_is_dropped_if_you_switched_away_while_it_was_taken() {
        let path = std::env::temp_dir().join(format!("ember-auto-keep-{}", std::process::id()));
        let mut grab = |p: &Path| fs::write(p, "picture").map_err(|e| e.to_string());
        let mut looks = [true, false].into_iter();
        let got = keep_if(&mut || looks.next().unwrap(), &mut grab, &path);
        assert_eq!(got, Err(kindle_app::SKIPPED.into()));
        assert!(!path.exists());
        // Not even taken when you weren't there to begin with.
        let got = keep_if(&mut || false, &mut grab, &path);
        assert_eq!(got, Err(kindle_app::SKIPPED.into()));
        assert!(!path.exists());
        assert_eq!(keep_if(&mut || true, &mut grab, &path), Ok(()));
        assert!(path.exists());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn it_starts_after_a_moment_and_ends_after_ten_minutes_away() {
        let mut w = Watching::default();
        let none = Recording::None;
        assert_eq!(w.step(1000, true, true, none), Step::Wait);
        assert_eq!(w.step(1005, true, true, none), Step::Wait);
        assert_eq!(w.step(1010, true, true, none), Step::Start);
        w.ours = true;
        assert_eq!(w.step(1015, true, true, AUTO), Step::Wait);
        // Looking something up elsewhere doesn't end it.
        assert_eq!(w.step(1015 + GONE - 1, true, false, AUTO), Step::Wait);
        assert_eq!(w.step(1015 + GONE, true, false, AUTO), Step::Stop);
        // And the next visit starts a new one.
        assert_eq!(w.step(3000, true, true, none), Step::Wait);
        assert_eq!(w.step(3010, true, true, none), Step::Start);
        // A glance at the app and away again starts nothing.
        let mut w = Watching::default();
        assert_eq!(w.step(0, true, true, none), Step::Wait);
        assert_eq!(w.step(5, true, false, none), Step::Wait);
        assert_eq!(w.step(20, true, true, none), Step::Wait);
    }

    #[test]
    fn stopping_it_holds_until_you_have_left_the_app() {
        let mut w = Watching {
            ours: true,
            ..Default::default()
        };
        let none = Recording::None;
        // The tray's stop: it is gone, though you are still in Blender.
        for now in (100..2000).step_by(5) {
            assert_eq!(w.step(now, true, true, none), Step::Wait, "{now}");
        }
        assert_eq!(w.step(2000 + GONE, true, false, none), Step::Wait);
        assert_eq!(w.step(3000, true, true, none), Step::Wait);
        assert_eq!(w.step(3010, true, true, none), Step::Start);
    }

    #[test]
    fn turning_it_off_stops_ours_only() {
        let mut w = Watching::default();
        assert_eq!(w.step(0, true, true, AUTO), Step::Wait);
        assert_eq!(w.step(5, false, false, AUTO), Step::Stop);
        // Turned back on, nothing is snoozed.
        assert_eq!(w.step(10, true, true, Recording::None), Step::Wait);
        assert_eq!(w.step(20, true, true, Recording::None), Step::Start);
        // A timelapse you started yourself is yours.
        let mut w = Watching::default();
        assert_eq!(w.step(0, false, false, Recording::Other), Step::Wait);
        assert_eq!(w.step(50, true, true, Recording::Other), Step::Wait);
        assert_eq!(w.step(5000, true, false, Recording::Other), Step::Wait);
    }

    #[test]
    fn a_paused_one_is_left_alone() {
        let mut w = Watching::default();
        let paused = Recording::Auto { paused: true };
        assert_eq!(w.step(0, true, true, paused), Step::Wait);
        assert_eq!(w.step(5000, true, false, paused), Step::Wait);
        // Resumed away from the app, it gets the ten minutes again.
        assert_eq!(w.step(5005, true, false, AUTO), Step::Wait);
        assert_eq!(w.step(5000 + GONE, true, false, AUTO), Step::Stop);
    }
}
