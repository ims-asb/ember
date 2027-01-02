// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember remote add HOST --install`: put Ember on a server and start counting
//! the AI tools there, after one yes. `ember remote remove HOST --uninstall`
//! takes it off again.
//!
//! Rules:
//! - Nothing connects before the yes, and the question says everything that will
//!   be put there and where ([`steps`]).
//! - Only a person at a terminal, or a press in the app, can say yes. There is no
//!   flag for it, so a script or an AI agent can't.
//! - `ssh` runs without questions, and only with a host key it already knows
//!   ([`How::Careful`]), whatever your ssh config allows.
//! - The program is this same version, downloaded here from Ember's GitHub release
//!   and checked against its checksums, then sent through `ssh`. The server
//!   downloads nothing and runs no install script.
//! - A program that is already there is never replaced.
//! - Every command sent is a fixed text of Ember's own. No name from an ssh
//!   command, a file or the server ends up in one.
//! - What was put there is written down first, so a crash halfway can be finished
//!   or undone. If the server can't be added, the program is taken off again.

use std::time::Duration;

use crate::remote::{self, How};
use crate::ssh_seen::{self, Put};
use crate::{cli, control, store, update};

/// For a build of Ember that has no release for the server's system: the program
/// to send instead.
const BINARY_ENV: &str = "EMBER_SERVER_BINARY";

/// Everything a yes allows, one thing per line.
pub fn steps(host: &str) -> Vec<String> {
    let from = match std::env::var_os(BINARY_ENV) {
        Some(f) => format!("from {}", f.to_string_lossy()),
        None => "about 4 MB, from Ember's GitHub release".into(),
    };
    vec![
        format!(
            "Put one program on {host}: ~/.local/bin/ember (version {}, {from}). If Ember is already there, that one is used and not changed.",
            update::current_version()
        ),
        "Add Ember's hook to the settings of each AI tool it finds in your home folder there, such as ~/.claude/settings.json. A few tools get a small plugin file instead. An old file is kept next to it, ending in .ember-backup.".into(),
        "Ask Claude Code there to keep its sessions for a year (cleanupPeriodDays), if it's there and you haven't set that yourself.".into(),
        "Keep a log there, in ~/.ember: times, project names and tool names. Never prompts, code or file names.".into(),
        "Read that log from this computer over your own ssh from then on.".into(),
    ]
}

/// What it leaves alone, and when to say no.
pub const LIMITS: &str = "It uses no sudo, and changes no other account and no shell startup file.";
pub const SHARED: &str =
    "Say no if other people use this account too: their AI time would count as yours.";

/// `ember remote add HOST --install`.
pub fn install_cmd(host: &str) -> Result<(), String> {
    use std::io::{BufRead, IsTerminal, Write};
    may_set_up(host)?;
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return Err(format!(
            "this puts Ember on {host}, so it asks you first, and there is no terminal to ask in. Run it in a terminal yourself. Nothing was changed."
        ));
    }
    println!("Count AI tools on {host}?\n\nIf you say yes, Ember connects to it and does this:");
    for (i, s) in steps(host).iter().enumerate() {
        println!("  {}. {s}", i + 1);
    }
    println!("\n{LIMITS}\n{SHARED}\nUndo it any time: ember remote remove {host} --uninstall\n");
    print!("Set up Ember on {host}? [y/N] ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    let read = std::io::stdin().lock().read_line(&mut line);
    if !read.is_ok_and(|n| n > 0) {
        println!();
        return Err("no answer, so nothing was changed".into());
    }
    if !cli::is_yes(&line) {
        // One that is already added stays; this no is only about the rest.
        if !remote::is_added(host)? {
            ssh_seen::refuse(host)?;
        }
        println!("Nothing was changed, and Ember won't ask about {host} again. If you change your mind, run this command again.");
        return Ok(());
    }
    set_up(host, &mut |s| println!("{s}"))
}

fn may_set_up(host: &str) -> Result<(), String> {
    ssh_seen::check(host)?;
    if control::load(&store::ensure_dir()?)?.paused {
        return Err("Ember is paused here. Run `ember resume` first.".into());
    }
    remote::check_may_sync()
        .map_err(|_| "another computer reads this one's time over SSH, so add the server on that computer instead".into())
}

