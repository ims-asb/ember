// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember wsl`: count the AI tools you run inside WSL, together with Windows.
//!
//! The keyboard, the screen and usually the terminal belong to Windows; the AI
//! tool, its hooks and its logs belong to a Linux distro. Ember runs on both
//! sides. The one inside the distro writes what it logs to a folder on the
//! Windows drive as well (`wsl_link.rs`), and this one adds it to its own log.
//! One log means one timeline: a minute spent on both sides is counted once,
//! and what you do in the distro tells the activity watcher which project the
//! keyboard time belongs to. Only Windows signs in.
//!
//! What this must not do is keep WSL awake. A distro stops on its own about 15
//! seconds after its last session ends, and opening any file under `\\wsl$` or
//! running anything in a distro starts it or keeps it going. So:
//! - Reading looks only at the folder on the Windows drive.
//! - AI tools without hooks (Codex and others) leave only their own logs inside
//!   the distro. Ember in there is asked to read them, but only when the distro
//!   has stayed up for well over its idle time since we last asked. Then
//!   something else keeps it running, and a question changes nothing.
//! - `\\wsl$` folders are never read in the background.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

use ember_core::ledger::GENESIS;
use ember_core::{Entry, Event, EventKind, SSH_SUFFIX, WSL_SUFFIX};
use serde::{Deserialize, Serialize};

use crate::remote::{self, plain, read_json, write_json, Pauses};
use crate::wsl_link::{Ack, Answer, Line, ACK, HELLO, SPOOL};
use crate::{activity, autostart, control, logread, setup, store, wsl_link};

pub(crate) const USAGE: &str = "usage: ember wsl [list]
       ember wsl add [DISTRO] [--user NAME] [--setup]
       ember wsl remove DISTRO [--user NAME]
       ember wsl read
Run it in Windows. In WSL, `ember remote release` ends the link.";

const LINKS: &str = "wsl.json";
const FOLDER: &str = "wsl";
const LOCK: &str = "wsl";
/// How long to wait between two questions to a distro. It must be longer than
/// the time a distro stays up with nothing using it.
const ASK_EVERY: i64 = 120;
/// Added to that idle time when `.wslconfig` makes it longer.
const IDLE_MARGIN: i64 = 60;
/// Two reports of one event come within this many seconds of each other. It is
/// also how long an event waits for the other report.
const SAME_EVENT: i64 = 3;
/// How much of the log's end is searched for the other report.
const LOG_TAIL_BYTES: u64 = 512 * 1024;
/// Distros that programs make for themselves.
const NOT_YOURS: &[&str] = &["docker-desktop", "rancher-desktop", "podman-"];

/// A distro whose time this computer counts. All of it stays on this computer.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Link {
    distro: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    user: Option<String>,
    id: String,
    /// How many of its entries were read (or skipped when it was added), and
    /// the hash of the last of those.
    next: u64,
    head: String,
    /// Events added to this computer's log so far.
    #[serde(default)]
    events: u64,
    #[serde(default)]
    last_read: Option<i64>,
    #[serde(default)]
    last_error: Option<String>,
    /// Set while events are being written, so a crash in between can't log
    /// them twice.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    writing: bool,
    /// When we last ran something in the distro, and when we last checked
    /// whether it was time to.
    #[serde(default)]
    asked: Option<i64>,
    #[serde(default)]
    checked: Option<i64>,
    /// The distro ended the link.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    left: bool,
}

impl Link {
    fn name(&self) -> String {
        match &self.user {
            Some(u) => format!("{} (user {u})", self.distro),
            None => self.distro.clone(),
        }
    }

    fn is(&self, distro: &str, user: Option<&str>) -> bool {
        self.distro.eq_ignore_ascii_case(distro) && self.user.as_deref() == user
    }

