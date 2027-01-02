// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Checking a command line before anything runs: unknown flags and stray
//! arguments are an error (exit 2) instead of being silently ignored, so a
//! typo like `--projct` can't quietly do the wrong thing.
//!
//! Each command lists what it accepts below. The commands still read their
//! own values; this only decides whether the line is allowed.

struct Command {
    name: &'static str,
    /// Names of the positional arguments, in order (optional ones included).
    positional: &'static [&'static str],
    /// Flags that take a value: (flag, what the value is).
    valued: &'static [(&'static str, &'static str)],
    /// Flags without a value.
    switches: &'static [&'static str],
}

const COMMANDS: &[Command] = &[
    Command {
        name: "apps",
        positional: &["[add|remove]", "[APP]"],
        valued: &[("--project", "NAME")],
        switches: &[],
    },
    Command {
        name: "hook",
        positional: &["<tool>"],
        valued: &[],
        switches: &[],
    },
    Command {
        name: "event",
        positional: &["<kind>"],
        valued: &[("--project", "NAME"), ("--tool", "NAME"), ("--secs", "N")],
        switches: &[],
    },
    Command {
        name: "report",
        positional: &[],
        valued: &[("--days", "N")],
        switches: &[],
    },
    Command {
        name: "explain",
        positional: &[],
        valued: &[
            ("--date", "YYYY-MM-DD"),
            ("--project", "NAME"),
            ("--days", "N"),
            ("--out", "FILE"),
        ],
        switches: &["--all", "--web"],
    },
    Command {
        name: "map",
        positional: &["[FILE]"],
        valued: &[("--project", "NAME"), ("--out", "FILE")],
        switches: &["--web"],
    },
    Command {
        name: "missing",
        positional: &[],
        valued: &[
            ("--date", "YYYY-MM-DD"),
            ("--start", "HH:MM"),
            ("--end", "HH:MM"),
            ("--kind", "missing|too_much|project|other"),
            ("--note", "TEXT"),
        ],
        switches: &["--send", "--yes"],
    },
    Command {
        name: "recap",
        positional: &[],
        valued: &[("--date", "YYYY-MM-DD")],
        switches: &[],
    },
    Command {
        name: "verify",
        positional: &[],
        valued: &[],
        switches: &[],
    },
    Command {
        name: "journal",
        positional: &[],
        valued: &[("--project", "NAME"), ("--hours", "N")],
        switches: &["--print"],
    },
    Command {
        name: "export",
        positional: &[],
        valued: &[("--days", "N")],
        switches: &[],
    },
    Command {
        name: "login",
        positional: &[],
        valued: &[("--server", "URL"), ("--token", "TOKEN")],
        switches: &["--browser"],
    },
    Command {
        name: "sync",
        positional: &[],
        valued: &[("--days", "N")],
        switches: &["--quiet"],
    },
    Command {
        name: "devices",
        positional: &["[remove]", "[ID_PREFIX]"],
        valued: &[],
        switches: &[],
    },
    Command {
        name: "remote",
        positional: &["[list|add|skip|remove|pull|watch|release]", "[HOST]"],
        valued: &[("--reader", "ID"), ("--after", "N")],
        switches: &["--setup", "--install", "--uninstall", "--claim"],
    },
    Command {
        name: "wsl",
        positional: &["[list|add|remove|read]", "[DISTRO]"],
        valued: &[
            ("--user", "NAME"),
            ("--to", "FOLDER"),
            ("--home", "FOLDER"),
            ("--id", "ID"),
        ],
        switches: &["--setup"],
    },
    Command {
        name: "link",
        positional: &["[GITHUB_URL]"],
        valued: &[("--project", "NAME")],
        switches: &[],
    },
    Command {
        name: "setup",
        positional: &["[tool|all]"],
        valued: &[],
        switches: &["--write", "--remove", "--this-copy", "--yes", "--check"],
    },
    Command {
        name: "help",
        positional: &[],
        valued: &[],
        switches: &["--all"],
    },
    Command {
        name: "import",
        positional: &[],
        valued: &[],
        switches: &[],
    },
    Command {
        name: "goal",
        positional: &["[set|clear]", "[HOURS]"],
        valued: &[("--project", "NAME")],
        switches: &["--daily", "--weekly"],
    },
    Command {
        name: "private",
        positional: &["<on|off>"],
        valued: &[("--project", "NAME")],
        switches: &[],
    },
    Command {
        name: "move",
        positional: &["[list|undo]", "[NUMBER]"],
        valued: &[
            ("--from", "OLD"),
            ("--to", "NEW"),
            ("--date", "YYYY-MM-DD"),
            ("--start", "HH:MM"),
            ("--end", "HH:MM"),
        ],
        switches: &[],
    },
    Command {
        name: "receipt",
        positional: &[],
        valued: &[
            ("--project", "NAME"),
            ("--hours", "N"),
            ("--out", "FILE"),
            ("--kindle", "NAME"),
        ],
        switches: &["--submit", "--yes", "--read-check", "--tries"],
    },
    // `--check`, `--lines` and `--seen` are for the editor extension.
    Command {
        name: "read-check",
        positional: &[],
        valued: &[("--days", "N"), ("--lines", "N"), ("--seen", "N")],
        switches: &["--check"],
    },
    Command {
        name: "token",
        positional: &["<rotate>"],
        valued: &[],
        switches: &[],
    },
    Command {
        name: "logout",
        positional: &[],
        valued: &[],
        switches: &["--revoke", "--yes"],
    },
    Command {
        name: "doctor",
        positional: &[],
        valued: &[],
        switches: &[],
    },
    Command {
        name: "kindle",
        positional: &[
            "<record|pause|resume|verify|receipt|review|stitch|share|links|unshare|auto>",
            "[on|off]",
        ],
        valued: &[
            ("--name", "NAME"),
            ("--every", "SECS"),
            ("--count", "N"),
            ("--fps", "N"),
            ("--out", "FILE"),
            ("--camera", "DEVICE"),
            ("--app", "NAMES"),
            ("--days", "N"),
            ("--link", "ID"),
        ],
        switches: &["--low-cpu", "--all"],
    },
    Command {
        name: "pause",
        positional: &[],
        valued: &[("--for", "TIME")],
        switches: &[],
    },
    Command {
        name: "tokens",
        positional: &["[on|off]"],
        valued: &[("--days", "N")],
        switches: &[],
    },
    Command {
        name: "lookback",
        positional: &[],
        valued: &[],
        switches: &[],
    },
    Command {
        name: "leaderboard",
        positional: &["[join|leave|status]", "[PROGRAM]"],
        valued: &[],
        switches: &[],
    },
    Command {
        name: "auto",
        positional: &["[on|off]", "[NAME]"],
        valued: &[("--project", "NAME")],
        switches: &["--yes"],
    },
    Command {
        name: "wakatime",
        positional: &["[on|off|status]"],
        valued: &[],
        switches: &["--yes"],
    },
    Command {
        name: "resume",
        positional: &[],
        valued: &[],
        switches: &[],
    },
    Command {
        name: "exclude",
        positional: &["[FOLDER]"],
        valued: &[],
        switches: &["--list"],
    },
    Command {
        name: "include",
        positional: &["[FOLDER]"],
        valued: &[],
        switches: &[],
    },
    Command {
        name: "status",
        positional: &[],
        valued: &[],
        switches: &[],
    },
    Command {
        name: "live",
        positional: &[],
        valued: &[],
        switches: &[],
    },
    Command {
        name: "hand-watch",
        positional: &[],
        valued: &[],
        switches: &[],
    },
    Command {
        name: "activity-watch",
        positional: &[],
        valued: &[],
        switches: &[],
    },
    Command {
        name: "wakatime-relay",
        positional: &[],
        valued: &[],
        switches: &[],
    },
    // Run by the shell hook that `ember setup terminal` puts in.
    Command {
        name: "tries-note",
        positional: &["<test|run|build|flash>"],
        valued: &[("--secs", "N"), ("--code", "N")],
        switches: &[],
    },
    Command {
        name: "tries",
        positional: &[],
        valued: &[("--days", "N")],
        switches: &[],
    },
    Command {
        name: "native-host",
        positional: &["[ORIGIN]", "[EXTENSION]"],
        valued: &[],
        switches: &[],
    },
    Command {
        name: "update",
        positional: &[],
        valued: &[("--notices", "on|off"), ("--auto", "on|off")],
        switches: &["--check"],
    },
];

