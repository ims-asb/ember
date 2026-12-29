// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember kindle record --app NAME`: take pictures only of the window of an app
//! you chose, and only while it is the window in front.
//!
//! Linux with X11 only for now. Everywhere else this refuses to run, rather
//! than falling back to a picture of the whole screen.

use std::path::Path;

use crate::kindle::low_priority;

/// Returned by `grab` when the chosen app stopped being in front, so there is
/// no picture to keep.
pub const SKIPPED: &str = "the chosen app is not in front";

/// `--app blender,kicad` as a list. Names are matched against the window's
/// class or its program name, never its title (a browser tab's title could name
/// any app).
pub fn parse_apps(text: &str) -> Result<Vec<String>, String> {
    let apps: Vec<String> = text
        .split(',')
        .map(|a| a.trim().to_ascii_lowercase())
        .filter(|a| !a.is_empty())
        .collect();
    let fine = |c: char| c.is_ascii_alphanumeric() || "-_. ".contains(c);
    if apps.is_empty() || !apps.iter().all(|a| a.chars().all(fine)) {
        return Err(
            "--app takes program names separated by commas, like --app blender,kicad".into(),
        );
    }
    Ok(apps)
}

pub fn matches(apps: &[String], classes: &[String], program: Option<&str>) -> bool {
    apps.iter().any(|a| {
        classes.iter().any(|c| c.eq_ignore_ascii_case(a))
            // Linux cuts program names off at 15 characters.
            || program.is_some_and(|p| {
                p.eq_ignore_ascii_case(a.get(..15).unwrap_or(a))
            })
    })
}

/// The window id in `xprop -root _NET_ACTIVE_WINDOW` output.
pub fn parse_active(text: &str) -> Option<String> {
    // Window managers store it as a window; a few store a plain number.
    let id = match text.split_once("window id #") {
        Some((_, rest)) => {
            u32::from_str_radix(rest.split(',').next()?.trim().strip_prefix("0x")?, 16)
        }
        None => text.split_once('=')?.1.trim().parse(),
    }
    .ok()?;
    (id != 0).then(|| format!("{id:#x}"))
}

/// The class names and process id in `xprop -id ID WM_CLASS _NET_WM_PID` output.
pub fn parse_props(text: &str) -> (Vec<String>, Option<u32>) {
    let mut classes = Vec::new();
    let mut pid = None;
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.starts_with("WM_CLASS") {
            classes = value
                .split(',')
                .map(|v| v.trim().trim_matches('"').to_string())
                .filter(|v| !v.is_empty())
                .collect();
        } else if key.starts_with("_NET_WM_PID") {
            pid = value.trim().parse().ok();
        }
    }
    (classes, pid)
}

fn xprop(args: &[&str]) -> Result<String, String> {
    let out = crate::store::outside("xprop")
        .args(args)
        .output()
        .map_err(|_| {
            "--app needs `xprop` (for example `sudo apt install x11-utils`)".to_string()
        })?;
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Fail before recording if this computer can't capture one window.
pub fn check_supported() -> Result<(), String> {
    if !cfg!(target_os = "linux") {
        return Err("--app only works on Linux (X11) for now. It will not fall back to capturing your whole screen; leave out --app if that is what you want".into());
    }
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        return Err(
            "--app needs an X11 session; on Wayland Ember can't tell which window is in front"
                .into(),
        );
    }
    xprop(&["-root", "_NET_ACTIVE_WINDOW"])?;
    crate::store::outside("import")
        .arg("-version")
        .output()
        .map_err(|_| {
            "--app needs ImageMagick's `import` (`sudo apt install imagemagick`)".to_string()
        })?;
    Ok(())
}

/// The id of the window in front, when it belongs to one of `apps`.
pub fn front_window(apps: &[String]) -> Result<Option<String>, String> {
    let Some(id) = parse_active(&xprop(&["-root", "_NET_ACTIVE_WINDOW"])?) else {
        return Ok(None);
    };
    let (classes, pid) = parse_props(&xprop(&["-id", &id, "WM_CLASS", "_NET_WM_PID"])?);
    let program = pid
        .and_then(|p| std::fs::read_to_string(format!("/proc/{p}/comm")).ok())
        .map(|s| s.trim().to_string());
    Ok(matches(apps, &classes, program.as_deref()).then_some(id))
}

