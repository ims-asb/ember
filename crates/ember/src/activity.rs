// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Counting the time you spend reading and coding by hand: while an AI tool is
//! in use, and for half an hour after, Ember notes when you use the keyboard or
//! mouse with a terminal, code editor or AI app in front (or a web browser, for a
//! moment).
//!
//! On by default, but never before you were told: [`tell`] says what it sees and
//! how to turn it off, and nothing is watched until it was shown. `ember auto
//! off activity` turns it off for good.
//!
//! A background process (`ember activity-watch`, started by hooks and the app)
//! asks `desk` a few questions every few seconds. The log gets stretches of time
//! and nothing else: no key, no window, and not which app it was. A stretch ends
//! at the last key or mouse use. What it is worth is for the credit rules to say
//! (rule 13).
//!
//! Coding with no AI around counts too ([`counts_alone`]), but only while your own
//! saved changes or commits show which project it is: from the first one until
//! [`HAND_WINDOW`] after the last. `handedits` finds those.
//!
//! An art app you chose (`ember apps`) is watched whether or not an AI tool is in
//! use, and its stretches do carry the app's name (rule 14). Choosing one is its
//! own yes, so it doesn't depend on the switch above.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use ember_core::{is_art_tool, Event, EventKind, ACTIVITY_TOOL, OWN_PROGRAM_TOOL};

use crate::control::Control;
use crate::desk::Support;
use crate::{apps, control, desk, store, sync, wsl, wsl_link};

/// The background process's lock, in the data folder.
pub(crate) const LOCK: &str = "activity-watch";
const POLL: i64 = 2;
/// It ends this long after an AI tool was last used, and so does any claim that
/// you are working on that project.
const WORK_WINDOW: i64 = 30 * 60;
/// With no AI around, time counts this long after your last saved change or commit.
/// Nothing else says that you are working, or on what.
const HAND_WINDOW: i64 = 10 * 60;
/// No key and no mouse for longer than this, and you were away. With two minutes,
/// waiting for the AI counted as reading; with half a minute, slow reading was
/// lost (scripts/accuracy).
const AWAY: i64 = 60;
/// The same while the AI works and has given you nothing new to read: a touch now
/// and then is only watching it. Coding by hand meanwhile touches more often.
const AWAY_WATCHING: i64 = 20;
/// The same while the mouse is over an app time doesn't count in: scrolling goes to
/// that one, so you may be swiping through videos beside your terminal. Typing in
/// the app in front touches a key more often than this. While the AI works and has
/// given you nothing new, such a use doesn't count at all: it is mostly that other
/// window's, often on a second screen. What this misses is typing meanwhile, a next
/// prompt or code by hand, with the mouse left there.
const AWAY_BESIDE: i64 = 10;
/// Once the AI is done, trying your project or looking something up in a browser
/// counts for this long after you leave a work app...
const BROWSER_TRIP: i64 = 120;
/// While the AI works, a browser only counts for looking something up: this long
/// after you leave a work app, and this much in all until you have worked again.
const LOOK_TRIP: i64 = 30;
/// Each second of using a work app gives back this many of those, so a tap on your
/// editor doesn't start them again. A prompt, edit or commit gives all of them back.
const LOOK_REFILL: i64 = 1;
/// ...and your own game or app, run from your project folder, for this long: playing
/// it through takes longer than a look at a page, and it can't be somebody's video.
const OWN_TRIP: i64 = 10 * 60;
/// A glance at the terminal doesn't start those minutes again: that takes this much
/// use of work apps, or something you did in the project (a prompt, an edit, a test).
const BACK_AT_WORK: i64 = 60;
/// Either way only while you touch something this often. Watching a video is quieter.
const AWAY_BROWSER: i64 = 10;
/// Your next use being in an app you switched to, this soon after the last one, you
/// were in the app before it until then. A use is only noticed when it happens, so
/// without this every quick switch lost the seconds before it.
const LEAVING: i64 = 4;
/// A stretch is logged once it is this long...
const LOG_EVERY: i64 = 60;
/// ...or when nothing happened for this long, so its time is never far behind
/// what other events say.
const LOG_IDLE: i64 = 30;
/// The log is read again at most this often.
const READ_EVERY: i64 = 10;
/// AI tools without hooks are looked up in their own logs this often.
const IMPORT_EVERY: i64 = 60;
const LOG_TAIL_BYTES: u64 = 512 * 1024;

/// Terminals, code editors and AI coding apps, as [`desk::front_app`] names them.
/// A name ending in `*` stands for all that start like that.
const APPS: &[&str] = &[
    // Mac: terminals, editors, AI apps.
    "com.apple.terminal",
    "com.googlecode.iterm2",
    "com.mitchellh.ghostty",
    "dev.warp.*",
    "net.kovidgoyal.kitty",
    "org.alacritty",
    "com.github.wez.wezterm",
    "co.zeit.hyper",
    "org.tabby",
    "com.raphaelamorim.rio",
    "dev.commandline.waveterm",
    "com.microsoft.vscode*",
    "com.vscodium*",
    "com.todesktop.230313mzl4w4u92", // Cursor
    "com.exafunction.windsurf*",
    "com.google.antigravity*",
    "dev.zed.zed*",
    "dev.kiro.desktop",
    "com.trae.app",
    "com.sublimetext.*",
    "com.jetbrains.*",
    "com.google.android.studio*",
    "com.apple.dt.xcode",
    "com.panic.nova*",
    "org.vim.macvim",
    "com.neovide.neovide",
    "org.gnu.emacs",
    "com.barebones.bbedit",
    "com.anthropic.claudefordesktop",
    "com.openai.codex", // ChatGPT's app too, since the two became one
    // Windows.
    "windowsterminal.exe",
    "powershell.exe",
    "pwsh.exe",
    "cmd.exe",
    "conhost.exe",
    "openconsole.exe",
    "mintty.exe",
    // A shell or distro opened straight from the Start menu owns its console window.
    "wsl.exe",
    "ubuntu.exe",
    "ubuntu2204.exe",
    "ubuntu2404.exe",
    "debian.exe",
    "bash.exe",
    "nu.exe",
    "nvim.exe",
    "nvim-qt.exe",
    "rio.exe",
    "wave.exe",
    "alacritty.exe",
    "wezterm-gui.exe",
    "warp.exe",
    "hyper.exe",
    "tabby.exe",
    "code.exe",
    "code - insiders.exe",
    "vscodium.exe",
    "cursor.exe",
    "windsurf.exe",
    "antigravity*",
    "zed.exe",
    "kiro.exe",
    "trae.exe",
    "sublime_text.exe",
    "devenv.exe",
    "idea64.exe",
    "pycharm64.exe",
    "webstorm64.exe",
    "phpstorm64.exe",
    "clion64.exe",
    "goland64.exe",
    "rider64.exe",
    "rubymine64.exe",
    "rustrover64.exe",
    "studio64.exe",
    "notepad++.exe",
    "gvim.exe",
    "neovide.exe",
    "claude.exe",
    "codex.exe",
    "chatgpt.exe",
    // Linux.
    "gnome-terminal*",
    "org.gnome.terminal",
    "org.gnome.ptyxis*",
    "org.gnome.console",
    "kgx",
    "foot",
    "footclient",
    "konsole",
    "org.kde.konsole",
    "yakuake",
    "xterm",
    "uxterm",
    "urxvt",
    "st-256color",
    "alacritty",
    "kitty",
    "ghostty",
    "wezterm",
    "org.wezfurlong.wezterm",
    "xfce4-terminal",
    "mate-terminal",
    "lxterminal",
    "terminator",
    "tilix",
    "guake",
    "com.gexperts.tilix",
    "org.kde.yakuake",
    "qterminal",
    "org.lxqt.qterminal",
    "sakura",
    "tilda",
    "terminology",
    "cool-retro-term",
    "deepin-terminal",
    "blackbox-terminal",
    "com.raggesilver.blackbox",
    "com.system76.cosmicterm",
    "io.elementary.terminal",
    "rxvt",
    "st",
    "termite",
    "rio",
    "contour",
    "org.contourterminal.contour",
    "hyper",
    "tabby",
    "waveterm",
    "code",
    "code-insiders",
    "code-oss",
    "code-url-handler", // VS Code on some Wayland desktops
    "vscodium",
    "codium",
    "com.visualstudio.code*", // Flatpak
    "cursor",
    "windsurf",
    "zed",
    "kiro",
    "trae",
    "sublime_text",
    "jetbrains-*",
    "emacs",
    "gvim",
    "neovide",
    "nvim-qt",
    "claude",
];

/// Web browsers. Ember can't tell which page is open, so they count only as a short
/// trip from a work app ([`Trip`]).
const BROWSERS: &[&str] = &[
    // Mac.
    "com.apple.safari*",
    "com.google.chrome*",
    "org.chromium.chromium",
    "org.mozilla.*",
    "com.microsoft.edgemac*",
    "com.brave.browser*",
    "company.thebrowser.*", // Arc and Dia
    "com.vivaldi.vivaldi",
    "com.operasoftware.opera*",
    "app.zen-browser.zen",
    // Windows.
    "chrome.exe",
    "msedge.exe",
    "firefox.exe",
    "brave.exe",
    "arc.exe",
    "vivaldi.exe",
    "opera.exe",
    "zen.exe",
    // Linux.
    "google-chrome*",
    "chromium*",
    "firefox*",
    "microsoft-edge*",
    "brave-browser*",
    "vivaldi*",
    "opera",
    "zen",
];

