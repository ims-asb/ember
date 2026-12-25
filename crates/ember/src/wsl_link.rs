// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! The WSL side of `ember wsl` (the Windows side is `wsl.rs`).
//!
//! Ember inside a distro keeps its own hash-chained log, as anywhere. Once
//! Windows has linked the distro, every new entry is also written to a folder
//! in Ember's own folder on the Windows drive, by the command that logged it.
//! Windows reads that folder and never looks inside the distro, because a look
//! would start a stopped distro or keep a running one from stopping.
//!
//! Nothing here stays running. A process left behind inside a distro keeps it,
//! and WSL's memory, from being let go.

use std::io::{BufRead, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ember_core::Entry;
use serde::{Deserialize, Serialize};

use crate::remote::{read_json, write_json};
use crate::{activity, remote, store, sync, wsl};

const LINK: &str = "wsl_link.json";
const STATE: &str = "wsl_mirror.json";
const LOCK: &str = "wsl-mirror";
/// The file on the Windows side that holds what Windows has yet to read.
pub(crate) const SPOOL: &str = "log.jsonl";
/// How far Windows has read.
pub(crate) const ACK: &str = "ack.json";
/// Holds the link's id, to know that both sides mean the same folder.
pub(crate) const HELLO: &str = "hello";
/// Written now and then so Windows puts its own time on it.
const CLOCK: &str = "clock";
/// Past this size, what Windows has read is cut from the start of the spool.
const TRIM_AT: u64 = 256 * 1024;
/// Difference in clocks that is just rounding.
const CLOCK_JITTER: i64 = 2;

/// Whether this process runs inside WSL (1 or 2).
pub fn inside() -> bool {
    static INSIDE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *INSIDE.get_or_init(|| {
        if !cfg!(target_os = "linux") {
            return false;
        }
        let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
        // Containers on WSL share its kernel, but are not a distro.
        kernel.to_lowercase().contains("microsoft")
            && (std::env::var_os("WSL_DISTRO_NAME").is_some() || Path::new("/run/WSL").exists())
    })
}

/// How this distro is linked to Ember on Windows.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Link {
    id: String,
    /// Ember's folder for this link on the Windows drive.
    to: PathBuf,
    /// The Windows user's home, as seen from here. Ember on Windows reads the
    /// AI tools' folders in there.
    windows_home: PathBuf,
    /// This distro's name. A copy of a distro brings this file along.
    distro: String,
    /// The first entry that Windows counts.
    first: u64,
    /// The link has ended. `windows_home` still says what Windows reads.
    #[serde(default)]
    left: bool,
}

/// What was written for Windows so far.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct State {
    /// The next entry to write, and where it starts in the log.
    upto: u64,
    offset: u64,
    /// The first entry in the spool, and how long the spool should be.
    base: u64,
    len: u64,
    /// The clock correction in force, and from which entry each one holds.
    #[serde(default)]
    skew: i64,
    #[serde(default)]
    skews: Vec<(u64, i64)>,
    /// The newest time in an excluded folder that was passed on.
    #[serde(default)]
    excluded: Option<i64>,
    #[serde(default)]
    last: Option<i64>,
    #[serde(default)]
    error: Option<String>,
}

/// One line of the spool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub(crate) enum Line {
    Header {
        ember_wsl: u32,
        id: String,
    },
    /// The WSL clock is this many seconds ahead, for the entries that follow.
    Clock {
        clock: i64,
    },
    /// You did something in a folder Ember leaves alone. Only the time.
    Excluded {
        excluded: i64,
    },
    /// The distro stopped sharing. Nothing comes after this.
    Left {
        left: bool,
    },
    Entry(Entry),
}

impl Line {
    fn text(&self) -> String {
        serde_json::to_string(self).expect("json") + "\n"
    }
}

fn load(dir: &Path) -> Result<Option<Link>, String> {
    if !dir.join(LINK).exists() {
        return Ok(None);
    }
    read_json(&dir.join(LINK)).map(Some)
}

fn active(dir: &Path) -> Result<Option<Link>, String> {
    Ok(load(dir)?.filter(|l| !l.left))
}

/// Whether Windows counts what is logged here.
pub fn is_linked() -> bool {
    store::data_dir().is_ok_and(|d| active(&d).is_ok_and(|l| l.is_some()))
}

