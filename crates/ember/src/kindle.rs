// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember kindle`: a local timelapse. A screenshot every few seconds, each one
//! chained to the last, stitched into a video on your own computer. Nothing is
//! uploaded. Screenshots come from the tools your system already has, so Ember
//! needs no extra libraries.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use ember_core::lapse::{self, Frame};

use crate::store;

const HELP: &str = "ember kindle record [--name N] [--every SECS] [--count N]
ember kindle verify [--name N] [--every SECS]
ember kindle receipt [--name N] [--every SECS]
ember kindle stitch [--name N] [--fps N] [--out FILE]";

fn flag<'a>(args: &[&'a str], name: &str) -> Result<Option<&'a str>, String> {
    match args.iter().position(|a| *a == name) {
        Some(i) => args
            .get(i + 1)
            .copied()
            .map(Some)
            .ok_or(format!("{name} needs a value")),
        None => Ok(None),
    }
}

fn number(args: &[&str], name: &str, default: i64) -> Result<i64, String> {
    match flag(args, name)? {
        Some(v) => v
            .parse::<i64>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or(format!("{name} must be a whole number above 0")),
        None => Ok(default),
    }
}

fn session_dir(args: &[&str]) -> Result<PathBuf, String> {
    let name = flag(args, "--name")?.unwrap_or("default");
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err("--name may only use letters, numbers, - and _".into());
    }
    Ok(store::data_dir()?.join("kindle").join(name))
}

pub fn run(args: &[&str]) -> Result<(), String> {
    match args.split_first() {
        Some((&"record", rest)) => record_cmd(rest),
        Some((&"verify", rest)) => verify_cmd(rest),
        Some((&"receipt", rest)) => receipt_cmd(rest),
        Some((&"stitch", rest)) => stitch_cmd(rest),
        _ => Err(format!("usage:\n{HELP}")),
    }
}

pub fn read_frames(dir: &Path) -> Result<Vec<Frame>, String> {
    let path = dir.join("log.jsonl");
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text =
        fs::read_to_string(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .enumerate()
        .map(|(n, l)| serde_json::from_str(l).map_err(|e| format!("log line {}: {e}", n + 1)))
        .collect()
}

fn append_frame(dir: &Path, frame: &Frame) -> Result<(), String> {
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("log.jsonl"))
        .map_err(|e| format!("cannot write the log: {e}"))?;
    let line = serde_json::to_string(frame).map_err(|e| e.to_string())?;
    writeln!(f, "{line}").map_err(|e| e.to_string())
}

/// Capture one frame with `grab`, then chain it into the log.
pub fn capture_one(
    dir: &Path,
    now: i64,
    grab: &mut dyn FnMut(&Path) -> Result<(), String>,
) -> Result<Frame, String> {
    let frames = read_frames(dir)?;
    let name = format!("{:06}.png", frames.len());
    let path = dir.join("frames").join(&name);
    // A file left by an earlier run that stopped before logging it must not
    // pass for this frame if the screenshot tool fails without writing one.
    if path.exists() {
        fs::remove_file(&path).map_err(|e| format!("cannot clear {}: {e}", path.display()))?;
    }
    grab(&path)?;
    let bytes = fs::read(&path).map_err(|e| format!("capture made no picture: {e}"))?;
    let frame = lapse::next_frame(
        frames.last(),
        now,
        &format!("frames/{name}"),
        &lapse::sha256_hex(&bytes),
    );
    append_frame(dir, &frame)?;
    Ok(frame)
}