/// Take a picture of the chosen app's window. The front window is checked again
/// afterwards, and the picture is deleted if you switched away meanwhile.
pub fn grab(apps: &[String], path: &Path, low_cpu: bool) -> Result<(), String> {
    let Some(id) = front_window(apps)? else {
        return Err(SKIPPED.into());
    };
    let mut args: Vec<String> = vec!["-silent".into(), "-window".into(), id.clone()];
    args.push(path.to_string_lossy().into_owned());
    let (prog, args) = if low_cpu {
        low_priority("import", &args)
    } else {
        ("import".to_string(), args)
    };
    let done = crate::store::outside(prog).args(args).output();
    let took = matches!(done, Ok(o) if o.status.success()) && path.exists();
    keep_if_still_front(path, took, &id, front_window(apps))
}

/// Keep the picture only when it was taken and the same window is confirmed to
/// still be in front. Every other outcome, including not being able to tell,
/// deletes it.
fn keep_if_still_front(
    path: &Path,
    took: bool,
    id: &str,
    front: Result<Option<String>, String>,
) -> Result<(), String> {
    let result = match front {
        Ok(now) if now.as_deref() != Some(id) => Err(SKIPPED.into()),
        Ok(_) if took => return Ok(()),
        Ok(_) => Err("could not take a picture of the window".into()),
        Err(e) => Err(e),
    };
    let _ = std::fs::remove_file(path);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apps(t: &str) -> Vec<String> {
        parse_apps(t).unwrap()
    }

    #[test]
    fn app_names_are_checked() {
        assert_eq!(apps("Blender, kicad"), ["blender", "kicad"]);
        assert!(parse_apps(" , ").is_err());
        assert!(parse_apps("a/b").is_err());
    }

    #[test]
    fn only_the_class_or_program_name_counts() {
        let class = |c: &str| vec![c.to_string()];
        assert!(matches(&apps("blender"), &class("Blender"), None));
        assert!(matches(&apps("kicad"), &[], Some("kicad")));
        assert!(!matches(
            &apps("blender"),
            &class("firefox"),
            Some("firefox")
        ));
        assert!(!matches(&apps("blend"), &class("Blender"), Some("blender")));
        // A long program name is compared as Linux reports it.
        assert!(matches(
            &apps("superlongprogramname"),
            &[],
            Some("superlongprogra")
        ));
    }

    #[test]
    fn a_picture_is_kept_only_when_the_window_is_confirmed() {
        let path = std::env::temp_dir().join(format!("ember-kindle-keep-{}", std::process::id()));
        let same = || Ok(Some("0x1".to_string()));
        let cases: [(bool, Result<Option<String>, String>); 4] = [
            (true, Ok(None)),
            (true, Ok(Some("0x2".to_string()))),
            (true, Err("xprop failed".to_string())),
            (false, same()),
        ];
        for (took, front) in cases {
            std::fs::write(&path, "picture").unwrap();
            assert!(keep_if_still_front(&path, took, "0x1", front).is_err());
            assert!(!path.exists());
        }
        std::fs::write(&path, "picture").unwrap();
        assert!(keep_if_still_front(&path, true, "0x1", same()).is_ok());
        assert!(path.exists());
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn xprop_output_is_read() {
        let a = "_NET_ACTIVE_WINDOW(WINDOW): window id # 0x1400007\n";
        assert_eq!(parse_active(a).as_deref(), Some("0x1400007"));
        assert_eq!(
            parse_active("_NET_ACTIVE_WINDOW(WINDOW): window id # 0x0"),
            None
        );
        assert_eq!(parse_active("_NET_ACTIVE_WINDOW:  not found."), None);
        assert_eq!(
            parse_active("_NET_ACTIVE_WINDOW(CARDINAL) = 2097186").as_deref(),
            Some("0x200022")
        );
        let p = "WM_CLASS(STRING) = \"blender\", \"Blender\"\n_NET_WM_PID(CARDINAL) = 42\n";
        assert_eq!(
            parse_props(p),
            (vec!["blender".to_string(), "Blender".to_string()], Some(42))
        );
        assert_eq!(parse_props("WM_CLASS:  not found.\n"), (vec![], None));
    }
}
