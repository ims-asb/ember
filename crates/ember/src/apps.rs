// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember apps`: art apps whose active time you want counted.
//!
//! Nothing counts until you choose an app here. The list is fixed, so a game or
//! a video player can't be added. An app is recognised by its program's name
//! (or bundle id on a Mac), never by a window title, so no file name is read.

use std::path::Path;

use crate::{activity, appctl, autostart, control, desk, setup, store, sync};

/// One app that can be chosen.
#[derive(Debug, PartialEq, Eq)]
pub struct App {
    /// What you type, and the tool name on its events.
    pub id: &'static str,
    /// What people call it. Also the project its time goes to unless you pick one.
    pub name: &'static str,
    /// Program names and Mac bundle ids, lowercase, without `.exe` or a
    /// version at the end.
    aliases: &'static [&'static str],
}

macro_rules! app {
    ($id:literal, $name:literal, $($alias:literal),+) => {
        App { id: $id, name: $name, aliases: &[$($alias),+] }
    };
}

/// Every app that can be chosen, most used first.
pub const CATALOG: &[App] = &[
    app!(
        "blender",
        "Blender",
        "blender",
        "org.blenderfoundation.blender"
    ),
    app!("krita", "Krita", "krita", "org.krita", "org.kde.krita"),
    app!("aseprite", "Aseprite", "aseprite", "org.aseprite.aseprite"),
    app!(
        "figma",
        "Figma",
        "figma",
        "figma-linux",
        "com.figma.desktop"
    ),
    app!(
        "blockbench",
        "Blockbench",
        "blockbench",
        "net.blockbench.blockbench"
    ),
    app!("gimp", "GIMP", "gimp", "org.gimp.gimp"),
    app!("inkscape", "Inkscape", "inkscape", "org.inkscape.inkscape"),
    app!(
        "photoshop",
        "Photoshop",
        "photoshop",
        "adobe photoshop",
        "com.adobe.photoshop"
    ),
    app!(
        "illustrator",
        "Illustrator",
        "illustrator",
        "adobe illustrator",
        "com.adobe.illustrator"
    ),
    app!(
        "clip-studio",
        "Clip Studio Paint",
        "clipstudiopaint",
        "clip studio paint",
        "jp.co.celsys.clipstudiopaint"
    ),
    app!("affinity", "Affinity", "affinity", "com.canva.affinity"),
    app!("pixelorama", "Pixelorama", "pixelorama"),
    app!("libresprite", "LibreSprite", "libresprite"),
    app!(
        "medibang",
        "MediBang Paint",
        "medibangpaintpro",
        "medibang paint pro"
    ),
    app!("firealpaca", "FireAlpaca", "firealpaca"),
    app!("paint.net", "Paint.NET", "paintdotnet"),
    app!("magicavoxel", "MagicaVoxel", "magicavoxel"),
    app!(
        "kicad",
        "KiCad",
        "kicad",
        "pcbnew",
        "eeschema",
        "org.kicad.kicad"
    ),
    app!("freecad", "FreeCAD", "freecad", "org.freecad.freecad"),
];

/// Every name an app in the list goes by.
pub fn every_alias() -> Vec<&'static str> {
    CATALOG.iter().flat_map(|a| a.aliases).copied().collect()
}

/// The app with this id.
pub fn by_id(id: &str) -> Option<&'static App> {
    CATALOG.iter().find(|a| a.id.eq_ignore_ascii_case(id))
}

/// `name` without a version at the end: `gimp-3.0` is `gimp`, `Adobe
/// Photoshop 2026` is `adobe photoshop`.
fn without_version(name: &str) -> &str {
    let cut = name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    if cut.len() == name.len() {
        return name;
    }
    cut.trim_end_matches(['-', ' '])
}

/// Which app a program is, from its program name, window class or bundle id.
pub fn find(program: &str) -> Option<&'static App> {
    let lower = program.trim().to_lowercase();
    let lower = lower.strip_suffix(".exe").unwrap_or(&lower);
    let bare = without_version(lower);
    CATALOG
        .iter()
        .find(|a| a.aliases.iter().any(|x| *x == lower || *x == bare))
}

/// The chosen app the program in front belongs to, and the project its time
/// goes to. `programs` is every name known for the front window.
pub fn chosen<'a>(
    control: &control::Control,
    programs: impl IntoIterator<Item = &'a str>,
) -> Option<(&'static App, String)> {
    let app = programs.into_iter().find_map(find)?;
    let project = control.apps.get(app.id)?;
    let project = if project.is_empty() {
        app.name
    } else {
        project
    };
    Some((app, project.to_string()))
}

