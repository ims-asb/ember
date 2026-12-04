// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! The local log on disk: `~/.ember/ledger.jsonl` (or `$EMBER_DIR/ledger.jsonl`).
//!
//! Hooks from several tools can fire at the same moment, so appends take a
//! simple lock file first.

use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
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
    let dir = data_dir()?;
    fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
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
    let dir = data_dir()?;
    fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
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

impl Lock {
    fn take(path: PathBuf) -> Result<Lock, String> {
        for _ in 0..200 {
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(_) => return Ok(Lock(path)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    // A lock older than 10 seconds was left by a crash; clear it.
                    let stale = fs::metadata(&path)
                        .and_then(|m| m.modified())
                        .map(|t| t.elapsed().unwrap_or_default() > Duration::from_secs(10))
                        .unwrap_or(false);
                    if stale {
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
