// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! The local log on disk: `~/.ember/ledger.jsonl` (or `$EMBER_DIR/ledger.jsonl`).
//!
//! Hooks from several tools can fire at the same moment, so appends take a
//! simple lock file first.

use std::fs::{self, OpenOptions};
use std::io::{BufRead, Read, Seek, SeekFrom, Write};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ember_core::{Entry, Event, Filed};

pub fn now() -> i64 {
    let now = SystemTime::now();
    FIRST_NOW.get_or_init(|| (now, Instant::now()));
    now.duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// The first time this command told, for [`clock_jump`].
static FIRST_NOW: OnceLock<(SystemTime, Instant)> = OnceLock::new();

/// How far the clock was moved (seconds) since a short command first looked at
/// it. A command that runs longer than a hook does can't tell a clock that was
/// set right from a computer that slept, so it gets 0.
pub(crate) fn clock_jump() -> i64 {
    let Some((then, at)) = FIRST_NOW.get() else {
        return 0;
    };
    let ran = at.elapsed();
    if ran > Duration::from_secs(10) {
        return 0;
    }
    let now = SystemTime::now();
    match now.duration_since(*then + ran) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    }
}

/// The path to write into hooks and to run ourselves again.
pub fn self_path() -> String {
    std::env::current_exe()
        .map(|exe| {
            let var = |k| std::env::var_os(k).map(PathBuf::from);
            stable_path(replaced(exe), var("APPIMAGE"), var("APPDIR"))
                .to_string_lossy()
                .into_owned()
        })
        .unwrap_or_else(|_| "ember".into())
}

/// Run a program that is not part of Ember. The desktop app's AppImage comes with
/// its own copies of system libraries and points these variables at them; a
/// browser or screenshot tool started with them may load the wrong copy and stop.
pub fn outside(program: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    let mut command = std::process::Command::new(program);
    for (name, value) in appimage_vars() {
        match value {
            Some(value) => command.env(name, value),
            None => command.env_remove(name),
        };
    }
    command
}

/// The same for all this process starts. Only for a command: the app's window
/// needs these variables itself. Call it before any thread starts.
pub fn leave_appimage() {
    for (name, value) in appimage_vars() {
        match value {
            Some(value) => std::env::set_var(name, value),
            None => std::env::remove_var(name),
        }
    }
}

/// What to change in the environment: nothing outside the app's AppImage.
fn appimage_vars() -> Vec<(String, Option<String>)> {
    if !cfg!(target_os = "linux") {
        return Vec::new();
    }
    match (std::env::current_exe(), std::env::var_os("APPDIR")) {
        // Another AppImage (an editor, say) passes its APPDIR on to its terminal.
        (Ok(exe), Some(dir)) if exe.starts_with(&dir) => {
            let text = std::env::vars_os()
                .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)));
            without_appdir(text, &PathBuf::from(dir))
        }
        _ => Vec::new(),
    }
}

/// Take the places inside `dir` out of the variables. `APPDIR` itself stays:
/// [`self_path`] needs it.
fn without_appdir(
    vars: impl Iterator<Item = (String, String)>,
    dir: &std::path::Path,
) -> Vec<(String, Option<String>)> {
    vars.filter_map(|(name, value)| {
        // Its start script sets one theme for the window, whatever yours is.
        if name == "GTK_THEME" {
            return Some((name, None));
        }
        let inside = |p: &&str| std::path::Path::new(p).starts_with(dir);
        if name == "APPDIR" || !value.split(':').any(|p| inside(&p)) {
            return None;
        }
        let left: Vec<&str> = value
            .split(':')
            .filter(|p| !p.is_empty() && !inside(p))
            .collect();
        Some((name, (!left.is_empty()).then(|| left.join(":"))))
    })
    .collect()
}

/// After an update renames a new binary over a running one, Linux names the
/// running one `<path> (deleted)`. The path to use is the new binary's.
fn replaced(exe: PathBuf) -> PathBuf {
    match exe.to_str().and_then(|p| p.strip_suffix(" (deleted)")) {
        Some(path) if std::path::Path::new(path).is_file() => path.into(),
        _ => exe,
    }
}

/// Inside an AppImage the running binary sits in a temporary mount that is gone
/// once it exits, so use the AppImage file itself. Only when `exe` really is in
/// that mount: another AppImage (an editor, say) passes these variables on to
/// the programs started from its terminal.
fn stable_path(exe: PathBuf, appimage: Option<PathBuf>, appdir: Option<PathBuf>) -> PathBuf {
    match (appimage, appdir) {
        (Some(image), Some(dir)) if !dir.as_os_str().is_empty() && exe.starts_with(&dir) => image,
        _ => exe,
    }
}