fn unknown(id: &str) -> String {
    let ids: Vec<&str> = CATALOG.iter().map(|a| a.id).collect();
    format!(
        "Ember doesn't count `{id}`. Apps you can add: {}",
        ids.join(", ")
    )
}

/// A project name as typed: short, one line.
fn clean_project(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 100 || name.chars().any(char::is_control) {
        return Err("a project name is 1 to 100 characters on one line".into());
    }
    Ok(name.to_string())
}

/// Start counting an app. Without `project`, one chosen before keeps its own.
pub fn add(dir: &Path, id: &str, project: Option<&str>) -> Result<(&'static App, String), String> {
    let app = by_id(id).ok_or_else(|| unknown(id))?;
    let project = project.map(clean_project).transpose()?;
    control::change(dir, |c| {
        let entry = c.apps.entry(app.id.to_string()).or_default();
        if let Some(p) = project {
            *entry = p;
        }
        let shown = if entry.is_empty() {
            app.name.to_string()
        } else {
            entry.clone()
        };
        Ok((app, shown))
    })
}

/// Stop counting an app. False if it wasn't chosen. Time already logged stays.
pub fn remove(dir: &Path, id: &str) -> Result<bool, String> {
    let app = by_id(id).ok_or_else(|| unknown(id))?;
    control::change(dir, |c| Ok(c.apps.remove(app.id).is_some()))
}

/// What `ember status` says about art apps, if any are chosen.
pub fn status_line(control: &control::Control) -> Option<String> {
    let names: Vec<&str> = CATALOG
        .iter()
        .filter(|a| control.apps.contains_key(a.id))
        .map(|a| a.name)
        .collect();
    (!names.is_empty()).then(|| format!("Art apps counted: {}", names.join(", ")))
}

/// Choose an app and make sure Ember starts with the computer, so the time is
/// seen with no AI tool around. The second value is why it couldn't, if it
/// couldn't: the choice is kept either way.
pub fn turn_on(
    dir: &Path,
    id: &str,
    project: Option<&str>,
) -> Result<(&'static App, String, Option<String>), String> {
    let exe = store::self_path();
    if appctl::temporary_mac_location(&exe) {
        return Err("move Ember into your Applications folder and open it from there first".into());
    }
    let (app, project) = add(dir, id, project)?;
    let failed = setup::home()
        .and_then(|home| autostart::install(&home, &exe))
        .err();
    // The desktop app stays open, so it has to collect the watcher when it ends.
    activity::start().map(sync::reap);
    Ok((app, project, failed))
}

/// Stop counting an app; with the last one gone, stop starting with the computer.
pub fn turn_off(dir: &Path, id: &str) -> Result<bool, String> {
    let had = remove(dir, id)?;
    if had {
        let c = control::load(dir)?;
        if !autostart::is_needed(dir, &c) {
            autostart::remove(&setup::home()?)?;
        }
        // Nothing left to ask GNOME for.
        if c.apps.is_empty() && !activity::is_on(&c) {
            crate::desk::remove_gnome_extension();
        }
    }
    Ok(had)
}

/// `ember apps [add|remove APP] [--project NAME]`, and `ember apps start`,
/// which the startup entry runs.
pub fn run(rest: &[&str]) -> Result<(), String> {
    let dir = store::data_dir()?;
    let project = match rest.iter().position(|a| *a == "--project") {
        Some(i) => Some(*rest.get(i + 1).ok_or("--project needs a name")?),
        None => None,
    };
    let words: Vec<&str> = rest
        .iter()
        .enumerate()
        .filter(|(i, a)| **a != "--project" && (*i == 0 || rest[i - 1] != "--project"))
        .map(|(_, a)| *a)
        .collect();
    match words.as_slice() {
        [] => {
            print!("{}", list(&control::load(&dir)?));
            Ok(())
        }
        ["start"] => {
            activity::start();
            crate::relay::start_if_wanted();
            Ok(())
        }
        ["add", id] => {
            let (app, project, failed) = turn_on(&dir, id, project)?;
            println!(
                "Time you spend working in {} now counts, under the project \"{project}\".\n\
                 Ember logs the time and the app's name while it is in front and you are using\n\
                 the keyboard or mouse. It never reads what is on screen.",
                app.name
            );
            match failed {
                None => println!(
                    "Ember now starts with your computer to see this. \
                     `ember apps remove {}` undoes it.",
                    app.id
                ),
                Some(e) => println!("It couldn't be set to start with your computer: {e}"),
            }
            if !desk::supported() {
                println!(
                    "It can't work yet: Ember can't see the app in front here. On GNOME run \
                     `ember auto on activity`; over SSH or with no screen it can't."
                );
            }
            Ok(())
        }
        ["remove", id] => {
            if turn_off(&dir, id)? {
                println!("Stopped counting {id}. Time already logged stays.");
            } else {
                println!("{id} wasn't being counted.");
            }
            Ok(())
        }
        _ => Err("usage: ember apps [add APP [--project NAME] | remove APP]".into()),
    }
}

