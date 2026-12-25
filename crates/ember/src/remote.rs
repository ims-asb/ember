// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember remote`: count the AI agents you run on a server over SSH.
//!
//! Ember on the server logs events to its own hash-chained log, as anywhere.
//! This computer then reads the new part of that log over your own `ssh` and
//! adds it to its own log. One log means one set of credit rules sees both
//! places on one timeline, so a minute you spent in both is counted once, and
//! the server never needs your Ember token.
//!
//! What keeps it honest:
//! - The server's entries are checked as a chain that continues from the last
//!   one read. If its log was edited or replaced, nothing is read.
//! - Only one computer may read a server's log, and while one does, the server
//!   refuses to sync on its own. Otherwise the same time would arrive twice.
//! - Entries read this way have `@ssh` after the tool's name, so a reviewer
//!   can tell. Entries that already have it are never read again.
//! - Reading starts at the moment you add the server, never with its past.

use std::collections::HashSet;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use ember_core::ledger::GENESIS;
use ember_core::{base_tool, Entry, Event, SSH_SUFFIX};
use serde::{Deserialize, Serialize};

use crate::{control, device, logread, server_setup, ssh_seen, store, sync};

const USAGE: &str = "usage: ember remote [list]
       ember remote add HOST [--install | --setup]
       ember remote skip HOST
       ember remote remove HOST [--uninstall]
       ember remote pull [HOST]
       ember remote watch
       ember remote release   (run on the server)";

/// The most entries sent in one reply; the reader asks again for the rest.
const MAX_ENTRIES: usize = 20_000;
/// The most bytes accepted in one reply.
const MAX_REPLY: u64 = 64 << 20;
/// Clocks this far apart are corrected for; further apart is refused.
const MAX_SKEW: i64 = 600;
/// Difference in clocks that is just rounding.
const SKEW_JITTER: i64 = 2;
/// Events older than this are not read: the server wouldn't take them anyway.
const MAX_AGE: i64 = 30 * 86_400;
/// Reading on its own (before a report or a sync) happens at most this often.
const QUIET_EVERY: i64 = 60;
/// After a failure, wait this long before trying again on its own.
const QUIET_RETRY: i64 = 300;
/// How often `ember remote watch` reads.
const WATCH_EVERY: u64 = 300;

// ---------------------------------------------------------------- the reader

/// A server this computer reads.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Remote {
    /// What you would type after `ssh`. Stays on this computer.
    host: String,
    /// How many of the server's entries were read (or skipped when added).
    next: u64,
    /// The hash of the last of those.
    head: String,
    /// Events added to this computer's log so far.
    #[serde(default)]
    events: u64,
    #[serde(default)]
    last_pull: Option<i64>,
    #[serde(default)]
    last_try: Option<i64>,
    #[serde(default)]
    last_error: Option<String>,
    /// The server's own reader id, to notice one server under two names.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    me: String,
    /// Set (to the clock correction in use) while events are being written, so
    /// a crash in between can't log them twice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    writing: Option<i64>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Remotes {
    remotes: Vec<Remote>,
}

