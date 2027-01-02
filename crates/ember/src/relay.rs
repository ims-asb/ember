// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! The small background process behind `ember wakatime on`: editor plugins send
//! to it, on this computer, and it sends the same data to the Ember server and
//! to wherever the plugins sent before (Hackatime, WakaTime, your own server).
//!
//! What a plugin sends is written to disk before it gets its answer, once for
//! each place it has to go. Each place has its own queue, oldest first, so one
//! that is down never holds up the other, and a restart loses nothing. When the
//! process isn't running at all, wakatime-cli keeps the data itself and sends it
//! later.
//!
//! Ember never gets time from while it is paused or from an excluded folder
//! (`relay_filter`). The old place gets everything.
//!
//! The key for the old place stays in the Ember folder and only ever goes to that
//! place. Plugins get a key of their own that works nowhere but here.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, value::RawValue};
use sha2::{Digest, Sha256};

use crate::relay_filter::Rules;
use crate::{activity, explain_page, store, sync, wakatime};

/// The command, and the name of its lock.
pub(crate) const COMMAND: &str = "wakatime-relay";
const STATE: &str = "wakatime-relay.json";
const QUEUE: &str = "wakatime-queue";
/// Where the plugins' paths start, as on Hackatime and on the Ember server.
pub(crate) const BASE: &str = "/api/hackatime/v1";
const HELLO: &str = "/ember-relay";

/// Below the ports systems hand out on their own, so ours is rarely taken.
const PORTS: std::ops::Range<u16> = 20_000..32_000;
const MAX_HEAD: usize = 32 * 1024;
/// What the Ember server takes at most.
const MAX_BODY: usize = 2 * 1024 * 1024;
const MAX_ANSWER: u64 = 8 * 1024 * 1024;
const MAX_CONNECTIONS: usize = 64;
/// A queue holds this much, weeks of coding, and no more.
const MAX_WAITING: usize = 20_000;
const MAX_WAITING_BYTES: u64 = 32 * 1024 * 1024;
const FIRST_WAIT: u64 = 5;
const LONGEST_WAIT: u64 = 600;
/// Longer than it takes from the lock to the first answer.
const LOCK_IS_NEW: Duration = Duration::from_secs(15);
/// Seconds between looks at the settings.
const POLL: u64 = 3;
/// How long what is left is still tried after `ember wakatime off`.
const LEFTOVER_DAYS: i64 = 30;
/// How often a request that alone fails, while later ones go through, is tried.
const MAX_ALONE: u32 = 10;

fn hold<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Where plugins sent before Ember, with the key for it.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Target {
    pub url: String,
    pub key: String,
}

impl std::fmt::Debug for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Target({}, ***)", self.host())
    }
}

impl Target {
    /// For messages. A name and password inside the address are left out.
    pub fn host(&self) -> String {
        shown_host(&self.url)
    }
}

pub(crate) fn shown_host(url: &str) -> String {
    let host = wakatime::host_of(url);
    host.rsplit('@').next().unwrap_or_default().to_string()
}

/// `wakatime-relay.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct State {
    pub port: u16,
    /// The key plugins use here. It has the form wakatime-cli insists on.
    pub key: String,
    /// The plugins' config file, as `ember wakatime on` found it.
    pub cfg: PathBuf,
    pub target: Option<Target>,
    /// When it was turned off, while something still has to be sent.
    #[serde(default)]
    pub off_at: Option<i64>,
}

impl State {
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}{BASE}", self.port)
    }

    /// Whether the plugins' config sends here.
    pub fn is_in(&self, cfg_text: &str) -> bool {
        wakatime::get(cfg_text, "api_url").as_deref() == Some(&self.url())
            && wakatime::get(cfg_text, "api_key").as_deref() == Some(&self.key)
    }
}

pub(crate) fn load(dir: &Path) -> Option<State> {
    serde_json::from_str(&std::fs::read_to_string(dir.join(STATE)).ok()?).ok()
}

/// Written beside and moved over, so the process never reads half a file.
pub(crate) fn save(dir: &Path, state: &State) -> Result<(), String> {
    let text = serde_json::to_string(state).map_err(|e| e.to_string())?;
    let new = dir.join(format!("{STATE}.new"));
    store::write_private(&new, &text)?;
    std::fs::rename(&new, dir.join(STATE)).map_err(|e| format!("cannot write {STATE}: {e}"))
}

pub(crate) fn forget(dir: &Path) {
    let _ = std::fs::remove_file(dir.join(STATE));
    let _ = std::fs::remove_dir_all(dir.join(QUEUE));
}

/// A new state with a free port and a key of the form wakatime-cli takes: a
/// random UUID (version 4).
pub(crate) fn new_state(cfg: &Path, target: Option<Target>) -> Result<State, String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|e| format!("no random numbers: {e}"))?;
    b[6] = b[6] & 0x0f | 0x40;
    b[8] = b[8] & 0x3f | 0x80;
    let h: String = b.iter().map(|b| format!("{b:02x}")).collect();
    Ok(State {
        port: free_port()?.1,
        key: [&h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..]].join("-"),
        cfg: cfg.to_path_buf(),
        target,
        off_at: None,
    })
}

