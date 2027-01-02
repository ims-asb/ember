// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! The log as a program that stays open sees it. The app asks every few
//! seconds, and reading and checking a long log each time kept a processor
//! core busy. This keeps the recent events and reads only what was added.
//!
//! Only for showing things on screen: a change earlier in the log goes unseen
//! until the program starts again. Everything that counts time for a report or
//! a receipt still reads and checks the whole log.

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use ember_core::{Entry, Filed, Verifier};

/// How far before the asked time events are kept, so that a clock set back a
/// little doesn't mean reading everything again.
const SLACK: i64 = 86_400;

/// How much of the log, up to where it was read, is looked at to see that it is
/// still the same log.
const CHECK_BYTES: u64 = 1024;

#[derive(Default)]
pub(crate) struct Follower {
    path: PathBuf,
    /// Bytes read: whole lines only.
    len: u64,
    modified: Option<SystemTime>,
    /// `(seq, hash)` of the last entry read.
    last: Option<(u64, String)>,
    /// Events from `from` on, filed under the projects they belong to now.
    events: Vec<Filed>,
    from: i64,
}

impl Follower {
    /// The events of the log at `path` from `since` on, and maybe some from a
    /// little earlier. A missing file is an empty log.
    pub fn read(&mut self, path: &Path, since: i64) -> Result<&[Filed], String> {
        let meta = match fs::metadata(path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                *self = Follower::default();
                return Ok(&self.events);
            }
            Err(e) => return Err(cannot_read(path, e)),
        };
        let modified = meta.modified().ok();
        let same_file = self.path == path && self.last.is_some() && since >= self.from;
        let unchanged = same_file && meta.len() == self.len && modified == self.modified;
        if !unchanged && !(same_file && meta.len() > self.len && self.add(path, since)?) {
            self.reload(path, since)?;
        }
        // Set only once all of it was read, so a half-written line is looked
        // at again.
        self.modified = modified.filter(|_| meta.len() == self.len);
        if since - SLACK > self.from {
            self.from = since - SLACK;
            let from = self.from;
            self.events.retain(|e| e.ts >= from);
        }
        Ok(&self.events)
    }

    /// Read what was added. False when that isn't enough: the log before it
    /// changed, the new lines don't follow, or time was moved between projects.
    fn add(&mut self, path: &Path, since: i64) -> Result<bool, String> {
        let Some((seq, hash)) = self.last.clone() else {
            return Ok(false);
        };
        let mut file = File::open(path).map_err(|e| cannot_read(path, e))?;
        let start = self.len.saturating_sub(CHECK_BYTES);
        let mut tail = vec![0; (self.len - start) as usize];
        let there = file
            .seek(SeekFrom::Start(start))
            .and_then(|_| file.read_exact(&mut tail));
        let mark = format!("\"hash\":\"{hash}\"");
        if there.is_err() || !String::from_utf8_lossy(&tail).contains(&mark) {
            return Ok(false);
        }
        let Ok((added, bytes)) = lines(BufReader::new(file), Verifier::after(seq, hash)) else {
            return Ok(false);
        };
        if added.iter().any(|e| e.event.kind.is_move()) {
            return Ok(false);
        }
        self.len += bytes;
        if let Some(e) = added.last() {
            self.last = Some((e.seq, e.hash.clone()));
        }
        let kept = since - SLACK;
        self.events.extend(
            ember_core::moves::into_filed(added)
                .into_iter()
                .filter(|e| e.ts >= kept),
        );
        Ok(true)
    }

    fn reload(&mut self, path: &Path, since: i64) -> Result<(), String> {
        *self = Follower::default();
        let file = File::open(path).map_err(|e| cannot_read(path, e))?;
        let (entries, bytes) = lines(BufReader::new(file), Verifier::new())
            .map_err(|e| format!("{}: {e}", path.display()))?;
        self.path = path.into();
        self.len = bytes;
        self.last = entries.last().map(|e| (e.seq, e.hash.clone()));
        self.from = since - SLACK;
        self.events = ember_core::moves::into_filed(entries);
        let from = self.from;
        self.events.retain(|e| e.ts >= from);
        self.events.shrink_to_fit();
        Ok(())
    }
}

fn cannot_read(path: &Path, e: std::io::Error) -> String {
    format!("cannot read {}: {e}", path.display())
}