pub(crate) fn read_json<T: Default + for<'a> Deserialize<'a>>(path: &Path) -> Result<T, String> {
    match std::fs::read_to_string(path) {
        Ok(t) => {
            serde_json::from_str(&t).map_err(|e| format!("{} is damaged: {e}", path.display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

/// Replace a small private file in one step, so a crash can't leave half of it.
pub(crate) fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let tmp = path.with_extension("json.tmp");
    store::write_private(&tmp, &serde_json::to_string_pretty(value).expect("json"))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

fn load_remotes() -> Result<Remotes, String> {
    read_json(&store::data_dir()?.join("remotes.json"))
}

/// What you type after `ssh` for each server on the list.
pub fn hosts(dir: &Path) -> Vec<String> {
    health(dir).into_iter().map(|(host, _)| host).collect()
}

pub fn is_added(host: &str) -> Result<bool, String> {
    Ok(load_remotes()?.remotes.iter().any(|r| r.host == host))
}

fn save_remotes(r: &Remotes) -> Result<(), String> {
    write_json(&store::ensure_dir()?.join("remotes.json"), r)
}

/// Save what changed about one server.
fn save_one(r: &Remote) -> Result<(), String> {
    let mut all = load_remotes()?;
    match all.remotes.iter_mut().find(|x| x.host == r.host) {
        Some(x) => *x = r.clone(),
        None => all.remotes.push(r.clone()),
    }
    save_remotes(&all)
}

/// How this computer names itself to a server: a hash of its random device
/// id, so the server's log folder doesn't hold the id itself.
fn reader_id() -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let id = device::current().ok_or("cannot read or make this computer's device id")?;
    let digest = Sha256::digest(format!("ember-reader:{id}").as_bytes());
    Ok(digest[..16].iter().map(|b| format!("{b:02x}")).collect())
}

/// A host is passed to `ssh` as one argument. It must not look like a flag.
fn check_host(host: &str) -> Result<(), String> {
    if host.is_empty()
        || host.len() > 255
        || host.starts_with('-')
        || host.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(format!(
            "`{}` isn't a host name. Use what you type after `ssh`, like `devbox` or `me@example.com`.",
            plain(host)
        ));
    }
    Ok(())
}

/// Text from another machine, safe to print: no control characters, not too long.
pub(crate) fn plain(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(300).collect()
}

/// What to run on the server. `ssh` hands this to the login shell there, which
/// often has a shorter PATH than a terminal does. `args` are Ember's own words,
/// numbers and hex, never anything typed.
fn remote_command(args: &str) -> String {
    format!(
        "sh -c 'PATH=\"$HOME/.local/bin:$HOME/.cargo/bin:$PATH\"; export PATH; exec ember {args}'"
    )
}

/// What `ssh` may ask or accept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum How {
    /// A person is there: it may ask for a password.
    Ask,
    /// It never asks.
    Quiet,
    /// It never asks, and stops at a host key it doesn't know or that changed,
    /// even if your ssh config says to go on. For changing things on a server.
    Careful,
}

impl From<bool> for How {
    fn from(quiet: bool) -> How {
        if quiet {
            How::Quiet
        } else {
            How::Ask
        }
    }
}

/// The `ssh` arguments.
fn ssh_args(host: &str, command: &str, how: How) -> Vec<String> {
    let mut out: Vec<String> = ["-T", "-a", "-x"].map(String::from).to_vec();
    let mut options = vec![
        "ConnectTimeout=5",
        "ServerAliveInterval=5",
        "ServerAliveCountMax=3",
        "ClearAllForwardings=yes",
        // Use a connection you already have open, but don't leave one behind.
        "ControlMaster=no",
        "RemoteCommand=none",
    ];
    if how != How::Ask {
        options.push("BatchMode=yes");
    }
    if how == How::Careful {
        options.push("StrictHostKeyChecking=yes");
    }
    for o in options {
        out.extend(["-o".to_string(), o.to_string()]);
    }
    out.extend(["--".to_string(), host.to_string(), command.to_string()]);
    out
}

/// What a command on a server gave back.
pub(crate) struct Answer {
    pub code: Option<i32>,
    pub out: String,
    pub err: String,
}

/// While this is alive, writing to an `ssh` that went away is an error to handle
/// and doesn't end Ember (which `cli::default_sigpipe` asks for).
#[cfg(unix)]
struct NoSigpipe(usize);

#[cfg(unix)]
impl NoSigpipe {
    fn new() -> NoSigpipe {
        // SAFETY: ignores SIGPIPE (13); `drop` puts back what was there.
        NoSigpipe(unsafe { signal(13, 1) })
    }
}

#[cfg(unix)]
impl Drop for NoSigpipe {
    fn drop(&mut self) {
        // SAFETY: the value `signal` returned for the same signal.
        unsafe { signal(13, self.0) };
    }
}

#[cfg(unix)]
extern "C" {
    fn signal(sig: i32, handler: usize) -> usize;
}

/// Run `command` on `host`, with `input` as what it reads. `EMBER_SSH` names
/// another ssh program.
pub(crate) fn ssh(
    host: &str,
    command: &str,
    how: How,
    input: Option<Vec<u8>>,
    limit: Duration,
) -> Result<Answer, String> {
    check_host(host)?;
    let program = std::env::var_os("EMBER_SSH").unwrap_or_else(|| "ssh".into());
    let mut cmd = Command::new(&program);
    cmd.args(ssh_args(host, command, how))
        .stdin(match input {
            Some(_) => Stdio::piped(),
            None => Stdio::null(),
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    if how != How::Ask {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("cannot run {}: {e}", program.to_string_lossy()))?;
    #[cfg(unix)]
    let _no_sigpipe = NoSigpipe::new();
    let writer = input.zip(child.stdin.take()).map(|(input, mut to)| {
        // If the server stops reading, its answer says why.
        std::thread::spawn(move || to.write_all(&input))
    });
    let out = read_capped(child.stdout.take().expect("piped"));
    let err = read_capped(child.stderr.take().expect("piped"));
    let started = Instant::now();
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(s) => break s,
            None if started.elapsed() > limit => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{host} took too long to answer"));
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    let out = out.join().unwrap_or_default();
    let err = err.join().unwrap_or_default();
    if let Some(w) = writer {
        let _ = w.join();
    }
    if out.len() as u64 > MAX_REPLY {
        return Err(format!("{host} sent too much"));
    }
    Ok(Answer {
        code: status.code(),
        out: String::from_utf8_lossy(&out).into_owned(),
        err: String::from_utf8_lossy(&err).into_owned(),
    })
}

/// Run `ember ARGS` on `host` and return what it printed.
pub(crate) fn run_there(host: &str, args: &str, how: How) -> Result<String, String> {
    let limit = Duration::from_secs(if how == How::Ask { 600 } else { 45 });
    let a = ssh(host, &remote_command(args), how, None, limit)?;
    if a.code == Some(0) {
        return Ok(a.out);
    }
    Err(failure(host, a.code, &a.err))
}

pub(crate) fn read_capped(from: impl Read + Send + 'static) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = from.take(MAX_REPLY + 1).read_to_end(&mut buf);
        buf
    })
}

/// Say what went wrong in words, with the fix.
pub(crate) fn failure(host: &str, code: Option<i32>, stderr: &str) -> String {
    let last = plain(
        stderr
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("no reason given"),
    );
    match code {
        Some(127) => format!(
            "Ember isn't installed on {host}. `ember remote add {host} --install` puts it there and asks you first."
        ),
        // Strict arguments: an Ember from before this command answers 2.
        Some(2) => format!("Ember on {host} is too old for this. Run `ember update` there."),
        Some(255) if stderr.contains("IDENTIFICATION HAS CHANGED") => format!(
            "{host} has a different key than the one ssh knows for it, so Ember didn't connect. It may have been set up again, or another computer is answering in its place. Find out which, and once `ssh {host}` works again, try again."
        ),
        Some(255) if stderr.contains("Host key verification failed") => format!(
            "ssh doesn't know the key of {host} yet, so Ember didn't connect. Connect once with `ssh {host}` and check the key it shows, then try again."
        ),
        Some(255) => format!(
            "couldn't connect to {host}: {last}. `ssh {host}` has to work without typing a password (use a key or an ssh agent)."
        ),
        _ => format!("{host}: {last}"),
    }
}

/// The first line of a reply. The entries follow, one per line.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Header {
    ember_remote: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    /// The server's clock.
    #[serde(default)]
    now: i64,
    /// Entries in the server's log.
    #[serde(default)]
    entries: u64,
    /// The hash of the last entry before the ones sent.
    #[serde(default)]
    at: String,
    /// The server's own reader id, to notice "this is the same computer".
    #[serde(default)]
    me: String,
}

/// Split a reply into its header and the entry lines. A login script may print
/// something first, so everything before the header is skipped.
fn parse_reply(text: &str) -> Result<(Header, Vec<Entry>), String> {
    let mut lines = text
        .lines()
        .skip_while(|l| !l.starts_with("{\"ember_remote\":"));
    let head: Header = lines
        .next()
        .and_then(|l| serde_json::from_str(l).ok())
        .ok_or("the server's answer was not understood")?;
    if head.ember_remote != 1 {
        return Err("Ember there is newer than here. Run `ember update` on this computer.".into());
    }
    if let Some(e) = &head.error {
        return Err(plain(e));
    }
    let entries = lines
        .filter(|l| !l.trim().is_empty())
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()
        .map_err(|_| "the server's answer was cut short".to_string())?;
    Ok((head, entries))
}

/// How far the server's clock is ahead (seconds). It answered at some moment
/// between `start` and `end` on our clock, so anything inside is no difference.
fn clock_skew(there: i64, start: i64, end: i64) -> i64 {
    let skew = if there < start {
        there - start
    } else {
        (there - end).max(0)
    };
    if skew.abs() <= SKEW_JITTER {
        0
    } else {
        skew
    }
}

/// Check that `entries` continue the chain after the `next` entries that ended
/// in `head`.
fn check_chain(next: u64, head: &str, entries: &[Entry]) -> bool {
    let mut last = next.checked_sub(1).map(|seq| (seq, head.to_string()));
    for e in entries {
        let want = Entry::after(
            last.as_ref().map(|(s, h)| (*s, h.as_str())),
            e.event.clone(),
        );
        if *e != want {
            return false;
        }
        last = Some((e.seq, e.hash.clone()));
    }
    true
}

/// A server's event as this computer logs it, or `None` for one that must not
/// be logged: read from yet another computer, a move between projects (it names
/// entries by their place in the server's log, and here it would take this
/// computer's own time), with a time that can't be right, or from while Ember
/// was paused here. `suffix` says where it was read. What a WSL distro read
/// over SSH keeps saying so.
pub(crate) fn adopt(
    mut e: Event,
    skew: i64,
    now: i64,
    pauses: &Pauses,
    suffix: &str,
) -> Option<Event> {
    let over_ssh = e.tool.ends_with(SSH_SUFFIX);
    if (over_ssh && suffix == SSH_SUFFIX) || e.kind.is_move() {
        return None;
    }
    let suffix = if over_ssh { SSH_SUFFIX } else { suffix };
    e.ts = e.ts.saturating_sub(skew);
    if e.ts > now + logread::FUTURE_SLACK || e.ts < now - MAX_AGE || pauses.covers(e.ts) {
        return None;
    }
    // The names come from another machine: keep them printable, and within
    // what an Ember server accepts, so one odd name can't stop every sync.
    let tool: String = base_tool(&e.tool)
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "-_.".contains(*c))
        .take(32)
        .collect();
    e.tool = format!("{tool}{suffix}");
    e.project.retain(|c| !c.is_control());
    while e.project.len() > 100 {
        e.project.pop();
    }
    if e.project.trim().is_empty() {
        e.project = "unknown".into();
    }
    Some(e)
}

