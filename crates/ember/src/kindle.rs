// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember kindle`: a local timelapse. A screenshot every few seconds, each one
//! chained to the last, stitched into a video on your own computer. Nothing is
//! uploaded, unless you run `ember kindle share`, watch the video and say yes
//! (`kindle_share.rs`). Screenshots come from the tools your system already has, so Ember
//! needs no extra libraries.

use std::fs;
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

use ember_core::lapse::{self, Frame};
use ember_core::receipt::Timelapse;

use crate::store;
use crate::{kindle_app, kindle_share};

const HELP: &str =
    "ember kindle record [--name N] [--every SECS] [--count N] [--low-cpu] [--camera DEVICE] [--app NAMES]
ember kindle review [--name N]
ember kindle pause|resume [--name N]
ember kindle verify [--name N] [--every SECS]
ember kindle receipt [--name N] [--every SECS]
ember kindle stitch [--name N] [--fps N] [--out FILE] [--low-cpu]
ember kindle share [--name N] [--days N] [--low-cpu]
ember kindle links
ember kindle unshare [--name N | --link ID | --all]
ember kindle auto [on|off]";

pub(crate) fn flag<'a>(args: &[&'a str], name: &str) -> Result<Option<&'a str>, String> {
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

pub(crate) fn session_dir(args: &[&str]) -> Result<PathBuf, String> {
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
        Some((&"review", rest)) => review_cmd(rest),
        Some((&"share", rest)) => kindle_share::share(rest),
        Some((&"links", rest)) => kindle_share::links(rest),
        Some((&"unshare", rest)) => kindle_share::unshare(rest),
        Some((&"pause", rest)) => pause_cmd(rest, true),
        Some((&"resume", rest)) => pause_cmd(rest, false),
        Some((&"auto", rest)) => auto::auto_cmd(rest),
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
    // A last line with no newline is a write that was cut short (disk full,
    // power loss). It was never a finished frame, so it is not read.
    let whole = match text.rfind('\n') {
        Some(i) => &text[..=i],
        None => "",
    };
    whole
        .lines()
        .filter(|l| !l.trim().is_empty())
        .enumerate()
        .map(|(n, l)| serde_json::from_str(l).map_err(|e| format!("log line {}: {e}", n + 1)))
        .collect()
}

/// Cut a half-written last line off the log so the next frame starts clean.
fn repair_log(dir: &Path) -> Result<(), String> {
    let path = dir.join("log.jsonl");
    let Ok(text) = fs::read_to_string(&path) else {
        return Ok(());
    };
    if text.is_empty() || text.ends_with('\n') {
        return Ok(());
    }
    let keep = text.rfind('\n').map_or(0, |i| i + 1);
    fs::write(&path, &text[..keep]).map_err(|e| format!("cannot repair the log: {e}"))
}

fn append_frame(dir: &Path, frame: &Frame) -> Result<(), String> {
    repair_log(dir)?;
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("log.jsonl"))
        .map_err(|e| format!("cannot write the log: {e}"))?;
    let mut line = serde_json::to_string(frame).map_err(|e| e.to_string())?;
    line.push('\n');
    f.write_all(line.as_bytes())
        .map_err(|e| format!("cannot write the log (is the disk full?): {e}"))
}

/// Create folders that only you can open (mode 0700 on Unix), like the rest of
/// the Ember folder, since the pictures show your screen.
fn private_dirs(path: &Path) -> Result<(), String> {
    let mut b = fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    b.mode(0o700);
    b.create(path)
        .map_err(|e| format!("cannot create {}: {e}", path.display()))
}

/// One recorder per session. The lock file is touched on every frame, so one
/// left behind by a crash is taken over after a few missed frames.
struct Lock {
    path: PathBuf,
}

/// Whether some process is recording this folder: its lock is still being touched,
/// and the program that took it hasn't gone.
fn being_recorded(dir: &Path, every: i64) -> bool {
    let path = dir.join("record.lock");
    let fresh = fs::metadata(&path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age.as_secs() < (every * 5).max(60) as u64);
    // After a crash or a power cut the time alone would still say yes for a while.
    fresh && !store::holder_gone(&path)
}

