// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! What the desktop app's setup, sign-in and folder screens do. Each function
//! wraps something the command line already does (`setup all --write`,
//! `login --browser`, `exclude`), so the two cannot drift apart.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;

use crate::apps;
use crate::control::{self, Excluded};
use crate::setup::{self, Install};
use crate::{
    cli, cline_cli, codex, freebuff, hackatime, hermes, pi, plugins, remote, server_setup,
    ssh_seen, store, sync, taskui,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ToolSetup {
    pub tool: String,
    /// The tool's folder exists in your home folder.
    pub found: bool,
    /// `on` (hook installed), `stale` (points at an old ember) or `off`.
    pub state: &'static str,
    /// What to call it, when the tool's name isn't enough.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Settings {
    pub tools: Vec<ToolSetup>,
    /// Found tools that need no setup.
    pub auto: Vec<&'static str>,
    /// The one you're signed in to, or the usual one.
    pub server: String,
    pub excluded: Vec<Excluded>,
    /// Whether to say when a newer version is out.
    pub update_notices: bool,
    /// Whether reading and coding by hand count, or none if that can't work here.
    pub activity: Option<bool>,
    /// Running from a disk image or a temporary copy: move the app first.
    pub move_first: bool,
}

/// Hook state of every tool `ember setup all` knows, under `home`, and whether
/// the editors you use have Ember's plugin.
pub fn tools_at(home: &Path, exe: &str) -> Vec<ToolSetup> {
    cli::DETECTED_TOOLS
        .iter()
        .map(|(tool, dirs)| {
            let found = cli::detected(home, tool, dirs);
            let text =
                std::fs::read_to_string(setup::hook_file_under(home, tool)).unwrap_or_default();
            let state = match match *tool {
                "opencode" | "kilo" | "amp" => setup::opencode_state(&text, exe),
                _ => setup::json_hook_state(&text, tool, exe),
            } {
                Install::Current => "on",
                Install::Stale => "stale",
                Install::No => "off",
            };
            ToolSetup {
                tool: (*tool).to_string(),
                found,
                state,
                label: None,
            }
        })
        .chain(
            plugins::found(&plugins::Places::here(home))
                .into_iter()
                .map(|p| ToolSetup {
                    tool: p.target.to_string(),
                    found: true,
                    state: if p.installed { "on" } else { "off" },
                    label: Some(format!("plugin for {}", p.editors.join(", "))),
                }),
        )
        .collect()
}

/// Tools found on this computer that need no setup, because Ember reads the
/// session files they already write.
pub fn read_without_setup() -> Vec<&'static str> {
    let exists = |d: &Path| d.is_dir();
    let mut found = Vec::new();
    if codex::sessions_dir().is_some_and(|d| d.parent().is_some_and(exists)) {
        found.push("codex");
    }
    for file in taskui::task_files() {
        if !found.contains(&file.tool) {
            found.push(file.tool);
        }
    }
    if !found.contains(&"cline") && cline_cli::sessions_dir().is_some_and(|d| exists(&d)) {
        found.push("cline");
    }
    if pi::roots().iter().any(|d| exists(d)) {
        found.push("pi");
    }
    if hermes::hermes_homes().iter().any(|d| exists(d)) {
        found.push("hermes");
    }
    if freebuff::roots().iter().any(|d| exists(d)) {
        found.push("freebuff");
    }
    found
}

/// Tools whose work Ember will see: hooked up, or read on their own.
pub fn connected() -> Result<Vec<String>, String> {
    let mut on: Vec<String> = tools_at(&setup::home()?, &store::self_path())
        .into_iter()
        .filter(|t| t.state == "on")
        .map(|t| t.tool)
        .collect();
    on.extend(read_without_setup().into_iter().map(str::to_string));
    Ok(on)
}