pub fn data_dir() -> Result<PathBuf, String> {
    if let Some(dir) = std::env::var_os("EMBER_DIR") {
        return Ok(PathBuf::from(dir));
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .ok_or("could not find your home folder; set EMBER_DIR")?;
    Ok(PathBuf::from(home).join(".ember"))
}

/// Create the data folder if needed. On Unix only you can open it (mode 0700).
pub fn ensure_dir() -> Result<PathBuf, String> {
    let dir = data_dir()?;
    create_private_dir(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    Ok(dir)
}

/// Create a folder that, on Unix, only you can open (mode 0700).
pub fn create_private_dir(dir: &std::path::Path) -> std::io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o700);
    builder.create(dir)
}

/// Write a private file: on Unix only you can read it (mode 0600), even if it
/// already existed with looser rights.
///
/// The old text stays until all of the new one is on disk, so a full disk or a
/// crash never leaves half a file, and another Ember never reads one.
pub fn write_private(path: &std::path::Path, text: &str) -> Result<(), String> {
    Staged::new(path, text)?.commit()
}

/// New text for a file, on disk already but not in its place yet.
struct Staged<'a> {
    path: &'a std::path::Path,
    text: &'a str,
    /// Where the text waits. `None` when it has to be written straight over.
    temp: Option<PathBuf>,
}

impl<'a> Staged<'a> {
    fn new(path: &'a std::path::Path, text: &'a str) -> Result<Staged<'a>, String> {
        let straight = Staged {
            path,
            text,
            temp: None,
        };
        // Through a link, and into whatever isn't a plain file, the write goes
        // straight to the target: a rename would replace the link itself.
        let plain = fs::symlink_metadata(path).map_or(true, |m| m.is_file());
        let (Some(name), true) = (path.file_name(), plain) else {
            return Ok(straight);
        };
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut temp = std::ffi::OsString::from(".");
        temp.push(name);
        temp.push(format!(".{}-{n}.tmp", std::process::id()));
        let temp = path.with_file_name(temp);
        if let Err(e) = write_over(&temp, text) {
            if !temp.exists() {
                // No new file may be made in this folder, but the old one may
                // still take the text.
                return Ok(straight);
            }
            let _ = fs::remove_file(&temp);
            return Err(format!("cannot write {}: {e}", path.display()));
        }
        Ok(Staged {
            temp: Some(temp),
            ..straight
        })
    }

    fn commit(mut self) -> Result<(), String> {
        if let Some(temp) = &self.temp {
            if fs::rename(temp, self.path).is_ok() {
                self.temp = None;
                return Ok(());
            }
            // On Windows another program may hold the file open.
        }
        write_over(self.path, self.text)
            .map_err(|e| format!("cannot write {}: {e}", self.path.display()))
    }
}

impl Drop for Staged<'_> {
    fn drop(&mut self) {
        if let Some(temp) = &self.temp {
            let _ = fs::remove_file(temp);
        }
    }
}

fn write_over(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(text.as_bytes())
}

/// The secret that salts prompt SimHashes: 16 random bytes in `simhash_salt`,
/// made on first use. It stays on this computer (it is not in the config that
/// `ember login` saves, and nothing sends it), so a SimHash can only be
/// compared with others from the same ledger. `None` if it can't be read or
/// made; the prompt is then logged without a SimHash.
pub fn load_or_create_salt(dir: &std::path::Path) -> Option<Vec<u8>> {
    let path = dir.join("simhash_salt");
    if let Ok(text) = fs::read_to_string(&path) {
        let bytes: Vec<u8> = (0..text.trim().len() / 2)
            .filter_map(|i| u8::from_str_radix(text.trim().get(2 * i..2 * i + 2)?, 16).ok())
            .collect();
        if bytes.len() >= 16 {
            return Some(bytes);
        }
    }
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).ok()?;
    create_private_dir(dir).ok()?;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    write_private(&path, &hex).ok()?;
    Some(bytes.to_vec())
}

/// Prompt stats for `text`, with a salted SimHash when the salt is available.
/// The text is not kept.
pub fn prompt_stats(text: &str) -> ember_core::PromptStats {
    #[cfg(test)]
    let salt = Some(b"test-salt".to_vec());
    #[cfg(not(test))]
    let salt = {
        static SALT: std::sync::OnceLock<Option<Vec<u8>>> = std::sync::OnceLock::new();
        SALT.get_or_init(|| data_dir().ok().and_then(|d| load_or_create_salt(&d)))
            .clone()
    };
    match salt {
        Some(salt) => ember_core::PromptStats::from_text_salted(text, &salt),
        None => ember_core::PromptStats::from_text(text),
    }
}

/// [`prompt_stats`] for a prompt a hook is reporting right now: also records
/// whether this run is non-interactive (see `headless`). Log readers that
/// replay old sessions use `prompt_stats`, since the process above them says
/// nothing about how that session ran.
pub fn live_prompt_stats(text: &str) -> ember_core::PromptStats {
    let mut stats = prompt_stats(text);
    stats.headless = crate::headless::detect();
    stats
}

fn ledger_path() -> Result<PathBuf, String> {
    Ok(data_dir()?.join("ledger.jsonl"))
}

