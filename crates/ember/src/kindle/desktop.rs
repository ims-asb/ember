// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Timelapses for the desktop app: start, pause and stop a recording, list the
//! ones on this computer, and open or delete them. A recording is a thread of
//! the app, so it can't outlive the app.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;

use serde::Serialize;

use super::*;

/// The recording this process is making, or the last one if it failed.
struct Recorder {
    name: String,
    /// Started on its own (`auto.rs`), not with the button.
    auto: bool,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<Result<i64, String>>>,
    error: Option<String>,
}

static RECORDER: Mutex<Option<Recorder>> = Mutex::new(None);

fn recorder() -> MutexGuard<'static, Option<Recorder>> {
    RECORDER.lock().unwrap_or_else(|e| e.into_inner())
}

/// What is being recorded right now, by this app or by a terminal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Status {
    pub name: String,
    pub frames: usize,
    /// Paused with this timelapse's own button.
    pub paused: bool,
    /// Paused because all of Ember is paused.
    pub ember_paused: bool,
    /// Started by this app, so this app can stop it.
    pub ours: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Live {
    pub recording: Option<Status>,
    /// Why the last recording stopped on its own.
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Session {
    pub name: String,
    /// Unix time of the first picture.
    pub started: i64,
    pub frames: usize,
    pub bytes: u64,
    pub recording: bool,
}

fn named(name: &str) -> Result<PathBuf, String> {
    session_dir(&["--name", name])
}

/// The names of the folders that hold timelapses.
fn names(root: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().into_string().ok())
        .collect()
}

/// Whether some process is recording this folder.
fn locked(dir: &Path) -> bool {
    being_recorded(dir, saved_every(dir).unwrap_or(10))
}

fn count_frames(dir: &Path) -> usize {
    fs::read_to_string(dir.join("log.jsonl")).map_or(0, |t| t.matches('\n').count())
}

fn status_of(data: &Path, name: &str, ours: bool) -> Status {
    let dir = data.join("kindle").join(name);
    Status {
        name: name.to_string(),
        frames: count_frames(&dir),
        paused: dir.join("paused").exists(),
        // A damaged pause file stops the recorder with its own error.
        ember_paused: crate::control::load(data).is_ok_and(|c| c.paused),
        ours,
    }
}

/// Collect the result of a recording thread that has ended.
fn reap(slot: &mut Option<Recorder>) {
    let Some(r) = slot else { return };
    if !r.thread.as_ref().is_some_and(JoinHandle::is_finished) {
        return;
    }
    r.error = match r.thread.take().map(JoinHandle::join) {
        Some(Ok(Err(e))) => Some(e),
        Some(Err(_)) => Some("the recording stopped unexpectedly".into()),
        _ => None,
    };
}

pub fn live() -> Result<Live, String> {
    let data = store::data_dir()?;
    let mut slot = recorder();
    reap(&mut slot);
    if let Some(r) = slot.as_ref().filter(|r| r.thread.is_some()) {
        return Ok(Live {
            recording: Some(status_of(&data, &r.name, true)),
            error: None,
        });
    }
    let error = slot.as_ref().and_then(|r| r.error.clone());
    let root = data.join("kindle");
    let other = names(&root)
        .into_iter()
        .find(|n| locked(&root.join(n)))
        .map(|n| status_of(&data, &n, false));
    Ok(Live {
        recording: other,
        error,
    })
}

/// Start a new timelapse of the whole screen, a picture every `every` seconds.
/// Returns its name once the first picture is safely saved, so a computer that
/// can't take one says so now and not after an hour.
pub fn start(every: i64) -> Result<String, String> {
    start_named(store::data_dir()?, "app", every, Box::new(grab_screen))
}

pub(super) type BoxedGrab = Box<dyn FnMut(&Path) -> Result<(), String> + Send>;

/// What this computer is recording, as far as `auto.rs` cares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Recording {
    None,
    /// One this app started on its own.
    Auto {
        paused: bool,
    },
    /// One you started, here or in a terminal.
    Other,
}

pub(super) fn recording(data: &Path) -> Recording {
    let mut slot = recorder();
    reap(&mut slot);
    if let Some(r) = slot.as_ref().filter(|r| r.thread.is_some()) {
        return if r.auto {
            Recording::Auto {
                paused: data.join("kindle").join(&r.name).join("paused").exists(),
            }
        } else {
            Recording::Other
        };
    }
    let root = data.join("kindle");
    if names(&root).iter().any(|n| locked(&root.join(n))) {
        Recording::Other
    } else {
        Recording::None
    }
}