/// A server you use over SSH whose AI tools aren't counted yet, and what a yes
/// to it allows. Looking connects to nothing.
#[derive(Debug, Serialize)]
pub struct ServerOffer {
    pub host: String,
    pub steps: Vec<String>,
    pub limits: &'static str,
    pub shared: &'static str,
}

pub fn server_offer() -> Result<Option<ServerOffer>, String> {
    let first = ssh_seen::offers(&store::data_dir()?).into_iter().next();
    Ok(first.map(|s| ServerOffer {
        steps: server_setup::steps(&s.host),
        host: s.host,
        limits: server_setup::LIMITS,
        shared: server_setup::SHARED,
    }))
}

/// You pressed yes to that offer. Any other name is refused, so the page can't
/// choose where Ember connects. Returns what happened, as text.
pub fn set_up_server(host: &str) -> Result<String, String> {
    if !ssh_seen::offers(&store::data_dir()?)
        .iter()
        .any(|s| s.host == host)
    {
        return Err(format!("{host} is no longer offered"));
    }
    let mut last = String::new();
    server_setup::set_up(host, &mut |line| {
        if line.starts_with("Done.") {
            last = line.to_string();
        }
    })?;
    Ok(last)
}

pub fn skip_server(host: &str) -> Result<(), String> {
    ssh_seen::refuse(host)
}

/// What the app does in the background, so its numbers move without anyone
/// running a command: read new Codex, Cline and similar sessions, then send
/// totals if you're signed in (at most every few minutes).
pub fn catch_up() {
    cli::import_local();
    crate::wsl::read_quietly();
    remote::pull_quietly();
    sync::maybe_auto_sync_and_reap();
}

/// Who the setup screen says you are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Account {
    /// This computer has a sign-in, and the server didn't refuse it.
    pub signed_in: bool,
    pub username: Option<String>,
    /// Why there is no username, though this computer has a sign-in.
    pub problem: Option<String>,
}

/// Asks the server who you are, so it can take a few seconds when the server is
/// slow; the app calls it on demand only.
pub fn account() -> Account {
    let Ok(cfg) = sync::load_config() else {
        return Account {
            signed_in: false,
            username: None,
            problem: None,
        };
    };
    account_of(
        &cfg.server,
        sync::whoami(&cfg, std::time::Duration::from_secs(4)),
    )
}

fn account_of(server: &str, who: sync::Who) -> Account {
    let host = server.trim_start_matches("https://");
    let (signed_in, username, problem) = match who {
        sync::Who::User(name) => (true, Some(name), None),
        sync::Who::Rejected => (
            false,
            None,
            Some(format!("{host} signed this computer out. Your time is still here, and is sent once you sign in again.")),
        ),
        sync::Who::Failed(_) => (
            true,
            None,
            Some(format!("Can't reach {host} right now. Your time is kept here and sent later.")),
        ),
    };
    Account {
        signed_in,
        username,
        problem,
    }
}

/// Everything the setup screen shows but your account. Asks no server.
pub fn settings() -> Result<Settings, String> {
    let dir = store::data_dir()?;
    let cfg = sync::load_config().ok();
    let control = control::load(&dir)?;
    Ok(Settings {
        tools: tools_at(&setup::home()?, &store::self_path()),
        auto: read_without_setup(),
        server: cfg.map_or_else(|| sync::DEFAULT_SERVER.to_string(), |c| c.server),
        activity: Some(crate::activity::is_on(&control)),
        excluded: control.excluded,
        update_notices: crate::update::notices_enabled(),
        move_first: temporary_mac_location(&store::self_path()),
    })
}

/// Whether the app should open on its welcome screen: nothing has been recorded
/// or set up here, and nothing was said yet about reading and hand coding.
pub fn first_run(
    actions: usize,
    signed_in: bool,
    control: &control::Control,
    tools: &[ToolSetup],
) -> bool {
    actions == 0
        && !signed_in
        && control.activity.is_none()
        && !control.activity_told
        && tools.iter().all(|t| t.state == "off")
}