/// Append one event to the chain.
pub fn append(event: Event) -> Result<(), String> {
    append_all(vec![event])
}

/// Append several events under one lock, in the order given.
///
/// The cost does not depend on how long the log is: the last entry's seq and
/// hash come from the small `head.json` next to the log (checked against the
/// end of the log), or from reading only the end of the log if that is missing
/// or out of date.
pub fn append_all(events: Vec<Event>) -> Result<(), String> {
    append_checked(events, true)
}

/// Append events read from another tool's logs. Like `append_all`, but an
/// excluded folder is matched on each event's own project, never on the
/// folder `ember` was started in: an import can run from anywhere.
pub fn append_imported(events: Vec<Event>) -> Result<(), String> {
    append_checked(events, false)
}

/// Add what an import found, and remember in `<data dir>/<name>` how far it got.
/// The place is on disk before the events go into the log and put in effect
/// after: with no room for it nothing is added, so a full disk can't make the
/// next import add the same events again.
pub fn append_and_remember(events: Vec<Event>, name: &str, place: &str) -> Result<(), String> {
    let path = data_dir()?.join(name);
    let place = Staged::new(&path, place)?;
    append_imported(events)?;
    place.commit()
}

fn append_checked(events: Vec<Event>, here: bool) -> Result<(), String> {
    if events.is_empty() {
        return Ok(());
    }
    let dir = ensure_dir()?;
    // `ember pause` and `ember exclude` are honoured here, for every source.
    let events = crate::control::filter(&dir, events, here)?;
    if !events.is_empty() {
        let _lock = Lock::take(dir.join("ledger.lock"))?;
        write_locked(&dir, events)?;
    }
    crate::wsl_link::mirror_quietly(&dir);
    Ok(())
}

/// Append what `make` builds from the whole log, with nothing able to be
/// logged in between. For entries about the log itself (moves), so `ember
/// pause` and `ember exclude` don't apply.
pub fn append_from(
    make: impl FnOnce(&[Entry]) -> Result<Vec<Event>, String>,
) -> Result<(), String> {
    let dir = ensure_dir()?;
    let _lock = Lock::take(dir.join("ledger.lock"))?;
    let events = make(&load()?)?;
    write_locked(&dir, events)
}

/// Add `events` to the end of the log. The caller holds the log's lock.
fn write_locked(dir: &std::path::Path, events: Vec<Event>) -> Result<(), String> {
    let path = ledger_path()?;
    let mut file = OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(&path)
        .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let head = read_head(dir);
    let (len, unended) = drop_cut_line(&path, &mut file, head.as_ref())?;
    let mut last = last_link(&mut file, len, head.as_ref())?;
    let mut text = String::new();
    if unended {
        text.push('\n');
    }
    for event in events {
        let entry = Entry::after(last.as_ref().map(|(s, h)| (*s, h.as_str())), event);
        text.push_str(&serde_json::to_string(&entry).map_err(|e| e.to_string())?);
        text.push('\n');
        last = Some((entry.seq, entry.hash));
    }
    if let Err(e) = file.write_all(text.as_bytes()) {
        // The disk is full: take back what did fit, or the log ends in half a line.
        let _ = shorten(&path, len);
        return Err(format!("cannot write {}: {e}", path.display()));
    }
    // The log is written first. If we crash before this, `head.json` is just
    // out of date (its length no longer matches) and the next append rebuilds it.
    if let Some((seq, hash)) = last {
        write_head(
            dir,
            &Head {
                seq,
                hash,
                len: len + text.len() as u64,
            },
        );
    }
    Ok(())
}

/// Cut the log at `path` back to `len` bytes. Opened anew, because Windows
/// won't shorten a file that is open for adding only.
pub(crate) fn shorten(path: &std::path::Path, len: u64) -> std::io::Result<()> {
    OpenOptions::new().write(true).open(path)?.set_len(len)
}

/// The end of the log that is read to find the last entry.
const TAIL_BYTES: u64 = 64 * 1024;

fn read_tail(file: &mut fs::File, len: u64) -> Result<Vec<u8>, String> {
    let mut tail = Vec::new();
    file.seek(SeekFrom::Start(len.saturating_sub(TAIL_BYTES)))
        .and_then(|_| file.read_to_end(&mut tail))
        .map_err(|e| e.to_string())?;
    Ok(tail)
}

/// Drop a last line that was never finished: the disk filled up, or the
/// computer went off, while it was written. It was never an entry, and every
/// later one would be refused because of it. Whole lines are never touched,
/// whatever they hold. Returns the log's length, and whether its last entry is
/// there but its line break isn't.
fn drop_cut_line(
    path: &std::path::Path,
    file: &mut fs::File,
    head: Option<&Head>,
) -> Result<(u64, bool), String> {
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    if len == 0 || head.is_some_and(|h| head_matches(file, len, h)) {
        return Ok((len, false));
    }
    let tail = read_tail(file, len)?;
    let start = tail.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    let cut = &tail[start..];
    if cut.is_empty() || (start == 0 && len > TAIL_BYTES) {
        return Ok((len, false));
    }
    if serde_json::from_slice::<Entry>(cut).is_ok() {
        return Ok((len, true));
    }
    let whole = len - cut.len() as u64;
    shorten(path, whole).map_err(|e| format!("cannot repair {}: {e}", path.display()))?;
    Ok((whole, false))
}