fn free_port() -> Result<(TcpListener, u16), String> {
    for _ in 0..50 {
        let mut b = [0u8; 2];
        getrandom::fill(&mut b).map_err(|e| format!("no random numbers: {e}"))?;
        let port = PORTS.start + u16::from_ne_bytes(b) % (PORTS.end - PORTS.start);
        if let Ok(l) = TcpListener::bind((Ipv4Addr::LOCALHOST, port)) {
            return Ok((l, port));
        }
    }
    Err("no free port on this computer".into())
}

// ---- starting it ----

/// Whether there is anything to do: plugins send here, or something is left.
fn wanted(dir: &Path, state: &State) -> bool {
    let waiting = || {
        PLACES
            .iter()
            .any(|p| !files(&dir.join(QUEUE).join(p)).is_empty())
    };
    match state.off_at {
        Some(at) => waiting() && store::now() - at < LEFTOVER_DAYS * 86_400,
        None => std::fs::read_to_string(&state.cfg).is_ok_and(|t| state.is_in(&t)) || waiting(),
    }
}

/// Whether the background process still has work here.
pub(crate) fn is_wanted(dir: &Path) -> bool {
    load(dir).is_some_and(|s| wanted(dir, &s))
}

/// Called by every AI tool hook, at login and by the desktop app. Problems are
/// ignored: a hook must never fail over this.
pub fn start_if_wanted() {
    let Ok(dir) = store::data_dir() else { return };
    if let Some(state) = load(&dir).filter(|s| wanted(&dir, s)) {
        start(&dir, &state);
    }
}

/// Start it unless it runs. Its lock names a process, and after a crash or a
/// restart of the computer another program can have that number. So a lock that
/// isn't new counts only while something answers at the port.
fn start(dir: &Path, state: &State) {
    let lock = dir.join(format!("{COMMAND}.lock"));
    let old = std::fs::metadata(&lock)
        .and_then(|m| m.modified())
        .is_ok_and(|t| t.elapsed().is_ok_and(|e| e > LOCK_IS_NEW));
    if old {
        let at = (Ipv4Addr::LOCALHOST, state.port).into();
        match TcpStream::connect_timeout(&at, Duration::from_secs(3)) {
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
                let _ = std::fs::remove_file(&lock);
            }
            _ => {}
        }
    }
    activity::start_in_background(dir, COMMAND).map(sync::reap);
}

/// Start it now and wait until it answers.
pub(crate) fn start_and_wait(dir: &Path, state: &State) -> Result<(), String> {
    // On another port, when some program has taken this one.
    let up = || answers(&load(dir).unwrap_or_else(|| state.clone()));
    if up() {
        return Ok(());
    }
    // More than once: one from before may still be ending.
    for _ in 0..10 {
        start(dir, state);
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(50));
            if up() {
                return Ok(());
            }
        }
    }
    Err("Ember's background process for editor time did not start. Nothing was changed.".into())
}

/// The port it had if that can be used still, or else a new one.
pub(crate) fn usable_port(state: &State) -> Result<u16, String> {
    let free = TcpListener::bind((Ipv4Addr::LOCALHOST, state.port)).is_ok();
    if free || answers(state) {
        return Ok(state.port);
    }
    Ok(free_port()?.1)
}

/// Whether our own process is at that port, and not some other program.
pub(crate) fn answers(state: &State) -> bool {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .proxy(None)
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(2)))
        .build()
        .into();
    agent
        .get(format!("{}{HELLO}", state.url()))
        .header("Authorization", format!("Bearer {}", state.key))
        .call()
        .is_ok_and(|r| r.status().as_u16() == 200)
}

// ---- the queues ----

/// The folder of each queue.
const EMBER: &str = "ember";
const BEFORE: &str = "before";
const PLACES: [&str; 2] = [EMBER, BEFORE];

/// What a file in a queue starts with. A line break and the body follow, byte for
/// byte as the plugin sent it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Head {
    /// From after [`BASE`], such as `/users/current/heartbeats.bulk`.
    path: String,
    headers: Vec<(String, String)>,
    /// For a project with a key of its own in the plugins' config: that key's
    /// SHA-256. The key itself is looked up there when it is needed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project_key: Option<String>,
    /// The SHA-256 of the address it is for, in the queue of the place from before.
    /// Were that to change while something waits, it must not go to the new one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    to: Option<String>,
}

/// The waiting files of a queue and their sizes, oldest first.
fn files(dir: &Path) -> Vec<(u64, u64)> {
    let mut out: Vec<(u64, u64)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|f| {
            let n = f.file_name().to_str()?.strip_suffix(".req")?.parse().ok()?;
            Some((n, f.metadata().ok()?.len()))
        })
        .collect();
    out.sort_unstable();
    out
}

/// How a place is doing, for `ember wakatime status`. In the queue's folder.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Health {
    /// Why the last try failed. None when it went through.
    trouble: Option<String>,
    /// Requests that were given up on.
    dropped: u64,
}

struct Queue {
    dir: PathBuf,
    /// The waiting files, oldest first, and all their bytes.
    waiting: Mutex<(Vec<(u64, u64)>, u64)>,
    added: Condvar,
    health: Mutex<Health>,
}