impl Command {
    fn usage(&self) -> String {
        let mut parts = vec![format!("ember {}", self.name)];
        parts.extend(self.positional.iter().map(|p| p.to_string()));
        parts.extend(self.valued.iter().map(|(f, v)| format!("[{f} {v}]")));
        parts.extend(self.switches.iter().map(|s| format!("[{s}]")));
        parts.join(" ")
    }

    fn valid_flags(&self) -> String {
        let mut flags: Vec<String> = self.valued.iter().map(|(f, _)| f.to_string()).collect();
        flags.extend(self.switches.iter().map(|s| s.to_string()));
        if flags.is_empty() {
            "none".into()
        } else {
            flags.join(", ")
        }
    }
}

/// Whether `name` is a command Ember has (`account` takes its own flags, so it
/// is not in the table above).
pub fn is_command(name: &str) -> bool {
    name == "account" || COMMANDS.iter().any(|c| c.name == name)
}

/// One line saying how to use a command, for when its arguments don't fit.
pub fn usage_for(name: &str) -> Option<String> {
    COMMANDS.iter().find(|c| c.name == name).map(Command::usage)
}

/// Check `args` (the command word first, then everything after it). Unknown
/// commands pass: the caller prints the general usage for those.
pub fn check(args: &[&str]) -> Result<(), String> {
    let Some((name, rest)) = args.split_first() else {
        return Ok(());
    };
    let Some(cmd) = COMMANDS.iter().find(|c| c.name == *name) else {
        return Ok(());
    };
    let mut positional = 0;
    let mut i = 0;
    while i < rest.len() {
        let arg = rest[i];
        i += 1;
        if arg.len() > 1 && arg.starts_with('-') {
            if cmd.valued.iter().any(|(f, _)| *f == arg) {
                if i >= rest.len() {
                    return Err(format!("{arg} needs a value\nusage: {}", cmd.usage()));
                }
                i += 1; // the value, whatever it looks like
            } else if !cmd.switches.contains(&arg) {
                return Err(format!(
                    "unknown flag `{arg}` for `ember {}`\nvalid flags: {}\nusage: {}",
                    cmd.name,
                    cmd.valid_flags(),
                    cmd.usage()
                ));
            }
        } else {
            positional += 1;
            if positional > cmd.positional.len() {
                return Err(format!(
                    "unexpected argument `{arg}` for `ember {}`\nusage: {}",
                    cmd.name,
                    cmd.usage()
                ));
            }
        }
    }
    Ok(())
}