fn list(control: &control::Control) -> String {
    let mut out = String::new();
    let mut others = Vec::new();
    for app in CATALOG {
        match control.apps.get(app.id) {
            Some(p) => {
                let project = if p.is_empty() { app.name } else { p };
                out.push_str(&format!("  {:<12} project \"{project}\"\n", app.id));
            }
            None => others.push(app.id),
        }
    }
    let head = if out.is_empty() {
        "No art apps are counted.\n".to_string()
    } else {
        "Counted:\n".to_string()
    };
    format!(
        "{head}{out}\nAdd one with `ember apps add APP [--project NAME]`: {}\n",
        others.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("ember-apps-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn programs_are_recognised_on_every_system() {
        for (program, id) in [
            ("blender.exe", "blender"),
            ("Blender", "blender"),
            ("org.blenderfoundation.blender", "blender"),
            ("gimp-3.0", "gimp"),
            ("gimp-2.10.exe", "gimp"),
            ("Adobe Photoshop 2026", "photoshop"),
            ("Photoshop.exe", "photoshop"),
            ("CLIPStudioPaint.exe", "clip-studio"),
            ("pcbnew.exe", "kicad"),
        ] {
            assert_eq!(find(program).map(|a| a.id), Some(id), "{program}");
        }
    }

    #[test]
    fn other_programs_are_not_art() {
        for program in [
            "",
            "3.0",
            "steam",
            "minecraft.exe",
            "chrome",
            "designer.exe",
            "blender-launcher-helper",
            "not blender",
        ] {
            assert_eq!(find(program), None, "{program}");
        }
    }

    #[test]
    fn every_app_has_its_own_id_and_names() {
        let mut ids = std::collections::BTreeSet::new();
        let mut aliases = std::collections::BTreeSet::new();
        for app in CATALOG {
            assert!(ids.insert(app.id), "{}", app.id);
            for alias in app.aliases {
                assert!(aliases.insert(alias), "{alias}");
                assert_eq!(*alias, alias.to_lowercase(), "{alias}");
                assert_eq!(find(alias), Some(app), "{alias}");
            }
        }
    }

    #[test]
    fn the_server_knows_every_app() {
        let ids: Vec<&str> = CATALOG.iter().map(|a| a.id).collect();
        assert_eq!(ids, ember_core::event::ART_TOOLS);
    }

    #[test]
    fn only_chosen_apps_count() {
        let dir = tmp("chosen");
        let c = control::load(&dir).unwrap();
        assert_eq!(chosen(&c, ["blender"]), None);

        add(&dir, "blender", None).unwrap();
        let c = control::load(&dir).unwrap();
        let (app, project) = chosen(&c, ["Blender"]).unwrap();
        assert_eq!((app.id, project.as_str()), ("blender", "Blender"));
        assert_eq!(chosen(&c, ["krita"]), None);

        add(&dir, "Blender", Some(" my game ")).unwrap();
        // Choosing it again keeps the project.
        assert_eq!(add(&dir, "blender", None).unwrap().1, "my game");
        let c = control::load(&dir).unwrap();
        assert_eq!(chosen(&c, ["blender.exe"]).unwrap().1, "my game");

        assert!(remove(&dir, "blender").unwrap());
        assert!(!remove(&dir, "blender").unwrap());
        assert_eq!(chosen(&control::load(&dir).unwrap(), ["blender"]), None);
    }

    #[test]
    fn a_game_cannot_be_added() {
        let dir = tmp("game");
        assert!(add(&dir, "minecraft", None)
            .unwrap_err()
            .contains("blender"));
        assert!(add(&dir, "blender", Some("a\nb")).is_err());
        assert!(control::load(&dir).unwrap().apps.is_empty());
    }
}