fn is_in(list: &[&str], app: &str) -> bool {
    list.iter().any(|known| match known.strip_suffix('*') {
        Some(start) => app.starts_with(start),
        None => app == *known,
    })
}

fn counts(app: &str) -> bool {
    is_in(APPS, app)
}

/// Where time in the app in front goes.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    project: String,
    tool: String,
}

impl Target {
    /// Whether going from this to `next` is no break: the same, or from your editor to
    /// your own program and back. The time in between is this one's.
    fn goes_on_as(&self, next: &Target) -> bool {
        let work = |t: &Target| t.tool == ACTIVITY_TOOL || t.tool == OWN_PROGRAM_TOOL;
        self == next || (self.project == next.project && work(self) && work(next))
    }
}

/// `log` is the newest part of the log, in order. The time goes to the project
/// you last did something in: Ember doesn't look at which one a window shows.
fn target(c: &Control, app: &str, log: &[Event], now: i64) -> Option<Target> {
    if let Some((art, project)) = apps::chosen(c, [app]) {
        return Some(Target {
            project,
            tool: art.id.into(),
        });
    }
    if !counts(app) {
        return None;
    }
    project_target(c, log, now)
}

/// The project you last did something in, unless this is off.
fn project_target(c: &Control, log: &[Event], now: i64) -> Option<Target> {
    if !is_on(c) {
        return None;
    }
    let recent = |secs| log.iter().rev().filter(move |e| now - e.ts <= secs);
    // A chosen art app or hand coding keeps the watcher running with no AI around,
    // so the AI rule has to be asked here too.
    let last = if ai_lately(log, now) {
        recent(WORK_WINDOW)
            .find(|e| e.kind.is_human())
            .or_else(|| recent(WORK_WINDOW).find(|e| is_ai(e)))
    } else if counts_alone(c) {
        recent(HAND_WINDOW).find(|e| matches!(e.kind, EventKind::HumanEdit | EventKind::Commit))
    } else {
        None
    }?;
    Some(Target {
        project: last.project.clone(),
        tool: ACTIVITY_TOOL.into(),
    })
}

/// When you last did something in a folder Ember leaves alone. Only the time: such
/// work is never logged, so without this it would go to the last logged project.
const EXCLUDED_FILE: &str = "activity_excluded";

/// `store` dropped these because of `ember exclude`.
pub(crate) fn note_excluded<'a>(dir: &Path, dropped: impl Iterator<Item = &'a Event>) {
    let last = dropped.filter(|e| e.kind.is_human()).map(|e| e.ts).max();
    if let Some(ts) = last {
        note_excluded_at(dir, ts);
    }
}

pub(crate) fn note_excluded_at(dir: &Path, ts: i64) {
    if Some(ts) > excluded_at(dir) {
        let _ = std::fs::write(dir.join(EXCLUDED_FILE), ts.to_string());
    }
}

pub(crate) fn excluded_at(dir: &Path) -> Option<i64> {
    let text = std::fs::read_to_string(dir.join(EXCLUDED_FILE)).ok()?;
    text.trim().parse().ok()
}

/// Whether the last thing you did was in an excluded folder.
pub(crate) fn in_excluded(dir: &Path, log: &[Event], now: i64) -> bool {
    let logged = log.iter().rev().find(|e| e.kind.is_human()).map(|e| e.ts);
    excluded_at(dir).is_some_and(|at| now - at <= WORK_WINDOW && Some(at) >= logged)
}

/// Whether time for `target` still counts when your last prompt was `in_excluded`
/// folder. An art app's time goes to the project you gave it, not to the folder, so
/// it does; excluding that project drops it where events are written.
fn counts_after(target: &Target, in_excluded: bool) -> bool {
    !in_excluded || is_art_tool(&target.tool)
}

/// What the computer showed at one use of the keyboard or mouse.
struct Seen<'a> {
    at: i64,
    front: Option<&'a str>,
    /// Asks which app the mouse is over. Only asked when it matters.
    over: &'a dyn Fn() -> Option<String>,
    /// Asks which project the program in front was started from, if any. Only
    /// asked when it matters.
    own: &'a dyn Fn() -> Option<String>,
}

/// Follows you from a work app to a web browser, or to your own program, and back.
#[derive(Default)]
struct Trip {
    /// The last use of a work app.
    left: Option<i64>,
    browsing: bool,
    /// When you first used your own program since you were last back at work, its last
    /// use, and how long you used it and work apps since.
    trying: Option<i64>,
    tried: i64,
    played: i64,
    worked: i64,
    /// The last use of anything, and whether it counted in a work app.
    last: i64,
    at_work: bool,
    /// Browser time counted while the AI worked and not yet given back, and when.
    looked: i64,
    looked_at: i64,
}

impl Trip {
    /// Where the time of this use goes, and how long without one before it you
    /// were gone.
    fn target(&mut self, c: &Control, seen: &Seen, log: &[Event]) -> (Option<Target>, i64) {
        let was_browsing = std::mem::take(&mut self.browsing);
        let was_at_work = std::mem::take(&mut self.at_work);
        let gap = seen.at - std::mem::replace(&mut self.last, seen.at);
        let Some(front) = seen.front else {
            return (None, AWAY);
        };
        let back = |away: i64| {
            if was_browsing {
                away.min(AWAY_BROWSER)
            } else {
                away
            }
        };
        if let Some(t) = target(c, front, log, seen.at) {
            // An art app keeps the full minute even while the AI works: its time goes to
            // the app, and pausing to look at a drawing is part of making it.
            if is_art_tool(&t.tool) {
                self.left = None;
                return (Some(t), AWAY);
            }
            let since = self.left.replace(seen.at).map_or(0, |t| seen.at - t);
            if !was_browsing && (0..=AWAY).contains(&since) {
                self.worked += since;
            }
            let working = only_working(log, &t.project, seen.at);
            let mut away = if working { AWAY_WATCHING } else { AWAY };
            if c.activity_more && (seen.over)().is_some_and(|o| !counts(&o)) {
                if working {
                    return (None, AWAY);
                }
                away = AWAY_BESIDE;
            }
            self.at_work = true;
            if was_at_work && (0..=away).contains(&gap) {
                self.looked = (self.looked - gap * LOOK_REFILL).max(0);
            }
            return (Some(t), back(away));
        }
        let trip = if is_in(BROWSERS, front) {
            BROWSER_TRIP
        } else {
            OWN_TRIP
        };
        let near = self.left.is_some_and(|t| seen.at - t <= trip);
        if !(c.activity_more && near) {
            return (None, AWAY);
        }
        if !is_in(BROWSERS, front) {
            // Trying your own game or app. Unlike a browser, it can only be your
            // project, so it counts while the AI works too.
            // With the mouse over another app that doesn't count, that's what you use.
            let beside = || (seen.over)().is_some_and(|o| o != front && !counts(&o));
            let own = (is_on(c) && c.activity_programs && !beside())
                .then(|| (seen.own)())
                .flatten();
            self.browsing = own.is_some();
            let own = own.filter(|project| self.still_trying(project, seen.at, log));
            let t = own.map(|project| Target {
                project,
                tool: OWN_PROGRAM_TOOL.into(),
            });
            return (t, back(AWAY));
        }
        let step = Some(gap)
            .filter(|gap| (0..=back(AWAY)).contains(gap))
            .unwrap_or(0);
        let t = project_target(c, log, seen.at).filter(|t| {
            !only_working(log, &t.project, seen.at) || self.look_up(&t.project, seen, step, log)
        });
        self.browsing = t.is_some();
        (t, back(AWAY))
    }

    /// Whether this use of a browser is still looking something up while the AI works
    /// in `project`, with `step` seconds since the use before it.
    fn look_up(&mut self, project: &str, seen: &Seen, step: i64, log: &[Event]) -> bool {
        // The second screen rule holds here too: with the mouse over another app that
        // doesn't count, that's what you use.
        if self.left.is_none_or(|t| seen.at - t > LOOK_TRIP)
            || (seen.over)().is_some_and(|o| Some(o.as_str()) != seen.front && !counts(&o))
        {
            return false;
        }
        if log
            .iter()
            .any(|e| e.ts > self.looked_at && e.project == project && e.kind.is_human())
        {
            self.looked = 0;
        }
        if self.looked + step > LOOK_TRIP {
            return false;
        }
        (self.looked, self.looked_at) = (self.looked + step, seen.at);
        true
    }

    /// Whether your own program still counts at `now`: for [`OWN_TRIP`] of using it,
    /// until you are back at work.
    fn still_trying(&mut self, project: &str, now: i64, log: &[Event]) -> bool {
        // Not only the last one in the log: an import adds older ones after it.
        let did_something = |since| {
            log.iter()
                .any(|e| e.ts > since && e.project == project && e.kind.is_human())
        };
        let back = |since| self.worked >= BACK_AT_WORK || did_something(since);
        // Also when the clock was set back.
        if self.trying.is_none_or(|t| now < t || back(t)) {
            self.trying = Some(now);
            (self.played, self.worked) = (0, 0);
        } else {
            let last = self.left.map_or(self.tried, |left| left.max(self.tried));
            self.played += Some(now - last).filter(|s| *s <= AWAY).unwrap_or(0).max(0);
        }
        self.tried = now;
        self.played <= OWN_TRIP
    }
}

fn is_ai(e: &Event) -> bool {
    matches!(
        e.kind,
        EventKind::Prompt(_) | EventKind::AgentTool | EventKind::AgentStop
    )
}

/// Whether there is anything to watch for: an art app is chosen, coding without AI
/// counts, or an AI tool was used lately.
fn wanted(c: &Control, log: &[Event], now: i64) -> bool {
    needs_no_ai(c) || (is_on(c) && ai_lately(log, now))
}

