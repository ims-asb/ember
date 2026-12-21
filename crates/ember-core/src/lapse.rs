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

/// A clock that steps back by up to this many seconds (a time sync, a manual
/// fix) is noted but does not fail the timelapse. A bigger step still does.
pub const CLOCK_STEP_SECS: i64 = 300;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Frame {
    pub i: u64,
    /// Unix seconds.
    pub t: i64,
    /// Frame file name, relative to the session folder.
    pub file: String,
    pub frame_sha: String,
    /// Hash of the camera picture taken with this frame (`camera/NNNNNN.png`),
    /// when the session records a camera too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cam_sha: Option<String>,
    pub prev: String,
    pub hash: String,
}

/// File name of a frame's screen picture, relative to the session folder.
pub fn frame_file(i: u64) -> String {
    format!("frames/{i:06}.png")
}

/// File name of a frame's camera picture, relative to the session folder.
pub fn cam_file(i: u64) -> String {
    format!("camera/{i:06}.png")
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

pub const START: &str = "0000000000000000000000000000000000000000000000000000000000000000";

fn link_hash(i: u64, t: i64, file: &str, frame_sha: &str, cam: Option<&str>, prev: &str) -> String {
    // Without a camera the text is the same as before cameras existed, so old
    // sessions still verify.
    let cam = cam.map(|c| format!("\ncam:{c}")).unwrap_or_default();
    sha256_hex(format!("{i}\n{t}\n{file}\n{frame_sha}{cam}\n{prev}").as_bytes())
}

/// The next frame in the chain after `prev` (None for the first frame).
pub fn next_frame(prev: Option<&Frame>, t: i64, file: &str, frame_sha: &str) -> Frame {
    next_frame_cam(prev, t, file, frame_sha, None)
}

/// Like `next_frame`, with the hash of a camera picture chained in as well.
pub fn next_frame_cam(
    prev: Option<&Frame>,
    t: i64,
    file: &str,
    frame_sha: &str,
    cam_sha: Option<&str>,
) -> Frame {
    let (i, prev_hash) = match prev {
        Some(p) => (p.i + 1, p.hash.clone()),
        None => (0, START.to_string()),
    };
    let hash = link_hash(i, t, file, frame_sha, cam_sha, &prev_hash);
    Frame {
        i,
        t,
        file: file.to_string(),
        frame_sha: frame_sha.to_string(),
        cam_sha: cam_sha.map(String::from),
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
    /// Frames that have a camera picture chained in.
    pub camera_frames: usize,
    /// Small steps back in the computer's clock; they add no active time.
    pub clock_steps: usize,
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
    let (mut pauses, mut repeated, mut active, mut clock_steps, mut camera_frames) =
        (0, 0, 0, 0, 0);
    let mut prev_hash = START.to_string();
    for (k, f) in frames.iter().enumerate() {
        if f.i != k as u64 {
            problems.push(format!(
                "frame {k}: wrong number (a frame was removed or reordered)"
            ));
        }
        if f.prev != prev_hash
            || link_hash(
                f.i,
                f.t,
                &f.file,
                &f.frame_sha,
                f.cam_sha.as_deref(),
                &f.prev,
            ) != f.hash
        {
            problems.push(format!("frame {k}: chain broken"));
        }
        prev_hash = f.hash.clone();
        // The name is fixed by the number, so a log can't point at some other
        // file or address on this computer or the web.
        if f.file != frame_file(f.i) {
            problems.push(format!("frame {k}: unexpected file name"));
        }
        match file_sha(&f.file) {
            None => problems.push(format!("frame {k}: file missing")),
            Some(s) if s != f.frame_sha => problems.push(format!("frame {k}: picture was changed")),
            _ => {}
        }
        if let Some(cam) = &f.cam_sha {
            camera_frames += 1;
            match file_sha(&cam_file(f.i)) {
                None => problems.push(format!("frame {k}: camera picture missing")),
                Some(s) if &s != cam => {
                    problems.push(format!("frame {k}: camera picture was changed"))
                }
                _ => {}
            }
        }
        if k > 0 {
            let p = &frames[k - 1];
            let gap = f.t - p.t;
            if gap < -CLOCK_STEP_SECS {
                problems.push(format!("frame {k}: time goes backwards"));
            } else if gap < 0 {
                clock_steps += 1;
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
        camera_frames,
        clock_steps,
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
            let name = format!("frames/{k:06}.png");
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
        files.insert("frames/000002.png".into(), "bad".into());
        assert!(run(&f, &files).problems[0].contains("picture was changed"));
    }

    #[test]
    fn missing_file_is_caught() {
        let (f, mut files) = build(6, 10);
        files.remove("frames/000002.png");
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
        let last = next_frame(
            f.last(),
            f[2].t + 600,
            "frames/000003.png",
            &sha256_hex(b"pic3"),
        );
        f.push(last);
        let mut files = files;
        files.insert("frames/000003.png".into(), sha256_hex(b"pic3"));
        let r = run(&f, &files);
        assert_eq!((r.pauses, r.active_secs), (1, 30));
    }

    #[test]
    fn a_small_clock_step_back_is_noted_a_big_one_fails() {
        let (mut f, files) = build(4, 10);
        // Rebuild the chain with frame 2 stepping back 60 s.
        let mut out: Vec<Frame> = Vec::new();
        for (k, fr) in f.drain(..).enumerate() {
            let t = if k == 2 { fr.t - 80 } else { fr.t };
            out.push(next_frame(out.last(), t, &fr.file, &fr.frame_sha));
        }
        let r = run(&out, &files);
        assert!(r.problems.is_empty(), "{r:?}");
        assert_eq!(r.clock_steps, 1);
        let mut big: Vec<Frame> = Vec::new();
        for (k, fr) in out.iter().enumerate() {
            let t = if k == 2 { fr.t - 1000 } else { fr.t };
            big.push(next_frame(big.last(), t, &fr.file, &fr.frame_sha));
        }
        assert!(run(&big, &files).problems[0].contains("backwards"));
    }

    #[test]
    fn camera_pictures_are_chained_and_checked() {
        let mut frames: Vec<Frame> = Vec::new();
        let mut files = HashMap::new();
        for k in 0..4u64 {
            let name = format!("frames/{k:06}.png");
            let sha = sha256_hex(format!("pic{k}").as_bytes());
            let cam = sha256_hex(format!("cam{k}").as_bytes());
            files.insert(name.clone(), sha.clone());
            files.insert(cam_file(k), cam.clone());
            frames.push(next_frame_cam(
                frames.last(),
                1000 + k as i64 * 10,
                &name,
                &sha,
                Some(&cam),
            ));
        }
        let r = run(&frames, &files);
        assert!(r.problems.is_empty(), "{r:?}");
        assert_eq!(r.camera_frames, 4);
        files.insert(cam_file(2), "other".into());
        assert!(run(&frames, &files).problems[0].contains("camera picture was changed"));
        files.remove(&cam_file(2));
        assert!(run(&frames, &files).problems[0].contains("camera picture missing"));
        // Dropping the camera hash from the log breaks the chain.
        files.insert(cam_file(2), sha256_hex(b"cam2"));
        frames[1].cam_sha = None;
        assert!(!run(&frames, &files).problems.is_empty());
    }

    #[test]
    fn old_sessions_without_a_camera_still_verify() {
        // The hash text for a frame with no camera is unchanged.
        let f = next_frame(None, 1000, "frames/000000.png", &sha256_hex(b"x"));
        let old = sha256_hex(
            format!("0\n1000\nframes/000000.png\n{}\n{START}", sha256_hex(b"x")).as_bytes(),
        );
        assert_eq!(f.hash, old);
    }

    #[test]
    fn a_log_that_points_at_another_file_is_flagged() {
        let sha = sha256_hex(b"x");
        let f = next_frame(None, 1000, "https://tracker.example/pixel.gif", &sha);
        let r = check(&[f], 10, |_| Some(sha.clone()));
        assert!(r
            .problems
            .iter()
            .any(|p| p.contains("unexpected file name")));
    }

    #[test]
    fn frozen_screen_is_flagged() {
        let mut frames: Vec<Frame> = Vec::new();
        let mut files = HashMap::new();
        for k in 0..6 {
            let name = format!("frames/{k:06}.png");
            let sha = sha256_hex(b"same");
            files.insert(name.clone(), sha.clone());
            frames.push(next_frame(frames.last(), 1000 + k * 10, &name, &sha));
        }
        let r = run(&frames, &files);
        assert!(r.problems.is_empty());
        assert!(r.looks_frozen() && !r.ok());
    }
}