impl Lock {
    fn take(dir: &Path, every: i64) -> Result<Lock, String> {
        let path = dir.join("record.lock");
        for _ in 0..2 {
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(mut file) => {
                    let _ = write!(file, "{} {}", std::process::id(), store::now());
                    return Ok(Lock { path });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    if being_recorded(dir, every) {
                        return Err("this session is already being recorded (another `ember kindle record` is running). Stop it first, or use another --name".into());
                    }
                    let _ = fs::remove_file(&path);
                }
                Err(e) => return Err(format!("cannot lock the session: {e}")),
            }
        }
        Err("cannot lock the session".into())
    }

    fn touch(&self) {
        // Only the time changes. The file keeps saying who took it.
        let _ = fs::OpenOptions::new()
            .write(true)
            .open(&self.path)
            .and_then(|f| f.set_modified(std::time::SystemTime::now()));
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Something that takes a picture and saves it at the given path.
pub type Grab<'a> = dyn FnMut(&Path) -> Result<(), String> + 'a;

/// Capture one frame with `grab`, then chain it into the log.
pub fn capture_one(
    dir: &Path,
    now: i64,
    grab: &mut dyn FnMut(&Path) -> Result<(), String>,
) -> Result<Frame, String> {
    capture_frame(dir, now, grab, None)
}

/// Like `capture_one`, and also takes a camera picture when `cam` is given. A
/// camera that fails is reported but doesn't end the run: the screen picture is
/// still logged, without a camera picture.
pub fn capture_frame(
    dir: &Path,
    now: i64,
    grab: &mut dyn FnMut(&Path) -> Result<(), String>,
    cam: Option<&mut Grab>,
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
    let mut cam_sha = None;
    if let Some(cam) = cam {
        let cpath = dir.join(lapse::cam_file(frames.len() as u64));
        if cpath.exists() {
            fs::remove_file(&cpath)
                .map_err(|e| format!("cannot clear {}: {e}", cpath.display()))?;
        }
        match cam(&cpath).and_then(|_| fs::read(&cpath).map_err(|e| e.to_string())) {
            Ok(b) => cam_sha = Some(lapse::sha256_hex(&b)),
            Err(e) => eprintln!("ember: camera picture skipped: {e}"),
        }
    }
    let frame = lapse::next_frame_cam(
        frames.last(),
        now,
        &format!("frames/{name}"),
        &lapse::sha256_hex(&bytes),
        cam_sha.as_deref(),
    );
    append_frame(dir, &frame)?;
    Ok(frame)
}

/// Take a screenshot with whatever the system has.
pub fn grab_screen(path: &Path) -> Result<(), String> {
    grab_screen_with(path, false)
}

/// The ffmpeg arguments that take one picture from a camera. `lavfi:EXPR` uses
/// an ffmpeg test source, for trying things without a camera.
pub fn camera_args(device: &str, out: &Path) -> Result<Vec<String>, String> {
    let mut a: Vec<String> = ["-loglevel", "error", "-y"].map(String::from).to_vec();
    let default = device == "default";
    if let Some(expr) = device.strip_prefix("lavfi:") {
        a.extend(["-f", "lavfi", "-i", expr].map(String::from));
    } else if cfg!(target_os = "macos") {
        a.extend(["-f", "avfoundation", "-framerate", "30", "-i"].map(String::from));
        a.push(if default { "0".into() } else { device.into() });
    } else if cfg!(windows) {
        if default {
            return Err("on Windows, give the camera's name: --camera \"Integrated Camera\" (list them with `ffmpeg -list_devices true -f dshow -i dummy`)".into());
        }
        a.extend(["-f", "dshow", "-i"].map(String::from));
        a.push(format!("video={device}"));
    } else {
        a.extend(["-f", "v4l2", "-i"].map(String::from));
        a.push(if default {
            "/dev/video0".into()
        } else {
            device.into()
        });
    }
    // A camera's first pictures are often dark while it adjusts; keep the third.
    a.extend(["-frames:v", "3", "-update", "1"].map(String::from));
    a.push(out.to_string_lossy().into_owned());
    Ok(a)
}

/// A command that opens no console window of its own on Windows, where the
/// desktop app has none for it to share.
fn quiet(program: &str) -> Command {
    #[allow(unused_mut)]
    let mut c = store::outside(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c
}

/// `ffmpeg`, also where Homebrew puts it: an app opened from the Finder doesn't
/// see the folders your terminal searches.
fn ffmpeg_path() -> String {
    if cfg!(target_os = "macos") {
        for p in ["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg"] {
            if Path::new(p).exists() {
                return p.to_string();
            }
        }
    }
    "ffmpeg".to_string()
}

pub fn grab_camera(path: &Path, device: &str, low_cpu: bool) -> Result<(), String> {
    let args = camera_args(device, path)?;
    let (prog, args) = if low_cpu && cfg!(unix) {
        low_priority("ffmpeg", &args)
    } else {
        ("ffmpeg".to_string(), args)
    };
    let out = store::outside(prog)
        .args(args)
        .output()
        .map_err(|_| "ffmpeg is needed for the camera; install it from ffmpeg.org".to_string())?;
    if out.status.success() && path.exists() {
        Ok(())
    } else {
        Err(format!(
            "ffmpeg could not use the camera ({})",
            String::from_utf8_lossy(&out.stderr)
                .lines()
                .last()
                .unwrap_or("no details")
        ))
    }
}

/// Run `cmd` at the lowest priority so it never competes with your work.
/// Windows does this inside the PowerShell script instead.
pub fn low_priority(cmd: &str, args: &[String]) -> (String, Vec<String>) {
    let mut all = vec!["-n".to_string(), "19".to_string(), cmd.to_string()];
    all.extend_from_slice(args);
    ("nice".to_string(), all)
}

pub fn grab_screen_with(path: &Path, low_cpu: bool) -> Result<(), String> {
    let p = path.to_string_lossy().into_owned();
    let tries: Vec<(&str, Vec<String>)> = if cfg!(target_os = "macos") {
        vec![(
            "screencapture",
            vec!["-x".into(), "-t".into(), "png".into(), p.clone()],
        )]
    } else if cfg!(windows) {
        let script = format!(
            "{}Add-Type -AssemblyName System.Windows.Forms,System.Drawing;\
             $b=[System.Windows.Forms.SystemInformation]::VirtualScreen;\
             $bmp=New-Object System.Drawing.Bitmap $b.Width,$b.Height;\
             $g=[System.Drawing.Graphics]::FromImage($bmp);\
             $g.CopyFromScreen($b.Left,$b.Top,0,0,$bmp.Size);\
             $bmp.Save('{}',[System.Drawing.Imaging.ImageFormat]::Png)",
            if low_cpu {
                "(Get-Process -Id $PID).PriorityClass='BelowNormal';"
            } else {
                ""
            },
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
        let attempts: Vec<(String, Vec<String>)> = if low_cpu && cfg!(unix) {
            // Fall back to a normal run if `nice` itself is missing.
            vec![low_priority(cmd, args), (cmd.to_string(), args.clone())]
        } else {
            vec![(cmd.to_string(), args.clone())]
        };
        for (c, a) in attempts {
            if let Ok(st) = quiet(&c).args(&a).output() {
                if st.status.success() && path.exists() {
                    return Ok(());
                }
            }
        }
    }
    Err(format!(
        "could not take a screenshot ({}). {}",
        tries.iter().map(|t| t.0).collect::<Vec<_>>().join(", "),
        if cfg!(target_os = "macos") {
            "On a Mac, allow Screen Recording for your terminal in System Settings."
        } else if cfg!(windows) {
            "On Windows, check that PowerShell can run (a school or work policy may block it)."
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

/// Paused for this session (`ember kindle pause`) or for all of Ember
/// (`ember pause`).
/// A damaged `control.json` is an error, not "not paused": Kindle takes
/// screenshots, so it must not record when it can't tell if you paused Ember.
fn paused_in(dir: &Path, data: &Path) -> Result<bool, String> {
    if dir.join("paused").exists() {
        return Ok(true);
    }
    Ok(crate::control::load(data)?.paused)
}

fn pause_cmd(args: &[&str], on: bool) -> Result<(), String> {
    let dir = session_dir(args)?;
    let flagfile = dir.join("paused");
    if on {
        private_dirs(&dir)?;
        if flagfile.exists() {
            println!("Already paused.");
        } else {
            fs::write(&flagfile, b"").map_err(|e| e.to_string())?;
            println!("Paused. Nothing is captured until `ember kindle resume`.");
        }
    } else if flagfile.exists() {
        fs::remove_file(&flagfile).map_err(|e| e.to_string())?;
        println!("Resumed.");
    } else {
        println!("Not paused.");
    }
    Ok(())
}

/// The apps a session is limited to, if it was recorded with `--app`.
pub(crate) fn saved_apps(dir: &Path) -> Result<Option<Vec<String>>, String> {
    match fs::read_to_string(dir.join("apps")) {
        Ok(t) => kindle_app::parse_apps(t.trim()).map(Some),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        // Unreadable must not mean "capture the whole screen".
        Err(e) => Err(format!("cannot read this session's app list: {e}")),
    }
}

/// Which apps to record. A session keeps what it started with, even before its
/// first picture, so carrying on without `--app` can't widen it to the whole
/// screen.
fn apps_for(args: &[&str], dir: &Path) -> Result<Option<Vec<String>>, String> {
    let asked = flag(args, "--app")?
        .map(kindle_app::parse_apps)
        .transpose()?;
    let saved = saved_apps(dir)?;
    if saved.is_none() && read_frames(dir)?.is_empty() {
        return Ok(asked);
    }
    match asked {
        Some(a) if Some(&a) != saved.as_ref() => Err(match saved {
            Some(s) => format!(
                "this session records only {}; use the same --app or a new --name",
                s.join(",")
            ),
            None => "this session records the whole screen; use a new --name for --app".into(),
        }),
        _ => Ok(saved),
    }
}

fn record_cmd(args: &[&str]) -> Result<(), String> {
    let dir = session_dir(args)?;
    // Low-CPU mode takes a picture less often unless you say otherwise.
    let default_every = if args.contains(&"--low-cpu") { 30 } else { 10 };
    let every = match saved_every(&dir) {
        Some(old) if flag(args, "--every")?.is_none() && !read_frames(&dir)?.is_empty() => old,
        _ => number(args, "--every", default_every)?,
    };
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
    let camera = flag(args, "--camera")?;
    let apps = apps_for(args, &dir)?;
    if apps.is_some() {
        kindle_app::check_supported()?;
    }
    private_dirs(&dir.join("frames"))?;
    if let Some(device) = camera {
        // Fail now, not on every frame, if this computer can't use that setting.
        camera_args(device, Path::new("check.png")).map_err(|e| format!("--camera: {e}"))?;
        private_dirs(&dir.join("camera"))?;
        println!(
            "Camera is on: Ember takes a camera picture with every screen picture (every {every}s). They are saved only on this computer, in {}, and are never uploaded. Make sure everyone who could be in view is okay with being photographed. Pause anytime with `ember kindle pause`; stop with Ctrl+C.",
            dir.display()
        );
    }
    let lock = Lock::take(&dir, every)?;
    fs::write(dir.join("every"), every.to_string()).map_err(|e| e.to_string())?;
    if let Some(a) = &apps {
        fs::write(dir.join("apps"), a.join(",")).map_err(|e| e.to_string())?;
        println!(
            "Only the window of {} is captured, and only while it is in front. Something on top of it, like a pop-up, may show up in the picture or as a black patch.",
            a.join(", ")
        );
    }
    println!(
        "Kindle is recording to {} every {every}s. Press Ctrl+C to stop.",
        dir.display()
    );
    let low = args.contains(&"--low-cpu");
    let mut grab = |p: &Path| match &apps {
        Some(a) => kindle_app::grab(a, p),
        None => grab_screen_with(p, low),
    };
    let mut grab_cam = |p: &Path| grab_camera(p, camera.unwrap_or("default"), low);
    let never = AtomicBool::new(false);
    let cam: Option<&mut Grab> = camera.map(|_| &mut grab_cam as &mut Grab);
    let data = store::data_dir()?;
    let mut say = |line: &str| println!("{line}");
    let n = record_loop(
        &data, &dir, every, count, 0, &never, &lock, &mut grab, cam, &mut say,
    )?;
    println!("Saved {n} frames.");
    Ok(())
}

/// How many seconds in a row the screen may refuse to be pictured before a
/// recording ends. A lock screen or a permission prompt can do that for a moment.
const GIVE_UP: i64 = 10 * 60;

/// Take pictures until `count` is reached or `stop` is set. The command line
/// and the desktop app both record through this. `taken` is how many pictures
/// this run has already saved: the first one has to work.
#[allow(clippy::too_many_arguments)]
fn record_loop(
    data: &Path,
    dir: &Path,
    every: i64,
    count: Option<i64>,
    taken: i64,
    stop: &AtomicBool,
    lock: &Lock,
    grab: &mut Grab,
    mut cam: Option<&mut Grab>,
    say: &mut dyn FnMut(&str),
) -> Result<i64, String> {
    let second = std::time::Duration::from_secs(1);
    let stopped = || stop.load(Ordering::Relaxed);
    let mut n = taken;
    // Adds up the waits after failed pictures. A clock would also count the time
    // you were paused, in another app or had the computer asleep.
    let mut failing = 0;
    let mut announced = false;
    let mut waiting = false;
    while !stopped() && count.is_none_or(|c| n < c) {
        lock.touch();
        if paused_in(dir, data)? {
            if !announced {
                say("Paused. Run `ember kindle resume` (or `ember resume`) to carry on.");
                announced = true;
            }
            std::thread::sleep(second);
            continue;
        }
        if announced {
            say("Resumed.");
            announced = false;
        }
        let cam = cam.as_mut().map(|c| &mut **c as &mut Grab);
        let mut refused = false;
        let mut once = |p: &Path| {
            let got = grab(p);
            refused = got.is_err();
            got
        };
        match capture_frame(dir, store::now(), &mut once, cam) {
            Ok(_) => {
                n += 1;
                failing = 0;
            }
            Err(e) if e == kindle_app::SKIPPED => {
                if !waiting {
                    say("Waiting for the chosen app to be in front.");
                    waiting = true;
                }
                std::thread::sleep(second);
                continue;
            }
            // One picture that couldn't be taken doesn't end the timelapse.
            Err(e) => {
                let gone = !dir.join("frames").is_dir();
                if !refused || n == 0 || gone || failing >= GIVE_UP {
                    return Err(e);
                }
                failing += every;
                say(&format!("{e} Trying again in {every}s."));
            }
        }
        waiting = false;
        if count.is_none_or(|c| n < c) {
            // Wait in one-second steps so a pause or stop takes effect quickly.
            for _ in 0..every {
                if stopped() {
                    break;
                }
                std::thread::sleep(second);
                lock.touch();
                if paused_in(dir, data)? {
                    break;
                }
            }
        }
    }
    Ok(n)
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

/// What `ember receipt --kindle NAME` adds: counts and a hash, no pictures. A
/// session that fails `verify` is not added.
pub fn summary(name: &str) -> Result<Timelapse, String> {
    let dir = session_dir(&["--name", name])?;
    summary_of(&dir, saved_every(&dir).unwrap_or(10))
}

fn summary_of(dir: &Path, every: i64) -> Result<Timelapse, String> {
    let frames = read_frames(dir)?;
    let r = report_for(dir, every)?;
    if !r.problems.is_empty() {
        return Err(
            "this timelapse did not pass `ember kindle verify`, so it was not added".into(),
        );
    }
    let times = frames.iter().map(|f| f.t);
    let (from, to) = times
        .clone()
        .min()
        .zip(times.max())
        .ok_or("no frames yet; run `ember kindle record` first")?;
    Ok(Timelapse {
        from,
        to,
        frames: r.frames as u64,
        active_secs: r.active_secs.clamp(0, to - from),
        pauses: r.pauses as u64,
        repeated: r.repeated as u64,
        camera_frames: r.camera_frames as u64,
        looks_frozen: r.looks_frozen(),
        head: r.head,
    })
}

fn verify_cmd(args: &[&str]) -> Result<(), String> {
    let dir = session_dir(args)?;
    let r = report_for(&dir, every_for(args, &dir)?)?;
    for p in &r.problems {
        println!("problem: {p}");
    }
    if r.clock_steps > 0 {
        println!(
            "note: the computer's clock stepped back {} time(s); that time was not counted",
            r.clock_steps
        );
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
            "camera_frames": r.camera_frames,
            "clock_steps": r.clock_steps,
            "chain_ok": r.problems.is_empty(),
            "looks_frozen": r.looks_frozen(),
            "head_hash": r.head,
        })
    );
    Ok(())
}

/// The ffmpeg command line for stitching, kept separate so it can be tested.
pub fn stitch_args(
    dir: &Path,
    fps: i64,
    frames: usize,
    low_cpu: bool,
    fit: bool,
    out: &Path,
) -> Vec<String> {
    // A window can be resized while recording, so fit every picture into one
    // size instead of stretching it.
    let filter = if fit {
        "scale=1280:720:force_original_aspect_ratio=decrease,pad=1280:720:(ow-iw)/2:(oh-ih)/2"
    } else {
        "scale=trunc(iw/2)*2:trunc(ih/2)*2"
    };
    let mut v = vec![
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
        filter.into(),
        "-pix_fmt".into(),
        "yuv420p".into(),
        // Only the frames in the log, never a stray file after the last one.
        "-frames:v".into(),
        frames.to_string(),
    ];
    if low_cpu {
        v.extend(["-threads", "1", "-preset", "veryfast"].map(String::from));
    }
    v.push(out.to_string_lossy().into_owned());
    v
}

/// A video is made only from pictures that nobody changed.
fn passed(report: lapse::Report) -> Result<lapse::Report, String> {
    if report.problems.is_empty() {
        return Ok(report);
    }
    for p in &report.problems {
        println!("problem: {p}");
    }
    Err("this timelapse did not pass `ember kindle verify`, so no video was made".into())
}

pub(crate) fn checked_report(dir: &Path) -> Result<lapse::Report, String> {
    passed(report_for(dir, saved_every(dir).unwrap_or(10))?)
}

fn stitch_cmd(args: &[&str]) -> Result<(), String> {
    let dir = session_dir(args)?;
    let fps = number(args, "--fps", 24)?;
    let out = flag(args, "--out")?
        .map(PathBuf::from)
        .unwrap_or_else(|| dir.join("timelapse.mp4"));
    let report = passed(report_for(&dir, every_for(args, &dir)?)?)?;
    let low = args.contains(&"--low-cpu");
    let fit = saved_apps(&dir)?.is_some();
    let ff_args = stitch_args(&dir, fps, report.frames, low, fit, &out);
    let (prog, ff_args) = if low && cfg!(unix) {
        low_priority(&ffmpeg_path(), &ff_args)
    } else {
        (ffmpeg_path(), ff_args)
    };
    let st = quiet(&prog).args(ff_args).status().map_err(|_| {
        "ffmpeg is needed to build the video; install it from ffmpeg.org".to_string()
    })?;
    if !st.success() {
        return Err("ffmpeg could not build the video".into());
    }
    println!("Wrote {}", out.display());
    if report.camera_frames > 0 {
        let frames = read_frames(&dir)?;
        let list = dir.join("camera-list.txt");
        fs::write(&list, camera_list(&dir, &frames, fps)).map_err(|e| e.to_string())?;
        let cam_out = out.with_file_name(format!(
            "{}-camera.mp4",
            out.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("timelapse")
        ));
        let cam_args = camera_stitch_args(&list, low, &cam_out);
        let (prog, cam_args) = if low && cfg!(unix) {
            low_priority(&ffmpeg_path(), &cam_args)
        } else {
            (ffmpeg_path(), cam_args)
        };
        let st = quiet(&prog)
            .args(cam_args)
            .status()
            .map_err(|e| e.to_string())?;
        let _ = fs::remove_file(&list);
        if !st.success() {
            return Err("ffmpeg could not build the camera video".into());
        }
        println!("Wrote {}", cam_out.display());
        println!("Camera video holds pictures of people in view; share it only with their okay.");
    }
    Ok(())
}

/// ffmpeg's concat list for the camera pictures that exist (a camera that
/// failed on a frame leaves a gap, which a numbered pattern could not skip).
pub fn camera_list(dir: &Path, frames: &[Frame], fps: i64) -> String {
    let mut out = String::new();
    let mut last = None;
    for f in frames.iter().filter(|f| f.cam_sha.is_some()) {
        let p = dir
            .join(lapse::cam_file(f.i))
            .to_string_lossy()
            .replace('\'', "'\\''");
        out.push_str(&format!("file '{p}'\nduration {:.6}\n", 1.0 / fps as f64));
        last = Some(p);
    }
    // The concat demuxer ignores the last duration unless the file is repeated.
    if let Some(p) = last {
        out.push_str(&format!("file '{p}'\n"));
    }
    out
}

pub fn camera_stitch_args(list: &Path, low_cpu: bool, out: &Path) -> Vec<String> {
    let mut v: Vec<String> = [
        "-y",
        "-loglevel",
        "error",
        "-f",
        "concat",
        "-safe",
        "0",
        "-i",
    ]
    .map(String::from)
    .to_vec();
    v.push(list.to_string_lossy().into_owned());
    v.extend(
        [
            "-vf",
            "scale=trunc(iw/2)*2:trunc(ih/2)*2",
            "-pix_fmt",
            "yuv420p",
            "-vsync",
            "vfr",
        ]
        .map(String::from),
    );
    if low_cpu {
        v.extend(["-threads", "1", "-preset", "veryfast"].map(String::from));
    }
    v.push(out.to_string_lossy().into_owned());
    v
}

fn review_cmd(args: &[&str]) -> Result<(), String> {
    let dir = session_dir(args)?;
    let every = every_for(args, &dir)?;
    let frames = read_frames(&dir)?;
    let r = report_for(&dir, every)?;
    let name = dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("session");
    let page = dir.join("review.html");
    fs::write(
        &page,
        crate::kindle_review::render(name, &frames, &r, every),
    )
    .map_err(|e| format!("cannot write {}: {e}", page.display()))?;
    println!("Wrote {}", page.display());
    println!("Open it in a browser. It reads the pictures from the same folder.");
    Ok(())
}

mod auto;
pub use auto::*;
mod desktop;
pub use desktop::*;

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
        let a = stitch_args(Path::new("/d"), 12, 7, false, false, Path::new("/o.mp4"));
        assert!(a.contains(&"12".to_string()) && a.iter().any(|s| s.ends_with("%06d.png")));
        let i = a.iter().position(|s| s == "-frames:v").unwrap();
        assert_eq!(a[i + 1], "7");
    }

    #[test]
    fn a_second_recorder_is_refused_and_a_stale_lock_is_taken_over() {
        let d = temp("lock");
        let first = Lock::take(&d, 10).unwrap();
        assert!(Lock::take(&d, 10)
            .err()
            .unwrap()
            .contains("already being recorded"));
        drop(first);
        let held = Lock::take(&d, 10).unwrap();
        // A lock nobody has touched for ages belongs to a crashed recorder.
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        let f = fs::OpenOptions::new()
            .write(true)
            .open(d.join("record.lock"))
            .unwrap();
        f.set_modified(old).unwrap();
        assert!(Lock::take(&d, 10).is_ok());
        drop(held);
    }

    #[test]
    fn a_recording_whose_program_has_gone_is_over_at_once() {
        let d = temp("gone");
        let held = Lock::take(&d, 10).unwrap();
        held.touch();
        assert!(being_recorded(&d, 10));
        // No process can have this id.
        fs::write(
            d.join("record.lock"),
            format!("{} {}", u32::MAX, store::now()),
        )
        .unwrap();
        assert!(!being_recorded(&d, 10));
        assert!(Lock::take(&d, 10).is_ok());
        // An older Ember leaves it empty, and only the time counts.
        fs::write(d.join("record.lock"), "").unwrap();
        let f = fs::OpenOptions::new()
            .write(true)
            .open(d.join("record.lock"))
            .unwrap();
        let ago = |s| std::time::SystemTime::now() - std::time::Duration::from_secs(s);
        f.set_modified(ago(45)).unwrap();
        assert!(being_recorded(&d, 10));
        f.set_modified(ago(90)).unwrap();
        assert!(!being_recorded(&d, 10));
    }

    #[test]
    fn a_picture_that_fails_does_not_end_the_recording() {
        let d = temp("refused");
        private_dirs(&d.join("frames")).unwrap();
        let lock = Lock::take(&d, 1).unwrap();
        let go = |taken, refuse: std::ops::Range<i32>| {
            let mut tries = 0;
            let mut grab = |p: &Path| {
                tries += 1;
                if refuse.contains(&tries) {
                    return Err("the screen is locked".to_string());
                }
                fs::write(p, format!("picture {tries}")).map_err(|e| e.to_string())
            };
            let never = AtomicBool::new(false);
            let mut quiet = |_: &str| {};
            record_loop(
                &d,
                &d,
                1,
                Some(2),
                taken,
                &never,
                &lock,
                &mut grab,
                None,
                &mut quiet,
            )
        };
        assert_eq!(go(0, 2..3), Ok(2));
        assert_eq!(read_frames(&d).unwrap().len(), 2);
        // A computer that can't take the first one says so now.
        assert_eq!(go(0, 1..2), Err("the screen is locked".into()));
        // With its folder deleted, there is nothing to wait for.
        fs::remove_dir_all(d.join("frames")).unwrap();
        assert!(go(1, 1..99).is_err());
    }

    #[test]
    fn a_half_written_last_line_is_ignored_and_repaired() {
        let d = temp("torn");
        fake(4, &d, 10);
        let text = fs::read_to_string(d.join("log.jsonl")).unwrap();
        fs::write(d.join("log.jsonl"), &text[..text.len() - 20]).unwrap();
        assert_eq!(read_frames(&d).unwrap().len(), 3);
        let mut grab = |p: &Path| fs::write(p, "next picture").map_err(|e| e.to_string());
        capture_one(&d, 9000, &mut grab).unwrap();
        let r = report_for(&d, 10).unwrap();
        assert_eq!(r.frames, 4);
        assert!(r.problems.is_empty(), "{r:?}");
    }

    #[cfg(unix)]
    #[test]
    fn session_folders_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let d = temp("perm").join("a").join("frames");
        private_dirs(&d).unwrap();
        for p in [&d, d.parent().unwrap()] {
            assert_eq!(fs::metadata(p).unwrap().permissions().mode() & 0o777, 0o700);
        }
    }

    #[test]
    fn pausing_a_session_is_remembered_and_undone() {
        let d = temp("pause");
        assert!(!d.join("paused").exists());
        fs::write(d.join("paused"), b"").unwrap();
        assert!(paused_in(&d, &d).unwrap());
        fs::remove_file(d.join("paused")).unwrap();
    }

    #[test]
    fn a_damaged_control_file_stops_recording_instead_of_ignoring_a_pause() {
        let d = temp("ctl");
        assert_eq!(paused_in(&d, &d), Ok(false));
        fs::write(d.join("control.json"), r#"{"paused":true}"#).unwrap();
        assert_eq!(paused_in(&d, &d), Ok(true));
        fs::write(d.join("control.json"), "{not json").unwrap();
        assert!(paused_in(&d, &d).is_err());
    }

    #[test]
    fn low_cpu_asks_for_the_lowest_priority_and_one_ffmpeg_thread() {
        let (c, a) = low_priority("scrot", &["-o".to_string(), "x.png".to_string()]);
        assert_eq!(c, "nice");
        assert_eq!(a, ["-n", "19", "scrot", "-o", "x.png"]);
        let v = stitch_args(Path::new("/d"), 12, 7, true, false, Path::new("/o.mp4"));
        let i = v.iter().position(|s| s == "-threads").unwrap();
        assert_eq!(v[i + 1], "1");
        assert_eq!(v.last().unwrap(), "/o.mp4");
        let plain = stitch_args(Path::new("/d"), 12, 7, false, false, Path::new("/o.mp4"));
        assert!(!plain.contains(&"-threads".to_string()));
    }

    #[test]
    fn camera_pictures_are_chained_and_a_failing_camera_does_not_stop_the_run() {
        let d = temp("cam");
        fs::create_dir_all(d.join("camera")).unwrap();
        let mut screen = |p: &Path| fs::write(p, "screen").map_err(|e| e.to_string());
        let mut cam = |p: &Path| fs::write(p, "face").map_err(|e| e.to_string());
        let f = capture_frame(&d, 100, &mut screen, Some(&mut cam)).unwrap();
        assert!(f.cam_sha.is_some());
        let mut bad = |_: &Path| Err::<(), String>("camera busy".into());
        let g = capture_frame(&d, 110, &mut screen, Some(&mut bad)).unwrap();
        assert!(g.cam_sha.is_none());
        let r = report_for(&d, 10).unwrap();
        assert_eq!((r.frames, r.camera_frames), (2, 1));
        assert!(r.problems.is_empty(), "{r:?}");
        fs::write(d.join("camera/000000.png"), "someone else").unwrap();
        assert!(!report_for(&d, 10).unwrap().problems.is_empty());
    }

    #[test]
    fn camera_arguments_per_device() {
        let a = camera_args("lavfi:testsrc", Path::new("o.png")).unwrap();
        assert!(a.windows(2).any(|w| w == ["-f", "lavfi"]));
        assert_eq!(a.last().unwrap(), "o.png");
        if cfg!(target_os = "linux") {
            let a = camera_args("default", Path::new("o.png")).unwrap();
            assert!(a.contains(&"/dev/video0".to_string()));
        }
        if cfg!(windows) {
            assert!(camera_args("default", Path::new("o.png")).is_err());
        }
    }

    #[test]
    fn the_camera_list_skips_frames_with_no_camera_picture() {
        let mut v: Vec<Frame> = Vec::new();
        for k in 0..3u64 {
            let cam = if k == 1 { None } else { Some("c") };
            v.push(lapse::next_frame_cam(
                v.last(),
                10 * k as i64,
                "f",
                "s",
                cam,
            ));
        }
        let text = camera_list(Path::new("/d"), &v, 4);
        assert_eq!(text.matches("duration 0.250000").count(), 2);
        assert!(text.contains("000000.png") && !text.contains("000001.png"));
        assert!(text.trim_end().ends_with("000002.png'"));
    }

    #[test]
    fn review_page_is_written_next_to_the_pictures() {
        let d = temp("review");
        fake(3, &d, 10);
        let r = report_for(&d, 10).unwrap();
        let page = crate::kindle_review::render("t", &read_frames(&d).unwrap(), &r, 10);
        assert!(page.contains("frames/000001.png"));
    }

    #[test]
    fn the_receipt_summary_has_counts_only_and_refuses_a_tampered_session() {
        let d = temp("summary");
        fake(4, &d, 10);
        let t = summary_of(&d, 10).unwrap();
        assert_eq!((t.frames, t.active_secs, t.from, t.to), (4, 30, 5000, 5030));
        assert!(t.is_plausible(), "{t:?}");
        let json = serde_json::to_string(&t).unwrap();
        assert!(!json.contains("png"), "{json}");
        fs::write(d.join("frames/000001.png"), "changed").unwrap();
        assert!(summary_of(&d, 10).is_err());
    }

    #[test]
    fn an_app_session_stays_limited_before_its_first_picture() {
        let d = temp("apps-empty");
        fs::write(d.join("apps"), "blender").unwrap();
        assert_eq!(apps_for(&[], &d).unwrap().unwrap(), ["blender"]);
        assert!(apps_for(&["--app", "firefox"], &d).is_err());
        // A damaged list is an error, never "the whole screen".
        fs::write(d.join("apps"), "").unwrap();
        assert!(apps_for(&[], &d).is_err());
    }

    #[test]
    fn a_session_keeps_the_apps_it_started_with() {
        let d = temp("apps");
        assert_eq!(
            apps_for(&["--app", "Blender"], &d).unwrap().unwrap(),
            ["blender"]
        );
        fake(2, &d, 10);
        fs::write(d.join("apps"), "blender").unwrap();
        // Carrying on without --app stays limited to the app.
        assert_eq!(apps_for(&[], &d).unwrap().unwrap(), ["blender"]);
        assert!(apps_for(&["--app", "firefox"], &d).is_err());
        fs::remove_file(d.join("apps")).unwrap();
        assert!(apps_for(&["--app", "blender"], &d).is_err());
    }
}