/// `head.json`: where the log ended after the last append. A hint only; the
/// log is the truth.
#[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct Head {
    pub seq: u64,
    pub hash: String,
    /// The log's size in bytes right after that entry.
    pub len: u64,
}

fn head_path(dir: &std::path::Path) -> PathBuf {
    dir.join("head.json")
}

pub fn read_head(dir: &std::path::Path) -> Option<Head> {
    serde_json::from_str(&fs::read_to_string(head_path(dir)).ok()?).ok()
}

/// Replace `head.json` atomically (write a temp file, rename it). Failure is
/// ignored: the hint is optional.
fn write_head(dir: &std::path::Path, head: &Head) {
    let tmp = dir.join("head.json.tmp");
    let text = serde_json::to_string(head).expect("json");
    if write_private(&tmp, &text).is_ok() && fs::rename(&tmp, head_path(dir)).is_err() {
        let _ = fs::remove_file(&tmp);
    }
}

/// How much of the log's end is checked against `head.json`.
const HEAD_CHECK_BYTES: u64 = 1024;

/// Whether the end of the log holds the entry `head` describes: the sizes
/// match and the last bytes mention its hash. Reads at most 1 KB.
fn head_matches(file: &mut fs::File, len: u64, head: &Head) -> bool {
    if head.len != len || len == 0 {
        return false;
    }
    let start = len.saturating_sub(HEAD_CHECK_BYTES);
    let mut tail = Vec::new();
    file.seek(SeekFrom::Start(start))
        .and_then(|_| file.read_to_end(&mut tail))
        .is_ok()
        && String::from_utf8_lossy(&tail).contains(&format!("\"hash\":\"{}\"", head.hash))
}

/// `(seq, hash)` of the last entry, or None for an empty log.
fn last_link(
    file: &mut fs::File,
    len: u64,
    head: Option<&Head>,
) -> Result<Option<(u64, String)>, String> {
    if len == 0 {
        return Ok(None);
    }
    if let Some(h) = head.filter(|h| head_matches(file, len, h)) {
        return Ok(Some((h.seq, h.hash.clone())));
    }
    Ok(last_entry(file)?.map(|e| (e.seq, e.hash)))
}

/// Start a process that outlives this one. Problems are ignored. A caller that stays
/// open itself (the app) has to `sync::reap` it.
///
/// On Windows a new process also gets this one's own output pipes, whatever its
/// own output is set to. An AI tool that reads a hook's output to the end would
/// then wait for the background process too, so they are kept from it first.
pub(crate) fn start_detached(cmd: &mut std::process::Command) -> Option<std::process::Child> {
    #[cfg(windows)]
    {
        use std::ffi::c_void;
        #[link(name = "kernel32")]
        extern "system" {
            fn GetStdHandle(which: u32) -> *mut c_void;
            fn SetHandleInformation(handle: *mut c_void, mask: u32, flags: u32) -> i32;
        }
        const INHERIT: u32 = 1;
        // STD_INPUT_HANDLE, STD_OUTPUT_HANDLE and STD_ERROR_HANDLE.
        for which in [-10i32, -11, -12] {
            // SAFETY: only changes a flag of this process's own handles. One that
            // is missing makes the call fail, which is fine.
            unsafe { SetHandleInformation(GetStdHandle(which as u32), INHERIT, 0) };
        }
    }
    cmd.spawn().ok()
}

/// Hold a named lock in the data folder while `f` runs.
pub fn locked<T>(name: &str, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    locked_in(&ensure_dir()?, name, f)
}

/// [`locked`] for the data folder `dir`, which has to exist.
pub(crate) fn locked_in<T>(
    dir: &std::path::Path,
    name: &str,
    f: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let _lock = Lock::take(dir.join(format!("{name}.lock")))?;
    f()
}

/// Load and verify the whole log.
pub fn load() -> Result<Vec<Entry>, String> {
    load_path(&ledger_path()?)
}

/// Load and verify the whole log, with every event under the project its time
/// belongs to now (see `ember move`). Use this for anything that adds up time.
pub fn load_filed() -> Result<Vec<Filed>, String> {
    Ok(ember_core::moves::into_filed(load()?))
}