/// Install Ember's hook into every found tool that doesn't have a current one,
/// and its plugin into editors that lack it.
/// Returns the tools it installed. Codex needs nothing; git is per repository.
/// One tool's broken settings file doesn't stop the others.
pub fn setup_all() -> Result<Vec<String>, String> {
    let exe = store::self_path();
    if temporary_mac_location(&exe) {
        return Err(
            "move Ember into your Applications folder, open it from there, then set up".into(),
        );
    }
    let mut done = Vec::new();
    let mut failed = Vec::new();
    for t in tools_at(&setup::home()?, &exe) {
        if t.found && t.state != "on" {
            match cli::run_setup(&t.tool, true, cli::Say::Change) {
                Ok(()) => done.push(t.tool),
                Err(e) => failed.push(format!("{}: {e}", t.tool)),
            }
        }
    }
    if failed.is_empty() {
        Ok(done)
    } else if done.is_empty() {
        Err(failed.join("; "))
    } else {
        Err(format!(
            "set up {}, but not {}",
            done.join(", "),
            failed.join("; ")
        ))
    }
}

/// Whether macOS is running the app from a place that goes away: straight from
/// the .dmg, or from the read-only copy it makes of a downloaded app. Hooks
/// pointing there would stop working.
pub(crate) fn temporary_mac_location(exe: &str) -> bool {
    cfg!(target_os = "macos")
        && (exe.starts_with("/Volumes/") || exe.contains("/AppTranslocation/"))
}

/// A server address the app will sign in to: https only (plain http only to
/// this computer, for testing), no path or login.
pub fn clean_server(input: &str) -> Result<String, String> {
    let s = input.trim().trim_end_matches('/');
    if s.is_empty() {
        return Err("type your Ember server's address (your program gives it to you)".into());
    }
    // `ember.example.com` means https. Anything with a `:` or no dot does not.
    let bare = s.contains('.') && !s.contains(':');
    let s = &if bare {
        format!("https://{s}")
    } else {
        s.to_string()
    };
    let (rest, plain) = match s.strip_prefix("https://") {
        Some(r) => (r, false),
        None => (
            s.strip_prefix("http://")
                .ok_or("the address must start with https://")?,
            true,
        ),
    };
    if rest.is_empty() || rest.contains(['/', '\\', '@', ' ', '?', '#']) {
        return Err("use just the server's address, like https://ember.example.com".into());
    }
    if plain {
        let host = rest.rsplit_once(':').map_or(rest, |(h, _)| h);
        if !matches!(host, "localhost" | "127.0.0.1" | "[::1]") {
            return Err("the address must start with https://".into());
        }
    }
    Ok(s.to_string())
}

/// Counts the presses of the sign-in button.
static SIGN_INS: AtomicU64 = AtomicU64::new(0);

/// Sign in with Hack Club in the browser, like `ember login --browser`.
/// Blocks until sign-in finishes or times out; returns your username. Calling it
/// again, because you closed the browser's tab, ends the call before it.
pub fn sign_in(server: &str) -> Result<String, String> {
    let server = clean_server(server)?;
    let mine = SIGN_INS.fetch_add(1, Ordering::Relaxed) + 1;
    let latest = || SIGN_INS.load(Ordering::Relaxed) == mine;
    let token = sync::browser_login_while(&server, &latest)
        .map_err(|e| e.replace("Run `ember login --browser` again.", "Try again."))?;
    let cfg = sync::Config { server, token };
    sync::save_config(&cfg)?;
    match sync::whoami(&cfg, std::time::Duration::from_secs(10)) {
        sync::Who::User(name) => Ok(name),
        sync::Who::Rejected => Err("the server didn't accept the new sign-in".into()),
        sync::Who::Failed(why) => Err(format!("signed in, but couldn't check it: {why}")),
    }
}

/// Forget the token on this computer (it stays valid on the server).
pub fn sign_out() -> Result<bool, String> {
    sync::remove_config()
}

