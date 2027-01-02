// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Whether a prompt that a hook reports looks like one a person sent to an AI
//! tool. Two things are looked at, and a prompt that fails either is marked like one
//! from a non-interactive run ([`crate::headless`]):
//!
//! - **The tool.** An AI tool runs its hooks itself, and writes down the session as
//!   it goes. The names of the programs above this one say whether a tool did, and
//!   when its session file was last written says whether it is in use.
//! - **The keyboard and mouse.** Somebody has to touch one to send a prompt. A few
//!   prompts in a row with nothing touched in between had nobody there.
//!
//! When something can't be seen, nothing is marked. Nothing seen here is kept but
//! the yes or no on the prompt, and a mark alone holds nothing: that takes ten
//! prompts and more marked than not (`headless_hold` in ember-core).

use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use ember_core::{Event, EventKind};
use serde_json::Value;

use crate::{activity, control, desk, headless, session_notes, store, turns};

/// AI tools with hooks. Compared with the start of each part of a program's path.
const TOOLS: &[&str] = &[
    "claude",
    "codex",
    "gemini",
    "qwen",
    "opencode",
    "kilo",
    "cursor",
    "copilot",
    "github-copilot",
    "github copilot",
    "freebuff",
    "windsurf",
    "junie",
    "antigravity",
    "kiro",
    "vscod",
    "jetbrains",
    "zed-industries",
];

/// The same for names that are also ordinary words, and the editors and apps such
/// tools run in: only the program itself, not a folder it is in.
const APPS: &[&str] = &[
    "amp",
    "droid",
    "factory",
    "devin",
    "agy",
    "language_server",
    "code",
    "visual studio code",
    "codium",
    "positron",
    "trae",
    "void",
    "zed",
    "warp",
    "conductor",
    "idea",
    "intellij",
    "pycharm",
    "webstorm",
    "phpstorm",
    "goland",
    "clion",
    "rider",
    "rubymine",
    "rustrover",
    "datagrip",
    "dataspell",
    "android",
    "studio",
    "fleet",
    "java",
    "nvim",
    "vim",
    "emacs",
    "sublime",
    "xcode",
];

/// What runs a hook's command line.
const SHELLS: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "dash",
    "fish",
    "ksh",
    "ash",
    "busybox",
    "cmd",
    "powershell",
    "pwsh",
];

/// What runs the tools that are written in JavaScript.
const RUNTIMES: &[&str] = &["node", "bun", "deno"];

/// Where whoever types may be at another keyboard than this computer's.
const ELSEWHERE: &[&str] = &[
    "tmux",
    "screen",
    "zellij",
    "sshd",
    "sshd-session",
    "mosh-server",
    "ttyd",
    "code-tunnel",
    "code-server",
    "servers",
    "vscode-server",
    "cursor-server",
    "windsurf-server",
    "remote-dev-server",
    "happy",
    "happy-coder",
];

/// What the first program started by the system is called. A program whose parent
/// ended hangs under it, so it says nothing about who started what.
const SYSTEM: &[&str] = &["init", "systemd", "launchd", "tini", "docker-init"];

/// What a program is, as far as its command line says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Program {
    Tool,
    /// A shell that runs one command, as tools start hooks.
    Shell,
    System,
    /// Anything else, a script run by a shell included.
    Other,
}

/// The parts of a program's path, in lower case: `/opt/Cursor/cursor --x` is `opt`,
/// `cursor`, `cursor`. For Node and the like, those of the script it runs. Without your
/// own name, which can be one of a tool's.
fn path_parts(args: &str) -> Vec<String> {
    let args = args.to_lowercase();
    let mut from = args.as_str();
    if RUNTIMES.contains(&name(from).as_str()) {
        // Its own options come before the script.
        from = from.split_once(' ').map_or("", |(_, rest)| rest.trim());
        while from.starts_with('-') {
            from = from.split_once(' ').map_or("", |(_, rest)| rest.trim());
        }
    }
    // A path can have spaces in it (`Visual Studio Code.app`), so up to the first option.
    let program = from.split(" -").next().unwrap_or_default();
    let mut parts: Vec<&str> = program.split(['/', '\\']).map(str::trim).collect();
    if let Some(at) = parts.iter().position(|p| ["home", "users"].contains(p)) {
        if at + 2 < parts.len() {
            parts.remove(at + 1);
        }
    }
    parts
        .into_iter()
        .map(|p| p.trim_start_matches(['@', '.']).to_string())
        .filter(|p| !p.is_empty())
        .collect()
}

