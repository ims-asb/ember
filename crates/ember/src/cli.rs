// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember`: the local agent and command line.
//!
//! Commands:
//!   ember hook <claude-code|cursor|copilot|gemini|opencode|kilo|qwen|amp|antigravity|droid|windsurf|junie>  read an AI tool hook event from stdin and log it
//!   ember event <kind> [--project NAME] [--tool NAME]
//!                                 log a human event (human_edit, test_run, commit)
//!   ember report [--days N]       credited time per project
//!   ember explain [--date YYYY-MM-DD] [--project NAME] [--all]
//!                                 where one day's time went, and the rule behind each action
//!   ember explain --web [--days N] [--date YYYY-MM-DD] [--project NAME] [--out FILE]
//!                                 the same as a page, a week at a time
//!   ember map [FILE] [--project NAME]
//!                                 which files your hours went into, and what you changed again;
//!                                 with FILE, its lines and the time behind them
//!   ember map --web [--project NAME] [--out FILE]
//!                                 the same as a page
//!   ember move --from OLD --to NEW [--date YYYY-MM-DD [--start HH:MM] [--end HH:MM]]
//!                                 put wrongly filed time under the right project
//!                                 (the log itself is never edited)
//!   ember move [list | undo [NUMBER]]
//!                                 see the moves made here, or take one back
//!   ember recap [--date YYYY-MM-DD]
//!                                 one week, by day and by project
//!   ember verify                  check the local log has not been edited
//!   ember journal [--project NAME] [--hours N] [--print]
//!                                 draft a devlog entry from local data
//!   ember export [--days N]       per-day totals as JSON: exactly what a sync would send
//!   ember login [--server URL] --browser   (sign in with Hack Club in your browser)
//!   ember login --server URL [--token TOKEN]
//!                                 (without --token: reads EMBER_TOKEN, or asks for it)
//!   ember sync [--days N]          send daily totals (the export) to the server
//!                                 (hooks also do this on their own, at most every
//!                                 5 minutes, once you've logged in; EMBER_AUTO_SYNC=0
//!                                 turns that off)
//!   ember devices [remove ID_PREFIX]
//!                                 list the computers this account syncs from, or
//!                                 retire one (its counted time stays)
//!   ember remote [list | add HOST [--install | --setup] | skip HOST | remove HOST [--uninstall]
//!                 | pull [HOST] | watch | release]
//!                                 count the AI agents you run on a server over SSH
//!   ember wsl [list | add [DISTRO] [--user NAME] [--setup] | remove DISTRO | read]
//!                                 on Windows: count the AI tools you run in WSL
//!   ember link [GITHUB_URL] [--project NAME]
//!                                 link a project to its GitHub repo (default: this repo's origin)
//!   ember setup [--yes]   set up your tools and editors, then offer to sign in
//!   ember setup <claude-code|cursor|copilot|gemini|opencode|kilo|qwen|amp|antigravity|droid|windsurf|junie|git|browser|vscode|jetbrains|terminal|all> [--write] [--remove [--this-copy]]
//!                                 show (or install) Ember's hooks. `all --remove --this-copy` is
//!                                 for uninstalling: what runs another copy of Ember stays
//!   ember account export [--out FILE]
//!                                 save everything the server holds about you, as JSON
//!   ember account delete          delete your server account (asks you to type your
//!                                 username); your local log stays
//!   ember update [--check]        replace this binary with the latest release (checks its SHA-256)
//!   ember auto [on|off activity|hackatime|hand-coding|hand-edits|servers] [--yes]
//!                                 list the automatic things and turn each on or off
//!   ember auto on|off hackatime-send [--project NAME] [--yes]
//!                                 send the hours Ember credits to your own Hackatime
//!   ember wakatime [on [--yes]|off|status]
//!                                 send editor WakaTime plugins' time to Ember as well as to where
//!                                 it went before (off restores)
//!   ember leaderboard [join|leave|status] [PROGRAM]
//!                                 show up on the public daily and weekly boards, or with
//!                                 PROGRAM on that program's weekly board (both off by default)
//!   ember doctor                  check that tracking works, with a fix for anything that doesn't
//!   ember import                  read new Codex, Cline, Roo Code and Kilo Code sessions now (report, sync, export
//!                                 and receipt also do this on their own)
//!   ember goal [set HOURS [--daily|--weekly] [--project NAME] | clear [--daily|--weekly] [--project NAME]]
//!                                 a daily or weekly time goal, and your progress
//!   ember private <on|off> [--project NAME]
//!                                 hide (or show) a project's name on your public profile
//!   ember read-check [--days N]   how many AI lines were on your screen in VS Code before you
//!                                 committed them (never changes your time)
//!   ember receipt [--project NAME] [--hours N] [--kindle NAME] [--read-check] [--tries] [--out FILE] [--submit [--yes]]
//!                                 proof for submitted hours (other projects redacted);
//!                                 --submit shows what will be public and asks first
//!   ember tries [--days N]        how often your tests or program failed in a terminal before they
//!                                 worked (never changes your time)
//!   ember tokens <on|off>         opt in to local token stats per model (never uploaded)
//!   ember tokens [--days N]       tokens per model, read from Claude Code and Codex logs
//!   ember lookback                hours with Claude Code from before you had Ember, read from
//!                                 its own files: not verified, and never sent or in a receipt
//!   ember token rotate            get a new token (the old one stops working)
//!   ember logout [--revoke [--yes]]
//!                                 forget the token here; --revoke also turns it off on the server

use std::io::{IsTerminal, Read};

use crate::{
    activity, appctl, args, claude_code, codex, commits, control, device, diffstat, doctor,
    editors, explain, explain_page, goals, gone, hackatime, hackatime_send, handedits, hooks,
    journal, kindle, logread, lookback, moves, native_host, plugins, preview, readcheck, remote,
    session_notes, setup, ssh_seen, store, sync, taskui, terminal, timemap, tokens, tries, turns,
    tz, update, wakatime, wsl,
};
use std::process::ExitCode;

use ember_core::{credit, DiffStat, Event, EventKind, Filed, Rules};

const USAGE: &str = "usage:
  ember hook <claude-code|cursor|copilot|gemini|opencode|kilo|qwen|amp|antigravity|droid|windsurf|junie>
  ember event <human_edit|test_run|commit> [--project NAME] [--tool NAME] [--secs N]
  ember report [--days N]
  ember explain [--date YYYY-MM-DD] [--project NAME] [--all]
  ember explain --web [--days N] [--date YYYY-MM-DD] [--project NAME] [--out FILE]
  ember map [FILE] [--project NAME]
  ember map --web [--project NAME] [--out FILE]
  ember missing [--date YYYY-MM-DD] [--start HH:MM] [--end HH:MM] [--send [--kind KIND] [--note TEXT] [--yes]]
  ember move --from OLD --to NEW [--date YYYY-MM-DD [--start HH:MM] [--end HH:MM]]
  ember move [list | undo [NUMBER]]
  ember verify
  ember journal [--project NAME] [--hours N] [--print]
  ember export [--days N]
  ember login [--server URL] --browser
  ember login --server URL [--token TOKEN]   (--token lands in your shell history;
                                              prefer EMBER_TOKEN or the prompt)
  ember sync [--days N]
  ember devices [remove ID_PREFIX]
  ember remote [list | add HOST [--install | --setup] | skip HOST | remove HOST [--uninstall]
                | pull [HOST] | watch | release]
  ember wsl [list | add [DISTRO] [--user NAME] [--setup] | remove DISTRO [--user NAME] | read]
  ember link [GITHUB_URL] [--project NAME]
  ember setup [--yes]   set up your tools and editors, then offer to sign in
  ember setup <claude-code|cursor|copilot|gemini|opencode|kilo|qwen|amp|antigravity|droid|windsurf|junie|git|browser|vscode|jetbrains|terminal|all> [--write] [--remove [--this-copy]]
  ember goal [set HOURS [--daily|--weekly] [--project NAME] | clear [--daily|--weekly] [--project NAME]]
  ember private <on|off> [--project NAME]
  ember read-check [--days N]
  ember receipt [--project NAME] [--hours N] [--kindle NAME] [--read-check] [--tries] [--out FILE] [--submit [--yes]]
  ember tries [--days N]
  ember tokens <on|off>
  ember tokens [--days N]
  ember lookback
  ember token rotate
  ember logout [--revoke [--yes]]
  ember pause [--for 30m|2h|tomorrow] | resume
  ember exclude [FOLDER] [--list]
  ember include [FOLDER]
  ember status
  ember live
  ember doctor
  ember kindle <record|pause|resume|verify|receipt|review|stitch> [--name N] [--every SECS] [--low-cpu] [--camera DEVICE] [--app NAMES]
  ember kindle <share|links|unshare> [--name N] [--days N] [--link ID] [--all]
  ember kindle auto [on|off]
  ember account export [--out FILE]
  ember account delete [--yes-delete-USERNAME]
  ember update [--check]
  ember update --notices <on|off>   the new-version note after `ember report`
  ember import
  ember leaderboard [join|leave|status] [PROGRAM]
  ember auto [on|off activity|hackatime|hand-coding|hand-edits|servers] [--yes]
  ember auto on|off hackatime-send [--project NAME] [--yes]
  ember wakatime [on [--yes]|off|status]";

/// The short, friendly overview shown by `ember` and `ember help`.
fn overview(next: &str) -> String {
    format!(
        "Ember tracks the time you spend building with AI. Everything stays on your\n\
         computer until you choose to sign in.\n\
         \n\
         Start here\n\
         \x20 ember setup               connect your AI tools and editors, then offer to sign in\n\
         \x20 ember doctor              check that tracking works, with a fix for anything that doesn't\n\
         \x20 ember report              see your time\n\
         \x20 ember missing             time isn't there? see why\n\
         \n\
         When you want a profile and receipts\n\
         \x20 ember login --browser                sign in (add --server URL for your program's own server)\n\
         \x20 ember sync                           send your daily totals\n\
         \x20 ember receipt --submit               send a receipt a reviewer can check\n\
         \n\
         Also handy: ember status, pause, resume, exclude, goal, leaderboard, update.\n\
         Every command: ember help --all\n\
         \n\
         Next step: {next}\n"
    )
}

/// The one thing to do next, from what is set up on this computer.
fn next_step() -> String {
    let log_empty = store::data_dir()
        .map(|d| std::fs::metadata(d.join("ledger.jsonl")).map_or(true, |m| m.len() == 0))
        .unwrap_or(true);
    let tools = appctl::connected().is_ok_and(|on| !on.is_empty());
    if log_empty && !tools {
        "run `ember setup`".into()
    } else if log_empty {
        "use your AI tool as usual, then run `ember report`".into()
    } else if sync::load_config().is_err() {
        "run `ember report`. To sign in later: `ember login --browser`".into()
    } else {
        "run `ember report`, or `ember doctor` if something looks off".into()
    }
}

/// Don't die with a panic message when the reader of our output goes away
/// (`ember export | head`).
#[cfg(unix)]
fn default_sigpipe() {
    extern "C" {
        fn signal(sig: i32, handler: usize) -> usize;
    }
    // SAFETY: restores the default action for SIGPIPE (13), as most CLI tools have.
    unsafe {
        signal(13, 0);
    }
}

#[cfg(not(unix))]
fn default_sigpipe() {}

