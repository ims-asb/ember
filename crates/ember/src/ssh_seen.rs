// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Noticing that you use a server over SSH, so Ember can offer to count the AI
//! tools there. `server_setup` does what you say yes to.
//!
//! How it notices: it looks for a running program called `ssh` that is yours
//! and reads the arguments it was started with. That is all. It can't see what
//! you type in the session, it reads no shell history, and it never connects
//! anywhere: until you say yes, the server hears nothing from Ember.
//!
//! It looks at moments when Ember runs anyway (a report, a sync, the app, the
//! activity watcher), so there is no extra background process.
//!
//! What gets an offer is a session a person sits in:
//! - it has a terminal, and runs a shell or was given one with `-t`. That leaves
//!   out git, scp, sftp, rsync, tunnels, jump hosts and Ember's own reads;
//! - it has been open for [`OPEN_FOR`], which a name with a typo rarely is. One left
//!   at a password prompt that long can be offered too: only a yes connects;
//! - it isn't a git host, this computer, a server you added or one you said no to;
//! - Ember can reach the same place by name alone. A session that needed `-i` or
//!   `-J` is only listed in `ember remote`, with how to fix that.
//!
//! The arguments are never passed to a shell, and a name with any character
//! outside [`safe_host`] and [`safe_user`] is not offered at all.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{control, remote, store};

const FILE: &str = "ssh_hosts.json";
/// Longer than `ssh` keeps trying to reach a server that doesn't answer (about two
/// minutes).
const OPEN_FOR: i64 = 3 * 60;
/// Servers not used for this long are forgotten.
const FORGET_AFTER: i64 = 30 * 86_400;
const MAX_SEEN: usize = 20;
/// At a terminal, offer one server a day, and each this many times.
const SAY_EVERY: i64 = 86_400;
const SAY_TIMES: u32 = 3;

/// Sites you use over SSH that have no shell to run an AI tool in. A name
/// under one of these counts too (`ssh.github.com`).
const GIT_HOSTS: &[&str] = &[
    "github.com",
    "gitlab.com",
    "bitbucket.org",
    "codeberg.org",
    "gitea.com",
    "sr.ht",
    "gitee.com",
    "dev.azure.com",
    "visualstudio.com",
    "source.developers.google.com",
    "huggingface.co",
    "hf.co",
    "heroku.com",
    "launchpad.net",
    "notabug.org",
    "savannah.gnu.org",
    "aur.archlinux.org",
    "salsa.debian.org",
];
/// The same for a company's own: `git.example.com`.
const GIT_NAMES: &[&str] = &["git", "github", "gitlab", "gitea", "forgejo", "gerrit"];
/// Accounts that only take git (or another version control system).
const GIT_USERS: &[&str] = &["git", "gitea", "gitlab", "forgejo", "aur", "hg", "svn"];

// ---------------------------------------------------------------- a target

/// Where an `ssh` command goes, as its arguments say it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    user: Option<String>,
    host: String,
    port: Option<u16>,
}

fn safe_user(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && !s.starts_with('-')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-+".contains(&b))
}

/// A name, an alias from your ssh config, or an IP address. Nothing a shell, a
/// terminal or ssh's own `%` codes would treat as special.
fn safe_host(s: &str) -> bool {
    let name = s
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
    !s.is_empty()
        && s.len() <= 180
        && !s.starts_with(['-', '.'])
        && (name || s.parse::<std::net::Ipv6Addr>().is_ok())
}

impl Target {
    /// What is typed after `ssh`: `devbox`, `me@devbox` or `ssh://me@devbox:2222`.
    fn parse(typed: &str) -> Option<Target> {
        let uri = typed.strip_prefix("ssh://");
        let rest = uri.map_or(typed, |r| r.strip_suffix('/').unwrap_or(r));
        let (user, host) = match rest.rsplit_once('@') {
            Some((u, h)) => (Some(u.to_string()), h),
            None => (None, rest),
        };
        let (host, port) = match (uri, host.strip_prefix('[').and_then(|h| h.split_once(']'))) {
            (Some(_), Some((v6, ""))) => (v6, None),
            (Some(_), Some((v6, port))) => (v6, Some(port.strip_prefix(':')?)),
            (Some(_), None) => match host.split_once(':') {
                Some((h, p)) => (h, Some(p)),
                None => (host, None),
            },
            (None, _) => (host, None),
        };
        let port = match port {
            Some(p) => Some(p.parse().ok().filter(|p| *p > 0)?),
            None => None,
        };
        let t = Target {
            user,
            host: host.to_string(),
            port,
        };
        t.is_safe().then_some(t)
    }

    fn is_safe(&self) -> bool {
        safe_host(&self.host) && self.user.as_deref().is_none_or(safe_user)
    }

    /// The one argument that takes `ssh` to the same place.
    fn typed(&self) -> String {
        let user = self
            .user
            .as_ref()
            .map(|u| format!("{u}@"))
            .unwrap_or_default();
        match self.port {
            None => format!("{user}{}", self.host),
            Some(p) if self.host.contains(':') => format!("ssh://{user}[{}]:{p}", self.host),
            Some(p) => format!("ssh://{user}{}:{p}", self.host),
        }
    }
}

/// Whether Ember may set up `typed` (what comes after `ssh`) for you. Stricter
/// than what `ember remote add` takes, because this may have come from another
/// program's arguments.
pub fn check(typed: &str) -> Result<(), String> {
    Target::parse(typed).map(|_| ()).ok_or(
        "that isn't a server name Ember can set up. Use a name from your ~/.ssh/config, or something like `me@example.com`.".into(),
    )
}