/// A program's own name, without its folder, `.exe` or a login shell's `-`.
fn name(args: &str) -> String {
    let args = args.to_lowercase();
    let first = args.split_whitespace().next().unwrap_or_default();
    let name = first.rsplit(['/', '\\']).next().unwrap_or_default();
    let name = name.strip_suffix(".exe").unwrap_or(name);
    name.trim_start_matches('-').to_string()
}

fn what_is(args: &str) -> Program {
    let own = name(args);
    if SYSTEM.contains(&own.as_str()) {
        return Program::System;
    }
    if SHELLS.contains(&own.as_str()) {
        return match runs_one_command(args) {
            true => Program::Shell,
            false => Program::Other,
        };
    }
    if ["python", "perl", "ruby", "osascript", "expect", "php"]
        .iter()
        .any(|p| own.starts_with(p))
    {
        return Program::Other;
    }
    // Node on Windows may be any tool: which script it runs isn't known there. An app
    // built on Electron names its parts with `--type=`.
    let unknown = cfg!(windows) && RUNTIMES.contains(&own.as_str());
    if unknown || args.contains(" --type=") || is_known(args) {
        return Program::Tool;
    }
    Program::Other
}

/// `sh -c '...'` and `cmd /c ...`, but not `sh script.sh` or a shell you type in.
fn runs_one_command(args: &str) -> bool {
    // Windows gives no more than the name.
    if cfg!(windows) {
        return true;
    }
    let mut words = args.split_whitespace().skip(1);
    while let Some(w) = words.next() {
        match w {
            "-o" | "+o" | "-O" | "+O" => _ = words.next(),
            _ if w.starts_with("--") => {}
            _ if w.starts_with('-') && w.contains('c') => return true,
            _ if w.starts_with('-') => {}
            _ => return false,
        }
    }
    false
}

fn is_known(args: &str) -> bool {
    let parts = path_parts(args);
    let starts = |part: &String, names: &[&str]| names.iter().any(|n| part.starts_with(n));
    parts.iter().any(|p| starts(p, TOOLS)) || parts.last().is_some_and(|p| starts(p, APPS))
}

/// What the programs above this one say about a hook.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunBy {
    /// An AI tool, or there is no telling.
    Tool,
    /// Something else. Whether an AI tool is further up, as when a script is run in
    /// an editor's terminal or from a command the tool was set to run.
    Other { tool_above: bool },
}

fn run_by(above: impl Iterator<Item = Option<String>>) -> RunBy {
    let mut other = false;
    for args in above {
        // Not readable, so it may be anything.
        let Some(args) = args.filter(|a| !a.trim().is_empty()) else {
            return match other {
                true => RunBy::Other { tool_above: true },
                false => RunBy::Tool,
            };
        };
        match (what_is(&args), other) {
            (Program::Shell, _) => {}
            (Program::Tool | Program::System, false) => return RunBy::Tool,
            (Program::Tool, true) => return RunBy::Other { tool_above: true },
            (Program::System, true) => break,
            (Program::Other, _) => other = true,
        }
    }
    match other {
        true => RunBy::Other { tool_above: false },
        false => RunBy::Tool,
    }
}