impl Queue {
    fn open(dir: PathBuf) -> Result<Queue, String> {
        store::create_private_dir(&dir).map_err(|e| format!("cannot make a folder: {e}"))?;
        // A half-written file from a crash. Its plugin never got an answer.
        for f in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            if f.path().extension().is_some_and(|e| e == "tmp") {
                let _ = std::fs::remove_file(f.path());
            }
        }
        let list = files(&dir);
        let bytes = list.iter().map(|f| f.1).sum();
        let health = health_of(&dir);
        Ok(Queue {
            dir,
            waiting: Mutex::new((list, bytes)),
            added: Condvar::new(),
            health: Mutex::new(health),
        })
    }

    fn path(&self, n: u64) -> PathBuf {
        self.dir.join(format!("{n:020}.req"))
    }

    fn is_full(waiting: &(Vec<(u64, u64)>, u64), more: u64) -> bool {
        waiting.0.len() >= MAX_WAITING || waiting.1 + more > MAX_WAITING_BYTES
    }

    /// Keep a request on disk. When the queue is full, either refuse it or make
    /// room by dropping the oldest.
    fn add(&self, head: &Head, body: &[u8], make_room: bool) -> Result<(), String> {
        let mut data = serde_json::to_vec(head).map_err(|e| e.to_string())?;
        data.push(b'\n');
        data.extend_from_slice(body);
        let size = data.len() as u64;
        let mut waiting = hold(&self.waiting);
        while Queue::is_full(&waiting, size) {
            if !make_room || waiting.0.is_empty() {
                return Err("the queue is full".into());
            }
            let (n, bytes) = waiting.0.remove(0);
            waiting.1 -= bytes;
            let _ = std::fs::remove_file(self.path(n));
            self.note(|h| h.dropped += 1);
        }
        let n = waiting.0.last().map_or(0, |f| f.0) + 1;
        // Never a number that was used before: it would jump the queue.
        let n = n.max(u64::try_from(store::now()).unwrap_or(0) * 1_000);
        write_whole(&self.path(n), &data)?;
        waiting.0.push((n, size));
        waiting.1 += size;
        self.added.notify_all();
        Ok(())
    }

    fn list(&self) -> Vec<u64> {
        hold(&self.waiting).0.iter().map(|f| f.0).collect()
    }

    fn read(&self, n: u64) -> Option<(Head, Vec<u8>)> {
        let data = std::fs::read(self.path(n)).ok()?;
        let end = data.iter().position(|b| *b == b'\n')?;
        Some((
            serde_json::from_slice(&data[..end]).ok()?,
            data[end + 1..].to_vec(),
        ))
    }

    fn remove(&self, n: u64) {
        let mut waiting = hold(&self.waiting);
        if let Some(i) = waiting.0.iter().position(|f| f.0 == n) {
            let (_, bytes) = waiting.0.remove(i);
            waiting.1 -= bytes;
        }
        let _ = std::fs::remove_file(self.path(n));
    }

    /// Put a smaller body in the place of the one that was partly taken.
    fn shrink(&self, n: u64, head: &Head, body: &[u8]) {
        let Ok(mut data) = serde_json::to_vec(head) else {
            return;
        };
        data.push(b'\n');
        data.extend_from_slice(body);
        let mut waiting = hold(&self.waiting);
        if write_whole(&self.path(n), &data).is_ok() {
            if let Some(i) = waiting.0.iter().position(|f| f.0 == n) {
                let old = std::mem::replace(&mut waiting.0[i].1, data.len() as u64);
                waiting.1 = waiting.1 - old + data.len() as u64;
            }
        }
    }

    fn note(&self, change: impl FnOnce(&mut Health)) {
        let mut health = hold(&self.health);
        let was = health.clone();
        change(&mut health);
        if *health != was {
            if let Ok(text) = serde_json::to_string(&*health) {
                let _ = store::write_private(&self.dir.join("health.json"), &text);
            }
        }
    }
}

fn health_of(dir: &Path) -> Health {
    std::fs::read_to_string(dir.join("health.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// On the disk itself before this returns, under its name only once complete.
fn write_whole(path: &Path, data: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension("tmp");
    let write = || -> std::io::Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut f = options.open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)?;
        #[cfg(unix)]
        if let Some(dir) = path.parent() {
            std::fs::File::open(dir)?.sync_all()?;
        }
        Ok(())
    };
    write().map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("cannot write to the queue: {e}")
    })
}

// ---- sending ----

/// What became of one try.
#[derive(Debug, PartialEq)]
enum Sent {
    /// Taken.
    Yes,
    /// Taken but for these heartbeats, which the place had trouble with itself.
    Partly(Vec<u8>),
    /// Refused for good: sending it again can't help.
    Refused(String),
    /// Not now. The place may be down, or it doesn't take the key.
    Later {
        why: String,
        wait: Option<u64>,
        /// It answered with an error that may be about this request alone. True:
        /// one that can last for good, so it is given up on in the end.
        alone: Option<bool>,
    },
}

fn later(why: String) -> Sent {
    Sent::Later {
        why,
        wait: None,
        alone: None,
    }
}

fn agent(timeout: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        // Never followed: the key would go along to wherever it points.
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(timeout)))
        .build()
        .into()
}

struct Answer {
    status: u16,
    kind: String,
    wait: Option<u64>,
    body: Vec<u8>,
}