pub fn run() -> ExitCode {
    default_sigpipe();
    update::cleanup_old_binary();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    // A browser on Windows starts us with its own arguments, not a command.
    if native_host::launched_by_browser(&args) {
        return result(native_host::serve());
    }
    if let Err(msg) = args::check(&args) {
        eprintln!("ember: {msg}");
        return ExitCode::from(2);
    }
    let args = args::flags_last(&args);
    match args.as_slice() {
        [] | ["help"] | ["--help"] | ["-h"] => {
            print!("{}", overview(&next_step()));
            return ExitCode::SUCCESS;
        }
        ["help", "--all"] => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        ["--version"] | ["-V"] | ["version"] => {
            println!("ember {}", update::current_version());
            return ExitCode::SUCCESS;
        }
        _ => {}
    }
    match args.as_slice() {
        ["hook", tool] => {
            // A hook must never break the AI tool, so errors are reported but never fatal.
            if let Err(err) = run_hook(tool) {
                eprintln!("ember: {err}");
            }
            update::auto_tick();
            ExitCode::SUCCESS
        }
        ["event", kind, rest @ ..] => result(log_event(kind, rest)),
        ["report", rest @ ..] => {
            let done = report(rest);
            if done.is_ok() {
                tell_news();
                activity::start_if_alone();
                ssh_seen::tell();
                update::report_notice();
                update::auto_tick();
            }
            result(done)
        }
        ["explain", rest @ ..] => result(explain_cmd(rest)),
        ["map", rest @ ..] => result(map_cmd(rest)),
        ["missing", rest @ ..] => {
            import_quietly();
            result(crate::missing::run(rest))
        }
        ["move", rest @ ..] => {
            import_quietly();
            result(moves::run(rest))
        }
        ["recap", rest @ ..] => result(recap_cmd(rest)),
        ["verify"] => result(verify()),
        ["journal", rest @ ..] => result(write_journal(rest)),
        ["export", rest @ ..] => result(export(rest)),
        ["login", rest @ ..] => result(login(rest)),
        ["sync", rest @ ..] => result(run_sync(rest)),
        ["devices", rest @ ..] => result(device::run(rest)),
        ["remote", rest @ ..] => result(remote::run(rest)),
        ["wsl", rest @ ..] => result(wsl::run(rest)),
        ["link", rest @ ..] => result(link(rest)),
        ["goal", rest @ ..] => result(goal(rest)),
        ["private", mode, rest @ ..] => result(set_private(mode, rest)),
        ["receipt", rest @ ..] => result(make_receipt(rest)),
        ["read-check", rest @ ..] => result(readcheck::run(rest)),
        ["tries", rest @ ..] => result(tries::run(rest)),
        ["tries-note", what, rest @ ..] => result(tries::note(what, rest)),
        ["update", rest @ ..] => result(update::run(rest)),
        [update::REFRESH_COMMAND] => {
            update::refresh();
            ExitCode::SUCCESS
        }
        [update::AUTO_COMMAND] => {
            update::auto_run();
            ExitCode::SUCCESS
        }
        ["apps", rest @ ..] => result(crate::apps::run(rest)),
        ["pause"] => result(pause(true)),
        ["pause", rest @ ..] => result(pause_for(rest)),
        ["resume"] => result(pause(false)),
        ["exclude", rest @ ..] => result(exclude_cmd(rest)),
        ["include", rest @ ..] => result(include_cmd(rest)),
        ["status"] => {
            let done = status();
            tell_news();
            activity::start_if_alone();
            ssh_seen::tell();
            result(done)
        }
        ["live"] => result(live_cmd()),
        ["doctor"] => doctor::run_cli(),
        ["kindle", rest @ ..] => result(kindle::run(rest)),
        ["tokens", rest @ ..] => result(tokens::run(rest)),
        ["lookback"] => result(lookback::run()),
        ["token", "rotate"] => result(rotate_cmd()),
        ["logout", rest @ ..] => result(logout(rest)),
        ["account", "export", rest @ ..] => result(account_export(rest)),
        ["account", "delete", rest @ ..] => result(account_delete(rest)),
        ["import"] => result(import_cmd()),
        ["leaderboard", rest @ ..] => result(leaderboard(rest)),
        ["wakatime", rest @ ..] => result(wakatime::run(rest)),
        ["auto", "on", "hand-edits"] => result(handedits::set(true)),
        ["auto", "off", "hand-edits"] => result(handedits::set(false)),
        ["auto", "on", "activity"] => result(activity::set(true)),
        ["auto", "off", "activity"] => result(activity::set(false)),
        ["auto", "on", "hand-coding"] => result(activity::set_alone(true)),
        ["auto", "off", "hand-coding"] => result(activity::set_alone(false)),
        ["auto", "on", "servers"] => result(ssh_seen::set(true)),
        ["auto", "off", "servers"] => result(ssh_seen::set(false)),
        ["activity-watch"] => result(activity::watch()),
        ["wakatime-relay"] => result(crate::relay::run()),
        ["hand-watch"] => result(handedits::watch()),
        ["auto", on @ ("on" | "off"), "hackatime-send", rest @ ..] => {
            result(hackatime_send::run(*on == "on", rest))
        }
        ["auto", rest @ ..] => result(hackatime::auto_run(rest)),
        ["native-host", ..] => result(native_host::serve()),
        ["setup", "all", rest @ ..] if rest.contains(&"--remove") => result(remove_all(
            rest.contains(&"--write"),
            rest.contains(&"--this-copy"),
        )),
        ["setup", "all", rest @ ..] => result(setup_all(rest.contains(&"--write"))),
        // The install scripts ask this to tell whether plain `ember setup` works.
        ["setup", "--check"] => ExitCode::SUCCESS,
        ["setup"] => result(setup_guided(false)),
        ["setup", "--yes"] => result(setup_guided(true)),
        ["setup", target, rest @ ..] if rest.contains(&"--remove") => {
            result(remove_setup(target, rest.contains(&"--write"), |_| false))
        }
        ["setup", target, rest @ ..] => {
            result(run_setup(target, rest.contains(&"--write"), Say::Next))
        }
        [name, ..] if !args::is_command(name) && !name.starts_with('-') => {
            eprintln!("ember: `{name}` isn't a command. Run `ember help` for the short list.");
            ExitCode::from(2)
        }
        [name, ..] => {
            // A real command, used the wrong way.
            match args::usage_for(name) {
                Some(usage) => eprintln!("ember: that isn't how `{name}` is used.\nusage: {usage}"),
                None => eprintln!("ember: that isn't how `{name}` is used.\n{USAGE}"),
            }
            ExitCode::from(2)
        }
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn result(r: Result<(), String>) -> ExitCode {
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("ember: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run_hook(tool: &str) -> Result<(), String> {
    // Read bytes, not text: stray bytes that aren't UTF-8 must not stop the
    // reply the AI tool is waiting for.
    let mut raw = Vec::new();
    std::io::stdin()
        .read_to_end(&mut raw)
        .map_err(|e| e.to_string())?;
    let input = String::from_utf8_lossy(&raw).into_owned();
    let mut earlier = Vec::new();
    let event = match tool {
        // Cursor also runs these hooks. If its own hooks are set up, they log it.
        "claude-code"
            if setup::home().is_ok_and(|home| editors::logged_by_cursor_hooks(&input, &home)) =>
        {
            None
        }
        "claude-code" => {
            let start = std::env::var_os("CLAUDE_PROJECT_DIR").filter(|d| !d.is_empty());
            let start = start.as_ref().map(std::path::Path::new);
            earlier = claude_code::from_hook(&input, store::now(), &store::data_dir()?, start)?;
            earlier.pop()
        }
        "cursor" => {
            // Answer Cursor first so a logging problem can never block a prompt.
            if let Some(reply) = hooks::cursor_reply(&input) {
                println!("{reply}");
            }
            editors::from_cursor(&input, store::now(), &store::data_dir()?)?
        }
        "copilot" => {
            println!("{}", hooks::copilot_reply());
            earlier = turns::from_hook(tool, &input, store::now(), &store::data_dir()?)?;
            earlier.pop()
        }
        "gemini" => {
            // Gemini CLI parses stdout as JSON, so answer first and print nothing else.
            println!("{}", hooks::gemini_reply());
            earlier = turns::from_hook(tool, &input, store::now(), &store::data_dir()?)?;
            earlier.pop()
        }
        "opencode" => hooks::from_opencode(&input, store::now())?,
        "kilo" => hooks::from_kilo(&input, store::now())?,
        "qwen" => {
            println!("{}", hooks::qwen_reply());
            earlier = turns::from_hook(tool, &input, store::now(), &store::data_dir()?)?;
            earlier.pop()
        }
        "antigravity" => {
            println!("{}", hooks::antigravity_reply(&input));
            editors::from_antigravity(&input, store::now(), &store::data_dir()?)?
        }
        "amp" => hooks::from_amp(&input, store::now())?,
        // Droid reads hook stdout like Claude Code does: print nothing.
        "droid" => hooks::from_droid(&input, store::now())?,
        "windsurf" => hooks::from_windsurf(&input, store::now())?,
        // Junie adds hook stdout to the model's context: print nothing.
        "junie" => hooks::from_junie(&input, store::now(), &store::data_dir()?)?,
        other => return Err(format!("unknown tool `{other}`")),
    };
    if let Some(event) = event {
        earlier.push(event.clone());
        // Only tools checked to name the same session in every hook. The others
        // share one session, as before.
        if SESSION_TOOLS.contains(&tool) {
            if let Some(id) = session_notes::id_in(&input) {
                earlier = session_notes::tagged(earlier, &id);
                earlier = gone::follow(earlier, &id, &input, &store::data_dir()?);
            }
        } else if matches!(tool, "cursor" | "antigravity") {
            if let Some(id) = editors::chat_id(&input) {
                earlier = session_notes::tagged(earlier, &id);
            }
        }
        // A stop that is only found out later is logged after what came in
        // between. Going back past that would look like a changed clock.
        if earlier.iter().any(|e| e.ts < store::now()) {
            let last = store::last_ts().unwrap_or(i64::MIN);
            for e in &mut earlier {
                e.ts = e.ts.max(last);
            }
        }
        store::append_all(earlier)?;
        sync::maybe_auto_sync();
        handedits::after_hook(&input, &event);
        let _ = activity::start();
        crate::relay::start_if_wanted();
    }
    Ok(())
}

/// Say what counts by default before it starts, each thing once.
fn tell_news() {
    activity::tell();
    hackatime::tell();
    update::tell();
}

/// Tools whose hooks were seen to name the same session from prompt to stop.
const SESSION_TOOLS: &[&str] = &[
    "claude-code",
    "copilot",
    "gemini",
    "qwen",
    "opencode",
    "kilo",
];

/// Tools `ember setup all` looks for: the name, and the folders any one of
/// which means it is installed. `git` is left out: it is per repository.
pub(crate) const DETECTED_TOOLS: &[(&str, &[&str])] = &[
    ("claude-code", &[".claude"]),
    ("cursor", &[".cursor"]),
    ("copilot", &[".copilot"]),
    ("gemini", &[".gemini"]),
    ("opencode", &[".config/opencode"]),
    ("kilo", &[".config/kilo"]),
    ("qwen", &[".qwen"]),
    ("amp", &[".config/amp"]),
    (
        "antigravity",
        &[".gemini/antigravity", ".gemini/antigravity-cli"],
    ),
    ("droid", &[".factory"]),
    ("windsurf", &[".codeium/windsurf"]),
    ("junie", &[".junie"]),
];

pub(crate) fn detected(home: &std::path::Path, tool: &str, dirs: &[&str]) -> bool {
    dirs.iter().any(|d| home.join(d).is_dir())
        || setup::tool_folder(home, tool).is_some_and(|d| d.is_dir())
}

/// `ember setup all`: set up every supported tool found in your home folder, and
/// add Ember's plugin to the editors you use.
fn setup_all(write: bool) -> Result<(), String> {
    let home = setup::home()?;
    let mut found: Vec<&str> = DETECTED_TOOLS
        .iter()
        .filter(|(tool, dirs)| detected(&home, tool, dirs))
        .map(|(name, _)| *name)
        .collect();
    // `ember remote add` runs this on a server, and what it asked you about there
    // is hooks alone.
    let by_ssh_script =
        std::env::var_os("SSH_CONNECTION").is_some() && !std::io::stdin().is_terminal();
    if !by_ssh_script {
        found.extend(
            plugins::found(&plugins::Places::here(&home))
                .into_iter()
                .map(|p| p.target),
        );
    }
    if found.is_empty() {
        let read = appctl::read_without_setup();
        if read.is_empty() {
            println!("No supported tools found in your home folder. Codex needs no setup.");
        } else {
            println!(
                "Found: {}. Nothing to set up: Ember reads their session files.",
                read.join(", ")
            );
            println!("\nNext step: use your AI tool as usual, then run `ember report`.");
        }
        return Ok(());
    }
    println!("Found: {}.", found.join(", "));
    let failed = set_up_each(&found, write, Say::Change);
    println!("\nCodex needs no setup, and `ember setup git --write` adds the git hook for one repository.");
    if write {
        tell_news();
        if failed.is_empty() {
            println!("{}", after_setup_hint());
        }
    } else {
        println!("\nNext step: run `ember setup all --write` to install these.");
    }
    if failed.is_empty() {
        Ok(())
    } else {
        Err(format!("could not set up: {}", failed.join(", ")))
    }
}

/// How much [`run_setup`] says about what it did.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Say {
    /// One ticked line: plain `ember setup` has already said what it will do.
    Tick,
    /// The file it changed.
    Change,
    /// The file, and what to do next: one tool was asked for by name.
    Next,
}

/// [`run_setup`] for each target. One that fails doesn't stop the others;
/// returns the ones that did.
fn set_up_each<'a>(targets: &[&'a str], write: bool, say: Say) -> Vec<&'a str> {
    let mut failed = Vec::new();
    for target in targets {
        if say != Say::Tick {
            println!("\n== {target} ==");
        }
        if let Err(e) = run_setup(target, write, say) {
            eprintln!("{target}: {e}");
            failed.push(*target);
        }
    }
    failed
}

/// Plain `ember setup`, which the installers run: hook up the tools, add the
/// editor plugins and offer to sign in, asking before each. `yes` answers the
/// first question only: signing in makes a public page, so it is always asked.
fn setup_guided(yes: bool) -> Result<(), String> {
    let home = setup::home()?;
    let terminal = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
    let tools: Vec<String> = appctl::tools_at(&home, &store::self_path())
        .into_iter()
        .filter(|t| t.found)
        .map(|t| (t.tool, t.state))
        .filter(|(tool, state)| *state != "on" && !plugins::is_target(tool))
        .map(|(tool, _)| tool)
        .collect();
    let new_plugins: Vec<plugins::Found> = plugins::found(&plugins::Places::here(&home))
        .into_iter()
        .filter(|p| !p.installed)
        .collect();
    let targets: Vec<&str> = tools
        .iter()
        .map(String::as_str)
        .chain(new_plugins.iter().map(|p| p.target))
        .collect();
    let mut failed = Vec::new();
    // Nobody to ask: say what there is to do and leave everything as it was.
    if !yes && !terminal && targets.is_empty() {
        println!("Nothing new to set up. To sign in (optional): ember login --browser");
        return Ok(());
    }
    if targets.is_empty() {
        println!("Nothing new to set up.");
    } else {
        println!("Ember will:");
        if !tools.is_empty() {
            println!(
                "  add its hooks to {} (each file is backed up first)",
                tools.join(", ")
            );
        }
        for p in &new_plugins {
            println!("  {}", plugins::plan(p.target, &p.editors));
        }
        if tools.iter().any(|t| t == "claude-code") {
            let settings = setup::hook_file_under(&home, "claude-code");
            let old = std::fs::read_to_string(settings).ok();
            if let Some(note) = setup::claude_keep_days_note(old.as_deref()) {
                println!("  {note}");
            }
        }
        if !new_plugins.is_empty() {
            println!("{}", plugins::RECORDS);
        }
        println!("`ember setup all` shows each change, and `ember setup all --remove --write` undoes them.");
        if !yes {
            if !terminal {
                println!("\nNothing was changed. To do it: ember setup --yes");
                return Ok(());
            }
            if !ask("\nDo it now? [Y/n] ", true) {
                println!("Nothing was changed. `ember setup` asks again.");
                return Ok(());
            }
        }
        println!();
        failed = set_up_each(&targets, true, Say::Tick);
    }
    let read = appctl::read_without_setup();
    for tool in &read {
        println!("  ✓ {tool} (nothing to set up: Ember reads its session files)");
    }
    tell_news();
    offer_sign_in(terminal);
    println!(
        "\nRestart any AI tool or editor that is open, work as usual, then run `ember report`.\n\
         To count commits too, run `ember setup git --write` inside a project."
    );
    if let Some(line) = lookback::hint() {
        println!("\n{line}");
    }
    if failed.is_empty() {
        Ok(())
    } else {
        Err(format!("could not set up: {}", failed.join(", ")))
    }
}

/// A yes or no question on the terminal. Just Enter gives `default`; closed
/// input is always no.
fn ask(question: &str, default: bool) -> bool {
    use std::io::{BufRead, Write};
    eprint!("{question}");
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    match std::io::stdin().lock().read_line(&mut line) {
        Ok(0) | Err(_) => false,
        Ok(_) if line.trim().is_empty() => default,
        Ok(_) => is_yes(&line),
    }
}

/// Why signing in later costs something: the server's 6 hour witness window.
const SIGN_IN_SOON: &str =
    "Going to submit hours to a program? Sign in before you start: a receipt can't verify\n\
     work from more than 6 hours before you signed in.";

/// The last step of `ember setup`. A failed sign-in doesn't undo the rest.
fn offer_sign_in(terminal: bool) {
    if sync::load_config().is_ok() || remote::check_may_sync().is_err() {
        return;
    }
    if !terminal {
        println!("\nTo sign in (optional): ember login --browser");
        return;
    }
    eprintln!(
        "\nSigning in is optional. It sends your hours, project names and when you\n\
         worked (never prompts or code) to the server below, where your profile page\n\
         is public: {}\n\
         {SIGN_IN_SOON}",
        sync::DEFAULT_SERVER
    );
    if !ask("Sign in with Hack Club now? [y/N] ", false) {
        println!("Not signing in. Any time later: ember login --browser");
    } else if let Err(e) = login(&["--browser"]) {
        eprintln!("ember: sign-in didn't finish: {e}\nTry again with `ember login --browser`.");
    }
}