/// Take a screenshot with whatever the system has.
pub fn grab_screen(path: &Path) -> Result<(), String> {
    let p = path.to_string_lossy().into_owned();
    let tries: Vec<(&str, Vec<String>)> = if cfg!(target_os = "macos") {
        vec![(
            "screencapture",
            vec!["-x".into(), "-t".into(), "png".into(), p.clone()],
        )]
    } else if cfg!(windows) {
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms,System.Drawing;\
             $b=[System.Windows.Forms.SystemInformation]::VirtualScreen;\
             $bmp=New-Object System.Drawing.Bitmap $b.Width,$b.Height;\
             $g=[System.Drawing.Graphics]::FromImage($bmp);\
             $g.CopyFromScreen($b.Left,$b.Top,0,0,$bmp.Size);\
             $bmp.Save('{}',[System.Drawing.Imaging.ImageFormat]::Png)",
            p.replace('\'', "''")
        );
        vec![(
            "powershell",
            vec!["-NoProfile".into(), "-Command".into(), script],
        )]
    } else {
        vec![
            ("grim", vec![p.clone()]),
            ("scrot", vec!["-o".into(), p.clone()]),
            ("gnome-screenshot", vec!["-f".into(), p.clone()]),
            ("import", vec!["-window".into(), "root".into(), p.clone()]),
        ]
    };
    for (cmd, args) in &tries {
        if let Ok(st) = Command::new(cmd).args(args).output() {
            if st.status.success() && path.exists() {
                return Ok(());
            }
        }
    }
    Err(format!(
        "could not take a screenshot ({}). {}",
        tries.iter().map(|t| t.0).collect::<Vec<_>>().join(", "),
        if cfg!(windows) || cfg!(target_os = "macos") {
            "On a Mac, allow Screen Recording for your terminal in System Settings."
        } else {
            "Install one of these, for example `sudo apt install scrot`."
        }
    ))
}

/// The interval a session was recorded at, saved so `verify` and `receipt`
/// judge pauses by the same interval without being told it again.
fn saved_every(dir: &Path) -> Option<i64> {
    fs::read_to_string(dir.join("every"))
        .ok()?
        .trim()
        .parse()
        .ok()
        .filter(|n: &i64| *n > 0)
}

fn every_for(args: &[&str], dir: &Path) -> Result<i64, String> {
    number(args, "--every", saved_every(dir).unwrap_or(10))
}

fn record_cmd(args: &[&str]) -> Result<(), String> {
    let dir = session_dir(args)?;
    let every = number(args, "--every", 10)?;
    if let Some(old) = saved_every(&dir) {
        if old != every && !read_frames(&dir)?.is_empty() {
            return Err(format!(
                "this session was recorded every {old}s; use --every {old} or a new --name"
            ));
        }
    }
    let count = flag(args, "--count")?
        .map(|_| number(args, "--count", 1))
        .transpose()?;
    fs::create_dir_all(dir.join("frames")).map_err(|e| e.to_string())?;
    fs::write(dir.join("every"), every.to_string()).map_err(|e| e.to_string())?;
    println!(
        "Kindle is recording to {} every {every}s. Press Ctrl+C to stop.",
        dir.display()
    );
    let mut n = 0;
    while count.is_none_or(|c| n < c) {
        capture_one(&dir, store::now(), &mut grab_screen)?;
        n += 1;
        if count.is_none_or(|c| n < c) {
            std::thread::sleep(std::time::Duration::from_secs(every as u64));
        }
    }
    println!("Saved {n} frames.");
    Ok(())
}

fn report_for(dir: &Path, every: i64) -> Result<lapse::Report, String> {
    let frames = read_frames(dir)?;
    if frames.is_empty() {
        return Err("no frames yet; run `ember kindle record` first".into());
    }
    Ok(lapse::check(&frames, every, |f| {
        fs::read(dir.join(f)).ok().map(|b| lapse::sha256_hex(&b))
    }))
}

fn verify_cmd(args: &[&str]) -> Result<(), String> {
    let dir = session_dir(args)?;
    let r = report_for(&dir, every_for(args, &dir)?)?;
    for p in &r.problems {
        println!("problem: {p}");
    }
    if r.looks_frozen() {
        println!(
            "warning: {} frames look the same as the one before (frozen or looped screen)",
            r.repeated
        );
    }
    if r.ok() {
        println!("ok: {} frames, chain intact, {} pauses", r.frames, r.pauses);
        Ok(())
    } else {
        Err("this timelapse did not pass".into())
    }
}

fn receipt_cmd(args: &[&str]) -> Result<(), String> {
    let dir = session_dir(args)?;
    let r = report_for(&dir, every_for(args, &dir)?)?;
    println!(
        "{}",
        serde_json::json!({
            "frames": r.frames,
            "span_seconds": r.span_secs,
            "active_seconds": r.active_secs,
            "pauses": r.pauses,
            "repeated_frames": r.repeated,
            "chain_ok": r.problems.is_empty(),
            "looks_frozen": r.looks_frozen(),
            "head_hash": r.head,
        })
    );
    Ok(())
}