/// The file the tool writes the session to, if its hooks say.
fn session_file(tool: &str, input: &str) -> Option<PathBuf> {
    let v = crate::logread::parse_json(input).ok()?;
    let named = v.get("transcript_path").and_then(Value::as_str);
    if let Some(path) = named.filter(|p| !p.is_empty()) {
        return Some(path.into());
    }
    (tool == "copilot")
        .then(|| turns::copilot_log(&session_notes::id_in(input)?))
        .flatten()
}

fn written(file: &Path) -> Option<i64> {
    let at = std::fs::metadata(file).ok()?.modified().ok()?;
    Some(at.duration_since(UNIX_EPOCH).ok()?.as_secs() as i64)
}

/// Tools whose hooks always name the session's file.
const NAMES_ITS_FILE: &[&str] = &["claude-code", "copilot", "gemini", "qwen"];

/// Where the session file that wasn't there yet at a session's first prompt is noted.
const EXPECTED: &str = "expected_session.json";

/// Whether an AI tool is behind the prompt. `file` is its session file, if it named
/// one, and `before` the session's last prompt. `dir` is Ember's folder.
fn has_tool(by: RunBy, tool: &str, file: Option<&Path>, before: Option<i64>, dir: &Path) -> bool {
    let RunBy::Other { tool_above } = by else {
        return true;
    };
    let Some(file) = file else {
        return tool_above && !NAMES_ITS_FILE.contains(&tool);
    };
    match (written(file), before) {
        // It wrote down your last prompt.
        (Some(written), Some(before)) => written >= before,
        (Some(_), None) => true,
        (None, Some(_)) => false,
        // Claude Code makes the file only after the first prompt's hook. So whether
        // it came is seen at the first prompt of the session after.
        (None, None) => {
            let note = dir.join(EXPECTED);
            let last: Option<PathBuf> = session_notes::load(&note);
            session_notes::save(&note, &Some(file));
            tool_above && last.is_none_or(|last| last.exists())
        }
    }
}

/// How many prompts somebody may have sent just before they were last at the keyboard:
/// most tools run the hook of a prompt that waits in line only when its turn comes.
const WAITING: usize = 3;
/// What was typed can reach the hook a moment later.
const SLACK: i64 = 10;
/// Shorter than this is never looked into.
const LEAST: i64 = 60;

/// Whether this prompt of `tool` at `now` came with nobody there, when the keyboard
/// and mouse were last used `idle` seconds ago.
fn nobody_there(log: &[Event], tool: &str, now: i64, idle: i64) -> bool {
    let since = now.saturating_sub(idle).saturating_add(SLACK);
    log.iter()
        .filter(|e| e.tool == tool && (since + 1..=now).contains(&e.ts))
        .filter(|e| matches!(e.kind, EventKind::Prompt(_)))
        .count()
        >= WAITING
}

/// How long ago this computer's keyboard or mouse was last used. `None` when it can't
/// say, you turned that off, or you may be typing somewhere else.
fn idle(dir: &Path) -> Option<i64> {
    let on = control::load(dir).is_ok_and(|c| activity::is_on(&c));
    let set = |name| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    // The last one is Claude Code's, for prompts sent from a phone or the web.
    if !on
        || ["TMUX", "STY", "ZELLIJ", "CLAUDE_CODE_BRIDGE_SESSION_ID"]
            .iter()
            .any(|n| set(*n))
    {
        return None;
    }
    let idle = desk::untouched_secs().filter(|idle| *idle >= LEAST)?;
    (!typed_elsewhere(headless::programs_above())).then_some(idle)
}

fn typed_elsewhere(mut above: impl Iterator<Item = Option<String>>) -> bool {
    above.any(|args| {
        let Some(args) = args else {
            // On Windows, a program that has ended.
            return cfg!(unix);
        };
        let parts = path_parts(&args);
        let own = name(&args);
        ELSEWHERE.contains(&own.as_str()) || parts.iter().any(|p| ELSEWHERE.contains(&p.as_str()))
    })
}

