// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! What Ember asks your computer about you, for `activity`: how long ago the
//! keyboard or mouse was last used, which app is in front, which one the mouse is
//! over, and where the program in front is stored (for Python, Node and the like,
//! also which file it was told to run).
//!
//! This is the only file that asks. It can't see which key was pressed and doesn't
//! keep where the mouse is, it can't see a window's title or what is on the screen, and
//! nothing here needs a permission from the system. Pictures for timelapses are taken in
//! `window_shot.rs`.

use std::path::{Path, PathBuf};

#[cfg(target_os = "linux")]
#[path = "desk_wayland.rs"]
mod wayland;

/// Whether this computer can answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Support {
    Yes,
    /// GNOME on Wayland, until Ember's extension is in (`ember auto on activity`).
    NeedsGnomeExtension,
    No,
}

/// What can be told without asking the desktop: not in a shell on another
/// computer, and on Linux only with a screen. Not in WSL either: the keyboard and
/// nearly every window belong to Windows, where Ember can look. Cheap enough for
/// a hook.
pub fn possible() -> bool {
    !set("SSH_CONNECTION")
        && !crate::wsl_link::inside()
        && (cfg!(any(windows, target_os = "macos"))
            || cfg!(target_os = "linux") && (set("DISPLAY") || set("WAYLAND_DISPLAY")))
}

/// Not in a shell on another computer, and on Wayland only where the desktop
/// has a way to say (`desk_wayland.rs`). Asking a Wayland desktop can hang if
/// it does, so hooks use [`possible`].
pub fn support() -> Support {
    if !possible() {
        return Support::No;
    }
    if cfg!(any(windows, target_os = "macos")) {
        return Support::Yes;
    }
    #[cfg(target_os = "linux")]
    if set("WAYLAND_DISPLAY") {
        return wayland::support();
    }
    Support::Yes
}

pub fn supported() -> bool {
    support() == Support::Yes
}

fn set(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| !v.is_empty())
}

/// Seconds since the keyboard or mouse was last used.
pub fn idle_secs() -> Option<i64> {
    #[cfg(target_os = "linux")]
    if set("WAYLAND_DISPLAY") {
        return wayland::idle_secs().filter(|s| *s >= 0);
    }
    system::idle_secs().filter(|s| *s >= 0)
}

/// Seconds since anything was typed or clicked, also by a program that does it for
/// you (dictation, screen sharing). For a hook: nothing on Wayland, where asking can
/// hang.
pub fn untouched_secs() -> Option<i64> {
    if !possible() || cfg!(target_os = "linux") && set("WAYLAND_DISPLAY") {
        return None;
    }
    #[cfg(target_os = "macos")]
    return system::untouched_secs().filter(|s| *s >= 0);
    #[cfg(not(target_os = "macos"))]
    idle_secs()
}

/// The app in front, in lower case: its bundle id on a Mac
/// (`com.apple.terminal`), its program on Windows (`code.exe`), its window
/// class or app id on Linux (`gnome-terminal-server`).
pub fn front_app() -> Option<String> {
    let app = || {
        #[cfg(target_os = "linux")]
        if set("WAYLAND_DISPLAY") {
            return wayland::front_app();
        }
        system::front_app()
    };
    app()
        .map(|a| a.trim().to_lowercase())
        .filter(|a| !a.is_empty())
}

/// What the program in front runs: its own file and, for a language runtime (Python,
/// Node, Godot and so on), the file it was told to run, read from its command line.
/// Empty where the desktop doesn't say (Wayland). Only compared with your project
/// folders, never kept.
pub fn front_program() -> Vec<PathBuf> {
    #[cfg(target_os = "linux")]
    if set("WAYLAND_DISPLAY") {
        return Vec::new();
    }
    system::front_program()
        .map(program_paths)
        .unwrap_or_default()
}

struct Running {
    exe: PathBuf,
    args: Vec<String>,
    cwd: Option<PathBuf>,
}

/// Programs that run other files, so their own path says nothing about the project.
/// Only their command line is read.
fn is_runtime(exe: &Path) -> bool {
    let name = exe.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let name = name.to_lowercase();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    ["python", "godot"].iter().any(|p| name.starts_with(p))
        || [
            "node", "java", "javaw", "love", "ruby", "electron", "dotnet", "mono", "deno", "bun",
        ]
        .contains(&name)
}

