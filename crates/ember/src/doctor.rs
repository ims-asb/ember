// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember doctor`: one line per thing that has to work for tracking, each with a
//! plain fix. Every check is quick (the network one gives up after 5 seconds).

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::setup::{self, Install};
use crate::sync::{self, Who};
use crate::{codex, store};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Ok,
    Bad,
    /// Not applicable, or nothing to report.
    Skip,
}

#[derive(Debug)]
pub struct Check {
    pub mark: Mark,
    pub label: String,
    pub detail: String,
    pub fix: Option<String>,
    /// A failing essential check makes `ember doctor` exit 1.
    pub essential: bool,
}

impl Check {
    fn new(mark: Mark, label: &str, detail: impl Into<String>) -> Check {
        Check {
            mark,
            label: label.into(),
            detail: detail.into(),
            fix: None,
            essential: false,
        }
    }
    fn ok(label: &str, detail: impl Into<String>) -> Check {
        Check::new(Mark::Ok, label, detail)
    }
    fn skip(label: &str, detail: impl Into<String>) -> Check {
        Check::new(Mark::Skip, label, detail)
    }
    fn bad(label: &str, detail: impl Into<String>, fix: impl Into<String>) -> Check {
        Check {
            fix: Some(fix.into()),
            ..Check::new(Mark::Bad, label, detail)
        }
    }
    fn essential(mut self) -> Check {
        self.essential = true;
        self
    }
    fn with_fix(mut self, fix: &str) -> Check {
        self.fix = Some(fix.into());
        self
    }
}

/// Everything a check looks at, so tests can point it at temp folders.
pub struct Env {
    pub data_dir: PathBuf,
    pub home: PathBuf,
    pub cwd: PathBuf,
    pub exe: String,
    pub codex_dir: Option<PathBuf>,
    pub now: i64,
    pub net_timeout: Duration,
}