/// One request to `url`. The error names no address: it could hold a secret.
fn call(
    method: &str,
    url: &str,
    auth: &str,
    headers: &[(String, String)],
    body: &[u8],
    timeout: u64,
) -> Result<Answer, String> {
    let mut req = ureq::http::Request::builder()
        .method(method)
        .uri(url)
        .header("Authorization", auth);
    for (name, value) in headers {
        req = req.header(name, value);
    }
    let unsent = |_| "could not be asked: its address looks wrong".to_string();
    let agent = agent(timeout);
    let sent = if body.is_empty() && method != "POST" {
        agent.run(req.body(()).map_err(unsent)?)
    } else {
        agent.run(req.body(body).map_err(unsent)?)
    };
    let mut res = sent.map_err(|_| "could not be reached".to_string())?;
    let header = |n: &str| Some(res.headers().get(n)?.to_str().ok()?.trim().to_string());
    let (kind, wait) = (
        header("content-type").unwrap_or_default(),
        header("retry-after").and_then(|v| v.parse().ok()),
    );
    let status = res.status().as_u16();
    let body = res
        .body_mut()
        .with_config()
        .limit(MAX_ANSWER)
        .read_to_vec()
        .map_err(|_| "stopped in the middle of its answer".to_string())?;
    Ok(Answer {
        status,
        kind,
        wait,
        body,
    })
}

/// Send one waiting request to `base` and judge the answer.
fn deliver(base: &str, auth: &str, head: &Head, body: &[u8]) -> Sent {
    let url = format!("{base}{}", head.path);
    let host = shown_host(base);
    let a = match call("POST", &url, auth, &head.headers, body, 30) {
        Ok(a) => a,
        Err(why) => return later(format!("{host} {why}")),
    };
    let said = format!("{host} said {}", a.status);
    match a.status {
        // A sign-in page of a public Wi-Fi also says 200, but not in JSON.
        200..=299 => match serde_json::from_slice::<serde_json::Value>(&a.body) {
            Ok(v) => match not_taken(&v, body) {
                None => Sent::Yes,
                Some((rest, false)) => Sent::Partly(rest),
                Some((_, true)) => Sent::Later {
                    why: format!("{host} took none of it"),
                    wait: a.wait,
                    alone: Some(true),
                },
            },
            Err(_) => later(format!("{host} did not answer like a WakaTime server")),
        },
        401 | 403 => Sent::Later {
            why: format!("{said}: it doesn't take the key"),
            wait: a.wait,
            // Kept: the key may be put right.
            alone: Some(false),
        },
        400 | 413 | 422 => Sent::Refused(said),
        s => Sent::Later {
            why: said,
            wait: a.wait,
            alone: (s >= 500).then_some(true),
        },
    }
}

/// The heartbeats of a bulk request that got a "try later" of their own, each as
/// it was sent, and whether that is all of them. wakatime-cli sends those again too.
fn not_taken(answer: &serde_json::Value, body: &[u8]) -> Option<(Vec<u8>, bool)> {
    let results = answer["responses"].as_array()?;
    let items: Vec<&RawValue> = serde_json::from_slice(body).ok()?;
    let again: Vec<&str> = items
        .iter()
        .zip(results)
        .filter(|(_, r)| matches!(r[1].as_u64(), Some(429 | 500..=599)))
        .map(|(i, _)| i.get())
        .collect();
    (!again.is_empty()).then(|| {
        let rest = format!("[{}]", again.join(",")).into_bytes();
        (rest, again.len() == items.len())
    })
}

/// How long to wait after `fails` failed tries in a row.
fn pause_after(fails: u32, asked: Option<u64>) -> u64 {
    let ours = (FIRST_WAIT << fails.saturating_sub(1).min(10)).min(LONGEST_WAIT);
    ours.max(asked.unwrap_or(0).min(3_600))
}

/// Requests that failed while later ones went through, and how often.
type Alone = HashMap<u64, u32>;

/// A request failed though the place takes others. In the end it is given up on,
/// if it can fail like that for good.
fn failed_alone(queue: &Queue, alone: &mut Alone, n: u64, for_good: bool) {
    let tries = alone.entry(n).or_default();
    *tries += 1;
    if for_good && *tries >= MAX_ALONE {
        alone.remove(&n);
        queue.remove(n);
        queue.note(|h| h.dropped += 1);
    }
}

/// Send what waits, oldest first. Stops at the first that has to wait and gives
/// how long the place asked for.
///
/// One request a place always fails on must not stop all others for good. So
/// after a few tries in a row that ended in an error of its own, the next request
/// gets one try. Only if that goes through was it the request, not the place.
fn drain(
    queue: &Queue,
    fails: u32,
    alone: &mut Alone,
    send: &dyn Fn(&Head, &[u8]) -> Sent,
) -> Result<(), Option<u64>> {
    let mut stuck: Option<(u64, Option<u64>, bool)> = None;
    for n in queue.list() {
        let Some((head, body)) = queue.read(n) else {
            // Gone, or damaged on disk.
            queue.remove(n);
            queue.note(|h| h.dropped += 1);
            continue;
        };
        let result = send(&head, &body);
        if matches!(result, Sent::Yes | Sent::Partly(_) | Sent::Refused(_)) {
            queue.note(|h| h.trouble = None);
            if let Some((s, _, for_good)) = stuck.take() {
                failed_alone(queue, alone, s, for_good);
            }
        }
        match result {
            Sent::Yes => queue.remove(n),
            Sent::Refused(_) => {
                queue.remove(n);
                queue.note(|h| h.dropped += 1);
            }
            Sent::Partly(rest) => {
                queue.shrink(n, &head, &rest);
                failed_alone(queue, alone, n, true);
            }
            Sent::Later {
                why,
                wait,
                alone: may,
            } => {
                queue.note(|h| h.trouble = Some(why));
                match may {
                    Some(g) if stuck.is_none() && (fails >= 3 || alone.contains_key(&n)) => {
                        stuck = Some((n, wait, g));
                    }
                    _ => return Err(wait),
                }
            }
        }
    }
    match stuck {
        Some((_, wait, _)) => Err(wait),
        None if queue.list().iter().any(|n| alone.contains_key(n)) => Err(None),
        None => Ok(()),
    }
}