/// Read everything new from one server into this computer's log. Returns how
/// many events were added. Hold the `remotes` lock.
fn pull(r: &mut Remote, quiet: bool) -> Result<u64, String> {
    r.last_try = Some(store::now());
    let result = pull_inner(r, quiet);
    r.last_error = result.as_ref().err().cloned();
    if result.is_ok() {
        r.last_pull = Some(store::now());
    }
    save_one(r)?;
    result
}

fn pull_inner(r: &mut Remote, quiet: bool) -> Result<u64, String> {
    let reader = reader_id()?;
    let dir = store::ensure_dir()?;
    let mut added = 0;
    loop {
        let start = store::now();
        let args = format!("remote send --reader {reader} --after {}", r.next);
        let reply = run_there(&r.host, &args, quiet.into())?;
        let end = store::now();
        let (head, entries) = parse_reply(&reply).map_err(|e| format!("{}: {e}", r.host))?;
        if head.at != r.head || !check_chain(r.next, &r.head, &entries) {
            return Err(format!(
                "the log on {0} was changed or replaced since it was last read, so nothing was read. To start again from now: `ember remote remove {0}`, then `ember remote add {0}`.",
                r.host
            ));
        }
        r.me = head.me;
        let Some(last) = entries.last() else {
            return Ok(added);
        };
        let (next, last_hash) = (last.seq + 1, last.hash.clone());

        let crashed = r.writing.is_some();
        let skew = r
            .writing
            .unwrap_or_else(|| clock_skew(head.now, start, end));
        if skew.abs() > MAX_SKEW {
            return Err(format!(
                "the clock on {} is {} minutes off from this computer's. Fix the wrong one, then try again.",
                r.host,
                skew.abs() / 60
            ));
        }
        // Paused since we asked: leave it all for later, when the times
        // Ember was paused are known.
        if control::load(&dir)?.paused {
            return Ok(added);
        }
        let pauses = Pauses::load(&dir)?;
        let mut events: Vec<Event> = entries
            .into_iter()
            .filter_map(|e| adopt(e.event, skew, end, &pauses, SSH_SUFFIX))
            .collect();
        if crashed {
            // The last read may have been written without being remembered.
            let key = |e: &Event| serde_json::to_string(e).expect("json");
            let have: HashSet<String> = store::load()?
                .iter()
                .filter(|e| e.event.tool.ends_with(SSH_SUFFIX))
                .map(|e| key(&e.event))
                .collect();
            events.retain(|e| !have.contains(&key(e)));
        }
        r.writing = Some(skew);
        save_one(r)?;
        let n = events.len() as u64;
        store::append_imported(events)?;
        added += n;
        r.events += n;
        r.next = next;
        r.head = last_hash;
        r.writing = None;
        save_one(r)?;
        if head.entries <= r.next {
            return Ok(added);
        }
    }
}