/// The working folder alone says nothing: a video player started from your project
/// has it too.
fn program_paths(program: Running) -> Vec<PathBuf> {
    let runtime = is_runtime(&program.exe);
    let mut paths: Vec<PathBuf> = program.exe.canonicalize().into_iter().collect();
    if let (true, Some(cwd)) = (runtime, program.cwd) {
        // Only the first file it names: a later one, such as a folder of assets,
        // may be in a project by chance.
        let mut named = program.args.iter().filter(|a| !a.starts_with('-'));
        paths.extend(named.find_map(|a| cwd.join(a).canonicalize().ok()));
    }
    paths
}

/// Call when done asking, so nothing is left behind in the desktop.
pub fn close() {
    #[cfg(target_os = "linux")]
    wayland::close();
}

/// Put Ember's extension into GNOME. It starts after the next login.
pub fn install_gnome_extension() -> Result<(), String> {
    #[cfg(target_os = "linux")]
    return wayland::install_extension();
    #[cfg(not(target_os = "linux"))]
    Err("there is no GNOME here".into())
}

pub fn has_gnome_extension() -> bool {
    #[cfg(target_os = "linux")]
    return wayland::has_extension();
    #[cfg(not(target_os = "linux"))]
    false
}

/// Take it out again. Returns whether it was there.
pub fn remove_gnome_extension() -> bool {
    #[cfg(target_os = "linux")]
    return wayland::remove_extension();
    #[cfg(not(target_os = "linux"))]
    false
}

/// The window in front and the app it belongs to, for a picture of only that window.
#[cfg(target_os = "macos")]
pub(crate) fn front_window() -> Option<(u32, String)> {
    system::front_window()
}
#[cfg(windows)]
pub(crate) fn front_window() -> Option<(usize, String)> {
    system::front_window()
}
/// With every name the program goes by. Not for Wayland.
#[cfg(target_os = "linux")]
pub(crate) fn front_window() -> Option<(u32, Vec<String>)> {
    system::front_names()
}

#[cfg(target_os = "linux")]
pub(crate) use wayland::shot as wayland_shot;

/// The app whose window is under the mouse, named like [`front_app`] does.
pub fn app_under_mouse() -> Option<String> {
    // Wayland tells no program where the mouse is, and XWayland's answer would
    // only be about its own windows.
    #[cfg(target_os = "linux")]
    if set("WAYLAND_DISPLAY") {
        return None;
    }
    system::app_under_mouse()
        .map(|a| a.trim().to_lowercase())
        .filter(|a| !a.is_empty())
}

/// The bundle id in what `lsappinfo info -only bundleid` prints:
/// `"CFBundleIdentifier"="com.apple.Terminal"`.
#[cfg(any(target_os = "macos", test))]
fn bundle_id(text: &str) -> Option<String> {
    let (_, id) = text.split_once('=')?;
    let id = id.trim().trim_matches('"');
    (!id.is_empty() && !id.contains(['[', ' '])).then(|| id.to_string())
}

/// The bundle id, or a stand-in for a program that has none, such as a game run
/// straight from its file (`cargo run`). Without one it could never be in front.
#[cfg(any(target_os = "macos", test))]
fn app_name(text: &str) -> Option<String> {
    bundle_id(text).or_else(|| text.contains("[ NULL ]").then(|| "no-bundle-id".into()))
}