/// The same line with its flags moved behind its arguments, which is how the
/// commands read them: `setup --write cursor` means `setup cursor --write`.
/// For a line [`check`] accepted.
pub fn flags_last<'a>(args: &[&'a str]) -> Vec<&'a str> {
    let Some(cmd) = args
        .first()
        .and_then(|name| COMMANDS.iter().find(|c| c.name == *name))
    else {
        return args.to_vec();
    };
    let mut line = vec![args[0]];
    let mut flags = Vec::new();
    let mut rest = args[1..].iter();
    while let Some(arg) = rest.next() {
        if arg.len() > 1 && arg.starts_with('-') {
            flags.push(*arg);
            if cmd.valued.iter().any(|(f, _)| f == arg) {
                flags.extend(rest.next());
            }
        } else {
            line.push(arg);
        }
    }
    line.extend(flags);
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_may_come_before_the_arguments() {
        let same: &[(&[&str], &[&str])] = &[
            (
                &["setup", "--write", "cursor"],
                &["setup", "cursor", "--write"],
            ),
            (
                &["goal", "--project", "set", "set", "--weekly", "5"],
                &["goal", "set", "5", "--project", "set", "--weekly"],
            ),
            (&["report", "--days", "-1"], &["report", "--days", "-1"]),
            (&["frob", "--a", "b"], &["frob", "--a", "b"]),
        ];
        for (typed, read) in same {
            assert_eq!(flags_last(typed), *read);
        }
    }

    #[test]
    fn every_command_rejects_an_unknown_flag() {
        for cmd in COMMANDS {
            // Fill the required positionals so only the flag is wrong.
            let mut args = vec![cmd.name];
            args.extend(cmd.positional.iter().map(|_| "x"));
            args.push("--definitely-not-a-flag");
            let err = check(&args).unwrap_err();
            assert!(
                err.contains("unknown flag `--definitely-not-a-flag`"),
                "{}: {err}",
                cmd.name
            );
            assert!(err.contains("valid flags:"), "{}: {err}", cmd.name);
            assert!(err.contains(&format!("usage: ember {}", cmd.name)));
        }
    }

    #[test]
    fn every_command_rejects_a_stray_argument() {
        for cmd in COMMANDS {
            let mut args = vec![cmd.name];
            args.extend(cmd.positional.iter().map(|_| "x"));
            args.push("stray");
            let err = check(&args).unwrap_err();
            assert!(
                err.contains("unexpected argument `stray`"),
                "{}: {err}",
                cmd.name
            );
        }
    }

    #[test]
    fn typos_and_missing_values_are_caught() {
        let err = check(&["receipt", "--projct", "game"]).unwrap_err();
        assert!(
            err.contains("--projct") && err.contains("--project"),
            "{err}"
        );
        let err = check(&["receipt", "--project"]).unwrap_err();
        assert!(err.contains("needs a value"), "{err}");
        assert!(
            check(&["receipt", "-p", "game"]).is_err(),
            "short flags aren't accepted"
        );
    }

    #[test]
    fn every_documented_command_line_is_accepted() {
        let ok: &[&[&str]] = &[
            // README, docs, installers and the hooks Ember writes.
            &["setup", "claude-code", "--write"],
            &["setup", "cursor"],
            &["setup", "all", "--write"],
            &["leaderboard", "join"],
            &["leaderboard", "join", "afterglow"],
            &["devices"],
            &["devices", "remove", "abcd1234"],
            &["remote"],
            &["remote", "add", "me@devbox", "--setup"],
            &["remote", "add", "me@devbox", "--install"],
            &["remote", "skip", "me@devbox"],
            &["remote", "remove", "me@devbox", "--uninstall"],
            &["remote", "pull"],
            &["remote", "send", "--reader", "ab", "--after", "3"],
            &["wsl"],
            &["wsl", "add", "Ubuntu-24.04", "--user", "me", "--setup"],
            &[
                "wsl",
                "join",
                "--to",
                "/mnt/c/a b",
                "--home",
                "/mnt/c",
                "--id",
                "ab",
            ],
            &["setup", "git", "--write"],
            &["report", "--days", "7"],
            &["report"],
            &["explain"],
            &["explain", "--web", "--days", "3", "--out", "why.html"],
            &[
                "explain",
                "--date",
                "2026-12-09",
                "--project",
                "ember",
                "--all",
            ],
            &["hook", "claude-code"],
            &["event", "commit", "--tool", "git"],
            &[
                "event",
                "human_edit",
                "--project",
                "my-game",
                "--tool",
                "vscode",
            ],
            &[
                "event",
                "test_run",
                "--project",
                "my-game",
                "--tool",
                "vscode",
            ],
            &["event", "test_run", "--tool", "vscode", "--secs", "42"],
            &["login", "--server", "https://x", "--token", "t"],
            &["login", "--server", "https://x"],
            &["sync", "--days", "2", "--quiet"],
            &["sync"],
            &["export", "--days", "1"],
            &["verify"],
            &["update", "--check"],
            &["tries", "--days", "30"],
            &["tries-note", "test", "--secs", "4", "--code", "1"],
            &["receipt", "--tries"],
            &["setup", "terminal", "--write"],
            &["update", "--notices", "off"],
            &["read-check"],
            &["read-check", "--days", "30"],
            &["read-check", "--check"],
            &["read-check", "--lines", "40", "--seen", "12"],
            &["receipt", "--read-check", "--submit"],
            &["kindle", "record", "--every", "5", "--count", "3"],
            &["kindle", "stitch", "--fps", "12", "--out", "t.mp4"],
            &["kindle", "record", "--low-cpu"],
            &["kindle", "pause", "--name", "t"],
            &["kindle", "resume"],
            &["kindle", "review", "--name", "t"],
            &["kindle", "record", "--camera", "default", "--low-cpu"],
            &["kindle", "record", "--app", "blender,kicad"],
            &["kindle", "share", "--name", "t", "--days", "7"],
            &["kindle", "links"],
            &["kindle", "unshare", "--link", "0a1b2c3d"],
            &["kindle", "unshare", "--all"],
            &["kindle", "auto"],
            &["kindle", "auto", "off"],
            &["import"],
            &["wakatime", "on"],
            &["wakatime", "on", "--yes"],
            &["auto"],
            &["auto", "on", "hackatime"],
            &["auto", "on", "hackatime", "--yes"],
            &["auto", "off", "hackatime"],
            &["auto", "on", "hackatime-send", "--project", "p", "--yes"],
            &["auto", "off", "hackatime-send"],
            &["auto", "on", "hand-edits"],
            &["auto", "off", "hand-edits"],
            &["auto", "on", "hand-coding"],
            &["auto", "off", "hand-coding"],
            &["auto", "on", "activity"],
            &["auto", "off", "activity"],
            &["auto", "off", "servers"],
            &["hand-watch"],
            &["activity-watch"],
            &["wakatime-relay"],
            &["login", "--server", "https://x", "--browser"],
            &["wakatime"],
            &["journal", "--project", "p", "--hours", "3", "--print"],
            &["link", "https://github.com/a/b", "--project", "p"],
            &["link"],
            &["private", "on", "--project", "p"],
            &["goal"],
            &["goal", "set", "2", "--daily"],
            &["goal", "set", "10", "--weekly", "--project", "p"],
            &["goal", "clear", "--weekly", "--project", "p"],
            &["receipt"],
            &["receipt", "--out", "r.json"],
            &[
                "receipt",
                "--project",
                "p",
                "--hours",
                "8",
                "--submit",
                "--yes",
            ],
            // A value may look like a flag.
            &["event", "commit", "--project", "--weird-name"],
            // Not ours to judge here.
            &["frobnicate", "--x"],
        ];
        for line in ok {
            assert_eq!(check(line), Ok(()), "{line:?}");
        }
    }
}