/// `ember setup vscode|jetbrains`.
fn set_up_plugin(target: &str, write: bool, say: Say) -> Result<(), String> {
    let places = plugins::Places::here(&setup::home()?);
    let Some(found) = plugins::found(&places)
        .into_iter()
        .find(|p| p.target == target)
    else {
        println!("No editor for this was found on this computer.");
        return Ok(());
    };
    if !write {
        println!(
            "Ember would {}.\n{}\nRun again with --write to do it.",
            plugins::plan(target, &found.editors),
            plugins::RECORDS
        );
        return Ok(());
    }
    let done = plugins::install(target, &places)?;
    if done.is_empty() {
        println!("The plugin you added by hand is left as it is.");
    } else if say == Say::Tick {
        println!("  ✓ plugin for {}", done.join(", "));
    } else {
        println!(
            "Added Ember to {}. Restart the editor to start counting.",
            done.join(", ")
        );
    }
    if say == Say::Next {
        println!("{}", after_setup_hint());
    }
    Ok(())
}

/// What to do once hooks are in place.
fn after_setup_hint() -> String {
    if sync::load_config().is_ok() {
        "\nNext step: use your AI tool as usual, then run `ember report` (or `ember doctor` to check everything).".into()
    } else {
        "\nNext step: use your AI tool as usual, then run `ember report`. Tracking works without signing in;\n\
         to get a profile and receipts, run `ember login --browser` later."
            .into()
    }
}

/// Another copy of Ember that something on this computer still runs.
fn other_copy(home: &std::path::Path) -> Option<String> {
    setup::TOOLS
        .iter()
        .flat_map(|tool| {
            std::fs::read_to_string(setup::hook_file_under(home, tool))
                .map(|text| setup::programs_in(&text, tool))
                .unwrap_or_default()
        })
        .chain(crate::autostart::program(home))
        .chain(native_host::program())
        .chain(terminal::program())
        .find(|program| setup::is_other_copy(program))
}

/// This copy of Ember is going and `other` stays: what both of them use (your art
/// apps, editor plugins and WakaTime settings) is left, and runs `other` from now on.
/// Returns whether there was anything to do.
fn leave_to(other: &str, home: &std::path::Path, write: bool) -> Result<bool, String> {
    let goes = |program: Option<String>| program.is_some_and(|p| !setup::is_other_copy(&p));
    let mut any = false;
    if goes(crate::autostart::program(home)) {
        any = true;
        println!("== starting with your computer ==\nstart {other} instead");
        if write {
            // Hooks write a Windows path with forward slashes.
            let exe = if cfg!(windows) {
                other.replace('/', "\\")
            } else {
                other.to_string()
            };
            crate::autostart::install(home, &exe)?;
        }
    }
    if goes(terminal::program()) {
        any = true;
        println!("== terminal ==\ntell {other} instead");
        if write {
            terminal::hand_to(other)?;
        }
    }
    if goes(native_host::program()) {
        any |= native_host::remove(write)?;
    }
    println!("{other} stays set up, with your art apps and editor plugins.");
    Ok(any)
}

/// The part of `ember setup all --remove` that every copy of Ember shares: what you
/// chose to count, the startup entry, editor plugins and the browser.
fn remove_shared(
    home: &std::path::Path,
    write: bool,
    failed: &mut Vec<&str>,
) -> Result<bool, String> {
    let mut any = false;
    // The startup entry art apps add, and the choices that need it.
    if let Ok(dir) = store::data_dir() {
        let chosen: Vec<String> = crate::control::load(&dir)?.apps.into_keys().collect();
        if !chosen.is_empty() {
            any = true;
            println!(
                "== art apps ==\nstop counting {} and starting with your computer",
                chosen.join(", ")
            );
            if write {
                for id in chosen {
                    if let Err(e) = crate::apps::turn_off(&dir, &id) {
                        eprintln!("art apps: {e}");
                        failed.push("art apps");
                        break;
                    }
                }
            }
        }
    }
    let places = plugins::Places::here(home);
    for target in [plugins::VSCODE, plugins::JETBRAINS] {
        if plugins::remove(target, &places, false).is_ok_and(|e| !e.is_empty()) {
            any = true;
            println!("== {target} ==");
            if let Err(e) = remove_setup(target, write, |_| false) {
                eprintln!("{target}: {e}");
                failed.push(target);
            }
        }
    }
    if crate::desk::has_gnome_extension() {
        any = true;
        println!("== GNOME extension ==\ntake Ember's extension out of GNOME");
        if write {
            crate::desk::remove_gnome_extension();
        }
    }
    // Editor plugins must not be left sending to a program that is gone.
    let config = sync::load_config().ok();
    if wakatime::line(config.as_ref()).is_some() {
        any = true;
        println!("== editor plugins ==\nput back your earlier WakaTime settings");
        if write {
            match wakatime::off(config.as_ref()) {
                Ok(said) => println!("{said}"),
                Err(e) => {
                    eprintln!("editor plugins: {e}");
                    failed.push("editor plugins");
                }
            }
        }
    }
    // What starts with the computer to count coding with no AI around.
    if let Ok(dir) = store::data_dir() {
        if activity::counts_alone(&crate::control::load(&dir)?) {
            any = true;
            println!("== hand coding ==\nstop counting coding without AI and starting with your computer");
            if write {
                crate::control::forget_hand_told(&dir)?;
                activity::switched(&dir);
            }
        }
    }
    match terminal::remove(write) {
        Ok(removed) => any |= removed,
        Err(e) => {
            eprintln!("terminal: {e}");
            failed.push("terminal");
        }
    }
    match native_host::remove(write) {
        Ok(removed) => any |= removed,
        Err(e) => {
            eprintln!("browser: {e}");
            failed.push("browser");
        }
    }
    Ok(any)
}

/// `ember setup all --remove`: take Ember's hooks out of every tool that has them.
/// `this_copy` is for uninstalling: what runs another Ember, such as the command
/// beside the desktop app, stays as it is.
fn remove_all(write: bool, this_copy: bool) -> Result<(), String> {
    let home = setup::home()?;
    let keep = if this_copy {
        setup::is_other_copy
    } else {
        |_: &str| false
    };
    let other = this_copy.then(|| other_copy(&home)).flatten();
    let mut any = false;
    let mut failed = Vec::new();
    for tool in setup::TOOLS {
        let path = setup::hook_file_under(&home, tool);
        match removal_for(tool, &path, keep) {
            Ok(setup::Removal::Nothing) => continue,
            // A file Ember can't take its hook out of is only worth a word when
            // the hook is in there.
            Err(_) if !setup::mentions_ember(&path, tool) => continue,
            _ => {}
        }
        any = true;
        println!("== {tool} ==");
        // Carry on past a failure so later tools still lose their hooks.
        if let Err(e) = remove_setup(tool, write, keep) {
            eprintln!("{tool}: {e}");
            failed.push(*tool);
        }
    }
    let done = match &other {
        Some(other) => leave_to(other, &home, write),
        None => remove_shared(&home, write, &mut failed),
    };
    match done {
        Ok(done) => any |= done,
        Err(e) => {
            eprintln!("{e}");
            failed.push("your settings");
        }
    }
    // WSL keeps the entry, but it can't start a copy that is gone.
    if this_copy
        && write
        && crate::autostart::program(&home).is_some_and(|p| !setup::is_other_copy(&p))
    {
        crate::autostart::remove(&home)?;
    }
    if !failed.is_empty() {
        return Err(format!(
            "could not remove Ember from: {}",
            failed.join(", ")
        ));
    }
    if !any && other.is_none() {
        println!("Ember isn't set up in any AI tool in your home folder.");
    } else if !write {
        let this_copy = if this_copy { " --this-copy" } else { "" };
        println!("\nNext step: run `ember setup all --remove --write{this_copy}` to remove these.");
    }
    if !this_copy && store::data_dir().is_ok_and(|d| wsl::any(&d)) {
        println!(
            "WSL is still counted, and Ember starts with your computer for it: `ember wsl` lists the\n\
             distros, and `ember wsl remove DISTRO` ends it for one."
        );
    }
    println!("For git, run `ember setup git --remove --write` inside each project.");
    Ok(())
}

/// What removing Ember from `tool`'s hook file would do.
fn removal_for(
    tool: &str,
    path: &std::path::Path,
    keep: fn(&str) -> bool,
) -> Result<setup::Removal, String> {
    let Some(text) = setup::read_existing(path)? else {
        return Ok(setup::Removal::Nothing);
    };
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    match tool {
        "opencode" | "kilo" | "amp" => Ok(setup::remove_plugin(&text, keep)),
        "git" => Ok(setup::remove_post_commit(&text)),
        _ => setup::remove_json_hooks(&text, name, keep)
            .map_err(|e| format!("{} {e}", path.display())),
    }
}

/// `ember setup <tool> --remove [--write]`: show (or do) taking Ember out of
/// one tool. The old file is backed up first, and your own hooks stay.
/// Hooks that run a program to `keep` stay too.
fn remove_setup(target: &str, write: bool, keep: fn(&str) -> bool) -> Result<(), String> {
    if plugins::is_target(target) {
        let places = plugins::Places::here(&setup::home()?);
        let editors = plugins::remove(target, &places, write)?;
        if editors.is_empty() {
            println!("Ember has no plugin in these editors.");
        } else if write {
            println!("Removed Ember's plugin from {}.", editors.join(", "));
        } else {
            println!(
                "Ember would remove its plugin from {}.\nRun again with --write to do it.",
                editors.join(", ")
            );
        }
        return Ok(());
    }
    if target == terminal::TARGET {
        if !terminal::remove(write)? {
            println!("Ember isn't set up in your terminal.");
        } else if !write {
            println!("Run again with --write to do it.");
        }
        return Ok(());
    }
    if target == "browser" {
        if !native_host::remove(write)? {
            println!("Ember isn't set up for any browser.");
        } else if !write {
            println!("Run again with --write to do it.");
        }
        return Ok(());
    }
    let path = if target == "git" {
        let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
        setup::git_hooks_dir(&cwd)
            .ok_or("not inside a git repository")?
            .join("post-commit")
    } else if setup::TOOLS.contains(&target) {
        setup::hook_file_under(&setup::home()?, target)
    } else {
        return Err(unknown_target(target));
    };
    match removal_for(target, &path, keep)? {
        setup::Removal::Nothing => {
            println!("Ember isn't set up in {}.", path.display());
        }
        action => {
            let delete = action == setup::Removal::DeleteFile;
            if !write {
                if delete {
                    println!(
                        "Ember would delete {} (it only holds Ember's hook).",
                        path.display()
                    );
                } else {
                    println!("Ember would remove its hooks from {}.", path.display());
                }
                println!("Run again with --write to do it (a backup copy is kept).");
                return Ok(());
            }
            let old = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
            let mut backup = path.as_os_str().to_owned();
            backup.push(".ember-backup");
            std::fs::write(&backup, &old)
                .map_err(|e| format!("cannot back up {}: {e}", path.display()))?;
            match action {
                setup::Removal::Rewrite(new) => setup::write_or_put_back(&path, &new, Some(&old))?,
                _ => std::fs::remove_file(&path)
                    .map_err(|e| format!("cannot delete {}: {e}", path.display()))?,
            }
            println!(
                "Removed Ember from {}. Restart the tool to be sure.",
                path.display()
            );
        }
    }
    Ok(())
}

fn unknown_target(target: &str) -> String {
    format!(
        "unknown setup target `{target}`. Pick one of: all, {}, git, browser, vscode, jetbrains, terminal",
        setup::TOOLS.join(", ")
    )
}

/// `ember leaderboard [join|leave|status] [PROGRAM]`.
fn leaderboard(rest: &[&str]) -> Result<(), String> {
    let cfg = sync::load_config()?;
    match rest {
        ["join"] => {
            sync::set_leaderboard(&cfg, true)?;
            println!(
                "You are on the public daily and weekly boards at {}/leaderboard.",
                cfg.server
            );
        }
        ["leave"] => {
            sync::set_leaderboard(&cfg, false)?;
            println!("You are off the boards.");
        }
        [] | ["status"] => {
            if sync::leaderboard_joined(&cfg)? {
                println!(
                    "on the boards ({}/leaderboard). `ember leaderboard leave` to go off.",
                    cfg.server
                );
            } else {
                println!("not on the boards. `ember leaderboard join` to show up.");
            }
        }
        ["join", program] => {
            sync::set_program_board(&cfg, program, true)?;
            println!(
                "You are on the public board at {}/leaderboard/{program}: your username \
                 and the days you worked that week. `ember leaderboard leave {program}` to go off.",
                cfg.server
            );
        }
        ["leave", program] => {
            sync::set_program_board(&cfg, program, false)?;
            println!("Off the {program} board.");
        }
        ["status", program] => {
            if sync::program_board_joined(&cfg, program)? {
                println!(
                    "on the {program} board ({}/leaderboard/{program}).",
                    cfg.server
                );
            } else {
                println!(
                    "not on the {program} board. `ember leaderboard join {program}` to show up."
                );
            }
        }
        _ => return Err("usage: ember leaderboard [join|leave|status] [PROGRAM]".into()),
    }
    Ok(())
}