/// Load and verify the log at `path`, reading it line by line so the file's
/// text is never held in memory all at once. A missing file is an empty log.
pub fn load_path(path: &std::path::Path) -> Result<Vec<Entry>, String> {
    let file = match fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let mut file = std::io::BufReader::new(file);
    let mut verifier = ember_core::Verifier::new();
    let mut line = Vec::new();
    loop {
        line.clear();
        let n = file
            .read_until(b'\n', &mut line)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        let whole = line.ends_with(b"\n");
        // A last line cut off half way was never written: the next append
        // drops it (see `drop_cut_line`).
        if !whole && serde_json::from_slice::<Entry>(&line).is_err() {
            break;
        }
        let text = std::str::from_utf8(&line)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        verifier
            .push(text.trim_end_matches(['\n', '\r']))
            .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(verifier.finish())
}

/// The events in the last `bytes` of the log, oldest first, without checking
/// the chain. For a quick look at what just happened, never for counting time.
pub fn recent(bytes: u64) -> Result<Vec<Event>, String> {
    let path = ledger_path()?;
    let mut file = match fs::File::open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(bytes)))
        .map_err(|e| e.to_string())?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail).map_err(|e| e.to_string())?;
    // The first line is usually cut in half and doesn't parse.
    Ok(String::from_utf8_lossy(&tail)
        .lines()
        .filter_map(|l| serde_json::from_str::<Entry>(l).ok())
        .map(|e| e.event)
        .collect())
}

/// When the newest entry in the log happened.
pub fn last_ts() -> Option<i64> {
    let mut file = fs::File::open(ledger_path().ok()?).ok()?;
    Some(last_entry(&mut file).ok()??.event.ts)
}

/// Read only the end of the file to find the last entry, so appends stay fast
/// as the log grows.
fn last_entry(file: &mut fs::File) -> Result<Option<Entry>, String> {
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    if len == 0 {
        return Ok(None);
    }
    // Lossy, because the tail can start in the middle of a character.
    let tail = read_tail(file, len)?;
    let tail = String::from_utf8_lossy(&tail);
    let line = tail
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .ok_or("log ends in an unreadable line")?;
    serde_json::from_str(line)
        .map(Some)
        .map_err(|_| "last log line is damaged".to_string())
}

struct Lock(PathBuf);

/// A lock whose owner can't be asked about is only treated as left over by a
/// crash after this long.
const STALE_AFTER: Duration = Duration::from_secs(30);

/// What a lock file says about who took it: `<pid> <unix time>`.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
struct Holder {
    pid: u32,
    since: i64,
}

impl Holder {
    fn parse(text: &str) -> Option<Holder> {
        let mut parts = text.split_whitespace();
        let pid = parts.next()?.parse().ok()?;
        let since = parts.next()?.parse().ok()?;
        Some(Holder { pid, since })
    }
}

/// Whether a process with this id is running. None means we can't tell.
#[cfg(unix)]
fn process_alive(pid: u32) -> Option<bool> {
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    // 0 and negative ids mean "a group of processes" to kill(); never ask that.
    let Ok(pid) = i32::try_from(pid) else {
        return Some(false);
    };
    if pid == 0 {
        return Some(false);
    }
    // Signal 0 sends nothing; it only checks that the process exists.
    // SAFETY: plain libc call with plain integers.
    if unsafe { kill(pid, 0) } == 0 {
        return Some(true);
    }
    match std::io::Error::last_os_error().raw_os_error() {
        Some(1) => Some(true),  // EPERM: it exists, it's just not ours
        Some(3) => Some(false), // ESRCH: no such process
        _ => None,
    }
}

#[cfg(windows)]
fn process_alive(pid: u32) -> Option<bool> {
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut core::ffi::c_void;
        fn GetExitCodeProcess(handle: *mut core::ffi::c_void, code: *mut u32) -> i32;
        fn CloseHandle(handle: *mut core::ffi::c_void) -> i32;
    }
    const QUERY_LIMITED: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;
    // SAFETY: plain Win32 calls; the handle is closed before returning.
    unsafe {
        let handle = OpenProcess(QUERY_LIMITED, 0, pid);
        if handle.is_null() {
            // Access denied means it exists; anything else means it is gone.
            return match std::io::Error::last_os_error().raw_os_error() {
                Some(5) => Some(true),
                _ => Some(false),
            };
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut code);
        CloseHandle(handle);
        if ok == 0 {
            None
        } else {
            Some(code == STILL_ACTIVE)
        }
    }
}

#[cfg(not(any(unix, windows)))]
fn process_alive(_pid: u32) -> Option<bool> {
    None
}

/// On Linux a process id can be handed to a new process after the old one dies.
/// If the process now at `pid` started after the lock was written, it isn't the holder.
#[cfg(target_os = "linux")]
fn started_after(pid: u32, since: i64) -> bool {
    fs::metadata(format!("/proc/{pid}"))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .is_some_and(|t| t.as_secs() as i64 > since + 2)
}

#[cfg(not(target_os = "linux"))]
fn started_after(_pid: u32, _since: i64) -> bool {
    false
}

/// Whether the holder named in a lock is still running (None: can't tell).
fn holder_alive(holder: Holder) -> Option<bool> {
    still_runs(holder.pid, holder.since)
}