/// The Windows home that Ember on Windows reads itself.
pub(crate) fn windows_home() -> Option<PathBuf> {
    let link = load(&store::data_dir().ok()?).ok()??;
    Some(link.windows_home)
}

// ----------------------------------------------------- writing for Windows

/// Write what is new in the log for Windows. Called after every append. Costs
/// one look for a file when there is no link, and never fails the caller.
pub(crate) fn mirror_quietly(dir: &Path) {
    if dir.join(LINK).exists() {
        // The reason is kept for `ember status` and `ember doctor`.
        let _ = mirror(dir);
    }
}

fn mirror(dir: &Path) -> Result<(), String> {
    store::locked(LOCK, || mirror_locked(dir))
}

fn mirror_locked(dir: &Path) -> Result<(), String> {
    let Some(link) = active(dir)? else {
        return Ok(());
    };
    let old: State = read_json(&dir.join(STATE))?;
    let result = check_distro(&link).and_then(|()| write_new(dir, &link, &old, store::clock_jump));
    let new = match &result {
        Ok(new) => new.clone(),
        Err(e) => State {
            error: Some(e.clone()),
            ..old.clone()
        },
    };
    if new != old {
        write_json(&dir.join(STATE), &new)?;
    }
    result.map(|_| ())
}

/// Two copies of one distro writing to the same place would mix two logs.
fn check_distro(link: &Link) -> Result<(), String> {
    match std::env::var("WSL_DISTRO_NAME") {
        Ok(name) if !name.is_empty() && !link.distro.is_empty() && name != link.distro => {
            Err(format!(
                "this distro is called {name}, but the link was made for {}. If it is a copy or was renamed: run `ember remote release` here, then `ember wsl add {name}` in Windows.",
                link.distro
            ))
        }
        _ => Ok(()),
    }
}

/// The entries after `from`, from byte `offset` of the log, and where they end.
fn entries_after(dir: &Path, offset: u64, from: u64) -> Result<(Vec<Entry>, u64), String> {
    let changed = || {
        "Ember's log here was changed or replaced. Run `ember remote release` here, then `ember wsl add` in Windows, to start again from now.".to_string()
    };
    let path = dir.join("ledger.jsonl");
    let mut file = match std::fs::File::open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && offset == 0 => {
            return Ok((Vec::new(), 0))
        }
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    if file.metadata().map_err(|e| e.to_string())?.len() < offset {
        return Err(changed());
    }
    let mut text = Vec::new();
    file.seek(SeekFrom::Start(offset))
        .and_then(|_| file.read_to_end(&mut text))
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    // Another command may be in the middle of writing a line.
    let whole = text.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    text.truncate(whole);
    let mut entries = Vec::new();
    for line in String::from_utf8_lossy(&text).lines() {
        let e: Entry = serde_json::from_str(line).map_err(|_| changed())?;
        if e.seq != from + entries.len() as u64 {
            return Err(changed());
        }
        entries.push(e);
    }
    Ok((entries, offset + whole as u64))
}