// ---------------------------------------------------------- an ssh command

/// A session you have open.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Session {
    target: Target,
    /// Options Ember would need too and can't repeat, such as `-i`.
    needs: Vec<String>,
}

/// `-o` settings that don't change where a session goes or how it logs in.
const HARMLESS: &[&str] = &[
    "addkeystoagent",
    "compression",
    "connecttimeout",
    "connectionattempts",
    "escapechar",
    "exitonforwardfailure",
    "forwardagent",
    "forwardx11",
    "forwardx11trusted",
    "ipqos",
    "loglevel",
    "sendenv",
    "serveralivecountmax",
    "serveraliveinterval",
    "setenv",
    "tcpkeepalive",
    "visualhostkey",
];

/// Read the arguments of an `ssh` command the way ssh does. `None` if it isn't
/// a session a person sits in, or its target has odd characters.
fn session(argv: &[String]) -> Option<Session> {
    // As in ssh, the first user and port given win.
    let (mut user, mut port, mut host) = (None, None, None);
    let place = |typed: &str, user: &mut Option<String>, port: &mut Option<u16>| {
        let t = Target::parse(typed)?;
        *user = user.take().or(t.user);
        *port = port.or(t.port);
        Some(t.host)
    };
    let (mut tty, mut needs) = (false, Vec::new());
    let mut command: &[String] = &[];
    let mut i = 1;
    while i < argv.len() {
        let arg = argv[i].as_str();
        i += 1;
        let Some(flags) = arg.strip_prefix('-').filter(|f| !f.is_empty()) else {
            if host.is_none() {
                host = Some(place(arg, &mut user, &mut port)?);
                continue; // Options may follow the host.
            }
            command = &argv[i - 1..];
            break;
        };
        if flags == "-" {
            if host.is_none() {
                host = Some(place(argv.get(i)?, &mut user, &mut port)?);
                i += 1;
            }
            command = argv.get(i..).unwrap_or_default();
            break;
        }
        for (at, flag) in flags.char_indices() {
            match flag {
                't' => tty = true,
                // No terminal, no shell, something else's connection, or a question.
                'T' | 'N' | 'W' | 's' | 'f' | 'n' | 'G' | 'V' | 'Q' | 'O' => return None,
                'B' | 'b' | 'c' | 'D' | 'E' | 'e' | 'F' | 'I' | 'i' | 'J' | 'L' | 'l' | 'm'
                | 'o' | 'P' | 'p' | 'R' | 'S' | 'w' => {
                    // The value is the rest of this argument, or the next one.
                    let rest = &flags[at + 1..];
                    let value = if rest.is_empty() {
                        i += 1;
                        argv.get(i - 1)?.as_str()
                    } else {
                        rest
                    };
                    match flag {
                        'l' if user.is_none() => user = Some(value.to_string()),
                        'p' if port.is_none() => port = Some(value.parse::<u16>().ok()?),
                        'o' => {
                            let name = value.trim_start().split(['=', ' ', '\t']).next()?;
                            let name = name.to_ascii_lowercase();
                            if !HARMLESS.contains(&name.as_str()) {
                                needs.push("-o".to_string());
                            }
                        }
                        'F' | 'I' | 'i' | 'J' | 'P' | 'S' => needs.push(format!("-{flag}")),
                        _ => {}
                    }
                    break;
                }
                _ => {}
            }
        }
    }
    let target = Target {
        user,
        host: host?,
        port,
    };
    match command.first().map(String::as_str) {
        None => {}
        // On to another server: the tools are there, not here.
        Some(c) if !tty || c == "ssh" || c.starts_with("ssh ") => return None,
        Some(_) => {}
    }
    needs.sort();
    needs.dedup();
    target.is_safe().then_some(Session { target, needs })
}

// ---------------------------------------------------------- your ssh config

/// Where a name leads, to tell whether two names are one server.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Place {
    host: String,
    port: u16,
    user: Option<String>,
}

/// `*` and `?` as in ssh's `Host` lines.
fn matches(pattern: &[u8], name: &[u8]) -> bool {
    match pattern.split_first() {
        None => name.is_empty(),
        Some((b'*', rest)) => (0..=name.len()).any(|i| matches(rest, &name[i..])),
        Some((c, rest)) => name
            .split_first()
            .is_some_and(|(n, more)| (*c == b'?' || c == n) && matches(rest, more)),
    }
}

/// Look a target up in the text of `~/.ssh/config`. Only `Host` blocks with
/// `HostName`, `Port` and `User` are read. `ssh -G` would know more, but it runs
/// the commands in `Match exec` lines, and that is too much for just looking.
fn place(config: &str, t: &Target) -> Place {
    let (mut host, mut port, mut user) = (None, None, None);
    let mut here = true;
    for line in config.lines() {
        let line = line.trim();
        let Some((key, value)) = line.split_once(|c: char| c.is_whitespace() || c == '=') else {
            continue;
        };
        let value = value.trim_start_matches(|c: char| c.is_whitespace() || c == '=');
        let word = || value.split_whitespace().next().map(|w| w.trim_matches('"'));
        match key.to_ascii_lowercase().as_str() {
            "host" => {
                let (mut yes, mut no) = (false, false);
                for p in value.split_whitespace().map(|p| p.trim_matches('"')) {
                    let (not, p) = p.strip_prefix('!').map_or((false, p), |p| (true, p));
                    if p.len() <= 255 && matches(p.as_bytes(), t.host.as_bytes()) {
                        *(if not { &mut no } else { &mut yes }) = true;
                    }
                }
                here = yes && !no;
            }
            "match" => here = value.trim().eq_ignore_ascii_case("all"),
            "hostname" if here && host.is_none() => {
                host = word().map(|w| w.replace("%h", &t.host));
            }
            "port" if here && port.is_none() => port = word().and_then(|w| w.parse().ok()),
            "user" if here && user.is_none() => user = word().map(str::to_string),
            _ => {}
        }
    }
    Place {
        host: host.unwrap_or_else(|| t.host.clone()).to_ascii_lowercase(),
        port: t.port.or(port).unwrap_or(22),
        user: t.user.clone().or(user),
    }
}

