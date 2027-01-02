// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Starting with the computer: drawing in Krita or coding by hand fires no AI tool
//! hook, so nothing else would start the watcher. The same goes for the program
//! behind `ember wakatime on`.
//!
//! Added when the first art app is chosen, once you were told that hand coding
//! counts, or by `ember wakatime on`, and removed when none of them needs it
//! ([`is_needed`]). It is one per-user entry, no administrator needed:
//! a LaunchAgent on a Mac, a file in `autostart` on Linux, a `Run` value on
//! Windows.

use std::path::{Path, PathBuf};

use crate::control::Control;
use crate::{activity, relay, wsl};

/// What the entry runs: `ember apps start`, which starts the watcher in the
/// background and returns at once.
const ARGS: [&str; 2] = ["apps", "start"];
const LABEL: &str = "com.hackclub.ember.apps";
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "Ember";

/// Whether anything still has to start with the computer. Ask this before
/// [`remove`]: the entry is shared.
pub(crate) fn is_needed(dir: &Path, c: &Control) -> bool {
    activity::needs_no_ai(c) || relay::is_wanted(dir) || wsl::any(dir)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Mac,
    Linux,
    Windows,
}

pub fn current_os() -> Os {
    if cfg!(target_os = "macos") {
        Os::Mac
    } else if cfg!(windows) {
        Os::Windows
    } else {
        Os::Linux
    }
}