/// Keep sending one queue until `stop`.
fn send_forever(queue: &Queue, stop: &AtomicBool, send: &dyn Fn(&Head, &[u8]) -> Sent) {
    let (mut fails, mut alone, mut next) = (0u32, Alone::new(), Instant::now());
    while !stop.load(Ordering::Relaxed) {
        {
            let waiting = hold(&queue.waiting);
            let wait = next.saturating_duration_since(Instant::now());
            if waiting.0.is_empty() || !wait.is_zero() {
                // Woken now and then, to see `stop`.
                let wait = if wait.is_zero() { Duration::MAX } else { wait };
                let _ = queue
                    .added
                    .wait_timeout(waiting, wait.min(Duration::from_secs(POLL)));
                continue;
            }
        }
        match drain(queue, fails, &mut alone, send) {
            Ok(()) => fails = 0,
            Err(asked) => {
                fails = fails.saturating_add(1);
                next = Instant::now() + Duration::from_secs(pause_after(fails, asked));
            }
        }
    }
}

// ---- the plugins' side ----

struct Request {
    method: String,
    /// From after [`BASE`].
    path: String,
    query: Vec<String>,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// The key it came with, in one of the ways WakaTime takes one.
    fn key(&self) -> Option<String> {
        if let Some(auth) = self.header("authorization") {
            let (kind, value) = auth.trim().split_once(' ')?;
            return match kind.to_ascii_lowercase().as_str() {
                "bearer" => Some(value.trim().to_string()),
                "basic" => {
                    let text = String::from_utf8(from_base64(value.trim())?).ok()?;
                    Some(text.split(':').next()?.to_string())
                }
                _ => None,
            };
        }
        let q = self.query.iter().find_map(|q| q.strip_prefix("api_key="))?;
        Some(q.to_string())
    }

    /// The path to pass on: with its query, without the key.
    fn onward(&self) -> String {
        let query: Vec<&str> = self
            .query
            .iter()
            .map(String::as_str)
            .filter(|q| !q.starts_with("api_key="))
            .collect();
        if query.is_empty() {
            self.path.clone()
        } else {
            format!("{}?{}", self.path, query.join("&"))
        }
    }

    /// The headers to pass on: all but the key and what belongs to this one
    /// connection.
    fn onward_headers(&self) -> Vec<(String, String)> {
        const NOT: [&str; 13] = [
            "authorization",
            "proxy-authorization",
            "cookie",
            "host",
            "content-length",
            "connection",
            "proxy-connection",
            "keep-alive",
            "te",
            "trailer",
            "upgrade",
            "expect",
            // Asked for by our own client, which also undoes it.
            "accept-encoding",
        ];
        let keep = |h: &&(String, String)| !NOT.contains(&h.0.to_ascii_lowercase().as_str());
        self.headers.iter().filter(keep).cloned().collect()
    }
}

fn from_base64(text: &str) -> Option<Vec<u8>> {
    let (mut out, mut bits, mut n) = (Vec::new(), 0u32, 0);
    for c in text.trim_end_matches('=').bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        bits = bits << 6 | u32::from(v);
        n += 6;
        if n >= 8 {
            n -= 8;
            out.push((bits >> n) as u8);
        }
    }
    Some(out)
}