pub fn run_cli() -> std::process::ExitCode {
    let env = match system_env() {
        Ok(e) => e,
        Err(e) => {
            eprintln!("ember: {e}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let checks = run(&env);
    print!("{}", render(&checks));
    if all_essentials_pass(&checks) {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    }
}

fn system_env() -> Result<Env, String> {
    Ok(Env {
        data_dir: store::data_dir()?,
        home: setup::home()?,
        cwd: std::env::current_dir().map_err(|e| e.to_string())?,
        exe: store::self_path(),
        codex_dir: codex::sessions_dir(),
        now: store::now(),
        net_timeout: Duration::from_secs(5),
    })
}

pub fn run(env: &Env) -> Vec<Check> {
    let mut checks = config_checks(env);
    // Only look at the update note when the server check just ran.
    let network_ran = checks.iter().any(|c| c.label == "Server");
    checks.extend(update_check(
        &env.data_dir,
        env.now,
        crate::update::current_version(),
        network_ran,
    ));
    let hooks = hook_checks(env);
    let codex = codex_check(env);
    let in_wsl = crate::wsl::counted(&env.data_dir);
    checks.push(tracking_summary(&hooks, &codex, in_wsl));
    checks.extend(fold_unused_tools(hooks));
    checks.push(codex);
    checks.push(ledger_check(&env.data_dir));
    checks.extend(remote_checks(&env.data_dir));
    checks.extend(wsl_checks(&env.data_dir));
    checks.extend(sync_checks(env));
    checks.extend(folder_checks(&env.data_dir));
    checks.extend(startup_check(&env.data_dir));
    checks
}

/// Only for the window managers that often skip startup entries.
fn startup_check(dir: &Path) -> Option<Check> {
    let c = crate::control::load(dir).ok()?;
    crate::activity::startup_hint_here(&c).map(|hint| Check::skip("Startup", hint))
}

/// Tools that aren't set up are not a problem, so they share one line instead
/// of one line (and one fix) each.
fn fold_unused_tools(hooks: Vec<Check>) -> Vec<Check> {
    let (unused, mut shown): (Vec<Check>, Vec<Check>) = hooks
        .into_iter()
        .partition(|c| c.mark == Mark::Skip && c.detail.starts_with("not installed"));
    if !unused.is_empty() {
        let names: Vec<&str> = unused
            .iter()
            .map(|c| c.label.trim_end_matches(" hook"))
            .collect();
        shown.push(
            Check::skip(
                "Other tools",
                format!(
                    "not set up: {} (fine if you don't use them)",
                    names.join(", ")
                ),
            )
            .with_fix(
                "if you use one, run `ember setup all --write` (git: `ember setup git --write` in a project)",
            ),
        );
    }
    shown
}

pub fn all_essentials_pass(checks: &[Check]) -> bool {
    checks.iter().all(|c| !(c.essential && c.mark == Mark::Bad))
}

pub fn render(checks: &[Check]) -> String {
    let mut out = String::new();
    for c in checks {
        let sign = match c.mark {
            Mark::Ok => "✓",
            Mark::Bad => "✗",
            Mark::Skip => "–",
        };
        out.push_str(&format!("{sign} {}: {}\n", c.label, c.detail));
        if let (Mark::Bad | Mark::Skip, Some(fix)) = (c.mark, &c.fix) {
            out.push_str(&format!("    Fix: {fix}\n"));
        }
    }
    if all_essentials_pass(checks) {
        out.push_str("\nAll the essentials work.\n");
    } else {
        out.push_str("\nSomething needs fixing (see the ✗ lines above).\n");
    }
    out
}

// ---- config, token, server ----

fn config_checks(env: &Env) -> Vec<Check> {
    let label = "Login";
    let login_fix =
        "run `ember login --browser` (add `--server URL` if your program has its own server)";
    let path = env.data_dir.join("config.json");
    let Ok(text) = std::fs::read_to_string(&path) else {
        // Tracking works on this computer without signing in, so this isn't a failure.
        return vec![Check::skip(
            label,
            "not signed in (tracking still works on this computer; signing in adds your profile and receipts)",
        )
        .with_fix(login_fix)];
    };
    let cfg: sync::Config = match serde_json::from_str(&text) {
        Ok(c) => c,
        Err(_) => {
            return vec![
                Check::bad(label, format!("{} is damaged", path.display()), login_fix).essential(),
            ]
        }
    };
    if cfg.token.trim().is_empty() || cfg.server.trim().is_empty() {
        return vec![
            Check::bad(label, "the saved login has no token or server", login_fix).essential(),
        ];
    }
    let mut out = vec![Check::ok(label, format!("saved for {}", cfg.server))];
    out.push(match sync::whoami(&cfg, env.net_timeout) {
        Who::User(name) => Check::ok(
            "Server",
            format!("reachable, and your token works (you are {name})"),
        ),
        Who::Rejected => Check::bad(
            "Server",
            "reachable, but it doesn't accept your token",
            "sign in again on the Ember site, then run `ember login`",
        )
        .essential(),
        Who::Failed(why) => Check::bad(
            "Server",
            format!("couldn't reach {} ({why})", cfg.server),
            "check your internet connection and that the server address is right",
        )
        .essential(),
    });
    out
}

// ---- update ----

/// A note when `ember update --check` last found a newer version. It reads the
/// cached answer only (never the network) and ignores it once it's over a day old.
fn update_check(dir: &Path, now: i64, current: &str, network_ran: bool) -> Option<Check> {
    if !network_ran {
        return None;
    }
    let text = std::fs::read_to_string(dir.join("update_check.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    let checked_at = v["checked_at"].as_i64()?;
    let latest = v["latest"].as_str()?;
    if !(0..=86_400).contains(&(now - checked_at)) || !crate::update::is_newer(current, latest) {
        return None;
    }
    Some(
        Check::skip(
            "Update",
            format!("{latest} is available (you have {current})"),
        )
        .with_fix("run `ember update`"),
    )
}

// ---- hooks ----

fn hook_checks(env: &Env) -> Vec<Check> {
    let tools = [
        ("claude-code", "Claude Code"),
        ("cursor", "Cursor"),
        ("copilot", "Copilot"),
        ("gemini", "Gemini CLI"),
        ("opencode", "opencode"),
        ("kilo", "Kilo Code CLI"),
        ("qwen", "Qwen Code"),
        ("amp", "Amp"),
        ("antigravity", "Antigravity"),
        ("droid", "Factory Droid"),
        ("windsurf", "Windsurf"),
        ("junie", "Junie"),
    ];
    let mut out = Vec::new();
    for (tool, name) in tools {
        let path = hook_file(env, tool);
        // The app and the command are separate programs: hooks that run the
        // other one work just as well, but say which, as it may be an old copy
        // that gets no updates.
        let mut other = None;
        let mut check = hook_check(
            name,
            &format!("ember setup {tool} --write"),
            &path,
            |text| match tool {
                "opencode" | "kilo" | "amp" => setup::opencode_state(text, &env.exe),
                _ => {
                    let state = setup::json_hook_state(text, tool, &env.exe);
                    if state == Install::Stale {
                        other = setup::hook_programs(text, tool);
                    }
                    if other.is_some() {
                        Install::Current
                    } else {
                        state
                    }
                }
            },
        );
        if let Some(programs) = other {
            check.detail = format!("installed, runs {}", programs.join(" and "));
        }
        out.push(check);
    }
    out.extend(claude_turn_check(env));
    out.extend(question_checks(env));
    out.push(git_check(env));
    out
}

/// Claude Code was updated since `ember setup` ran, and can now say more.
fn claude_turn_check(env: &Env) -> Option<Check> {
    let text = std::fs::read_to_string(hook_file(env, "claude-code")).ok()?;
    (setup::claude_turn_hooks_missing(&text) && setup::claude_has_turn_hooks(&env.home)).then(
        || {
            Check::skip(
                "Claude Code questions",
                "time spent answering Claude's questions isn't counted yet",
            )
            .with_fix("run `ember setup claude-code --write`")
        },
    )
}

/// `ember setup` ran before Ember listened to when these tools ask you something.
fn question_checks(env: &Env) -> Vec<Check> {
    [
        ("copilot", "Copilot"),
        ("gemini", "Gemini CLI"),
        ("qwen", "Qwen Code"),
    ]
    .into_iter()
    .filter(|(tool, _)| {
        std::fs::read_to_string(hook_file(env, tool))
            .is_ok_and(|text| setup::notification_hook_missing(&text, tool))
    })
    .map(|(tool, name)| {
        Check::skip(
            &format!("{name} questions"),
            format!("time spent answering {name}'s questions isn't counted yet"),
        )
        .with_fix(&format!("run `ember setup {tool} --write`"))
    })
    .collect()
}

/// Same places `ember setup` writes to, but under the given home folder.
fn hook_file(env: &Env, tool: &str) -> PathBuf {
    setup::hook_file_under(&env.home, tool)
}

fn hook_check(
    name: &str,
    fix_cmd: &str,
    path: &Path,
    state: impl FnOnce(&str) -> Install,
) -> Check {
    let label = format!("{name} hook");
    let text = std::fs::read_to_string(path).unwrap_or_default();
    match state(&text) {
        Install::Current => Check::ok(&label, "installed"),
        Install::Stale => Check::bad(
            &label,
            "installed, but out of date or pointing at an old ember location",
            format!("run `{fix_cmd}`"),
        )
        .essential(),
        Install::No => Check::skip(&label, "not installed (fine if you don't use it)")
            .with_fix(&format!("to track it, run `{fix_cmd}`")),
    }
}

fn git_check(env: &Env) -> Check {
    let label = "Git commit hook";
    // Look where git actually runs hooks (core.hooksPath, worktrees,
    // submodules), the same place `ember setup git` writes to.
    let Some(hooks) = setup::git_hooks_dir(&env.cwd) else {
        return Check::skip(label, "you're not inside a git repository");
    };
    let path = hooks.join("post-commit");
    // An older `ember setup git` put its shell line into hooks written in
    // other languages, which breaks them and logs nothing.
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    if !setup::is_shell_hook(&text) && setup::post_commit_state(&text, &env.exe) != Install::No {
        return Check::bad(
            label,
            "Ember's line is in a hook that isn't a shell script, so the hook fails",
            format!("remove the Ember line from {}", path.display()),
        )
        .essential();
    }
    hook_check("Git commit", "ember setup git --write", &path, |text| {
        setup::post_commit_state(text, &env.exe)
    })
}

// ---- codex ----

fn codex_check(env: &Env) -> Check {
    let label = "Codex";
    let Some(dir) = env.codex_dir.as_ref().filter(|d| d.is_dir()) else {
        return Check::skip(
            label,
            "no Codex sessions folder (fine if you don't use Codex)",
        );
    };
    let total = codex::rollout_files(dir).len();
    let read = std::fs::read_to_string(env.data_dir.join("codex.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<codex::Progress>(&t).ok())
        .map(|p| p.files.len())
        .unwrap_or(0);
    if total > 0 && read == 0 {
        return Check::bad(
            label,
            format!("{total} session files found, none read yet"),
            "run `ember import`",
        );
    }
    Check::ok(label, format!("{read} of {total} session files read"))
}

/// At least one way of tracking must be in place, or nothing gets logged.
fn tracking_summary(hooks: &[Check], codex: &Check, in_wsl: bool) -> Check {
    let label = "Tracking";
    let any_hook = hooks.iter().any(|c| c.mark == Mark::Ok);
    let codex_found = codex.mark == Mark::Ok;
    if any_hook || codex_found || in_wsl {
        Check::ok(label, "at least one tool is being tracked")
    } else {
        Check::bad(
            label,
            "no tool is hooked up yet, so nothing is being logged",
            "run `ember setup claude-code --write` (or cursor, copilot, gemini, opencode, kilo, qwen, amp, antigravity, droid, windsurf, junie), \
             or just use Codex",
        )
        .essential()
    }
}

// ---- ledger ----

fn ledger_check(dir: &Path) -> Check {
    let label = "Log";
    let path = dir.join("ledger.jsonl");
    if let Err(e) = std::fs::metadata(&path) {
        if e.kind() == std::io::ErrorKind::NotFound {
            return Check::skip(label, "empty so far (nothing has been logged yet)");
        }
        return Check::bad(
            label,
            format!("can't read it ({e})"),
            "check the folder's permissions",
        )
        .essential();
    }
    // Read as a stream, so a big log doesn't have to fit in memory as text.
    match crate::store::load_path(&path) {
        Ok(entries) => Check::ok(label, format!("{} entries, chain intact", entries.len())),
        Err(e) => Check::bad(
            label,
            format!("the log was changed or damaged ({e})"),
            "run `ember verify` for details; don't edit ledger.jsonl by hand",
        )
        .essential(),
    }
}

/// One line per server read over SSH, from the last time it was read.
fn remote_checks(dir: &Path) -> Vec<Check> {
    crate::remote::health(dir)
        .into_iter()
        .map(|(host, problem)| {
            let label = "Server over SSH";
            match problem {
                None => Check::ok(label, format!("{host} is being read")),
                Some(e) => Check::bad(
                    label,
                    format!("{host}: {e}"),
                    format!("fix that, then run `ember remote pull {host}`"),
                ),
            }
        })
        .collect()
}

/// WSL seen from Windows, and Windows seen from inside a distro.
fn wsl_checks(dir: &Path) -> Vec<Check> {
    let label = "WSL";
    let (linked, unlinked) = crate::wsl::health(dir);
    let mut out: Vec<Check> = linked
        .into_iter()
        .map(|(distro, problem)| match problem {
            None => Check::ok(label, format!("{distro} is being read")),
            Some(e) => Check::bad(
                label,
                format!("{distro}: {e}"),
                format!(
                    "fix that, then run `ember wsl read` (or remove {distro} and add it again)"
                ),
            ),
        })
        .collect();
    if let Some(first) = unlinked.first() {
        let text = format!("AI tools you run in {} aren't counted", unlinked.join(", "));
        out.push(Check::skip(label, text).with_fix(&format!(
            "if you use any there, run `ember wsl add {first}`"
        )));
    }
    for name in crate::wsl::folders_not_read() {
        out.push(Check::skip(
            label,
            format!("{name} is a folder inside WSL. Ember in Windows doesn't look in it, because that would keep WSL awake"),
        ));
    }
    out.extend(
        crate::wsl_link::state(dir).map(|(text, problem)| match problem {
            None => Check::new(Mark::Ok, label, text),
            Some(e) => Check::new(Mark::Bad, label, e),
        }),
    );
    out
}

// ---- sync and locks ----

fn age_text(secs: i64) -> String {
    match secs.max(0) {
        s if s < 90 => "just now".into(),
        s if s < 5_400 => format!("{} minutes ago", s / 60),
        s if s < 172_800 => format!("{} hours ago", s / 3_600),
        s => format!("{} days ago", s / 86_400),
    }
}

fn read_stamp(path: &Path) -> Option<i64> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

fn sync_checks(env: &Env) -> Vec<Check> {
    let dir = &env.data_dir;
    let mut out = Vec::new();
    // Nothing is sent before you sign in, and the Login line already says how.
    if dir.join("config.json").exists() {
        out.push(match read_stamp(&dir.join("last_sync")) {
            Some(t) => Check::ok("Last sync", age_text(env.now - t)),
            None => Check::skip("Last sync", "none yet").with_fix("run `ember sync`"),
        });
        out.push(match read_stamp(&dir.join("last_auto_sync")) {
            Some(t) => Check::ok("Auto-sync", format!("last tried {}", age_text(env.now - t))),
            None => Check::skip(
                "Auto-sync",
                "hasn't run yet; it starts after your next prompt or commit",
            ),
        });
    }
    if dir.join("token_revoked").exists() {
        out.push(
            Check::bad(
                "Token",
                "the server said your token was replaced or revoked",
                "sign in again on the Ember site, then run `ember login`",
            )
            .essential(),
        );
    }
    let stale: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "lock") && store::lock_is_stale(p))
        .map(|p| p.display().to_string())
        .collect();
    out.push(if stale.is_empty() {
        Check::ok("Locks", "none stuck")
    } else {
        Check::bad(
            "Locks",
            format!("left over from a crash: {}", stale.join(", ")),
            "delete that file (Ember also clears it on its own after 30 seconds)",
        )
    });
    out
}

// ---- data folder ----

/// Free space in kilobytes from `df -Pk` output.
fn parse_df_free_kb(output: &str) -> Option<u64> {
    output
        .lines()
        .nth(1)?
        .split_whitespace()
        .nth(3)?
        .parse()
        .ok()
}

fn free_space_kb(dir: &Path) -> Option<u64> {
    if !cfg!(unix) {
        return None;
    }
    let out = std::process::Command::new("df")
        .arg("-Pk")
        .arg(dir)
        .output()
        .ok()?;
    parse_df_free_kb(&String::from_utf8_lossy(&out.stdout))
}

fn folder_checks(dir: &Path) -> Vec<Check> {
    let mut out = Vec::new();
    if !dir.is_dir() {
        return vec![Check::skip(
            "Data folder",
            format!("{} doesn't exist yet", dir.display()),
        )];
    }
    // Windows has no `df`; a line that only says so is noise.
    out.extend(free_space_kb(dir).map(|kb| {
        if kb < 50 * 1024 {
            Check::bad(
                "Disk space",
                format!("only {} MB free", kb / 1024),
                "free up some space so Ember can keep logging",
            )
            .essential()
        } else {
            Check::ok("Disk space", format!("{} MB free", kb / 1024))
        }
    }));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(dir) {
            let mode = meta.permissions().mode() & 0o777;
            out.push(if mode == 0o700 {
                Check::ok("Folder privacy", "only you can open it")
            } else {
                Check::bad(
                    "Folder privacy",
                    format!("others may be able to open it (mode {mode:o})"),
                    format!("run `chmod 700 {}`", dir.display()),
                )
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ember-doctor-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A one-shot fake server that answers every request with `status` and `body`.
    fn fake_server(status: &'static str, body: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { break };
                let mut buf = [0u8; 2048];
                let _ = s.read(&mut buf);
                let reply = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(reply.as_bytes());
            }
        });
        format!("http://{addr}")
    }

    fn env_in(root: &Path) -> Env {
        let data = root.join("data");
        std::fs::create_dir_all(&data).unwrap();
        Env {
            data_dir: data,
            home: root.join("home"),
            cwd: root.join("nowhere"),
            exe: "/usr/local/bin/ember".into(),
            codex_dir: None,
            now: 10_000,
            net_timeout: Duration::from_secs(2),
        }
    }

    fn find<'a>(checks: &'a [Check], label: &str) -> &'a Check {
        checks
            .iter()
            .find(|c| c.label == label)
            .unwrap_or_else(|| panic!("no check named {label}"))
    }

    fn save_login(env: &Env, server: &str) {
        let cfg = format!(r#"{{"server":"{server}","token":"tok"}}"#);
        std::fs::write(env.data_dir.join("config.json"), cfg).unwrap();
    }

    #[test]
    fn not_signed_in_is_a_note_not_a_failure() {
        let root = temp("nologin");
        let env = env_in(&root);
        // A tool is hooked up, so local tracking works.
        let claude = hook_file(&env, "claude-code");
        std::fs::create_dir_all(claude.parent().unwrap()).unwrap();
        std::fs::write(
            &claude,
            setup::merge_claude_settings(None, &env.exe, false).unwrap(),
        )
        .unwrap();
        let checks = run(&env);
        let c = find(&checks, "Login");
        assert_eq!(c.mark, Mark::Skip);
        assert!(!c.essential);
        assert!(c.fix.as_ref().unwrap().contains("ember login"));
        assert!(all_essentials_pass(&checks), "local tracking is enough");
        // Unused tools share one line.
        let others = find(&checks, "Other tools");
        assert!(others.detail.contains("Cursor") && others.detail.contains("Gemini CLI"));
        assert!(others
            .fix
            .as_ref()
            .unwrap()
            .contains("ember setup all --write"));
        assert!(!checks.iter().any(|c| c.label == "Cursor hook"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn nothing_to_track_still_fails() {
        let root = temp("nothing");
        let env = env_in(&root);
        assert!(!all_essentials_pass(&run(&env)));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn empty_token_is_caught() {
        let root = temp("notoken");
        let env = env_in(&root);
        std::fs::write(
            env.data_dir.join("config.json"),
            r#"{"server":"http://x","token":" "}"#,
        )
        .unwrap();
        assert_eq!(find(&run(&env), "Login").mark, Mark::Bad);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn working_token_passes() {
        let root = temp("works");
        let env = env_in(&root);
        save_login(&env, &fake_server("200 OK", r#"{"username":"luke"}"#));
        let checks = run(&env);
        assert_eq!(find(&checks, "Login").mark, Mark::Ok);
        let server = find(&checks, "Server");
        assert_eq!(server.mark, Mark::Ok);
        assert!(server.detail.contains("luke"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn rejected_token_is_essential() {
        let root = temp("rejected");
        let env = env_in(&root);
        save_login(
            &env,
            &fake_server("401 Unauthorized", r#"{"error":"unknown token"}"#),
        );
        let checks = run(&env);
        let server = find(&checks, "Server");
        assert_eq!(server.mark, Mark::Bad);
        assert!(server.essential);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn unreachable_server_is_reported_quickly() {
        let root = temp("down");
        let env = env_in(&root);
        // Nothing listens on this port once the listener is dropped.
        let addr = {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap()
        };
        save_login(&env, &format!("http://{addr}"));
        let started = std::time::Instant::now();
        let checks = run(&env);
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(find(&checks, "Server").mark, Mark::Bad);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn hooks_installed_stale_and_missing() {
        let root = temp("hooks");
        let env = env_in(&root);
        let claude = hook_file(&env, "claude-code");
        std::fs::create_dir_all(claude.parent().unwrap()).unwrap();
        std::fs::write(
            &claude,
            setup::merge_claude_settings(None, &env.exe, false).unwrap(),
        )
        .unwrap();
        let cursor = hook_file(&env, "cursor");
        std::fs::create_dir_all(cursor.parent().unwrap()).unwrap();
        std::fs::write(
            &cursor,
            setup::merge_cursor_hooks(None, "/old/ember").unwrap(),
        )
        .unwrap();

        let checks = hook_checks(&env);
        assert_eq!(find(&checks, "Claude Code hook").mark, Mark::Ok);
        let stale = find(&checks, "Cursor hook");
        assert_eq!(stale.mark, Mark::Bad);
        assert!(stale.essential);
        assert!(stale
            .fix
            .as_ref()
            .unwrap()
            .contains("ember setup cursor --write"));
        let missing = find(&checks, "Gemini CLI hook");
        assert_eq!(missing.mark, Mark::Skip);
        assert!(!missing.essential);
        assert_eq!(find(&checks, "Git commit hook").mark, Mark::Skip);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn git_hook_in_a_repo() {
        let root = temp("githook");
        let mut env = env_in(&root);
        git_repo(&root.join("repo"));
        let hooks = root.join("repo").join(".git").join("hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        env.cwd = root.join("repo");
        assert_eq!(find(&hook_checks(&env), "Git commit hook").mark, Mark::Skip);
        std::fs::write(
            hooks.join("post-commit"),
            setup::merge_post_commit(None, &env.exe),
        )
        .unwrap();
        assert_eq!(find(&hook_checks(&env), "Git commit hook").mark, Mark::Ok);
        std::fs::remove_dir_all(&root).unwrap();
    }

    fn git(dir: &Path, args: &[&str]) {
        let ok = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=T", "-c", "user.email=t@example.com"])
            .args(["-c", "protocol.file.allow=always"])
            .args(args)
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?} failed");
    }

    fn git_repo(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        git(dir, &["init", "-q"]);
        git(dir, &["commit", "-q", "--allow-empty", "-m", "first"]);
    }

    fn git_mark(env: &Env) -> Mark {
        find(&hook_checks(env), "Git commit hook").mark
    }

    #[test]
    fn git_hook_follows_core_hooks_path() {
        // Husky and similar tools point core.hooksPath somewhere else; git
        // never runs .git/hooks then, so a hook there doesn't count.
        let root = temp("githookspath");
        let mut env = env_in(&root);
        let repo = root.join("repo");
        git_repo(&repo);
        git(&repo, &["config", "core.hooksPath", ".husky/_"]);
        env.cwd = repo.clone();
        let unused = repo.join(".git").join("hooks").join("post-commit");
        std::fs::write(&unused, setup::merge_post_commit(None, &env.exe)).unwrap();
        assert_eq!(git_mark(&env), Mark::Skip, "git never runs .git/hooks here");
        let used = repo.join(".husky").join("_");
        std::fs::create_dir_all(&used).unwrap();
        std::fs::write(
            used.join("post-commit"),
            setup::merge_post_commit(None, &env.exe),
        )
        .unwrap();
        assert_eq!(git_mark(&env), Mark::Ok);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn git_hook_in_a_worktree_and_a_submodule() {
        let root = temp("githookwt");
        let mut env = env_in(&root);
        let main = root.join("main");
        git_repo(&main);
        let hook = setup::merge_post_commit(None, &env.exe);
        std::fs::write(main.join(".git").join("hooks").join("post-commit"), &hook).unwrap();

        // A linked worktree runs the main repository's hooks.
        git(&main, &["worktree", "add", "-q", "../wt"]);
        env.cwd = root.join("wt");
        assert_eq!(git_mark(&env), Mark::Ok);

        // A submodule runs its own hooks, not the outer repository's.
        let outer = root.join("outer");
        git_repo(&outer);
        std::fs::write(outer.join(".git").join("hooks").join("post-commit"), &hook).unwrap();
        git(&outer, &["submodule", "add", "-q", "../main", "sub"]);
        env.cwd = outer.join("sub");
        assert_eq!(
            git_mark(&env),
            Mark::Skip,
            "the outer repo's hook doesn't run here"
        );
        let own = outer.join(".git").join("modules").join("sub").join("hooks");
        std::fs::write(own.join("post-commit"), &hook).unwrap();
        assert_eq!(git_mark(&env), Mark::Ok);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn nothing_hooked_up_is_essential() {
        let root = temp("nohooks");
        let env = env_in(&root);
        let checks = run(&env);
        let t = find(&checks, "Tracking");
        assert_eq!(t.mark, Mark::Bad);
        assert!(t.essential);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn codex_counts_files_read() {
        let root = temp("codex");
        let mut env = env_in(&root);
        assert_eq!(codex_check(&env).mark, Mark::Skip);
        let sessions = root.join("sessions").join("2026").join("12");
        std::fs::create_dir_all(&sessions).unwrap();
        env.codex_dir = Some(root.join("sessions"));
        std::fs::write(sessions.join("rollout-a.jsonl"), "").unwrap();
        std::fs::write(sessions.join("rollout-b.jsonl"), "").unwrap();
        assert_eq!(codex_check(&env).mark, Mark::Bad, "found but never read");
        let mut progress = codex::Progress::default();
        progress
            .files
            .insert("a".into(), codex::FileProgress::default());
        std::fs::write(
            env.data_dir.join("codex.json"),
            serde_json::to_string(&progress).unwrap(),
        )
        .unwrap();
        let c = codex_check(&env);
        assert_eq!(c.mark, Mark::Ok);
        assert!(c.detail.contains("1 of 2"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn ledger_verifies_or_complains() {
        let root = temp("ledger");
        assert_eq!(ledger_check(&root).mark, Mark::Skip);
        let e1 = ember_core::Entry::next(
            None,
            ember_core::Event {
                ts: 1,
                project: "p".into(),
                tool: "t".into(),
                kind: ember_core::EventKind::HumanEdit,
                diff: None,
                session: None,
            },
        );
        let line = serde_json::to_string(&e1).unwrap();
        std::fs::write(root.join("ledger.jsonl"), format!("{line}\n")).unwrap();
        let c = ledger_check(&root);
        assert_eq!(c.mark, Mark::Ok);
        assert!(c.detail.starts_with("1 entries"));
        std::fs::write(
            root.join("ledger.jsonl"),
            format!("{}\n", line.replace("\"p\"", "\"q\"")),
        )
        .unwrap();
        let c = ledger_check(&root);
        assert_eq!(c.mark, Mark::Bad);
        assert!(c.essential);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn hooks_that_run_another_copy_of_ember_are_fine() {
        let root = temp("two-copies");
        let env = env_in(&root);
        let app = root.join("ember-app");
        std::fs::write(&app, "").unwrap();
        let path = hook_file(&env, "claude-code");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let exe = app.to_string_lossy();
        std::fs::write(
            &path,
            setup::merge_claude_settings(None, &exe, false).unwrap(),
        )
        .unwrap();
        let checks = hook_checks(&env);
        let check = find(&checks, "Claude Code hook");
        assert_eq!(check.mark, Mark::Ok);
        let program = exe.replace('\\', "/");
        assert_eq!(check.detail, format!("installed, runs {program}"));
        // Once that copy is gone, the hook runs nothing.
        std::fs::remove_file(&app).unwrap();
        assert_eq!(find(&hook_checks(&env), "Claude Code hook").mark, Mark::Bad);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn sync_stamps_marker_and_locks() {
        let root = temp("sync");
        let env = env_in(&root);
        let checks = sync_checks(&env);
        // Before signing in there is nothing to sync, so it isn't suggested.
        assert!(!render(&checks).contains("sync"));
        assert_eq!(find(&checks, "Locks").mark, Mark::Ok);
        std::fs::write(env.data_dir.join("config.json"), "{}").unwrap();
        assert_eq!(find(&sync_checks(&env), "Last sync").mark, Mark::Skip);

        std::fs::write(env.data_dir.join("last_sync"), "9000").unwrap();
        std::fs::write(env.data_dir.join("last_auto_sync"), "9940").unwrap();
        std::fs::write(env.data_dir.join("token_revoked"), "1").unwrap();
        // A lock from a process that doesn't exist, older than 30 seconds.
        let lock = env.data_dir.join("ledger.lock");
        std::fs::write(&lock, u32::MAX.to_string()).unwrap();
        let old = std::time::SystemTime::now() - Duration::from_secs(120);
        std::fs::File::options()
            .write(true)
            .open(&lock)
            .unwrap()
            .set_modified(old)
            .unwrap();

        let checks = sync_checks(&env);
        assert!(find(&checks, "Last sync").detail.contains("minutes ago"));
        assert!(find(&checks, "Auto-sync").detail.contains("just now"));
        assert!(find(&checks, "Token").essential);
        // Only Linux can tell the owner is gone; elsewhere age alone decides, which also says stale.
        assert_eq!(find(&checks, "Locks").mark, Mark::Bad);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn update_note_uses_a_fresh_cache_and_the_network_check() {
        let root = temp("update");
        let cache = |at: i64, latest: &str| {
            std::fs::write(
                root.join("update_check.json"),
                format!(r#"{{"checked_at":{at},"latest":"{latest}"}}"#),
            )
            .unwrap();
        };
        assert!(update_check(&root, 1_000, "0.1.0", true).is_none());
        cache(900, "v0.2.0");
        let c = update_check(&root, 1_000, "0.1.0", true).unwrap();
        assert_eq!(c.mark, Mark::Skip);
        assert!(c.detail.contains("v0.2.0"));
        assert!(!c.essential);
        assert!(update_check(&root, 1_000, "0.1.0", false).is_none());
        assert!(update_check(&root, 900 + 86_401, "0.1.0", true).is_none());
        assert!(update_check(&root, 1_000, "0.2.0", true).is_none());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn df_output_parses() {
        let out = "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/x 1000 400 600 40% /\n";
        assert_eq!(parse_df_free_kb(out), Some(600));
        assert_eq!(parse_df_free_kb("nonsense"), None);
    }

    #[test]
    #[cfg(unix)]
    fn folder_privacy_is_checked() {
        use std::os::unix::fs::PermissionsExt;
        let root = temp("perms");
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
        let checks = folder_checks(&root);
        let c = find(&checks, "Folder privacy");
        assert_eq!(c.mark, Mark::Bad);
        assert!(!c.essential);
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(find(&folder_checks(&root), "Folder privacy").mark, Mark::Ok);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn rendering_and_exit_logic() {
        let checks = vec![
            Check::ok("A", "fine"),
            Check::bad("B", "broken", "do this"),
            Check::skip("C", "n/a"),
        ];
        let text = render(&checks);
        assert!(text.contains("✓ A: fine"));
        assert!(text.contains("✗ B: broken\n    Fix: do this"));
        assert!(text.contains("– C: n/a"));
        assert!(all_essentials_pass(&checks), "B isn't essential");
        let checks = vec![Check::bad("B", "broken", "x").essential()];
        assert!(!all_essentials_pass(&checks));
    }
}
