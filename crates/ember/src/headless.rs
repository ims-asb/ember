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
    if rest.contains(&"stream-json") && rest.contains(&"--input-format") {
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
#[cfg(unix)]
fn parse_ps(line: &str) -> Option<(u32, String)> {
    let line = line.trim_start();
    let (pid, args) = line.split_once(char::is_whitespace)?;
    Some((pid.parse().ok()?, args.trim().to_string()))
}

/// The parent's pid and the command line of the process `pid`.
#[cfg(unix)]
fn ask_ps(pid: u32) -> Option<(u32, String)> {
    let out = std::process::Command::new("ps")
        .args(["-o", "ppid=", "-o", "args=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    parse_ps(&String::from_utf8_lossy(&out.stdout))
}

/// The same from `/proc`, without starting a program for each answer.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn read_proc(pid: u32) -> Option<(u32, String)> {
    let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    // `PID (NAME) STATE PPID ...`, and the name can hold brackets and spaces.
    let stat = String::from_utf8_lossy(&stat);
    let parent = stat.rsplit_once(')')?.1.split_whitespace().nth(1)?;
    let args = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let args = String::from_utf8_lossy(&args).replace('\0', " ");
    Some((parent.parse().ok()?, args.trim().to_string()))
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn look_up(pid: u32) -> Option<(u32, String)> {
    read_proc(pid).or_else(|| ask_ps(pid))
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
fn look_up(pid: u32) -> Option<(u32, String)> {
    ask_ps(pid)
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
        let (parent, args) = look_up(pid)?;
        if wanted(&args) {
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

    #[cfg(target_os = "linux")]
    #[test]
    fn proc_says_what_ps_says() {
        // An odd argument, and a name with a bracket and a space in it.
        let dir = std::env::temp_dir().join(format!("ember-proc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let program = dir.join("a) b");
        // A link, because a fresh copy is "text file busy" when another test starts
        // a program while the copy is written.
        std::os::unix::fs::symlink("/bin/sh", &program).unwrap();
        let mut child = std::process::Command::new(&program)
            .args(["-c", "read line", "x  y"])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        // For a moment after the start, /proc still shows no arguments.
        for _ in 0..200 {
            if read_proc(child.id()).is_some_and(|(_, args)| !args.is_empty()) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let (proc, ps) = (read_proc(child.id()), ask_ps(child.id()));
        child.kill().unwrap();
        child.wait().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        let (parent, args) = proc.clone().unwrap();
        assert_eq!(parent, std::process::id());
        assert!(args.ends_with("a) b -c read line x  y"), "{args}");
        assert_eq!(proc, ps);
    }

    #[cfg(unix)]
    #[test]
    fn ps_lines_parse() {
        assert_eq!(
            parse_ps("  412 claude -p hi"),
            Some((412, "claude -p hi".into()))
        );
        assert_eq!(parse_ps(""), None);
    }
}