/// Your public profile page, once you're signed in.
pub fn profile_url() -> Result<String, String> {
    let cfg = sync::load_config().map_err(|_| "sign in first".to_string())?;
    match sync::whoami(&cfg, std::time::Duration::from_secs(5)) {
        sync::Who::User(name) => Ok(format!("{}/u/{name}", cfg.server.trim_end_matches('/'))),
        _ => Err("couldn't reach the server".into()),
    }
}

/// One row of the art apps list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ArtApp {
    pub id: &'static str,
    pub name: &'static str,
    pub on: bool,
    /// The project its time goes to.
    pub project: String,
}

/// Every app `ember apps` knows, and which are chosen.
pub fn art_apps() -> Result<Vec<ArtApp>, String> {
    let chosen = control::load(&store::data_dir()?)?.apps;
    Ok(apps::CATALOG
        .iter()
        .map(|a| {
            let project = chosen.get(a.id);
            ArtApp {
                id: a.id,
                name: a.name,
                on: project.is_some(),
                project: project
                    .filter(|p| !p.is_empty())
                    .map_or(a.name, String::as_str)
                    .to_string(),
            }
        })
        .collect())
}

/// Tick or untick an art app, or change its project.
pub fn set_art_app(id: &str, on: bool, project: Option<&str>) -> Result<(), String> {
    let dir = store::data_dir()?;
    if !on {
        return apps::turn_off(&dir, id).map(|_| ());
    }
    match apps::turn_on(&dir, id, project)?.2 {
        None if !crate::desk::supported() => Err(
            "added, but it can't work yet: Ember can't see the app in front here. On GNOME, \
                 run `ember auto on activity`"
                .into(),
        ),
        None => Ok(()),
        Some(e) => Err(format!(
            "counted, but it won't start with your computer: {e}"
        )),
    }
}

pub fn open_url(url: &str) {
    sync::open_in_browser(url);
}

/// What the app shows after a folder was excluded.
#[derive(Debug, Serialize)]
pub struct Exclusion {
    #[serde(flatten)]
    pub folder: Excluded,
    /// What it means for the Hackatime total, if anything.
    pub note: Option<String>,
}

pub fn exclude_folder(folder: &Path) -> Result<Exclusion, String> {
    let dir = store::data_dir()?;
    let (added, folder) = control::exclude(&dir, folder)?;
    let note = added
        .then(|| hackatime::folder_excluded(sync::load_config().ok().as_ref(), &dir))
        .flatten();
    Ok(Exclusion { folder, note })
}

/// The app's pause button. The server is told in the background, so the button
/// answers at once; a sync tries again if that fails.
pub fn set_paused(paused: bool) -> Result<bool, String> {
    let dir = store::data_dir()?;
    let changed = control::set_paused(&dir, paused)?;
    pause_noted(changed, dir);
    Ok(changed)
}

/// Whether today's time is shown beside the tray icon.
pub fn tray_time() -> bool {
    store::data_dir()
        .and_then(|d| control::load(&d))
        .is_ok_and(|c| c.tray_time)
}

pub fn set_tray_time(on: bool) -> Result<(), String> {
    control::change(&store::data_dir()?, |c| {
        c.tray_time = on;
        Ok(())
    })
}

/// Pause for some time: `1h`, `90m` or `tomorrow`.
pub fn pause_for(how_long: &str) -> Result<i64, String> {
    let dir = store::data_dir()?;
    let at = control::pause_end(
        how_long,
        store::now(),
        i64::from(crate::tz::utc_offset_minutes()) * 60,
    )?;
    let changed = control::pause_until(&dir, at)?;
    pause_noted(changed, dir);
    Ok(at)
}

/// Tell the Hackatime part of the total, off the caller's thread.
fn pause_noted(changed: bool, dir: std::path::PathBuf) {
    if changed {
        std::thread::spawn(move || {
            hackatime::pause_changed(sync::load_config().ok().as_ref(), &dir);
        });
    }
}

