// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! The local log on disk: `~/.ember/ledger.jsonl` (or `$EMBER_DIR/ledger.jsonl`).
//!
//! Hooks from several tools can fire at the same moment, so appends take a
//! simple lock file first.

use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ember_core::{ledger, Entry, Event};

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

fn ledger_path() -> Result<PathBuf, String> {
    Ok(data_dir()?.join("ledger.jsonl"))
}

/// Append one event to the chain.
pub fn append(event: Event) -> Result<(), String> {
    append_all(vec![event])
}

/// Append several events under one lock, in the order given.
pub fn append_all(events: Vec<Event>) -> Result<(), String> {
    if events.is_empty() {
        return Ok(());
    }
    let dir = ensure_dir()?;
    let _lock = Lock::take(dir.join("ledger.lock"))?;

    let path = ledger_path()?;
    let mut file = OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(&path)
        .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let mut last = last_entry(&mut file)?;
    let mut text = String::new();
    for event in events {
        let entry = Entry::next(last.as_ref(), event);
        text.push_str(&serde_json::to_string(&entry).map_err(|e| e.to_string())?);
        text.push('\n');
        last = Some(entry);
    }
    file.write_all(text.as_bytes()).map_err(|e| e.to_string())
}

/// Hold a named lock in the data folder while `f` runs.
pub fn locked<T>(name: &str, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let dir = ensure_dir()?;
    let _lock = Lock::take(dir.join(format!("{name}.lock")))?;
    f()
}

/// Load and verify the whole log.
pub fn load() -> Result<Vec<Entry>, String> {
    let path = ledger_path()?;
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    ledger::verify(&text).map_err(|e| format!("{}: {e}", path.display()))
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