/// Whether the process that had id `pid` at `since` still runs (None: can't tell).
pub(crate) fn still_runs(pid: u32, since: i64) -> Option<bool> {
    match process_alive(pid) {
        Some(true) if started_after(pid, since) => Some(false),
        other => other,
    }
}

/// A lock is stale when its owner is gone (taken over at once), or when it is
/// old and its owner can't be checked.
fn is_stale(age: Duration, owner_alive: Option<bool>) -> bool {
    match owner_alive {
        Some(false) => true,
        Some(true) => false,
        None => age > STALE_AFTER,
    }
}

/// Read a lock file and decide. Returns the text it saw, so a takeover can check
/// nothing changed before deleting it.
fn lock_verdict(path: &std::path::Path) -> Option<(bool, String)> {
    let text = fs::read_to_string(path).ok()?;
    let age = fs::metadata(path)
        .and_then(|m| m.modified())
        .map(|t| t.elapsed().unwrap_or_default())
        .unwrap_or_default();
    let owner = Holder::parse(&text).and_then(holder_alive);
    Some((is_stale(age, owner), text))
}

/// Whether a lock file on disk was left behind by a crash.
pub fn lock_is_stale(path: &std::path::Path) -> bool {
    lock_verdict(path).is_some_and(|(stale, _)| stale)
}

/// Whether a lock file names a process that no longer runs.
pub(crate) fn holder_gone(path: &std::path::Path) -> bool {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| Holder::parse(&text))
        .and_then(holder_alive)
        == Some(false)
}

