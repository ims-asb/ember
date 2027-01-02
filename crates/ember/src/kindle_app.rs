// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember kindle record --app NAME`: take pictures only of the window of an app
//! you chose, and only while it is the window in front.
//!
//! Where that isn't possible this refuses to run, rather than falling back to a
//! picture of the whole screen.

use std::path::Path;

use crate::{apps, window_shot};

pub use crate::window_shot::SKIPPED;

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

/// `names` is every name the program in front goes by: its class and program name on
/// Linux, `blender.exe` on Windows, a bundle id on a Mac.
pub fn matches(apps: &[String], names: &[String]) -> bool {
    names.iter().any(|name| {
        let name = name.to_lowercase();
        let name = name.strip_suffix(".exe").unwrap_or(&name);
        let listed = apps::find(name).map(|a| a.id);
        apps.iter().any(|a| {
            // Linux cuts program names off at 15 characters.
            a == name || Some(a.as_str()) == listed || (name.len() == 15 && a.starts_with(name))
        })
    })
}

/// Fail before recording if this computer can't capture one window.
pub fn check_supported() -> Result<(), String> {
    window_shot::supported().map_err(|e| {
        format!("--app can't work here: {e}. It will not fall back to capturing your whole screen; leave out --app if that is what you want")
    })
}

/// Take a picture of the chosen app's window. Nothing is kept if you switched away
/// meanwhile.
pub fn grab(apps: &[String], path: &Path) -> Result<(), String> {
    window_shot::save(&|names| matches(apps, names), path)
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
    fn only_the_programs_own_names_count() {
        let front = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        assert!(matches(&apps("blender"), &front(&["Blender"])));
        assert!(matches(&apps("blender"), &front(&["blender.exe"])));
        let bundle = front(&["org.blenderfoundation.blender"]);
        assert!(matches(&apps("blender"), &bundle));
        // KiCad's board editor is a program of its own.
        assert!(matches(&apps("kicad"), &front(&["pcbnew"])));
        assert!(!matches(&apps("blender"), &front(&["firefox"])));
        assert!(!matches(&apps("blend"), &front(&["Blender", "blender"])));
        assert!(!matches(&apps("blender"), &[]));
        // A long program name is compared as Linux reports it.
        let cut = front(&["superlongprogra"]);
        assert!(matches(&apps("superlongprogramname"), &cut));
    }
}
