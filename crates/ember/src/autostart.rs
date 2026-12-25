// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Starting with the computer, for people who chose art apps: drawing in Krita
//! fires no AI tool hook, so nothing else would start the watcher. The same goes
//! for `ember wakatime on` and coding by hand.
//!
//! Added when the first app is chosen (`ember apps add` says so) or by `ember
//! wakatime on`, and removed with the last of them. It is one per-user entry, no administrator needed:
//! a LaunchAgent on a Mac, a file in `autostart` on Linux, a `Run` value on
//! Windows.

use std::path::{Path, PathBuf};

/// What the entry runs: `ember apps start`, which starts the watcher in the
/// background and returns at once.
const ARGS: [&str; 2] = ["apps", "start"];
const LABEL: &str = "com.hackclub.ember.apps";
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "Ember";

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
             Comment=Count time in art apps and editors you chose\n\
             Exec={} {}\nNoDisplay=true\n",
            desktop_quote(exe),
            ARGS.join(" ")
        ),
        // The value of the Run key, not a file.
        Os::Windows => format!("\"{exe}\" {}", ARGS.join(" ")),
    }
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
