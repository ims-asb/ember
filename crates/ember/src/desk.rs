// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! The two things Ember asks your computer about you, for `activity`: how long
//! ago the keyboard or mouse was last used, and which app is in front.
//!
//! This is the only file that asks. It can't see which key was pressed, where
//! the mouse is, a window's title or what is on the screen, and nothing here
//! needs a permission from the system.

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
/// computer, and on Linux only with a screen. Cheap enough for a hook.
pub fn possible() -> bool {
    !set("SSH_CONNECTION")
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

/// The bundle id in what `lsappinfo info -only bundleid` prints:
/// `"CFBundleIdentifier"="com.apple.Terminal"`.
#[cfg(any(target_os = "macos", test))]
fn bundle_id(text: &str) -> Option<String> {
    let (_, id) = text.split_once('=')?;
    let id = id.trim().trim_matches('"');
    (!id.is_empty() && !id.contains(['[', ' '])).then(|| id.to_string())
}

#[cfg(target_os = "macos")]
mod system {
    use std::process::{Command, Stdio};

    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn CGEventSourceSecondsSinceLastEventType(state: i32, event_type: u32) -> f64;
    }
    /// kCGEventSourceStateHIDSystemState: what the hardware did.
    const HARDWARE: i32 = 1;
    /// kCGAnyInputEventType.
    const ANY_INPUT: u32 = u32::MAX;

    pub fn idle_secs() -> Option<i64> {
        // SAFETY: takes two numbers and returns one.
        let secs = unsafe { CGEventSourceSecondsSinceLastEventType(HARDWARE, ANY_INPUT) };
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
        super::bundle_id(&lsappinfo(&["info", "-only", "bundleid", &front])?)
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

    #[link(name = "user32")]
    extern "system" {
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
        let mut name = [0u16; 1_024];
        let mut len = name.len() as u32;
        // SAFETY: every pointer is to a local that outlives the call, `len` is the
        // length of `name`, and the process handle is closed once.
        let ok = unsafe {
            let window = GetForegroundWindow();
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
        let path = String::from_utf16_lossy(name.get(..len as usize).filter(|_| ok != 0)?);
        path.rsplit('\\').next().map(str::to_string)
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
        let (x, root) = display()?;
        let name = x.intern_atom(true, b"_NET_ACTIVE_WINDOW").ok()?;
        let name = name.reply().ok()?.atom;
        let front = x.get_property(false, root, name, AtomEnum::WINDOW, 0, 1);
        let front = front.ok()?.reply().ok()?.value32()?.next()?;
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
}

#[cfg(test)]
mod tests {
    use super::*;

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
        println!("idle {idle:?}, front {front:?}");
        assert!(idle.is_none_or(|s| (0..=60 * 86_400).contains(&s)));
        assert!(front.is_none_or(|f| f == f.to_lowercase() && !f.contains(['/', '\\'])));
    }
}