/// Do it. Only after a yes to [`steps`]. `say` gets what a person should see.
pub fn set_up(host: &str, say: &mut dyn FnMut(&str)) -> Result<(), String> {
    may_set_up(host)?;
    alone(|| {
        say(&format!("Connecting to {host}..."));
        let there = probe(host)?;
        let mut put_now = false;
        match &there.program {
            Program::Ember(v) => say(&format!("Ember {v} is already there, so that one is used.")),
            Program::Other => {
                return Err(format!(
                    "{host} already has another program called `ember`, and putting this one next to it could break things there. Nothing was changed."
                ))
            }
            Program::None => {
                let bytes = program_for(&there)?;
                ssh_seen::change(|h| {
                    h.put.retain(|p| p.host != host);
                    h.put.push(Put {
                        host: host.into(),
                        version: update::current_version().into(),
                        at: store::now(),
                    });
                })?;
                say(&format!("Putting Ember on {host}..."));
                send_program(host, bytes)?;
                put_now = true;
            }
        }
        if !remote::is_added(host)? {
            if let Err(e) = remote::claim(host, How::Careful) {
                return Err(if put_now { roll_back(host, e) } else { e });
            }
        }
        ssh_seen::settled(host)?;
        let done = remote::run_there(host, "setup all --write", How::Careful).map_err(|e| {
            format!("{host} is added, but its AI tools could not all be connected: {e}\nFix that, then run `ember remote add {host} --install` again. It goes on from here.")
        })?;
        let mut connected = false;
        for line in done.lines().map(remote::plain) {
            // Not its advice about signing in: this server doesn't.
            if [
                "Installed Ember into",
                "Ember is already installed",
                "Found:",
            ]
            .iter()
            .any(|p| line.starts_with(p))
            {
                connected = true;
                say(&format!("  {host}: {line}"));
            }
        }
        say(&format!(
            "Done. Time with AI tools on {host} counts from now on. Restart any that are open there."
        ));
        if !connected {
            say(&format!("No AI tools that need a hook were found there. If you add one later, run `ember remote add {host} --install` again."));
        }
        say(&format!("Undo: ember remote remove {host} --uninstall"));
        Ok(())
    })
}

/// `ember remote remove HOST --uninstall`.
pub fn uninstall(host: &str) -> Result<(), String> {
    ssh_seen::check(host)?;
    let ours = ssh_seen::load(&store::data_dir()?)?
        .put
        .iter()
        .any(|p| p.host == host);
    let added = remote::is_added(host)?;
    if !added && !ours {
        return Err(format!("{host} is not on the list."));
    }
    if !ours {
        remote::remove(host)?;
        println!("Ember was on {host} before `--install`, so it stays there. To take it off, run `ember setup all --remove --write` there and delete the program.");
        return Ok(());
    }
    alone(|| {
        // Before letting go of anything, so a server that is off can be tried again.
        let there = probe(host).map_err(|e| format!("{e}\nNothing was changed."))?;
        if added {
            remote::remove(host)?;
        }
        if matches!(there.program, Program::Ember(_)) {
            let out = remote::run_there(host, "setup all --remove --write", How::Careful)
                .map_err(|e| {
                    format!("Ember's hooks could not all be taken out, so the program stays: {e}\nFix that, then run this again.")
                })?;
            for line in out.lines().filter(|l| l.starts_with("Removed Ember from")) {
                println!("  {host}: {}", remote::plain(line));
            }
            take_off(host)?;
            println!("Deleted ~/.local/bin/ember on {host}.");
        }
        ssh_seen::change(|h| h.put.retain(|p| p.host != host))?;
        println!("Its log is still there, in ~/.ember, and so are the .ember-backup files. Delete them there if you like: this computer has the time already.\nClaude Code's cleanupPeriodDays, in ~/.claude/settings.json there, stays as it is too.");
        Ok(())
    })
}

/// One setup at a time, from the app and the command line together.
fn alone<T>(f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    const LOCK: &str = "server_setup";
    let lock = store::ensure_dir()?.join(format!("{LOCK}.lock"));
    if lock.exists() && !store::lock_is_stale(&lock) {
        return Err("Ember is setting up a server right now. Try again when it's done.".into());
    }
    store::locked(LOCK, f)
}

// ------------------------------------------------------------ on the server