impl Place {
    /// One account on one server. Without a user name on both sides we can't
    /// tell, and asking about a server you already answered for is worse than
    /// missing one.
    fn same(&self, other: &Place) -> bool {
        self.host == other.host
            && self.port == other.port
            && (self.user.is_none() || other.user.is_none() || self.user == other.user)
    }

    fn is_git(&self) -> bool {
        let first = self.host.split('.').next().unwrap_or_default();
        self.user.as_deref().is_some_and(|u| GIT_USERS.contains(&u))
            || GIT_NAMES.contains(&first)
            || GIT_HOSTS.iter().any(|g| {
                self.host
                    .strip_suffix(g)
                    .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
            })
    }
}

fn is_this_computer(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback() || ip.is_unspecified())
}

fn ssh_config() -> String {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .and_then(|h| std::fs::read(PathBuf::from(h).join(".ssh").join("config")).ok())
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default()
}

// ---------------------------------------------------------- what is kept

/// A server you were seen using.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seen {
    /// What to type after `ssh`. Stays on this computer.
    pub host: String,
    pub last: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<String>,
    #[serde(default)]
    said: u32,
    #[serde(default)]
    said_at: i64,
}

/// A server Ember itself put a program on (`server_setup`), to undo it later.
/// Written before anything is sent, so a crash can't lose it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Put {
    pub host: String,
    pub version: String,
    pub at: i64,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hosts {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub seen: Vec<Seen>,
    /// Servers you said no to. They are never offered again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub no: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub put: Vec<Put>,
}

pub fn load(dir: &Path) -> Result<Hosts, String> {
    remote::read_json(&dir.join(FILE))
}

/// Change the file, one program at a time. Nothing is written if nothing changed.
pub fn change<T>(f: impl FnOnce(&mut Hosts) -> T) -> Result<T, String> {
    store::locked("ssh_hosts", || {
        let dir = store::ensure_dir()?;
        let old = load(&dir)?;
        let mut new = old.clone();
        let out = f(&mut new);
        if new != old {
            remote::write_json(&dir.join(FILE), &new)?;
        }
        Ok(out)
    })
}

/// Take in the sessions open now. `done` are the servers already added.
fn note(hosts: &mut Hosts, open: Vec<Session>, done: &[String], config: &str, now: i64) {
    let place_of = |typed: &str| Target::parse(typed).map(|t| place(config, &t));
    let answered: Vec<Place> = done
        .iter()
        .chain(&hosts.no)
        .filter_map(|h| place_of(h))
        .collect();
    let settled = |p: &Place| p.is_git() || answered.iter().any(|a| a.same(p));
    for s in open {
        let p = place(config, &s.target);
        if is_this_computer(&s.target.host) || settled(&p) {
            continue;
        }
        let typed = s.target.typed();
        let known = hosts
            .seen
            .iter_mut()
            .find(|x| x.host == typed || place_of(&x.host).is_some_and(|q| q.same(&p)));
        match known {
            Some(x) => {
                // Not on every look: only the day matters.
                if now - x.last >= 86_400 || now < x.last {
                    x.last = now;
                }
                // Once it worked by name alone, it does.
                if s.needs.is_empty() && !x.needs.is_empty() {
                    (x.host, x.needs) = (typed, Vec::new());
                }
            }
            None => hosts.seen.push(Seen {
                host: typed,
                last: now,
                needs: s.needs,
                ..Default::default()
            }),
        }
    }
    hosts
        .seen
        .retain(|x| now - x.last < FORGET_AFTER && place_of(&x.host).is_some_and(|p| !settled(&p)));
    hosts.seen.sort_by_key(|x| std::cmp::Reverse(x.last));
    hosts.seen.truncate(MAX_SEEN);
}

/// Look for open sessions. Problems are ignored: this must never get in the way
/// of the command it is part of.
pub fn look() {
    let _ = try_look();
}

fn try_look() -> Result<(), String> {
    let dir = store::data_dir()?;
    if !dir.is_dir() || !allowed(&dir)? {
        return Ok(());
    }
    let open: Vec<Session> = system::running()
        .into_iter()
        .filter(|(age, _)| *age >= OPEN_FOR)
        .filter_map(|(_, argv)| session(&argv))
        .collect();
    let done = remote::hosts(&dir);
    if open.is_empty() && load(&dir)?.seen.is_empty() {
        return Ok(());
    }
    change(|h| note(h, open, &done, &ssh_config(), store::now()))
}

/// Not while paused, not after `ember auto off servers`, and not on a computer
/// that another one reads: that one would never see the servers added here.
fn allowed(dir: &Path) -> Result<bool, String> {
    let c = control::load(dir)?;
    Ok(!c.paused && c.servers != Some(false) && remote::check_may_sync().is_ok())
}