/// Whether the watcher runs whether or not an AI tool is in use, so it has to start
/// with the computer.
pub fn needs_no_ai(c: &Control) -> bool {
    !c.apps.is_empty() || counts_alone(c)
}

/// Whether coding by hand counts with no AI tool in use. It rests on the two others.
pub fn counts_alone(c: &Control) -> bool {
    is_on(c) && c.hand_edits_on() && c.hand_coding.unwrap_or(c.hand_told)
}

/// When a work app was last used, for `handedits`: with no AI around, a change saved
/// while nobody was at the keyboard is some program's, not yours.
const AT_WORK_FILE: &str = "activity_at_work";
/// The file is written at most this often.
const AT_WORK_EVERY: i64 = 10;

pub(crate) fn at_work(dir: &Path) -> Option<i64> {
    let text = std::fs::read_to_string(dir.join(AT_WORK_FILE)).ok()?;
    text.trim().parse().ok()
}

fn ai_lately(log: &[Event], now: i64) -> bool {
    log.iter().any(|e| is_ai(e) && now - e.ts <= WORK_WINDOW)
}

/// Whether anything may be watched at all.
fn allowed(c: &Control) -> bool {
    !c.paused && (is_on(c) || !c.apps.is_empty())
}

/// Whether the background process has something to do. With a WSL distro linked
/// (`ember wsl`) it also reads what the distro logs, so it stays, but looks at
/// the keyboard no sooner than it would without.
fn may_run(dir: &Path, c: &Control, desktop: bool) -> bool {
    (desktop && allowed(c)) || (!c.paused && wsl::any(dir))
}

/// Whether the AI is working in `project` and nothing finished there since you
/// last did something. With two agents, one that finished is there to be read.
pub(crate) fn only_working(log: &[Event], project: &str, now: i64) -> bool {
    let mut running = BTreeMap::new();
    let (mut you, mut finished) = (None, None);
    for e in log.iter().filter(|e| e.project == project) {
        let session = (e.tool.as_str(), e.session);
        match e.kind {
            EventKind::Prompt(_) | EventKind::AgentTool => {
                running.insert(session, e.ts);
            }
            EventKind::AgentStop => {
                running.remove(&session);
                finished = Some(e.ts);
            }
            _ => {}
        }
        if e.kind.is_human() {
            you = Some(e.ts);
        }
    }
    you > finished && running.values().any(|seen| now - seen <= WORK_WINDOW)
}

/// When you could go on, if the time from `last` to `now` was mostly the AI working
/// with nothing new to read: more than [`AWAY_WATCHING`] of it. [`Trip::target`] only
/// knows how things are at a use. The first one after a run that took under a minute
/// finds the AI done, and would make all of the run a short pause of yours.
fn only_watched(log: &[Event], project: &str, last: i64, now: i64) -> Option<i64> {
    let mut marks: Vec<i64> = log.iter().map(|e| e.ts).collect();
    marks.retain(|ts| (last + 1..now).contains(ts));
    marks.extend([last, now]);
    marks.sort_unstable();
    let (mut watched, mut done) = (0, last);
    for pair in marks.windows(2) {
        let known = log.partition_point(|e| e.ts <= pair[0]);
        if only_working(&log[..known], project, pair[0]) {
            watched += pair[1] - pair[0];
            done = pair[1];
        }
    }
    (watched > AWAY_WATCHING).then_some(done)
}

/// On unless you turned it off, but only once you were told about it.
pub fn is_on(c: &Control) -> bool {
    c.activity.unwrap_or(c.activity_told)
}

// ---- the background process ----

/// A stretch of time you were there, as it is found out.
#[derive(Default)]
struct Stretch {
    /// Where its time goes, from when it isn't logged yet, and the last input.
    open: Option<(Target, i64, i64)>,
    /// The app in front at that input.
    app: String,
}

impl Stretch {
    /// The keyboard or mouse was used at `at`, with an app in front that time
    /// counts in or not. After more than `away` seconds without, you were gone.
    /// Returns what ended there.
    fn input(&mut self, at: i64, target: Option<Target>, away: i64) -> Option<Event> {
        if let (Some((of, _, last)), Some(t)) = (&mut self.open, &target) {
            if of.goes_on_as(t) && at - *last <= away {
                *last = at;
                if of == t {
                    return None;
                }
            }
        }
        let ended = self.close();
        self.open = target.map(|t| (t, at, at));
        ended
    }

    /// A use of `front` at `at` that doesn't count. If it is another app than the one
    /// counted until now, less than [`LEAVING`] after, that one counts until here.
    /// Not a browser: its time while the AI works is rationed (see [`LOOK_TRIP`]).
    fn leave(&mut self, at: i64, front: &str) {
        if let Some((_, _, last)) = &mut self.open {
            if front != self.app && !is_in(BROWSERS, &self.app) && at - *last <= LEAVING {
                *last = at;
            }
        }
    }

    /// The last use, when more than [`AWAY_WATCHING`] before `at` and `target` goes on
    /// from it: the AI may have worked since.
    fn pause(&self, target: &Option<Target>, at: i64) -> Option<i64> {
        let (of, _, last) = self.open.as_ref()?;
        (of.goes_on_as(target.as_ref()?) && at - last > AWAY_WATCHING).then_some(*last)
    }

    /// Leave out the time until `at`. Returns what ended before it.
    fn skip_to(&mut self, at: i64) -> Option<Event> {
        let target = self.open.as_ref().map(|(t, ..)| t.clone());
        let ended = self.close();
        self.open = target.map(|t| (t, at, at));
        ended
    }

    /// What is ready to be logged at `now`.
    fn due(&mut self, now: i64) -> Option<Event> {
        let (target, from, last) = self.open.as_mut()?;
        if *last - *from < LOG_EVERY && now - *last < LOG_IDLE {
            return None;
        }
        let done = stretch(target, *from, *last);
        *from = *last;
        done
    }

    fn close(&mut self) -> Option<Event> {
        let (target, from, last) = self.open.take()?;
        stretch(&target, from, last)
    }
}

fn stretch(target: &Target, from: i64, to: i64) -> Option<Event> {
    let secs = u32::try_from(to - from).ok().filter(|s| *s > 0)?;
    Some(Event {
        ts: to,
        project: target.project.clone(),
        tool: target.tool.clone(),
        kind: EventKind::Active { secs },
        diff: None,
        session: None,
    })
}

/// Called by every AI tool hook and by the desktop app. Problems are ignored: a
/// hook must never fail over this.
pub fn start() -> Option<Child> {
    let dir = store::data_dir().ok()?;
    // Every hook comes through here, so the desktop itself isn't asked: the
    // watcher does that, under its lock, and remembers a "no" for a while.
    let desktop = desk::possible() && !refused_lately(&dir, store::now());
    let on = control::load(&dir).is_ok_and(|c| may_run(&dir, &c, desktop));
    on.then(|| start_in_background(&dir, LOCK)).flatten()
}

/// When the watcher last found that this desktop can't say.
const REFUSED_FILE: &str = "activity_unsupported";
/// Short, so logging out and in again to get the GNOME extension is soon noticed.
const ASK_AGAIN: i64 = 2 * 60;

fn refused_lately(dir: &Path, now: i64) -> bool {
    let at = std::fs::read_to_string(dir.join(REFUSED_FILE)).ok();
    at.and_then(|t| t.trim().parse::<i64>().ok())
        .is_some_and(|at| (0..ASK_AGAIN).contains(&(now - at)))
}

/// How often the watcher asks a desktop that isn't ready: two minutes' worth.
const READY_TRIES: u32 = 60;

/// The desktop app has the log at hand, so it only starts it when an AI tool is
/// in use, none is needed or a WSL distro is linked. This is how it starts for tools
/// that have no hooks.
pub fn start_if_wanted<'a>(log: impl DoubleEndedIterator<Item = &'a Event>, now: i64) {
    let used = |e: &Event| is_ai(e) && now - e.ts <= WORK_WINDOW;
    let always = || {
        store::data_dir()
            .is_ok_and(|d| wsl::any(&d) || control::load(&d).is_ok_and(|c| needs_no_ai(&c)))
    };
    if log.rev().take(2_000).any(used) || always() {
        // The app stays open, so it has to collect it when it ends.
        start().map(sync::reap);
    }
}

/// Run `ember COMMAND` on its own, unless the lock of that name says it runs.
pub(crate) fn start_in_background(dir: &Path, command: &str) -> Option<Child> {
    start_exe_in_background(&store::self_path(), dir, command)
}

/// The same with the Ember at `exe`, for one that was replaced by an update.
pub(crate) fn start_exe_in_background(exe: &str, dir: &Path, command: &str) -> Option<Child> {
    let lock = dir.join(format!("{command}.lock"));
    if lock.exists() && !store::lock_is_stale(&lock) {
        return None;
    }
    let mut cmd = Command::new(exe);
    cmd.arg(command)
        // Not the project folder: Windows won't let a folder in use be deleted.
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Its own group, so the AI tool cleaning up after its hook leaves it be.
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: a hidden console, which the git it runs shares.
        cmd.creation_flags(0x0800_0000);
    }
    store::start_detached(&mut cmd)
}