/// `jump`: how far the clock was moved since this command started.
fn write_new(
    dir: &Path,
    link: &Link,
    old: &State,
    jump: impl Fn() -> i64,
) -> Result<State, String> {
    let (entries, offset) = entries_after(dir, old.offset, old.upto)?;
    let excluded = activity::excluded_at(dir).filter(|t| Some(*t) > old.excluded);
    let spool = link.to.join(SPOOL);
    let len = std::fs::metadata(&spool).ok().map(|m| m.len());
    let whole = len == Some(old.len);
    if entries.is_empty() && excluded.is_none() && whole {
        return Ok(State {
            error: None,
            ..old.clone()
        });
    }
    if !link.to.is_dir() {
        let theirs = link.to.parent().and_then(Path::parent);
        return Err(if theirs.is_some_and(Path::is_dir) {
            "Ember on Windows no longer reads this distro. Run `ember wsl add` in Windows to count it again, or `ember remote release` here to let it count on its own.".into()
        } else {
            "the Windows drive can't be seen from here, so Windows doesn't get this time yet".into()
        });
    }
    let mut new = State {
        upto: old.upto + entries.len() as u64,
        offset,
        excluded: excluded.or(old.excluded),
        last: Some(store::now()),
        error: None,
        ..old.clone()
    };
    // What the clock was off when these entries were made. WSL can set it right
    // between that and now, which it does soon after the computer wakes up.
    let mut made = old.skew;
    if !entries.is_empty() || excluded.is_some() {
        new.skew = clock_skew(&link.to)?;
        made = skew_before(new.skew, jump());
        if made != old.skew {
            new.skews.push((old.upto, made));
        }
        if new.skew != made {
            new.skews.push((new.upto, new.skew));
        }
    }
    let read: Ack = read_json(&link.to.join(ACK)).unwrap_or_default();
    let read = read.next.clamp(link.first, new.upto);
    // Cutting means writing the rest again, so wait until most of it is read.
    let trim = old.len >= TRIM_AT && read.saturating_sub(old.base) * 2 > old.upto - old.base;
    let mut text = String::new();
    if whole && !trim {
        if made != old.skew {
            text += &Line::Clock { clock: made }.text();
        }
        for e in entries {
            text += &Line::Entry(e).text();
        }
        if let Some(excluded) = excluded {
            text += &Line::Excluded { excluded }.text();
        }
        if new.skew != made {
            text += &Line::Clock { clock: new.skew }.text();
        }
        append(&spool, &text)?;
        new.len = old.len + text.len() as u64;
        return Ok(new);
    }
    // New, cut short by a crash, or due for a trim: write it from where Windows is.
    text += &Line::Header {
        ember_wsl: 1,
        id: link.id.clone(),
    }
    .text();
    let from = new.skews.iter().rposition(|(seq, _)| *seq <= read);
    new.skews.drain(..from.unwrap_or(0));
    let mut skew = 0;
    for e in entries_from(dir, read, new.upto)? {
        let at = new.skews.iter().rev().find(|(seq, _)| *seq <= e.seq);
        let now = at.map_or(0, |(_, s)| *s);
        if now != skew {
            skew = now;
            text += &Line::Clock { clock: skew }.text();
        }
        text += &Line::Entry(e).text();
    }
    if skew != new.skew {
        text += &Line::Clock { clock: new.skew }.text();
    }
    if let Some(excluded) = new.excluded {
        text += &Line::Excluded { excluded }.text();
    }
    replace(&spool, &text)?;
    new.base = read;
    new.len = text.len() as u64;
    Ok(new)
}