/// Read one request. The error is the status to answer with.
fn read_request(conn: &mut TcpStream) -> Result<Request, u16> {
    let end = Instant::now() + Duration::from_secs(20);
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut more = |buf: &mut Vec<u8>| match conn.read(&mut chunk) {
        Ok(n) if n > 0 && Instant::now() < end => {
            buf.extend_from_slice(&chunk[..n]);
            Ok(())
        }
        _ => Err(400u16),
    };
    let head_end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if buf.len() > MAX_HEAD {
            return Err(431);
        }
        more(&mut buf)?;
    };
    let head = std::str::from_utf8(&buf[..head_end]).map_err(|_| 400u16)?;
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split(' ');
    let (Some(method), Some(target)) = (first.next(), first.next()) else {
        return Err(400);
    };
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let path = path.strip_prefix(BASE).ok_or(404u16)?.to_string();
    let method = method.to_string();
    let query = query.split('&').filter(|q| !q.is_empty());
    let query: Vec<String> = query.map(str::to_string).collect();
    let mut headers = Vec::new();
    for line in lines {
        let (name, value) = line.split_once(':').ok_or(400u16)?;
        headers.push((name.to_string(), value.trim().to_string()));
    }
    let mut req = Request {
        method,
        path,
        query,
        headers,
        body: Vec::new(),
    };
    if req.header("transfer-encoding").is_some() {
        return Err(411);
    }
    let want: usize = match req.header("content-length") {
        Some(v) => v.parse().map_err(|_| 400u16)?,
        None => 0,
    };
    if want > MAX_BODY {
        return Err(413);
    }
    let mut body = buf.split_off(head_end + 4);
    if body.len() < want && req.header("expect").is_some() {
        let mut out = &*conn;
        let _ = out.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
    }
    while body.len() < want {
        let n = conn.read(&mut chunk).unwrap_or(0);
        if n == 0 || Instant::now() > end {
            return Err(400);
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(want);
    req.body = body;
    Ok(req)
}

fn answer(status: u16, body: serde_json::Value) -> Answer {
    Answer {
        status,
        kind: "application/json".into(),
        wait: (status == 503).then_some(LONGEST_WAIT),
        body: body.to_string().into_bytes(),
    }
}

fn write_answer(conn: &mut TcpStream, a: &Answer) {
    let kind: String = a.kind.chars().filter(|c| !c.is_control()).collect();
    let wait = a
        .wait
        .map_or(String::new(), |w| format!("Retry-After: {w}\r\n"));
    let head = format!(
        "HTTP/1.1 {} -\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n{wait}Connection: close\r\n\r\n",
        a.status,
        a.body.len()
    );
    let _ = conn.write_all(head.as_bytes());
    let _ = conn.write_all(&a.body);
    let _ = conn.shutdown(std::net::Shutdown::Write);
}

pub(crate) fn sha(text: &str) -> String {
    let d = Sha256::digest(text.as_bytes());
    d.iter().map(|b| format!("{b:02x}")).collect()
}

/// `/users/ID/heartbeats` or `/users/ID/heartbeats.bulk`; true for the latter.
fn heartbeats(path: &str) -> Option<bool> {
    let (id, rest) = path.strip_prefix("/users/")?.split_once('/')?;
    match rest {
        "heartbeats" if !id.is_empty() => Some(false),
        "heartbeats.bulk" if !id.is_empty() => Some(true),
        _ => None,
    }
}

struct Relay {
    data: PathBuf,
    state: Mutex<State>,
    ember: Queue,
    before: Queue,
    open: AtomicUsize,
}

impl Relay {
    fn new(data: &Path, state: State) -> Result<Relay, String> {
        let queues = data.join(QUEUE);
        Ok(Relay {
            data: data.to_path_buf(),
            state: Mutex::new(state),
            ember: Queue::open(queues.join(EMBER))?,
            before: Queue::open(queues.join(BEFORE))?,
            open: AtomicUsize::new(0),
        })
    }

    fn state(&self) -> State {
        hold(&self.state).clone()
    }

    fn signed_in(&self) -> bool {
        self.data.join("config.json").exists()
    }

    /// The Ember server and the key for it.
    fn ember_at(&self) -> Option<(String, String)> {
        let text = std::fs::read_to_string(self.data.join("config.json")).ok()?;
        let c: sync::Config = serde_json::from_str(&text).ok()?;
        Some((wakatime::api_url(&c.server), format!("Bearer {}", c.token)))
    }

    /// The place from before and the key for it, the project's own if it has one.
    fn before_at(&self, project_key: Option<&str>) -> Option<(String, String)> {
        let state = self.state();
        let target = state.target?;
        let key = match project_key {
            None => target.key,
            Some(hash) => {
                let cfg = std::fs::read_to_string(&state.cfg).unwrap_or_default();
                // Gone from there since: wakatime-cli would use the main one too.
                wakatime::project_keys(&cfg)
                    .into_iter()
                    .find(|k| sha(k) == hash)
                    .unwrap_or(target.key)
            }
        };
        // As wakatime-cli writes it.
        let auth = format!("Basic {}", explain_page::base64(key.as_bytes()));
        Some((target.url, auth))
    }

    /// What was queued before a pause waits until it is over. What waits from a
    /// folder that was excluded meanwhile is left out: it holds file paths.
    fn send_ember(&self, head: &Head, body: &[u8]) -> Sent {
        let rules = match Rules::load(&self.data) {
            Ok(r) if r.paused() => return later("Ember is paused".into()),
            Ok(r) => r,
            Err(_) => return later("Ember's pause settings can't be read".into()),
        };
        let Some(body) = rules.allowed(body) else {
            return Sent::Yes;
        };
        match self.ember_at() {
            Some((base, auth)) => deliver(&base, &auth, head, &body),
            // Being written this very moment.
            None if self.signed_in() => later("Ember's settings could not be read".into()),
            None => Sent::Refused("signed out of Ember".into()),
        }
    }

    fn send_before(&self, head: &Head, body: &[u8]) -> Sent {
        match self.before_at(head.project_key.as_deref()) {
            Some((base, auth)) if head.to == Some(sha(&base)) => deliver(&base, &auth, head, body),
            _ => Sent::Refused("the place it was for has changed".into()),
        }
    }

    /// Whose key a request came with: Ok(None) for the main one, Ok(hash) for a
    /// project's own.
    fn check_key(&self, req: &Request) -> Result<Option<String>, ()> {
        let state = self.state();
        let key = req.key().filter(|k| !k.is_empty()).ok_or(())?;
        let hash = sha(&key);
        // Hashes, so the time this takes says nothing about the key.
        if hash == sha(&state.key) {
            return Ok(None);
        }
        // Some plugins send the key they keep themselves.
        if state.target.as_ref().is_some_and(|t| hash == sha(&t.key)) {
            return Ok(None);
        }
        let cfg = std::fs::read_to_string(&state.cfg).unwrap_or_default();
        if wakatime::project_keys(&cfg).iter().any(|k| sha(k) == hash) {
            return Ok(Some(hash));
        }
        Err(())
    }

    fn handle(&self, req: &Request) -> Answer {
        let Ok(project_key) = self.check_key(req) else {
            return answer(
                401,
                json!({"error": "this is not the key Ember gave the plugins"}),
            );
        };
        if req.path == HELLO {
            return answer(200, json!({"ember": "relay"}));
        }
        if req.method == "POST" {
            if let Some(bulk) = heartbeats(&req.path) {
                return self.take(req, bulk, project_key);
            }
        }
        self.pass_now(req, project_key.as_deref())
    }

    /// Queue heartbeats for both places, and answer as a WakaTime server does.
    fn take(&self, req: &Request, bulk: bool, project_key: Option<String>) -> Answer {
        let count = match req.header("content-encoding") {
            // Packed: passed on as it is, and nothing to count in an answer.
            Some(_) => None,
            None => match serde_json::from_slice::<serde_json::Value>(&req.body) {
                Ok(serde_json::Value::Array(a)) => Some(a.len()),
                Ok(serde_json::Value::Object(_)) if !bulk => Some(1),
                _ => return answer(400, json!({"error": "not a heartbeat"})),
            },
        };
        if count == Some(0) {
            return answer(201, json!({"responses": []}));
        }
        let mut head = Head {
            path: req.onward(),
            headers: req.onward_headers(),
            project_key: None,
            to: None,
        };
        let target = self.state().target;
        if count.is_none() && target.is_none() {
            return answer(415, json!({"error": "send it unpacked"}));
        }
        // A packed body can't be looked into, and the Ember server takes none.
        let for_ember = match Rules::load(&self.data) {
            Ok(r) if count.is_some() && !r.paused() => r.allowed(&req.body),
            _ => None,
        };
        if for_ember.is_some() && !self.signed_in() && target.is_none() {
            // Taken, it would be lost. The plugin keeps it until there is a place.
            return answer(503, json!({"error": "you are signed out of Ember"}));
        }
        // Ember first: it ignores a heartbeat it already has, so when the second
        // write fails and the plugin sends this again, nothing counts twice.
        let mut kept = Ok(());
        if let Some(body) = for_ember.filter(|_| self.signed_in()) {
            kept = self.ember.add(&head, &body, true);
        }
        if let Some(target) = target {
            head.project_key = project_key;
            head.to = Some(sha(&target.url));
            kept = kept.and_then(|()| self.before.add(&head, &req.body, false));
        }
        if let Err(e) = kept {
            // wakatime-cli keeps what isn't taken, and tries again later.
            return answer(
                503,
                json!({"error": format!("Ember can't take this now: {e}")}),
            );
        }
        let one = |i: usize| json!({"data": {"id": format!("ember-{i}")}});
        if bulk {
            let all: Vec<_> = (0..count.unwrap_or(0))
                .map(|i| json!([one(i), 201]))
                .collect();
            answer(201, json!({"responses": all}))
        } else {
            answer(202, one(0))
        }
    }

    /// Everything else is asked right away, where it was asked before. Only the
    /// time in the status bar can come from Ember, when there was no such place or
    /// it doesn't answer. Nothing else is ever asked of Ember: it has no answer, and
    /// such a request can hold a file path.
    fn pass_now(&self, req: &Request, project_key: Option<&str>) -> Answer {
        let ember = || self.ember_at();
        let before = || self.before_at(project_key);
        let status_bar = req.method == "GET" && req.path.ends_with("/statusbar/today");
        let places = [before(), ember().filter(|_| status_bar)];
        let mut last = match places {
            [None, None] => answer(404, json!({"error": "not found"})),
            _ => answer(502, json!({"error": "no answer"})),
        };
        for (base, auth) in places.into_iter().flatten() {
            let url = format!("{base}{}", req.onward());
            match call(
                &req.method,
                &url,
                &auth,
                &req.onward_headers(),
                &req.body,
                10,
            ) {
                Ok(a) if (200..300).contains(&a.status) => return a,
                Ok(a) => last = a,
                Err(_) => {}
            }
        }
        last
    }

    fn serve(&self, mut conn: TcpStream) {
        let _ = conn.set_read_timeout(Some(Duration::from_secs(10)));
        let _ = conn.set_write_timeout(Some(Duration::from_secs(10)));
        let a = match read_request(&mut conn) {
            Ok(req) => self.handle(&req),
            Err(status) => answer(status, json!({"error": "bad request"})),
        };
        write_answer(&mut conn, &a);
        // What is unread when a connection closes can cost the plugin its answer.
        let mut rest = [0u8; 8192];
        let end = Instant::now() + Duration::from_secs(10);
        while conn.read(&mut rest).is_ok_and(|n| n > 0) && Instant::now() < end {}
    }
}

/// Take connections until the process ends.
fn listen(relay: &Arc<Relay>, listener: TcpListener) {
    let relay = Arc::clone(relay);
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(conn) = conn else {
                std::thread::sleep(Duration::from_millis(100));
                continue;
            };
            if relay.open.fetch_add(1, Ordering::Relaxed) >= MAX_CONNECTIONS {
                relay.open.fetch_sub(1, Ordering::Relaxed);
                continue;
            }
            let relay = Arc::clone(&relay);
            std::thread::spawn(move || {
                relay.serve(conn);
                relay.open.fetch_sub(1, Ordering::Relaxed);
            });
        }
    });
}