    fn folder(&self, dir: &Path) -> PathBuf {
        dir.join(FOLDER).join(&self.id)
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Links {
    links: Vec<Link>,
}

fn load(dir: &Path) -> Result<Vec<Link>, String> {
    Ok(read_json::<Links>(&dir.join(LINKS))?.links)
}

fn save(dir: &Path, links: Vec<Link>) -> Result<(), String> {
    write_json(&dir.join(LINKS), &Links { links })
}

/// Save what changed about one link. Hold the lock.
fn save_one(dir: &Path, l: &Link) -> Result<(), String> {
    let mut all = load(dir)?;
    match all.iter_mut().find(|x| x.id == l.id) {
        Some(x) => *x = l.clone(),
        None => all.push(l.clone()),
    }
    save(dir, all)
}

/// Whether there is a distro to read at all. Cheap: asked every few seconds.
pub(crate) fn any(dir: &Path) -> bool {
    dir.join(LINKS).exists() && load(dir).is_ok_and(|l| l.iter().any(|l| !l.left))
}

pub(crate) fn is_id(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn new_id() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| format!("cannot make a random id: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

// -------------------------------------------------- what is off limits here

/// Whether Ember may read `path` when nobody asked it to.
///
/// On Windows, not a folder inside WSL: looking would start the distro or keep
/// it awake. In a linked distro, not a tool's folder in the Windows home: Ember
/// on Windows reads that, and the same session would come in twice.
pub(crate) fn may_read(path: &Path) -> bool {
    if cfg!(windows) {
        return !in_wsl(&path.to_string_lossy());
    }
    let Some(home) = wsl_link::windows_home() else {
        return true;
    };
    let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    // The folder itself may not exist yet while the one above is a link.
    let real_path = path
        .ancestors()
        .find(|p| p.exists())
        .map_or_else(|| path.to_path_buf(), real);
    !real_path.starts_with(real(&home))
}

/// Settings that send an AI tool's folder into a distro. Its own Ember reads it.
pub(crate) fn folders_not_read() -> Vec<&'static str> {
    [
        "CODEX_HOME",
        "PI_CODING_AGENT_DIR",
        "PI_CODING_AGENT_SESSION_DIR",
        "FREEBUFF_CONFIG_DIR",
        "HERMES_HOME",
        "CLINE_DATA_DIR",
        "CLINE_DIR",
    ]
    .into_iter()
    .filter(|v| cfg!(windows) && std::env::var(v).is_ok_and(|p| in_wsl(&p)))
    .collect()
}

/// Whether a Windows path is inside a distro: `\\wsl$\Ubuntu\home`, also
/// `\\wsl.localhost\...` and `\\?\UNC\wsl$\...`, with either kind of slash.
fn in_wsl(path: &str) -> bool {
    let path = path.replace('/', "\\").to_lowercase();
    let path = path
        .strip_prefix(r"\\?\unc\")
        .or_else(|| path.strip_prefix(r"\\"))
        .unwrap_or("");
    let host = path.split('\\').next().unwrap_or("");
    host == "wsl$" || host == "wsl.localhost"
}

// ------------------------------------------------------- running wsl.exe

fn program() -> std::ffi::OsString {
    std::env::var_os("EMBER_WSL").unwrap_or_else(|| "wsl.exe".into())
}

/// `EMBER_WSL` names another program to run as `wsl.exe`.
fn supported() -> bool {
    cfg!(windows) || std::env::var_os("EMBER_WSL").is_some()
}

/// What `wsl.exe` prints. It writes UTF-16 when it doesn't know `WSL_UTF8`.
fn decode(bytes: &[u8]) -> String {
    if bytes.iter().skip(1).step_by(2).take(8).any(|b| *b == 0) {
        let units: Vec<u16> = bytes
            .chunks(2)
            .filter_map(|b| Some(u16::from_le_bytes(b.try_into().ok()?)))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    String::from_utf8_lossy(bytes).into_owned()
}

/// Run `wsl.exe` with `input`. Returns its exit code and what it printed.
fn wsl(args: &[&str], input: &str, limit: u64) -> Result<(Option<i32>, String, String), String> {
    let mut cmd = Command::new(program());
    cmd.args(args)
        .env("WSL_UTF8", "1")
        // The folder it starts in has to exist on the other side too.
        .current_dir(store::ensure_dir()?)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("cannot run {}: {e}", program().to_string_lossy()))?;
    let out = remote::read_capped(child.stdout.take().expect("piped"));
    let err = remote::read_capped(child.stderr.take().expect("piped"));
    // Short enough for the pipe to hold. Closed right after, so it ends.
    let _ = child
        .stdin
        .take()
        .expect("piped")
        .write_all(input.as_bytes());
    let started = Instant::now();
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(s) => break s,
            None if started.elapsed() > Duration::from_secs(limit) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("WSL took too long to answer".into());
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    Ok((
        status.code(),
        decode(&out.join().unwrap_or_default()),
        decode(&err.join().unwrap_or_default()),
    ))
}

/// The names of the distros, or only of those running now. Asking doesn't
/// start any of them.
fn distros(running: bool) -> Result<Vec<String>, String> {
    let args: &[&str] = if running {
        &["--list", "--running", "--quiet"]
    } else {
        &["--list", "--quiet"]
    };
    let (code, out, _) = wsl(args, "", 20)?;
    // With none it prints a sentence and fails.
    if code != Some(0) {
        return Ok(Vec::new());
    }
    Ok(out
        .lines()
        .map(|l| l.trim().trim_start_matches('\u{feff}').to_string())
        .filter(|l| !l.is_empty())
        .filter(|l| !NOT_YOURS.iter().any(|n| l.to_lowercase().starts_with(n)))
        .collect())
}

/// Whether WSL has any distro, without running `wsl.exe`: on a computer that
/// never had WSL it offers to install it.
fn has_wsl() -> bool {
    if std::env::var_os("EMBER_WSL").is_some() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        Command::new("reg")
            .args([
                "query",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Lxss",
                "/s",
                "/v",
                "DistributionName",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .status()
            .is_ok_and(|s| s.success())
    }
    #[cfg(not(windows))]
    false
}

/// A name is passed to `wsl.exe` as one argument. It must not look like a flag.
fn check_name(what: &str, name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.len() > 255
        || name.starts_with('-')
        || name.chars().any(char::is_control)
    {
        return Err(format!("`{}` isn't the name of a {what}.", plain(name)));
    }
    Ok(())
}

/// `text` as one word for the shell in the distro.
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

const NO_DRIVE: i32 = 90;

/// Run `ember ARGS` in the distro. The script goes in on stdin, where no quotes
/// or backslashes of Windows can get in its way. `before` is more of it.
fn run_there(l: &Link, before: &str, args: &str, limit: u64) -> Result<String, String> {
    check_name("distro", &l.distro)?;
    let mut words = vec!["-d", &l.distro];
    if let Some(user) = &l.user {
        check_name("user", user)?;
        words.extend(["-u", user]);
    }
    words.extend(["--exec", "sh", "-s"]);
    let script = format!(
        "cd \"$HOME\" || exit 1\n\
         PATH=\"$HOME/.local/bin:$HOME/.cargo/bin:$PATH\"; export PATH\n\
         command -v ember >/dev/null 2>&1 || exit 127\n\
         {before}exec ember {args} </dev/null\n"
    );
    let (code, out, err) = wsl(&words, &script, limit)?;
    if code == Some(0) {
        return Ok(out);
    }
    Err(failure(l, code, &format!("{err}\n{out}")))
}

/// Say what went wrong in words, with the fix.
fn failure(l: &Link, code: Option<i32>, said: &str) -> String {
    let name = l.name();
    let lines = || said.lines().map(str::trim).filter(|l| !l.is_empty());
    let last = lines()
        .find(|l| l.starts_with("ember: "))
        // `wsl.exe` says what is wrong first, then where to report it.
        .or_else(|| lines().find(|l| !l.starts_with(['<', '{']) && !l.starts_with("wsl:")))
        .map_or("no reason given".into(), plain);
    match code {
        Some(127) => format!(
            "Ember isn't installed in {name}. Open it and run\n  curl -fsSL https://raw.githubusercontent.com/ims-asb/ember/main/scripts/install.sh | sh\nthen try again."
        ),
        // Strict arguments: an Ember from before this command answers 2.
        Some(2) => format!("Ember in {name} is too old for this. Run `ember update` in it."),
        Some(NO_DRIVE) => format!(
            "{name} can't see the Windows drive that Ember's folder is on. Mounting it (`[automount]` in /etc/wsl.conf) has to be on."
        ),
        _ => format!("{name}: {last}"),
    }
}

/// Run one of Ember's own commands in the distro and read its answer. A login
/// script may print something first.
fn ask(l: &Link, before: &str, args: &str, limit: u64) -> Result<Answer, String> {
    let out = run_there(l, before, args, limit)?;
    let answer: Answer = out
        .lines()
        .find(|l| l.starts_with("{\"ember_wsl\":"))
        .and_then(|l| serde_json::from_str(l).ok())
        .ok_or_else(|| format!("the answer from {} was not understood", l.name()))?;
    if answer.ember_wsl != 1 {
        return Err(format!(
            "Ember in {} is newer than here. Run `ember update` in Windows.",
            l.name()
        ));
    }
    match &answer.error {
        Some(e) => Err(format!("{}: {}", l.name(), plain(e))),
        None => Ok(answer),
    }
}

// ----------------------------------------------------------------- reading

/// What a distro wrote for us.
#[derive(Debug, Default, PartialEq, Eq)]
struct Spool {
    /// Each entry with the clock correction it was written under.
    entries: Vec<(i64, Entry)>,
    /// When you last did something in an excluded folder there, corrected.
    excluded: Option<i64>,
    left: bool,
}

fn parse(text: &str, id: &str) -> Result<Spool, String> {
    let bad = || "what the distro wrote was damaged. It will write it again.".to_string();
    // The last line may still be on its way.
    let whole = text.rfind('\n').map_or("", |i| &text[..i]);
    let mut out = Spool::default();
    let mut skew = 0;
    for (i, line) in whole.lines().enumerate() {
        match serde_json::from_str(line).map_err(|_| bad())? {
            Line::Header {
                ember_wsl,
                id: theirs,
            } if i == 0 => {
                if ember_wsl != 1 {
                    return Err(
                        "Ember there is newer than here. Run `ember update` in Windows.".into(),
                    );
                }
                if theirs != id {
                    return Err(bad());
                }
            }
            _ if i == 0 => return Err(bad()),
            Line::Header { .. } => return Err(bad()),
            Line::Clock { clock } => skew = clock,
            Line::Excluded { excluded } => out.excluded = Some(excluded.saturating_sub(skew)),
            Line::Left { left } => out.left = left,
            Line::Entry(e) => out.entries.push((skew, e)),
        }
    }
    Ok(out)
}

/// Whether two events are one thing that happened, reported by Ember on both
/// sides. The prompts' hashes are salted differently on each.
fn same_event(windows: &Event, wsl: &Event) -> bool {
    (windows.ts - wsl.ts).abs() <= SAME_EVENT
        && wsl.tool.strip_suffix(WSL_SUFFIX) == Some(windows.tool.as_str())
        && windows.project == wsl.project
        && match (&windows.kind, &wsl.kind) {
            (EventKind::Prompt(a), EventKind::Prompt(b)) => {
                (a.chars, a.words) == (b.chars, b.words)
            }
            (a, b) => a == b,
        }
}

/// Leave out what Windows logged as well. Each event there matches one here.
fn without_twins(events: Vec<Event>, log: &[Event]) -> Vec<Event> {
    let mut used = HashSet::new();
    events
        .into_iter()
        .filter(|e| {
            let twin = log
                .iter()
                .enumerate()
                .rev()
                .find(|(i, w)| !used.contains(i) && same_event(w, e));
            match twin {
                Some((i, _)) => !used.insert(i),
                None => true,
            }
        })
        .collect()
}

/// What one look brought.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Read {
    events: u64,
    /// Entries left for the next look, because the same thing may still come in
    /// on this side.
    waiting: bool,
}

/// Add what is new from one distro to this computer's log. Touches only the
/// folder on the Windows drive. Hold the lock. `all` waits for no twins.
fn read(dir: &Path, l: &mut Link, all: bool) -> Result<Read, String> {
    let before = l.clone();
    let result = read_inner(dir, l, all);
    l.last_error = result.as_ref().err().cloned();
    if result.as_ref().is_ok_and(|r| r.events > 0) {
        l.last_read = Some(store::now());
    }
    if *l != before {
        save_one(dir, l)?;
    }
    result
}

fn read_inner(dir: &Path, l: &mut Link, all: bool) -> Result<Read, String> {
    let folder = l.folder(dir);
    let spool = folder.join(SPOOL);
    let text = match std::fs::read(&spool) {
        Ok(t) => String::from_utf8_lossy(&t).into_owned(),
        // Nothing was logged since we asked for it again.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && folder.is_dir() => {
            return Ok(Read::default())
        }
        Err(e) => return Err(format!("cannot read {}: {e}", spool.display())),
    };
    // With the file gone, the distro writes everything after `ack` again.
    let again = |why: String| {
        let _ = write_json(&folder.join(ACK), &Ack { next: l.next });
        let _ = std::fs::remove_file(&spool);
        format!("{}: {why}", l.name())
    };
    let found = parse(&text, &l.id).map_err(again)?;
    let now = store::now();
    let mut waiting = false;
    let mut entries: Vec<(i64, Entry)> = found
        .entries
        .into_iter()
        .filter(|(_, e)| e.seq >= l.next)
        .take_while(|(skew, e)| {
            waiting |= !all && (0..SAME_EVENT).contains(&(now - (e.event.ts - skew)));
            !waiting
        })
        .collect();
    if entries.first().is_some_and(|(_, e)| e.seq > l.next) {
        return Err(again(
            "a part was missing. The distro will write it again.".into(),
        ));
    }
    let mut last = l.next.checked_sub(1).map(|seq| (seq, l.head.clone()));
    for (_, e) in &entries {
        if *e
            != Entry::after(
                last.as_ref().map(|(s, h)| (*s, h.as_str())),
                e.event.clone(),
            )
        {
            return Err(format!(
                "Ember's log in {0} was changed or replaced since it was last read, so nothing was read. To start again from now: `ember wsl remove {1}`, then `ember wsl add {1}`.",
                l.name(),
                l.distro
            ));
        }
        last = Some((e.seq, e.hash.clone()));
    }
    // Paused: leave it all for later, when the times Ember was paused are known.
    if control::load(dir)?.paused {
        return Ok(Read::default());
    }
    if let Some(at) = found.excluded.filter(|t| *t <= now + logread::FUTURE_SLACK) {
        activity::note_excluded_at(dir, at);
    }
    if !entries.is_empty() {
        let pauses = Pauses::load(dir)?;
        let events: Vec<Event> = entries
            .drain(..)
            .filter_map(|(skew, e)| remote::adopt(e.event, skew, now, &pauses, WSL_SUFFIX))
            .collect();
        let mut events = without_twins(events, &store::recent(LOG_TAIL_BYTES)?);
        if l.writing {
            // The last read may have been written without being remembered.
            let key = |e: &Event| serde_json::to_string(e).expect("json");
            let have: HashSet<String> = store::load()?
                .iter()
                .filter(|e| {
                    [WSL_SUFFIX, SSH_SUFFIX]
                        .iter()
                        .any(|s| e.event.tool.ends_with(s))
                })
                .map(|e| key(&e.event))
                .collect();
            events.retain(|e| !have.contains(&key(e)));
        }
        l.writing = true;
        save_one(dir, l)?;
        let n = events.len() as u64;
        store::append_imported(events)?;
        l.events += n;
        let (seq, head) = last.expect("not empty");
        l.next = seq + 1;
        l.head = head;
        l.writing = false;
        l.left = found.left && !waiting;
        save_one(dir, l)?;
        // Only so the distro can cut what was read. We go by our own number.
        let _ = write_json(&folder.join(ACK), &Ack { next: l.next });
        return Ok(Read { events: n, waiting });
    }
    l.left = found.left && !waiting;
    Ok(Read { events: 0, waiting })
}

fn unpaused(dir: &Path) -> bool {
    control::load(dir).is_ok_and(|c| !c.paused)
}

/// Read every linked distro before a report, a sync or a receipt. A problem is
/// kept for `ember status` and never stops the command.
pub fn read_quietly() {
    let Ok(dir) = store::data_dir() else { return };
    if !any(&dir) || !unpaused(&dir) {
        return;
    }
    ask_if_free(&dir);
    // Another Ember reading them right now is fine: skip.
    let _ = store::locked(LOCK, || {
        for mut l in load(&dir)? {
            if let Err(e) = read(&dir, &mut l, false) {
                eprintln!("ember: {e}");
            }
        }
        Ok(())
    });
}

/// Seconds between two questions, from what `.wslconfig` says about how long a
/// distro stays up on its own.
fn ask_every(wslconfig: &str) -> i64 {
    let idle = wslconfig
        .lines()
        .filter_map(|l| l.split('#').next()?.split_once('='))
        .filter(|(k, _)| k.trim().eq_ignore_ascii_case("instanceIdleTimeout"))
        .filter_map(|(_, v)| v.trim().trim_matches('"').parse::<i64>().ok())
        .next_back();
    match idle {
        // Milliseconds; below zero it never stops, so nothing can keep it up.
        Some(ms) if ms >= 0 => ASK_EVERY.max(ms / 1_000 + IDLE_MARGIN),
        _ => ASK_EVERY,
    }
}

/// Have Ember in each distro read the logs of AI tools without hooks, if that
/// can't be what keeps the distro running (see the top of this file).
fn ask_if_free(dir: &Path) {
    let config = std::env::var_os("USERPROFILE")
        .and_then(|h| std::fs::read_to_string(PathBuf::from(h).join(".wslconfig")).ok());
    let every = ask_every(&config.unwrap_or_default());
    let now = store::now();
    let since = |t: Option<i64>, secs: i64| t.is_none_or(|t| now - t >= secs || t > now);
    let due = |all: &[Link], l: &Link| {
        // Another user's link to the same distro counts as well.
        let asked = all
            .iter()
            .filter(|x| x.is_same_distro(l))
            .filter_map(|x| x.asked);
        !l.left && since(l.checked, ASK_EVERY) && since(asked.max(), every)
    };
    let Ok(all) = load(dir) else { return };
    let ids: Vec<String> = all
        .iter()
        .filter(|l| due(&all, l))
        .map(|l| l.id.clone())
        .collect();
    if ids.is_empty() {
        return;
    }
    // Written down before asking, so a second Ember doesn't ask too.
    let mark = |asked: &[String]| {
        store::locked(LOCK, || {
            let mut all = load(dir)?;
            for l in all.iter_mut().filter(|l| ids.contains(&l.id)) {
                l.checked = Some(now);
                if asked.contains(&l.id) {
                    l.asked = Some(store::now());
                }
            }
            save(dir, all)
        })
        .is_ok()
    };
    if !mark(&[]) {
        return;
    }
    let running = distros(true).unwrap_or_default();
    let up: Vec<&Link> = all
        .iter()
        .filter(|l| {
            ids.contains(&l.id) && running.iter().any(|r| r.eq_ignore_ascii_case(&l.distro))
        })
        .collect();
    let up_ids: Vec<String> = up.iter().map(|l| l.id.clone()).collect();
    if up.is_empty() || !mark(&up_ids) {
        return;
    }
    for l in up {
        // It may be stopping this very moment. The next look finds out.
        let _ = ask(l, "", &format!("wsl flush --id {}", l.id), 20);
    }
    // The distro counts its idle time from now.
    mark(&up_ids);
}

impl Link {
    fn is_same_distro(&self, other: &Link) -> bool {
        self.distro.eq_ignore_ascii_case(&other.distro)
    }
}

/// What the background watcher remembers about each distro's file.
#[derive(Default)]
pub(crate) struct Watch {
    seen: HashMap<String, Option<(u64, SystemTime)>>,
}

impl Watch {
    /// Look at each distro's file and read what is new. True if something was.
    pub(crate) fn tick(&mut self, dir: &Path) -> bool {
        ask_if_free(dir);
        let mut new = false;
        for l in load(dir).unwrap_or_default() {
            let at = std::fs::metadata(l.folder(dir).join(SPOOL))
                .ok()
                .and_then(|m| Some((m.len(), m.modified().ok()?)));
            if self.seen.get(&l.id) == Some(&at) {
                continue;
            }
            let result = store::locked(LOCK, || {
                // As it is now: a command may have read it meanwhile.
                match load(dir)?.into_iter().find(|x| x.id == l.id) {
                    Some(mut l) => read(dir, &mut l, false),
                    None => Ok(Read::default()),
                }
            });
            new |= result.as_ref().is_ok_and(|r| r.events > 0);
            if !result.is_ok_and(|r| r.waiting) {
                self.seen.insert(l.id, at);
            }
        }
        new
    }
}

// ---------------------------------------------------------------- commands

fn list() -> Result<(), String> {
    let dir = store::data_dir()?;
    for line in status_lines() {
        println!("{line}");
    }
    let new = unlinked(&dir);
    if new.is_empty() {
        if load(&dir)?.is_empty() {
            println!("No WSL distros found on this computer.");
        }
        return Ok(());
    }
    println!("Not counted: {}", new.join(", "));
    println!(
        "`ember wsl add {}` counts the AI tools you run in it.",
        new[0]
    );
    Ok(())
}

/// Distros on this computer whose time isn't counted here.
fn unlinked(dir: &Path) -> Vec<String> {
    if !supported() || !has_wsl() {
        return Vec::new();
    }
    let linked = load(dir).unwrap_or_default();
    distros(false)
        .unwrap_or_default()
        .into_iter()
        .filter(|d| !linked.iter().any(|l| l.distro.eq_ignore_ascii_case(d)))
        .collect()
}

fn add(distro: Option<&str>, user: Option<&str>, setup: bool) -> Result<(), String> {
    let dir = store::ensure_dir()?;
    if control::load(&dir)?.paused {
        return Err("Ember is paused here. Run `ember resume` first.".into());
    }
    if !has_wsl() {
        return Err("no WSL distros found on this computer.".into());
    }
    let all = distros(false)?;
    let distro = match (distro, all.as_slice()) {
        (Some(d), _) => all
            .iter()
            .find(|x| x.eq_ignore_ascii_case(d))
            .cloned()
            .ok_or_else(|| {
                format!(
                    "no distro is called `{}`. There is: {}",
                    plain(d),
                    all.join(", ")
                )
            })?,
        (None, [one]) => one.clone(),
        (None, []) => return Err("no WSL distros found on this computer.".into()),
        (None, many) => {
            return Err(format!(
                "which one? `ember wsl add NAME`: {}",
                many.join(", ")
            ))
        }
    };
    let mut link = Link {
        distro,
        user: user.map(String::from),
        id: new_id()?,
        ..Default::default()
    };
    if load(&dir)?
        .iter()
        .any(|l| l.is(&link.distro, user) && !l.left)
    {
        return Err(format!("{} is already added.", link.name()));
    }
    let folder = link.folder(&dir);
    store::create_private_dir(&folder)
        .map_err(|e| format!("cannot create {}: {e}", folder.display()))?;
    store::write_private(&folder.join(HELLO), &link.id)?;
    let joined = join(&link, &folder);
    let joined = joined.and_then(|a| {
        link.next = a.next;
        link.head = if a.next == 0 { GENESIS.into() } else { a.head };
        link.asked = Some(store::now());
        store::locked(LOCK, || {
            let mut all = load(&dir)?;
            for old in all.iter().filter(|l| l.is(&link.distro, user)) {
                // It let go before. What it left unread still counts.
                let _ = read(&dir, &mut old.clone(), true);
                let _ = std::fs::remove_dir_all(old.folder(&dir));
            }
            all.retain(|l| !l.is(&link.distro, user));
            all.push(link.clone());
            save(&dir, all)
        })
    });
    if let Err(e) = joined {
        let _ = std::fs::remove_dir_all(&folder);
        return Err(e);
    }
    println!(
        "Added {}. Time spent with AI tools in it counts from now on, together with Windows.",
        link.name()
    );
    if setup {
        for line in run_there(&link, "", "setup all --write", 120)?.lines() {
            println!("  {}: {}", link.distro, plain(line));
        }
    } else {
        println!(
            "If you haven't yet, connect the AI tools in it: run `ember setup all --write` there."
        );
    }
    if let Err(e) = keep_reading() {
        println!("Ember couldn't be set to start with Windows: {e}");
    } else {
        println!("Ember now starts with Windows to read it as you work. It never starts WSL or keeps it awake.");
    }
    Ok(())
}

/// The folder as the distro sees it is worked out there, by its own `wslpath`.
fn join(link: &Link, folder: &Path) -> Result<Answer, String> {
    let path = |p: &Path| quoted(&p.to_string_lossy());
    let before = format!(
        "to=$(wslpath -u {}) && home=$(wslpath -u {}) || exit {NO_DRIVE}\n",
        path(folder),
        path(&setup::home()?)
    );
    let args = format!("wsl join --to \"$to\" --home \"$home\" --id {}", link.id);
    ask(link, &before, &args, 180)
}

/// Nothing in Windows may be running that would start the watcher.
fn keep_reading() -> Result<(), String> {
    activity::start().map(crate::sync::reap);
    autostart::install(&setup::home()?, &store::self_path())
}

fn remove(distro: &str, user: Option<&str>) -> Result<(), String> {
    let dir = store::ensure_dir()?;
    if control::load(&dir)?.paused {
        return Err(
            "Ember is paused. Run `ember resume` first, so what is new can be read.".into(),
        );
    }
    let Some(link) = load(&dir)?.into_iter().find(|l| l.is(distro, user)) else {
        return Err(format!("{} is not on the list.", plain(distro)));
    };
    // What its tools did since we last looked, then the end of the link.
    let told = if link.left {
        Ok(Answer::default())
    } else {
        let _ = ask(&link, "", &format!("wsl flush --id {}", link.id), 60);
        ask(&link, "", &format!("wsl leave --id {}", link.id), 60)
    };
    let last = store::locked(LOCK, || {
        let mut all = load(&dir)?;
        let Some(i) = all.iter().position(|l| l.id == link.id) else {
            return Ok(Ok(Read::default()));
        };
        let last = read(&dir, &mut all[i].clone(), true);
        all.remove(i);
        save(&dir, all)?;
        let _ = std::fs::remove_dir_all(link.folder(&dir));
        Ok(last)
    })?;
    if !any(&dir) && !activity::needs_no_ai(&control::load(&dir)?) {
        let _ = autostart::remove(&setup::home()?);
    }
    println!("Removed {}. Time already counted stays.", link.name());
    if let Err(e) = last {
        println!("Its newest events could not be read: {e}");
    }
    if let Err(e) = told {
        println!("It could not be told ({e}). Run `ember remote release` in it if you want it to count on its own.");
    }
    Ok(())
}

/// `ember wsl read`: ask every distro that is running for what is new, now.
/// You asked, so this doesn't wait for a good moment, but it starts none.
fn read_now() -> Result<(), String> {
    let dir = store::ensure_dir()?;
    if control::load(&dir)?.paused {
        return Err("Ember is paused. Run `ember resume` first.".into());
    }
    let all = load(&dir)?;
    if all.is_empty() {
        println!("No WSL distros yet. Add one with `ember wsl add`.");
        return Ok(());
    }
    let running = distros(true)?;
    let mut failed = false;
    for l in &all {
        let look = |asked: bool| {
            store::locked(LOCK, || {
                let Some(mut l) = load(&dir)?.into_iter().find(|x| x.id == l.id) else {
                    return Ok((0, true));
                };
                if asked {
                    l.asked = Some(store::now());
                    save_one(&dir, &l)?;
                }
                read(&dir, &mut l, true).map(|r| (r.events, l.left))
            })
        };
        // It may have written that it let go: then it isn't asked.
        let (before, left) = look(false).unwrap_or((0, l.left));
        let up = running.iter().any(|r| r.eq_ignore_ascii_case(&l.distro)) && !left;
        if up {
            if let Err(e) = ask(l, "", &format!("wsl flush --id {}", l.id), 60) {
                eprintln!("ember: {e}");
                failed = true;
            }
        }
        match look(up) {
            Ok((events, _)) => println!("Read {} new events from {}.", before + events, l.name()),
            Err(e) => {
                eprintln!("ember: {e}");
                failed = true;
            }
        }
    }
    if failed {
        return Err("not every distro could be read".into());
    }
    Ok(())
}

/// One line per linked distro, for `ember wsl` and `ember status`.
pub fn status_lines() -> Vec<String> {
    let now = store::now();
    let dir = store::data_dir().unwrap_or_default();
    let all = load(&dir).unwrap_or_default();
    all.iter()
        .map(|l| {
            let read = match l.last_read {
                Some(t) => format!("last one {} ago", crate::cli::duration((now - t).max(0))),
                None => "none yet".into(),
            };
            let problem = match (&l.last_error, l.left) {
                (Some(e), _) => format!("\n    problem: {e}"),
                (None, true) => "\n    it no longer shares its time".into(),
                _ => String::new(),
            };
            format!("{}: {} events, {read}{problem}", l.name(), l.events)
        })
        .collect()
}

/// A linked distro has sent something, so its tools are set up.
pub fn counted(dir: &Path) -> bool {
    load(dir).is_ok_and(|links| links.iter().any(|l| l.events > 0))
}

/// For `ember doctor`: what is linked with what went wrong, and what isn't.
pub fn health(dir: &Path) -> (Vec<(String, Option<String>)>, Vec<String>) {
    let linked = load(dir)
        .unwrap_or_default()
        .into_iter()
        .map(|l| {
            let left = l.left.then(|| "it no longer shares its time".to_string());
            (l.distro.clone(), l.last_error.or(left))
        })
        .collect();
    (linked, unlinked(dir))
}

pub fn run(rest: &[&str]) -> Result<(), String> {
    if let ["join" | "flush" | "leave", ..] = rest {
        return wsl_link::run(rest);
    }
    let user = crate::cli::flag(rest, "--user")?;
    let words: Vec<&str> = rest
        .iter()
        .enumerate()
        .filter(|(i, a)| **a != "--user" && (*i == 0 || rest[i - 1] != "--user"))
        .map(|(_, a)| *a)
        .filter(|a| *a != "--setup")
        .collect();
    let setup = rest.contains(&"--setup");
    if !supported() {
        return Err(if wsl_link::inside() {
            "run this in Windows (PowerShell or Command Prompt), with Ember installed there too: `ember wsl add`.".into()
        } else {
            "this is for Ember on Windows, to count AI tools that run in WSL.".into()
        });
    }
    match words.as_slice() {
        [] | ["list"] => list(),
        ["add"] => add(None, user, setup),
        ["add", distro] => add(Some(distro), user, setup),
        ["remove", distro] => remove(distro, user),
        ["read"] => read_now(),
        _ => Err(USAGE.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ember_core::PromptStats;

    fn ev(ts: i64, tool: &str, kind: EventKind) -> Event {
        Event {
            ts,
            project: "game".into(),
            tool: tool.into(),
            kind,
            diff: None,
            session: None,
        }
    }

    #[test]
    fn folders_inside_a_distro_are_known_by_every_spelling() {
        for yes in [
            r"\\wsl$\Ubuntu\home\me\.codex",
            r"\\wsl.localhost\Ubuntu",
            r"\\WSL.LocalHost\Ubuntu\home",
            "//wsl$/Ubuntu/home",
            r"\\?\UNC\wsl.localhost\Ubuntu\home",
        ] {
            assert!(in_wsl(yes), "{yes}");
        }
        for no in [
            r"C:\Users\me\.codex",
            r"\\server\wsl$\x",
            r"\\wsl$x\y",
            "/home/me",
            "wsl$",
            "",
        ] {
            assert!(!in_wsl(no), "{no}");
        }
    }

    #[test]
    fn a_question_waits_longer_than_a_distro_stays_up() {
        assert_eq!(ask_every(""), 120);
        assert_eq!(ask_every("[wsl2]\nmemory=4GB\n"), 120);
        assert_eq!(ask_every("[general]\ninstanceIdleTimeout=15000 # ms"), 120);
        assert_eq!(
            ask_every("[general]\r\nInstanceIdleTimeout = 600000\r\n"),
            660
        );
        assert_eq!(ask_every("[general]\ninstanceIdleTimeout=-1"), 120);
        assert_eq!(ask_every("#instanceIdleTimeout=600000"), 120);
    }

    #[test]
    fn what_wsl_prints_is_read_in_both_encodings() {
        let wide: Vec<u8> = "Ubuntu\r\nDebian\r\n"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(decode(&wide), "Ubuntu\r\nDebian\r\n");
        assert_eq!(decode(b"Ubuntu\n"), "Ubuntu\n");
        assert_eq!(decode("Büro".as_bytes()), "Büro");
        assert_eq!(decode(b""), "");
    }

    #[test]
    fn names_that_look_like_flags_are_refused_and_paths_stay_one_word() {
        for bad in ["", "-u", "--exec", "a\nb"] {
            assert!(check_name("distro", bad).is_err(), "{bad:?}");
        }
        assert!(check_name("distro", "Ubuntu-24.04 LTS").is_ok());
        assert_eq!(quoted(r"C:\O'Neil $x"), r"'C:\O'\''Neil $x'");
    }

    #[test]
    fn failures_say_what_to_do() {
        let l = Link {
            distro: "Ubuntu".into(),
            ..Default::default()
        };
        assert!(failure(&l, Some(127), "").contains("isn't installed in Ubuntu"));
        assert!(failure(&l, Some(2), "").contains("ember update"));
        assert!(failure(&l, Some(NO_DRIVE), "").contains("automount"));
        let said = "<3>WSL (12) ERROR: CreateProcess\r\nThere is no distribution with the supplied name.\r\nError code: X\r\n";
        assert_eq!(
            failure(&l, Some(-1), said),
            "Ubuntu: There is no distribution with the supplied name."
        );
        assert_eq!(
            failure(&l, Some(1), "noise\nember: no"),
            "Ubuntu: ember: no"
        );
    }

    #[test]
    fn a_line_still_being_written_is_left_for_later() {
        let id = "ab".repeat(16);
        let head = format!("{{\"ember_wsl\":1,\"id\":\"{id}\"}}\n");
        let a = Entry::after(None, ev(100, "codex", EventKind::AgentStop));
        let b = Entry::next(Some(&a), ev(170, "codex", EventKind::AgentStop));
        let json = |e: &Entry| serde_json::to_string(e).unwrap();
        let text = format!(
            "{head}{}\n{{\"clock\":60}}\n{}\n{{\"excluded\":200}}\n{{\"le",
            json(&a),
            json(&b)
        );
        let got = parse(&text, &id).unwrap();
        assert_eq!(got.entries, vec![(0, a.clone()), (60, b)]);
        assert_eq!((got.excluded, got.left), (Some(140), false));
        assert!(
            parse(&format!("{head}{{\"left\":true}}\n"), &id)
                .unwrap()
                .left
        );
        assert_eq!(parse("{\"ember", &id).unwrap(), Spool::default());
        assert!(parse(&format!("{head}garbage\n"), &id).is_err());
        assert!(parse(&format!("{head}{}\n", json(&a)), &"cd".repeat(16)).is_err());
        assert!(parse(&format!("{}\n", json(&a)), &id).is_err(), "no header");
        let newer = head.replace(":1,", ":2,");
        assert!(parse(&newer, &id).unwrap_err().contains("ember update"));
    }

    #[test]
    fn an_event_reported_on_both_sides_counts_once() {
        let mut here = PromptStats::from_text("fix the jump height please");
        let there = here;
        here.sim = Some(5);
        let log = [
            ev(1_000, "claude-code", EventKind::Prompt(here)),
            ev(1_010, "claude-code", EventKind::AgentTool),
        ];
        let from = |ts, kind| ev(ts, "claude-code@wsl", kind);
        let kept = |events: Vec<Event>| -> Vec<i64> {
            without_twins(events, &log).iter().map(|e| e.ts).collect()
        };
        assert!(kept(vec![
            from(1_002, EventKind::Prompt(there)),
            from(1_010, EventKind::AgentTool)
        ])
        .is_empty());
        // Two there and one here is one more.
        assert_eq!(
            kept(vec![
                from(1_009, EventKind::AgentTool),
                from(1_010, EventKind::AgentTool)
            ]),
            [1_010]
        );
        assert_eq!(kept(vec![from(1_020, EventKind::Prompt(there))]), [1_020]);
        let other = PromptStats::from_text("now the sound");
        assert_eq!(kept(vec![from(1_000, EventKind::Prompt(other))]), [1_000]);
        let mut elsewhere = from(1_000, EventKind::Prompt(there));
        elsewhere.project = "site".into();
        assert_eq!(kept(vec![elsewhere]), [1_000]);
    }
}