/// The file the entry lives in. None on Windows, which uses the registry.
fn file(os: Os, home: &Path, config_home: Option<&Path>) -> Option<PathBuf> {
    match os {
        Os::Mac => Some(
            home.join("Library/LaunchAgents")
                .join(format!("{LABEL}.plist")),
        ),
        Os::Linux => Some(
            config_home
                .filter(|p| p.is_absolute())
                .map(Path::to_path_buf)
                .unwrap_or_else(|| home.join(".config"))
                .join("autostart/ember-apps.desktop"),
        ),
        Os::Windows => None,
    }
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// One argument of a desktop entry's `Exec` line, quoted as its spec asks.
fn desktop_quote(arg: &str) -> String {
    let mut out = String::from("\"");
    for c in arg.chars() {
        match c {
            '"' | '`' | '$' | '\\' => {
                // Escaped once for the quoted argument, and the backslash once
                // more because the whole value is a string.
                out.push_str("\\\\");
                if c == '\\' {
                    out.push_str("\\\\");
                } else {
                    out.push(c);
                }
            }
            '%' => out.push_str("%%"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn contents(os: Os, exe: &str) -> String {
    match os {
        Os::Mac => {
            let args: String = std::iter::once(exe)
                .chain(ARGS)
                .map(|a| format!("    <string>{}</string>\n", xml(a)))
                .collect();
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
                 <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
                 <plist version=\"1.0\">\n<dict>\n\
                 \x20 <key>Label</key><string>{LABEL}</string>\n\
                 \x20 <key>ProgramArguments</key>\n  <array>\n{args}  </array>\n\
                 \x20 <key>RunAtLoad</key><true/>\n\
                 \x20 <key>AbandonProcessGroup</key><true/>\n\
                 </dict>\n</plist>\n"
            )
        }
        Os::Linux => format!(
            "[Desktop Entry]\nType=Application\nName=Ember\n\
             Comment=Count the time you code by hand or work in art apps you chose\n\
             Exec={} {}\nNoDisplay=true\n",
            desktop_quote(exe),
            ARGS.join(" ")
        ),
        // The value of the Run key, not a file.
        Os::Windows => format!("\"{exe}\" {}", ARGS.join(" ")),
    }
}

/// The Ember that an entry made by [`contents`] starts.
fn program_in(os: Os, text: &str) -> Option<String> {
    let exe = match os {
        Os::Mac => {
            let (_, args) = text.split_once("<array>")?;
            let (_, rest) = args.split_once("<string>")?;
            let (exe, _) = rest.split_once("</string>")?;
            exe.replace("&lt;", "<")
                .replace("&gt;", ">")
                .replace("&amp;", "&")
        }
        Os::Linux => {
            let line = text.lines().find_map(|l| l.strip_prefix("Exec=\""))?;
            // [`desktop_quote`] backwards: a quoted backslash is four of them,
            // and two stand before any other character it quotes.
            line.strip_suffix(&format!("\" {}", ARGS.join(" ")))?
                .replace(r"\\\\", "\0")
                .replace(r"\\", "")
                .replace('\0', r"\")
                .replace("%%", "%")
        }
        Os::Windows => text
            .strip_prefix('"')?
            .strip_suffix(&format!("\" {}", ARGS.join(" ")))?
            .to_string(),
    };
    (!exe.is_empty()).then_some(exe)
}

/// The Ember that starts with the computer, if one does.
pub fn program(home: &Path) -> Option<String> {
    let os = current_os();
    let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    let text = match file(os, home, config.as_deref()) {
        Some(path) => std::fs::read_to_string(path).ok()?,
        None => run_value()?,
    };
    program_in(os, &text)
}

/// The `Run` value. Read straight from Windows: `reg` prints a path with an
/// accent in it in another encoding.
#[cfg(windows)]
fn run_value() -> Option<String> {
    use std::ffi::c_void;
    #[link(name = "advapi32")]
    extern "system" {
        fn RegGetValueW(
            key: isize,
            sub_key: *const u16,
            value: *const u16,
            flags: u32,
            kind: *mut u32,
            data: *mut c_void,
            size: *mut u32,
        ) -> i32;
    }
    const HKEY_CURRENT_USER: isize = 0x8000_0001_u32 as i32 as isize;
    const RRF_RT_REG_SZ: u32 = 2;
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (key, value) = (wide(RUN_KEY.strip_prefix(r"HKCU\")?), wide(RUN_VALUE));
    let mut text = vec![0u16; 4096];
    let mut size = (text.len() * 2) as u32;
    // SAFETY: both names end in a zero, and `size` is the room in `text` in bytes.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            text.as_mut_ptr().cast(),
            &mut size,
        )
    };
    let end = text.iter().position(|c| *c == 0)?;
    (status == 0).then(|| String::from_utf16_lossy(&text[..end]))
}

#[cfg(not(windows))]
fn run_value() -> Option<String> {
    None
}

fn reg(args: &[&str]) -> Result<bool, String> {
    let mut cmd = std::process::Command::new("reg");
    cmd.args(args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd.status()
        .map(|s| s.success())
        .map_err(|e| format!("cannot run reg: {e}"))
}

/// Add the entry, or bring it up to date. `exe` is the Ember to run.
pub fn install(home: &Path, exe: &str) -> Result<(), String> {
    let os = current_os();
    let text = contents(os, exe);
    let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    match file(os, home, config.as_deref()) {
        Some(path) => write(&path, &text),
        None => {
            if reg(&[
                "add", RUN_KEY, "/v", RUN_VALUE, "/t", "REG_SZ", "/d", &text, "/f",
            ])? {
                Ok(())
            } else {
                Err("Windows didn't accept the startup entry".into())
            }
        }
    }
}

fn write(path: &Path, text: &str) -> Result<(), String> {
    let parent = path.parent().expect("a file in a folder");
    std::fs::create_dir_all(parent)
        .and_then(|()| std::fs::write(path, text))
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// Take the entry away. True if there was one.
pub fn remove(home: &Path) -> Result<bool, String> {
    let os = current_os();
    let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    match file(os, home, config.as_deref()) {
        Some(path) => match std::fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(format!("cannot remove {}: {e}", path.display())),
        },
        None => {
            if !reg(&["query", RUN_KEY, "/v", RUN_VALUE])? {
                return Ok(false);
            }
            if reg(&["delete", RUN_KEY, "/v", RUN_VALUE, "/f"])? {
                Ok(true)
            } else {
                Err("Windows didn't remove the startup entry".into())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control;

    #[test]
    fn the_entry_stays_while_anything_needs_it() {
        let dir = std::env::temp_dir().join(format!("ember-entry-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let needed = || is_needed(&dir, &control::load(&dir).unwrap());
        assert!(!needed());
        control::set_hand_coding(&dir, true).unwrap();
        assert!(needed());
        // Editor plugins send here, and hand coding goes off again.
        let state = relay::new_state(&dir.join("cfg"), None).unwrap();
        relay::save(&dir, &state).unwrap();
        let cfg = format!(
            "[settings]\napi_url = {}\napi_key = {}\n",
            state.url(),
            state.key
        );
        std::fs::write(&state.cfg, cfg).unwrap();
        control::set_hand_coding(&dir, false).unwrap();
        assert!(needed());
        control::set_hand_coding(&dir, true).unwrap();
        relay::forget(&dir);
        assert!(needed());
        control::set_hand_coding(&dir, false).unwrap();
        assert!(!needed());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn each_system_gets_its_own_entry() {
        let mac = contents(Os::Mac, "/Applications/A & B.app/Contents/MacOS/ember-app");
        assert!(mac.contains("A &amp; B.app"), "{mac}");
        assert!(mac.contains("<string>apps</string>\n    <string>start</string>"));

        let linux = contents(Os::Linux, "/home/me/my apps/ember");
        assert!(
            linux.contains("Exec=\"/home/me/my apps/ember\" apps start\n"),
            "{linux}"
        );

        let windows = contents(Os::Windows, r"C:\Program Files\Ember\ember.exe");
        assert_eq!(windows, r#""C:\Program Files\Ember\ember.exe" apps start"#);
    }

    #[test]
    fn a_strange_path_cannot_break_out_of_the_exec_line() {
        assert_eq!(desktop_quote("a$b%c"), r#""a\\$b%%c""#);
        assert_eq!(desktop_quote(r"a\b"), r#""a\\\\b""#);
        assert_eq!(desktop_quote("a\"b"), r#""a\\"b""#);
    }

    #[test]
    fn the_program_in_an_entry_is_found_again() {
        for os in [Os::Mac, Os::Linux, Os::Windows] {
            for exe in [
                "/home/me/my apps/ember",
                "/A & B <1>/100%/$x`y/ember",
                r"C:\Program Files\Zoë\ember-app.exe",
            ] {
                let text = contents(os, exe);
                assert_eq!(program_in(os, &text).as_deref(), Some(exe), "{text}");
            }
            assert_eq!(program_in(os, "something else"), None);
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_missing_run_value_is_none() {
        // The test machine may have Ember: only that reading it is safe.
        assert!(run_value().is_none_or(|v| !v.contains('\0')));
    }

    #[test]
    fn files_go_where_each_system_looks() {
        let home = Path::new("/home/me");
        assert_eq!(
            file(Os::Mac, home, None).unwrap(),
            Path::new("/home/me/Library/LaunchAgents/com.hackclub.ember.apps.plist")
        );
        assert_eq!(
            file(Os::Linux, home, None).unwrap(),
            Path::new("/home/me/.config/autostart/ember-apps.desktop")
        );
        assert_eq!(
            file(Os::Linux, home, Some(Path::new("relative"))),
            file(Os::Linux, home, None)
        );
        assert_eq!(file(Os::Windows, home, None), None);
    }

    #[cfg(not(windows))]
    #[test]
    fn installing_twice_and_removing_twice_is_fine() {
        let home = std::env::temp_dir().join(format!("ember-autostart-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        // XDG_CONFIG_HOME, when the tests are run with one, is left alone.
        if std::env::var_os("XDG_CONFIG_HOME").is_some() && !cfg!(target_os = "macos") {
            return;
        }
        install(&home, "/x/ember").unwrap();
        install(&home, "/y/ember").unwrap();
        assert!(remove(&home).unwrap());
        assert!(!remove(&home).unwrap());
    }
}