/// `ember activity-watch`: started by hooks, not by people. A second one gives up.
pub fn watch() -> Result<(), String> {
    let dir = store::ensure_dir()?;
    let program = crate::update::Program::running();
    store::locked(LOCK, || {
        // At login the desktop can be a moment behind, and with no AI tool in
        // use nothing would start this again.
        let waits = || control::load(&dir).is_ok_and(|c| allowed(&c) && needs_no_ai(&c));
        let mut tries = 0;
        while tries < READY_TRIES && desk::possible() && waits() && !desk::supported() {
            tries += 1;
            std::thread::sleep(Duration::from_secs(POLL as u64));
        }
        // Asked once: a Wayland desktop shouldn't be asked every few seconds.
        let desktop = desk::supported();
        if desktop {
            let _ = std::fs::remove_file(dir.join(REFUSED_FILE));
        } else {
            // Over SSH says nothing about the desktop, so that isn't kept.
            if desk::possible() {
                let _ = std::fs::write(dir.join(REFUSED_FILE), store::now().to_string());
            }
        }
        let mut distros = wsl::Watch::default();
        let mut stretch = Stretch::default();
        let mut trip = Trip::default();
        let mut log = Vec::new();
        let (mut read_at, mut read_size, mut imported_at) = (0, 0, 0);
        let mut waiting = false;
        // Nobody looked which app was in front for a key pressed before now.
        let mut last_input = store::now();
        let mut noted_at = 0;
        // A damaged control file stops it too: when in doubt, don't record.
        while let Some(c) = control::load(&dir)
            .ok()
            .filter(|c| may_run(&dir, c, desktop))
        {
            if program.replaced() {
                break;
            }
            let linked = wsl::any(&dir);
            if linked && distros.tick(&dir) {
                read_at = 0;
                sync::maybe_auto_sync_and_reap();
            }
            let now = store::now();
            crate::update::auto_tick();
            // Nobody there for long: nothing to look up until someone is.
            let resting = needs_no_ai(&c) && now - last_input > WORK_WINDOW;
            if !waiting && !resting && (now - imported_at).abs() >= IMPORT_EVERY {
                imported_at = now;
                // Only this computer's: looking must never open an SSH connection.
                crate::cli::import_local();
                crate::ssh_seen::look();
            }
            if !resting && (now - read_at).abs() >= READ_EVERY {
                read_at = now;
                read_log(&dir, &mut log, &mut read_size)?;
            }
            waiting = !desktop || !allowed(&c) || !wanted(&c, &log, now);
            if waiting {
                if !linked {
                    break;
                }
                // Only waiting for the distro: nothing else is looked at.
                save(stretch.close());
                last_input = store::now();
                std::thread::sleep(Duration::from_secs(POLL as u64));
                continue;
            }
            if let Some(idle) = desk::idle_secs() {
                let at = now - idle;
                // The clock was set back.
                last_input = last_input.min(now);
                if at > last_input {
                    last_input = at;
                    let front = desk::front_app();
                    let own = || {
                        let program = c.hand_edits_on().then(desk::front_program)?;
                        crate::handedits::project_of_program(&dir, &program, at)
                    };
                    let seen = Seen {
                        at,
                        front: front.as_deref(),
                        over: &desk::app_under_mouse,
                        own: &own,
                    };
                    let working = counts_alone(&c) && front.as_deref().is_some_and(counts);
                    if working && (at - noted_at).abs() >= AT_WORK_EVERY {
                        noted_at = at;
                        let _ = std::fs::write(dir.join(AT_WORK_FILE), at.to_string());
                        crate::handedits::start(&dir).map(sync::reap);
                    }
                    let excluded = in_excluded(&dir, &log, now);
                    let (target, away) = trip.target(&c, &seen, &log);
                    let target = target.filter(|t| counts_after(t, excluded));
                    let pause = stretch.pause(&target, at).filter(|last| at - last <= away);
                    if let (Some(last), Some(t)) = (pause, &target) {
                        if !is_art_tool(&t.tool) {
                            // What the AI did meanwhile may not be read yet.
                            if (now - imported_at).abs() >= READ_EVERY {
                                imported_at = now;
                                crate::cli::import_local();
                            }
                            read_at = now;
                            read_log(&dir, &mut log, &mut read_size)?;
                            if let Some(done) = only_watched(&log, &t.project, last, at) {
                                save(stretch.skip_to(done));
                            }
                        }
                    }
                    match (&target, front) {
                        (Some(_), front) => stretch.app = front.unwrap_or_default(),
                        (None, Some(front)) => stretch.leave(at, &front),
                        (None, None) => {}
                    }
                    save(stretch.input(at, target, away));
                }
            }
            save(stretch.due(now));
            std::thread::sleep(Duration::from_secs(POLL as u64));
        }
        // Dropped by the log if you paused or turned it off meanwhile.
        if control::load(&dir).is_ok_and(|c| is_on(&c) || !c.apps.is_empty()) {
            save(stretch.close());
        }
        desk::close();
        Ok(())
    })
}

/// Read the newest part of the log again if it grew, in the order things happened:
/// a tool without hooks is read late, so its events come after newer ones.
fn read_log(dir: &Path, log: &mut Vec<Event>, size: &mut u64) -> Result<(), String> {
    let now = std::fs::metadata(dir.join("ledger.jsonl")).map_or(0, |m| m.len());
    if now != *size {
        *log = store::recent(LOG_TAIL_BYTES)?;
        log.sort_by_key(|e| e.ts);
        *size = now;
    }
    Ok(())
}

fn save(event: Option<Event>) {
    let Some(event) = event else { return };
    // "Imported": where this process runs says nothing about the project.
    match store::append_imported(vec![event]) {
        Ok(()) => sync::maybe_auto_sync_and_reap(),
        Err(e) => eprintln!("ember: {e}"),
    }
}

// ---- telling you, `ember auto` and `ember status` ----

const WHAT: &str = "\
Ember counts time you spend reading and coding by hand, not only prompts, whether or not
you use an AI tool. While your computer is on, it checks every 2 seconds:
  - how long ago you last used the keyboard or mouse
  - which app is in front, and which one the mouse is over
  - where the program in front is stored and, for Python, Node and the like, which file it
    was told to run. It compares that with your project folders, then drops it
While you work, it looks every 20 to 50 seconds for code you changed yourself, in git
repositories where you used an AI tool or committed with Ember's git hook in the last 30 days.
Terminals, code editors and AI apps count, a web browser for up to 2 minutes (30 seconds while the AI works) and your own
program for up to 10. A video beside your terminal doesn't. It logs stretches of time and how many lines you changed. Never
what you type, your code, file names, what's on your screen, or which app it was,
except that it was your own program: receipts you send show how long you used that.
Ember starts with your computer for this.";

/// What the first notice says: the short form of [`WHAT`], with a link to the
/// long one.
const BRIEF: &str = "\
Ember also counts reading and coding by hand, with or without an AI tool.
This is on by default. Every 2 seconds it checks when you last used the
keyboard or mouse, which app is in front or under the mouse, and where that
program is stored (for a script, which file it runs). It looks for lines you
changed in git repositories where you used an AI tool or committed with Ember
in the last 30 days. It keeps how long you worked and how many lines you
changed, never what you type, your code, file names or your screen. Receipts
you send show time in your own programs. It starts with your computer.
  All it checks:      https://github.com/ims-asb/ember/blob/main/docs/privacy.md
  Only around AI use: ember auto off hand-coding
  Turn it all off:    ember auto off activity, and ember auto off hand-edits";

const HOW_TO_STOP: &str = "\
To turn off coding without AI (Ember then runs only around AI use): ember auto off hand-coding
To turn off all of it: ember auto off activity, and ember auto off hand-edits";

/// Whether the notice still has to be shown: before anything is watched, and again
/// before the newer parts are (browsers, the app under the mouse, hand edits, coding
/// with no AI around), to people who saw an older one. Someone who turned activity
/// off isn't asked again, and gets none of it.
pub fn must_tell(c: &Control) -> bool {
    let told = c.activity_told && c.activity_more && c.activity_programs && c.hand_told;
    c.activity != Some(false) && !told
}

/// Start or stop starting with the computer, whichever the switches now need. Reading
/// a WSL distro starts with it too, whatever they say.
fn update_autostart(dir: &Path, c: &Control) -> Result<(), String> {
    // The entry can't name another data folder.
    if std::env::var_os("EMBER_DIR").is_some() {
        return Ok(());
    }
    let home = crate::setup::home()?;
    let exe = store::self_path();
    if !crate::autostart::is_needed(dir, c) {
        crate::autostart::remove(&home)?;
    } else if needs_no_ai(c)
        && (desk::supported()
            // GNOME can say once you have logged in again.
            || desk::has_gnome_extension() && desk::support() == Support::NeedsGnomeExtension)
        // Nor a program that goes away.
        && !crate::appctl::temporary_mac_location(&exe)
    {
        crate::autostart::install(&home, &exe)?;
    }
    Ok(())
}

/// After any switch changed. A failure is said, not fatal: hooks start it as well.
pub(crate) fn switched(dir: &Path) {
    let done = control::load(dir).and_then(|c| update_autostart(dir, &c));
    if let Err(e) = done {
        eprintln!("ember: couldn't change starting with your computer: {e}");
    }
    start().map(sync::reap);
}

/// The desktop app's switch for all of it, which its own text explains.
pub fn set_all(on: bool) -> Result<(), String> {
    let dir = store::ensure_dir()?;
    control::set_counting(&dir, on)?;
    switched(&dir);
    Ok(())
}

/// What of [`WHAT`] this computer can't do.
fn less_here(in_wsl: bool, support: Support) -> Option<String> {
    if in_wsl {
        return Some(format!("But not here: {}", crate::handedits::NOT_IN_WSL));
    }
    match support {
        Support::Yes => None,
        Support::NeedsGnomeExtension => Some(GNOME_HINT.into()),
        Support::No => Some(format!(
            "Here only the changed code counts, not reading: {CANT_SEE}."
        )),
    }
}

