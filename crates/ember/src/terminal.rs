// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember setup terminal`: one line in `~/.zshrc` or `~/.bashrc` that reads
//! `tries.sh`, which notes when your program, tests, build or board flash
//! failed or worked (see [`crate::tries`]).

use std::path::{Path, PathBuf};

use crate::{setup, store};

/// The name it has in `ember setup`.
pub const TARGET: &str = "terminal";

const SCRIPT: &str = include_str!("tries.sh");
/// How Ember knows its own line again.
const MARK: &str = "# added by Ember for `ember tries`";

/// The file a new terminal of `shell` reads.
fn rc_file(
    shell: &str,
    home: &Path,
    zdotdir: Option<PathBuf>,
    mac: bool,
) -> Result<PathBuf, String> {
    let name = Path::new(shell).file_name().and_then(|n| n.to_str());
    match name {
        Some("zsh") => Ok(zdotdir.unwrap_or_else(|| home.to_path_buf()).join(".zshrc")),
        // Terminal apps on a Mac start bash as a login shell, which reads the
        // first of these that is there.
        Some("bash") if mac => Ok([".bash_profile", ".bash_login", ".profile"]
            .iter()
            .map(|f| home.join(f))
            .find(|f| f.exists())
            .unwrap_or_else(|| home.join(".bash_profile"))),
        Some("bash") => Ok(home.join(".bashrc")),
        other => Err(format!(
            "this works in bash and zsh, and your shell is {}",
            other.filter(|n| !n.is_empty()).unwrap_or("not known")
        )),
    }
}