pub(crate) fn run_setup(target: &str, write: bool, say: Say) -> Result<(), String> {
    if target == "browser" {
        return native_host::setup(write);
    }
    if target == terminal::TARGET {
        return terminal::set_up(write);
    }
    if plugins::is_target(target) {
        return set_up_plugin(target, write, say);
    }
    let exe = store::self_path();
    let (path, new, after) = match target {
        "claude-code" => {
            let home = setup::home()?;
            let path = setup::hook_file_under(&home, "claude-code");
            let old = setup::read_existing(&path)?;
            let newer = setup::claude_has_turn_hooks(&home);
            let new = setup::merge_claude_settings(old.as_deref(), &exe, newer)?;
            (
                path,
                new,
                "Restart Claude Code (or run /hooks) to pick it up.",
            )
        }
        "cursor" => {
            let path = setup::home()?.join(".cursor").join("hooks.json");
            let old = setup::read_existing(&path)?;
            let new = setup::merge_cursor_hooks(old.as_deref(), &exe)?;
            (path, new, "Restart Cursor to pick it up.")
        }
        "copilot" => {
            let path = setup::hook_file_under(&setup::home()?, "copilot");
            let old = setup::read_existing(&path)?;
            let new = setup::merge_copilot_hooks(old.as_deref(), &exe)?;
            (
                path,
                new,
                "Reload VS Code (or restart Copilot CLI) to pick it up.",
            )
        }
        "gemini" => {
            let path = setup::home()?.join(".gemini").join("settings.json");
            let old = setup::read_existing(&path)?;
            let new = setup::merge_gemini_settings(old.as_deref(), &exe)?;
            (path, new, "Restart Gemini CLI to pick it up.")
        }
        "opencode" => {
            let path = setup::hook_file_under(&setup::home()?, "opencode");
            let old = setup::read_existing(&path)?;
            let new = setup::opencode_plugin(old.as_deref(), &exe)?;
            (path, new, "Restart opencode to pick it up.")
        }
        "kilo" => {
            let path = setup::hook_file_under(&setup::home()?, "kilo");
            let old = setup::read_existing(&path)?;
            let new = setup::kilo_plugin(old.as_deref(), &exe)?;
            (path, new, "Restart Kilo Code to pick it up.")
        }
        "qwen" => {
            let path = setup::home()?.join(".qwen").join("settings.json");
            let old = setup::read_existing(&path)?;
            let new = setup::merge_qwen_settings(old.as_deref(), &exe)?;
            (path, new, "Restart Qwen Code to pick it up.")
        }
        "antigravity" => {
            let path = setup::antigravity_hooks_path()?;
            let old = setup::read_existing(&path)?;
            let new = setup::merge_antigravity_hooks(old.as_deref(), &exe)?;
            (path, new, "Restart Antigravity to pick it up.")
        }
        "amp" => {
            let path = setup::hook_file_under(&setup::home()?, "amp");
            let old = setup::read_existing(&path)?;
            let new = setup::amp_plugin(old.as_deref(), &exe)?;
            (
                path,
                new,
                "Run `plugins: reload` in Amp (or restart it) to pick it up.",
            )
        }
        "droid" => {
            let path = setup::home()?.join(".factory").join("settings.json");
            let old = setup::read_existing(&path)?;
            let new = setup::merge_droid_settings(old.as_deref(), &exe)?;
            (path, new, "Restart Droid to pick it up.")
        }
        "windsurf" => {
            let path = setup::windsurf_hooks_path()?;
            let old = setup::read_existing(&path)?;
            let new = setup::merge_windsurf_hooks(old.as_deref(), &exe)?;
            (path, new, "Restart Windsurf to pick it up.")
        }
        "junie" => {
            let path = setup::junie_home(&setup::home()?).join("config.json");
            let old = setup::read_existing(&path)?;
            let new = setup::merge_junie_config(old.as_deref(), &exe)?;
            (path, new, "Restart Junie CLI to pick it up.")
        }
        "git" => {
            let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
            let hooks = setup::git_hooks_dir(&cwd).ok_or("not inside a git repository")?;
            let path = hooks.join("post-commit");
            if setup::hook_would_be_committed(&cwd, &path) {
                return Err(format!(
                    "Ember won't add itself to {}: git shares that hooks folder with everyone \
                     who clones this repository (core.hooksPath), and Ember's line names the \
                     ember on this computer.",
                    path.display()
                ));
            }
            // A linked hook is often one script shared by every hook name
            // (Overcommit) or a team script tracked in the repository. Writing
            // through the link would change that script for every hook, or
            // change a tracked file, so leave it to the user.
            let by_hand = || {
                format!(
                    "To have Ember log your commits, make that hook run this \
                     command after each commit:\n\n    {}",
                    setup::post_commit_line(&exe)
                )
            };
            if std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
                return Err(format!(
                    "Ember won't add itself to {}: it is a link to another file, which \
                     other hooks or other people may share. {}",
                    path.display(),
                    by_hand()
                ));
            }
            let old = setup::read_existing(&path)?;
            if old.as_deref().is_some_and(|t| !setup::is_shell_hook(t)) {
                return Err(format!(
                    "Ember won't add itself to {}: that hook isn't a shell script, and \
                     Ember's line is a shell command. {}",
                    path.display(),
                    by_hand()
                ));
            }
            let new = setup::merge_post_commit(old.as_deref(), &exe);
            (
                path,
                new,
                "Your commits in this repository now count as your own work.",
            )
        }
        other => return Err(unknown_target(other)),
    };
    // The guided setup listed this with its plan, before asking.
    if target == "claude-code" && say != Say::Tick {
        let old = setup::read_existing(&path)?;
        if let Some(note) = setup::claude_keep_days_note(old.as_deref()) {
            println!("{note}");
        }
    }
    if !write {
        println!("Ember would write {}:\n\n{new}", path.display());
        println!("Run again with --write to install it (the old file is backed up).");
        return Ok(());
    }
    if setup::write_with_backup(&path, &new)? {
        if target == "git" {
            setup::make_executable(&path)?;
        }
        if say == Say::Tick {
            println!("  ✓ {target}");
            return Ok(());
        }
        println!("Installed Ember into {}. {after}", path.display());
        if say == Say::Next && target != "git" {
            tell_news();
            println!("{}", after_setup_hint());
        }
    } else if say == Say::Tick {
        println!("  ✓ {target}");
    } else {
        println!("Ember is already installed in {}.", path.display());
    }
    Ok(())
}

fn log_event(kind: &str, rest: &[&str]) -> Result<(), String> {
    let kind = match kind {
        "human_edit" => EventKind::HumanEdit,
        "test_run" => EventKind::TestRun,
        "commit" => EventKind::Commit,
        other => return Err(format!("unknown event kind `{other}`\n{USAGE}")),
    };
    let project = match flag(rest, "--project")? {
        Some(p) => p.to_string(),
        None => {
            let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
            hooks::project_name(&cwd)
        }
    };
    let tool = flag(rest, "--tool")?.unwrap_or("cli").to_string();
    let mut kind = kind;
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let mut diff = None;
    if kind == EventKind::TestRun {
        // Evidence that something was run: how long it took (`--secs`, given
        // by whatever ran it) and how many files differ from HEAD. Neither
        // holds any content. A bare test_run carries neither.
        let secs = match flag(rest, "--secs")? {
            Some(s) => s
                .parse::<u32>()
                .map_err(|_| format!("--secs needs a number, got `{s}`"))?,
            None => 0,
        };
        let files = diffstat::changed_files(&cwd).unwrap_or(0);
        if secs > 0 || files > 0 {
            diff = Some(DiffStat {
                files,
                secs,
                ..Default::default()
            });
        }
    } else if kind == EventKind::Commit && tool == "git" {
        // From the commit hook: look at the commit itself before trusting it.
        match commits::judge_head(&cwd) {
            commits::Verdict::Empty => return Ok(()),
            commits::Verdict::Agent => kind = EventKind::AgentTool,
            commits::Verdict::Human => {}
        }
        diff = diffstat::commit_diff(&cwd);
    } else if kind == EventKind::HumanEdit {
        // How much the working tree changed since the last edit event. Unknown
        // (not zero) the first time or outside a git repository.
        diff = diffstat::worktree_delta(&cwd);
    }
    store::append(Event {
        ts: store::now(),
        project,
        tool,
        kind: kind.clone(),
        diff,
        session: None,
    })?;
    // Your own commit or edit: from now on this repository counts without AI too.
    if matches!(kind, EventKind::Commit | EventKind::HumanEdit) {
        if let Ok(dir) = store::data_dir() {
            if handedits::remember(&dir, &cwd).is_some() {
                let _ = activity::start();
            }
        }
    }
    sync::maybe_auto_sync();
    Ok(())
}

fn report(rest: &[&str]) -> Result<(), String> {
    sync::print_revoked_hint();
    import_quietly();
    let days = match flag(rest, "--days")? {
        Some(_) => Some(days_flag(rest, 0)?),
        None => None,
    };
    let since = days.map(|d| store::now() - d * 86_400).unwrap_or(i64::MIN);
    let events: Vec<Filed> = store::load_filed()?
        .into_iter()
        .filter(|e| e.ts >= since)
        .collect();
    let totals = credit(&events, Rules::default());
    if totals.is_empty() {
        match days {
            Some(d) => println!("No tracked time in the last {d} days."),
            None if appctl::connected().is_ok_and(|on| !on.is_empty()) => println!(
                "No tracked time yet.\nUse your AI tool as usual, then look again (`ember doctor` if nothing shows)."
            ),
            None => println!("No tracked time yet.\nNext step: run `ember setup`"),
        }
        return Ok(());
    }
    let window = days
        .map(|d| format!("last {d} days"))
        .unwrap_or_else(|| "all time".into());
    println!("Ember report ({window})\n");
    println!(
        "{:<24} {:>9} {:>9} {:>11} {:>8}",
        "project", "you", "inferred", "AI alone", "prompts"
    );
    let mut sum = 0;
    for (project, t) in &totals {
        sum += t.credited;
        println!(
            "{:<24} {:>9} {:>9} {:>11} {:>8}",
            truncate(project, 24),
            duration(t.credited),
            duration(t.inferred),
            duration(t.agent_alone),
            t.prompts
        );
    }
    println!("\nTotal credited: {}", duration(sum));
    if sum < 60 {
        // Someone who just started: 0m looks broken without this.
        println!("Time counts between your actions, so it shows after your next prompt or two.");
    }
    Ok(())
}

/// `ember explain`: one day's actions, what each earned and why. Days are
/// cut at local midnight and credited on their own, like a sync does, so the
/// total matches the profile.
fn explain_cmd(rest: &[&str]) -> Result<(), String> {
    import_quietly();
    let offset = i64::from(tz::utc_offset_minutes()) * 60;
    let date = match flag(rest, "--date")? {
        Some(d) if valid_date(d) => d.to_string(),
        Some(d) => return Err(format!("--date needs YYYY-MM-DD, got `{d}`")),
        None => ember_core::utc_date(store::now() + offset),
    };
    let project = flag(rest, "--project")?;
    let days = flag(rest, "--days")?;
    let out = flag(rest, "--out")?;
    if rest.contains(&"--web") {
        let days = match days {
            None => 7,
            Some(d) => d
                .parse()
                .ok()
                .filter(|n| (1..=31).contains(n))
                .ok_or(format!("--days needs a number from 1 to 31, got `{d}`"))?,
        };
        let path = explain_page::write(Some(&date), days, project, out.map(Into::into))?;
        println!("Wrote {}", path.display());
        if out.is_none() {
            sync::open_in_browser(&path.to_string_lossy());
            println!("Opening it in your browser. If it can't read that folder, add `--out why.html` and open that file.");
        }
        return Ok(());
    }
    if days.is_some() || out.is_some() {
        return Err("--days and --out go with --web".into());
    }
    let rules = Rules::default();
    let events = store::load_filed()?;
    let agent_alone: i64 = ember_core::agent_alone_by_day_at(&events, rules, offset)
        .remove(&date)
        .unwrap_or_default()
        .iter()
        .filter(|b| project.is_none_or(|p| b.project == p))
        .map(|b| b.end - b.start)
        .sum();
    let events: Vec<Filed> = events
        .into_iter()
        .filter(|e| ember_core::utc_date(e.ts + offset) == date)
        .collect();
    // Credit the whole day, then pick the project: switching projects
    // affects what each one earns.
    let whys: Vec<ember_core::Why> = ember_core::explain(&events, rules)
        .into_iter()
        .filter(|w| project.is_none_or(|p| w.project == p))
        .collect();
    let title = format!("{date}, {}", project.unwrap_or("all projects"));
    print!(
        "{}",
        explain::render(
            &whys,
            agent_alone,
            &title,
            offset,
            rest.contains(&"--all"),
            &rules
        )
    );
    Ok(())
}

/// `ember map`: which files your hours went into.
fn map_cmd(rest: &[&str]) -> Result<(), String> {
    import_quietly();
    let out = flag(rest, "--out")?;
    let file = rest.first().copied().filter(|a| !a.starts_with("--"));
    let web = rest.contains(&"--web");
    let page = timemap::run(file, flag(rest, "--project")?, web, out.map(Into::into))?;
    if let Some(path) = page {
        println!("Wrote {}", path.display());
        if out.is_none() {
            sync::open_in_browser(&path.to_string_lossy());
            println!("Opening it in your browser. If it can't read that folder, add `--out map.html` and open that file.");
        }
    }
    Ok(())
}

/// `ember recap`: a week from the local log.
fn recap_cmd(rest: &[&str]) -> Result<(), String> {
    import_quietly();
    let asked = match flag(rest, "--date")? {
        Some(d) => Some(
            ember_core::parse_rfc3339(&format!("{d}T00:00:00Z"))
                .filter(|t| ember_core::utc_date(*t) == d)
                .ok_or(format!("--date needs YYYY-MM-DD, got `{d}`"))?
                .div_euclid(86_400),
        ),
        None => None,
    };
    let events = store::load_filed()?;
    let offset = i64::from(tz::utc_offset_minutes()) * 60;
    print!(
        "{}",
        crate::recap::render(&events, asked, store::now(), offset)
    );
    Ok(())
}

/// A day that exists, written `YYYY-MM-DD`.
pub(crate) fn valid_date(d: &str) -> bool {
    let b = d.as_bytes();
    b.len() == 10
        && b.iter().enumerate().all(|(i, c)| {
            if i == 4 || i == 7 {
                *c == b'-'
            } else {
                c.is_ascii_digit()
            }
        })
        // 30 February reads as 2 March.
        && ember_core::parse_rfc3339(&format!("{d}T00:00:00Z"))
            .is_some_and(|ts| ember_core::utc_date(ts) == d)
}

/// `ember goal`: show progress, `goal set HOURS`, or `goal clear`.
/// Goals live in `goals.json` here; see `goals.rs` for moving them to a server.
fn goal(rest: &[&str]) -> Result<(), String> {
    let dir = store::data_dir()?;
    let period = if rest.contains(&"--weekly") {
        if rest.contains(&"--daily") {
            return Err("choose --daily or --weekly, not both".into());
        }
        Some(goals::Period::Weekly)
    } else if rest.contains(&"--daily") {
        Some(goals::Period::Daily)
    } else {
        None
    };
    let project = flag(rest, "--project")?;
    match rest {
        [] => show_goals(&dir),
        ["set", hours, ..] => {
            let period = period.unwrap_or(goals::Period::Daily);
            let secs = goals::parse_hours(hours, period)?;
            let goal = goals::Goal {
                period,
                project: project.map(String::from),
                secs,
            };
            goals::set(&dir, goal)?;
            let what = project.unwrap_or("all projects");
            println!("Goal set: {} {} for {what}.", duration(secs), period.name());
            Ok(())
        }
        ["set"] => Err("`ember goal set` needs the hours, like `ember goal set 2`".into()),
        ["clear", ..] => {
            let removed = goals::clear(&dir, period, project)?;
            println!(
                "Cleared {removed} goal{}.",
                if removed == 1 { "" } else { "s" }
            );
            Ok(())
        }
        _ => Err("use `ember goal`, `ember goal set HOURS` or `ember goal clear`".into()),
    }
}

fn show_goals(dir: &std::path::Path) -> Result<(), String> {
    let goals = goals::load(dir)?;
    if goals.is_empty() {
        println!(
            "No goals yet. Try `ember goal set 2` (hours a day) or `ember goal set 10 --weekly`."
        );
        return Ok(());
    }
    import_quietly();
    let events = store::load_filed()?;
    let now = store::now();
    let offset = i64::from(tz::utc_offset_minutes()) * 60;
    for g in &goals {
        println!(
            "{}",
            goals::describe(g, goals::progress(g, &events, now, offset))
        );
    }
    Ok(())
}

fn write_journal(rest: &[&str]) -> Result<(), String> {
    let hours = hours_flag(rest, 24)?;
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let here = hooks::project_name(&cwd);
    let project = flag(rest, "--project")?.unwrap_or(&here).to_string();

    let now = store::now();
    let since = now - hours * 3_600;
    let events: Vec<Filed> = store::load_filed()?
        .into_iter()
        .filter(|e| e.ts >= since)
        .collect();
    // Credit the whole window, then pick the project (rule 11).
    let totals = credit(&events, Rules::default())
        .remove(&project)
        .ok_or(format!(
            "no tracked time for `{project}` in the last {hours} hours"
        ))?;
    // Commit messages only come from the repository you're standing in.
    let commits = if project == here {
        journal::commits_since(&cwd, since)
    } else {
        Vec::new()
    };
    let date = journal::utc_date(now);
    let draft = journal::render(&journal::DraftInput {
        project: &project,
        date: &date,
        hours,
        totals,
        commits: &commits,
    });

    if rest.contains(&"--print") {
        print!("{draft}");
        return Ok(());
    }
    let dir = store::data_dir()?.join("journal").join(&project);
    store::ensure_dir()?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let path = journal::draft_path(&dir, &date);
    std::fs::write(&path, &draft).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    println!("Drafted your devlog: {}", path.display());
    println!("Edit it, then post it wherever your program wants devlogs.");
    Ok(())
}