/// Mark the prompt among `events`, what one hook gave, if no AI tool sent it or
/// nobody was there. `input` is what the hook was told.
pub(crate) fn mark(events: &mut [Event], input: &str, dir: &Path) {
    let Some(event) = events.last_mut() else {
        return;
    };
    let EventKind::Prompt(p) = &event.kind else {
        return;
    };
    if p.headless {
        return;
    }
    let by = run_by(headless::programs_above());
    let idle = idle(dir);
    if by == RunBy::Tool && idle.is_none() {
        return;
    }
    let log = store::recent(LOG_TAIL_BYTES).unwrap_or_default();
    let file = session_file(&event.tool, input);
    let before = log
        .iter()
        .rev()
        .find(|e| {
            event.session.is_some()
                && e.session == event.session
                && e.tool == event.tool
                && matches!(e.kind, EventKind::Prompt(_))
        })
        .map(|e| e.ts);
    let marked = !has_tool(by, &event.tool, file.as_deref(), before, dir)
        || idle.is_some_and(|idle| nobody_there(&log, &event.tool, event.ts, idle));
    if let EventKind::Prompt(p) = &mut event.kind {
        p.headless = marked;
    }
}

/// Enough of the log to see the last hours.
const LOG_TAIL_BYTES: u64 = 512 * 1024;

#[cfg(test)]
mod tests {
    use super::*;
    use ember_core::PromptStats;

    fn above(lines: &[&str]) -> impl Iterator<Item = Option<String>> {
        let lines: Vec<_> = lines
            .iter()
            .map(|l| (*l != "?").then(|| l.to_string()))
            .collect();
        lines.into_iter()
    }