/// Window managers that often don't run startup entries (`autostart.rs`), and the
/// start of the line that runs a program from their own config.
const OWN_STARTUP: &[(&str, &str, &str)] = &[
    ("i3", "i3 config", "exec --no-startup-id "),
    ("sway", "sway config", "exec "),
    ("hyprland", "hyprland.conf", "exec-once = "),
    ("river", "river init file", ""),
    ("bspwm", "bspwmrc", ""),
];

/// What to say when coding with no AI needs Ember running and `desktop`
/// (`XDG_CURRENT_DESKTOP`) may not start it after a restart.
pub(crate) fn startup_hint(c: &Control, desktop: &str, exe: &str) -> Option<String> {
    let (name, file, start) = desktop.split(':').find_map(|d| {
        OWN_STARTUP
            .iter()
            .find(|(name, ..)| d.eq_ignore_ascii_case(name))
    })?;
    // `&` in the two that are shell scripts.
    let end = if start.is_empty() { " &" } else { "" };
    needs_no_ai(c).then(|| {
        format!(
            "{name} may not start Ember after a restart. If coding with no AI stops counting, add this\n\
             to your {file}: {start}{exe} apps start{end}"
        )
    })
}

/// [`startup_hint`] for this computer.
pub(crate) fn startup_hint_here(c: &Control) -> Option<String> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").ok()?;
    startup_hint(c, &desktop, &store::self_path())
}

/// Run by `status` and `report`, so that on a desktop with no startup entries
/// looking at your time also starts the watcher again after a restart.
pub(crate) fn start_if_alone() {
    let alone = store::data_dir().is_ok_and(|d| control::load(&d).is_ok_and(|c| needs_no_ai(&c)));
    if alone {
        start().map(sync::reap);
    }
}

/// Say once what this does, before it starts. Only at a terminal, where a person
/// reads it: until then nothing is watched.
pub fn tell() {
    use std::io::IsTerminal;
    if !std::io::stdout().is_terminal() {
        return;
    }
    let Ok(dir) = store::ensure_dir() else { return };
    if !control::load(&dir).is_ok_and(|c| must_tell(&c)) {
        return;
    }
    println!("\n{BRIEF}");
    if let Some(less) = less_here(wsl_link::inside(), desk::support()) {
        println!("{less}");
    }
    if let Err(e) = control::set_activity_told(&dir) {
        eprintln!("ember: {e}");
        return;
    }
    switched(&dir);
    if let Some(hint) = control::load(&dir).ok().and_then(|c| startup_hint_here(&c)) {
        println!("{hint}");
    }
}

/// `ember auto on|off activity`.
pub fn set(on: bool) -> Result<(), String> {
    let dir = store::ensure_dir()?;
    control::set_activity(&dir, on)?;
    if !on {
        let c = control::load(&dir)?;
        if c.apps.is_empty() && desk::remove_gnome_extension() {
            println!("Took Ember's extension out of GNOME.");
        }
        // A running watcher sees the switch within seconds and ends.
        if c.apps.is_empty() {
            println!(
                "Activity: off. Ember no longer looks at the keyboard, mouse or app in front."
            );
        } else {
            println!("Activity: off. Art apps you chose are still counted: see `ember apps`.");
        }
        if c.hand_edits_on() {
            println!("Code you change around AI use is still seen: ember auto off hand-edits");
        }
    } else {
        let support = desk::support();
        if support == Support::NeedsGnomeExtension {
            desk::install_gnome_extension()?;
        }
        if support == Support::No {
            println!("Activity: on, but it can't work here: {CANT_SEE}.");
        } else {
            println!("Activity: on.\n{WHAT}\n{HOW_TO_STOP}");
            if support == Support::NeedsGnomeExtension {
                println!("{GNOME_ADDED}");
            }
            if !counts_alone(&control::load(&dir)?) {
                println!("You turned part of it off, and that stays off: see `ember auto`.");
            }
        }
    }
    switched(&dir);
    Ok(())
}

/// `ember auto on|off hand-coding`. On also takes in the repository you are in.
pub fn set_alone(on: bool) -> Result<(), String> {
    if on && wsl_link::inside() {
        return Err(crate::handedits::NOT_IN_WSL.into());
    }
    let dir = store::ensure_dir()?;
    control::set_hand_coding(&dir, on)?;
    if on {
        println!("Hand coding without AI: on.\n{WHAT}\n{HOW_TO_STOP}");
        if !desk::supported() {
            println!("But it can't work here: {CANT_SEE}.");
        }
        let here = std::env::current_dir().ok();
        match here.and_then(|d| crate::handedits::remember(&dir, &d)) {
            Some(project) => println!("Code you change in `{project}` counts from now on."),
            None => println!("To count a git repository now, run this inside it."),
        }
    } else {
        println!("Hand coding without AI: off. Ember looks only while you use an AI tool, and for 30 minutes after.");
        if !control::load(&dir)?.apps.is_empty() {
            println!("Art apps you chose are still counted: see `ember apps`.");
        }
    }
    switched(&dir);
    Ok(())
}

const CANT_SEE: &str = "Ember can't see the app in front in WSL, over SSH, with no screen or on \
                        this Wayland desktop";
const GNOME_HINT: &str = "On GNOME it needs a small extension to see which app is in front. \
                          To add it: ember auto on activity";
const GNOME_ADDED: &str = "Added a small GNOME extension that tells Ember which app is in front, \
                           and pictures art apps' windows for timelapses if you turn those on. \
                           Log out and back in once to start it.";

fn state(c: &Control) -> &'static str {
    let support = desk::support();
    if support == Support::NeedsGnomeExtension && c.activity != Some(false) {
        return "not working yet: on GNOME run `ember auto on activity`, then log out and back in";
    }
    match (is_on(c), support == Support::Yes) {
        (true, false) => "on    can't work here (WSL, SSH, no screen or this Wayland desktop)",
        (true, true) => "on    counting reading and hand coding while you use the keyboard or mouse",
        (false, _) if c.activity.is_none() => "not started yet: `ember report` tells you about it first",
        (false, _) => "off   reading and hand coding between prompts count for less. Turn on: ember auto on activity",
    }
}

/// The line `ember auto` shows.
pub fn auto_line(dir: &Path) -> String {
    let c = control::load(dir).unwrap_or_default();
    let alone = if counts_alone(&c) {
        if desk::supported() {
            "on    counting code you write with no AI around, for 10 minutes after each change"
        } else {
            "on    can't see you work here (`ember status` says why)"
        }
    } else if !c.hand_told && c.hand_coding.is_none() {
        "not started yet: `ember report` tells you about it first"
    } else {
        "off   coding with no AI around isn't counted. Turn on: ember auto on hand-coding"
    };
    format!("activity    {}\nhand-coding {alone}\n", state(&c))
}