/// Read new Codex sessions into the log. Returns how many events were added.
fn import_codex() -> Result<usize, String> {
    let Some(dir) = codex::sessions_dir().filter(|d| d.is_dir()) else {
        return Ok(0);
    };
    store::locked("codex", || {
        let state = store::data_dir()?.join("codex.json");
        let mut progress: codex::Progress = std::fs::read_to_string(&state)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        let mut events = Vec::new();
        let files = codex::rollout_files(&dir);
        for file in &files {
            let key = file.to_string_lossy().into_owned();
            let fp = progress.files.entry(key).or_default();
            match codex::read_new(file, fp, &control::logged_project) {
                Ok(found) => {
                    let session = codex::session_file(file, fp, &files).to_string_lossy();
                    events.extend(session_notes::tagged(found, &session));
                }
                Err(e) => eprintln!("ember: skipped {}: {e}", file.display()),
            }
        }
        events.sort_by_key(|e| e.ts);
        let n = events.len();
        let json = serde_json::to_string(&progress).map_err(|e| e.to_string())?;
        store::append_and_remember(events, "codex.json", &json)?;
        Ok(n)
    })
}

/// Read new Cline, Roo Code and Kilo Code tasks into the log. Returns how many
/// events were added.
fn import_taskui() -> Result<usize, String> {
    let files = taskui::task_files();
    if files.is_empty() {
        return Ok(0);
    }
    store::locked("taskui", || {
        let state = store::data_dir()?.join("taskui.json");
        let mut progress: taskui::Progress = std::fs::read_to_string(&state)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        let mut events = Vec::new();
        for file in &files {
            let key = file.path.to_string_lossy().into_owned();
            let fp = progress.files.entry(key).or_default();
            match taskui::read_new(file, fp, &control::logged_project) {
                Ok(found) => {
                    events.extend(session_notes::tagged(found, &file.path.to_string_lossy()))
                }
                Err(e) => eprintln!("ember: skipped {}: {e}", file.path.display()),
            }
        }
        events.sort_by_key(|e| e.ts);
        let n = events.len();
        let json = serde_json::to_string(&progress).map_err(|e| e.to_string())?;
        store::append_and_remember(events, "taskui.json", &json)?;
        Ok(n)
    })
}

/// Import before reading the log, without letting a reader problem stop the command.
fn import_quietly() {
    import_local();
    wsl::read_quietly();
    remote::pull_quietly();
}

/// The part of [`import_quietly`] that reads this computer's own files.
pub(crate) fn import_local() {
    if let Err(e) = import_codex() {
        eprintln!("ember: couldn't read Codex sessions: {e}");
    }
    if let Err(e) = import_taskui() {
        eprintln!("ember: couldn't read Cline/Roo/Kilo tasks: {e}");
    }
    for (tool, result) in logread::import_all() {
        if let Err(e) = result {
            eprintln!("ember: couldn't read {tool} sessions: {e}");
        }
    }
}

fn import_cmd() -> Result<(), String> {
    let n = import_codex()?;
    match codex::sessions_dir().filter(|d| d.is_dir()) {
        Some(dir) => println!("Read {n} new events from Codex ({}).", dir.display()),
        None => println!("No Codex sessions found (looked in ~/.codex/sessions or $CODEX_HOME)."),
    }
    let n = import_taskui()?;
    if taskui::task_files().is_empty() {
        println!("No Cline, Roo Code or Kilo Code tasks found.");
    } else {
        println!("Read {n} new events from Cline, Roo Code and Kilo Code.");
    }
    for (tool, result) in logread::import_all() {
        match result {
            Ok(n) => println!("Read {n} new events from {tool}."),
            Err(e) => eprintln!("ember: couldn't read {tool} sessions: {e}"),
        }
    }
    Ok(())
}

/// Build a receipt for one project's recent work: the ledger entries in the
/// window (other projects redacted to their hashes) plus the commits made then.
fn make_receipt(rest: &[&str]) -> Result<(), String> {
    import_quietly();
    let hours = hours_flag(rest, 24)?;
    let submit = rest.contains(&"--submit");
    let yes = rest.contains(&"--yes");
    // Read it first, so a missing or failed timelapse stops before any sync.
    let timelapse = flag(rest, "--kindle")?.map(kindle::summary).transpose()?;
    if submit {
        // Fail before doing anything if nobody can answer the question.
        check_can_confirm(yes, std::io::stdin().is_terminal())?;
        // Let the server see the newest entries first, so they count as seen
        // in time and the receipt can carry the matching seal.
        sync::load_config()?;
        run_sync(&["--quiet"])?;
    }
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let here = hooks::project_name(&cwd);
    let project = flag(rest, "--project")?.unwrap_or(&here).to_string();
    if submit && project.len() > MAX_PROJECT_BYTES {
        return Err(format!(
            "`{project}` is longer than a receipt can carry ({MAX_PROJECT_BYTES} bytes). Give its time a shorter name first: \
             `ember move --from OLD --to NEW`, then `ember receipt --project NEW --submit`"
        ));
    }
    let to = store::now();
    let from = to - hours * 3_600;
    let ledger = store::load()?;
    let commits = if project == here {
        journal::commits_between(&cwd, from, to)
    } else {
        Vec::new()
    };
    let mut receipt = ember_core::receipt::build(&ledger, &project, from, to, commits);
    receipt.attach_seals(&sync::load_seals(&store::data_dir()?));
    receipt.device = device::current().unwrap_or_default();
    if let Some(t) = &timelapse {
        if t.to < receipt.from || t.from > receipt.to {
            eprintln!("ember: note: that timelapse was recorded outside this receipt's window");
        }
    }
    receipt.timelapse = timelapse;
    if rest.contains(&"--read-check") {
        receipt.read_check = Some(readcheck::summary(&project, from, to)?);
    }
    if rest.contains(&"--tries") {
        receipt.tries = Some(tries::summary(&project, from, to)?);
    }
    // Someone who chose the hours knows the rest is left out.
    let left_out = if flag(rest, "--hours")?.is_none() {
        store::load_filed()
            .ok()
            .and_then(|events| left_out_hint(&events, &project, from, to))
    } else {
        None
    };
    if receipt.claimed_secs == 0 {
        return Err(format!(
            "no tracked time for `{project}` in the last {hours} hours{}",
            left_out.map_or_else(|| other_projects_hint(&project, from), |l| format!("\n{l}"))
        ));
    }
    let mut review = ember_core::receipt::review(&receipt);
    let json = serde_json::to_string_pretty(&receipt).expect("json");
    let vouching = ember_core::receipt::projects_that_vouch(&receipt, &ledger);
    if let Some(hint) = vouch_hint(&vouching) {
        eprintln!("{hint}\n");
    }
    let out = flag(rest, "--out")?;
    if let Some(out) = out {
        std::fs::write(out, &json).map_err(|e| format!("cannot write {out}: {e}"))?;
        println!(
            "Wrote {out}: {} for `{project}`.",
            duration(receipt.claimed_secs)
        );
    }
    if submit {
        confirm_submit(&receipt, yes)?;
        let cfg = sync::load_config()?;
        let reply = sync::submit(&cfg, &receipt)?;
        let url = reply["url"].as_str().unwrap_or("");
        // The server answers with a path; give a link that opens.
        let url = if url.starts_with('/') {
            format!("{}{url}", cfg.server)
        } else {
            url.to_string()
        };
        println!(
            "Submitted {} for `{project}`: {url}",
            duration(receipt.claimed_secs)
        );
        if let Some(line) = verified_line(&reply, receipt.claimed_secs) {
            println!("{line}");
        }
        // `ember move` leaves submitted time alone, signed in or not.
        moves::record_submitted(
            &store::data_dir()?,
            &moves::Submitted {
                project: project.clone(),
                from,
                to,
                created_at: store::now(),
                device: receipt.device.clone(),
            },
        )?;
        // The server adds its own holds and notes: show its lists.
        if let Ok(server) = serde_json::from_value(reply["review"].clone()) {
            review = server;
        }
    } else if out.is_some() {
        // Written above.
    } else if std::io::stdout().is_terminal() {
        // A person is reading: the file itself is pages of hashes.
        print!(
            "{}",
            preview::text(&receipt, &duration(receipt.claimed_secs)).replacen(
                "This will be sent to your server and shown on a public page:",
                "Nothing has been sent. Submitted, this goes on a public page:",
                1,
            )
        );
        println!(
            "\nRun the same command with `--submit` to send it, or `--out receipt.json` to save the whole file."
        );
    } else {
        println!("{json}");
        return Ok(());
    }
    for f in review_lines(&review) {
        println!("{f}");
    }
    if let Some(hint) = left_out {
        println!("{hint}");
    }
    Ok(())
}

/// How much of a submitted receipt counts, when that is less than it claims.
/// The holds and notes after it say why.
fn verified_line(reply: &serde_json::Value, claimed: i64) -> Option<String> {
    let verified = reply["verified_secs"].as_i64()?;
    if reply["held"].as_bool().unwrap_or(false) {
        return Some("Held for a reviewer: none of it is verified yet.".into());
    }
    (duration(verified) != duration(claimed)).then(|| {
        format!(
            "Verified: {} of {}. The notes say why.",
            duration(verified),
            duration(claimed)
        )
    })
}

/// Less than this left out of a receipt isn't worth a line.
const LEFT_OUT_SECS: i64 = 10 * 60;

/// A receipt covers the last 24 hours unless told otherwise. When there is earlier
/// time of `project` that no receipt has and the server could still verify, say how
/// to include it.
fn left_out_hint(events: &[Filed], project: &str, from: i64, to: i64) -> Option<String> {
    let dir = store::data_dir().ok()?;
    // Nothing from longer before the first sync can be verified.
    let first_sync = sync::load_seals(&dir).iter().map(|s| s.time).min()?;
    let since = moves::submitted_until(&dir, project)
        .unwrap_or(i64::MIN)
        .max(first_sync - 6 * 3_600)
        .max(to - 90 * 86_400);
    let (secs, first) = earlier_time(events, project, since, from)?;
    let hours = (to - first).div_euclid(3_600) + 1;
    (secs >= LEFT_OUT_SECS && hours <= 24 * 90).then(|| {
        format!(
            "{} of `{project}` from before this window isn't in it. To make a receipt that has it too: --hours {hours}",
            duration(secs)
        )
    })
}

/// The time `project` has between `since` and `until`, and when it began.
fn earlier_time(events: &[Filed], project: &str, since: i64, until: i64) -> Option<(i64, i64)> {
    let events: Vec<Filed> = events
        .iter()
        .filter(|e| (since..until).contains(&e.ts))
        .cloned()
        .collect();
    let first = events.iter().filter(|e| e.project == project).map(|e| e.ts);
    let first = first.min()?;
    let secs = credit(&events, Rules::default()).get(project)?.credited;
    Some((secs, first))
}

/// What to do when this receipt will be held only because the AI ran in another
/// project, which the server can't see.
fn vouch_hint(projects: &[String]) -> Option<String> {
    let names: Vec<String> = projects.iter().map(|p| format!("`{p}`")).collect();
    let names = match names.as_slice() {
        [] => return None,
        [one] => one.clone(),
        [most @ .., last] => format!("{} and {last}", most.join(", ")),
    };
    Some(format!(
        "ember: note: over 2 hours of this have no AI tool used in this project near them, so the server \
         will hold them for a reviewer.\nYou used one in {names} then. Submit a receipt for it first (it gets \
         a public page too), with the same `--hours`, and this one isn't held for it."
    ))
}

/// Which other projects do have time since `from`: the usual reason a receipt
/// is empty is running it in the wrong folder.
fn other_projects_hint(project: &str, from: i64) -> String {
    let Ok(events) = store::load_filed() else {
        return String::new();
    };
    let events: Vec<Filed> = events.into_iter().filter(|e| e.ts >= from).collect();
    // Someone who just started: the folder is right, the time isn't there yet.
    if events.iter().any(|e| e.project == project) {
        return "\nTime counts between your actions, so it shows after your next prompt or two."
            .into();
    }
    let names: Vec<String> = credit(&events, Rules::default())
        .into_iter()
        .filter(|(name, t)| t.credited > 0 && name != project)
        .map(|(name, _)| format!("`{name}`"))
        .collect();
    if names.is_empty() {
        String::new()
    } else {
        format!(
            "\nProjects with time: {}. Pick one with `--project NAME`.",
            names.join(", ")
        )
    }
}

/// The review as CLI lines: holds as `held:`, then notes as `note:`.
fn review_lines(review: &ember_core::receipt::Review) -> Vec<String> {
    let held = review.flags.iter().map(|f| format!("  held: {f}"));
    let notes = review.notes.iter().map(|f| format!("  note: {f}"));
    held.chain(notes).collect()
}

/// Without `--yes`, a person has to be there to say yes.
fn check_can_confirm(yes: bool, stdin_is_terminal: bool) -> Result<(), String> {
    if yes || stdin_is_terminal {
        Ok(())
    } else {
        Err(
            "not submitting: there is no terminal to ask you, and --yes was not given.\n\
             Run it in a terminal, or add --yes to submit without being asked."
                .into(),
        )
    }
}

/// Show what will become public, then ask. `--yes` skips the question.
fn confirm_submit(receipt: &ember_core::receipt::Receipt, yes: bool) -> Result<(), String> {
    use std::io::{BufRead, Write};
    println!(
        "{}",
        preview::text(receipt, &duration(receipt.claimed_secs))
    );
    if yes {
        return Ok(());
    }
    eprint!("Submit? [y/N] ");
    let _ = std::io::stderr().flush();
    let mut answer = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut answer)
        .map_err(|e| e.to_string())?;
    if preview::is_yes(&answer) {
        Ok(())
    } else {
        Err("cancelled: nothing was submitted.".into())
    }
}

fn hours_flag(rest: &[&str], default: i64) -> Result<i64, String> {
    match flag(rest, "--hours")? {
        Some(h) => h
            .parse()
            .ok()
            .filter(|h| (1..=24 * 90).contains(h))
            .ok_or(format!("--hours needs a number from 1 to 2160, got `{h}`")),
        None => Ok(default),
    }
}

/// Print per-day totals as JSON. This is the whole of what a future sync to the
/// server would send for logged hours: numbers per project per day, and the
/// ledger head so the server can later check the chain it came from.
pub(crate) fn days_flag(rest: &[&str], default: i64) -> Result<i64, String> {
    match flag(rest, "--days")? {
        Some(d) => d
            .parse()
            .ok()
            .filter(|d| *d > 0)
            // Everything there is, and still a number of seconds that fits.
            .map(|d: i64| d.min(1_000_000))
            .ok_or(format!("--days needs a positive number, got `{d}`")),
        None => Ok(default),
    }
}