// ---------------------------------------------------------- telling you

/// The servers to offer, newest first.
pub fn offers(dir: &Path) -> Vec<Seen> {
    if !allowed(dir).unwrap_or(false) {
        return Vec::new();
    }
    let mut seen = load(dir).unwrap_or_default().seen;
    // The file could have been edited: never show or use a name that wouldn't
    // have been written.
    seen.retain(|s| s.needs.is_empty() && check(&s.host).is_ok());
    seen
}

/// After `ember report` and `ember status`, at a terminal where a person reads it.
pub fn tell() {
    use std::io::IsTerminal;
    if !std::io::stderr().is_terminal() {
        return;
    }
    let Ok(dir) = store::data_dir() else { return };
    let now = store::now();
    let hosts = load(&dir).unwrap_or_default();
    let just_said = |s: &Seen| s.said > 0 && now >= s.said_at && now - s.said_at < SAY_EVERY;
    if hosts.seen.iter().any(just_said) {
        return;
    }
    let Some(s) = offers(&dir).into_iter().find(|s| s.said < SAY_TIMES) else {
        return;
    };
    eprintln!("\n{}", offer_text(&s.host));
    let _ = change(|h| {
        if let Some(x) = h.seen.iter_mut().find(|x| x.host == s.host) {
            (x.said, x.said_at) = (x.said + 1, now);
        }
    });
}

fn offer_text(host: &str) -> String {
    // zsh reads the brackets around an IPv6 address as a pattern.
    let typed = if host.contains('[') {
        format!("'{host}'")
    } else {
        host.to_string()
    };
    format!(
        "You use {host} over SSH. AI tools you run there aren't counted yet.\n  \
         Set it up:       ember remote add {typed} --install   (shows what it does and asks first)\n  \
         Don't ask again: ember remote skip {typed}"
    )
}

/// What `ember remote` lists under your servers.
pub fn list_lines(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = offers(dir).iter().map(|s| offer_text(&s.host)).collect();
    let hosts = load(dir).unwrap_or_default();
    let safe = |h: &&String| check(h).is_ok();
    for s in hosts.seen.iter().filter(|s| !s.needs.is_empty()) {
        if check(&s.host).is_ok() && allowed(dir).unwrap_or(false) {
            let needs: Vec<&str> = s
                .needs
                .iter()
                .map(String::as_str)
                .filter(|n| n.len() == 2 && n.starts_with('-'))
                .collect();
            out.push(format!(
                "You use {} over SSH with {}. Ember connects with the name alone, so put that in ~/.ssh/config first. Then: ember remote add HOST --install",
                s.host,
                needs.join(" and ")
            ));
        }
    }
    let no: Vec<&str> = hosts.no.iter().filter(safe).map(String::as_str).collect();
    if !no.is_empty() {
        out.push(format!(
            "You said no to: {}. Changed your mind? ember remote add HOST --install",
            no.join(", ")
        ));
    }
    out
}

/// Remember a no.
pub fn refuse(host: &str) -> Result<(), String> {
    check(host)?;
    change(|h| {
        h.seen.retain(|s| s.host != host);
        if !h.no.iter().any(|n| n == host) {
            h.no.push(host.to_string());
        }
    })
}

/// It is set up now: nothing left to offer, and an old no is over.
pub fn settled(host: &str) -> Result<(), String> {
    change(|h| {
        h.seen.retain(|s| s.host != host);
        h.no.retain(|n| n != host);
    })
}

/// `ember auto on|off servers`.
pub fn set(on: bool) -> Result<(), String> {
    control::set_servers(&store::ensure_dir()?, on)?;
    if on {
        println!(
            "Servers: on. When you have an SSH session open, Ember reads which server it goes to from the ssh command's arguments, and offers to count AI tools there. It never sees what you type, and connects to nothing before you say yes.\nTurn off: ember auto off servers"
        );
    } else {
        change(|h| h.seen.clear())?;
        println!("Servers: off. Ember no longer looks at which servers you use. Ones you added are still read (`ember remote`).");
    }
    Ok(())
}

/// The line `ember auto` shows.
pub fn auto_line(dir: &Path) -> String {
    let on = control::load(dir).unwrap_or_default().servers != Some(false);
    let text = if on {
        "on    offers to count AI tools on servers you use over SSH, and asks before it connects"
    } else {
        "off   Turn on: ember auto on servers"
    };
    format!("servers     {text}\n")
}

// ---------------------------------------------------------- per system

/// Your own running `ssh` programs: how many seconds ago each started, and its
/// arguments. Nothing else about them is read, and no other program's arguments.
/// Where a system can say so, only ones with a terminal.
#[cfg(target_os = "linux")]
mod system {
    use std::os::unix::fs::MetadataExt;