/// Check the whole lines from `reader`. A last line with no line break is still
/// being written and is left. Returns the entries and the bytes they took.
fn lines(mut reader: impl BufRead, mut check: Verifier) -> Result<(Vec<Entry>, u64), String> {
    let mut line = Vec::new();
    let mut bytes = 0;
    loop {
        line.clear();
        let n = reader
            .read_until(b'\n', &mut line)
            .map_err(|e| e.to_string())?;
        if !line.ends_with(b"\n") {
            return Ok((check.finish(), bytes));
        }
        let text = std::str::from_utf8(&line).map_err(|e| e.to_string())?;
        check.push(text.trim_end()).map_err(|e| e.to_string())?;
        bytes += n as u64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ember_core::{Event, EventKind};
    use std::io::Write;

    const NOW: i64 = 2_000_000_000;

    fn ev(ts: i64, project: &str) -> Event {
        Event {
            ts,
            project: project.into(),
            tool: "t".into(),
            kind: EventKind::HumanEdit,
            diff: None,
            session: None,
        }
    }

    struct Log {
        path: PathBuf,
        entries: Vec<Entry>,
    }

    impl Log {
        fn new(name: &str) -> Log {
            let dir =
                std::env::temp_dir().join(format!("ember-follow-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Log {
                path: dir.join("ledger.jsonl"),
                entries: Vec::new(),
            }
        }

        fn add(&mut self, events: Vec<Event>) {
            let mut file = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)
                .unwrap();
            for event in events {
                let entry = Entry::next(self.entries.last(), event);
                writeln!(file, "{}", serde_json::to_string(&entry).unwrap()).unwrap();
                self.entries.push(entry);
            }
        }

        /// What reading all of it gives, from `since - SLACK` on.
        fn all(&self, since: i64) -> Vec<Filed> {
            let mut all = ember_core::moves::filed(&crate::store::load_path(&self.path).unwrap());
            all.retain(|e| e.ts >= since - SLACK);
            all
        }
    }

    #[test]
    fn what_is_added_is_read_and_old_events_are_dropped() {
        let mut log = Log::new("added");
        let mut f = Follower::default();
        let since = NOW - 10 * SLACK;
        assert!(f.read(&log.path, since).unwrap().is_empty());
        log.add(vec![ev(since - 2 * SLACK, "old"), ev(since, "a")]);
        assert_eq!(f.read(&log.path, since).unwrap(), log.all(since));
        log.add(vec![ev(NOW, "b"), ev(since - 2 * SLACK, "imported")]);
        assert_eq!(f.read(&log.path, since).unwrap(), log.all(since));
        assert_eq!(f.read(&log.path, since).unwrap().len(), 2);
        // Days later, and with the clock set back far.
        let later = since + 3 * SLACK;
        assert_eq!(f.read(&log.path, later).unwrap(), log.all(later));
        assert_eq!(f.read(&log.path, since).unwrap(), log.all(since));
    }

    #[test]
    fn a_move_refiles_what_was_read() {
        let mut log = Log::new("moved");
        let mut f = Follower::default();
        log.add(vec![ev(NOW, "wrong"), ev(NOW + 60, "wrong")]);
        f.read(&log.path, NOW).unwrap();
        log.add(ember_core::moves::move_events(
            2,
            NOW + 90,
            ("wrong", "right"),
            (NOW, NOW + 60),
            60,
        ));
        let events = f.read(&log.path, NOW).unwrap();
        assert_eq!(events, log.all(NOW));
        assert!(events.iter().all(|e| e.project == "right"));
    }

    #[test]
    fn a_line_being_written_waits() {
        let mut log = Log::new("half");
        let mut f = Follower::default();
        log.add(vec![ev(NOW, "a")]);
        f.read(&log.path, NOW).unwrap();
        let next = Entry::next(log.entries.last(), ev(NOW + 1, "a"));
        let line = serde_json::to_string(&next).unwrap() + "\n";
        let mut file = fs::OpenOptions::new().append(true).open(&log.path).unwrap();
        file.write_all(&line.as_bytes()[..40]).unwrap();
        assert_eq!(f.read(&log.path, NOW).unwrap().len(), 1);
        file.write_all(&line.as_bytes()[40..]).unwrap();
        assert_eq!(f.read(&log.path, NOW).unwrap().len(), 2);
    }

    #[test]
    fn another_log_in_its_place_is_read_whole_and_a_broken_one_says_so() {
        let mut log = Log::new("replaced");
        let mut f = Follower::default();
        log.add(vec![ev(NOW, "a")]);
        f.read(&log.path, NOW).unwrap();
        fs::remove_file(&log.path).unwrap();
        log.entries.clear();
        log.add(vec![ev(NOW + 1, "b"), ev(NOW + 2, "b")]);
        assert_eq!(f.read(&log.path, NOW).unwrap(), log.all(NOW));
        let mut file = fs::OpenOptions::new().append(true).open(&log.path).unwrap();
        writeln!(file, "not an entry").unwrap();
        assert!(f.read(&log.path, NOW).unwrap_err().contains("line 3"));
    }
}