/// The start of the day `days` days ago, where days begin `offset_secs` ahead
/// of UTC (your own midnight). Windows start at midnight so the oldest day is
/// never a partial day (a partial day would overwrite the full one on the
/// server).
fn window_start(now: i64, days: i64, offset_secs: i64) -> i64 {
    (now + offset_secs - days * 86_400).div_euclid(86_400) * 86_400 - offset_secs
}

fn export_payload(days: i64) -> Result<serde_json::Value, String> {
    import_quietly();
    let entries = store::load()?;
    let head = entries
        .last()
        .map(|e| e.hash.clone())
        .unwrap_or_else(|| ember_core::ledger::GENESIS.to_string());
    let count = entries.len();
    let reader = remote::Reader::load()?;
    let offset = i64::from(tz::utc_offset_minutes()) * 60;
    let now = store::now();
    let since = window_start(now, days, offset);
    // `filed` gives every entry but the moves, in log order.
    let logged = entries.iter().filter(|e| !e.event.kind.is_move());
    let own = ember_core::moves::filed(&entries)
        .into_iter()
        .zip(logged)
        // Counted by the computer that read them over SSH.
        .filter(|(_, e)| !reader.was_sent(e.seq))
        .map(|(f, _)| f);
    // From two days earlier: an AI can work past the window's first midnight, and one
    // turn counts for a day at most.
    let events = sendable_events(own, since - 2 * 86_400, now);
    let mut emptied = Vec::new();
    // The server only replaces rows it is sent. A move (or its undo) can
    // leave a project with nothing on a day, so say so with a row of zeros.
    for (date, project) in emptied_by_moves(&entries, since..=now, offset) {
        emptied.push((date, sendable_project(&project)));
    }
    let rows = day_rows(&events, since, offset, emptied);
    let (blocks_from, blocks) = block_window(&events, since, offset);
    Ok(serde_json::json!({
        "generated_at": store::now(),
        "ledger_entries": count,
        "ledger_head": head,
        "utc_offset_minutes": offset / 60,
        "device": device::current(),
        "window_from": since,
        "days": rows,
        "blocks_from": blocks_from,
        "blocks": blocks,
    }))
}

/// The days and projects any move touched in `window`, undone ones too.
fn emptied_by_moves(
    entries: &[ember_core::Entry],
    window: std::ops::RangeInclusive<i64>,
    offset: i64,
) -> std::collections::BTreeSet<(String, String)> {
    let moves = ember_core::moves::list(entries);
    let mut out = std::collections::BTreeSet::new();
    for m in &moves {
        for e in entries.iter().map(|e| &e.event) {
            if window.contains(&e.ts)
                && (m.start..=m.end).contains(&e.ts)
                && e.project == m.from
                && !e.kind.is_move()
            {
                let date = ember_core::utc_date(e.ts + offset);
                out.insert((date.clone(), m.from.clone()));
                out.insert((date, m.to.clone()));
            }
        }
    }
    out
}

/// The longest project name the server takes, in bytes.
const MAX_PROJECT_BYTES: usize = 100;

/// The longest tool name the server takes, in bytes.
const MAX_TOOL_BYTES: usize = 40;

/// A project name cut to what the server takes, on a character boundary. A
/// project is named after its folder, and a long folder name (35 Japanese
/// characters is already 105 bytes) would otherwise get every sync refused.
/// Names are cut before crediting, so two that end up the same become one row.
fn sendable_project(name: &str) -> String {
    sendable_name(name, MAX_PROJECT_BYTES, "unknown")
}

/// `name` cut to `most` bytes, or `none` for no name at all (`--project ""`),
/// which the server doesn't take either.
fn sendable_name(name: &str, most: usize, none: &str) -> String {
    if name.is_empty() {
        return none.to_string();
    }
    let mut end = name.len().min(most);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    name[..end].to_string()
}

/// The events a sync covers, from `since` to `now`, with names the server takes.
/// Something logged while the clock was ahead waits for its time to come: the
/// server refuses a whole sync over one time in the future.
fn sendable_events(events: impl Iterator<Item = Filed>, since: i64, now: i64) -> Vec<Filed> {
    events
        .filter(|e| (since..=now).contains(&e.ts))
        .map(|mut e| {
            e.event.project = sendable_project(&e.event.project);
            e.project = sendable_project(&e.project);
            e.event.tool = sendable_name(&e.event.tool, MAX_TOOL_BYTES, "other");
            e
        })
        .collect()
}

/// One row per day and project from `since` on, as the server's `days` takes them. Days and
/// projects in `emptied` get a row even when nothing is left there.
fn day_rows(
    events: &[Filed],
    since: i64,
    offset: i64,
    emptied: Vec<(String, String)>,
) -> Vec<serde_json::Value> {
    let mut totals = ember_core::credit_by_day_at(events, Rules::default(), offset);
    let first = ember_core::utc_date(since + offset);
    totals.retain(|(date, _), _| *date >= first);
    for key in emptied {
        totals.entry(key).or_default();
    }
    totals
        .into_iter()
        .map(|((date, project), t)| {
            serde_json::json!({
                "date": date,
                "project": project,
                "credited_secs": t.credited,
                "inferred_secs": t.inferred,
                "agent_alone_secs": t.agent_alone,
                "prompts": t.prompts,
                "generic_prompts": t.generic_prompts,
            })
        })
        .collect()
}

/// The most blocks one sync carries. The server refuses more.
const MAX_BLOCKS: usize = 5000;

/// The blocks to send and the time they cover. The server replaces its own
/// blocks from that time on. Past the cap the oldest blocks are left out and
/// the window starts later, so what is sent still matches what is replaced.
///
/// Blocks are cut at midnight, like the rows. The server drops every block that ends
/// after the window starts, so one across that midnight would be lost, and its AI alone
/// time would look like time the blocks don't show.
fn block_window<E: ember_core::Filing>(
    events: &[E],
    since: i64,
    offset: i64,
) -> (i64, Vec<ember_core::Block>) {
    let mut blocks = Vec::new();
    for mut b in ember_core::blocks(events, Rules::default()) {
        while b.start < b.end {
            let next = ((b.start + offset).div_euclid(86_400) + 1) * 86_400 - offset;
            let end = b.end.min(next);
            if b.start >= since {
                blocks.push(ember_core::Block { end, ..b.clone() });
            }
            b.start = end;
        }
    }
    let mut from = since;
    if blocks.len() > MAX_BLOCKS {
        blocks.drain(..blocks.len() - MAX_BLOCKS);
        from = blocks[0].start;
    }
    (from, blocks)
}

fn export(rest: &[&str]) -> Result<(), String> {
    let payload = export_payload(days_flag(rest, 30)?)?;
    println!("{}", serde_json::to_string_pretty(&payload).expect("json"));
    Ok(())
}

/// Pick the token: `--token`, then `EMBER_TOKEN`, then ask on stdin.
fn token_for_login(flag_token: Option<&str>, env_token: Option<String>) -> Option<String> {
    flag_token
        .map(str::to_string)
        .or(env_token)
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
}

/// Ask for the token on stdin. The input is shown as you type (hiding it
/// needs terminal tricks), but it never lands in your shell history.
fn ask_for_token() -> Result<String, String> {
    use std::io::{BufRead, Write};
    eprint!("Paste your token (or Ctrl-C, and use `--browser` instead): ");
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut line)
        .map_err(|e| e.to_string())?;
    if line.is_empty() {
        eprintln!();
    }
    Ok(line)
}

fn login(rest: &[&str]) -> Result<(), String> {
    remote::check_may_sync()?;
    let server = login_server(
        flag(rest, "--server")?,
        sync::load_config().ok().map(|c| c.server),
        rest.contains(&"--browser"),
    )?;
    if rest.contains(&"--browser") {
        let token = sync::browser_login(&server)?;
        sync::save_config(&sync::Config {
            server: server.clone(),
            token,
        })?;
        println!("Signed in. `ember sync` will send your daily totals to {server}.");
        println!(
            "Next step: `ember sync` (it also runs on its own every few minutes while you work)."
        );
        offer_public_board();
        hackatime::tell();
        return Ok(());
    }
    let env_token = std::env::var("EMBER_TOKEN").ok();
    let token = match token_for_login(flag(rest, "--token")?, env_token) {
        Some(t) => t,
        None => token_for_login(Some(&ask_for_token()?), None)
            .ok_or("no token given: set EMBER_TOKEN or paste it when asked")?,
    };
    let cfg = sync::Config { server, token };
    sync::save_config(&cfg)?;
    // Ask the server right away, so a wrong address or token shows up now.
    match sync::whoami(&cfg, std::time::Duration::from_secs(10)) {
        sync::Who::User(name) => {
            println!("Signed in as {name} on {}.", cfg.server);
            println!("Next step: `ember sync` (it also runs on its own every few minutes while you work).");
            offer_public_board();
            hackatime::tell();
        }
        sync::Who::Rejected => {
            println!(
                "Saved, but {} didn't accept that token. Sign in on the site again to get a new one, then re-run `ember login`.",
                cfg.server
            );
            return Err("token not accepted".into());
        }
        sync::Who::Failed(why) => {
            println!(
                "Saved, but I couldn't check it with {} yet ({why}). Run `ember doctor` to see what is wrong.",
                cfg.server
            );
        }
    }
    Ok(())
}

/// The server to sign in to: `--server`, or the one you used before (so "run
/// `ember login` again" works). A browser sign-in with neither goes to the
/// usual server. A pasted token never does: it belongs to whichever server made
/// it, and mustn't be sent anywhere else. A bare `ember.example.com` means https.
fn login_server(
    flag: Option<&str>,
    saved: Option<String>,
    browser: bool,
) -> Result<String, String> {
    let server = match flag {
        Some(s) => s.trim().to_string(),
        None => saved
            .or_else(|| browser.then(|| sync::DEFAULT_SERVER.to_string()))
            .ok_or(
                "a token needs the address of the server it came from, for example:\n  ember login --server https://YOUR-SERVER --token TOKEN\n\
                 (or `ember login --browser`, which needs no address)",
            )?,
    };
    let server = server.trim_end_matches('/');
    Ok(if server.contains("://") {
        server.to_string()
    } else {
        format!("https://{server}")
    })
}

/// Only an explicit yes counts. Empty, unknown or closed input is no.
pub(crate) fn is_yes(answer: &str) -> bool {
    matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

/// What the question at sign-in says. A "no" keeps you off the boards only: the
/// profile page is public either way (docs/privacy.md, "Who can see what").
const BOARD_QUESTION: &str = "
Show up on Ember's leaderboard? You may land on the front page :D
Your profile page is public either way: your username, project names, hours per
project and day (time the AI worked alone too) and roughly when you worked.
Yes also puts your username and hours on the leaderboards, and counts your hours
in Ember's public totals.
To hide a project's name on your profile: `ember private on --project NAME`
(a receipt you submit still shows it).
Your prompts and code are never sent.
Change it any time: `ember leaderboard join|leave`.";

/// Sign-in ends with one question: join the public board? Asked only at a
/// terminal, only if you are not on it already, and the default is no.
fn offer_public_board() {
    use std::io::{BufRead, Write};
    if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
        return;
    }
    let Ok(cfg) = sync::load_config() else { return };
    if sync::leaderboard_joined(&cfg).unwrap_or(true) {
        return;
    }
    eprintln!("{BOARD_QUESTION}");
    eprint!("Join the leaderboard? [y/N] ");
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    if std::io::stdin().lock().read_line(&mut line).is_err() || !is_yes(&line) {
        println!("Not joining. Your profile page is still public.");
        return;
    }
    match sync::set_leaderboard(&cfg, true) {
        Ok(()) => println!("You are on the leaderboard: {}/leaderboard.", cfg.server),
        Err(e) => println!("Not on the leaderboard yet ({e}). Try `ember leaderboard join`."),
    }
}

/// `ember link`: tell the server which GitHub repo a project lives in, so
/// receipt pages can link commits. The repo comes from the argument or, if
/// there is none, from this folder's `origin` remote.
fn link(rest: &[&str]) -> Result<(), String> {
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let project = flag(rest, "--project")?
        .map(str::to_string)
        .unwrap_or_else(|| hooks::project_name(&cwd));
    let repo = match link_target(rest)? {
        Some(url) => ember_core::github_https(url).ok_or(format!(
            "`{url}` is not a GitHub repo address (use https://github.com/owner/name)"
        ))?,
        None => origin_repo(&cwd)?,
    };
    let cfg = sync::load_config()?;
    // The name the server knows it by.
    sync::link_repo(&cfg, &sendable_project(&project), &repo)?;
    println!("Linked `{project}` to {repo}.");
    Ok(())
}

/// The one address given to `ember link`, if any: the first argument that is
/// neither a flag nor a flag's value.
fn link_target<'a>(rest: &[&'a str]) -> Result<Option<&'a str>, String> {
    let mut found = None;
    let mut args = rest.iter();
    while let Some(a) = args.next() {
        if *a == "--project" {
            args.next();
        } else if a.starts_with("--") {
            return Err(format!("unknown option {a}"));
        } else if found.replace(*a).is_some() {
            return Err("give only one GitHub address".into());
        }
    }
    Ok(found)
}

/// The GitHub address of this folder's `origin` remote.
fn origin_repo(dir: &std::path::Path) -> Result<String, String> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["remote", "get-url", "origin"])
        .output()
        .map_err(|_| "git is not available: pass the GitHub address instead".to_string())?;
    if !out.status.success() {
        return Err("no `origin` remote here: pass the GitHub address instead".into());
    }
    let remote = String::from_utf8_lossy(&out.stdout);
    ember_core::github_https(&remote).ok_or(format!(
        "the origin remote `{}` is not on GitHub: pass the GitHub address instead",
        remote.trim()
    ))
}

pub(crate) fn run_sync(rest: &[&str]) -> Result<(), String> {
    remote::check_may_sync()?;
    let quiet = rest.contains(&"--quiet");
    if !quiet {
        sync::print_revoked_hint();
    }
    let cfg = sync::load_config()?;
    let days = days_flag(rest, 7)?;
    let dir = store::data_dir()?;
    let pending = sync::pending_resend(&dir);
    let offset = i64::from(tz::utc_offset_minutes()) * 60;
    let windows = sync::windows(&dir, &pending, days, store::now(), offset);
    let mut sent = None;
    for wide in windows {
        match sync::send_days(&cfg, wide, false, export_payload) {
            // The server doesn't take days that far back: try fewer.
            Err(e) if e.starts_with("server said 400") => continue,
            other => {
                sent = Some(other);
                break;
            }
        }
    }
    let sent = sent.unwrap_or_else(|| sync::send_days(&cfg, days, quiet, export_payload));
    let rows = match sent {
        Ok((payload, seal)) => {
            sync::clear_resend(&dir, &pending);
            sync::clear_revoked_marker();
            sync::record_last_sync();
            if let Some(seal) = seal {
                sync::append_seal(&store::data_dir()?, &seal)?;
            }
            // Never fails the sync: a Hackatime problem is only noted.
            if let Ok(dir) = store::data_dir() {
                hackatime::sync_step(&cfg, &dir, store::now(), hackatime::DEFAULT_TIMEOUT, |c| {
                    hackatime::source(Some(c))
                });
                hackatime_send::step(&cfg, &dir, store::now(), hackatime::DEFAULT_TIMEOUT, |c| {
                    hackatime::source(Some(c))
                });
            }
            payload["days"].as_array().map(Vec::len).unwrap_or(0)
        }
        Err(e) => {
            // A quiet background sync can't tell you, so leave a note for next time.
            if quiet && e == sync::REVOKED_HINT {
                sync::mark_revoked();
            }
            return Err(e);
        }
    };
    if !quiet {
        let unit = if rows == 1 {
            "project-day"
        } else {
            "project-days"
        };
        println!("Synced {rows} {unit} to {}.", cfg.server);
    }
    Ok(())
}