    pub fn running() -> Vec<(i64, Vec<String>)> {
        extern "C" {
            fn getuid() -> u32;
        }
        // SAFETY: takes nothing and can't fail.
        let me = unsafe { getuid() };
        let Some(up) = std::fs::read_to_string("/proc/uptime")
            .ok()
            .and_then(|t| t.split('.').next()?.parse::<i64>().ok())
        else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for dir in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
            let is_pid = dir
                .file_name()
                .to_str()
                .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()));
            if !is_pid || !dir.metadata().is_ok_and(|m| m.uid() == me) {
                continue;
            }
            let Ok(stat) = std::fs::read(dir.path().join("stat")) else {
                continue;
            };
            let Some(age) = session_age(&String::from_utf8_lossy(&stat), up) else {
                continue;
            };
            let Ok(args) = std::fs::read(dir.path().join("cmdline")) else {
                continue;
            };
            let argv = args
                .strip_suffix(b"\0")
                .unwrap_or(&args)
                .split(|b| *b == 0)
                .map(|a| String::from_utf8_lossy(a).into_owned())
                .collect();
            out.push((age, argv));
        }
        out
    }

    /// `/proc/PID/stat` of a program named `ssh` that has a terminal: how long
    /// it has run.
    pub fn session_age(stat: &str, up: i64) -> Option<i64> {
        let (name, rest) = stat.split_once('(')?.1.rsplit_once(')')?;
        let fields: Vec<&str> = rest.split_whitespace().collect();
        // Fields 7 (terminal) and 22 (start), counted from the third. The start
        // is in hundredths of a second on every system Linux runs on.
        let terminal: i64 = fields.get(4)?.parse().ok()?;
        let start: i64 = fields.get(19)?.parse().ok()?;
        (name == "ssh" && terminal != 0).then_some(up - start / 100)
    }
}

#[cfg(target_os = "macos")]
mod system {
    use std::process::{Command, Stdio};

    pub fn running() -> Vec<(i64, Vec<String>)> {
        // Without other flags, ps lists your own programs that have a terminal.
        let Ok(out) = Command::new("/bin/ps")
            .args(["-o", "pid=,etime=,ucomm="])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
        else {
            return Vec::new();
        };
        super::ps_lines(&String::from_utf8_lossy(&out.stdout))
            .into_iter()
            .filter_map(|(pid, age)| Some((age, super::procargs(&arguments(pid)?)?)))
            .collect()
    }

    /// The kernel's own record of a program's arguments. `ps` would join them
    /// with spaces, and then an option's value can look like a host.
    fn arguments(pid: i32) -> Option<Vec<u8>> {
        use std::ffi::c_void;
        extern "C" {
            fn sysctl(
                name: *mut i32,
                namelen: u32,
                old: *mut c_void,
                oldlen: *mut usize,
                new: *mut c_void,
                newlen: usize,
            ) -> i32;
        }
        // CTL_KERN, KERN_PROCARGS2.
        let mut name = [1i32, 49, pid];
        let mut buf = vec![0u8; 256 * 1024];
        let mut len = buf.len();
        // SAFETY: `name` has three parts and `len` is the size of `buf`, which
        // the call never writes past.
        let failed = unsafe {
            sysctl(
                name.as_mut_ptr(),
                3,
                buf.as_mut_ptr().cast(),
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        } != 0;
        buf.truncate(len);
        (!failed).then_some(buf)
    }
}

/// `ps -o pid=,etime=,ucomm=`: the `ssh` programs and how long they have run.
#[cfg(any(target_os = "macos", test))]
fn ps_lines(text: &str) -> Vec<(i32, i64)> {
    text.lines()
        .filter_map(|l| {
            let mut parts = l.split_whitespace();
            let (pid, time, name) = (parts.next()?, parts.next()?, parts.next()?);
            if name != "ssh" || parts.next().is_some() {
                return None;
            }
            // [[days-]hours:]minutes:seconds
            let (days, clock) = time.split_once('-').unwrap_or(("0", time));
            let mut secs = 0;
            for part in clock.split(':') {
                secs = secs * 60 + part.parse::<i64>().ok()?;
            }
            Some((pid.parse().ok()?, days.parse::<i64>().ok()? * 86_400 + secs))
        })
        .collect()
}

/// What `KERN_PROCARGS2` returns: the number of arguments, the program's path,
/// padding, the arguments, and then the environment, which is not looked at.
#[cfg(any(target_os = "macos", test))]
fn procargs(buf: &[u8]) -> Option<Vec<String>> {
    let count = i32::from_ne_bytes(buf.get(..4)?.try_into().ok()?);
    let count = usize::try_from(count).ok().filter(|n| *n <= 4096)?;
    let rest = &buf[4..];
    let rest = &rest[rest.iter().position(|b| *b == 0)?..];
    let rest = &rest[rest.iter().position(|b| *b != 0)?..];
    let argv: Vec<String> = rest
        .split(|b| *b == 0)
        .take(count)
        .map(|a| String::from_utf8_lossy(a).into_owned())
        .collect();
    (argv.len() == count).then_some(argv)
}

#[cfg(windows)]
mod system {
    use std::ffi::c_void;

    type Handle = *mut c_void;

    #[repr(C)]
    struct ProcessEntry {
        size: u32,
        usage: u32,
        pid: u32,
        heap: usize,
        module: u32,
        threads: u32,
        parent: u32,
        priority: i32,
        flags: u32,
        exe: [u16; 260],
    }

    /// A Windows string: lengths in bytes, then where its text is.
    #[repr(C)]
    struct UnicodeString {
        length: u16,
        max: u16,
        text: *const u16,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> Handle;
        fn Process32FirstW(snapshot: Handle, entry: *mut ProcessEntry) -> i32;
        fn Process32NextW(snapshot: Handle, entry: *mut ProcessEntry) -> i32;
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
        fn CloseHandle(handle: Handle) -> i32;
        fn GetProcessTimes(
            process: Handle,
            created: *mut u64,
            exited: *mut u64,
            kernel: *mut u64,
            user: *mut u64,
        ) -> i32;
        fn GetSystemTimeAsFileTime(now: *mut u64);
        fn GetCurrentProcessId() -> u32;
        fn ProcessIdToSessionId(pid: u32, session: *mut u32) -> i32;
        fn LocalFree(memory: *mut c_void) -> *mut c_void;
    }
    #[link(name = "ntdll")]
    extern "system" {
        fn NtQueryInformationProcess(
            process: Handle,
            what: i32,
            out: *mut c_void,
            len: u32,
            needed: *mut u32,
        ) -> i32;
    }
    #[link(name = "shell32")]
    extern "system" {
        fn CommandLineToArgvW(line: *const u16, count: *mut i32) -> *mut *mut u16;
    }