impl Lock {
    fn take(path: PathBuf) -> Result<Lock, String> {
        let mut denied = None;
        for _ in 0..200 {
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut file) => {
                    let _ = write!(file, "{} {}", std::process::id(), now());
                    return Ok(Lock(path));
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    match lock_verdict(&path) {
                        // Look again just before deleting, so we don't remove a
                        // lock someone else took over a moment ago.
                        Some((true, seen))
                            if fs::read_to_string(&path).ok().as_deref() == Some(seen.as_str()) =>
                        {
                            let _ = fs::remove_file(&path);
                            // Windows can keep a deleted file "pending" for a
                            // moment, so don't re-create it at once.
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        _ => std::thread::sleep(Duration::from_millis(10)),
                    }
                }
                // Windows answers "access denied" while a just-deleted file is
                // still held open by another program: try again shortly. By the time
                // we look, that file can be gone, so its absence proves nothing.
                Err(e)
                    if e.kind() == std::io::ErrorKind::PermissionDenied
                        && (cfg!(windows) || path.exists()) =>
                {
                    denied = Some(e);
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(e) => return Err(format!("cannot lock {}: {e}", path.display())),
            }
        }
        Err(match denied {
            // Never got as far as seeing a lock: the folder can't be written to.
            Some(e) if !path.exists() => format!("cannot lock {}: {e}", path.display()),
            _ => "timed out waiting for the log lock".into(),
        })
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// A salted hash of a prompt, to know it again without keeping it.
pub(crate) fn text_hash(dir: &std::path::Path, text: &str) -> Option<String> {
    let salt: String = load_or_create_salt(dir)?
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Some(crate::handedits::short_hash(&[&salt, text.trim()]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_outside_the_appimage_get_your_own_environment() {
        let dir = "/tmp/.mount_EmberX";
        let vars = [
            ("LD_LIBRARY_PATH", format!("{dir}/usr/lib/:{dir}/lib64/:")),
            ("PATH", format!("{dir}/usr/bin/:/home/a/bin:/usr/bin")),
            ("GIO_MODULE_DIR", format!("{dir}//usr/lib/gio/modules")),
            ("GTK_THEME", "Adwaita:light".into()),
            ("APPDIR", dir.into()),
            ("APPIMAGE", "/home/a/Ember.AppImage".into()),
            ("LANG", "en_US.UTF-8".into()),
            // Yours, and not in the AppImage.
            ("PYTHONPATH", "/tmp/.mount_EmberXY::/home/a/py".into()),
        ];
        let vars = vars.map(|(k, v)| (k.to_string(), v)).into_iter();
        let mut got = without_appdir(vars, std::path::Path::new(dir));
        got.sort();
        let want = [
            ("GIO_MODULE_DIR", None),
            ("GTK_THEME", None),
            ("LD_LIBRARY_PATH", None),
            ("PATH", Some("/home/a/bin:/usr/bin")),
        ]
        .map(|(k, v)| (k.to_string(), v.map(String::from)));
        assert_eq!(got, want);
    }

    #[test]
    fn hooks_point_at_the_appimage_not_its_temporary_mount() {
        let image = || Some(PathBuf::from("/home/a/Ember.AppImage"));
        let mount = || Some(PathBuf::from("/tmp/.mount_EmberX"));
        let inside = PathBuf::from("/tmp/.mount_EmberX/usr/bin/ember-app");
        assert_eq!(
            stable_path(inside.clone(), image(), mount()),
            image().unwrap()
        );
        // Someone else's AppImage variables leave our own path alone.
        let cli = PathBuf::from("/home/a/.local/bin/ember");
        assert_eq!(stable_path(cli.clone(), image(), mount()), cli);
        assert_eq!(stable_path(inside.clone(), image(), None), inside);
        assert_eq!(
            stable_path(inside.clone(), image(), Some(PathBuf::new())),
            inside
        );
    }

    fn event(i: i64) -> Event {
        Event {
            session: None,
            ts: i,
            project: "p".into(),
            tool: "t".into(),
            diff: None,
            kind: ember_core::EventKind::HumanEdit,
        }
    }

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ember-head-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_log_of_names_in_any_script_can_always_be_added_to() {
        // Without `head.json` the last entry is read from the last 64 KB, which
        // can start in the middle of a character.
        for shift in 0..3 {
            let dir = temp(&format!("script-{shift}"));
            let mut e = event(1);
            e.project = "プロジェクト".into();
            let entry = Entry::after(None, e);
            let line = serde_json::to_string(&entry).unwrap();
            let text = format!("{}{}\n{line}\n", "プ".repeat(30_000), "x".repeat(shift));
            let path = dir.join("ledger.jsonl");
            fs::write(&path, text).unwrap();
            let mut file = fs::File::open(&path).unwrap();
            assert_eq!(last_entry(&mut file).unwrap().unwrap().hash, entry.hash);
            let _ = fs::remove_dir_all(&dir);
        }
    }

    /// Append through the same steps `append_all` takes, in a given folder.
    fn append_in(dir: &std::path::Path, events: Vec<Event>) {
        let path = dir.join("ledger.jsonl");
        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .open(&path)
            .unwrap();
        let len = file.metadata().unwrap().len();
        let mut last = last_link(&mut file, len, read_head(dir).as_ref()).unwrap();
        let mut text = String::new();
        for e in events {
            let entry = Entry::after(last.as_ref().map(|(s, h)| (*s, h.as_str())), e);
            text.push_str(&serde_json::to_string(&entry).unwrap());
            text.push('\n');
            last = Some((entry.seq, entry.hash));
        }
        file.write_all(text.as_bytes()).unwrap();
        let (seq, hash) = last.unwrap();
        write_head(
            dir,
            &Head {
                seq,
                hash,
                len: len + text.len() as u64,
            },
        );
    }

    fn chain_ok(dir: &std::path::Path, entries: usize) {
        assert_eq!(load_path(&dir.join("ledger.jsonl")).unwrap().len(), entries);
    }

    #[test]
    fn head_follows_every_append() {
        let dir = temp("follow");
        append_in(&dir, vec![event(1)]);
        append_in(&dir, vec![event(2), event(3)]);
        let head = read_head(&dir).unwrap();
        assert_eq!(head.seq, 2);
        assert_eq!(
            head.len,
            fs::metadata(dir.join("ledger.jsonl")).unwrap().len()
        );
        chain_ok(&dir, 3);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_crash_between_append_and_head_is_repaired() {
        let dir = temp("crash");
        append_in(&dir, vec![event(1)]);
        let stale = fs::read_to_string(dir.join("head.json")).unwrap();
        append_in(&dir, vec![event(2)]);
        // Pretend the process died before it wrote the new head.json.
        fs::write(dir.join("head.json"), stale).unwrap();
        append_in(&dir, vec![event(3)]);
        chain_ok(&dir, 3);
        assert_eq!(read_head(&dir).unwrap().seq, 2, "head is current again");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_deleted_or_garbled_head_is_rebuilt_from_the_log() {
        let dir = temp("gone");
        append_in(&dir, vec![event(1), event(2)]);
        fs::remove_file(dir.join("head.json")).unwrap();
        append_in(&dir, vec![event(3)]);
        chain_ok(&dir, 3);
        assert_eq!(read_head(&dir).unwrap().seq, 2);
        fs::write(dir.join("head.json"), "not json").unwrap();
        append_in(&dir, vec![event(4)]);
        chain_ok(&dir, 4);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_head_for_a_different_log_is_not_trusted() {
        // Same size, wrong hash: e.g. the log was swapped for another one.
        let dir = temp("swap");
        append_in(&dir, vec![event(1), event(2)]);
        let mut head = read_head(&dir).unwrap();
        head.hash = "0".repeat(64);
        write_head(&dir, &head);
        append_in(&dir, vec![event(3)]);
        chain_ok(&dir, 3);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn loading_streams_and_reports_the_bad_line() {
        let dir = temp("stream");
        append_in(&dir, vec![event(1), event(2)]);
        let path = dir.join("ledger.jsonl");
        assert_eq!(load_path(&dir.join("missing.jsonl")).unwrap().len(), 0);
        let text = fs::read_to_string(&path).unwrap();
        fs::write(&path, text.replace("\"ts\":2", "\"ts\":9")).unwrap();
        let err = load_path(&path).unwrap_err();
        assert!(err.contains("line 2"), "{err}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_simhash_salt_is_made_once_and_kept_private() {
        let dir = std::env::temp_dir().join(format!("ember-salt-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let first = load_or_create_salt(&dir).unwrap();
        assert!(first.len() >= 16);
        assert_eq!(
            load_or_create_salt(&dir).unwrap(),
            first,
            "kept, not remade"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dir.join("simhash_salt"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
            // The first hook on a new computer makes the folder here: it must
            // be private from the start, or `ember doctor` flags a new install.
            let mode = fs::metadata(&dir).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
        // A damaged file is replaced; a second computer gets a different salt.
        fs::write(dir.join("simhash_salt"), "nonsense").unwrap();
        let again = load_or_create_salt(&dir).unwrap();
        assert_ne!(again, first);
        let other = std::env::temp_dir().join(format!("ember-salt2-{}", std::process::id()));
        assert_ne!(load_or_create_salt(&other).unwrap(), again);
        // Prompts logged with it carry a SimHash but no text.
        let stats = prompt_stats("add a jump animation to the player sprite");
        assert!(stats.sim.is_some());
        fs::remove_dir_all(&dir).unwrap();
        fs::remove_dir_all(&other).unwrap();
    }

    #[test]
    fn a_lock_is_stale_when_orphaned_or_old_and_unknown() {
        let old = Duration::from_secs(31);
        let fresh = Duration::from_secs(5);
        assert!(
            is_stale(fresh, Some(false)),
            "owner gone: take over at once"
        );
        assert!(is_stale(old, Some(false)));
        assert!(is_stale(old, None), "unknown owner: age decides");
        assert!(!is_stale(fresh, None), "unknown owner, too young");
        assert!(!is_stale(old, Some(true)), "owner still running");
    }

    #[test]
    fn holders_parse() {
        assert_eq!(
            Holder::parse("123 1700000000"),
            Some(Holder {
                pid: 123,
                since: 1_700_000_000
            })
        );
        assert_eq!(Holder::parse("123"), None, "old format: age decides");
        assert_eq!(Holder::parse(""), None);
        assert_eq!(Holder::parse("x y"), None);
    }

    #[test]
    #[cfg(any(unix, windows))]
    fn finds_live_and_dead_processes() {
        assert_eq!(process_alive(std::process::id()), Some(true));
        assert_eq!(process_alive(u32::MAX), Some(false));
        assert_eq!(process_alive(0), Some(false));
    }

    /// A process id that is not running: start a short command and wait for it.
    fn dead_pid() -> u32 {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--no-such-flag-just-exit")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        child.wait().unwrap();
        pid
    }

    #[test]
    #[cfg(any(unix, windows))]
    fn a_lock_held_by_a_dead_process_is_taken_over_at_once() {
        let path = std::env::temp_dir().join(format!("ember-deadlock-{}.lock", std::process::id()));
        let _ = fs::remove_file(&path);
        // Written just now, so the 30 second rule alone would make us wait.
        fs::write(&path, format!("{} {}", dead_pid(), now())).unwrap();
        assert!(lock_is_stale(&path));
        let started = std::time::Instant::now();
        let lock = Lock::take(path.clone()).unwrap();
        assert!(started.elapsed() < Duration::from_secs(1), "no waiting");
        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(
            Holder::parse(&text).unwrap().pid,
            std::process::id(),
            "the lock is ours now"
        );
        drop(lock);
        assert!(!path.exists());
    }

    #[test]
    #[cfg(any(unix, windows))]
    fn a_lock_held_by_a_live_process_is_respected() {
        let path = std::env::temp_dir().join(format!("ember-livelock-{}.lock", std::process::id()));
        fs::write(&path, format!("{} {}", std::process::id(), now())).unwrap();
        assert!(!lock_is_stale(&path));
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn an_old_style_lock_waits_for_the_age_rule() {
        let path = std::env::temp_dir().join(format!("ember-oldlock-{}.lock", std::process::id()));
        fs::write(&path, "999999").unwrap(); // pid only, no time
        assert!(!lock_is_stale(&path), "fresh and unknown: not stale yet");
        fs::remove_file(&path).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn private_files_and_folders_have_tight_modes() {
        use std::os::unix::fs::PermissionsExt;
        let base = std::env::temp_dir().join(format!("ember-store-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let dir = base.join("nested");
        let mut b = fs::DirBuilder::new();
        b.recursive(true).mode(0o700);
        b.create(&dir).unwrap();
        assert_eq!(
            fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );

        let file = dir.join("config.json");
        fs::write(&file, "old").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        write_private(&file, "new").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "new");
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn the_lock_file_holds_our_pid() {
        let path = std::env::temp_dir().join(format!("ember-lock-{}.lock", std::process::id()));
        let _ = fs::remove_file(&path);
        let lock = Lock::take(path.clone()).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(
            Holder::parse(&text).unwrap().pid,
            std::process::id(),
            "the lock names its holder"
        );
        drop(lock);
        assert!(!path.exists());
    }
}