fn send_both(relay: &Arc<Relay>, stop: &Arc<AtomicBool>) -> Vec<std::thread::JoinHandle<()>> {
    let run = |ember: bool| {
        let (relay, stop) = (Arc::clone(relay), Arc::clone(stop));
        std::thread::spawn(move || {
            if ember {
                send_forever(&relay.ember, &stop, &|h, b| relay.send_ember(h, b));
            } else {
                send_forever(&relay.before, &stop, &|h, b| relay.send_before(h, b));
            }
        })
    };
    vec![run(true), run(false)]
}

/// Our port, or another when some program has taken it: then the plugins' config
/// is told the new one.
fn bind(dir: &Path, state: &mut State) -> Result<Option<TcpListener>, String> {
    for _ in 0..30 {
        if let Ok(l) = TcpListener::bind((Ipv4Addr::LOCALHOST, state.port)) {
            return Ok(Some(l));
        }
        if answers(state) {
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let (listener, port) = free_port()?;
    let was = state.clone();
    state.port = port;
    save(dir, state)?;
    wakatime::moved(dir, &was, state)?;
    Ok(Some(listener))
}

/// `ember wakatime-relay`: started by Ember, not by people. A second one gives up.
pub fn run() -> Result<(), String> {
    let dir = store::ensure_dir()?;
    // Asked now: after an update, Linux calls the old program "ember (deleted)".
    let exe = PathBuf::from(store::self_path());
    let updated = store::locked(COMMAND, || work(&dir, &exe))?;
    if updated {
        activity::start_exe_in_background(&exe.to_string_lossy(), &dir, COMMAND);
    }
    Ok(())
}

/// Until nothing is wanted any more. True when Ember was updated meanwhile and
/// the new version should go on.
fn work(dir: &Path, exe: &Path) -> Result<bool, String> {
    let Some(mut state) = load(dir) else {
        return Ok(false);
    };
    let Some(listener) = bind(dir, &mut state)? else {
        return Ok(false);
    };
    let port = state.port;
    let relay = Arc::new(Relay::new(dir, state)?);
    let stop = Arc::new(AtomicBool::new(false));
    listen(&relay, listener);
    let senders = send_both(&relay, &stop);
    let version = |p: &Path| {
        std::fs::metadata(p)
            .ok()
            .map(|m| (m.len(), m.modified().ok()))
    };
    let started_as = version(exe);
    let (mut idle, mut updated) = (0, false);
    let mut looked = Instant::now();
    // A minute with nothing to do: a plugin that read its settings a moment ago
    // can still send.
    while idle < 60 {
        std::thread::sleep(Duration::from_secs(POLL));
        // Turned off, or off and on again since.
        let Some(now) = load(dir).filter(|s| s.port == port) else {
            break;
        };
        idle = if wanted(dir, &now) { 0 } else { idle + POLL };
        *hold(&relay.state) = now;
        if looked.elapsed() > Duration::from_secs(60) {
            looked = Instant::now();
            let v = version(exe);
            if v.is_some() && v != started_as {
                updated = true;
                break;
            }
        }
    }
    // A request under way is finished, so it isn't sent again by the next one.
    stop.store(true, Ordering::Relaxed);
    for s in senders {
        let _ = s.join();
    }
    if !updated && load(dir).is_some_and(|s| s.off_at.is_some() && !wanted(dir, &s)) {
        forget(dir);
        wakatime::drop_startup_entry(dir);
    }
    Ok(updated)
}

// ---- telling you ----

/// Lines on what waits and why, for `ember wakatime status`.
pub(crate) fn waiting_lines(dir: &Path, state: &State, server: Option<&str>) -> Vec<String> {
    let mut out = Vec::new();
    for place in PLACES {
        let name = match place {
            EMBER => server.map(shown_host),
            _ => state.target.as_ref().map(Target::host),
        };
        let Some(name) = name else { continue };
        let folder = dir.join(QUEUE).join(place);
        let (n, health) = (files(&folder).len(), health_of(&folder));
        if n > 0 {
            let why = health.trouble.map_or(String::new(), |t| format!(" ({t})"));
            let s = if n == 1 { "" } else { "s" };
            out.push(format!(
                "Waiting for {name}: {n} request{s}{why}. Ember keeps trying."
            ));
        }
        if health.dropped > 0 {
            out.push(format!(
                "Not taken by {name}, given up on: {}",
                health.dropped
            ));
        }
    }
    out
}

#[cfg(test)]
#[path = "relay_tests.rs"]
mod tests;