/// Read every server before a report, a sync or a receipt. Never asks for a
/// password and never stops the command; a problem is one line on stderr.
pub fn pull_quietly() {
    ssh_seen::look();
    let Ok(all) = load_remotes() else {
        eprintln!("ember: remotes.json can't be read, so your servers were not read");
        return;
    };
    let now = store::now();
    let paused = store::data_dir()
        .and_then(|d| control::load(&d))
        .map_or(true, |c| c.paused);
    if paused || !all.remotes.iter().any(|r| quiet_due(r, now)) {
        return;
    }
    // Another Ember reading them right now is fine: skip.
    let _ = store::locked("remotes", || {
        for mut r in load_remotes()?.remotes {
            if quiet_due(&r, store::now()) {
                if let Err(e) = pull(&mut r, true) {
                    eprintln!("ember: {e}");
                }
            }
        }
        Ok(())
    });
}

fn quiet_due(r: &Remote, now: i64) -> bool {
    let wait = if r.last_error.is_some() {
        QUIET_RETRY
    } else {
        QUIET_EVERY
    };
    r.last_try.is_none_or(|t| now - t >= wait || t > now)
}

/// Become the one that reads `host`, and put it on the list.
pub(crate) fn claim(host: &str, how: How) -> Result<(), String> {
    check_host(host)?;
    if control::load(&store::ensure_dir()?)?.paused {
        return Err("Ember is paused here. Run `ember resume` first.".into());
    }
    let reader = reader_id()?;
    store::locked("remotes", || {
        let remotes = load_remotes()?.remotes;
        if remotes.iter().any(|r| r.host == host) {
            return Err(format!(
                "{host} is already added. `ember remote pull` reads it now."
            ));
        }
        let reply = run_there(host, &format!("remote send --reader {reader} --claim"), how)?;
        let (head, _) = parse_reply(&reply).map_err(|e| format!("{host}: {e}"))?;
        if head.me == reader {
            return Err(format!(
                "{host} uses this computer's own Ember folder, so its time is already counted."
            ));
        }
        if let Some(r) = remotes.iter().find(|r| !r.me.is_empty() && r.me == head.me) {
            return Err(format!(
                "{host} is the server you already added as {}, so its time is already counted.",
                r.host
            ));
        }
        save_one(&Remote {
            host: host.into(),
            next: head.entries,
            head: head.at,
            me: head.me,
            ..Default::default()
        })
    })
}

fn add(host: &str, setup: bool) -> Result<(), String> {
    claim(host, How::Ask)?;
    ssh_seen::settled(host)?;
    println!("Added {host}. Time spent with AI agents there counts from now on.");
    if setup {
        let out = run_there(host, "setup all --write", How::Ask)?;
        for line in out.lines() {
            println!("  {host}: {}", plain(line));
        }
    } else {
        println!(
            "If you haven't yet, connect the AI tools there: run `ember setup all --write` on {host}."
        );
    }
    println!("Reports, syncs and receipts here read it first. `ember remote watch` keeps reading while you work only there.");
    Ok(())
}

