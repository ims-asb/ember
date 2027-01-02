// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! A picture of only the window in front, on Wayland. Each desktop has its own way:
//! GNOME through Ember's extension, KDE through Spectacle, Sway and Hyprland through
//! `grim` and where they say the window is. Any other refuses.

use std::path::Path;
use std::process::Command;

use serde_json::Value;

use super::*;
use crate::store::outside;
use crate::window_shot::{Allowed, SKIPPED};

/// A big window takes GNOME a moment to pack.
const PICTURE: Duration = Duration::from_secs(10);

const LOG_IN_AGAIN: &str = "GNOME has to load Ember's extension first: log out and in again";

fn desktop() -> Option<Desktop> {
    with_session(|s| Some(s.desktop))
}

pub fn supported() -> Result<(), String> {
    match desktop() {
        Some(Desktop::Gnome { .. }) => {
            let bus = bus().ok_or("the desktop doesn't answer")?;
            let can = call::<bool>(
                &bus,
                SHELL,
                EXTENSION_PATH,
                EXTENSION_NAME,
                "CanPicture",
                &(),
            );
            match can {
                Some(true) => Ok(()),
                _ if refresh_extension() || has_extension() => Err(LOG_IN_AGAIN.into()),
                _ => Err("GNOME needs Ember's extension: run `ember auto on activity`, then log out and in again".into()),
            }
        }
        Some(Desktop::Kde) => has("spectacle", "--version"),
        Some(Desktop::Wlroots) => {
            window_place().ok_or("only Sway and Hyprland say where a window is")?;
            has("grim", "-h")
        }
        None => Err("this desktop doesn't say which window is in front".into()),
    }
}

fn has(program: &str, ask: &str) -> Result<(), String> {
    let found = outside(program).arg(ask).output();
    found.map(drop).map_err(|_| format!("it needs `{program}`"))
}

pub fn save(allowed: Allowed, path: &Path) -> Result<(), String> {
    match desktop() {
        Some(Desktop::Gnome { .. }) => gnome(allowed, path),
        Some(Desktop::Kde) => by_program(allowed, path, &|| {
            let mut c = outside("spectacle");
            // In the background, the active window, no notification, no title bar.
            c.args(["-b", "-a", "-n", "-e", "-o"]).arg(path);
            Some(c)
        }),
        Some(Desktop::Wlroots) => by_program(allowed, path, &|| {
            let mut c = outside("grim");
            c.arg("-g").arg(window_place()?).arg(path);
            Some(c)
        }),
        None => Err("this desktop doesn't say which window is in front".into()),
    }
}

/// The extension looks and pictures in one go, so there is no moment to switch in.
fn gnome(allowed: Allowed, path: &Path) -> Result<(), String> {
    let builder = zbus::connection::Builder::session().method_timeout(PICTURE);
    let bus = block_on(builder.build()).map_err(|e| format!("the desktop doesn't answer: {e}"))?;
    // Not asked for a picture at all unless the app is one that may be pictured.
    let now = extension_answer(&bus).ok_or(LOG_IN_AGAIN)?;
    if !allowed(&[now]) {
        return Err(SKIPPED.into());
    }
    let (app, png): (String, Vec<u8>) =
        call(&bus, SHELL, EXTENSION_PATH, EXTENSION_NAME, "Picture", &()).ok_or_else(|| {
            refresh_extension();
            LOG_IN_AGAIN.to_string()
        })?;
    if png.is_empty() || !allowed(&[app]) {
        return Err(SKIPPED.into());
    }
    std::fs::write(path, png).map_err(|e| format!("can't save {}: {e}", path.display()))
}

fn by_program(
    allowed: Allowed,
    path: &Path,
    program: &dyn Fn() -> Option<Command>,
) -> Result<(), String> {
    let place = window_place();
    let ours = || front_app().filter(|app| allowed(std::slice::from_ref(app)));
    let app = ours().ok_or(SKIPPED)?;
    let took = program().ok_or(SKIPPED)?.output();
    if ours().as_ref() != Some(&app) || window_place() != place {
        return Err(SKIPPED.into());
    }
    match took {
        Ok(o) if o.status.success() && path.exists() => Ok(()),
        _ => Err("could not take a picture of the window".into()),
    }
}

fn answer(program: &str, args: &[&str]) -> Option<Value> {
    let out = outside(program).args(args).output().ok()?;
    serde_json::from_slice(&out.stdout).ok()
}

/// Where the window in front is, as `grim` takes it: `x,y WxH`.
fn window_place() -> Option<String> {
    if std::env::var_os("SWAYSOCK").is_some() {
        sway_place(&answer("swaymsg", &["-r", "-t", "get_tree"])?)
    } else if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
        hyprland_place(&answer("hyprctl", &["-j", "activewindow"])?)
    } else {
        None
    }
}

fn place(x: i64, y: i64, width: i64, height: i64) -> Option<String> {
    (width > 0 && height > 0).then(|| format!("{x},{y} {width}x{height}"))
}

fn sway_place(node: &Value) -> Option<String> {
    let n = |rect: &str, key: &str| node[rect][key].as_i64();
    // A workspace can have the focus too; only a window has a process.
    if node["focused"] == true && node["pid"].is_i64() {
        // `window_rect` is the part inside the border, counted from `rect`.
        return place(
            n("rect", "x")? + n("window_rect", "x")?,
            n("rect", "y")? + n("window_rect", "y")?,
            n("window_rect", "width")?,
            n("window_rect", "height")?,
        );
    }
    ["nodes", "floating_nodes"]
        .iter()
        .filter_map(|k| node[*k].as_array())
        .flatten()
        .find_map(sway_place)
}

fn hyprland_place(window: &Value) -> Option<String> {
    let n = |key: &str, i: usize| window[key][i].as_i64();
    place(n("at", 0)?, n("at", 1)?, n("size", 0)?, n("size", 1)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_windows_place_is_read() {
        let window = |focused: bool| {
            json!({"focused": focused, "pid": 7,
                "rect": {"x": 100, "y": 50, "width": 804, "height": 602},
                "window_rect": {"x": 2, "y": 0, "width": 800, "height": 600}})
        };
        let screen =
            |w: Value| json!({"focused": false, "nodes": [{"nodes": [], "floating_nodes": [w]}]});
        let at = sway_place(&screen(window(true)));
        assert_eq!(at.as_deref(), Some("102,50 800x600"));
        assert_eq!(sway_place(&screen(window(false))), None);
        // An empty workspace.
        assert_eq!(
            sway_place(&json!({"focused": true, "rect": {"x": 0}})),
            None
        );
        let hyprland = json!({"at": [-10, 20], "size": [300, 200], "class": "krita"});
        assert_eq!(hyprland_place(&hyprland).as_deref(), Some("-10,20 300x200"));
        assert_eq!(hyprland_place(&json!({})), None);
    }

    #[test]
    fn the_extension_pictures_only_listed_apps() {
        let js = extension_js();
        assert!(js.contains(r#"["blender","#) && !js.contains("/* apps */"));
    }
}