/// The ffmpeg command line for stitching, kept separate so it can be tested.
pub fn stitch_args(dir: &Path, fps: i64, out: &Path) -> Vec<String> {
    vec![
        "-y".into(),
        "-loglevel".into(),
        "error".into(),
        "-framerate".into(),
        fps.to_string(),
        "-i".into(),
        dir.join("frames")
            .join("%06d.png")
            .to_string_lossy()
            .into_owned(),
        "-vf".into(),
        "scale=trunc(iw/2)*2:trunc(ih/2)*2".into(),
        "-pix_fmt".into(),
        "yuv420p".into(),
        out.to_string_lossy().into_owned(),
    ]
}

fn stitch_cmd(args: &[&str]) -> Result<(), String> {
    let dir = session_dir(args)?;
    let fps = number(args, "--fps", 24)?;
    let out = flag(args, "--out")?
        .map(PathBuf::from)
        .unwrap_or_else(|| dir.join("timelapse.mp4"));
    if read_frames(&dir)?.is_empty() {
        return Err("no frames yet; run `ember kindle record` first".into());
    }
    let st = Command::new("ffmpeg")
        .args(stitch_args(&dir, fps, &out))
        .status()
        .map_err(|_| {
            "ffmpeg is needed to build the video; install it from ffmpeg.org".to_string()
        })?;
    if !st.success() {
        return Err("ffmpeg could not build the video".into());
    }
    println!("Wrote {}", out.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ember-kindle-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("frames")).unwrap();
        d
    }

    fn fake(n: usize, dir: &Path, step: i64) {
        for k in 0..n {
            let mut grab =
                |p: &Path| fs::write(p, format!("picture {k}")).map_err(|e| e.to_string());
            capture_one(dir, 5000 + k as i64 * step, &mut grab).unwrap();
        }
    }

    #[test]
    fn captured_frames_verify() {
        let d = temp("ok");
        fake(5, &d, 10);
        let r = report_for(&d, 10).unwrap();
        assert!(r.ok(), "{r:?}");
        assert_eq!(r.frames, 5);
    }

    #[test]
    fn editing_a_frame_file_fails_verify() {
        let d = temp("edit");
        fake(5, &d, 10);
        fs::write(d.join("frames/000002.png"), "different").unwrap();
        assert!(!report_for(&d, 10).unwrap().problems.is_empty());
    }

    #[test]
    fn deleting_a_log_line_fails_verify() {
        let d = temp("del");
        fake(5, &d, 10);
        let text = fs::read_to_string(d.join("log.jsonl")).unwrap();
        let kept: Vec<&str> = text
            .lines()
            .enumerate()
            .filter(|(i, _)| *i != 2)
            .map(|(_, l)| l)
            .collect();
        fs::write(d.join("log.jsonl"), kept.join("\n") + "\n").unwrap();
        assert!(!report_for(&d, 10).unwrap().problems.is_empty());
    }

    #[test]
    fn bad_names_and_numbers_are_refused() {
        assert!(number(&["--every", "0"], "--every", 10).is_err());
        assert!(number(&["--every", "x"], "--every", 10).is_err());
        assert_eq!(number(&[], "--every", 10), Ok(10));
        assert!(session_dir(&["--name", "../x"]).is_err());
    }

    #[test]
    fn a_leftover_file_does_not_pass_for_a_failed_capture() {
        let d = temp("stale");
        fs::write(d.join("frames/000000.png"), "old picture").unwrap();
        let mut fail = |_: &Path| Err::<(), String>("no screenshot tool".into());
        assert!(capture_one(&d, 5000, &mut fail).is_err());
        assert!(read_frames(&d).unwrap().is_empty());
    }

    #[test]
    fn verify_uses_the_interval_it_was_recorded_at() {
        let d = temp("every");
        fake(5, &d, 60);
        fs::write(d.join("every"), "60").unwrap();
        let r = report_for(&d, every_for(&[], &d).unwrap()).unwrap();
        assert_eq!((r.pauses, r.active_secs), (0, 240));
    }

    #[test]
    fn stitch_reads_numbered_frames() {
        let a = stitch_args(Path::new("/d"), 12, Path::new("/o.mp4"));
        assert!(a.contains(&"12".to_string()) && a.iter().any(|s| s.ends_with("%06d.png")));
    }
}