pub(crate) fn remove(host: &str) -> Result<(), String> {
    store::locked("remotes", || {
        let mut all = load_remotes()?;
        let Some(i) = all.remotes.iter().position(|r| r.host == host) else {
            return Err(format!("{} is not on the list.", plain(host)));
        };
        let mut r = all.remotes.remove(i);
        // Get what is new before letting go.
        let last = pull(&mut r, false);
        let released = run_there(
            host,
            &format!("remote release --reader {}", reader_id()?),
            How::Ask,
        );
        save_remotes(&all)?;
        // Taking it off the list is a no: don't offer it again.
        let _ = ssh_seen::refuse(host);
        println!("Removed {host}. Time already counted stays.");
        if let Err(e) = last {
            println!("Its newest events could not be read: {e}");
        }
        if released.is_err() {
            println!("{host} could not be told. Run `ember remote release` there if you want it to sync on its own or be read by another computer.");
        }
        Ok(())
    })
}

/// `ember remote pull [HOST]`.
fn pull_cmd(host: Option<&str>) -> Result<(), String> {
    if control::load(&store::ensure_dir()?)?.paused {
        return Err("Ember is paused. Run `ember resume` first.".into());
    }
    store::locked("remotes", || {
        let mut all = load_remotes()?.remotes;
        if let Some(h) = host {
            all.retain(|r| r.host == h);
            if all.is_empty() {
                return Err(format!("{} is not on the list.", plain(h)));
            }
        }
        if all.is_empty() {
            println!("No servers yet. Add one with `ember remote add HOST`.");
        }
        let mut failed = false;
        for mut r in all {
            match pull(&mut r, false) {
                Ok(n) => println!("Read {n} new events from {}.", r.host),
                Err(e) => {
                    eprintln!("ember: {e}");
                    failed = true;
                }
            }
        }
        if failed {
            Err("not every server could be read".into())
        } else {
            Ok(())
        }
    })
}

/// One line per server, for `ember remote` and `ember status`.
pub fn status_lines() -> Vec<String> {
    let now = store::now();
    load_remotes()
        .unwrap_or_default()
        .remotes
        .iter()
        .map(|r| {
            let read = match r.last_pull {
                Some(t) => format!("last read {} ago", crate::cli::duration((now - t).max(0))),
                None => "not read yet".into(),
            };
            let problem = r
                .last_error
                .as_ref()
                .map(|e| format!("\n    problem: {e}"))
                .unwrap_or_default();
            format!("{}: {} events, {read}{problem}", r.host, r.events)
        })
        .collect()
}

/// Each server and what went wrong the last time it was read, for `ember doctor`.
pub fn health(dir: &Path) -> Vec<(String, Option<String>)> {
    read_json::<Remotes>(&dir.join("remotes.json"))
        .unwrap_or_default()
        .remotes
        .into_iter()
        .map(|r| (r.host, r.last_error))
        .collect()
}

fn list() -> Result<(), String> {
    load_remotes()?;
    let lines = status_lines();
    if lines.is_empty() {
        println!("No servers yet. `ember remote add HOST` counts the AI agents you run there over SSH (HOST is what you type after `ssh`).");
    }
    for l in lines {
        println!("{l}");
    }
    ssh_seen::look();
    for l in ssh_seen::list_lines(&store::data_dir()?) {
        println!("\n{l}");
    }
    Ok(())
}

/// Read every server (and sync, if signed in) every five minutes until
/// stopped, for days when nothing runs on this computer to trigger it.
fn watch() -> Result<(), String> {
    if load_remotes()?.remotes.is_empty() {
        return Err("no servers yet. Add one with `ember remote add HOST`.".into());
    }
    println!("Reading your servers every 5 minutes. Press Ctrl+C to stop.");
    loop {
        if sync::load_config().is_ok() {
            // A sync reads the servers first.
            if let Err(e) = crate::cli::run_sync(&["--quiet"]) {
                eprintln!("ember: {e}");
            }
        } else {
            pull_quietly();
        }
        std::thread::sleep(Duration::from_secs(WATCH_EVERY));
    }
}

// ------------------------------------------------------------------- pauses

/// When Ember was paused on this computer: `[from, to]`, still open without a
/// `to`. A server keeps logging during a pause here, so its events from then
/// have to be left out when they are read later. So does editor time that comes in
/// late (`relay_filter`).
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Pauses(Vec<(i64, Option<i64>)>);

impl Pauses {
    pub(crate) fn load(dir: &Path) -> Result<Pauses, String> {
        read_json(&dir.join("remote_pauses.json"))
    }

    pub(crate) fn covers(&self, ts: i64) -> bool {
        self.0
            .iter()
            .any(|(from, to)| ts >= *from && to.is_none_or(|t| ts <= t))
    }

    fn note(&mut self, paused: bool, now: i64) {
        let open = self.0.last_mut().filter(|(_, to)| to.is_none());
        match (paused, open) {
            (true, None) => self.0.push((now, None)),
            (false, Some(span)) => span.1 = Some(now),
            // Paused by an Ember that didn't write this down: leave out
            // everything up to now rather than guess.
            (false, None) => self.0.push((0, Some(now))),
            (true, Some(_)) => {}
        }
        self.0
            .retain(|(_, to)| to.is_none_or(|t| t >= now - MAX_AGE - 86_400));
    }
}

