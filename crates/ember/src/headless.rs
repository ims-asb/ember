// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Whether a prompt came from a non-interactive run: `claude -p`,
//! `codex exec` and the like, where no person is typing. Only a yes or no is
//! recorded. The hook process looks at the command lines of the processes
//! above it (never their input or output) for a headless flag, and at the
//! `CI` environment variable. Hooks run without a terminal of their own, so
//! the terminal itself can't be asked.

/// Tools whose command lines are looked at, by program name.
const TOOLS: &[&str] = &[
    "claude",
    "codex",
    "gemini",
    "qwen",
    "opencode",
    "amp",
    "cursor-agent",
    "copilot",
    "freebuff",
];

/// Flags that make these tools run one prompt and exit.
const HEADLESS_FLAGS: &[&str] = &[
    "-p",
    "--print",
    "--prompt",
    "-x",
    "--execute",
    "--headless",
    "--non-interactive",
    "--yolo-exec",
];

fn base(token: &str) -> &str {
    token.rsplit('/').next().unwrap_or(token)
}

/// Which tool a program path is: its file name, or (for a script run by
/// node) the package folder it lives in.
fn tool_of(token: &str) -> Option<&'static str> {
    if token.contains("/claude-code/") {
        return Some("claude");
    }
    TOOLS.iter().copied().find(|t| *t == base(token))
}

/// Whether one process's command line is a headless run of an AI tool.
/// An IDE extension that drives the tool over `--input-format stream-json`
/// has a person at the other end, so it isn't headless.
pub fn is_headless_command(args: &str) -> bool {
    let tokens: Vec<&str> = args.split_whitespace().collect();
    // The tool is the program, or the script a runtime like node runs.
    let Some(at) = tokens.iter().take(3).position(|t| tool_of(t).is_some()) else {
        return false;
    };
    let rest = &tokens[at + 1..];
    if rest.contains(&"--input-format=stream-json")
        || (rest.contains(&"stream-json") && rest.contains(&"--input-format"))
    {
        return false;
    }
    let tool = tool_of(tokens[at]).unwrap_or_default();
    let subcommand = rest.iter().find(|t| !t.starts_with('-')).copied();
    let exec = match tool {
        "codex" => matches!(subcommand, Some("exec" | "e")),
        "opencode" => subcommand == Some("run"),
        _ => false,
    };
    exec || rest
        .iter()
        .any(|t| HEADLESS_FLAGS.contains(t) || t.starts_with("--print="))
}

/// Whether the environment says this is automation.
fn ci_env(value: Option<&str>) -> bool {
    matches!(value, Some(v) if !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("false"))
}

/// One line of `ps -o ppid= -o args= -p PID`: the parent's pid and the command.
fn parse_ps(line: &str) -> Option<(u32, &str)> {
    let line = line.trim_start();
    let (pid, args) = line.split_once(char::is_whitespace)?;
    Some((pid.parse().ok()?, args.trim()))
}

/// The first of the processes above this one, up to six, whose command line
/// `wanted` accepts.
#[cfg(unix)]
fn above(wanted: impl Fn(&str) -> bool) -> Option<u32> {
    let mut pid = std::os::unix::process::parent_id();
    for _ in 0..6 {
        if pid <= 1 {
            return None;
        }
        let Ok(out) = std::process::Command::new("ps")
            .args(["-o", "ppid=", "-o", "args=", "-p", &pid.to_string()])
            .output()
        else {
            return None;
        };
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let (parent, args) = parse_ps(&text)?;
        if wanted(args) {
            return Some(pid);
        }
        pid = parent;
    }
    None
}

/// Whether this hook was started by a headless run.
#[cfg(unix)]
pub fn detect() -> bool {
    ci_env(std::env::var("CI").ok().as_deref()) || above(is_headless_command).is_some()
}

/// The process of the AI tool that runs this hook.
#[cfg(unix)]
pub fn agent_pid() -> Option<u32> {
    above(|args| {
        let mut program = args.split_whitespace().take(3);
        program.any(|t| tool_of(t).is_some())
    })
}

#[cfg(not(unix))]
pub fn agent_pid() -> Option<u32> {
    None
}

#[cfg(not(unix))]
pub fn detect() -> bool {
    ci_env(std::env::var("CI").ok().as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn print_and_exec_runs_are_headless() {
        assert!(is_headless_command("claude -p fix the tests"));
        assert!(is_headless_command("claude --print --model opus"));
        assert!(is_headless_command(
            "node /usr/lib/node_modules/@anthropic-ai/claude-code/cli.js -p x"
        ));
        assert!(is_headless_command("/usr/bin/codex exec do the thing"));
        assert!(is_headless_command("opencode run build it"));
        assert!(is_headless_command("gemini --prompt hi"));
    }

    #[test]
    fn interactive_runs_and_other_programs_are_not() {
        assert!(!is_headless_command("claude"));
        assert!(!is_headless_command("claude --model opus --resume"));
        assert!(!is_headless_command("codex"));
        assert!(!is_headless_command("codex resume"));
        assert!(!is_headless_command("opencode"));
        assert!(!is_headless_command("grep -p claude"));
        assert!(!is_headless_command("bash -c ember hook claude-code"));
        // An IDE extension with a person behind it.
        assert!(!is_headless_command(
            "claude -p --input-format stream-json --output-format stream-json"
        ));
        assert!(!is_headless_command(
            "claude --print --input-format=stream-json --output-format=stream-json"
        ));
    }

    #[test]
    fn ci_is_automation() {
        assert!(ci_env(Some("true")));
        assert!(ci_env(Some("1")));
        assert!(!ci_env(Some("")));
        assert!(!ci_env(Some("false")));
        assert!(!ci_env(Some("0")));
        assert!(!ci_env(None));
    }

    #[test]
    fn ps_lines_parse() {
        assert_eq!(parse_ps("  412 claude -p hi"), Some((412, "claude -p hi")));
        assert_eq!(parse_ps(""), None);
    }
}