    #[cfg(unix)]
    #[test]
    fn hooks_that_an_ai_tool_runs() {
        for lines in [
            &["/bin/sh -c ember hook claude-code", "claude --resume", "-zsh"][..],
            // The shell makes way for the hook.
            &["/home/u/.local/share/claude/versions/2.1.358"],
            &["node /usr/lib/node_modules/@google/gemini-cli/dist/index.js --model x"],
            &["node /usr/local/bin/qwen", "-bash"],
            &["node --no-warnings /home/u/.npm/bin/amp"],
            &["bash -o pipefail -c x", "/usr/share/code/code --type=utility"],
            &["/Applications/Cursor.app/Contents/Frameworks/Cursor Helper (Plugin).app/Contents/MacOS/Cursor Helper (Plugin) --type=utility"],
            &["/Applications/Visual Studio Code.app/Contents/MacOS/Code Helper"],
            &["/opt/someeditor/someeditor --type=utility"],
            &["/opt/idea/jbr/bin/java -cp x"],
            // Whoever started it has ended, or can't be read.
            &["/sbin/init"],
            &["/usr/lib/systemd/systemd --user", "/sbin/init"],
            &["?"],
            &["sh -c x", "?"],
            &[],
        ] {
            assert_eq!(run_by(above(lines)), RunBy::Tool, "{lines:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn hooks_that_something_else_runs() {
        let other = |tool_above| RunBy::Other { tool_above };
        for (lines, tool_above) in [
            (
                &[
                    "python3 work.py",
                    "-bash",
                    "gnome-terminal-server",
                    "/sbin/init",
                ][..],
                false,
            ),
            (&["sh -c x", "python3 claude.py", "/sbin/init"], false),
            (&["bash work.sh claude", "/sbin/init"], false),
            (&["-bash", "/sbin/init"], false),
            (&["node /home/u/code/work.js", "/sbin/init"], false),
            (&["/home/u/studio/work", "/sbin/init"], false),
            (&["/home/claude/work", "/sbin/init"], false),
            // In an editor's terminal, or from a tool's own command.
            (
                &[
                    "python3 work.py",
                    "/usr/bin/zsh -i",
                    "/usr/share/code/code --type=utility",
                ],
                true,
            ),
            (&["python3 work.py", "bash -c x", "claude"], true),
            (&["python3 work.py", "?"], true),
        ] {
            assert_eq!(run_by(above(lines)), other(tool_above), "{lines:?}");
        }
    }

    #[test]
    fn a_session_file_in_use_speaks_for_a_program_ember_does_not_know() {
        let dir = std::env::temp_dir().join(format!("ember-unattended-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (file, none) = (dir.join("a.jsonl"), dir.join("b.jsonl"));
        std::fs::write(&file, "{}").unwrap();
        let now = written(&file).unwrap();
        let (below, alone) = (
            RunBy::Other { tool_above: true },
            RunBy::Other { tool_above: false },
        );
        let has = |by, file, before| has_tool(by, "claude-code", file, before, &dir);

        // A tool is never asked for its file.
        assert!(has(RunBy::Tool, Some(&*none), Some(now)));
        assert!(has(RunBy::Tool, None, None));
        // Something between the tool and Ember, with a session that goes on.
        assert!(has(alone, Some(&*file), Some(now - 60)));
        assert!(has(below, Some(&*file), None));
        // No session that goes on.
        assert!(!has(below, Some(&*none), Some(now)));
        assert!(!has(below, Some(&*file), Some(now + 60)));
        assert!(!has(below, None, None));
        assert!(!has(alone, None, None));
        // Other tools don't name a file, so what is above has to do.
        assert!(has_tool(below, "opencode", None, Some(now), &dir));
        assert!(!has_tool(alone, "opencode", None, Some(now), &dir));

        // The first prompt of a session comes before its file, which then comes.
        let (first, second) = (dir.join("1.jsonl"), dir.join("2.jsonl"));
        assert!(has(below, Some(&*first), None));
        std::fs::write(&first, "{}").unwrap();
        assert!(has(below, Some(&*second), None));
        // Or doesn't.
        assert!(!has(below, Some(&*none), None));
        assert!(!has(alone, Some(&*none), None));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn prompts(tool: &str, times: &[i64]) -> Vec<Event> {
        times
            .iter()
            .map(|ts| Event {
                ts: *ts,
                project: "p".into(),
                tool: tool.into(),
                kind: EventKind::Prompt(PromptStats::from_text("make the crab walk")),
                diff: None,
                session: None,
            })
            .collect()
    }

    #[test]
    fn prompts_while_nothing_is_touched() {
        let log = prompts("claude-code", &[1_000, 1_300, 1_600, 1_900]);
        let there = |now, idle| !nobody_there(&log, "claude-code", now, idle);
        // Something was touched for the last of them.
        assert!(there(2_200, 290));
        // One or two that waited in line when you left.
        assert!(there(1_500, 620));
        assert!(!there(2_200, 1_250));
        assert!(!there(2_200, 9_000));
        // Another tool's are judged apart, and so are those read from elsewhere.
        assert!(!nobody_there(&log, "gemini", 2_200, 9_000));
        let server = prompts("claude-code@ssh", &[1_000, 1_300, 1_600, 1_900]);
        assert!(!nobody_there(&server, "claude-code", 2_200, 9_000));
    }

    #[cfg(unix)]
    #[test]
    fn typing_on_another_keyboard() {
        for lines in [
            &["claude", "-bash", "tmux new -s x", "/sbin/init"][..],
            &["claude", "-zsh", "SCREEN -S x"],
            &[
                "claude",
                "node /home/u/.vscode/cli/servers/Stable-1/server/out/server-main.js",
            ],
            &["claude", "?"],
        ] {
            assert!(typed_elsewhere(above(lines)), "{lines:?}");
        }
        assert!(!typed_elsewhere(above(&[
            "sh -c x",
            "claude",
            "-bash",
            "/usr/libexec/gnome-terminal-server",
            "/usr/lib/systemd/systemd --user",
            "/sbin/init",
        ])));
    }

    /// The test was started by something.
    #[cfg(any(unix, windows))]
    #[test]
    fn the_programs_above_can_be_read() {
        let first = headless::programs_above().next();
        assert!(first.flatten().is_some_and(|args| !args.is_empty()));
        assert!(headless::programs_above().count() >= 2);
    }
}