#[derive(Debug, Clone, PartialEq, Eq)]
enum Program {
    None,
    Ember(String),
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct There {
    os: String,
    arch: String,
    program: Program,
}

/// Looks and changes nothing. In `sh -c '...'` as one line without `'`, `\` or
/// `!`, because it first goes through whatever login shell the account has.
const PROBE: &str = r#"sh -c 'p="$HOME/.local/bin/ember"; PATH="$HOME/.local/bin:$HOME/.cargo/bin:$PATH"; echo "ember-probe os $(uname -s)"; echo "ember-probe arch $(uname -m)"; if [ -d "$HOME" ] && [ -w "$HOME" ]; then echo "ember-probe home ok"; fi; if [ -e "$p" ] || [ -L "$p" ]; then echo "ember-probe taken yes"; fi; if e=$(command -v ember); then echo "ember-probe version $("$e" --version </dev/null 2>/dev/null | head -n 1)"; fi; echo "ember-probe end ok"'"#;

/// Put what comes in at `~/.local/bin/ember`, whole or not at all: `SIZE` bytes,
/// checked and tried out under another name first. `ln` fails if there is
/// something at that name, even one that appeared a moment ago.
const PUT: &str = r#"sh -c 'd="$HOME/.local/bin"; t="$d/.ember-new"; clean() { rm -f "$t"; }; trap clean EXIT; trap "exit 75" HUP INT TERM; mkdir -p "$d" || exit 71; clean; cat > "$t"; [ "$(wc -c < "$t")" -eq SIZE ] || exit 72; chmod 755 "$t" || exit 72; "$t" --version </dev/null >/dev/null 2>&1 || exit 73; ln "$t" "$d/ember" || exit 74; echo "ember-put ok"'"#;

/// Delete it, if it is Ember.
const TAKE_OFF: &str = r#"sh -c 'p="$HOME/.local/bin/ember"; if [ -e "$p" ]; then case "$("$p" --version </dev/null 2>/dev/null)" in "ember "[0-9]*) rm -f "$p" || exit 71 ;; *) exit 74 ;; esac; fi; echo "ember-gone ok"'"#;

const LIMIT: Duration = Duration::from_secs(45);
/// 4 MB over a very slow line.
const SEND_LIMIT: Duration = Duration::from_secs(900);

fn probe(host: &str) -> Result<There, String> {
    let a = remote::ssh(host, PROBE, How::Careful, None, LIMIT)?;
    if a.code == Some(255) {
        return Err(remote::failure(host, a.code, &a.err));
    }
    read_probe(&a.out).map_err(|e| format!("{host} {e}. Nothing was changed."))
}

fn read_probe(out: &str) -> Result<There, String> {
    let field = |name: &str| {
        out.lines()
            .filter_map(|l| l.strip_prefix("ember-probe "))
            .filter_map(|l| l.split_once(' '))
            .find(|(k, _)| *k == name)
            .map(|(_, v)| remote::plain(v.trim()))
    };
    if field("end").is_none() {
        return Err("didn't answer the way a Linux or Mac server does".into());
    }
    if field("home").is_none() {
        return Err("has no home folder Ember can write to".into());
    }
    let program = match (field("version"), field("taken")) {
        (Some(v), _) => match v.strip_prefix("ember ").map(update::parse_version) {
            Some(Some([a, b, c])) => Program::Ember(format!("{a}.{b}.{c}")),
            _ => Program::Other,
        },
        // A file that can't be run.
        (None, Some(_)) => Program::Other,
        (None, None) => Program::None,
    };
    Ok(There {
        os: field("os").unwrap_or_default(),
        arch: field("arch").unwrap_or_default(),
        program,
    })
}

/// The release file for what `uname` says.
fn asset(there: &There) -> Option<&'static str> {
    let os = match there.os.as_str() {
        "Linux" => "linux",
        "Darwin" => "macos",
        _ => return None,
    };
    let arch = match there.arch.as_str() {
        "x86_64" | "amd64" => "x86_64",
        "aarch64" | "arm64" => "aarch64",
        _ => return None,
    };
    update::asset_name(os, arch)
}

fn program_for(there: &There) -> Result<Vec<u8>, String> {
    let unchanged = "Nothing was changed on the server.";
    if let Some(file) = std::env::var_os(BINARY_ENV) {
        return std::fs::read(&file)
            .map_err(|e| format!("cannot read {}: {e}. {unchanged}", file.to_string_lossy()));
    }
    let name = asset(there).ok_or(format!(
        "there is no Ember for {} {} yet. {unchanged}",
        there.os, there.arch
    ))?;
    update::release_binary(&update::UreqHttp, update::current_version(), name)
        .map_err(|e| format!("could not get Ember for the server: {e}"))
}