/// Entries `from..to`, read from the start of the log.
fn entries_from(dir: &Path, from: u64, to: u64) -> Result<Vec<Entry>, String> {
    let mut out = Vec::new();
    if from >= to {
        return Ok(out);
    }
    let path = dir.join("ledger.jsonl");
    let file =
        std::fs::File::open(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    for (seq, line) in (0..to).zip(std::io::BufReader::new(file).lines()) {
        let line = line.map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        if seq >= from {
            out.push(serde_json::from_str(&line).map_err(|_| "Ember's log here is damaged")?);
        }
    }
    Ok(out)
}

/// Windows (or a virus scanner) can hold a file for a moment.
fn retry(what: &Path, mut f: impl FnMut() -> std::io::Result<()>) -> Result<(), String> {
    let mut tries = 0;
    loop {
        match f() {
            Ok(()) => return Ok(()),
            Err(e) if tries >= 3 => return Err(format!("cannot write {}: {e}", what.display())),
            Err(_) => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

fn append(spool: &Path, text: &str) -> Result<(), String> {
    let mut file = None;
    retry(spool, || {
        file = Some(std::fs::OpenOptions::new().append(true).open(spool)?);
        Ok(())
    })?;
    // Not tried again: half of it may be there. The length then tells the next
    // write to start over.
    let mut file = file.expect("just opened");
    file.write_all(text.as_bytes())
        .map_err(|e| format!("cannot write {}: {e}", spool.display()))
}

fn replace(path: &Path, text: &str) -> Result<(), String> {
    let tmp = path.with_extension("tmp");
    retry(path, || {
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, path)
    })
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Ack {
    pub next: u64,
}

/// How far the clock here is ahead of Windows' (seconds). A file on a Windows
/// drive gets its time from Windows, also when the clock in WSL fell behind
/// while the computer slept.
fn clock_skew(on_windows: &Path) -> Result<i64, String> {
    let path = on_windows.join(CLOCK);
    let _ = std::fs::remove_file(&path);
    let started = Instant::now();
    let mut theirs = None;
    retry(&path, || {
        let mut file = std::fs::File::create(&path)?;
        file.write_all(b"x")?;
        file.sync_all()?;
        theirs = Some(std::fs::metadata(&path)?.modified()?);
        Ok(())
    })?;
    let secs = |t: SystemTime| match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    };
    // Both from one look at the clock, as it can be set right in between.
    let after = SystemTime::now();
    let before = after - started.elapsed();
    Ok(skew(
        secs(before),
        theirs.map_or_else(|| secs(before), secs),
        secs(after),
    ))
}

/// Our clock read `before` and `after` around the moment Windows' read `theirs`.
fn skew(before: i64, theirs: i64, after: i64) -> i64 {
    let ahead = if theirs < before {
        before - theirs
    } else {
        (after - theirs).min(0)
    };
    if ahead.abs() <= CLOCK_JITTER {
        0
    } else {
        ahead
    }
}

/// How far ahead the clock was before it was moved by `jump`, if it's `skew` now.
fn skew_before(skew: i64, jump: i64) -> i64 {
    if jump.abs() <= CLOCK_JITTER {
        skew
    } else {
        skew - jump
    }
}

// ---------------------------------------------------- what Windows asks for

/// The answer to a command that Windows runs in here.
#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Answer {
    pub ember_wsl: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// How many entries were in the log when it was linked, and the last hash.
    #[serde(default)]
    pub next: u64,
    #[serde(default)]
    pub head: String,
}

/// Print the answer. Errors go in it, so the words reach the person on Windows.
fn answer(result: Result<Answer, String>) -> Result<(), String> {
    let answer = result.unwrap_or_else(|e| Answer {
        error: Some(e),
        ..Default::default()
    });
    let answer = Answer {
        ember_wsl: 1,
        ..answer
    };
    println!("{}", serde_json::to_string(&answer).expect("json"));
    Ok(())
}

fn same_place(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// `ember wsl join`: from now on, write new entries to `to` as well.
fn join(to: &Path, home: &Path, id: &str) -> Result<Answer, String> {
    if cfg!(windows) {
        return Err(
            "`ember` in this distro is the one for Windows. Install Ember for Linux in it.".into(),
        );
    }
    let hello = std::fs::read_to_string(to.join(HELLO)).unwrap_or_default();
    if !wsl::is_id(id) || hello.trim() != id {
        return Err("the Windows drive can't be seen from inside the distro. Mounting it (`[automount]` in /etc/wsl.conf) has to be on.".into());
    }
    let dir = store::ensure_dir()?;
    if to
        .parent()
        .and_then(Path::parent)
        .is_some_and(|theirs| same_place(theirs, &dir))
    {
        return Err(
            "Ember in this distro already uses Ember's folder on Windows, so its time is counted."
                .into(),
        );
    }
    if sync::load_config().is_ok() {
        return Err("Ember in this distro is signed in and sends its own time. Run `ember logout` in it first, then add it again.".into());
    }
    if let Some(old) = active(&dir)? {
        // Windows forgot the old link, or this is the same Windows trying again.
        if old.to.is_dir()
            && !same_place(
                old.to.parent().unwrap_or(&old.to),
                to.parent().unwrap_or(to),
            )
        {
            return Err("Ember of another Windows user already reads this distro. Run `ember remote release` in it first.".into());
        }
        leave(&dir, &old)?;
    }
    let link = Link {
        id: id.into(),
        to: to.into(),
        windows_home: home.into(),
        distro: std::env::var("WSL_DISTRO_NAME").unwrap_or_default(),
        ..Default::default()
    };
    // Its past stays out, also what the AI tools' own logs still hold.
    write_json(
        &dir.join(LINK),
        &Link {
            left: true,
            ..link.clone()
        },
    )?;
    crate::cli::import_local();
    let out = start_link(&dir, link).inspect_err(|_| {
        let _ = std::fs::remove_file(dir.join(LINK));
    })?;
    // This also makes the spool, so a folder that can't be written shows now.
    if let Err(e) = mirror(&dir) {
        leave(&dir, &active(&dir)?.expect("just linked"))?;
        return Err(e);
    }
    Ok(out)
}

/// Link from the end of the log as it is now, with nothing logged in between.
fn start_link(dir: &Path, link: Link) -> Result<Answer, String> {
    let mut out = Answer::default();
    store::append_from(|entries| {
        out.next = entries.len() as u64;
        out.head = entries
            .last()
            .map_or(ember_core::ledger::GENESIS.into(), |e| e.hash.clone());
        remote::claim_log(&link.id, out.next)?;
        let state = State {
            upto: out.next,
            offset: std::fs::metadata(dir.join("ledger.jsonl")).map_or(0, |m| m.len()),
            base: out.next,
            excluded: activity::excluded_at(dir),
            ..Default::default()
        };
        write_json(&dir.join(STATE), &state)?;
        let first = out.next;
        write_json(&dir.join(LINK), &Link { first, ..link })?;
        Ok(Vec::new())
    })?;
    Ok(out)
}

fn linked_as(id: &str) -> Result<PathBuf, String> {
    let dir = store::data_dir()?;
    match active(&dir)? {
        Some(l) if l.id == id => Ok(dir),
        _ => Err("this distro is no longer linked to Ember on Windows. Run `ember wsl remove` and `ember wsl add` for it again.".into()),
    }
}

/// End the link: entries written so far are Windows' to count, later ones are not.
fn leave(dir: &Path, link: &Link) -> Result<(), String> {
    let _ = mirror(dir);
    store::locked(LOCK, || {
        let state: State = read_json(&dir.join(STATE))?;
        // Told twice after a crash in between, it changes nothing.
        remote::finish_log(&link.id, state.upto)?;
        write_json(
            &dir.join(LINK),
            &Link {
                left: true,
                ..link.clone()
            },
        )?;
        // What is still unread stays there for Windows to read.
        let _ = append(&link.to.join(SPOOL), &Line::Left { left: true }.text());
        Ok(())
    })
}

/// `ember remote release` inside a linked distro. False if there is no link.
pub(crate) fn release() -> Result<bool, String> {
    let dir = store::data_dir()?;
    let Some(link) = active(&dir)? else {
        return Ok(false);
    };
    leave(&dir, &link)?;
    println!("Released. Ember in this distro counts on its own from now on; time already passed to Windows isn't sent again.");
    Ok(true)
}

/// The commands that Ember on Windows runs in here.
pub(crate) fn run(rest: &[&str]) -> Result<(), String> {
    match rest {
        ["join", "--to", to, "--home", home, "--id", id] => {
            answer(join(Path::new(to), Path::new(home), id))
        }
        ["flush", "--id", id] => answer(linked_as(id).and_then(|dir| {
            crate::cli::import_local();
            mirror(&dir).map(|()| Answer::default())
        })),
        ["leave", "--id", id] => answer(linked_as(id).and_then(|dir| {
            let link = active(&dir)?.expect("linked");
            leave(&dir, &link).map(|()| Answer::default())
        })),
        _ => Err(wsl::USAGE.into()),
    }
}

/// What `ember status` and `ember doctor` say inside a distro: the text, and
/// what is wrong, if anything is.
pub fn state(dir: &Path) -> Option<(String, Option<String>)> {
    if active(dir).ok()?.is_some() {
        let s: State = read_json(&dir.join(STATE)).unwrap_or_default();
        return Some((
            "Ember on Windows counts the time in this distro".into(),
            s.error,
        ));
    }
    inside().then(|| {
        (
            "on its own. With Ember on Windows too, `ember wsl add` there counts both on one timeline, and sees the keyboard".into(),
            None,
        )
    })
}

/// Why this log can't sync or move time while Windows reads it.
pub(crate) fn in_the_way(what: &str) -> Option<String> {
    is_linked().then(|| {
        format!("Ember on Windows reads this distro's time and counts it, so {what} there. To let this distro count on its own, run `ember remote release` here.")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ember_core::{Event, EventKind};

    #[test]
    fn the_clocks_are_compared_with_the_time_the_look_took() {
        assert_eq!(skew(100, 104, 110), 0, "in between");
        assert_eq!(skew(100, 98, 110), 0, "rounding");
        assert_eq!(skew(100, 40, 110), 60, "ahead of Windows");
        assert_eq!(skew(100, 3_700, 100), -3_600, "behind after sleep");
        assert_eq!(skew_before(0, 3_600), -3_600, "set right since");
        assert_eq!(skew_before(-3_600, 1), -3_600, "not moved");
        assert_eq!(skew_before(60, -40), 100, "moved, still ahead");
    }

    #[test]
    fn a_file_on_this_computer_shows_no_difference() {
        let dir = std::env::temp_dir().join(format!("ember-wsl-clock-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(clock_skew(&dir), Ok(0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Entries keep the correction they were written under, also when the file
    /// has to be written again much later.
    #[test]
    fn a_rewritten_file_says_which_clock_each_entry_had() {
        let dir = std::env::temp_dir().join(format!("ember-wsl-skews-{}", std::process::id()));
        let to = dir.join("wsl/ab");
        std::fs::create_dir_all(&to).unwrap();
        let mut last = None;
        let mut text = String::new();
        for i in 0..4 {
            let e = Entry::next(
                last.as_ref(),
                Event {
                    ts: 1_000 + i,
                    project: "game".into(),
                    tool: "claude-code".into(),
                    kind: EventKind::AgentTool,
                    diff: None,
                    session: None,
                },
            );
            text += &(serde_json::to_string(&e).unwrap() + "\n");
            last = Some(e);
        }
        std::fs::write(dir.join("ledger.jsonl"), &text).unwrap();
        let link = Link {
            id: "ab".into(),
            to: to.clone(),
            ..Default::default()
        };
        // The clock was 60 seconds ahead until entry 2, and is right now.
        let old = State {
            upto: 2,
            offset: text.lines().take(2).map(|l| l.len() as u64 + 1).sum(),
            len: 999,
            skew: 60,
            skews: vec![(0, 60)],
            ..Default::default()
        };
        let short = |l: &str| match serde_json::from_str(l).unwrap() {
            Line::Header { .. } => "head".to_string(),
            Line::Clock { clock } => format!("clock {clock}"),
            Line::Entry(e) => e.seq.to_string(),
            other => format!("{other:?}"),
        };
        let spool = || -> Vec<String> {
            let text = std::fs::read_to_string(to.join(SPOOL)).unwrap();
            text.lines().map(short).collect()
        };
        let new = write_new(&dir, &link, &old, || 0).unwrap();
        assert_eq!(spool(), ["head", "clock 60", "0", "1", "clock 0", "2", "3"]);
        assert_eq!((new.upto, new.base, new.skew), (4, 0, 0));
        assert_eq!(
            write_new(&dir, &link, &new, || 0).unwrap(),
            new,
            "nothing new"
        );

        // Windows read three, then the file was lost.
        write_json(&to.join(ACK), &Ack { next: 3 }).unwrap();
        std::fs::remove_file(to.join(SPOOL)).unwrap();
        let new = write_new(&dir, &link, &new, || 0).unwrap();
        assert_eq!(spool(), ["head", "3"]);
        assert_eq!(new.base, 3);

        // WSL sets the clock right between making an entry and writing it.
        let log =
            |n: usize| -> String { text.lines().take(n).map(|l| l.to_string() + "\n").collect() };
        let spool_of = |to: &Path| std::fs::read_to_string(to.join(SPOOL)).unwrap();
        std::fs::write(to.join(SPOOL), "").unwrap();
        std::fs::remove_file(to.join(ACK)).unwrap();
        std::fs::write(dir.join("ledger.jsonl"), log(1)).unwrap();
        let new = write_new(&dir, &link, &State::default(), || 0).unwrap();
        std::fs::write(dir.join("ledger.jsonl"), log(2)).unwrap();
        let new = write_new(&dir, &link, &new, || 1_200).unwrap();
        std::fs::write(dir.join("ledger.jsonl"), log(3)).unwrap();
        let new = write_new(&dir, &link, &new, || 0).unwrap();
        let written = ["0", "clock -1200", "1", "clock 0", "2"];
        assert_eq!(spool()[spool().len() - 5..], written);
        assert_eq!(new.len, spool_of(&to).len() as u64);
        // And the same when the file has to be written again.
        std::fs::remove_file(to.join(SPOOL)).unwrap();
        write_new(&dir, &link, &new, || 0).unwrap();
        assert_eq!(spool()[1..], written);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
