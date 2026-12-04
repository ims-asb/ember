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
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ember_core::{Entry, Event};

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn self_path() -> String {
    std::env::current_exe()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "ember".into())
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
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o700);
    builder
        .create(&dir)
        .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    Ok(dir)
}

/// Write a private file: on Unix only you can read it (mode 0600), even if it
/// already existed with looser rights.
pub fn write_private(path: &std::path::Path, text: &str) -> Result<(), String> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options
        .open(path)
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|e| e.to_string())?;
    }
    file.write_all(text.as_bytes())
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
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
    fs::create_dir_all(dir).ok()?;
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
    if events.is_empty() {
        return Ok(());
    }
    let dir = ensure_dir()?;
    // `ember pause` and `ember exclude` are honoured here, for every source.
    let events = crate::control::filter(&dir, events)?;
    if events.is_empty() {
        return Ok(());
    }
    let _lock = Lock::take(dir.join("ledger.lock"))?;

    let path = ledger_path()?;
    let mut file = OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(&path)
        .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    let mut last = last_link(&mut file, len, read_head(&dir).as_ref())?;
    let mut text = String::new();
    for event in events {
        let entry = Entry::after(last.as_ref().map(|(s, h)| (*s, h.as_str())), event);
        text.push_str(&serde_json::to_string(&entry).map_err(|e| e.to_string())?);
        text.push('\n');
        last = Some((entry.seq, entry.hash));
    }
    file.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
    // The log is written first. If we crash before this, `head.json` is just
    // out of date (its length no longer matches) and the next append rebuilds it.
    if let Some((seq, hash)) = last {
        write_head(
            &dir,
            &Head {
                seq,
                hash,
                len: len + text.len() as u64,
            },
        );
    }
    Ok(())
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

/// Hold a named lock in the data folder while `f` runs.
pub fn locked<T>(name: &str, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let dir = ensure_dir()?;
    let _lock = Lock::take(dir.join(format!("{name}.lock")))?;
    f()
}

/// Load and verify the whole log.
pub fn load() -> Result<Vec<Entry>, String> {
    load_path(&ledger_path()?)
}

/// Load and verify the log at `path`, reading it line by line so the file's
/// text is never held in memory all at once. A missing file is an empty log.
pub fn load_path(path: &std::path::Path) -> Result<Vec<Entry>, String> {
    let file = match fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let mut verifier = ember_core::Verifier::new();
    for line in std::io::BufReader::new(file).lines() {
        let line = line.map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        verifier
            .push(&line)
            .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(verifier.finish())
}

/// Read only the end of the file to find the last entry, so appends stay fast
/// as the log grows.
fn last_entry(file: &mut fs::File) -> Result<Option<Entry>, String> {
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    if len == 0 {
        return Ok(None);
    }
    let start = len.saturating_sub(64 * 1024);
    file.seek(SeekFrom::Start(start))
        .map_err(|e| e.to_string())?;
    let mut tail = String::new();
    file.read_to_string(&mut tail).map_err(|e| e.to_string())?;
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

/// A lock is only treated as left over by a crash after this long.
const STALE_AFTER: Duration = Duration::from_secs(30);

/// Whether a process with this id is running. Only Linux can tell us; elsewhere
/// we say "unknown" (None) and the lock's age alone decides.
fn process_alive(pid: u32) -> Option<bool> {
    if cfg!(target_os = "linux") {
        Some(std::path::Path::new(&format!("/proc/{pid}")).exists())
    } else {
        None
    }
}

/// A lock is stale when it is old and its owner is gone (or can't be checked).
fn is_stale(age: Duration, owner_alive: Option<bool>) -> bool {
    age > STALE_AFTER && owner_alive != Some(true)
}

/// Whether a lock file on disk was left behind by a crash (old, owner gone).
pub fn lock_is_stale(path: &std::path::Path) -> bool {
    let age = fs::metadata(path)
        .and_then(|m| m.modified())
        .map(|t| t.elapsed().unwrap_or_default());
    let owner = fs::read_to_string(path)
        .ok()
        .and_then(|t| t.trim().parse::<u32>().ok())
        .and_then(process_alive);
    age.is_ok_and(|a| is_stale(a, owner))
}

impl Lock {
    fn take(path: PathBuf) -> Result<Lock, String> {
        for _ in 0..200 {
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut file) => {
                    let _ = write!(file, "{}", std::process::id());
                    return Ok(Lock(path));
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let age = fs::metadata(&path)
                        .and_then(|m| m.modified())
                        .map(|t| t.elapsed().unwrap_or_default());
                    let owner = fs::read_to_string(&path)
                        .ok()
                        .and_then(|t| t.trim().parse::<u32>().ok())
                        .and_then(process_alive);
                    if age.is_ok_and(|a| is_stale(a, owner)) {
                        let _ = fs::remove_file(&path);
                    } else {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                }
                Err(e) => return Err(format!("cannot lock {}: {e}", path.display())),
            }
        }
        Err("timed out waiting for the log lock".into())
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(i: i64) -> Event {
        Event {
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
    fn a_lock_is_stale_only_when_old_and_orphaned() {
        let old = Duration::from_secs(31);
        let fresh = Duration::from_secs(5);
        assert!(is_stale(old, Some(false)));
        assert!(is_stale(old, None), "unknown owner: age decides");
        assert!(!is_stale(old, Some(true)), "owner still running");
        assert!(!is_stale(fresh, Some(false)), "too young to clear");
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn finds_live_and_dead_processes() {
        assert_eq!(process_alive(std::process::id()), Some(true));
        assert_eq!(process_alive(u32::MAX), Some(false));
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
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            std::process::id().to_string()
        );
        drop(lock);
        assert!(!path.exists());
    }
}