/// `prefix` starts the timelapse's name: `auto` for one that started on its own.
pub(super) fn start_named(
    data: PathBuf,
    prefix: &str,
    every: i64,
    mut grab: BoxedGrab,
) -> Result<String, String> {
    if !(1..=3600).contains(&every) {
        return Err("the time between pictures must be from 1 second to 1 hour".into());
    }
    let mut slot = recorder();
    reap(&mut slot);
    if slot.as_ref().is_some_and(|r| r.thread.is_some()) {
        return Err("a timelapse is already recording".into());
    }
    let now = store::now();
    let (name, dir) = (0..100)
        .map(|i| match i {
            0 => format!("{prefix}-{now}"),
            _ => format!("{prefix}-{now}-{i}"),
        })
        .map(|n| {
            let dir = data.join("kindle").join(&n);
            (n, dir)
        })
        .find(|(_, d)| !d.exists())
        .ok_or("could not name a new timelapse")?;
    let mut first = || {
        private_dirs(&dir.join("frames"))?;
        let lock = Lock::take(&dir, every)?;
        fs::write(dir.join("every"), every.to_string()).map_err(|e| e.to_string())?;
        // Paused Ember means no pictures at all, the first one included.
        let taken = !paused_in(&dir, &data)?;
        if taken {
            capture_one(&dir, now, &mut *grab)?;
        }
        Ok((lock, i64::from(taken)))
    };
    let (lock, taken) = match first() {
        Ok(got) => got,
        Err(e) => {
            let _ = fs::remove_dir_all(&dir);
            return Err(e);
        }
    };
    let stop = Arc::new(AtomicBool::new(false));
    let (flag, folder) = (stop.clone(), dir);
    let thread = std::thread::spawn(move || {
        // The first picture is taken; wait one interval before the next.
        for _ in 0..every {
            if flag.load(Ordering::Relaxed) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
            lock.touch();
        }
        let mut quiet = |_: &str| {};
        let done = record_loop(
            &data, &folder, every, None, taken, &flag, &lock, &mut *grab, None, &mut quiet,
        );
        drop(lock);
        // Paused the whole time: there is nothing to keep, and no list shows it.
        if count_frames(&folder) == 0 {
            let _ = fs::remove_dir_all(&folder);
        }
        done
    });
    *slot = Some(Recorder {
        name: name.clone(),
        auto: prefix == "auto",
        stop,
        thread: Some(thread),
        error: None,
    });
    Ok(name)
}