fn send_program(host: &str, bytes: Vec<u8>) -> Result<(), String> {
    let command = PUT.replace("SIZE", &bytes.len().to_string());
    let a = match remote::ssh(host, &command, How::Careful, Some(bytes), SEND_LIMIT) {
        Ok(a) if a.code == Some(0) && a.out.lines().any(|l| l == "ember-put ok") => return Ok(()),
        Ok(a) => a,
        Err(e) => return Err(roll_back(host, e)),
    };
    // The command said why: it cleaned up after itself, and put nothing there.
    let why = match a.code {
        Some(71) => format!("could not make the folder ~/.local/bin on {host}"),
        Some(72) => format!("Ember didn't arrive whole on {host}, maybe because its disk is full"),
        Some(73) => format!("{host} won't run programs from its home folder"),
        Some(74) => format!("could not put Ember at ~/.local/bin/ember on {host}"),
        // Cut off: it may have been done or not.
        code => return Err(roll_back(host, remote::failure(host, code, &a.err))),
    };
    forget_put(host);
    Err(format!("{why}. Nothing was put there."))
}

fn forget_put(host: &str) {
    let _ = ssh_seen::change(|h| h.put.retain(|p| p.host != host));
}

fn take_off(host: &str) -> Result<(), String> {
    let a = remote::ssh(host, TAKE_OFF, How::Careful, None, LIMIT)?;
    match a.code {
        Some(0) if a.out.lines().any(|l| l == "ember-gone ok") => Ok(()),
        Some(74) => Err(format!(
            "~/.local/bin/ember on {host} isn't Ember any more, so it was left there"
        )),
        code => Err(remote::failure(host, code, &a.err)),
    }
}

/// Setting up failed with `why` after the program was (or may have been) put there.
fn roll_back(host: &str, why: String) -> String {
    match take_off(host) {
        Ok(()) => {
            forget_put(host);
            format!("{why}\nThe Ember program was taken off {host} again.")
        }
        Err(e) => format!(
            "{why}\nEmber may still be on {host}, at ~/.local/bin/ember, because it couldn't be taken off again: {e}\nTo go on, run `ember remote add {host} --install` again. To take it off: ember remote remove {host} --uninstall"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_probe_tells_ember_from_another_program() {
        let base = "Welcome!\nember-probe os Linux\nember-probe arch x86_64\nember-probe home ok\n";
        let read = |more: &str| read_probe(&format!("{base}{more}ember-probe end ok\n"));
        assert_eq!(read("").unwrap().program, Program::None);
        assert_eq!(
            read("ember-probe taken yes\nember-probe version ember 0.1.2\n")
                .unwrap()
                .program,
            Program::Ember("0.1.2".into())
        );
        // The Ember.js command line has the same name.
        for other in ["ember-cli: 5.4.0", "", "ember x\u{1b}[2J"] {
            let there = read(&format!("ember-probe version {other}\n")).unwrap();
            assert_eq!(there.program, Program::Other, "{other:?}");
        }
        assert_eq!(
            read("ember-probe taken yes\n").unwrap().program,
            Program::Other
        );
        assert!(read_probe(base).is_err(), "cut short");
        assert!(read_probe("ember-probe os Linux\nember-probe end ok\n").is_err());
        assert!(read_probe("'sh' is not recognized").is_err());
    }

    #[test]
    fn the_release_file_fits_the_server() {
        let there = |os: &str, arch: &str| There {
            os: os.into(),
            arch: arch.into(),
            program: Program::None,
        };
        assert_eq!(asset(&there("Linux", "x86_64")), Some("ember-linux-x86_64"));
        assert_eq!(asset(&there("Linux", "aarch64")), Some("ember-linux-arm64"));
        assert_eq!(asset(&there("Darwin", "arm64")), Some("ember-macos-arm64"));
        assert_eq!(asset(&there("Linux", "armv7l")), None);
        assert_eq!(asset(&there("FreeBSD", "amd64")), None);
    }

    #[test]
    fn commands_survive_any_login_shell() {
        for c in [PROBE, PUT, TAKE_OFF] {
            let inner = c
                .strip_prefix("sh -c '")
                .unwrap()
                .strip_suffix('\'')
                .unwrap();
            assert!(!inner.contains(['\'', '\\', '!', '\n']), "{inner}");
        }
    }

    #[test]
    fn the_question_names_everything_it_does() {
        let all = steps("me@devbox").join("\n");
        for part in [
            "~/.local/bin/ember",
            "~/.ember",
            "settings",
            ".ember-backup",
            "me@devbox",
        ] {
            assert!(all.contains(part), "{part}");
        }
    }
}