/// Remember that Ember was just paused or resumed here.
pub fn note_pause(dir: &Path, paused: bool, now: i64) -> Result<(), String> {
    let mut p = Pauses::load(dir)?;
    p.note(paused, now);
    write_json(&dir.join("remote_pauses.json"), &p)
}

/// The pauses noted here. One whose start nobody wrote down is left out: it
/// would cover all of the past.
pub(crate) fn pauses(dir: &Path) -> Vec<(i64, Option<i64>)> {
    let all = Pauses::load(dir).unwrap_or_default();
    all.0.into_iter().filter(|(from, _)| *from > 0).collect()
}

// ---------------------------------------------------------------- the server

/// On a server: who reads this log, and which entries they were given.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reader {
    #[serde(default)]
    reader: Option<String>,
    /// `[from, to)` runs of entries that were sent. They are left out if this
    /// computer syncs on its own later, so they can't count twice.
    #[serde(default)]
    sent: Vec<(u64, u64)>,
}

impl Reader {
    pub fn load() -> Result<Reader, String> {
        read_json(&store::data_dir()?.join("remote_reader.json"))
    }

    /// Whether entry `seq` is counted by the computer that read it.
    pub fn was_sent(&self, seq: u64) -> bool {
        self.sent
            .iter()
            .any(|(from, to)| (*from..*to).contains(&seq))
    }

    fn claim(&mut self, reader: &str, entries: u64) -> Result<(), String> {
        if self.reader.as_deref().is_some_and(|r| r != reader) {
            return Err("another computer already reads this server's log. Remove it there, or run `ember remote release` on the server.".into());
        }
        // The same computer again, maybe under another name for this server: what
        // comes next still belongs to the run it is reading.
        if self.reader.is_some() && !self.sent.is_empty() {
            return Ok(());
        }
        self.reader = Some(reader.into());
        self.sent.push((entries, entries));
        // Runs in which nothing was sent say nothing.
        let last = self.sent.len() - 1;
        let mut i = 0;
        self.sent.retain(|(from, to)| {
            i += 1;
            from != to || i - 1 == last
        });
        Ok(())
    }

    fn send(&mut self, reader: &str, upto: u64) -> Result<(), String> {
        if self.reader.as_deref() != Some(reader) {
            return Err("this server no longer lets this computer read its log. Run `ember remote remove` and `ember remote add` for it again.".into());
        }
        if let Some(run) = self.sent.last_mut() {
            run.1 = run.1.max(upto);
        }
        Ok(())
    }
}

/// `ember wsl join`: Ember on Windows (`id`) counts what is logged after the
/// first `entries`.
pub(crate) fn claim_log(id: &str, entries: u64) -> Result<(), String> {
    change_reader(|r| r.claim(id, entries))
}

/// The end of that: Windows counts the entries before `upto`. Doing it twice
/// changes nothing.
pub(crate) fn finish_log(id: &str, upto: u64) -> Result<(), String> {
    change_reader(|r| {
        r.reader.get_or_insert_with(|| id.into());
        r.send(id, upto)?;
        r.reader = None;
        Ok(())
    })
}

fn change_reader(f: impl FnOnce(&mut Reader) -> Result<(), String>) -> Result<(), String> {
    store::locked("remote_reader", || {
        let mut r = Reader::load()?;
        f(&mut r)?;
        write_json(&store::ensure_dir()?.join("remote_reader.json"), &r)
    })
}

/// Fails on a server that another computer reads: syncing its log too would
/// count the same time twice.
pub fn check_may_sync() -> Result<(), String> {
    if let Some(why) = crate::wsl_link::in_the_way("sign in and sync") {
        return Err(why);
    }
    if Reader::load()?.reader.is_none() {
        return Ok(());
    }
    Err("another computer reads this one's time over SSH and counts it, so this one doesn't sign in or sync (the time would count twice). To change that, run `ember remote release` here.".into())
}

/// Fails on a server that another computer reads: that computer counts the
/// time, and doesn't read moves, so a move here would do nothing.
pub fn check_may_move() -> Result<(), String> {
    if let Some(why) = crate::wsl_link::in_the_way("move time") {
        return Err(why);
    }
    if Reader::load()?.reader.is_none() {
        return Ok(());
    }
    Err("another computer reads this one's time over SSH and counts it, so move it there: run `ember move` on that computer.".into())
}