/// `ember token rotate`: get a new token from the server and save it. The
/// old one stops working at once.
fn rotate_cmd() -> Result<(), String> {
    let cfg = sync::load_config()?;
    let token = sync::rotate_token(&cfg)?;
    let new = sync::Config {
        server: cfg.server,
        token,
    };
    sync::save_config(&new).map_err(|e| {
        format!("the server issued a new token but it could not be saved ({e}). The old token no longer works: sign in again and run `ember login`.")
    })?;
    println!("Rotated. The new token is saved, and the old one no longer works.");
    println!("On other computers, run `ember login` with a new token (sign in again to get one).");
    Ok(())
}

/// `ember logout`: forget the token on this computer. It never revokes by
/// itself, so it can't lock you out by accident. `--revoke` also turns the
/// token off on the server.
fn logout(rest: &[&str]) -> Result<(), String> {
    let Ok(cfg) = sync::load_config() else {
        println!("Not logged in.");
        return Ok(());
    };
    if !rest.contains(&"--revoke") {
        sync::remove_config()?;
        println!("{LOGOUT_LOCAL}");
        return Ok(());
    }
    let yes = rest.contains(&"--yes");
    match revoke_on_server(&cfg, yes, std::io::stdin().is_terminal()) {
        // The person said no: change nothing, keep the token here.
        Revoke::Refused(msg) => Err(msg),
        Revoke::Done(result) => {
            sync::remove_config()?;
            println!("{}", logout_message(&result, &cfg.server));
            Ok(())
        }
    }
}

const LOGOUT_LOCAL: &str = "Logged out here. Your token still works on the server (anyone who has it can use it).\n\
     To turn it off, run `ember logout --revoke` while you are logged in, or sign in again for a new one.";

enum Revoke {
    /// The attempt is over (it worked, or the server couldn't be asked).
    Done(Result<(), String>),
    /// Nothing was changed because the person said no or couldn't be asked.
    Refused(String),
}

/// Revoke on the server. An account with no Hack Club sign-in gets a warning
/// first and needs a typed "yes" (or `--yes`), because it can't sign back in.
fn revoke_on_server(cfg: &sync::Config, yes: bool, stdin_is_terminal: bool) -> Revoke {
    match sync::revoke_token(cfg, false) {
        Err(e) if sync::needs_force(&e) => {
            eprintln!(
                "Warning: this account has no Hack Club sign-in, so revoking locks you out for good."
            );
            if !yes && !stdin_is_terminal {
                return Revoke::Refused(
                    "not revoking: there is no terminal to ask you, and --yes was not given."
                        .into(),
                );
            }
            if !yes && !typed_yes() {
                return Revoke::Refused("cancelled: the token was not revoked.".into());
            }
            Revoke::Done(sync::revoke_token(cfg, true))
        }
        other => Revoke::Done(other),
    }
}

/// Ask for a typed "yes". Only the whole word counts (not "y").
fn typed_yes() -> bool {
    use std::io::{BufRead, Write};
    eprint!("Type yes to revoke it anyway: ");
    let _ = std::io::stderr().flush();
    let mut answer = String::new();
    std::io::stdin().lock().read_line(&mut answer).is_ok() && is_typed_yes(&answer)
}

fn is_typed_yes(answer: &str) -> bool {
    answer.trim().eq_ignore_ascii_case("yes")
}

/// What `ember logout --revoke` reports once the server has been asked.
fn logout_message(revoked: &Result<(), String>, server: &str) -> String {
    match revoked {
        Ok(()) => "Logged out. The token was revoked on the server and removed from this computer."
            .into(),
        Err(e) if e == sync::REVOKED_HINT => {
            "Logged out. The server had already stopped accepting that token; it is removed from this computer."
                .into()
        }
        Err(e) => format!(
            "Logged out here, but the token may still work on the server ({e}). \
             It was removed from this computer. Sign in at {server} again to replace it."
        ),
    }
}

/// Save (or print) everything the server holds about this account.
fn account_export(rest: &[&str]) -> Result<(), String> {
    let cfg = sync::load_config()?;
    let json = sync::export_account(&cfg)?;
    // Pretty-print when it is JSON, which it always should be.
    let text = serde_json::from_str::<serde_json::Value>(&json)
        .and_then(|v| serde_json::to_string_pretty(&v))
        .unwrap_or(json);
    match flag(rest, "--out")? {
        Some(out) => {
            // It holds account data, so only you can read the file.
            store::write_private(std::path::Path::new(out), &text)?;
            println!("Saved everything the server holds about you to {out}.");
        }
        None => println!("{text}"),
    }
    Ok(())
}

/// Whether the person has confirmed deleting `username`: the exact
/// `--yes-delete-<username>` flag, or the username typed back.
fn delete_confirmed(username: &str, rest: &[&str], typed: Option<&str>) -> bool {
    let flag = format!("--yes-delete-{username}");
    rest.contains(&flag.as_str()) || typed.is_some_and(|t| t.trim() == username)
}

fn account_delete(rest: &[&str]) -> Result<(), String> {
    use std::io::BufRead;
    let cfg = sync::load_config()?;
    let username = match sync::whoami(&cfg, std::time::Duration::from_secs(10)) {
        sync::Who::User(name) => name,
        sync::Who::Rejected => return Err(sync::REVOKED_HINT.to_string()),
        sync::Who::Failed(why) => return Err(format!("could not reach {}: {why}", cfg.server)),
    };
    let typed = if delete_confirmed(&username, rest, None) {
        None
    } else {
        eprintln!(
            "This deletes the account `{username}` on {} for good: your daily totals, syncs, \
             receipts, timelapse links and public profile. Your local log (~/.ember/ledger.jsonl) is kept.\n\
             Run `ember account export` first if you want a copy.",
            cfg.server
        );
        eprint!("Type your username to confirm: ");
        let mut line = String::new();
        std::io::stdin()
            .lock()
            .read_line(&mut line)
            .map_err(|e| e.to_string())?;
        Some(line)
    };
    if !delete_confirmed(&username, rest, typed.as_deref()) {
        return Err("that is not your username; nothing was deleted".into());
    }
    sync::delete_account(&cfg, &username)?;
    sync::remove_config()?;
    println!(
        "Deleted `{username}` on {}. Your login was removed from this computer; \
         your local log is untouched.",
        cfg.server
    );
    Ok(())
}

fn set_private(mode: &str, rest: &[&str]) -> Result<(), String> {
    let private = parse_on_off(mode)?;
    let cfg = sync::load_config()?;
    let project = match flag(rest, "--project")? {
        Some(p) => p.to_string(),
        None => hooks::project_name(&std::env::current_dir().map_err(|e| e.to_string())?),
    };
    // The name the server knows it by.
    sync::set_private(&cfg, &sendable_project(&project), private)?;
    if private {
        println!("`{project}` now shows as \"Private project\" on your public profile.");
    } else {
        println!("`{project}` now shows its name on your public profile.");
    }
    Ok(())
}

fn parse_on_off(mode: &str) -> Result<bool, String> {
    match mode {
        "on" => Ok(true),
        "off" => Ok(false),
        other => Err(format!("expected `on` or `off`, got `{other}`\n{USAGE}")),
    }
}

fn pause(on: bool) -> Result<(), String> {
    let changed = control::set_paused(&store::data_dir()?, on)?;
    if !on {
        // The watcher ended when you paused.
        activity::start();
    }
    match (on, changed) {
        (true, true) => println!("Paused. Nothing is recorded until you run `ember resume`."),
        (true, false) => println!("Already paused."),
        (false, true) => println!("Resumed. Ember is recording again."),
        (false, false) => println!("Not paused."),
    }
    if changed {
        let cfg = sync::load_config().ok();
        if let Some(line) = hackatime::pause_changed(cfg.as_ref(), &store::data_dir()?) {
            println!("{line}");
        }
    }
    Ok(())
}

/// ` until 15:30`, with the day when it isn't today.
fn until(at: i64) -> String {
    let offset = i64::from(tz::utc_offset_minutes()) * 60;
    let day = |ts: i64| ember_core::utc_date(ts + offset);
    let time = crate::explain::clock(at + offset);
    if day(at) == day(store::now()) {
        format!(" until {time}")
    } else {
        format!(" until {} {time}", day(at))
    }
}

/// `ember pause --for 1h`.
fn pause_for(rest: &[&str]) -> Result<(), String> {
    let Some(how_long) = flag(rest, "--for")? else {
        return Err(USAGE.into());
    };
    let dir = store::data_dir()?;
    let offset = i64::from(tz::utc_offset_minutes()) * 60;
    let at = control::pause_end(how_long, store::now(), offset)?;
    let changed = control::pause_until(&dir, at)?;
    println!("Paused{}. `ember resume` ends it sooner.", until(at));
    if changed {
        if let Some(line) = hackatime::pause_changed(sync::load_config().ok().as_ref(), &dir) {
            println!("{line}");
        }
    }
    Ok(())
}

fn folder_arg(rest: &[&str]) -> Result<std::path::PathBuf, String> {
    match rest.iter().find(|a| !a.starts_with('-')) {
        Some(p) => Ok(std::path::PathBuf::from(p)),
        None => std::env::current_dir().map_err(|e| e.to_string()),
    }
}

fn exclude_cmd(rest: &[&str]) -> Result<(), String> {
    let dir = store::data_dir()?;
    if rest.contains(&"--list") {
        let c = control::load(&dir)?;
        if c.excluded.is_empty() {
            println!("No folders are excluded.");
        }
        for x in &c.excluded {
            println!("{} (project `{}`)", x.path, x.project);
        }
        return Ok(());
    }
    let (added, x) = control::exclude(&dir, &folder_arg(rest)?)?;
    if added {
        println!(
            "Excluded {}. Work in it (and any project named `{}`) is no longer recorded.\nUndo with `ember include`.",
            x.path, x.project
        );
        let cfg = sync::load_config().ok();
        if let Some(line) = hackatime::folder_excluded(cfg.as_ref(), &dir) {
            println!("{line}");
        }
    } else {
        println!("{} is already excluded.", x.path);
    }
    Ok(())
}

fn include_cmd(rest: &[&str]) -> Result<(), String> {
    match control::include(&store::data_dir()?, &folder_arg(rest)?)? {
        Some(x) => println!("{} is recorded again.", x.path),
        None => println!("That folder wasn't excluded (see `ember exclude --list`)."),
    }
    Ok(())
}

/// `ember live`: the app's main screen as JSON (see `live.rs`).
fn live_cmd() -> Result<(), String> {
    import_quietly();
    let snap = crate::live::snapshot()?;
    println!(
        "{}",
        serde_json::to_string(&snap).map_err(|e| e.to_string())?
    );
    Ok(())
}

/// `ember status`: is Ember recording right now, and what has it seen today.
fn status() -> Result<(), String> {
    let dir = store::data_dir()?;
    let c = control::load(&dir)?;
    if c.paused {
        let until = c.resume_at.map(until).unwrap_or_default();
        println!("Recording: PAUSED{until} (run `ember resume`)");
    } else {
        println!("Recording: on");
    }
    if c.excluded.is_empty() {
        println!("Excluded folders: none");
    } else {
        println!("Excluded folders:");
        for x in &c.excluded {
            println!("  {} (project `{}`)", x.path, x.project);
        }
    }
    match sync::load_config() {
        Ok(cfg) => println!("Signed in to: {}", cfg.server),
        Err(_) => println!("Signed in: no (local only; `ember login` to sync)"),
    }
    println!(
        "{}",
        hackatime::status_line(&dir, &c, sync::load_config().ok().as_ref())
    );
    println!("{}", activity::status_line(&c));
    crate::relay::start_if_wanted();
    if let Some(line) = wakatime::line(sync::load_config().ok().as_ref()) {
        println!("{line}");
    }
    if let Some(line) = crate::apps::status_line(&c) {
        println!("{line}");
    }
    if let Some(line) = kindle::auto_status(&c) {
        println!("{line}");
    }
    println!("{}", handedits::status_line(&dir, c.hand_edits_on()));
    import_quietly();
    for line in remote::status_lines() {
        println!("Server over SSH: {line}");
    }
    for line in wsl::status_lines() {
        println!("WSL: {line}");
    }
    if let Some((text, problem)) = crate::wsl_link::state(&dir) {
        println!("WSL: {text}");
        if let Some(p) = problem {
            println!("    problem: {p}");
        }
    }
    let events = store::load_filed()?;
    match events.last() {
        None => println!("Events logged: 0"),
        Some(last) => {
            let now = store::now();
            let ago = duration((now - last.ts).max(0));
            println!(
                "Events logged: {} (last {ago} ago, in `{}` via {})",
                events.len(),
                last.project,
                last.tool
            );
            let offset = i64::from(tz::utc_offset_minutes()) * 60;
            let today = window_start(now, 0, offset);
            let todays: Vec<Filed> = events.into_iter().filter(|e| e.ts >= today).collect();
            let sum: i64 = credit(&todays, Rules::default())
                .values()
                .map(|t| t.credited)
                .sum();
            println!("Credited today: {}", duration(sum));
        }
    }
    Ok(())
}

fn verify() -> Result<(), String> {
    let entries = store::load()?;
    let head = entries
        .last()
        .map(|e| e.hash.as_str())
        .unwrap_or(ember_core::ledger::GENESIS);
    println!(
        "ok: {} entries, chain intact, head {}",
        entries.len(),
        &head[..16]
    );
    Ok(())
}

pub(crate) fn flag<'a>(args: &[&'a str], name: &str) -> Result<Option<&'a str>, String> {
    match args.iter().position(|a| *a == name) {
        Some(i) => args
            .get(i + 1)
            .copied()
            .map(Some)
            .ok_or(format!("{name} needs a value")),
        None => Ok(None),
    }
}

pub fn duration(secs: i64) -> String {
    let m = secs / 60;
    if secs > 0 && m == 0 {
        "<1m".to_string()
    } else if m >= 60 {
        format!("{}h {:02}m", m / 60, m % 60)
    } else {
        format!("{m}m")
    }
}