#[cfg(target_os = "macos")]
mod system {
    use std::ffi::c_void;
    use std::process::{Command, Stdio};

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Point {
        x: f64,
        y: f64,
    }
    #[repr(C)]
    #[derive(Default)]
    struct Rect {
        origin: Point,
        size: Point,
    }

    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn CGEventSourceSecondsSinceLastEventType(state: i32, event_type: u32) -> f64;
        fn CGEventCreate(source: *const c_void) -> *const c_void;
        fn CGEventGetLocation(event: *const c_void) -> Point;
        fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> *const c_void;
        fn CGRectMakeWithDictionaryRepresentation(dict: *const c_void, rect: *mut Rect) -> bool;
        static kCGWindowNumber: *const c_void;
        static kCGWindowOwnerPID: *const c_void;
        static kCGWindowLayer: *const c_void;
        static kCGWindowBounds: *const c_void;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRelease(object: *const c_void);
        fn CFArrayGetCount(array: *const c_void) -> isize;
        fn CFArrayGetValueAtIndex(array: *const c_void, index: isize) -> *const c_void;
        fn CFDictionaryGetValue(dict: *const c_void, key: *const c_void) -> *const c_void;
        fn CFNumberGetValue(number: *const c_void, kind: isize, value: *mut i64) -> u8;
    }
    /// kCGWindowListOptionOnScreenOnly and kCGWindowListExcludeDesktopElements.
    const ON_SCREEN: u32 = 1 | 16;
    /// kCFNumberSInt64Type.
    const INT64: isize = 4;
    /// kCGEventSourceStateHIDSystemState: what the hardware did.
    const HARDWARE: i32 = 1;
    /// kCGEventSourceStateCombinedSessionState: that, and what programs posted.
    const SESSION: i32 = 0;
    /// kCGAnyInputEventType.
    const ANY_INPUT: u32 = u32::MAX;

    pub fn idle_secs() -> Option<i64> {
        since_input(HARDWARE)
    }

    pub fn untouched_secs() -> Option<i64> {
        Some(since_input(HARDWARE)?.min(since_input(SESSION)?))
    }

    fn since_input(state: i32) -> Option<i64> {
        // SAFETY: takes two numbers and returns one.
        let secs = unsafe { CGEventSourceSecondsSinceLastEventType(state, ANY_INPUT) };
        secs.is_finite().then_some(secs as i64)
    }

    fn lsappinfo(args: &[&str]) -> Option<String> {
        let out = Command::new("/usr/bin/lsappinfo")
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    pub fn front_app() -> Option<String> {
        let front = lsappinfo(&["front"]).filter(|a| !a.is_empty())?;
        super::app_name(&lsappinfo(&["info", "-only", "bundleid", &front])?)
    }

    fn output(program: &str, args: &[&str]) -> Option<String> {
        let out = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    pub(super) fn front_program() -> Option<super::Running> {
        let front = lsappinfo(&["front"]).filter(|a| !a.is_empty())?;
        let info = lsappinfo(&["info", "-only", "pid", &front])?;
        let pid = info
            .split_once('=')?
            .1
            .trim()
            .parse::<u32>()
            .ok()?
            .to_string();
        // macOS gives the program's whole path here.
        let exe = output("/bin/ps", &["-o", "comm=", "-p", &pid]).filter(|p| !p.is_empty())?;
        let mut program = super::Running {
            exe: exe.clone().into(),
            args: Vec::new(),
            cwd: None,
        };
        if super::is_runtime(&program.exe) {
            // Words split at spaces, so a file with a space in its name is missed.
            let args = output("/bin/ps", &["-o", "args=", "-p", &pid]).unwrap_or_default();
            let args = args.strip_prefix(&exe).unwrap_or(&args);
            program.args = args.split_whitespace().map(str::to_string).collect();
            program.cwd = output("/usr/sbin/lsof", &["-a", "-p", &pid, "-d", "cwd", "-Fn"])
                .and_then(|out| {
                    out.lines()
                        .find_map(|l| l.strip_prefix('n'))
                        .map(Into::into)
                });
        }
        Some(program)
    }

    struct OnScreen {
        id: i64,
        pid: i64,
        at: Rect,
    }

    /// The apps' windows on the screen, from front to back. Asking for these numbers
    /// needs no permission (window titles would).
    fn windows() -> Vec<OnScreen> {
        // SAFETY: the list is checked and released once. What is read from it belongs to
        // it and is not used after that.
        unsafe {
            let windows = CGWindowListCopyWindowInfo(ON_SCREEN, 0);
            if windows.is_null() {
                return Vec::new();
            }
            let number = |of: *const c_void, key: *const c_void| {
                let (value, mut out) = (CFDictionaryGetValue(of, key), 0);
                let ok = !value.is_null() && CFNumberGetValue(value, INT64, &mut out) != 0;
                ok.then_some(out)
            };
            let all = (0..CFArrayGetCount(windows)).filter_map(|i| {
                let window = CFArrayGetValueAtIndex(windows, i);
                let bounds = CFDictionaryGetValue(window, kCGWindowBounds);
                let mut at = Rect::default();
                // Layer 0 is where apps' windows are: not the menu bar or the Dock.
                let apps = number(window, kCGWindowLayer) == Some(0)
                    && !bounds.is_null()
                    && CGRectMakeWithDictionaryRepresentation(bounds, &mut at);
                apps.then_some(OnScreen {
                    id: number(window, kCGWindowNumber)?,
                    pid: number(window, kCGWindowOwnerPID)?,
                    at,
                })
            });
            let all = all.collect();
            CFRelease(windows);
            all
        }
    }

    /// The process whose window is under the mouse.
    fn pid_under_mouse() -> Option<i64> {
        // SAFETY: the object made here is checked and released once.
        let mouse = unsafe {
            let event = CGEventCreate(std::ptr::null());
            if event.is_null() {
                return None;
            }
            let mouse = CGEventGetLocation(event);
            CFRelease(event);
            mouse
        };
        let under = |w: &OnScreen| {
            let at = &w.at;
            (at.origin.x..at.origin.x + at.size.x).contains(&mouse.x)
                && (at.origin.y..at.origin.y + at.size.y).contains(&mouse.y)
        };
        windows().into_iter().find(under).map(|w| w.pid)
    }

    /// The frontmost window of the app in front that is big enough to work in.
    pub fn front_window() -> Option<(u32, String)> {
        let front = lsappinfo(&["front"]).filter(|a| !a.is_empty())?;
        let info = lsappinfo(&["info", "-only", "pid", &front])?;
        let pid: i64 = info.split_once('=')?.1.trim().parse().ok()?;
        let app = super::app_name(&lsappinfo(&["info", "-only", "bundleid", &front])?)?;
        let fits = |w: &OnScreen| w.pid == pid && w.at.size.x >= 100.0 && w.at.size.y >= 100.0;
        let id = windows().into_iter().find(fits)?.id;
        Some((u32::try_from(id).ok()?, app.to_lowercase()))
    }

    pub fn app_under_mouse() -> Option<String> {
        let app = lsappinfo(&["find", &format!("pid={}", pid_under_mouse()?)])?;
        let app = Some(app).filter(|a| !a.is_empty())?;
        super::app_name(&lsappinfo(&["info", "-only", "bundleid", &app])?)
    }
}

#[cfg(windows)]
mod system {
    use std::ffi::c_void;

    #[repr(C)]
    struct LastInputInfo {
        size: u32,
        time: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[link(name = "user32")]
    extern "system" {
        fn GetCursorPos(point: *mut Point) -> i32;
        fn WindowFromPoint(point: Point) -> *mut c_void;
        fn GetAncestor(window: *mut c_void, flags: u32) -> *mut c_void;
        fn GetLastInputInfo(info: *mut LastInputInfo) -> i32;
        fn GetForegroundWindow() -> *mut c_void;
        fn GetWindowThreadProcessId(window: *mut c_void, pid: *mut u32) -> u32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetTickCount() -> u32;
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn QueryFullProcessImageNameW(
            process: *mut c_void,
            flags: u32,
            name: *mut u16,
            len: *mut u32,
        ) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }
    /// GA_ROOT: the whole window, not the button in it.
    const ROOT: u32 = 2;
    /// PROCESS_QUERY_LIMITED_INFORMATION.
    const NAME_ONLY: u32 = 0x1000;

    pub fn idle_secs() -> Option<i64> {
        let mut info = LastInputInfo { size: 8, time: 0 };
        // SAFETY: `info` is a LASTINPUTINFO with its size filled in.
        if unsafe { GetLastInputInfo(&mut info) } == 0 {
            return None;
        }
        // SAFETY: takes nothing. Both count milliseconds and wrap together.
        let now = unsafe { GetTickCount() };
        Some(i64::from(now.wrapping_sub(info.time) / 1_000))
    }

    pub fn front_app() -> Option<String> {
        // SAFETY: takes nothing.
        program(unsafe { GetForegroundWindow() })
    }

    pub fn front_window() -> Option<(usize, String)> {
        // SAFETY: takes nothing.
        let window = unsafe { GetForegroundWindow() };
        Some((window as usize, program(window)?.to_lowercase()))
    }

    pub fn app_under_mouse() -> Option<String> {
        let mut at = Point { x: 0, y: 0 };
        // SAFETY: `at` outlives the call, and a window that is gone gives null.
        program(unsafe {
            if GetCursorPos(&mut at) == 0 {
                return None;
            }
            GetAncestor(WindowFromPoint(at), ROOT)
        })
    }

    pub(super) fn front_program() -> Option<super::Running> {
        // SAFETY: takes nothing. Windows gives no easy way to another program's
        // command line, so only its own file is known.
        let path = program_path(unsafe { GetForegroundWindow() })?;
        Some(super::Running {
            exe: path.into(),
            args: Vec::new(),
            cwd: None,
        })
    }

    /// The program a window belongs to.
    fn program(window: *mut c_void) -> Option<String> {
        let path = program_path(window)?;
        path.rsplit('\\').next().map(str::to_string)
    }

    fn program_path(window: *mut c_void) -> Option<String> {
        let mut name = [0u16; 1_024];
        let mut len = name.len() as u32;
        // SAFETY: every pointer is to a local that outlives the call, `len` is the
        // length of `name`, and the process handle is closed once.
        let ok = unsafe {
            if window.is_null() {
                return None;
            }
            let mut pid = 0;
            GetWindowThreadProcessId(window, &mut pid);
            let process = OpenProcess(NAME_ONLY, 0, pid);
            if process.is_null() {
                return None;
            }
            let ok = QueryFullProcessImageNameW(process, 0, name.as_mut_ptr(), &mut len);
            CloseHandle(process);
            ok
        };
        let path = name.get(..len as usize).filter(|_| ok != 0)?;
        Some(String::from_utf16_lossy(path))
    }
}

#[cfg(target_os = "linux")]
mod system {
    use x11rb::connection::Connection;
    use x11rb::protocol::screensaver::ConnectionExt as _;
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, Window};
    use x11rb::rust_connection::RustConnection;

    fn display() -> Option<(RustConnection, Window)> {
        let (x, screen) = x11rb::connect(None).ok()?;
        let root = x.setup().roots.get(screen)?.root;
        Some((x, root))
    }

    pub fn idle_secs() -> Option<i64> {
        let (x, root) = display()?;
        let info = x.screensaver_query_info(root).ok()?.reply().ok()?;
        Some(i64::from(info.ms_since_user_input) / 1_000)
    }

    pub fn front_app() -> Option<String> {
        let (x, front) = front_window()?;
        class_of(&x, front)
    }

    fn front_window() -> Option<(RustConnection, Window)> {
        let (x, root) = display()?;
        let name = x.intern_atom(true, b"_NET_ACTIVE_WINDOW").ok()?;
        let name = name.reply().ok()?.atom;
        let front = x.get_property(false, root, name, AtomEnum::WINDOW, 0, 1);
        let front = front.ok()?.reply().ok()?.value32()?.next()?;
        Some((x, front))
    }

    /// The window in front with its two class names and its program's name.
    pub fn front_names() -> Option<(u32, Vec<String>)> {
        let (x, front) = front_window().filter(|(_, w)| *w != 0)?;
        let class = x.get_property(false, front, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 256);
        let class = class.ok()?.reply().ok()?.value;
        let mut names: Vec<String> = class
            .split(|b| *b == 0)
            .filter(|n| !n.is_empty())
            .map(|n| String::from_utf8_lossy(n).into_owned())
            .collect();
        let name = x.intern_atom(true, b"_NET_WM_PID").ok()?;
        let name = name.reply().ok()?.atom;
        let pid = x.get_property(false, front, name, AtomEnum::CARDINAL, 0, 1);
        let pid = pid.ok().and_then(|p| p.reply().ok());
        if let Some(pid) = pid.and_then(|p| p.value32()?.next()) {
            let program = std::fs::read_to_string(format!("/proc/{pid}/comm"));
            names.extend(program.map(|p| p.trim().to_string()));
        }
        Some((front, names))
    }

    pub(super) fn front_program() -> Option<super::Running> {
        let (x, front) = front_window()?;
        let name = x.intern_atom(true, b"_NET_WM_PID").ok()?;
        let name = name.reply().ok()?.atom;
        let pid = x.get_property(false, front, name, AtomEnum::CARDINAL, 0, 1);
        let pid = pid.ok()?.reply().ok()?.value32()?.next()?;
        let of = |what: &str| format!("/proc/{pid}/{what}");
        let mut program = super::Running {
            exe: std::fs::read_link(of("exe")).ok()?,
            args: Vec::new(),
            cwd: None,
        };
        if super::is_runtime(&program.exe) {
            let line = std::fs::read(of("cmdline")).unwrap_or_default();
            let args = line.split(|b| *b == 0).skip(1).filter(|a| !a.is_empty());
            program.args = args
                .map(|a| String::from_utf8_lossy(a).into_owned())
                .collect();
            program.cwd = std::fs::read_link(of("cwd")).ok();
        }
        Some(program)
    }

    /// The window manager puts windows inside its own, so this goes down from the
    /// screen to the first window that says which app it is.
    pub fn app_under_mouse() -> Option<String> {
        let (x, mut window) = display()?;
        for _ in 0..16 {
            window = x.query_pointer(window).ok()?.reply().ok()?.child;
            if window == x11rb::NONE {
                return None;
            }
            if let Some(class) = class_of(&x, window) {
                return Some(class);
            }
        }
        None
    }

    fn class_of(x: &RustConnection, front: Window) -> Option<String> {
        let class = x.get_property(false, front, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 256);
        // Two names, each ending in a zero byte: this window's, then its class.
        let names = class.ok()?.reply().ok()?.value;
        let class = names.split(|b| *b == 0).nth(1)?;
        Some(String::from_utf8_lossy(class).into_owned())
    }
}

#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
mod system {
    pub fn idle_secs() -> Option<i64> {
        None
    }
    pub fn front_app() -> Option<String> {
        None
    }
    pub fn app_under_mouse() -> Option<String> {
        None
    }
    pub(super) fn front_program() -> Option<super::Running> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_runtimes_project_is_what_its_command_line_names() {
        let dir = std::env::temp_dir().join(format!("ember-program-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for f in ["python3", "vlc", "main.py", "assets"] {
            std::fs::write(dir.join(f), "").unwrap();
        }
        let dir = dir.canonicalize().unwrap();
        let paths = |exe: &str| {
            program_paths(Running {
                exe: dir.join(exe),
                args: ["-u", "gone.py", "main.py", "assets"]
                    .map(String::from)
                    .into(),
                cwd: Some(dir.clone()),
            })
        };
        assert_eq!(paths("python3"), [dir.join("python3"), dir.join("main.py")]);
        // Anything else is only its own file, wherever it was started and on what.
        assert_eq!(paths("vlc"), [dir.join("vlc")]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_macs_bundle_id_is_read() {
        let id = |t| bundle_id(t);
        assert_eq!(
            id("\"CFBundleIdentifier\"=\"com.apple.Terminal\"\n").as_deref(),
            Some("com.apple.Terminal")
        );
        for none in ["", "\"CFBundleIdentifier\"=[ NULL ] ", "x=\"\"", "nothing"] {
            assert_eq!(id(none), None, "{none:?}");
        }
        let unbundled = app_name("\"CFBundleIdentifier\"=[ NULL ] ");
        assert_eq!(unbundled.as_deref(), Some("no-bundle-id"));
        assert_eq!(app_name("nothing"), None);
    }

    /// Asks the real system. A test machine may have no screen, so this only
    /// says that what comes back makes sense.
    #[test]
    fn the_real_answers_make_sense() {
        if !supported() {
            return;
        }
        let idle = idle_secs();
        let front = front_app();
        let over = app_under_mouse();
        println!("idle {idle:?}, front {front:?}, mouse over {over:?}");
        assert!(idle.is_none_or(|s| (0..=60 * 86_400).contains(&s)));
        for app in [front, over].into_iter().flatten() {
            assert!(
                app == app.to_lowercase() && !app.contains(['/', '\\']),
                "{app}"
            );
        }
    }
}