/// The line `ember status` shows.
pub fn status_line(c: &Control) -> String {
    let text = state(c).split_whitespace().collect::<Vec<_>>().join(" ");
    format!("Activity: {text}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ember_core::PromptStats;

    fn ev(ts: i64, project: &str, kind: EventKind) -> Event {
        Event {
            ts,
            project: project.into(),
            tool: "claude-code".into(),
            kind,
            diff: None,
            session: None,
        }
    }

    fn prompt(ts: i64, project: &str) -> Event {
        ev(ts, project, EventKind::Prompt(PromptStats::default()))
    }

    fn told() -> Control {
        Control {
            activity_told: true,
            activity_more: true,
            activity_programs: true,
            hand_coding: Some(false),
            ..Default::default()
        }
    }

    /// Told about coding with no AI around as well.
    fn told_all() -> Control {
        Control {
            hand_coding: None,
            hand_told: true,
            ..told()
        }
    }

    fn game() -> Option<Target> {
        target(&told(), "cursor.exe", &[prompt(0, "game")], 0)
    }

    /// Play inputs at these times, polling every 5 s until `end`.
    fn play(inputs: &[(i64, bool)], end: i64) -> Vec<(i64, i64)> {
        play_with(inputs, end, AWAY)
    }

    fn play_with(inputs: &[(i64, bool)], end: i64, away: i64) -> Vec<(i64, i64)> {
        let mut s = Stretch::default();
        let mut out = Vec::new();
        let mut last = -1;
        for now in (0..=end).step_by(5) {
            let seen = inputs.iter().rev().find(|(t, _)| *t <= now);
            if let Some(&(at, work)) = seen.filter(|(t, _)| *t > last) {
                last = at;
                out.extend(s.input(at, game().filter(|_| work), away));
            }
            out.extend(s.due(now));
        }
        out.extend(s.close());
        out.iter()
            .map(|e| match e.kind {
                EventKind::Active { secs } => (e.ts - i64::from(secs), e.ts),
                _ => panic!("{e:?}"),
            })
            .collect()
    }

    #[test]
    fn some_window_managers_need_their_own_startup_line() {
        let c = Control {
            activity_told: true,
            hand_told: true,
            ..Control::default()
        };
        assert!(needs_no_ai(&c));
        let hint = |desktop| startup_hint(&c, desktop, "/bin/ember");
        let sway = hint("sway").unwrap();
        assert!(
            sway.ends_with("your sway config: exec /bin/ember apps start"),
            "{sway}"
        );
        let hypr = hint("Hyprland").unwrap();
        assert!(
            hypr.ends_with("exec-once = /bin/ember apps start"),
            "{hypr}"
        );
        assert!(hint("bspwm").unwrap().ends_with("apps start &"));
        for runs_them in ["GNOME", "ubuntu:GNOME", "KDE", "XFCE", ""] {
            assert_eq!(hint(runs_them), None, "{runs_them}");
        }
        // Nothing has to run all the time, so nothing to say.
        assert_eq!(
            startup_hint(&Control::default(), "sway", "/bin/ember"),
            None
        );
    }

    #[test]
    fn only_work_apps_count() {
        for app in [
            "com.apple.terminal",
            "com.jetbrains.pycharm",
            "code.exe",
            "jetbrains-idea",
            "com.google.antigravity-ide",
            "sakura",
            "com.system76.cosmicterm",
            "com.gexperts.tilix",
            "org.kde.yakuake",
            "nvim-qt",
            "nvim.exe",
            "ubuntu2404.exe",
        ] {
            assert!(counts(app), "{app}");
        }
        for app in [
            "com.google.chrome",
            "steam.exe",
            "com.apple.terminal.evil",
            "codex-game",
            "stremio",
            "rio-de-janeiro",
            "",
        ] {
            assert!(!counts(app), "{app}");
        }
        // They are compared with names in lower case.
        let mut all = APPS.iter().chain(BROWSERS);
        assert!(all.all(|a| *a == a.to_lowercase()));
        assert!(BROWSERS.iter().all(|b| !counts(b.trim_end_matches('*'))));
    }

    #[test]
    fn time_goes_to_the_project_you_last_worked_in() {
        let log = [
            prompt(0, "old"),
            prompt(100, "game"),
            // Another project's agent finishing isn't you.
            ev(200, "site", EventKind::AgentStop),
            ev(260, "site", EventKind::Active { secs: 60 }),
        ];
        let at = |now| target(&told(), "code", &log, now).map(|t| t.project);
        assert_eq!(at(300).as_deref(), Some("game"));
        // A run longer than the window: whatever the AI is working on.
        assert_eq!(at(100 + WORK_WINDOW + 1).as_deref(), Some("site"));
        assert_eq!(at(300 + WORK_WINDOW), None);
        assert_eq!(target(&told(), "firefox", &log, 300), None);
        assert!(wanted(&told(), &log, 200 + WORK_WINDOW));
        // Its own events don't keep it running.
        assert!(!wanted(&told(), &log, 201 + WORK_WINDOW));
    }

    #[test]
    fn a_chosen_art_app_needs_no_ai_and_no_switch() {
        let mut c = Control {
            activity: Some(false),
            ..Default::default()
        };
        assert_eq!(target(&c, "blender", &[], 0), None);
        assert!(!allowed(&c) && !wanted(&c, &[], 0));
        c.apps.insert("blender".into(), "my game".into());
        let got = target(&c, "blender.exe", &[], 0).unwrap();
        assert_eq!(
            (got.project.as_str(), got.tool.as_str()),
            ("my game", "blender")
        );
        assert!(allowed(&c) && wanted(&c, &[], 0));
        // Turning it off still holds for everything else.
        assert_eq!(target(&c, "code", &[prompt(0, "game")], 0), None);
        c.paused = true;
        assert!(!allowed(&c));
        // A prompt in an excluded folder stops work apps, not art apps.
        assert!(counts_after(&got, true));
        assert!(!counts_after(&game().unwrap(), true));
        assert!(counts_after(&game().unwrap(), false));
    }

    /// Where one use goes, and how long before it you may have been still.
    fn see(
        trip: &mut Trip,
        c: &Control,
        log: &[Event],
        at: i64,
        front: &str,
        over: &str,
    ) -> (Option<String>, i64) {
        let over = || Some(over.to_string());
        let seen = Seen {
            at,
            front: Some(front),
            over: &over,
            // A program named "mygame" is run from the project "game".
            own: &|| (front == "mygame").then(|| "game".to_string()),
        };
        let (target, away) = trip.target(c, &seen, log);
        (target.map(|t| t.tool), away)
    }

    fn done(ts: i64) -> [Event; 2] {
        [prompt(0, "game"), ev(ts, "game", EventKind::AgentStop)]
    }

    #[test]
    fn your_own_program_counts_for_a_short_trip_from_a_work_app() {
        let c = told();
        // The AI is still at work: trying your own project is work all the same.
        let log = [prompt(0, "game")];
        let mut trip = Trip::default();
        let mut counted =
            |c: &Control, app, now| see(&mut trip, c, &log, now, app, "xterm").0.is_some();
        // Not until you have been in a work app.
        assert!(!counted(&c, "mygame", 10));
        assert!(counted(&c, "xterm", 20));
        assert!(counted(&c, "mygame", 30));
        // Longer than a browser does.
        assert!(counted(&c, "mygame", 21 + BROWSER_TRIP));
        assert!(counted(&c, "mygame", 20 + OWN_TRIP));
        assert!(!counted(&c, "mygame", 21 + OWN_TRIP));
        // Another program isn't yours.
        assert!(counted(&c, "xterm", 1000));
        assert!(!counted(&c, "othergame", 1010));
        // And nothing is looked at before you were told about it.
        let not_told = Control {
            activity_programs: false,
            ..told()
        };
        assert!(!counted(&not_told, "mygame", 1020));
    }

    #[test]
    fn a_glance_at_the_terminal_does_not_start_the_minutes_again() {
        let c = told();
        let mut log = vec![prompt(0, "game")];
        let mut trip = Trip::default();
        // Uses `app` every 10 seconds, and says for how many seconds it counted.
        let mut now = 0;
        let mut using = |log: &[Event], app, secs: i64| {
            let uses = (0..secs / 10).filter(|_| {
                now += 10;
                see(&mut trip, &c, log, now, app, app).0.is_some()
            });
            uses.count() as i64 * 10
        };
        assert_eq!(using(&log, "xterm", 10), 10);
        assert_eq!(using(&log, "mygame", 500), 500);
        assert_eq!(using(&log, "xterm", 20), 20);
        // What was left of the ten minutes, however often you look away.
        let left = using(&log, "mygame", 500);
        assert!((90..=110).contains(&left), "{left}");
        assert_eq!(using(&log, "xterm", 20), 20);
        assert_eq!(using(&log, "mygame", 500), 0);
        // A minute of work in all starts them again, in pieces too.
        assert_eq!(using(&log, "xterm", 50), 50);
        assert_eq!(using(&log, "mygame", 500), 500);
        // So does a prompt: you said what to change and try it again.
        log.push(prompt(1_655, "game"));
        assert_eq!(using(&log, "xterm", 20), 20);
        assert_eq!(using(&log, "mygame", 500), 500);
        // Also when older ones were imported after it.
        log.push(prompt(2_175, "game"));
        log.push(prompt(5, "game"));
        assert_eq!(using(&log, "xterm", 20), 20);
        assert_eq!(using(&log, "mygame", 500), 500);
        // But not one in another project.
        log.push(prompt(2_695, "site"));
        assert_eq!(using(&log, "xterm", 20), 20);
        assert!(using(&log, "mygame", 500) < 120);
    }

    #[test]
    fn switching_apps_keeps_the_seconds_before_it() {
        // Two uses of `app`, then one that doesn't count, of `front`, at `at`.
        let ends = |app: &str, at: i64, front: &str| {
            let mut s = Stretch {
                app: app.into(),
                ..Default::default()
            };
            s.input(10, game(), AWAY);
            s.input(20, game(), AWAY);
            s.leave(at, front);
            let done = s.input(at, None, AWAY).unwrap();
            done.ts
        };
        assert_eq!(ends("code", 20 + LEAVING, "discord"), 20 + LEAVING);
        // Too long after: when you left isn't known.
        assert_eq!(ends("code", 21 + LEAVING, "discord"), 20);
        // Still in the app, with the mouse over a video on another screen.
        assert_eq!(ends("code", 22, "code"), 20);
        // A browser's time while the AI works is rationed.
        assert_eq!(ends("firefox", 22, "discord"), 20);
    }

    #[test]
    fn a_tap_on_the_editor_does_not_start_the_look_up_again() {
        let c = told();
        // One long AI run: 20 minutes of shorts, with the editor touched now and then.
        let log = [prompt(0, "game")];
        let earned = |shorts: i64, editor: i64| {
            let (mut trip, mut stretch) = (Trip::default(), Stretch::default());
            let mut events = Vec::new();
            for at in 0..1_200 {
                let app = if at % (editor + shorts) < editor {
                    "code"
                } else {
                    "firefox"
                };
                let seen = Seen {
                    at,
                    front: Some(app),
                    over: &|| Some(app.to_string()),
                    own: &|| None,
                };
                let (target, away) = trip.target(&c, &seen, &log);
                events.extend(stretch.input(at, target, away));
            }
            events.extend(stretch.close());
            events
                .iter()
                .map(|e| match e.kind {
                    EventKind::Active { secs } => i64::from(secs),
                    _ => unreachable!(),
                })
                .sum::<i64>()
        };
        for (shorts, editor) in [(28, 2), (58, 2), (25, 5)] {
            let secs = earned(shorts, editor);
            assert!(secs <= 600, "{shorts} + {editor}: {secs}");
        }
        // Looking something up between stretches of work still counts.
        assert!(earned(20, 60) > 1_100);
    }

    #[test]
    fn time_in_your_own_program_has_its_own_label_and_no_second_is_lost() {
        let c = told();
        let log = [prompt(0, "game")];
        let mut trip = Trip::default();
        let mut stretch = Stretch::default();
        let mut events = Vec::new();
        for (at, app) in [
            (10, "xterm"),
            (20, "xterm"),
            (28, "mygame"),
            (36, "mygame"),
            (44, "mygame"),
            (52, "xterm"),
            (60, "xterm"),
        ] {
            let seen = Seen {
                at,
                front: Some(app),
                over: &|| None,
                own: &|| (app == "mygame").then(|| "game".to_string()),
            };
            let (target, away) = trip.target(&c, &seen, &log);
            events.extend(stretch.input(at, target, away));
        }
        events.extend(stretch.close());
        let logged: Vec<_> = events
            .iter()
            .map(|e| match e.kind {
                EventKind::Active { secs } => (e.tool.as_str(), e.ts - i64::from(secs), e.ts),
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(
            logged,
            [
                (ACTIVITY_TOOL, 10, 28),
                (OWN_PROGRAM_TOOL, 28, 52),
                (ACTIVITY_TOOL, 52, 60)
            ]
        );
        // Another project or an art app is a break, as before.
        let to = |project: &str, tool: &str| Target {
            project: project.into(),
            tool: tool.into(),
        };
        let own = to("game", OWN_PROGRAM_TOOL);
        assert!(!own.goes_on_as(&to("site", ACTIVITY_TOOL)));
        assert!(!own.goes_on_as(&to("game", "blender")));
    }

    #[test]
    fn a_look_at_your_program_does_not_use_up_a_later_try() {
        let c = told();
        let log = [prompt(0, "game")];
        let mut trip = Trip::default();
        let mut counted = |app, now| see(&mut trip, &c, &log, now, app, app).0.is_some();
        assert!(counted("xterm", 10));
        assert!(counted("mygame", 20));
        // Then you read for a while, hardly touching anything.
        for at in [100, 300, 500, 700, 900] {
            assert!(counted("xterm", at));
        }
        assert!(counted("mygame", 910));
    }

    #[test]
    fn a_video_beside_your_own_program_does_not_count() {
        let c = told();
        // Also while the AI works.
        for log in [vec![prompt(0, "game")], done(5).to_vec()] {
            let mut trip = Trip::default();
            see(&mut trip, &c, &log, 20, "xterm", "xterm");
            let mut over = |app, now| see(&mut trip, &c, &log, now, "mygame", app).0.is_some();
            assert!(!over("vlc", 30));
            assert!(over("mygame", 40));
            // The terminal beside it, to read what the game prints.
            assert!(over("xterm", 50));
        }
    }

    #[test]
    fn a_pause_in_your_own_program_ends_the_stretch_as_in_a_browser() {
        let c = told();
        let log = done(5);
        let mut trip = Trip::default();
        see(&mut trip, &c, &log, 20, "xterm", "xterm");
        assert_eq!(see(&mut trip, &c, &log, 60, "mygame", "mygame").1, AWAY);
        let next = see(&mut trip, &c, &log, 80, "mygame", "mygame");
        assert_eq!(next.1, AWAY_BROWSER);
    }

    #[test]
    fn a_chosen_art_app_does_not_let_coding_count_without_ai() {
        let mut c = told();
        c.apps.insert("blender".into(), "game".into());
        // An edit or art time is you, but not an AI tool.
        for log in [
            vec![ev(100, "game", EventKind::HumanEdit)],
            vec![ev(100, "game", EventKind::Active { secs: 60 })],
            vec![prompt(100, "game")],
        ] {
            let later = 101 + WORK_WINDOW;
            assert!(wanted(&c, &log, later));
            assert_eq!(target(&c, "code", &log, later), None);
            assert!(target(&c, "blender", &log, later).is_some());
        }
        let edit = [ev(100, "game", EventKind::HumanEdit)];
        assert_eq!(target(&c, "code", &edit, 160), None);
        assert!(target(&c, "code", &[prompt(100, "game")], 160).is_some());
    }

    #[test]
    fn an_art_app_keeps_the_full_minute_while_the_ai_works() {
        let mut c = told();
        c.apps.insert("blender".into(), "game".into());
        let log = [prompt(0, "game")];
        let mut trip = Trip::default();
        let at = |trip: &mut Trip, app, over| see(trip, &c, &log, 10, app, over).1;
        assert_eq!(at(&mut trip, "code", "code"), AWAY_WATCHING);
        assert_eq!(at(&mut trip, "blender", "firefox"), AWAY);
    }

    #[test]
    fn swiping_through_videos_beside_the_terminal_is_not_work() {
        let (c, log) = (told(), done(100));
        let mut trip = Trip::default();
        let mut at = |c: &Control, over| see(&mut trip, c, &log, 110, "code", over).1;
        assert_eq!(at(&c, "code"), AWAY);
        // Two work apps side by side are both work.
        assert_eq!(at(&c, "xterm"), AWAY);
        assert_eq!(at(&c, "firefox"), AWAY_BESIDE);
        // Not looked at before you were told.
        let old = Control {
            activity_more: false,
            ..told()
        };
        assert_eq!(at(&old, "firefox"), AWAY);
        // A swipe every 18 s is nothing, typing with the mouse left there still counts.
        let swipes: Vec<_> = (0..10).map(|i| (i * 18, true)).collect();
        assert!(play_with(&swipes, 300, AWAY_BESIDE).is_empty());
        let keys: Vec<_> = (0..=10).map(|i| (i * 5, true)).collect();
        assert_eq!(play_with(&keys, 200, AWAY_BESIDE), vec![(0, 50)]);
    }

    #[test]
    fn scrolling_another_window_while_the_ai_works_is_not_work() {
        // The agent still works, and you prompted last.
        let (c, log) = (told(), [prompt(100, "game")]);
        let mut trip = Trip::default();
        let mut at = |c: &Control, over| see(&mut trip, c, &log, 110, "code", over);
        // Watching it, or coding by hand meanwhile.
        assert_eq!(at(&c, "code").1, AWAY_WATCHING);
        // A chat or a video on the other screen, scrolled with your terminal in front.
        for over in ["discord.exe", "firefox"] {
            assert_eq!(at(&c, over).0, None, "{over}");
        }
        // Not looked at before you were told.
        let old = Control {
            activity_more: false,
            ..told()
        };
        assert_eq!(at(&old, "firefox").1, AWAY_WATCHING);
    }

    #[test]
    fn a_browser_counts_only_as_a_short_trip_once_the_ai_is_done() {
        let (c, log) = (told(), done(100));
        let work = Some(ACTIVITY_TOOL.to_string());
        let mut trip = Trip::default();
        let mut web = |c: &Control, log: &[Event], at| see(&mut trip, c, log, at, "firefox", "");
        // Nothing before it: where you came from is not known.
        assert_eq!(web(&c, &log, 110).0, None);
        let mut trip = Trip::default();
        see(&mut trip, &c, &log, 110, "code", "code");
        // The time before you left was spent in the work app.
        assert_eq!(
            see(&mut trip, &c, &log, 115, "firefox", ""),
            (work.clone(), AWAY)
        );
        let last = 110 + BROWSER_TRIP;
        assert_eq!(
            see(&mut trip, &c, &log, last, "firefox", ""),
            (work.clone(), AWAY_BROWSER)
        );
        assert_eq!(see(&mut trip, &c, &log, last + 1, "firefox", "").0, None);
        // Back at work, a new trip can begin, but not to a game or a chat.
        see(&mut trip, &c, &log, 300, "code", "code");
        assert_eq!(see(&mut trip, &c, &log, 305, "steam", "").0, None);
        assert_eq!(see(&mut trip, &c, &log, 310, "firefox", "").0, work);
        // While the AI works, only long enough to look something up.
        let busy = [prompt(0, "game")];
        see(&mut trip, &c, &busy, 400, "code", "code");
        let last = 400 + LOOK_TRIP;
        assert_eq!(
            see(&mut trip, &c, &busy, last, "firefox", "firefox").0,
            work
        );
        assert_eq!(
            see(&mut trip, &c, &busy, last + 1, "firefox", "firefox").0,
            None
        );
        // Nor with the mouse over a video on the other screen.
        see(&mut trip, &c, &busy, 500, "code", "code");
        assert_eq!(see(&mut trip, &c, &busy, 505, "firefox", "vlc").0, None);
        // Not before you were told.
        let old = Control {
            activity_more: false,
            ..told()
        };
        see(&mut trip, &old, &log, 400, "code", "code");
        assert_eq!(see(&mut trip, &old, &log, 405, "firefox", "").0, None);
    }

    #[test]
    fn work_in_an_excluded_folder_goes_nowhere() {
        let dir = std::env::temp_dir().join(format!("ember-activity-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut log = vec![prompt(1_000, "game")];
        assert!(!in_excluded(&dir, &log, 1_010));
        control::exclude(&dir, &dir.join("secret")).unwrap();
        // An agent finishing there isn't you.
        let stop = ev(1_050, "secret", EventKind::AgentStop);
        assert!(control::filter(&dir, vec![stop], true).unwrap().is_empty());
        assert!(!in_excluded(&dir, &log, 1_060));
        let there = vec![prompt(1_100, "secret")];
        assert!(control::filter(&dir, there, true).unwrap().is_empty());
        assert!(in_excluded(&dir, &log, 1_110));
        // Nothing about the folder is kept, only when.
        let kept = std::fs::read_to_string(dir.join(EXCLUDED_FILE)).unwrap();
        assert_eq!(kept, "1100");
        // The game's agent finishing doesn't bring you back. A prompt does.
        log.push(ev(1_200, "game", EventKind::AgentStop));
        assert!(in_excluded(&dir, &log, 1_210));
        log.push(prompt(1_300, "game"));
        assert!(!in_excluded(&dir, &log, 1_310));
        // An old Codex prompt from there, read late, changes nothing.
        let late = vec![prompt(900, "secret")];
        assert!(control::filter(&dir, late, false).unwrap().is_empty());
        assert_eq!(excluded_at(&dir), Some(1_100));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_stretch_ends_at_the_last_input() {
        // Every 10 s for five minutes, then gone.
        let typing: Vec<_> = (0..=30).map(|i| (i * 10, true)).collect();
        let got = play(&typing, 900);
        assert_eq!((got[0].0, got[got.len() - 1].1), (0, 300));
        assert!(got.windows(2).all(|w| w[0].1 == w[1].0), "{got:?}");
        // The credit rules take at most three minutes from one event.
        assert!(got.iter().all(|(a, b)| b - a < 180));
    }

    #[test]
    fn short_pauses_count_and_absences_do_not() {
        assert_eq!(play(&[(0, true), (55, true)], 200), vec![(0, 55)]);
        assert!(play(&[(0, true), (65, true)], 200).is_empty());
        let got = play(&[(0, true), (20, true), (800, true), (820, true)], 900);
        assert_eq!(got, vec![(0, 20), (800, 820)]);
    }

    #[test]
    fn a_touch_now_and_then_while_the_ai_works_is_not_you_working() {
        let rare = [(0, true), (25, true), (50, true)];
        assert_eq!(play(&rare, 200), vec![(0, 50)]);
        assert!(play_with(&rare, 200, AWAY_WATCHING).is_empty());
        // Coding by hand meanwhile still counts.
        let coding: Vec<_> = (0..=10).map(|i| (i * 10, true)).collect();
        let got = play_with(&coding, 200, AWAY_WATCHING);
        assert_eq!((got[0].0, got[got.len() - 1].1), (0, 100));
    }

    #[test]
    fn a_short_run_you_only_watched_is_not_a_pause() {
        // You press Enter at 100. The AI works from then until 140.
        let log = [prompt(100, "game"), ev(140, "game", EventKind::AgentStop)];
        assert_eq!(only_watched(&log, "game", 100, 150), Some(140));
        assert_eq!(only_watched(&log, "game", 98, 141), Some(140));
        // Reading for as long once it is done, or a run too short to matter.
        assert_eq!(only_watched(&log, "game", 141, 190), None);
        assert_eq!(only_watched(&log, "game", 125, 170), None);
        assert_eq!(only_watched(&log, "site", 100, 150), None);

        // What is logged: typing until Enter, and what comes after the answer.
        let mut s = Stretch::default();
        for at in [80, 90, 100] {
            assert_eq!(s.input(at, game(), AWAY), None);
        }
        assert_eq!(s.pause(&game(), 115), None);
        assert_eq!(s.pause(&None, 150), None);
        // Also when you open your own program to try what it made.
        let own = game().map(|t| Target {
            tool: OWN_PROGRAM_TOOL.into(),
            ..t
        });
        assert_eq!(s.pause(&own, 150), Some(100));
        assert_eq!(s.pause(&game(), 150), Some(100));
        let typed = s.skip_to(140).unwrap();
        assert_eq!(
            (typed.ts, typed.kind),
            (100, EventKind::Active { secs: 20 })
        );
        assert_eq!(s.input(150, game(), AWAY), None);
        let read = s.close().unwrap();
        assert_eq!((read.ts, read.kind), (150, EventKind::Active { secs: 10 }));
    }

    #[test]
    fn only_working_until_something_finished() {
        let of = |session: u32, e: Event| Event {
            session: Some(session),
            ..e
        };
        let stop = |ts| ev(ts, "game", EventKind::AgentStop);
        let tool = |ts| ev(ts, "game", EventKind::AgentTool);
        let mut log = vec![of(1, prompt(0, "game"))];
        assert!(only_working(&log, "game", 10));
        assert!(!only_working(&log, "site", 10));
        // Two at work, and one of them is done: that is there to be read.
        log.push(of(2, prompt(20, "game")));
        log.push(of(1, stop(100)));
        assert!(!only_working(&log, "game", 110));
        // You did something else, so you are done reading.
        log.push(ev(130, "game", EventKind::Commit));
        assert!(only_working(&log, "game", 140));
        log.push(of(2, stop(200)));
        log.push(ev(210, "game", EventKind::Commit));
        assert!(!only_working(&log, "game", 220));
        // It goes on by itself. Your last action was after its last answer.
        log.push(of(2, tool(230)));
        assert!(only_working(&log, "game", 240));
        // No sign of it for long: it probably crashed.
        assert!(!only_working(&log, "game", 231 + WORK_WINDOW));
    }

    #[test]
    fn another_app_ends_it_at_once() {
        let got = play(
            &[(0, true), (30, true), (40, false), (60, true), (90, true)],
            200,
        );
        assert_eq!(got, vec![(0, 30), (60, 90)]);
    }

    #[test]
    fn the_notice_in_wsl_sends_you_to_windows() {
        let text = less_here(true, Support::No).unwrap();
        assert!(text.contains("ember wsl add"), "{text}");
        assert!(!text.contains("changed code counts"), "{text}");
        assert!(less_here(false, Support::No)
            .unwrap()
            .contains("changed code counts"));
        assert_eq!(less_here(false, Support::Yes), None);
    }

    #[test]
    fn nothing_starts_before_you_were_told() {
        let mut c = Control::default();
        assert!(!is_on(&c));
        c.activity_told = true;
        assert!(is_on(&c));
        c.activity = Some(false);
        assert!(!is_on(&c));
    }

    #[test]
    fn coding_without_ai_counts_from_a_saved_change_until_ten_minutes_after() {
        let c = told_all();
        let at = |c: &Control, app, log: &[Event], now| target(c, app, log, now).map(|t| t.project);
        assert!(wanted(&c, &[], 0) && needs_no_ai(&c));
        // Nothing says yet what you are working on.
        assert_eq!(at(&c, "code", &[], 0), None);
        let old = [prompt(0, "site")];
        assert_eq!(at(&c, "code", &old, WORK_WINDOW + 1), None);
        for kind in [EventKind::HumanEdit, EventKind::Commit] {
            let log = [ev(100, "game", kind)];
            assert_eq!(at(&c, "code", &log, 700).as_deref(), Some("game"));
            assert_eq!(at(&c, "code", &log, 701), None);
            assert_eq!(at(&c, "steam", &log, 200), None);
            // Not when that part is off, nor before you were told.
            assert_eq!(at(&told(), "code", &log, 200), None);
            let first = Control {
                hand_coding: None,
                ..told()
            };
            assert_eq!(at(&first, "code", &log, 200), None);
        }
        // Time counted before doesn't keep itself going, and nor does a test run.
        for kind in [EventKind::Active { secs: 60 }, EventKind::TestRun] {
            assert_eq!(at(&c, "code", &[ev(100, "game", kind)], 200), None);
        }
    }

    #[test]
    fn each_switch_turns_hand_coding_off() {
        let off = Some(false);
        assert!(!counts_alone(&Control {
            activity: off,
            ..told_all()
        }));
        assert!(!counts_alone(&Control {
            hand_edits: off,
            ..told_all()
        }));
        assert!(!counts_alone(&Control {
            hand_coding: off,
            ..told_all()
        }));
        assert!(!counts_alone(&Control::default()));
        let dir = std::env::temp_dir().join(format!("ember-switch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let c = || control::load(&dir).unwrap();
        control::set_counting(&dir, true).unwrap();
        assert!(counts_alone(&c()));
        // The app's switch turns off all of it, and back on what wasn't named.
        control::set_counting(&dir, false).unwrap();
        assert!(!is_on(&c()) && !c().hand_edits_on() && !must_tell(&c()));
        control::set_counting(&dir, true).unwrap();
        assert!(counts_alone(&c()));
        control::set_hand_coding(&dir, false).unwrap();
        control::set_counting(&dir, false).unwrap();
        control::set_counting(&dir, true).unwrap();
        assert!(is_on(&c()) && c().hand_edits_on() && !counts_alone(&c()));
        control::set_hand_coding(&dir, true).unwrap();
        assert!(counts_alone(&c()));
        // Ember taken out of every tool: told again before it ever restarts.
        control::forget_hand_told(&dir).unwrap();
        assert!(!counts_alone(&c()) && must_tell(&c()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn who_saw_the_first_notice_is_told_once_more() {
        let first = Control {
            activity_told: true,
            ..Default::default()
        };
        // What they know about goes on meanwhile.
        assert!(is_on(&first) && must_tell(&first));
        // And so is who knows all but hand coding with no AI around.
        assert!(must_tell(&told()) && !counts_alone(&told()));
        assert!(!must_tell(&told_all()) && counts_alone(&told_all()));
        let off = Control {
            activity: Some(false),
            ..first
        };
        assert!(!must_tell(&off));
        // Turning it on by hand is being told.
        let dir = std::env::temp_dir().join(format!("ember-told-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        control::set_activity(&dir, true).unwrap();
        let c = control::load(&dir).unwrap();
        assert!(is_on(&c) && !must_tell(&c));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_desktop_that_said_no_is_asked_again_soon() {
        let dir = std::env::temp_dir().join(format!("ember-refused-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!refused_lately(&dir, 1_000));
        std::fs::write(dir.join(REFUSED_FILE), "1000").unwrap();
        assert!(refused_lately(&dir, 1_000 + ASK_AGAIN - 1));
        assert!(!refused_lately(&dir, 1_000 + ASK_AGAIN));
        // The clock was set back.
        assert!(!refused_lately(&dir, 999));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
