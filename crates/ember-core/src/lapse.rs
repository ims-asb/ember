// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Kindle timelapse log: every captured frame is chained to the one before it,
//! so a reviewer can tell if a frame was edited, removed or reordered.
//!
//! No I/O here. The caller supplies a way to look up a frame file's hash.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// A pause longer than this many intervals is counted as a pause, not work time.
pub const PAUSE_FACTOR: i64 = 3;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Frame {
    pub i: u64,
    /// Unix seconds.
    pub t: i64,
    /// Frame file name, relative to the session folder.
    pub file: String,
    pub frame_sha: String,
    pub prev: String,
    pub hash: String,
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

pub const START: &str = "0000000000000000000000000000000000000000000000000000000000000000";

fn link_hash(i: u64, t: i64, file: &str, frame_sha: &str, prev: &str) -> String {
    sha256_hex(format!("{i}\n{t}\n{file}\n{frame_sha}\n{prev}").as_bytes())
}

/// The next frame in the chain after `prev` (None for the first frame).
pub fn next_frame(prev: Option<&Frame>, t: i64, file: &str, frame_sha: &str) -> Frame {
    let (i, prev_hash) = match prev {
        Some(p) => (p.i + 1, p.hash.clone()),
        None => (0, START.to_string()),
    };
    let hash = link_hash(i, t, file, frame_sha, &prev_hash);
    Frame {
        i,
        t,
        file: file.to_string(),
        frame_sha: frame_sha.to_string(),
        prev: prev_hash,
        hash,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Report {
    pub frames: usize,
    pub span_secs: i64,
    pub active_secs: i64,
    pub pauses: usize,
    pub repeated: usize,
    pub problems: Vec<String>,
    pub head: String,
}

impl Report {
    /// More than half the frames identical to the one before: frozen or looped.
    pub fn looks_frozen(&self) -> bool {
        self.frames > 1 && self.repeated * 2 > self.frames - 1
    }
    pub fn ok(&self) -> bool {
        self.problems.is_empty() && !self.looks_frozen()
    }
}

/// Check a whole log. `file_sha` returns the current hash of a frame file, or
/// None when the file is missing.
pub fn check(
    frames: &[Frame],
    interval_secs: i64,
    file_sha: impl Fn(&str) -> Option<String>,
) -> Report {
    let mut problems = Vec::new();
    let (mut pauses, mut repeated, mut active) = (0, 0, 0);
    let mut prev_hash = START.to_string();
    for (k, f) in frames.iter().enumerate() {
        if f.i != k as u64 {
            problems.push(format!(
                "frame {k}: wrong number (a frame was removed or reordered)"
            ));
        }
        if f.prev != prev_hash || link_hash(f.i, f.t, &f.file, &f.frame_sha, &f.prev) != f.hash {
            problems.push(format!("frame {k}: chain broken"));
        }
        prev_hash = f.hash.clone();
        match file_sha(&f.file) {
            None => problems.push(format!("frame {k}: file missing")),
            Some(s) if s != f.frame_sha => problems.push(format!("frame {k}: picture was changed")),
            _ => {}
        }
        if k > 0 {
            let p = &frames[k - 1];
            let gap = f.t - p.t;
            if gap < 0 {
                problems.push(format!("frame {k}: time goes backwards"));
            } else if gap > interval_secs * PAUSE_FACTOR {
                pauses += 1;
                active += interval_secs;
            } else {
                active += gap;
            }
            if f.frame_sha == p.frame_sha {
                repeated += 1;
            }
        }
    }
    Report {
        frames: frames.len(),
        span_secs: match (frames.first(), frames.last()) {
            (Some(a), Some(b)) => (b.t - a.t).max(0),
            _ => 0,
        },
        active_secs: active,
        pauses,
        repeated,
        problems,
        head: frames.last().map(|f| f.hash.clone()).unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn build(n: usize, step: i64) -> (Vec<Frame>, HashMap<String, String>) {
        let mut frames: Vec<Frame> = Vec::new();
        let mut files = HashMap::new();
        for k in 0..n {
            let name = format!("{k:06}.png");
            let sha = sha256_hex(format!("pic{k}").as_bytes());
            files.insert(name.clone(), sha.clone());
            let f = next_frame(frames.last(), 1000 + k as i64 * step, &name, &sha);
            frames.push(f);
        }
        (frames, files)
    }

    fn run(frames: &[Frame], files: &HashMap<String, String>) -> Report {
        check(frames, 10, |n| files.get(n).cloned())
    }

    #[test]
    fn clean_log_passes() {
        let (f, files) = build(6, 10);
        let r = run(&f, &files);
        assert!(r.ok(), "{r:?}");
        assert_eq!(
            (r.frames, r.span_secs, r.active_secs, r.pauses),
            (6, 50, 50, 0)
        );
    }

    #[test]
    fn edited_picture_is_caught() {
        let (f, mut files) = build(6, 10);
        files.insert("000002.png".into(), "bad".into());
        assert!(run(&f, &files).problems[0].contains("picture was changed"));
    }

    #[test]
    fn missing_file_is_caught() {
        let (f, mut files) = build(6, 10);
        files.remove("000002.png");
        assert!(run(&f, &files).problems[0].contains("missing"));
    }

    #[test]
    fn removed_frame_is_caught() {
        let (mut f, files) = build(6, 10);
        f.remove(3);
        assert!(!run(&f, &files).problems.is_empty());
    }

    #[test]
    fn edited_time_is_caught() {
        let (mut f, files) = build(6, 10);
        f[3].t += 5;
        assert!(!run(&f, &files).problems.is_empty());
    }

    #[test]
    fn long_gap_is_a_pause_not_work() {
        let (mut f, files) = build(3, 10);
        let last = next_frame(f.last(), f[2].t + 600, "000003.png", &sha256_hex(b"pic3"));
        f.push(last);
        let mut files = files;
        files.insert("000003.png".into(), sha256_hex(b"pic3"));
        let r = run(&f, &files);
        assert_eq!((r.pauses, r.active_secs), (1, 30));
    }

    #[test]
    fn frozen_screen_is_flagged() {
        let mut frames: Vec<Frame> = Vec::new();
        let mut files = HashMap::new();
        for k in 0..6 {
            let name = format!("{k:06}.png");
            let sha = sha256_hex(b"same");
            files.insert(name.clone(), sha.clone());
            frames.push(next_frame(frames.last(), 1000 + k * 10, &name, &sha));
        }
        let r = run(&frames, &files);
        assert!(r.problems.is_empty());
        assert!(r.looks_frozen() && !r.ok());
    }
}