    pub fn running() -> Vec<(i64, Vec<String>)> {
        const SNAP_PROCESS: u32 = 2;
        let mut out = Vec::new();
        // SAFETY: the snapshot is closed once, and `entry` says its own size, as
        // the calls require.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(SNAP_PROCESS, 0);
            if snapshot as isize == -1 {
                return out;
            }
            let mut entry: ProcessEntry = std::mem::zeroed();
            entry.size = std::mem::size_of::<ProcessEntry>() as u32;
            let mut more = Process32FirstW(snapshot, &mut entry);
            while more != 0 {
                let end = entry.exe.iter().position(|c| *c == 0).unwrap_or(260);
                let name = String::from_utf16_lossy(&entry.exe[..end]);
                if name.eq_ignore_ascii_case("ssh.exe") && same_session(entry.pid) {
                    out.extend(read(entry.pid));
                }
                more = Process32NextW(snapshot, &mut entry);
            }
            CloseHandle(snapshot);
        }
        out
    }

    /// Of the person signed in to this desktop, not another one's.
    fn same_session(pid: u32) -> bool {
        let (mut theirs, mut ours) = (0, 0);
        // SAFETY: both numbers outlive the calls.
        unsafe {
            ProcessIdToSessionId(pid, &mut theirs) != 0
                && ProcessIdToSessionId(GetCurrentProcessId(), &mut ours) != 0
                && theirs == ours
        }
    }

    fn read(pid: u32) -> Option<(i64, Vec<String>)> {
        const QUERY_LIMITED: u32 = 0x1000;
        // SAFETY: the handle is checked, and closed once.
        unsafe {
            // Fails for another account's program.
            let process = OpenProcess(QUERY_LIMITED, 0, pid);
            if process.is_null() {
                return None;
            }
            let found = age(process).zip(arguments(process));
            CloseHandle(process);
            found
        }
    }

    /// SAFETY: `process` must be open.
    unsafe fn age(process: Handle) -> Option<i64> {
        // Times are in tenths of a microsecond.
        let (mut created, mut other, mut now) = (0u64, [0u64; 3], 0u64);
        let [exited, kernel, user] = &mut other;
        if GetProcessTimes(process, &mut created, exited, kernel, user) == 0 {
            return None;
        }
        GetSystemTimeAsFileTime(&mut now);
        i64::try_from(now.saturating_sub(created) / 10_000_000).ok()
    }