fn is_reader_id(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `ember remote send`: what the reading computer runs here over ssh.
fn send(reader: &str, after: Option<u64>) -> Result<(), String> {
    let (header, entries) = match reply(reader, after) {
        Ok(r) => r,
        Err(e) => (
            Header {
                error: Some(e),
                ..Default::default()
            },
            Vec::new(),
        ),
    };
    let header = Header {
        ember_remote: 1,
        ..header
    };
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    let mut line = |text: String| writeln!(out, "{text}").map_err(|e| e.to_string());
    line(serde_json::to_string(&header).expect("json"))?;
    for e in &entries {
        line(serde_json::to_string(e).expect("json"))?;
    }
    out.flush().map_err(|e| e.to_string())
}

/// The reply to a claim (`after` is none) or to a request for new entries.
fn reply(reader: &str, after: Option<u64>) -> Result<(Header, Vec<Entry>), String> {
    if !is_reader_id(reader) {
        return Err("bad reader id".into());
    }
    let me = reader_id()?;
    if after.is_none() && me != reader && sync::load_config().is_ok() {
        return Err("this server is signed in to Ember and sends its own time. Run `ember logout` on the server first, then add it again.".into());
    }
    crate::cli::import_local();
    let mut entries = store::load()?;
    let total = entries.len() as u64;
    let from = after.unwrap_or(total);
    if from > total {
        return Err("the log here is shorter than when it was last read. To start again from now, remove this server and add it again.".into());
    }
    let at = match from.checked_sub(1) {
        Some(i) => entries[i as usize].hash.clone(),
        None => GENESIS.to_string(),
    };
    entries.drain(..from as usize);
    entries.truncate(MAX_ENTRIES);
    if me != reader {
        change_reader(|r| match after {
            None => r.claim(reader, total),
            Some(_) => r.send(reader, from + entries.len() as u64),
        })?;
    }
    let header = Header {
        now: store::now(),
        entries: total,
        at,
        me,
        ..Default::default()
    };
    Ok((header, entries))
}

/// `ember remote release`: stop letting another computer read this log. With
/// a reader id, only if it is that computer.
fn release(reader: Option<&str>) -> Result<(), String> {
    if reader.is_none() && crate::wsl_link::release()? {
        return Ok(());
    }
    store::locked("remote_reader", || {
        let mut r = Reader::load()?;
        if r.reader.is_none() || reader.is_some_and(|x| r.reader.as_deref() != Some(x)) {
            println!("No other computer reads this one's time.");
            return Ok(());
        }
        r.reader = None;
        write_json(&store::ensure_dir()?.join("remote_reader.json"), &r)?;
        println!("Released. This computer can sync on its own; time already read from it isn't sent again.");
        Ok(())
    })
}

pub fn run(rest: &[&str]) -> Result<(), String> {
    match rest {
        [] | ["list"] => list(),
        ["add", host] => add(host, false),
        ["add", host, "--setup"] | ["add", "--setup", host] => add(host, true),
        ["add", host, "--install"] | ["add", "--install", host] => server_setup::install_cmd(host),
        ["skip", host] => {
            ssh_seen::refuse(host)?;
            println!("Ember won't ask about {host} again.");
            Ok(())
        }
        ["remove", host] => remove(host),
        ["remove", host, "--uninstall"] | ["remove", "--uninstall", host] => {
            server_setup::uninstall(host)
        }
        ["pull"] => pull_cmd(None),
        ["pull", host] => pull_cmd(Some(host)),
        ["watch"] => watch(),
        ["send", "--reader", id, "--claim"] => send(id, None),
        ["send", "--reader", id, "--after", n] => {
            send(id, Some(n.parse().map_err(|_| "--after needs a number")?))
        }
        ["release"] => release(None),
        ["release", "--reader", id] => release(Some(id)),
        _ => Err(USAGE.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ember_core::{EventKind, WSL_SUFFIX};

    fn ev(ts: i64, tool: &str) -> Event {
        Event {
            ts,
            project: "game".into(),
            tool: tool.into(),
            kind: EventKind::AgentStop,
            diff: None,
            session: None,
        }
    }

    #[test]
    fn hosts_that_look_like_flags_are_refused() {
        for bad in ["", "-oProxyCommand=x", "a b", "a\nb"] {
            assert!(check_host(bad).is_err(), "{bad:?}");
        }
        for ok in ["devbox", "me@example.com", "ssh://me@example.com:2222"] {
            assert!(check_host(ok).is_ok(), "{ok}");
        }
        let args = ssh_args("devbox", "remote send", How::Quiet);
        let at = args.iter().position(|a| a == "--").unwrap();
        assert_eq!(args[at + 1], "devbox");
        assert!(args.contains(&"BatchMode=yes".to_string()));
        assert!(!ssh_args("devbox", "x", How::Ask).contains(&"BatchMode=yes".to_string()));
        assert!(ssh_args("devbox", "x", How::Careful)
            .contains(&"StrictHostKeyChecking=yes".to_string()));
    }

    #[test]
    fn a_login_banner_before_the_reply_is_skipped() {
        let e = Entry::after(None, ev(5, "codex"));
        let text = format!(
            "Welcome!\n{{\"ember_remote\":1,\"now\":7,\"entries\":1,\"at\":\"x\"}}\n{}\n",
            serde_json::to_string(&e).unwrap()
        );
        let (head, entries) = parse_reply(&text).unwrap();
        assert_eq!((head.now, entries), (7, vec![e]));
        assert!(parse_reply("Welcome!").is_err());
        assert!(
            parse_reply("{\"ember_remote\":1}\n{\"seq\":0,").is_err(),
            "cut short"
        );
        let err = parse_reply("{\"ember_remote\":1,\"error\":\"no\\u001b[31m\"}").unwrap_err();
        assert_eq!(err, "no[31m", "no terminal codes from the server");
    }

    #[test]
    fn clocks_are_compared_with_the_time_the_call_took() {
        assert_eq!(clock_skew(105, 100, 110), 0);
        assert_eq!(clock_skew(112, 100, 110), 0, "rounding");
        assert_eq!(clock_skew(170, 100, 110), 60);
        assert_eq!(clock_skew(40, 100, 110), -60);
    }

    #[test]
    fn a_changed_or_missing_entry_breaks_the_chain() {
        let a = Entry::after(None, ev(1, "codex"));
        let b = Entry::next(Some(&a), ev(2, "codex"));
        let c = Entry::next(Some(&b), ev(3, "codex"));
        assert!(check_chain(0, GENESIS, &[a.clone(), b.clone(), c.clone()]));
        assert!(check_chain(1, &a.hash, &[b.clone(), c.clone()]));
        assert!(!check_chain(1, &a.hash, std::slice::from_ref(&c)), "a gap");
        assert!(!check_chain(1, GENESIS, std::slice::from_ref(&b)));
        let mut forged = b.clone();
        forged.event.ts = 9;
        assert!(!check_chain(1, &a.hash, &[forged, c]));
    }

    #[test]
    fn events_are_marked_corrected_and_kept_clean() {
        let now = 10_000_000;
        let none = Pauses::default();
        let e = adopt(ev(now, "claude-code"), 60, now, &none, SSH_SUFFIX).unwrap();
        assert_eq!((e.ts, e.tool.as_str()), (now - 60, "claude-code@ssh"));
        // One suffix: the last place it was read, except that SSH stays SSH.
        let named = |tool, suffix| adopt(ev(now, tool), 0, now, &none, suffix).map(|e| e.tool);
        assert_eq!(named("codex", WSL_SUFFIX).unwrap(), "codex@wsl");
        assert_eq!(named("codex@ssh", WSL_SUFFIX).unwrap(), "codex@ssh");
        assert_eq!(named("codex@wsl", SSH_SUFFIX).unwrap(), "codex@ssh");
        // Read from a third computer by the server: never passed on.
        assert!(adopt(ev(now, "codex@ssh"), 0, now, &none, SSH_SUFFIX).is_none());
        assert!(adopt(ev(now + 9_999, "codex"), 0, now, &none, SSH_SUFFIX).is_none());
        assert!(adopt(ev(now - MAX_AGE - 1, "codex"), 0, now, &none, SSH_SUFFIX).is_none());
        let mut undo = ev(now, "cli");
        undo.kind = EventKind::MoveUndone { id: 3 };
        assert!(adopt(undo, 0, now, &none, SSH_SUFFIX).is_none());
        let mut odd = ev(now, "a\u{1b}[2J b");
        odd.project = format!("\u{1b}{}", "é".repeat(90));
        let odd = adopt(odd, 0, now, &none, SSH_SUFFIX).unwrap();
        assert_eq!(odd.tool, "a2Jb@ssh");
        assert_eq!(odd.project, "é".repeat(50));
    }

    #[test]
    fn events_from_while_paused_are_left_out() {
        let mut p = Pauses::default();
        p.note(true, 1_000);
        p.note(true, 1_100);
        assert!(p.covers(5_000), "still paused");
        p.note(false, 2_000);
        assert!(!p.covers(999) && p.covers(1_000) && p.covers(2_000) && !p.covers(2_001));
        let mut unknown = Pauses::default();
        unknown.note(false, 2_000);
        assert!(unknown.covers(5) && !unknown.covers(2_001));
        p.note(true, 2_000 + 60 * 86_400);
        assert_eq!(p.0.len(), 1, "old pauses are forgotten");
    }

    #[test]
    fn one_reader_at_a_time_and_sent_entries_are_remembered() {
        let mut r = Reader::default();
        r.claim("a", 10).unwrap();
        r.claim("a", 10).unwrap();
        assert!(r.claim("b", 10).is_err());
        assert!(r.send("b", 12).is_err());
        r.send("a", 15).unwrap();
        r.send("a", 12).unwrap();
        r.reader = None;
        assert!(r.send("a", 20).is_err(), "released");
        r.claim("b", 30).unwrap();
        r.send("b", 31).unwrap();
        assert_eq!(r.sent, vec![(10, 15), (30, 31)]);
        assert!(!r.was_sent(9) && r.was_sent(14) && !r.was_sent(20) && r.was_sent(30));
    }

    #[test]
    fn failures_say_what_to_do() {
        assert!(failure("box", Some(127), "").contains("isn't installed"));
        let e = failure(
            "box",
            Some(255),
            "@ REMOTE HOST IDENTIFICATION HAS CHANGED! @\nHost key verification failed.",
        );
        assert!(e.contains("different key"), "{e}");
        let e = failure("box", Some(255), "Host key verification failed.");
        assert!(e.contains("doesn't know the key"), "{e}");
        assert!(failure("box", Some(2), "ember: x").contains("ember update"));
        let e = failure("box", Some(255), "warn\nPermission denied (publickey).\n");
        assert!(
            e.contains("Permission denied") && e.contains("ssh box"),
            "{e}"
        );
    }
}