/// Stop this app's recording and wait for it to finish its last picture. Until
/// then it is still this app's recording, so [`live`] keeps finding it here.
pub fn stop() {
    let ours = match recorder().as_ref() {
        Some(r) => r.stop.clone(),
        None => return,
    };
    ours.store(true, Ordering::Relaxed);
    loop {
        let mut slot = recorder();
        match slot.as_ref() {
            Some(r) if Arc::ptr_eq(&r.stop, &ours) => {
                if r.thread.as_ref().is_none_or(JoinHandle::is_finished) {
                    *slot = None;
                    return;
                }
            }
            _ => return,
        }
        drop(slot);
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

pub fn set_session_paused(name: &str, on: bool) -> Result<(), String> {
    let dir = named(name)?;
    let flag = dir.join("paused");
    if on {
        fs::write(&flag, b"").map_err(|e| format!("cannot pause: {e}"))
    } else if flag.exists() {
        fs::remove_file(&flag).map_err(|e| format!("cannot resume: {e}"))
    } else {
        Ok(())
    }
}

fn folder_bytes(dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|e| match e.metadata() {
            Ok(m) if m.is_dir() => folder_bytes(&e.path()),
            Ok(m) => m.len(),
            Err(_) => 0,
        })
        .sum()
}

pub(super) fn sessions_in(root: &Path) -> Vec<Session> {
    let mut all: Vec<Session> = names(root)
        .into_iter()
        .filter_map(|name| {
            let dir = root.join(&name);
            let log = fs::read_to_string(dir.join("log.jsonl")).ok()?;
            let first: Frame = serde_json::from_str(log.lines().next()?).ok()?;
            Some(Session {
                started: first.t,
                frames: log.matches('\n').count(),
                bytes: folder_bytes(&dir),
                recording: locked(&dir),
                name,
            })
        })
        .collect();
    all.sort_by(|a, b| (b.started, &b.name).cmp(&(a.started, &a.name)));
    all
}

/// Every timelapse on this computer, newest first.
pub fn sessions() -> Result<Vec<Session>, String> {
    Ok(sessions_in(&store::data_dir()?.join("kindle")))
}

/// Open the playback page: it needs no `ffmpeg`.
pub fn watch(name: &str) -> Result<(), String> {
    review_cmd(&["--name", name])?;
    crate::sync::open_in_browser(&named(name)?.join("review.html").to_string_lossy());
    Ok(())
}

/// Make the video with `ffmpeg` and open it.
pub fn video(name: &str) -> Result<(), String> {
    let dir = named(name)?;
    if locked(&dir) {
        return Err("stop the recording first".into());
    }
    stitch_cmd(&["--name", name])?;
    crate::sync::open_in_browser(&dir.join("timelapse.mp4").to_string_lossy());
    Ok(())
}

pub fn open_folder(name: &str) -> Result<(), String> {
    crate::sync::open_in_browser(&named(name)?.to_string_lossy());
    Ok(())
}

/// Remove a timelapse and all its pictures.
pub fn delete(name: &str) -> Result<(), String> {
    let dir = named(name)?;
    if locked(&dir) {
        return Err("stop the recording first".into());
    }
    fs::remove_dir_all(&dir).map_err(|e| format!("cannot delete it: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake() -> BoxedGrab {
        Box::new(|p| fs::write(p, b"picture").map_err(|e| e.to_string()))
    }

    // One test, because the recorder is shared by the whole process.
    #[test]
    fn a_recording_starts_pauses_stops_and_is_listed() {
        let data = std::env::temp_dir().join(format!("ember-kindle-app-{}", std::process::id()));
        let _ = fs::remove_dir_all(&data);
        let root = data.join("kindle");
        let start = |grab| start_named(data.clone(), "app", 1, grab);

        // A computer that can't take a picture says so and leaves nothing.
        let broken: BoxedGrab = Box::new(|_| Err("no screen".into()));
        assert_eq!(start(broken), Err("no screen".into()));
        assert!(sessions_in(&root).is_empty());

        let name = start(fake()).unwrap();
        assert!(start(fake()).is_err(), "only one at a time");
        let list = sessions_in(&root);
        assert!(list[0].recording && list[0].frames >= 1);
        assert_eq!(list[0].name, name);

        // Pausing stops new pictures.
        let dir = root.join(&name);
        fs::write(dir.join("paused"), b"").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1500));
        let held = count_frames(&dir);
        std::thread::sleep(std::time::Duration::from_millis(2000));
        assert_eq!(count_frames(&dir), held);
        assert!(status_of(&data, &name, true).paused);

        assert_eq!(recording(&data), Recording::Other);
        stop();
        let list = sessions_in(&root);
        assert_eq!(list.len(), 1);
        assert!(!list[0].recording && list[0].bytes > 0);
        assert!(!dir.join("record.lock").exists());
        assert_eq!(recording(&data), Recording::None);

        // One that started on its own is told apart.
        let name = start_named(data.clone(), "auto", 1, fake()).unwrap();
        assert!(name.starts_with("auto-"));
        assert_eq!(recording(&data), Recording::Auto { paused: false });
        fs::write(root.join(&name).join("paused"), b"").unwrap();
        assert_eq!(recording(&data), Recording::Auto { paused: true });
        stop();

        // While the last picture is still being taken, it is still ours to stop.
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let mut n = 0;
        let slow: BoxedGrab = Box::new(move |p| {
            n += 1;
            if n > 1 {
                let _ = wait.recv();
            }
            fs::write(p, b"picture").map_err(|e| e.to_string())
        });
        let name = start(slow).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1500));
        let stopping = std::thread::spawn(stop);
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(!stopping.is_finished());
        assert!(recorder()
            .as_ref()
            .is_some_and(|r| r.name == name && r.thread.is_some()));
        go.send(()).unwrap();
        stopping.join().unwrap();
        assert!(recorder().is_none());

        // Paused from start to stop leaves nothing behind.
        let before = names(&root).len();
        crate::control::set_paused(&data, true).unwrap();
        start(fake()).unwrap();
        assert_eq!(names(&root).len(), before + 1);
        stop();
        assert_eq!(names(&root).len(), before);

        // Nor does one that can't tell whether Ember is paused.
        fs::write(data.join("control.json"), "{oops").unwrap();
        assert!(start(fake()).is_err());
        assert_eq!(names(&root).len(), before);
        let _ = fs::remove_dir_all(&data);
    }
}