pub(crate) fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(max - 1).collect();
        t.push('…');
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_receipt_says_what_it_verified_only_when_that_is_less() {
        let reply = |held: bool, secs: i64| json!({"held": held, "verified_secs": secs});
        assert_eq!(verified_line(&reply(false, 3_600), 3_600), None);
        assert_eq!(verified_line(&json!({}), 3_600), None, "an older server");
        let some = verified_line(&reply(false, 1_800), 7_200).unwrap();
        assert!(some.contains("30m of 2h 00m"), "{some}");
        assert!(verified_line(&reply(true, 0), 60).unwrap().contains("Held"));
    }

    #[test]
    fn earlier_time_is_only_this_projects_and_inside_the_limits() {
        let edits = |project: &str, from: i64| -> Vec<Filed> {
            (0..20)
                .map(|i| Filed {
                    event: Event {
                        ts: from + i * 60,
                        project: project.into(),
                        tool: "cli".into(),
                        kind: EventKind::HumanEdit,
                        diff: Some(DiffStat {
                            added: 3 + i as u32,
                            ..Default::default()
                        }),
                        session: None,
                    },
                    project: project.into(),
                    budget: None,
                })
                .collect()
        };
        let mut events = edits("game", 10_000);
        events.extend(edits("site", 20_000));
        events.extend(edits("game", 90_000));
        assert_eq!(
            earlier_time(&events, "game", 0, 80_000),
            Some((19 * 60, 10_000))
        );
        assert_eq!(earlier_time(&events, "game", 12_000, 80_000), None);
        assert_eq!(earlier_time(&events, "blog", 0, 80_000), None);
    }

    #[test]
    fn the_sign_in_question_does_not_promise_privacy() {
        let q = BOARD_QUESTION;
        assert!(q.contains("public either way") && q.contains("ember private on"));
        for wrong in ["Never public", "Staying private", "Make your data public"] {
            assert!(!q.contains(wrong), "{wrong}");
        }
    }

    #[test]
    fn the_hint_names_every_project_to_send_first() {
        assert_eq!(vouch_hint(&[]), None);
        let hint = |p: &[&str]| vouch_hint(&p.iter().map(|p| p.to_string()).collect::<Vec<_>>());
        assert!(hint(&["site"]).unwrap().contains("in `site` then"));
        let three = hint(&["a", "b", "c"]).unwrap();
        assert!(three.contains("in `a`, `b` and `c` then"), "{three}");
    }

    #[test]
    fn login_takes_a_bare_host_and_remembers_the_server() {
        let ok =
            |flag, saved: Option<&str>| login_server(flag, saved.map(String::from), false).unwrap();
        assert_eq!(ok(Some("ember.example/"), None), "https://ember.example");
        assert_eq!(
            ok(Some("http://127.0.0.1:8787"), Some("https://old")),
            "http://127.0.0.1:8787"
        );
        assert_eq!(ok(None, Some("https://old.example")), "https://old.example");
        assert!(login_server(None, None, false).is_err());
        // A browser sign-in needs no address; a pasted token is never sent to
        // the usual server, since another server may have made it.
        assert_eq!(
            login_server(None, None, true).unwrap(),
            sync::DEFAULT_SERVER
        );
        assert_eq!(
            login_server(None, Some("https://old.example".into()), true).unwrap(),
            "https://old.example"
        );
    }

    #[test]
    fn the_cli_prints_holds_as_held_and_notes_as_note() {
        let review: ember_core::receipt::Review = serde_json::from_value(serde_json::json!({
            "chain_ok": true, "recomputed_secs": 0, "claimed_secs": 0, "inferred_secs": 0,
            "agent_alone_secs": 0, "prompts": 0, "generic_prompts": 0, "commits": 0,
            "events": 0, "flags": ["A hold."], "notes": ["A note."]
        }))
        .unwrap();
        assert_eq!(
            review_lines(&review),
            vec!["  held: A hold.".to_string(), "  note: A note.".to_string()]
        );
    }

    #[test]
    fn only_an_explicit_yes_goes_public() {
        for yes in ["y", "Y\n", " yes ", "YES"] {
            assert!(is_yes(yes), "{yes:?}");
        }
        for no in ["", "\n", "n", "no", "yeah", "ok", "1"] {
            assert!(!is_yes(no), "{no:?}");
        }
    }

    #[test]
    fn windows_start_at_utc_midnight() {
        let now = 1_796_360_508; // 2026-12-04 05:01 UTC
        let start = window_start(now, 1, 0);
        assert_eq!(start % 86_400, 0);
        assert_eq!(ember_core::utc_date(start), "2026-12-03");
        assert!(start <= now - 86_400);
    }

    fn edit_at(ts: i64, project: &str) -> Event {
        Event {
            ts,
            project: project.into(),
            tool: "vscode".into(),
            kind: EventKind::HumanEdit,
            diff: None,
            session: None,
        }
    }

    #[test]
    fn long_project_names_are_cut_to_what_the_server_takes() {
        // 35 Japanese characters, 105 bytes: a folder name the server refused.
        let long = "\u{3042}".repeat(35);
        let cut = sendable_project(&long);
        assert_eq!(cut, "\u{3042}".repeat(33));
        assert!(cut.len() <= MAX_PROJECT_BYTES);
        assert_eq!(sendable_project("game"), "game");

        // Two names that only differ past the cut become one row, so the
        // server never sees the same day and project twice.
        let a = format!("{}a", "x".repeat(100));
        let b = format!("{}b", "x".repeat(100));
        let events = sendable_events(
            [edit_at(10, &a), edit_at(1000, &a), edit_at(1060, &b)]
                .into_iter()
                .map(|event| Filed {
                    project: event.project.clone(),
                    event,
                    budget: None,
                }),
            500,
            2_000,
        );
        assert_eq!(events.len(), 2);
        let (_, blocks) = block_window(&events, 500, 0);
        assert!(blocks.iter().all(|b| b.project.len() <= MAX_PROJECT_BYTES));
        let rows = day_rows(
            &events,
            500,
            0,
            vec![("1970-01-01".into(), "x".repeat(100))],
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["project"], "x".repeat(100));
    }

    #[test]
    fn an_ai_at_work_since_before_the_window_counts_on_its_first_day() {
        let since = 86_400 * 20_000;
        let at = |ts, kind| {
            let mut e = edit_at(since + ts, "a");
            e.kind = kind;
            Filed {
                project: "a".into(),
                event: e,
                budget: None,
            }
        };
        let prompt = ember_core::PromptStats::from_text("write the level editor");
        let events = [
            at(-3_600, EventKind::Prompt(prompt)),
            at(7_200, EventKind::AgentStop),
        ];
        let rows = day_rows(&events, since, 0, vec![]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["agent_alone_secs"], 7_200);
    }

    #[test]
    fn a_block_across_the_first_midnight_keeps_the_part_after_it() {
        let since = 86_400 * 20_000;
        let mut events = [edit_at(since - 3_600, "a"), edit_at(since + 7_200, "a")];
        let prompt = ember_core::PromptStats::from_text("write the level editor");
        events[0].kind = EventKind::Prompt(prompt);
        events[1].kind = EventKind::AgentStop;
        let sent = |from| -> Vec<(i64, i64)> {
            let (_, blocks) = block_window(&events, from, 0);
            blocks
                .iter()
                .map(|b| (b.start - since, b.end - since))
                .collect()
        };
        assert_eq!(sent(since), [(0, 7_200)]);
        assert_eq!(sent(since - 86_400), [(-3_600, 0), (0, 7_200)]);
    }

    #[test]
    fn blocks_are_sent_with_the_window_they_cover() {
        let events = [edit_at(1000, "a"), edit_at(1060, "a")];
        let (from, blocks) = block_window(&events, 500, 0);
        assert_eq!(from, 500);
        assert_eq!(blocks.len(), 1);
        assert_eq!((blocks[0].start, blocks[0].end), (1000, 1060));
        // The wire shape the server reads.
        let json = serde_json::to_value(&blocks[0]).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"start":1000,"end":1060,"project":"a","tool":"vscode","kind":"human"})
        );
    }

    #[test]
    fn too_many_blocks_drop_the_oldest_and_move_the_window() {
        // 20-minute gaps keep every pair of edits a separate block.
        let mut events = Vec::new();
        for i in 0..(MAX_BLOCKS as i64 + 10) {
            events.push(edit_at(i * 1200, "a"));
            events.push(edit_at(i * 1200 + 60, "a"));
        }
        let (from, blocks) = block_window(&events, 0, 0);
        assert_eq!(blocks.len(), MAX_BLOCKS);
        assert_eq!(from, blocks[0].start);
        assert!(from > 0);
    }

    #[test]
    fn windows_start_at_your_own_midnight() {
        let now = 1_796_360_508; // 2026-12-04 05:01 UTC
        for minutes in [840, -720, 330, 0] {
            let offset = minutes * 60;
            let start = window_start(now, 1, offset);
            assert_eq!((start + offset) % 86_400, 0, "{minutes}");
            assert!(
                start <= now - 86_400 && start > now - 2 * 86_400,
                "{minutes}"
            );
        }
        // +14:00: it is 19:01 on the 4th there, so one day back starts the 3rd.
        let start = window_start(now, 1, 14 * 3600);
        assert_eq!(ember_core::utc_date(start + 14 * 3600), "2026-12-03");
    }

    #[test]
    fn durations_read_well() {
        assert_eq!(duration(0), "0m");
        assert_eq!(duration(59), "<1m");
        assert_eq!(duration(125), "2m");
        assert_eq!(duration(3 * 3600 + 5 * 60), "3h 05m");
    }

    #[test]
    fn link_takes_at_most_one_address() {
        assert_eq!(link_target(&[]).unwrap(), None);
        assert_eq!(
            link_target(&["--project", "x", "https://github.com/o/r"]).unwrap(),
            Some("https://github.com/o/r")
        );
        assert_eq!(link_target(&["a", "--project", "x"]).unwrap(), Some("a"));
        assert!(link_target(&["a", "b"]).is_err());
        assert!(link_target(&["--oops"]).is_err());
    }

    #[test]
    fn origin_remotes_become_https_links() {
        let git = |args: &[&str], dir: &std::path::Path| {
            let ok = std::process::Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(args)
                .status()
                .unwrap()
                .success();
            assert!(ok, "git {args:?}");
        };
        let dir = std::env::temp_dir().join(format!("ember-link-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        git(&["init", "-q"], &dir);
        assert!(origin_repo(&dir).is_err(), "no remote yet");
        for (remote, want) in [
            (
                "git@github.com:ims-asb/ember.git",
                Some("https://github.com/ims-asb/ember"),
            ),
            (
                "https://github.com/ims-asb/ember.git",
                Some("https://github.com/ims-asb/ember"),
            ),
            (
                "ssh://git@github.com/ims-asb/ember",
                Some("https://github.com/ims-asb/ember"),
            ),
            ("git@gitlab.com:ims-asb/ember.git", None),
        ] {
            // Fails the first time (no origin yet), which is fine.
            let _ = std::process::Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args(["remote", "remove", "origin"])
                .output();
            git(&["remote", "add", "origin", remote], &dir);
            assert_eq!(origin_repo(&dir).ok().as_deref(), want, "{remote}");
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn private_takes_on_or_off() {
        assert_eq!(parse_on_off("on"), Ok(true));
        assert_eq!(parse_on_off("off"), Ok(false));
        assert!(parse_on_off("maybe").is_err());
    }

    #[test]
    fn login_token_sources_in_order() {
        assert_eq!(
            token_for_login(Some("flag"), Some("env".into())).as_deref(),
            Some("flag")
        );
        assert_eq!(
            token_for_login(None, Some(" env \n".into())).as_deref(),
            Some("env")
        );
        assert_eq!(token_for_login(None, Some("  ".into())), None);
        assert_eq!(token_for_login(None, None), None);
    }

    #[test]
    fn submitting_without_a_terminal_needs_yes() {
        assert!(check_can_confirm(false, true).is_ok());
        assert!(check_can_confirm(true, false).is_ok());
        assert!(check_can_confirm(true, true).is_ok());
        let e = check_can_confirm(false, false).unwrap_err();
        assert!(e.contains("--yes") && e.contains("no terminal"), "{e}");
    }

    #[test]
    fn revoking_a_non_hack_club_account_needs_a_yes() {
        use sync::tests::{cfg, fake_server_seq};
        let conflict = ("409 Conflict", "no Hack Club sign-in");
        // No terminal and no --yes: refused, and the server is asked only once.
        let (url, seen) = fake_server_seq(vec![conflict]);
        assert!(matches!(
            revoke_on_server(&cfg(&url), false, false),
            Revoke::Refused(m) if m.contains("--yes")
        ));
        assert_eq!(seen.join().unwrap().len(), 1);
        // --yes: asks again with force and goes through.
        let (url, seen) = fake_server_seq(vec![conflict, ("200 OK", "{}")]);
        assert!(matches!(
            revoke_on_server(&cfg(&url), true, false),
            Revoke::Done(Ok(()))
        ));
        let seen = seen.join().unwrap();
        assert!(seen[0].starts_with("DELETE /api/token "));
        assert!(seen[1].starts_with("DELETE /api/token?force=1 "));
    }

    #[test]
    fn revoking_a_hack_club_account_needs_no_question() {
        let (url, seen) = sync::tests::fake_server_seq(vec![("200 OK", "{}")]);
        assert!(matches!(
            revoke_on_server(&sync::tests::cfg(&url), false, false),
            Revoke::Done(Ok(()))
        ));
        assert_eq!(seen.join().unwrap().len(), 1);
    }

    #[test]
    fn an_unreachable_server_still_logs_you_out_locally() {
        let r = revoke_on_server(&sync::tests::cfg("http://127.0.0.1:1"), false, false);
        assert!(matches!(r, Revoke::Done(Err(_))));
    }

    #[test]
    fn only_the_whole_word_yes_revokes() {
        assert!(is_typed_yes("yes\n") && is_typed_yes(" YES "));
        for no in ["", "y", "no", "yes please", "yep"] {
            assert!(!is_typed_yes(no), "{no:?}");
        }
    }

    #[test]
    fn logout_says_what_happened() {
        assert!(logout_message(&Ok(()), "http://s").contains("revoked on the server"));
        assert!(
            logout_message(&Err(sync::REVOKED_HINT.into()), "http://s").contains("already stopped")
        );
        let m = logout_message(&Err("could not reach http://s: down".into()), "http://s");
        assert!(m.contains("may still work") && m.contains("removed from this computer"));
    }

    #[test]
    fn deleting_needs_the_exact_username() {
        assert!(delete_confirmed("luke", &["--yes-delete-luke"], None));
        assert!(!delete_confirmed("luke", &["--yes-delete-sam"], None));
        assert!(!delete_confirmed("luke", &["--yes"], None));
        assert!(!delete_confirmed("luke", &[], None));
        assert!(delete_confirmed("luke", &[], Some("luke\n")));
        assert!(!delete_confirmed("luke", &[], Some("Luke")));
        assert!(!delete_confirmed("luke", &[], Some("")));
    }

    #[test]
    fn flags_parse() {
        assert_eq!(flag(&["--days", "7"], "--days").unwrap(), Some("7"));
        assert_eq!(flag(&[], "--days").unwrap(), None);
        assert!(flag(&["--days"], "--days").is_err());
    }
}