    /// The command line as Windows keeps it. This asks for that one string and
    /// doesn't read the program's memory.
    ///
    /// SAFETY: `process` must be open.
    unsafe fn arguments(process: Handle) -> Option<Vec<String>> {
        const COMMAND_LINE: i32 = 60;
        // Eight bytes each, so the struct at its start is aligned.
        let mut buf = vec![0u64; 9 * 1024];
        let size = (buf.len() * 8) as u32;
        let mut needed = 0;
        let out = buf.as_mut_ptr().cast();
        if NtQueryInformationProcess(process, COMMAND_LINE, out, size, &mut needed) != 0 {
            return None;
        }
        let line = &*buf.as_ptr().cast::<UnicodeString>();
        if line.text.is_null() || line.length == 0 {
            return None;
        }
        let text = std::slice::from_raw_parts(line.text, usize::from(line.length) / 2);
        let text: Vec<u16> = text.iter().copied().chain([0]).collect();
        let mut count = 0;
        let list = CommandLineToArgvW(text.as_ptr(), &mut count);
        if list.is_null() {
            return None;
        }
        let argv = (0..usize::try_from(count).unwrap_or(0))
            .map(|i| {
                let arg = *list.add(i);
                let len = (0..).take_while(|n| *arg.add(*n) != 0).count();
                String::from_utf16_lossy(std::slice::from_raw_parts(arg, len))
            })
            .collect();
        LocalFree(list.cast());
        Some(argv)
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod system {
    pub fn running() -> Vec<(i64, Vec<String>)> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(command: &str) -> Option<Session> {
        let argv: Vec<String> = command.split(' ').map(String::from).collect();
        session(&argv)
    }

    /// What Ember would offer for this command.
    fn typed(command: &str) -> Option<String> {
        parse(command).map(|s| s.target.typed())
    }

    #[test]
    fn a_session_is_offered_as_it_was_typed() {
        for (command, want) in [
            ("ssh devbox", "devbox"),
            ("ssh me@devbox", "me@devbox"),
            ("ssh -l me devbox", "me@devbox"),
            ("ssh -lme devbox", "me@devbox"),
            ("ssh -p 2222 me@10.0.0.5", "ssh://me@10.0.0.5:2222"),
            ("ssh me@10.0.0.5 -p2222", "ssh://me@10.0.0.5:2222"),
            ("ssh ssh://me@devbox:2222", "ssh://me@devbox:2222"),
            ("ssh ssh://me@devbox/", "me@devbox"),
            ("ssh -p 2222 me@::1", "ssh://me@[::1]:2222"),
            ("ssh ssh://[2001:db8::1]:2222", "ssh://[2001:db8::1]:2222"),
            ("ssh -A -L 8080:localhost:80 -v devbox", "devbox"),
            ("ssh -vL8080:localhost:80 devbox", "devbox"),
            ("ssh -o ServerAliveInterval=30 devbox", "devbox"),
            ("ssh -t devbox tmux attach", "devbox"),
            ("ssh -tt devbox bash -l", "devbox"),
            ("ssh -- devbox", "devbox"),
            // The first one wins, as in ssh.
            ("ssh -l me you@devbox", "me@devbox"),
        ] {
            assert_eq!(typed(command).as_deref(), Some(want), "{command}");
            assert_eq!(parse(command).unwrap().needs, [""; 0], "{command}");
            // And that reads back as itself.
            assert_eq!(Target::parse(want).unwrap().typed(), want);
        }
    }

    #[test]
    fn what_is_not_a_person_in_a_shell_is_left_out() {
        for command in [
            "ssh",
            "ssh -V",
            "ssh -G devbox",
            "ssh -O check devbox",
            // git, with and without its options.
            "ssh git@github.com git-upload-pack 'me/repo.git'",
            "ssh -o SendEnv=GIT_PROTOCOL git@github.com git-receive-pack 'me/repo.git'",
            "ssh -T git@github.com",
            // rsync, scp, sftp.
            "ssh devbox rsync --server -vlogDtpre.iLsfxCIvu . /srv",
            "/usr/bin/ssh -x -oForwardAgent=no -oPermitLocalCommand=no -oClearAllForwardings=yes -- devbox scp -t /srv",
            "/usr/bin/ssh -x -oForwardAgent=no -oPermitLocalCommand=no -l me -s -- devbox sftp",
            // Tunnels and jump hosts.
            "ssh -N -L 8080:localhost:80 devbox",
            "ssh -fNT devbox",
            "ssh -l me -W [10.0.0.5]:22 jump",
            // One command.
            "ssh devbox uptime",
            // VS Code, and Ember itself.
            "ssh -T -D 50000 devbox bash",
            "ssh -T -a -x -o BatchMode=yes -- devbox sh",
            // On to the next server.
            "ssh -t jump ssh devbox",
            // Not finished.
            "ssh -p",
            "ssh -p 22",
            "ssh -p x devbox",
        ] {
            assert_eq!(typed(command), None, "{command}");
        }
    }

    #[test]
    fn odd_names_are_never_offered() {
        for host in [
            "-oProxyCommand=sh",
            "$(id)",
            "`id`",
            "a;id",
            "a|id",
            "a&id",
            "a b",
            "a\nb",
            "a\u{1b}[2J",
            "a'b",
            "a\"b",
            "a%h",
            "a/b",
            "a\\b",
            "дом",
            "",
            ".",
            "me@",
            "@devbox",
            "-me@devbox",
            "me$(id)@devbox",
            "me:pw@devbox",
            "ssh://devbox:0",
            "ssh://devbox:99999",
            "ssh://devbox:22/x",
            "ssh://[::1]x",
            "ssh://-x:22",
            "http://devbox",
        ] {
            assert!(check(host).is_err(), "{host:?}");
            let argv = ["ssh".to_string(), "--".into(), host.into()];
            assert_eq!(session(&argv), None, "{host:?}");
        }
        assert!(check(&"a".repeat(181)).is_err());
        // An alias may look like this.
        for host in ["dev-box_2", "me+x@box.example.com", "10.0.0.5", "me@::1"] {
            assert!(check(host).is_ok(), "{host}");
        }
    }

    #[test]
    fn options_that_change_the_way_there_are_named() {
        let needs = |c: &str| parse(c).unwrap().needs;
        assert_eq!(needs("ssh -i key -J jump devbox"), ["-J", "-i"]);
        assert_eq!(needs("ssh -oProxyCommand=x devbox"), ["-o"]);
        assert_eq!(needs("ssh -F other devbox"), ["-F"]);
    }

    const CONFIG: &str = "\
Port 22
Host devbox work-*
  HostName 10.0.0.5
  User me
  Port=2222
Host hub
  HostName = ssh.github.com
Host *.lan !old.lan
  User lan
Match exec \"touch /tmp/never\"
  HostName wrong
Match all
  User last
";

    fn at(host: &str) -> Place {
        place(CONFIG, &Target::parse(host).unwrap())
    }

    #[test]
    fn your_ssh_config_says_where_a_name_leads() {
        // `Port 22` on top applies to all, and the first value wins.
        let devbox = at("devbox");
        assert_eq!(devbox.host, "10.0.0.5");
        assert_eq!(devbox.port, 22);
        assert_eq!(devbox.user.as_deref(), Some("me"));
        assert_eq!(at("work-1").host, "10.0.0.5");
        assert_eq!(at("you@devbox").user.as_deref(), Some("you"));
        assert_eq!(at("ssh://devbox:9").port, 9);
        assert_eq!(at("a.lan").user.as_deref(), Some("lan"));
        assert_eq!(at("old.lan").user.as_deref(), Some("last"));
        assert_eq!(at("other").host, "other");
    }

    #[test]
    fn git_hosts_are_known_by_name_account_and_alias() {
        for host in [
            "github.com",
            "me@ssh.github.com",
            "hub",
            "git@example.com",
            "git.example.com",
            "gitlab.example.com",
            "me@bitbucket.org",
            "aur@aur.archlinux.org",
        ] {
            assert!(at(host).is_git(), "{host}");
        }
        for host in ["devbox", "notgithub.com", "digit.example.com", "me@box"] {
            assert!(!at(host).is_git(), "{host}");
        }
    }

    fn open(commands: &[&str]) -> Vec<Session> {
        commands.iter().filter_map(|c| parse(c)).collect()
    }

    fn seen(h: &Hosts) -> Vec<&str> {
        h.seen.iter().map(|s| s.host.as_str()).collect()
    }

    #[test]
    fn a_server_is_noticed_once_and_never_after_an_answer() {
        let mut h = Hosts::default();
        let all = open(&["ssh devbox", "ssh me@10.0.0.5", "ssh hub", "ssh localhost"]);
        note(&mut h, all.clone(), &[], CONFIG, 1_000);
        assert_eq!(seen(&h), ["devbox"], "one server under two names");

        // Added under its other name, or refused under it.
        let mut added = h.clone();
        note(
            &mut added,
            all.clone(),
            &["me@10.0.0.5".into()],
            CONFIG,
            1_000,
        );
        assert_eq!(seen(&added), [""; 0]);
        h.no.push("work-9".into());
        note(&mut h, all, &[], CONFIG, 1_000);
        assert_eq!(seen(&h), [""; 0]);
        // Another account there is another question.
        note(&mut h, open(&["ssh you@devbox"]), &[], CONFIG, 1_000);
        assert_eq!(seen(&h), ["you@devbox"]);
    }

    #[test]
    fn a_server_not_used_for_a_month_is_forgotten() {
        let mut h = Hosts::default();
        note(&mut h, open(&["ssh a", "ssh b"]), &[], "", 0);
        note(&mut h, open(&["ssh b"]), &[], "", FORGET_AFTER - 1);
        note(&mut h, Vec::new(), &[], "", FORGET_AFTER);
        assert_eq!(seen(&h), ["b"]);
    }

    #[test]
    fn needed_options_go_away_once_it_works_without() {
        let mut h = Hosts::default();
        note(&mut h, open(&["ssh -i key devbox"]), &[], "", 0);
        assert_eq!(h.seen[0].needs, ["-i"]);
        note(&mut h, open(&["ssh devbox"]), &[], "", 1);
        assert_eq!(h.seen.len(), 1);
        assert!(h.seen[0].needs.is_empty());
    }

    #[test]
    fn mac_program_lists_are_read() {
        let text = "  501       12:03 zsh\n  777       03:05 ssh\n  778  1-02:00:01 ssh\n 9 01:00 ssh-agent\n junk\n";
        assert_eq!(ps_lines(text), [(777, 185), (778, 93_601)]);

        let mut buf = 3i32.to_ne_bytes().to_vec();
        buf.extend(b"/usr/bin/ssh\0\0\0\0ssh\0-A\0devbox\0SECRET=1\0");
        assert_eq!(procargs(&buf).unwrap(), ["ssh", "-A", "devbox"]);
        assert_eq!(procargs(&buf[..20]), None);
        assert_eq!(procargs(b""), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_programs_need_a_terminal() {
        let stat = |name: &str, tty: i64| {
            format!("77 ({name}) S 1 77 77 {tty} 77 0 0 0 0 0 0 0 0 0 20 0 1 0 50000 0 0")
        };
        assert_eq!(system::session_age(&stat("ssh", 34816), 700), Some(200));
        assert_eq!(system::session_age(&stat("ssh", 0), 700), None);
        assert_eq!(system::session_age(&stat("sshd", 34816), 700), None);
        assert_eq!(system::session_age(&stat("a) S (ssh", 34816), 700), None);
        assert_eq!(system::session_age("junk", 700), None);
        // The real thing works at all.
        let _ = system::running();
    }

    /// Not a test of its own: what [`a_real_program_is_found`] runs under the
    /// name `ssh`.
    #[test]
    fn stay_open() {
        if std::env::var_os("EMBER_TEST_STAY_OPEN").is_some() {
            std::thread::sleep(std::time::Duration::from_secs(20));
        }
    }

    /// This test program, started as `ssh` in a terminal, on whatever system
    /// this runs on.
    #[test]
    fn a_real_program_is_found() {
        use std::process::{Command, Stdio};
        let dir = std::env::temp_dir().join(format!("ember ssh {}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ssh = dir.join(if cfg!(windows) { "ssh.exe" } else { "ssh" });
        std::fs::copy(std::env::current_exe().unwrap(), &ssh).unwrap();
        let args = ["--exact", "ssh_seen::tests::stay_open", "--skip", "a b\"c"];
        // `script` gives it a terminal. Windows doesn't say who has one.
        let mut command = if cfg!(windows) {
            let mut c = Command::new(&ssh);
            c.args(args);
            c
        } else {
            let mut c = Command::new("script");
            if cfg!(target_os = "macos") {
                c.args(["-q", "/dev/null"]).arg(&ssh).args(args);
            } else {
                let line = format!("exec '{}' '{}'", ssh.display(), args.join("' '"));
                c.args(["-qec", &line, "/dev/null"]);
            }
            c
        };
        let mut child = command
            .env("EMBER_TEST_STAY_OPEN", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let mut found = None;
        for _ in 0..50 {
            found = system::running()
                .into_iter()
                .find(|(_, argv)| argv.get(1..).is_some_and(|a| a == args));
            if found.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&dir);
        let (age, _) = found.expect("the program is in the list");
        assert!((0..60).contains(&age), "{age}");
    }
}