pub fn include_folder(folder: &Path) -> Result<Option<Excluded>, String> {
    control::include(&store::data_dir()?, folder)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn a_server_that_is_down_does_not_look_like_signed_out() {
        let of = |who| account_of("https://ember.example.com", who);
        let down = of(sync::Who::Failed("502".into()));
        assert!(down.signed_in && down.username.is_none());
        assert!(down.problem.unwrap().contains("ember.example.com"));
        // This one has to sign in again, and is told why.
        let out = of(sync::Who::Rejected);
        assert!(!out.signed_in && out.problem.is_some());
        let fine = of(sync::Who::User("sam".into()));
        assert_eq!(fine.username.as_deref(), Some("sam"));
        assert_eq!(fine.problem, None);
    }

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ember-appctl-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn tools_show_found_and_hook_state() {
        let home = temp("tools");
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        let exe = "/opt/ember";
        let t = tools_at(&home, exe);
        let claude = t.iter().find(|t| t.tool == "claude-code").unwrap();
        assert_eq!((claude.found, claude.state), (true, "off"));
        let cursor = t.iter().find(|t| t.tool == "cursor").unwrap();
        assert_eq!((cursor.found, cursor.state), (false, "off"));

        let new = setup::merge_claude_settings(None, exe, false).unwrap();
        std::fs::write(home.join(".claude").join("settings.json"), new).unwrap();
        let t = tools_at(&home, exe);
        assert_eq!(
            t.iter().find(|t| t.tool == "claude-code").unwrap().state,
            "on"
        );
        let t = tools_at(&home, "/somewhere/else");
        assert_eq!(
            t.iter().find(|t| t.tool == "claude-code").unwrap().state,
            "stale"
        );
    }

    #[test]
    fn only_a_fresh_install_opens_on_the_welcome_screen() {
        let new = control::Control::default();
        let tool = |state| ToolSetup {
            tool: "claude-code".into(),
            found: true,
            state,
            label: None,
        };
        assert!(first_run(0, false, &new, &[tool("off")]));
        assert!(!first_run(1, false, &new, &[tool("off")]));
        assert!(!first_run(0, true, &new, &[tool("off")]));
        assert!(!first_run(0, false, &new, &[tool("on")]));
        assert!(!first_run(0, false, &new, &[tool("stale")]));
        for c in [
            control::Control {
                activity: Some(false),
                ..Default::default()
            },
            control::Control {
                activity_told: true,
                ..Default::default()
            },
        ] {
            assert!(!first_run(0, false, &c, &[tool("off")]));
        }
    }

    #[test]
    fn the_usual_server_is_one_the_app_accepts() {
        assert_eq!(
            clean_server(sync::DEFAULT_SERVER).unwrap(),
            sync::DEFAULT_SERVER
        );
    }

    #[test]
    fn server_addresses_are_checked() {
        assert_eq!(
            clean_server(" https://a.example.com/ ").unwrap(),
            "https://a.example.com"
        );
        assert_eq!(
            clean_server("a.example.com/").unwrap(),
            "https://a.example.com"
        );
        assert!(clean_server("").is_err());
        assert!(clean_server("example").is_err());
        assert!(clean_server("a.example.com/x").is_err());
        assert!(clean_server("https://a.example.com/x").is_err());
        assert!(clean_server("https://user@a.example.com").is_err());
        assert!(clean_server("javascript:alert(1)").is_err());
        assert!(clean_server("https://").is_err());
        assert!(clean_server("http://a.example.com").is_err());
        assert!(clean_server("http://localhost.evil.com:80").is_err());
        assert!(clean_server("https://a.example.com\\x").is_err());
        assert_eq!(
            clean_server("http://127.0.0.1:8080").unwrap(),
            "http://127.0.0.1:8080"
        );
        assert!(clean_server("http://localhost").is_ok());
    }
}
