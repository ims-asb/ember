// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Shared pieces for the tools Ember reads from their own session logs
//! (Pi, Hermes Agent, Freebuff). Like Codex, none of them needs anything
//! installed: Ember reads what is new in their files whenever it reports, syncs,
//! exports or makes a receipt, and remembers how far it got.
//!
//! Only counts leave a log: word and character counts of prompts, never the
//! text, and no file names.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use ember_core::{Event, EventKind};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;

use crate::{cline_cli, control, freebuff, hermes, pi, store};

/// Events more than this far in the future are clock errors or fakes.
pub const FUTURE_SLACK: i64 = 300;
/// Events older than this are not imported: the server wouldn't take them anyway.
const MAX_AGE: i64 = 30 * 86_400;

/// Whether an imported event's time is believable: not (much) in the future, not
/// older than 30 days, and not older than 30 days before its file was last written.
pub fn plausible(ts: i64, now: i64, file_mtime: i64) -> bool {
    let oldest = (now - MAX_AGE).max(file_mtime.min(now) - MAX_AGE);
    ts <= now + FUTURE_SLACK && ts >= oldest
}

pub fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

/// A folder named by an environment variable, when it is set to something.
pub fn env_dir(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// An event for the tool `tool`, in the project that holds `cwd`.
pub fn event(ts: i64, tool: &str, cwd: Option<&str>, kind: EventKind) -> Event {
    let project = cwd
        .filter(|c| !c.is_empty())
        .map(|c| control::logged_project(Path::new(c)))
        .unwrap_or_else(|| "unknown".into());
    Event {
        ts,
        project,
        tool: tool.into(),
        kind,
        diff: None,
        session: None,
    }
}

/// Every file under `dir` with the extension `ext` that `keep` accepts. Symlinks
/// are skipped, so a link can't point Ember outside the folder or loop forever.
pub fn files_under(dir: &Path, ext: &str, keep: &dyn Fn(&Path) -> bool) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries.flatten() {
            let path = e.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|x| x == ext) && keep(&path) {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

/// The most of a file read in one go. Session logs can run to gigabytes
/// (images are kept inline), and each piece is read, used and dropped.
const MAX_PIECE: u64 = 64 << 20;

/// The new, complete lines of a growing file, from `offset` on: at most one
/// piece of it, so call again until `offset` stops moving. A half-written last
/// line is left for next time. Returns the lines, the file's time of last
/// write, and whether the file shrank (it was replaced, so `offset` restarted).
pub fn new_lines(path: &Path, offset: &mut u64) -> std::io::Result<(Vec<String>, i64, bool)> {
    new_lines_capped(path, offset, MAX_PIECE)
}

/// [`new_lines`] with the size of a piece given. A piece with no line break in
/// it is one line longer than a piece: it can't be read, so it is skipped.
pub fn new_lines_capped(
    path: &Path,
    offset: &mut u64,
    cap: u64,
) -> std::io::Result<(Vec<String>, i64, bool)> {
    if std::fs::symlink_metadata(path)?.file_type().is_symlink() {
        return Ok((Vec::new(), 0, false));
    }
    let mut file = File::open(path)?;
    let meta = file.metadata()?;
    let len = meta.len();
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or_else(store::now, |d| d.as_secs() as i64);
    let restarted = len < *offset;
    if restarted {
        *offset = 0;
    }
    file.seek(SeekFrom::Start(*offset))?;
    let want = (len - *offset).min(cap);
    let mut buf = Vec::new();
    file.take(want).read_to_end(&mut buf)?;
    let Some(end) = buf.iter().rposition(|b| *b == b'\n') else {
        if want == cap && buf.len() as u64 == cap {
            *offset += cap;
        }
        return Ok((Vec::new(), mtime, restarted));
    };
    *offset += (end + 1) as u64;
    let lines = String::from_utf8_lossy(&buf[..end])
        .lines()
        .map(str::to_string)
        .collect();
    Ok((lines, mtime, restarted))
}

/// Parse JSON the way these tools write it. JavaScript writes half an emoji (a
/// lone UTF-16 surrogate, left when a string is cut in the middle) as `\ud83d`,
/// which serde_json refuses, and a file may start with a byte-order mark. Both
/// are repaired, so one odd character doesn't make a whole file or payload
/// unreadable.
pub fn parse_json(text: &str) -> Result<Value, serde_json::Error> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    serde_json::from_str(text).or_else(|first| match unpair_surrogates(text) {
        Some(fixed) => serde_json::from_str(&fixed),
        None => Err(first),
    })
}

/// `text` with every `\uD800`-`\uDFFF` escape that isn't half of a valid pair
/// replaced by `\ufffd`; `None` when there was nothing to replace.
fn unpair_surrogates(text: &str) -> Option<String> {
    let b = text.as_bytes();
    let unit = |i: usize| -> Option<u32> {
        let hex = b.get(i..i + 6)?;
        if hex[0] != b'\\' || hex[1] != b'u' || !hex[2..].iter().all(u8::is_ascii_hexdigit) {
            return None;
        }
        u32::from_str_radix(std::str::from_utf8(&hex[2..]).ok()?, 16).ok()
    };
    let mut out = Vec::with_capacity(b.len());
    let mut changed = false;
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'\\' {
            out.push(b[i]);
            i += 1;
            continue;
        }
        match unit(i) {
            Some(0xD800..=0xDBFF) if matches!(unit(i + 6), Some(0xDC00..=0xDFFF)) => {
                out.extend_from_slice(&b[i..i + 12]);
                i += 12;
            }
            Some(0xD800..=0xDFFF) => {
                out.extend_from_slice(b"\\ufffd");
                changed = true;
                i += 6;
            }
            _ => {
                // Any other escape, including `\\` itself: keep it and the
                // character after it, so `\\ud83d` (a backslash, then text) is left alone.
                let n = if b.get(i + 1).is_some() { 2 } else { 1 };
                out.extend_from_slice(&b[i..i + n]);
                i += n;
            }
        }
    }
    changed.then(|| String::from_utf8(out).ok()).flatten()
}

/// Load a tool's saved progress (`~/.ember/<name>.json`). Missing or damaged
/// state starts over, which can only mean reading a little again.
pub fn load_state<T: DeserializeOwned + Default>(name: &str) -> Result<T, String> {
    let path = store::data_dir()?.join(format!("{name}.json"));
    Ok(std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default())
}

/// Add what was found to the log and save the tool's progress with it.
pub fn append_and_save<T: Serialize>(
    events: Vec<Event>,
    name: &str,
    state: &T,
) -> Result<(), String> {
    let json = serde_json::to_string(state).map_err(|e| e.to_string())?;
    store::append_and_remember(events, &format!("{name}.json"), &json)
}

/// Read what is new from every tool in this family. One tool's trouble never
/// stops the others: each answer is its own `Result`.
pub fn import_all() -> Vec<(&'static str, Result<usize, String>)> {
    vec![
        ("Cline CLI", cline_cli::import()),
        ("Pi", pi::import()),
        ("Hermes Agent", hermes::import()),
        ("Freebuff", freebuff::import()),
    ]
}