fn zdotdir() -> Option<PathBuf> {
    std::env::var_os("ZDOTDIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
}

/// Every file the line may be in: your shell may have changed since.
fn with_our_line(home: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = zdotdir().map(|d| d.join(".zshrc")).into_iter().collect();
    for name in [
        ".zshrc",
        ".bashrc",
        ".bash_profile",
        ".bash_login",
        ".profile",
    ] {
        let file = home.join(name);
        if !files.contains(&file) {
            files.push(file);
        }
    }
    files.retain(|f| std::fs::read_to_string(f).is_ok_and(|t| t.lines().any(is_ours)));
    files
}

fn is_ours(line: &str) -> bool {
    line.trim_end().ends_with(MARK)
}

/// `text` as one word of sh.
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// The line: it does nothing once the script is gone.
fn rc_line(script: &Path, home: &Path) -> String {
    let path = match script.strip_prefix(home) {
        // So that a .bashrc shared between computers works on each of them.
        Ok(rest)
            if rest
                .to_str()
                .is_some_and(|r| r.chars().all(|c| c.is_alphanumeric() || "/._-".contains(c))) =>
        {
            format!("\"$HOME/{}\"", rest.display())
        }
        _ => quoted(&script.to_string_lossy()),
    };
    format!("[ ! -r {path} ] || . {path} {MARK}")
}

fn with_line(old: &str, line: &str) -> String {
    let gap = if old.is_empty() || old.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    format!("{old}{gap}{line}\n")
}

fn without_line(old: &str) -> String {
    old.split_inclusive('\n').filter(|l| !is_ours(l)).collect()
}

fn script(ember: &str, at: &Path) -> String {
    format!(
        "{SCRIPT_HEAD}_ember_exe={}\n_ember_file={}\n\n{SCRIPT}",
        quoted(ember),
        quoted(&at.to_string_lossy())
    )
}

const SCRIPT_HEAD: &str = "# Made by `ember setup terminal --write`. Changes here are lost.\n";

fn script_path() -> Result<PathBuf, String> {
    let dir = store::data_dir()?;
    // The line has to work from any folder.
    Ok(std::path::absolute(&dir)
        .map_err(|e| e.to_string())?
        .join("terminal.sh"))
}

/// Whether it is set up for this home folder.
pub fn is_on(home: &Path) -> bool {
    script_path().is_ok_and(|s| s.exists()) || !with_our_line(home).is_empty()
}

const KEEPS: &str =
    "In a terminal, Ember then notes when your program, tests, a build or a board flash ran, how long\n\
     it took and whether it failed. Never the command, and it never changes your time. `ember tries`\n\
     shows it. It stays off in editor terminals (VS Code, Cursor and others) and in AI tools.";

pub fn set_up(write: bool) -> Result<(), String> {
    if cfg!(windows) {
        return Err("this works in bash and zsh on a Mac, on Linux and in WSL".into());
    }
    let home = setup::home()?;
    let at = script_path()?;
    // An update runs this without SHELL, for the script only.
    let Some(shell) = std::env::var_os("SHELL").filter(|s| !s.is_empty()) else {
        if write && is_on(&home) {
            return write_script(&at);
        }
        return Err("your shell is not known: SHELL isn't set".into());
    };
    let rc = rc_file(
        &shell.to_string_lossy(),
        &home,
        zdotdir(),
        cfg!(target_os = "macos"),
    )?;
    let there = with_our_line(&home).contains(&rc);
    let line = rc_line(&at, &home);
    if !write {
        if there {
            println!("{} already has Ember's line.", rc.display());
        } else {
            println!("Ember would add this line to {}:\n\n  {line}", rc.display());
        }
        println!("\n{KEEPS}\n\nNext step: run `ember setup terminal --write`.");
        return Ok(());
    }
    write_script(&at)?;
    if there {
        println!("{} already has Ember's line.", rc.display());
    } else {
        let old = setup::read_existing(&rc)?;
        setup::write_or_put_back(
            &rc,
            &with_line(old.as_deref().unwrap_or(""), &line),
            old.as_deref(),
        )?;
        println!("Added one line to {}.", rc.display());
    }
    println!("\n{KEEPS}\n\nNext step: open a new terminal.");
    Ok(())
}

fn write_script(at: &Path) -> Result<(), String> {
    store::ensure_dir()?;
    store::write_private(at, &script(&store::self_path(), at))
}

/// The Ember that the script tells.
pub fn program() -> Option<String> {
    program_in(&std::fs::read_to_string(script_path().ok()?).ok()?)
}

fn program_in(script: &str) -> Option<String> {
    let word = script
        .lines()
        .find_map(|l| l.strip_prefix("_ember_exe='"))?
        .strip_suffix('\'')?;
    Some(word.replace(r"'\''", "'"))
}

/// Tell `ember` instead, from the next terminal on.
pub fn hand_to(ember: &str) -> Result<(), String> {
    let at = script_path()?;
    store::write_private(&at, &script(ember, &at))
}

/// Take the line and the script out. Returns whether there was anything.
pub fn remove(write: bool) -> Result<bool, String> {
    let home = setup::home()?;
    let at = script_path()?;
    let files = with_our_line(&home);
    if files.is_empty() && !at.exists() {
        return Ok(false);
    }
    for rc in &files {
        if !write {
            println!("Ember would take its line out of {}.", rc.display());
            continue;
        }
        let old = setup::read_existing(rc)?.unwrap_or_default();
        setup::write_or_put_back(rc, &without_line(&old), Some(&old))?;
        println!("Took Ember's line out of {}.", rc.display());
    }
    if write {
        // Terminals that are open stop noting once this is gone.
        match std::fs::remove_file(&at) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(format!("cannot delete {}: {e}", at.display()))
            }
            _ => println!("What was noted so far stays in `ember tries`."),
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_goes_where_a_new_terminal_reads_it() {
        let home = std::env::temp_dir().join(format!("ember-rc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let rc = |shell: &str, mac| {
            rc_file(shell, &home, None, mac).map(|p| p.strip_prefix(&home).unwrap().to_path_buf())
        };
        assert_eq!(rc("/bin/zsh", true).unwrap(), Path::new(".zshrc"));
        assert_eq!(rc("/usr/bin/bash", false).unwrap(), Path::new(".bashrc"));
        assert_eq!(rc("/bin/bash", true).unwrap(), Path::new(".bash_profile"));
        std::fs::write(home.join(".profile"), "").unwrap();
        assert_eq!(rc("/bin/bash", true).unwrap(), Path::new(".profile"));
        assert!(rc("/usr/bin/fish", false).unwrap_err().contains("fish"));
        assert_eq!(
            rc_file("zsh", &home, Some("/z".into()), false).unwrap(),
            Path::new("/z/.zshrc")
        );
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn the_program_in_the_script_is_found_again() {
        for exe in ["/home/me/.local/bin/ember", "/home/o'brien/my apps/ember"] {
            let text = script(exe, Path::new("/x/terminal.sh"));
            assert_eq!(program_in(&text).as_deref(), Some(exe));
        }
        assert_eq!(program_in("# mine\n"), None);
    }

    #[test]
    fn your_file_comes_back_as_it_was() {
        let line = rc_line(
            Path::new("/home/a/.ember/terminal.sh"),
            Path::new("/home/a"),
        );
        assert_eq!(
            line,
            format!(
                "[ ! -r \"$HOME/.ember/terminal.sh\" ] || . \"$HOME/.ember/terminal.sh\" {MARK}"
            )
        );
        for old in ["", "alias a=b\n", "# é\r\nx=1\r\n\n"] {
            let new = with_line(old, &line);
            assert_eq!(new.lines().filter(|l| is_ours(l)).count(), 1);
            assert_eq!(without_line(&new), old);
        }
        // Only the line break its last line lacked is added.
        assert_eq!(without_line(&with_line("a=1", &line)), "a=1\n");
        let odd = rc_line(Path::new("/x/it's/terminal.sh"), Path::new("/home/a"));
        assert!(odd.contains(r"'/x/it'\''s/terminal.sh'"), "{odd}");
    }
}
