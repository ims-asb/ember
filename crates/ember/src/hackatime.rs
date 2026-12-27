// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Read your own Hackatime totals on this computer, with the key already in
//! your WakaTime config. The key goes to Hackatime and nowhere else: not to
//! the Ember server, not into a URL, not into an error message.
//!
//! Numbers read here are reported by this computer and not checked by Ember.
//! They are never added to any Ember total.
//!
//! `ember auto on hackatime` asks a newer server to read Hackatime itself and
//! make one total with no minute counted twice. Then nothing is read or sent
//! from here. Reading here is what's left for servers that can't do that.

use std::fmt;
use std::io::BufRead;
use std::path::Path;
use std::time::Duration;

use ember_core::pushed::is_pushed;
use serde::{Deserialize, Serialize};

use crate::sync::Config;
use crate::{control, preview, store, sync, wakatime};

const SUFFIX: &str = "/api/hackatime/v1";
const STATS_OFF_BODY: &str = "user has disabled public stats";
const MAX_RANGE_DAYS: i64 = 366;
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

/// Where to read Hackatime and with which key.
#[derive(Clone)]
pub struct Source {
    pub api_url: String,
    key: String,
    /// The settings came from Ember's backup because `wakatime on` is active.
    pub from_backup: bool,
}

impl fmt::Debug for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Source")
            .field("api_url", &self.api_url)
            .field("key", &"***")
            .field("from_backup", &self.from_backup)
            .finish()
    }
}

impl Source {
    pub fn host(&self) -> String {
        wakatime::host_of(&self.api_url)
    }

    #[cfg(test)]
    pub(crate) fn for_test(api_url: &str, key: &str) -> Source {
        Source {
            api_url: api_url.to_string(),
            key: key.to_string(),
            from_backup: false,
        }
    }
}

/// One project's seconds on one UTC day, as Hackatime counts them.
#[derive(Debug, Clone, PartialEq)]
pub struct Day {
    pub date: String,
    pub project: String,
    pub secs: i64,
}

/// A Hackatime failure. The text never holds the key.
#[derive(Debug, Clone, PartialEq)]
pub struct HtError {
    pub msg: String,
    /// Seconds from a 429's `Retry-After`.
    pub retry_after: Option<u64>,
}

impl HtError {
    pub(crate) fn new(msg: impl Into<String>) -> HtError {
        HtError {
            msg: msg.into(),
            retry_after: None,
        }
    }
}

impl fmt::Display for HtError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.msg)
    }
}

fn err(msg: impl Into<String>) -> HtError {
    HtError::new(msg)
}

fn clean_key(key: &str) -> bool {
    !key.is_empty() && !key.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// All the rules for finding a Hackatime key, with no file or network access.
/// Returns `None` when there is nothing safe to use.
pub fn source_from(
    cfg_text: Option<&str>,
    backup_text: Option<&str>,
    cfg: Option<&Config>,
) -> Option<Source> {
    let text = cfg_text.unwrap_or("");
    let set = |k: &str| wakatime::get(text, k).is_some_and(|v| !v.is_empty());
    if set("import_cfg") || set("api_key_vault_cmd") {
        return None;
    }
    let mut url = wakatime::get(text, "api_url").filter(|v| !v.is_empty())?;
    let mut key = wakatime::get(text, "api_key").unwrap_or_default();
    let mut from_backup = false;
    let backup: serde_json::Value = backup_text
        .and_then(|t| serde_json::from_str(t).ok())
        .unwrap_or_default();
    let server = cfg.map(|c| wakatime::api_url(&c.server));
    if backup["relay"] == url.as_str() || server.as_deref() == Some(url.trim_end_matches('/')) {
        // `ember wakatime on` is active: the real settings are in the backup.
        let old = |k: &str| backup[k].as_str().map(str::to_string);
        url = old("api_url").filter(|u| !u.is_empty())?;
        key = old("api_key").unwrap_or_default();
        from_backup = true;
    }
    let url = url.trim_end_matches('/').to_string();
    let host = wakatime::host_of(&url);
    if !url.starts_with("https://") || !url.ends_with(SUFFIX) || host.is_empty() {
        return None;
    }
    if host.contains('@') || host.chars().any(char::is_whitespace) {
        return None;
    }
    if !clean_key(&key) {
        return None;
    }
    if let Some(c) = cfg {
        if host == wakatime::host_of(&c.server) || key == c.token {
            return None;
        }
    }
    Some(Source {
        api_url: url,
        key,
        from_backup,
    })
}

/// Look for a Hackatime key on this computer. Makes no network call.
pub fn source(cfg: Option<&Config>) -> Option<Source> {
    if std::env::var_os("WAKATIME_API_KEY").is_some_and(|v| !v.is_empty()) {
        return None;
    }
    let path = wakatime::cfg_path().ok()?;
    let text = std::fs::read_to_string(&path).ok();
    let backup = crate::store::data_dir()
        .ok()
        .and_then(|d| std::fs::read_to_string(d.join(wakatime::BACKUP)).ok());
    source_from(text.as_deref(), backup.as_deref(), cfg)
}

/// Where the settings were found, for messages. Never the key.
pub fn where_found(src: &Source) -> String {
    if src.from_backup {
        "in Ember's backup, wakatime-backup.json".to_string()
    } else {
        match wakatime::cfg_path() {
            Ok(p) => format!("in {}", p.display()),
            Err(_) => "in your WakaTime config".to_string(),
        }
    }
}

/// Remove control characters and cut to `max` bytes on a character boundary.
fn tidy(s: &str, max: usize) -> String {
    let t: String = s.chars().filter(|c| !c.is_control()).collect();
    let t = t.trim();
    let mut end = t.len().min(max);
    while !t.is_char_boundary(end) {
        end -= 1;
    }
    t[..end].to_string()
}

struct Reply {
    status: u16,
    body: String,
    retry_after: Option<u64>,
}

fn http(
    url: &str,
    key: Option<&str>,
    body: Option<&serde_json::Value>,
    timeout: Duration,
) -> Result<Reply, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(timeout))
        .max_redirects(0)
        .build()
        .into();
    let auth = key.map(|k| format!("Bearer {k}"));
    let sent = match body {
        None => {
            let mut req = agent.get(url);
            if let Some(a) = auth {
                req = req.header("Authorization", a);
            }
            req.call()
        }
        Some(body) => {
            let mut req = agent.post(url);
            if let Some(a) = auth {
                req = req.header("Authorization", a);
            }
            req.send_json(body)
        }
    };
    let mut res = sent.map_err(|e| e.to_string())?;
    let status = res.status().as_u16();
    let retry_after = res
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok());
    let body = res.body_mut().read_to_string().unwrap_or_default();
    Ok(Reply {
        status,
        body,
        retry_after,
    })
}

fn redact(text: &str, key: &str) -> String {
    if key.is_empty() {
        text.to_string()
    } else {
        text.replace(key, "***")
    }
}

fn failure(src: &Source, r: &Reply) -> HtError {
    let json_err = serde_json::from_str::<serde_json::Value>(&r.body)
        .ok()
        .and_then(|v| v["error"].as_str().map(|e| tidy(&redact(e, &src.key), 200)));
    let msg = match r.status {
        401 | 403 => format!(
            "Hackatime said {}: the key in {} was not accepted",
            r.status,
            where_found(src)
        ),
        429 => "Hackatime said 429: too many requests, will wait".to_string(),
        s => match json_err {
            Some(e) if !e.is_empty() => format!("Hackatime said {s}: {e}"),
            _ => format!("Hackatime said {s}"),
        },
    };
    HtError {
        msg: redact(&msg, &src.key),
        retry_after: if r.status == 429 { r.retry_after } else { None },
    }
}

fn send(src: &Source, url: &str, timeout: Duration) -> Result<Reply, HtError> {
    exchange(src, url, None, timeout)
}

/// Ask Hackatime with the person's own key: a POST of `body`, or a GET without
/// one. `path` starts after the host, and the answer has to be JSON.
pub(crate) fn ask(
    src: &Source,
    path: &str,
    body: Option<&serde_json::Value>,
    timeout: Duration,
) -> Result<serde_json::Value, HtError> {
    let base = src.api_url.strip_suffix(SUFFIX).unwrap_or(&src.api_url);
    let r = exchange(src, &format!("{base}{path}"), body, timeout)?;
    serde_json::from_str(&r.body)
        .map_err(|_| err(format!("{} did not answer like Hackatime", src.host())))
}

fn exchange(
    src: &Source,
    url: &str,
    body: Option<&serde_json::Value>,
    timeout: Duration,
) -> Result<Reply, HtError> {
    let r = http(url, Some(&src.key), body, timeout).map_err(|e| {
        err(redact(
            &format!("could not reach {}: {}", src.host(), tidy(&e, 200)),
            &src.key,
        ))
    })?;
    if (300..400).contains(&r.status) {
        return Err(err(format!(
            "Hackatime at {} answered with a redirect; not following it",
            src.host()
        )));
    }
    if !(200..300).contains(&r.status) {
        return Err(failure(src, &r));
    }
    Ok(r)
}

/// Hackatime's numeric user id. Nothing is shown or sent before this works:
/// it turns away an Ember address left in the config, which has no
/// `users/current` route.
pub fn account(src: &Source, timeout: Duration) -> Result<String, HtError> {
    let r = send(src, &format!("{}/users/current", src.api_url), timeout)?;
    let v: serde_json::Value = serde_json::from_str(&r.body)
        .map_err(|_| err(format!("{} did not answer like Hackatime", src.host())))?;
    match v["data"]["id"].as_str() {
        Some(id) if (1..=20).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit()) => {
            Ok(id.to_string())
        }
        _ => Err(err(format!("{} did not answer like Hackatime", src.host()))),
    }
}

/// Days since 1970-01-01 for `YYYY-MM-DD`.
fn day_number(date: &str) -> Option<i64> {
    let b = date.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let y: i64 = date.get(0..4)?.parse().ok()?;
    let m: i64 = date.get(5..7)?.parse().ok()?;
    let d: i64 = date.get(8..10)?.parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

/// Daily project totals from `start` to `end` (both `YYYY-MM-DD`, UTC days).
pub fn fetch_days(
    src: &Source,
    start: &str,
    end: &str,
    timeout: Duration,
) -> Result<Vec<Day>, HtError> {
    let (Some(a), Some(b)) = (day_number(start), day_number(end)) else {
        return Err(err("bad date"));
    };
    if b < a || b - a + 1 > MAX_RANGE_DAYS {
        return Err(err("Hackatime reads at most 366 days at a time"));
    }
    let url = format!(
        "{}/users/current/summaries?start={start}&end={end}&timezone=UTC",
        src.api_url
    );
    let r = send(src, &url, timeout)?;
    let v: serde_json::Value = serde_json::from_str(&r.body)
        .map_err(|_| err(format!("{} did not answer like Hackatime", src.host())))?;
    let mut out: Vec<Day> = Vec::new();
    for d in v["data"].as_array().into_iter().flatten() {
        let Some(date) = d["range"]["date"]
            .as_str()
            .filter(|s| day_number(s).is_some())
        else {
            continue;
        };
        for p in d["projects"].as_array().into_iter().flatten() {
            let (Some(name), Some(secs)) = (p["name"].as_str(), p["total_seconds"].as_f64()) else {
                continue;
            };
            let name = tidy(name, 100);
            if name.is_empty() || !secs.is_finite() || secs < 1.0 {
                continue;
            }
            let secs = secs as i64;
            match out.iter_mut().find(|x| x.date == date && x.project == name) {
                Some(x) => x.secs += secs,
                None => out.push(Day {
                    date: date.to_string(),
                    project: name,
                    secs,
                }),
            }
        }
    }
    Ok(out)
}

/// Whether the person turned public stats off on Hackatime. Asked with no key,
/// because with the person's own key Hackatime answers 200 either way.
pub fn public_stats_off(src: &Source, id: &str, timeout: Duration) -> Option<bool> {
    let base = src.api_url.strip_suffix(SUFFIX)?;
    let url = format!("{base}/api/v1/users/{id}/stats");
    let r = http(&url, None, None, timeout).ok()?;
    match r.status {
        200 => Some(false),
        403 => {
            let said = serde_json::from_str::<serde_json::Value>(&r.body)
                .ok()
                .and_then(|v| v["error"].as_str().map(String::from));
            (said.as_deref() == Some(STATS_OFF_BODY)).then_some(true)
        }
        _ => None,
    }
}

fn hours_minutes(secs: i64) -> String {
    format!("{}h {}m", secs / 3600, secs % 3600 / 60)
}

/// The extra lines for `ember wakatime status`. `None` when no key was found.
pub fn status_lines(cfg: Option<&Config>) -> Option<String> {
    let src = source(cfg)?;
    Some(status_text(&src, DEFAULT_TIMEOUT))
}

fn status_text(src: &Source, timeout: Duration) -> String {
    let first = format!(
        "Hackatime: key found for {} ({})",
        src.host(),
        where_found(src)
    );
    if let Err(e) = account(src, timeout) {
        return format!("{first}\nHackatime: {e}");
    }
    let today = ember_core::day::utc_date(crate::store::now());
    match fetch_days(src, &today, &today, timeout) {
        Ok(days) => {
            let secs: i64 = days.iter().map(|d| d.secs).sum();
            format!(
                "{first}\nToday (UTC) on Hackatime: {}, as Hackatime counts it (read just now, not sent to Ember)",
                hours_minutes(secs)
            )
        }
        Err(e) => format!("{first}\nHackatime: {e}"),
    }
}

// ---- `ember auto`: the switch, the state, and the sync step ----

/// Seconds between two reads of Hackatime.
const READ_EVERY: i64 = 600;
/// Seconds between two checks of Hackatime's public stats setting.
const STATS_EVERY: i64 = 86_400;
const STATE_FILE: &str = "hackatime.json";
/// History goes back no further than this day.
const HISTORY_FLOOR: &str = "2020-01-01";
/// Server rows per upload, and uploads per sync run.
const CHUNK_ROWS: usize = 400;
const MAX_PUTS_PER_RUN: usize = 8;

/// What the background sync remembers about Hackatime. The key is never here.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct State {
    #[serde(default)]
    pub last_read: Option<i64>,
    #[serde(default)]
    pub last_error: Option<String>,
    #[serde(default)]
    pub account: Option<String>,
    #[serde(default)]
    pub stats_checked: Option<i64>,
    #[serde(default)]
    pub stats_off: Option<bool>,
    #[serde(default)]
    pub retry_until: Option<i64>,
    /// The server still has to be told to forget the totals.
    #[serde(default)]
    pub delete_pending: bool,
    /// Totals were deleted because public stats are off.
    #[serde(default)]
    pub deleted_for_stats: bool,
    /// The oldest day of history already sent (history is sent newest first).
    #[serde(default)]
    pub history_oldest: Option<String>,
    #[serde(default)]
    pub history_done: bool,
    /// The server reads Hackatime itself and adds it to the total.
    #[serde(default)]
    pub total: bool,
    /// The total came by itself, not by `ember auto on hackatime`.
    #[serde(default)]
    pub by_default: bool,
    /// It was turned off again because a folder was excluded.
    #[serde(default)]
    pub off_for_excluded: bool,
    /// The pauses the server already has.
    #[serde(default)]
    pub pauses_sent: Vec<sync::Pause>,
}

pub fn load_state(dir: &Path) -> State {
    std::fs::read_to_string(dir.join(STATE_FILE))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn save_state(dir: &Path, st: &State) {
    if let Ok(text) = serde_json::to_string_pretty(st) {
        let _ = store::write_private(&dir.join(STATE_FILE), &text);
    }
}

pub(crate) fn ago(now: i64, then: i64) -> String {
    let m = ((now - then).max(0) + 30) / 60;
    if m < 1 {
        "just now".into()
    } else {
        format!("{m} min ago")
    }
}

/// Make the server forget all it has from Hackatime.
fn forget(cfg: &Config) -> Result<(), String> {
    sync::delete_external(cfg)?;
    sync::hackatime_total_off(cfg)
}

/// You have this long to say no after you were told.
const DEFAULT_AFTER: i64 = 86_400;
const DEFAULT_RETRY: i64 = 6 * 3_600;

fn due_by_default(c: &control::Control, now: i64) -> bool {
    !c.paused && may_start(c) && c.hackatime_told.is_some_and(|t| now - t >= DEFAULT_AFTER)
}

/// Whether the total may still come by itself. Not while a folder is excluded:
/// the server can't leave out its time on Hackatime, because the list of
/// excluded folders never leaves this computer.
fn may_start(c: &control::Control) -> bool {
    c.hackatime.is_none() && c.excluded.is_empty()
}

/// Turn the one total on for someone who was told and didn't say no. Says
/// whether it is on by default, not by a choice made on another computer.
fn total_by_default(cfg: &Config, dir: &Path) -> Result<bool, String> {
    let said = sync::hackatime_total(cfg)?.ok_or("this server can't read Hackatime")?;
    let names = said["names"]
        .as_bool()
        .ok_or("this server can't hide Hackatime project names yet")?;
    // They may have said no, or excluded a folder, while the server was asked.
    if !may_start(&control::load(dir)?) {
        return Err("you chose meanwhile".into());
    }
    if said["on"] == false {
        sync::hackatime_total_on(cfg, false)?;
    }
    control::set_hackatime(dir, true)?;
    Ok(!names)
}

/// Bring the server's list of pauses up to date. What failed is sent with the
/// next sync.
fn send_pauses(cfg: &Config, dir: &Path, st: &mut State) -> Result<(), String> {
    let now = crate::remote::pauses(dir);
    if now.is_empty() || now == st.pauses_sent {
        return Ok(());
    }
    sync::hackatime_pauses(cfg, &now)?;
    st.pauses_sent = now;
    save_state(dir, st);
    Ok(())
}

/// Right after `ember pause` or `ember resume`: the Hackatime part of the total
/// stops with everything else. Returns what to say if the server wasn't told.
pub fn pause_changed(cfg: Option<&Config>, dir: &Path) -> Option<String> {
    let mut st = load_state(dir);
    if !st.total || control::load(dir).ok()?.hackatime != Some(true) {
        return None;
    }
    send_pauses(cfg?, dir, &mut st).err().map(|_| {
        "Couldn't reach the server. Until the next sync, your total may still add Hackatime \
         time from the pause."
            .into()
    })
}

/// Right after a folder was excluded. A total that came by itself stops, since
/// the server can't leave the folder's time out of it. One you turned on stays.
pub fn folder_excluded(cfg: Option<&Config>, dir: &Path) -> Option<String> {
    let st = load_state(dir);
    if !st.total || control::load(dir).ok()?.hackatime != Some(true) {
        return None;
    }
    if !st.by_default {
        return Some(
            "Your total still adds what Hackatime has for it, because you turned that on. \
             To stop: ember auto off hackatime"
                .into(),
        );
    }
    if let Err(e) = auto_off(cfg, dir) {
        return Some(format!("The Hackatime total is still on: {e}"));
    }
    let st = State {
        off_for_excluded: true,
        ..load_state(dir)
    };
    save_state(dir, &st);
    let when = if st.delete_pending {
        "goes off with the next sync (the server didn't answer)"
    } else {
        "is now off too"
    };
    Some(format!(
        "The Hackatime part of your total {when}: Ember's server can't leave out one \
         folder. To have it anyway: ember auto on hackatime"
    ))
}

/// Whether someone still has to be told that the one total comes by itself.
pub fn must_tell(c: &control::Control, signed_in: bool) -> bool {
    signed_in && may_start(c) && c.hackatime_told.is_none()
}

/// Say it once, at a terminal. It starts a day later.
pub fn tell() {
    use std::io::IsTerminal;
    if !std::io::stdout().is_terminal() {
        return;
    }
    let (Ok(cfg), Ok(dir)) = (sync::load_config(), store::ensure_dir()) else {
        return;
    };
    if !control::load(&dir).is_ok_and(|c| must_tell(&c, true)) {
        return;
    }
    println!(
        "\nNew: one total with Hackatime. From tomorrow, {}",
        total_facts(&wakatime::host_of(&cfg.server), false)
    );
    if let Err(e) = control::set_hackatime_told(&dir, store::now()) {
        eprintln!("ember: {e}");
    }
}

/// The desktop app's answer to the same notice.
pub fn told(ok: bool) -> Result<(), String> {
    let dir = store::ensure_dir()?;
    if ok {
        control::set_hackatime_told(&dir, store::now())
    } else {
        auto_off(sync::load_config().ok().as_ref(), &dir).map(|_| ())
    }
}

/// At each sync, after the sync itself worked. Never fails and never slows
/// anything: a Hackatime problem is written down for `ember auto` to show.
pub fn sync_step(
    cfg: &Config,
    dir: &Path,
    now: i64,
    timeout: Duration,
    find: impl Fn(&Config) -> Option<Source>,
) {
    let mut st = load_state(dir);
    if st.delete_pending {
        if forget(cfg).is_ok() {
            st.delete_pending = false;
            save_state(dir, &st);
        }
        return;
    }
    let Ok(mut c) = control::load(dir) else {
        return;
    };
    if due_by_default(&c, now) && !st.total && st.retry_until.is_none_or(|t| now >= t) {
        match total_by_default(cfg, dir) {
            Ok(by_default) => {
                st = State {
                    total: true,
                    by_default,
                    ..State::default()
                };
                save_state(dir, &st);
            }
            // Asked again later: the server may be old, or not answer now.
            Err(e) => {
                st.last_error = Some(e);
                st.retry_until = Some(now + DEFAULT_RETRY);
                save_state(dir, &st);
            }
        }
        c = control::load(dir).unwrap_or(c);
    }
    if c.hackatime == Some(true) && st.total {
        // Also here, for a folder excluded or a pause noted without network.
        if st.by_default && !c.excluded.is_empty() {
            folder_excluded(Some(cfg), dir);
        } else if let Err(e) = send_pauses(cfg, dir, &mut st) {
            st.last_error = Some(e);
            save_state(dir, &st);
        }
        return;
    }
    if c.hackatime != Some(true) || c.paused {
        return;
    }
    if st.last_read.is_some_and(|t| now - t < READ_EVERY) || st.retry_until.is_some_and(|t| now < t)
    {
        return;
    }
    let Some(src) = find(cfg) else { return };
    st.last_read = Some(now);
    let account = match st.account.clone() {
        Some(a) => a,
        None => match account(&src, timeout) {
            Ok(a) => {
                st.account = Some(a.clone());
                a
            }
            Err(e) => {
                st.last_error = Some(e.msg);
                save_state(dir, &st);
                return;
            }
        },
    };
    if st.stats_checked.is_none_or(|t| now - t >= STATS_EVERY) {
        if let Some(off) = public_stats_off(&src, &account, timeout) {
            st.stats_off = Some(off);
            st.stats_checked = Some(now);
        }
    }
    if st.stats_off == Some(true) {
        // History starts again when public stats are back on.
        st.history_oldest = None;
        st.history_done = false;
        if !st.deleted_for_stats {
            match sync::delete_external(cfg) {
                Ok(()) => st.deleted_for_stats = true,
                Err(e) => st.last_error = Some(e),
            }
        }
        save_state(dir, &st);
        return;
    }
    st.deleted_for_stats = false;
    let today = ember_core::day::utc_date(now);
    let yesterday = ember_core::day::utc_date(now - 86_400);
    let days = match fetch_days(&src, &yesterday, &today, timeout) {
        Ok(d) => d,
        Err(e) => {
            st.retry_until = e.retry_after.map(|s| now + s as i64);
            st.last_error = Some(e.msg);
            save_state(dir, &st);
            return;
        }
    };
    let rows: Vec<_> = days
        .iter()
        .filter(|d| !is_pushed(&d.project))
        .filter(|d| !c.excluded.iter().any(|x| x.project == d.project))
        .map(|d| serde_json::json!({"date": d.date, "project": d.project, "secs": d.secs}))
        .collect();
    let payload = serde_json::json!({
        "account": account, "from": yesterday, "to": today, "days": rows,
    });
    match sync::put_external(cfg, &payload) {
        Ok(()) => {
            st.last_error = None;
            st.retry_until = None;
        }
        Err(e) => {
            st.last_error = Some(e);
            save_state(dir, &st);
            return;
        }
    }
    if !st.history_done {
        history_step(cfg, &src, &mut st, &account, &c, now, timeout);
    }
    save_state(dir, &st);
}

/// `date` moved by `n` days.
fn shift(date: &str, n: i64) -> Option<String> {
    Some(ember_core::day::utc_date((day_number(date)? + n) * 86_400))
}

/// One window of history, newest first, in uploads of at most 400 rows that
/// touch end to end (so every day in the window is inside exactly one upload,
/// and the server's window replace also clears days with no rows). Progress is
/// kept per upload, and a run sends at most 8.
fn history_step(
    cfg: &Config,
    src: &Source,
    st: &mut State,
    account: &str,
    c: &control::Control,
    now: i64,
    timeout: Duration,
) {
    let today = ember_core::day::utc_date(now);
    let end = match &st.history_oldest {
        None => today,
        Some(o) => shift(o, -1).unwrap_or_default(),
    };
    if end.as_str() < HISTORY_FLOOR {
        st.history_done = true;
        return;
    }
    let start = shift(&end, -(MAX_RANGE_DAYS - 1))
        .filter(|s| s.as_str() > HISTORY_FLOOR)
        .unwrap_or_else(|| HISTORY_FLOOR.to_string());
    let days = match fetch_days(src, &start, &end, timeout * 3) {
        Ok(d) => d,
        Err(e) => {
            st.retry_until = e.retry_after.map(|s| now + s as i64);
            st.last_error = Some(e.msg);
            return;
        }
    };
    // Rows by day, newest day first.
    let mut by_day: std::collections::BTreeMap<String, Vec<&Day>> = Default::default();
    for d in days
        .iter()
        .filter(|d| !is_pushed(&d.project))
        .filter(|d| !c.excluded.iter().any(|x| x.project == d.project))
    {
        by_day.entry(d.date.clone()).or_default().push(d);
    }
    let mut chunks: Vec<(String, String, Vec<&Day>)> = Vec::new(); // (from, to, rows)
    let mut to = end.clone();
    let mut rows: Vec<&Day> = Vec::new();
    for (date, mut day_rows) in by_day.into_iter().rev() {
        day_rows.sort_by_key(|d| std::cmp::Reverse(d.secs));
        day_rows.truncate(CHUNK_ROWS);
        if !rows.is_empty() && rows.len() + day_rows.len() > CHUNK_ROWS {
            // This chunk ends just after the day that does not fit.
            let from = shift(&date, 1).unwrap_or(date.clone());
            chunks.push((from.clone(), to.clone(), std::mem::take(&mut rows)));
            to = shift(&from, -1).unwrap_or_default();
        }
        rows.extend(day_rows);
    }
    chunks.push((start.clone(), to, rows));
    for (i, (from, to, rows)) in chunks.into_iter().enumerate() {
        if i >= MAX_PUTS_PER_RUN {
            return;
        }
        let payload = serde_json::json!({
            "account": account, "from": from, "to": to,
            "days": rows.iter().map(|d| serde_json::json!({
                "date": d.date, "project": d.project, "secs": d.secs
            })).collect::<Vec<_>>(),
        });
        match sync::put_external(cfg, &payload) {
            Ok(()) => st.history_oldest = Some(from),
            Err(e) => {
                st.last_error = Some(e);
                return;
            }
        }
    }
    if start == HISTORY_FLOOR {
        st.history_done = true;
    }
}

/// One line for `ember status`.
pub fn status_line(dir: &Path, c: &control::Control, cfg: Option<&Config>) -> String {
    let st = load_state(dir);
    let now = store::now();
    match c.hackatime {
        Some(true) if st.total => "Hackatime: on, in one total with Ember".into(),
        Some(true) if st.stats_off == Some(true) => {
            "Hackatime: on, not sent: Hackatime public stats off".into()
        }
        Some(true) => match (&st.last_error, st.last_read) {
            (Some(e), _) => format!("Hackatime: on, last read failed: {e}"),
            (None, Some(t)) => format!("Hackatime: on, last read {}", ago(now, t)),
            (None, None) => "Hackatime: on, not read yet".into(),
        },
        _ => match source(cfg) {
            _ if starts(c).is_some() => starts(c).unwrap_or_default(),
            _ if st.off_for_excluded => format!("Hackatime: {OFF_FOR_EXCLUDED}"),
            Some(_) if c.hackatime.is_none() => {
                "Hackatime: key found, off. Turn on: ember auto on hackatime".into()
            }
            Some(_) => "Hackatime: off".into(),
            None => "Hackatime: not found".into(),
        },
    }
}

const OFF_FOR_EXCLUDED: &str =
    "off, because a folder is excluded. To have it anyway: ember auto on hackatime";

/// Told about it, and not on yet.
fn starts(c: &control::Control) -> Option<String> {
    (may_start(c) && c.hackatime_told.is_some()).then(|| {
        "Hackatime: joins your total within a day or so. To stop that: ember auto off hackatime"
            .into()
    })
}

/// `ember auto`, `ember auto on hackatime`, `ember auto off hackatime`.
pub fn auto_run(rest: &[&str]) -> Result<(), String> {
    use std::io::IsTerminal;
    let mut words: Vec<&str> = rest.to_vec();
    let yes = words.contains(&"--yes");
    words.retain(|w| *w != "--yes");
    let dir = store::data_dir()?;
    let cfg = sync::load_config().ok();
    match words.as_slice() {
        [] => {
            let total = match &cfg {
                Some(c) if load_state(&dir).total => Some(sync::hackatime_total(c)),
                _ => None,
            };
            print!("{}", auto_list(&dir, cfg.as_ref(), store::now(), total));
            Ok(())
        }
        ["on", "hackatime"] => {
            let cfg = cfg.ok_or("not logged in yet: run `ember login` first")?;
            store::ensure_dir()?;
            let stdin = std::io::stdin();
            let mut out = std::io::stdout();
            if sync::hackatime_total(&cfg)?.is_some() {
                let tty = stdin.is_terminal();
                return total_on(&cfg, &dir, yes, tty, &mut stdin.lock(), &mut out);
            }
            let src = source(Some(&cfg)).ok_or("no Hackatime key found on this computer")?;
            auto_on(
                &cfg,
                &src,
                &dir,
                yes,
                stdin.is_terminal(),
                &mut stdin.lock(),
                &mut out,
                DEFAULT_TIMEOUT,
                store::now(),
            )
        }
        ["off", "hackatime"] => {
            println!("{}", auto_off(cfg.as_ref(), &dir)?);
            Ok(())
        }
        _ => Err(
            "usage: ember auto [on|off activity|hackatime|hand-coding|hand-edits|servers] [--yes]"
                .into(),
        ),
    }
}

/// What the server said about its reading, in plain words.
fn total_words(said: &Result<Option<serde_json::Value>, String>) -> String {
    let v = match said {
        Err(e) => return format!("on    in one total with Ember. Could not ask the server: {e}"),
        Ok(None) => return "on    but this server no longer reads Hackatime".into(),
        Ok(Some(v)) => v,
    };
    if v["on"] == false {
        return "off   turned off from another computer. Turn on: ember auto on hackatime".into();
    }
    let how = match v["status"].as_str().unwrap_or("") {
        "ok" => "Ember adds the Hackatime time it didn't see",
        "waiting" => "not read yet, it takes a few minutes",
        "private" => "nothing added: your Hackatime public stats are off",
        "not_found" => "nothing added: no Hackatime account has your Slack id",
        "banned" => "nothing added: Hackatime banned your account",
        "shared" => "nothing added: another Ember account has your Slack id",
        "no_slack_id" => "nothing added: sign in with Hack Club first",
        _ => "Hackatime didn't answer, Ember tries again soon",
    };
    let some = if v["partial"] == true {
        " (some time was left out: too much to check)"
    } else {
        ""
    };
    format!("on    in one total with Ember: {how}{some}")
}

fn auto_list(
    dir: &Path,
    cfg: Option<&Config>,
    now: i64,
    total: Option<Result<Option<serde_json::Value>, String>>,
) -> String {
    let c = control::load(dir).unwrap_or_default();
    let st = load_state(dir);
    let src = source(cfg);
    let mut out = String::new();
    let host = src.as_ref().map(Source::host).unwrap_or_default();
    let line = match (c.hackatime, &src) {
        (Some(true), _) if total.is_some() => total.as_ref().map(total_words).unwrap_or_default(),
        (Some(true), _) if st.stats_off == Some(true) => {
            "on    not sent: Hackatime public stats off".to_string()
        }
        (Some(true), _) if st.last_error.is_some() => {
            format!(
                "on    last read failed: {}",
                st.last_error.clone().unwrap_or_default()
            )
        }
        (Some(true), _) => {
            let history = match (&st.history_oldest, st.history_done) {
                (_, true) => ", history done".to_string(),
                (Some(o), false) => format!(", history: back to {o}, in progress"),
                (None, false) => ", history: starting".to_string(),
            };
            match st.last_read {
                Some(t) => format!(
                    "on    reading daily totals from {host}, last read {}{history}",
                    ago(now, t)
                ),
                None => format!("on    reading daily totals from {host}, not read yet{history}"),
            }
        }
        _ if starts(&c).is_some() => {
            "off   joins your total within a day or so. To stop that: ember auto off hackatime"
                .to_string()
        }
        _ if st.off_for_excluded => OFF_FOR_EXCLUDED.replacen("off, ", "off   ", 1),
        (_, Some(_)) => format!("off   key found for {host}. Turn on: ember auto on hackatime"),
        (_, None) => "not found  no Hackatime key on this computer".to_string(),
    };
    out.push_str(&format!("hackatime   {line}\n"));
    if src.as_ref().is_some_and(|s| s.from_backup) {
        if let Some(line) = wakatime::line(cfg) {
            out.push_str(&format!("{line}\n"));
        }
    }
    out.push_str(&crate::hackatime_send::auto_line(dir, now));
    out.push_str(&crate::activity::auto_line(dir));
    out.push_str(&crate::handedits::auto_line(dir));
    out.push_str(&crate::ssh_seen::auto_line(dir));
    out.push_str("Turn one off:  ember auto off NAME\n");
    out
}

fn total_consent(server_host: &str) -> String {
    format!(
        "Ember can add your Hackatime time to your Ember total, so code you type by\n\
         hand counts too.\n\
         \n\
         If you turn this on, {}",
        total_facts(server_host, true)
    )
}

/// `names`: whether project names only Hackatime has will show.
fn total_facts(server_host: &str, names: bool) -> String {
    let who_sees = if names {
        "Anyone can see on your profile: your Hackatime hours per project. To hide\n\
         a project's name: ember private on NAME (`ember exclude` doesn't hide it).\n"
    } else {
        "Anyone can see on your profile: your Hackatime hours. Projects that only\n\
         Hackatime has show as \"Private project\", until you choose to show their\n\
         names: ember auto on hackatime\n"
    };
    format!(
        "{server_host} will:\n\
         \x20 ask Hackatime for your public time, by your Slack id, now and then\n\
         \x20   (the last year, then what is new)\n\
         \x20 add only the time Ember didn't see. No minute is counted twice\n\
         \x20 leave out what Hackatime calls AI coding, and time while Ember is paused\n\
         \x20   (it is told when you pause and resume)\n\
         \x20 show your Ember and Hackatime hours, and the sum, on your profile and\n\
         \x20   to programs that ask for both\n\
         \n\
         It will not:\n\
         \x20 use or send your Hackatime key\n\
         \x20 change anything in Hackatime or in your editor\n\
         \x20 count Hackatime hours as verified, or put them on leaderboards\n\
         \n\
         {who_sees}\
         Your Hackatime public stats must be on.\n\
         \n\
         Turn off: ember auto off hackatime (also deletes it from {server_host})\n"
    )
}

fn total_on(
    cfg: &Config,
    dir: &Path,
    yes: bool,
    tty: bool,
    input: &mut dyn BufRead,
    out: &mut dyn std::io::Write,
) -> Result<(), String> {
    can_ask(yes, tty)?;
    if !agreed(
        &total_consent(&wakatime::host_of(&cfg.server)),
        yes,
        input,
        out,
    ) {
        return Ok(());
    }
    sync::hackatime_total_on(cfg, true)?;
    control::set_hackatime(dir, true)?;
    let mut st = State {
        total: true,
        ..State::default()
    };
    save_state(dir, &st);
    // The next sync tries again.
    let _ = send_pauses(cfg, dir, &mut st);
    let _ = writeln!(
        out,
        "On. Your profile shows one total in a few minutes. See how it went: ember auto"
    );
    Ok(())
}

pub(crate) fn can_ask(yes: bool, tty: bool) -> Result<(), String> {
    if yes || tty {
        return Ok(());
    }
    Err(
        "not turned on: there is no terminal to ask you, and --yes was not given.\n\
         Run it in a terminal, or add --yes to turn it on without being asked."
            .into(),
    )
}

/// Show what will happen and ask. Only a clear yes counts.
pub(crate) fn agreed(
    text: &str,
    yes: bool,
    input: &mut dyn BufRead,
    out: &mut dyn std::io::Write,
) -> bool {
    let _ = write!(out, "{text}");
    if yes {
        return true;
    }
    let _ = write!(out, "Turn on? [y/N] ");
    let _ = out.flush();
    let mut answer = String::new();
    if input.read_line(&mut answer).is_err() || !preview::is_yes(&answer) {
        let _ = writeln!(out, "Not turned on.");
        return false;
    }
    true
}

fn consent_text(hackatime_host: &str, server_host: &str) -> String {
    format!(
        "Ember found a Hackatime key on this computer ({hackatime_host}).\n\
         \n\
         If you turn this on, Ember will:\n\
         \x20 ask Hackatime for your daily totals per project, using that key:\n\
         \x20   all past days back to 2020, then the last two days at each sync\n\
         \x20 send to {server_host}: each day, project name and seconds,\n\
         \x20   and your Hackatime user number\n\
         \x20 show them on your profile as \"From Hackatime\", marked as reported\n\
         \x20   by your computer and not checked by Ember\n\
         \n\
         It will not:\n\
         \x20 send your Hackatime key anywhere but Hackatime\n\
         \x20 change anything in Hackatime or in your editor\n\
         \x20 add Hackatime time to any Ember total\n\
         \n\
         Anyone can see on your profile: your Hackatime hours per project.\n\
         A project you made private in Ember stays hidden only if Hackatime uses\n\
         the exact same name.\n\
         Deleted from {server_host} while your Hackatime public stats are off (checked once a day).\n\
         Kept on {server_host} until you turn this off or delete your account.\n\
         \n\
         Turn off: ember auto off hackatime (also deletes them from {server_host})\n"
    )
}

#[allow(clippy::too_many_arguments)]
fn auto_on(
    cfg: &Config,
    src: &Source,
    dir: &Path,
    yes: bool,
    tty: bool,
    input: &mut dyn BufRead,
    out: &mut dyn std::io::Write,
    timeout: Duration,
    now: i64,
) -> Result<(), String> {
    can_ask(yes, tty)?;
    let id = account(src, timeout).map_err(|e| e.msg)?;
    match public_stats_off(src, &id, timeout) {
        Some(true) => return Err("Hackatime public stats: off. Not turned on.".into()),
        None => return Err("Hackatime public stats: could not check. Not turned on.".into()),
        Some(false) => {}
    }
    let text = consent_text(&src.host(), &wakatime::host_of(&cfg.server));
    if !agreed(&text, yes, input, out) {
        return Ok(());
    }
    control::set_hackatime(dir, true)?;
    save_state(
        dir,
        &State {
            account: Some(id),
            stats_off: Some(false),
            stats_checked: Some(now),
            ..State::default()
        },
    );
    let _ = writeln!(out, "On. Ember reads your Hackatime totals at each sync.");
    if src.from_backup {
        if let Some(line) = wakatime::line(Some(cfg)) {
            let _ = writeln!(out, "{line}");
        }
    }
    Ok(())
}

fn auto_off(cfg: Option<&Config>, dir: &Path) -> Result<String, String> {
    control::set_hackatime(dir, false)?;
    let Some(cfg) = cfg else {
        let _ = std::fs::remove_file(dir.join(STATE_FILE));
        return Ok("Off.".into());
    };
    let host = wakatime::host_of(&cfg.server);
    match forget(cfg) {
        Ok(()) => {
            let _ = std::fs::remove_file(dir.join(STATE_FILE));
            Ok(format!("Off. Hackatime totals deleted from {host}."))
        }
        Err(_) => {
            save_state(
                dir,
                &State {
                    delete_pending: true,
                    ..State::default()
                },
            );
            Ok(format!(
                "Off. Not deleted from {host} yet. Run again: ember auto off hackatime"
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::tests::fake_server_seq;

    const KEY: &str = "ht-key-123";
    const HT: &str = "[settings]\napi_url = https://hackatime.hackclub.com/api/hackatime/v1\napi_key = ht-key-123\n";

    fn cfg() -> Config {
        Config {
            server: "https://ember.example".into(),
            token: "ember-token".into(),
        }
    }

    fn fake_src(url: &str) -> Source {
        Source::for_test(&format!("{url}/api/hackatime/v1"), KEY)
    }

    fn quick() -> Duration {
        Duration::from_secs(5)
    }

    #[test]
    fn source_rules() {
        let c = cfg();
        let s = source_from(Some(HT), None, Some(&c)).unwrap();
        assert_eq!(s.host(), "hackatime.hackclub.com");
        assert!(!s.from_backup);
        // no api_url: the key belongs to wakatime.com
        assert!(source_from(Some("[settings]\napi_key = k\n"), None, Some(&c)).is_none());
        // wakatime.com
        let wt = "[settings]\napi_url = https://api.wakatime.com/api/v1\napi_key = k\n";
        assert!(source_from(Some(wt), None, Some(&c)).is_none());
        // plain http
        let http = HT.replace("https://", "http://");
        assert!(source_from(Some(&http), None, Some(&c)).is_none());
        // key is Ember's token
        let tok = HT.replace(KEY, "ember-token");
        assert!(source_from(Some(&tok), None, Some(&c)).is_none());
        // key with a space
        assert!(source_from(Some(&HT.replace(KEY, "a b")), None, Some(&c)).is_none());
        // import_cfg
        let imp = format!("{HT}import_cfg = ~/x\n");
        assert!(source_from(Some(&imp), None, Some(&c)).is_none());
        // Ember's own host
        let own =
            "[settings]\napi_url = https://ember.example/other/api/hackatime/v1\napi_key = k\n";
        assert!(source_from(Some(own), None, Some(&c)).is_none());
    }

    #[test]
    fn active_ember_reads_the_backup() {
        let c = cfg();
        let on =
            "[settings]\napi_url = https://ember.example/api/hackatime/v1\napi_key = ember-token\n";
        let backup = format!(
            r#"{{"api_url":"https://hackatime.hackclub.com/api/hackatime/v1","api_key":"{KEY}"}}"#
        );
        let s = source_from(Some(on), Some(&backup), Some(&c)).unwrap();
        assert!(s.from_backup);
        assert_eq!(s.host(), "hackatime.hackclub.com");
        assert!(source_from(Some(on), None, Some(&c)).is_none());
    }

    #[test]
    fn debug_hides_the_key() {
        let s = source_from(Some(HT), None, Some(&cfg())).unwrap();
        assert!(!format!("{s:?}").contains(KEY));
    }

    #[test]
    fn account_accepts_only_a_numeric_id() {
        let (url, h) = fake_server_seq(vec![("200 OK", r#"{"data":{"id":"12345"}}"#)]);
        assert_eq!(account(&fake_src(&url), quick()).unwrap(), "12345");
        let seen = h.join().unwrap();
        assert!(seen[0].starts_with("GET /api/hackatime/v1/users/current "));
        assert!(seen[0].contains(&format!("Bearer {KEY}")));
        for (st, body) in [
            ("404 Not Found", "{}"),
            ("200 OK", r#"{"data":{"id":null}}"#),
            ("200 OK", r#"{"data":{}}"#),
            ("200 OK", r#"{"data":{"id":"12a"}}"#),
        ] {
            let (url, h) = fake_server_seq(vec![(st, body)]);
            assert!(account(&fake_src(&url), quick()).is_err());
            h.join().unwrap();
        }
    }

    #[test]
    fn fetch_days_sends_bearer_and_utc_and_parses_oddities() {
        let long = "x".repeat(150);
        let body: &'static str = Box::leak(
            format!(
                r#"{{"data":[{{"range":{{"date":"2026-12-06"}},"projects":[
                {{"name":"Other","total_seconds":60.5}},
                {{"name":"","total_seconds":9}},
                {{"name":"{long}","total_seconds":30}},
                {{"name":"nosecs"}},
                {{"name":"zero","total_seconds":0}},
                {{"name":"game","total_seconds":100}},
                {{"name":"game","total_seconds":20}}]}},
                {{"range":{{"date":"nope"}},"projects":[]}}]}}"#
            )
            .into_boxed_str(),
        );
        let (url, h) = fake_server_seq(vec![("200 OK", body)]);
        let days = fetch_days(&fake_src(&url), "2026-12-06", "2026-12-06", quick()).unwrap();
        let seen = h.join().unwrap();
        assert!(seen[0].contains(&format!("Bearer {KEY}")));
        let line = seen[0].lines().next().unwrap();
        assert!(line.contains("timezone=UTC") && !line.contains("api_key") && !line.contains(KEY));
        assert_eq!(days.len(), 3);
        assert!(days.iter().any(|d| d.project == "game" && d.secs == 120));
        assert!(days.iter().any(|d| d.project == "Other" && d.secs == 60));
        assert!(days.iter().any(|d| d.project.len() == 100));
    }

    #[test]
    fn errors_never_hold_the_key() {
        for st in ["400 Bad Request", "401 Unauthorized", "500 Server Error"] {
            let body: &'static str =
                Box::leak(format!(r#"{{"error":"bad key {KEY} here"}}"#).into_boxed_str());
            let (url, h) = fake_server_seq(vec![(st, body)]);
            let e = fetch_days(&fake_src(&url), "2026-12-06", "2026-12-06", quick()).unwrap_err();
            h.join().unwrap();
            assert!(!e.msg.contains(KEY), "{}", e.msg);
            assert!(e.msg.contains("Hackatime said"));
        }
    }

    #[test]
    fn a_429_carries_retry_after() {
        let (url, h) = fake_server_seq(vec![("429 Too Many Requests\r\nRetry-After: 600", "{}")]);
        let e = fetch_days(&fake_src(&url), "2026-12-06", "2026-12-06", quick()).unwrap_err();
        h.join().unwrap();
        assert_eq!(e.retry_after, Some(600));
    }

    #[test]
    fn a_367_day_range_is_refused_without_a_request() {
        // Nothing listens here: a request would fail with "could not reach".
        let src = fake_src("http://127.0.0.1:1");
        let e = fetch_days(&src, "2025-01-01", "2026-01-02", quick()).unwrap_err();
        assert!(e.msg.contains("366"));
        // 366 days exactly is allowed (fails only on the network).
        let e = fetch_days(&src, "2025-01-01", "2026-01-01", quick()).unwrap_err();
        assert!(e.msg.contains("could not reach"));
    }

    #[test]
    fn a_redirect_is_an_error_and_is_not_followed() {
        let (other, other_h) = fake_server_seq(vec![("200 OK", "{}")]);
        let status: &'static str =
            Box::leak(format!("302 Found\r\nLocation: {other}/steal").into_boxed_str());
        let (url, h) = fake_server_seq(vec![(status, "")]);
        let e = fetch_days(&fake_src(&url), "2026-12-06", "2026-12-06", quick()).unwrap_err();
        h.join().unwrap();
        assert!(e.msg.contains("redirect") || e.msg.contains("could not reach"));
        // the second server never got a request, so its thread is still waiting
        assert!(!other_h.is_finished());
    }

    #[test]
    fn public_stats_answers() {
        let src_for = |url: &str| fake_src(url);
        let (url, h) = fake_server_seq(vec![(
            "403 Forbidden",
            r#"{"error":"user has disabled public stats"}"#,
        )]);
        assert_eq!(public_stats_off(&src_for(&url), "7", quick()), Some(true));
        let seen = h.join().unwrap();
        assert!(seen[0].starts_with("GET /api/v1/users/7/stats "));
        assert!(!seen[0].to_lowercase().contains("authorization"));
        let (url, h) = fake_server_seq(vec![("403 Forbidden", r#"{"error":"proxy"}"#)]);
        assert_eq!(public_stats_off(&src_for(&url), "7", quick()), None);
        h.join().unwrap();
        let (url, h) = fake_server_seq(vec![("200 OK", "{}")]);
        assert_eq!(public_stats_off(&src_for(&url), "7", quick()), Some(false));
        h.join().unwrap();
    }

    #[test]
    fn a_silent_server_is_not_known() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let t = std::thread::spawn(move || {
            let _c = l.accept();
            std::thread::sleep(Duration::from_millis(800));
        });
        let src = fake_src(&url);
        assert_eq!(
            public_stats_off(&src, "7", Duration::from_millis(200)),
            None
        );
        t.join().unwrap();
    }

    #[test]
    fn status_text_shows_today_and_failures() {
        let (url, h) = fake_server_seq(vec![
            ("200 OK", r#"{"data":{"id":"5"}}"#),
            (
                "200 OK",
                r#"{"data":[{"range":{"date":"2026-12-06"},"projects":[{"name":"a","total_seconds":4800}]}]}"#,
            ),
        ]);
        let t = status_text(&fake_src(&url), quick());
        h.join().unwrap();
        assert!(t.contains("1h 20m") && t.contains("not sent to Ember") && !t.contains(KEY));
        let (url, h) = fake_server_seq(vec![("404 Not Found", "{}")]);
        let t = status_text(&fake_src(&url), quick());
        h.join().unwrap();
        assert!(t.contains("Hackatime said 404") && !t.contains("Today"));
    }

    // ---- ember auto and the sync step ----

    use crate::sync::tests::recording_server;
    use std::sync::mpsc::Receiver;

    const NOW: i64 = 1_765_000_000;

    struct Rig {
        dir: std::path::PathBuf,
        cfg: Config,
        rx: Receiver<String>,
    }

    fn rig(name: &str) -> Rig {
        let dir = std::env::temp_dir().join(format!("ember-ht-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (server, rx) = recording_server("{}");
        Rig {
            dir,
            cfg: Config {
                server,
                token: "ember-token".into(),
            },
            rx,
        }
    }

    impl Rig {
        fn turn_on(&self, account: Option<&str>, stats_checked: i64) {
            control::set_hackatime(&self.dir, true).unwrap();
            save_state(
                &self.dir,
                &State {
                    account: account.map(String::from),
                    stats_off: Some(false),
                    stats_checked: Some(stats_checked),
                    ..State::default()
                },
            );
        }
        fn step(&self, src: &Source, now: i64) {
            let s = src.clone();
            sync_step(
                &self.cfg,
                &self.dir,
                now,
                Duration::from_secs(5),
                move |_| Some(s.clone()),
            );
        }
        fn requests(&self) -> Vec<String> {
            std::thread::sleep(Duration::from_millis(50));
            self.rx.try_iter().collect()
        }
    }

    const DAYS: &str = r#"{"data":[{"range":{"date":"2025-12-06"},"projects":[{"name":"game","total_seconds":600},{"name":"secret","total_seconds":60}]}]}"#;

    #[test]
    fn off_or_unset_reads_nothing() {
        let r = rig("off");
        let (url, h) = fake_server_seq(vec![]);
        r.step(&fake_src(&url), NOW);
        assert!(r.requests().is_empty());
        assert!(h.join().unwrap().is_empty());
        assert!(!r.dir.join(STATE_FILE).exists());
    }

    #[test]
    fn on_sends_a_two_day_window_and_never_the_key() {
        let r = rig("on");
        r.turn_on(Some("42"), NOW);
        let (url, h) = fake_server_seq(vec![("200 OK", DAYS)]);
        r.step(&fake_src(&url), NOW + 5);
        let seen = h.join().unwrap();
        assert!(seen[0].contains(&format!("Bearer {KEY}")));
        let reqs = r.requests();
        assert_eq!(reqs.len(), 1, "{reqs:?}");
        assert!(
            reqs[0].starts_with("PUT /api/external/hackatime "),
            "{}",
            reqs[0]
        );
        assert!(!reqs[0].contains(KEY), "the key never reaches Ember");
        let body: serde_json::Value =
            serde_json::from_str(reqs[0].split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(body["account"], "42");
        let today = ember_core::day::utc_date(NOW + 5);
        let yday = ember_core::day::utc_date(NOW + 5 - 86_400);
        assert_eq!(
            (body["from"].as_str(), body["to"].as_str()),
            (Some(yday.as_str()), Some(today.as_str()))
        );
        assert_eq!(body["days"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn paused_reads_nothing() {
        let r = rig("paused");
        r.turn_on(Some("42"), NOW);
        control::set_paused(&r.dir, true).unwrap();
        let (url, h) = fake_server_seq(vec![]);
        r.step(&fake_src(&url), NOW + 5);
        assert!(h.join().unwrap().is_empty() && r.requests().is_empty());
    }

    #[test]
    fn excluded_projects_are_not_sent() {
        let r = rig("excluded");
        r.turn_on(Some("42"), NOW);
        let proj = r.dir.join("secret");
        std::fs::create_dir_all(&proj).unwrap();
        control::exclude(&r.dir, &proj).unwrap();
        let (url, h) = fake_server_seq(vec![("200 OK", DAYS)]);
        r.step(&fake_src(&url), NOW + 5);
        h.join().unwrap();
        let reqs = r.requests();
        assert!(
            reqs[0].contains("game") && !reqs[0].contains("secret"),
            "{}",
            reqs[0]
        );
    }

    #[test]
    fn a_hackatime_failure_is_noted_without_the_key() {
        let r = rig("fail");
        r.turn_on(Some("42"), NOW);
        let body: &'static str = Box::leak(format!(r#"{{"error":"x {KEY}"}}"#).into_boxed_str());
        let (url, h) = fake_server_seq(vec![("500 Server Error", body)]);
        r.step(&fake_src(&url), NOW + 5);
        h.join().unwrap();
        assert!(r.requests().is_empty(), "no PUT");
        let st = load_state(&r.dir);
        let e = st.last_error.unwrap();
        assert!(e.contains("500") && !e.contains(KEY));
    }

    #[test]
    fn users_current_failing_means_no_put() {
        let r = rig("noacct");
        r.turn_on(None, NOW);
        let (url, h) = fake_server_seq(vec![("404 Not Found", "{}")]);
        r.step(&fake_src(&url), NOW + 5);
        h.join().unwrap();
        assert!(r.requests().is_empty());
        assert!(load_state(&r.dir).last_error.is_some());
        assert!(load_state(&r.dir).account.is_none());
    }

    #[test]
    fn reads_are_ten_minutes_apart_and_a_429_waits() {
        let r = rig("rate");
        r.turn_on(Some("42"), NOW);
        let (url, h) = fake_server_seq(vec![("200 OK", DAYS)]);
        r.step(&fake_src(&url), NOW + 5);
        h.join().unwrap();
        assert_eq!(r.requests().len(), 1);
        // Within 10 minutes: no second read (a listener with no replies would fail the test).
        let (url2, h2) = fake_server_seq(vec![]);
        r.step(&fake_src(&url2), NOW + 100);
        assert!(h2.join().unwrap().is_empty() && r.requests().is_empty());
        // After 10 minutes a 429 sets a wait.
        let (url3, h3) = fake_server_seq(vec![("429 Too Many Requests\r\nRetry-After: 600", "{}")]);
        r.step(&fake_src(&url3), NOW + 700);
        h3.join().unwrap();
        assert_eq!(load_state(&r.dir).retry_until, Some(NOW + 1300));
        let (url4, h4) = fake_server_seq(vec![]);
        r.step(&fake_src(&url4), NOW + 1300 - 1);
        assert!(h4.join().unwrap().is_empty());
    }

    #[test]
    fn public_stats_off_deletes_and_sends_nothing() {
        let r = rig("stats");
        r.turn_on(Some("42"), NOW - STATS_EVERY - 1);
        let (url, h) = fake_server_seq(vec![(
            "403 Forbidden",
            r#"{"error":"user has disabled public stats"}"#,
        )]);
        r.step(&fake_src(&url), NOW);
        h.join().unwrap();
        let reqs = r.requests();
        assert_eq!(reqs.len(), 1);
        assert!(
            reqs[0].starts_with("DELETE /api/external/hackatime "),
            "{}",
            reqs[0]
        );
        assert_eq!(load_state(&r.dir).stats_off, Some(true));
    }

    #[test]
    fn an_unknown_403_does_not_stop_the_put() {
        let r = rig("stats2");
        r.turn_on(Some("42"), NOW - STATS_EVERY - 1);
        let (url, h) = fake_server_seq(vec![
            ("403 Forbidden", r#"{"error":"proxy page"}"#),
            ("200 OK", DAYS),
        ]);
        r.step(&fake_src(&url), NOW);
        h.join().unwrap();
        let reqs = r.requests();
        assert!(reqs[0].starts_with("PUT "), "{reqs:?}");
    }

    fn on_with(
        r: &Rig,
        src: &Source,
        yes: bool,
        tty: bool,
        answer: &str,
    ) -> (Result<(), String>, String) {
        let mut out = Vec::new();
        let res = auto_on(
            &r.cfg,
            src,
            &r.dir,
            yes,
            tty,
            &mut answer.as_bytes(),
            &mut out,
            Duration::from_secs(5),
            NOW,
        );
        (res, String::from_utf8(out).unwrap())
    }

    fn account_and_stats(stats: (&'static str, &'static str)) -> Vec<(&'static str, &'static str)> {
        vec![("200 OK", r#"{"data":{"id":"42"}}"#), stats]
    }

    #[test]
    fn auto_on_needs_a_clear_yes() {
        // No terminal and no --yes: refuses before any request.
        let r = rig("consent1");
        let (url, h) = fake_server_seq(vec![]);
        let (res, _) = on_with(&r, &fake_src(&url), false, false, "");
        assert!(res.is_err() && h.join().unwrap().is_empty());
        assert_eq!(control::load(&r.dir).unwrap().hackatime, None);
        // Enter, or n: refuses and changes nothing.
        for answer in ["\n", "n\n", "maybe\n"] {
            let (url, h) = fake_server_seq(account_and_stats(("200 OK", "{}")));
            let (res, out) = on_with(&r, &fake_src(&url), false, true, answer);
            h.join().unwrap();
            assert!(res.is_ok() && out.contains("Not turned on."), "{answer:?}");
            assert_eq!(control::load(&r.dir).unwrap().hackatime, None);
        }
        // Stats off or unknown: refuses.
        let (url, h) = fake_server_seq(account_and_stats((
            "403 Forbidden",
            r#"{"error":"user has disabled public stats"}"#,
        )));
        let (res, _) = on_with(&r, &fake_src(&url), true, true, "");
        h.join().unwrap();
        assert!(res.unwrap_err().contains("public stats: off"));
        let (url, h) = fake_server_seq(account_and_stats(("500 Server Error", "{}")));
        let (res, _) = on_with(&r, &fake_src(&url), true, true, "");
        h.join().unwrap();
        assert!(res.unwrap_err().contains("could not check"));
        assert_eq!(control::load(&r.dir).unwrap().hackatime, None);
        // A yes turns it on and stores the account.
        let (url, h) = fake_server_seq(account_and_stats(("200 OK", "{}")));
        let (res, out) = on_with(&r, &fake_src(&url), false, true, "yes\n");
        h.join().unwrap();
        assert!(res.is_ok());
        assert!(out.contains("Turn on? [y/N]") && out.contains("not checked by Ember"));
        assert!(!out.contains(KEY));
        assert_eq!(control::load(&r.dir).unwrap().hackatime, Some(true));
        assert_eq!(load_state(&r.dir).account.as_deref(), Some("42"));
    }

    #[test]
    fn auto_off_deletes_and_survives_a_dead_server() {
        let r = rig("off2");
        r.turn_on(Some("42"), NOW);
        let msg = auto_off(Some(&r.cfg), &r.dir).unwrap();
        assert!(msg.starts_with("Off. Hackatime totals deleted"), "{msg}");
        assert_eq!(control::load(&r.dir).unwrap().hackatime, Some(false));
        assert!(!r.dir.join(STATE_FILE).exists());
        assert!(r.requests()[0].starts_with("DELETE /api/external/hackatime "));
        // Server down: still off, with a mark, and later runs retry.
        let dead = Config {
            server: "http://127.0.0.1:1".into(),
            token: "t".into(),
        };
        r.turn_on(Some("42"), NOW);
        let msg = auto_off(Some(&dead), &r.dir).unwrap();
        assert!(msg.contains("Not deleted"), "{msg}");
        assert!(load_state(&r.dir).delete_pending);
        // The next sync retries and clears the mark.
        let (url, h) = fake_server_seq(vec![]);
        r.step(&fake_src(&url), NOW);
        h.join().unwrap();
        assert!(!load_state(&r.dir).delete_pending);
        assert!(r.requests()[0].starts_with("DELETE "));
    }

    #[test]
    fn one_total_needs_a_clear_yes_and_then_reads_nothing_here() {
        let r = rig("total");
        let on = |yes, tty, answer: &str| {
            let mut out = Vec::new();
            let res = total_on(&r.cfg, &r.dir, yes, tty, &mut answer.as_bytes(), &mut out);
            (res, String::from_utf8(out).unwrap())
        };
        assert!(on(false, false, "").0.is_err());
        for answer in ["\n", "n\n", "maybe\n"] {
            let (res, out) = on(false, true, answer);
            assert!(res.is_ok() && out.contains("Not turned on."), "{answer:?}");
        }
        assert!(r.requests().is_empty());
        assert_eq!(control::load(&r.dir).unwrap().hackatime, None);

        let (res, out) = on(false, true, "y\n");
        assert!(res.is_ok() && out.contains("No minute is counted twice"));
        assert!(r.requests()[0].starts_with("PUT /api/hackatime "));
        assert_eq!(control::load(&r.dir).unwrap().hackatime, Some(true));
        // A sync asks Hackatime nothing and sends nothing about it.
        r.step(&fake_src("http://127.0.0.1:1"), NOW);
        assert!(r.requests().is_empty());
        let c = control::load(&r.dir).unwrap();
        assert!(status_line(&r.dir, &c, Some(&r.cfg)).contains("one total"));
        // Off makes the server forget both kinds.
        auto_off(Some(&r.cfg), &r.dir).unwrap();
        let sent = r.requests();
        assert!(sent[0].starts_with("DELETE /api/external/hackatime "));
        assert!(sent[1].starts_with("DELETE /api/hackatime "));
        assert!(!load_state(&r.dir).total);
    }

    #[test]
    fn the_total_comes_a_day_after_you_were_told_unless_you_said_no() {
        let dir = rig("default").dir;
        let step = |answers: Vec<(&'static str, &'static str)>, now| {
            let (url, h) = fake_server_seq(answers);
            let cfg = Config {
                server: url,
                token: "t".into(),
            };
            sync_step(&cfg, &dir, now, quick(), |_| None);
            h.join().unwrap()
        };
        let choice = || control::load(&dir).unwrap().hackatime;
        let day = DEFAULT_AFTER;
        assert!(must_tell(&control::load(&dir).unwrap(), true));
        assert!(!must_tell(&control::load(&dir).unwrap(), false));
        // Not told, then told less than a day ago: nothing is asked.
        assert!(step(vec![], NOW).is_empty());
        control::set_hackatime_told(&dir, NOW).unwrap();
        assert!(!must_tell(&control::load(&dir).unwrap(), true));
        assert!(step(vec![], NOW + day - 1).is_empty());
        // An old server is asked again hours later, not at every sync.
        assert_eq!(step(vec![("404 Not Found", "")], NOW + day).len(), 1);
        assert!(step(vec![], NOW + day + 300).is_empty());
        assert_eq!(choice(), None);
        let later = NOW + day + DEFAULT_RETRY;
        // Nor does it start on a server that would show the project names.
        assert_eq!(step(vec![("200 OK", r#"{"on":false}"#)], later).len(), 1);
        assert_eq!(choice(), None);
        let later = later + DEFAULT_RETRY;
        let off = r#"{"on":false,"names":false}"#;
        // Not while Ember is paused, or a folder is excluded.
        control::set_paused(&dir, true).unwrap();
        assert!(step(vec![], later).is_empty());
        control::set_paused(&dir, false).unwrap();
        let _ = std::fs::remove_file(dir.join("remote_pauses.json"));
        let folder = dir.join("secret");
        std::fs::create_dir_all(&folder).unwrap();
        control::exclude(&dir, &folder).unwrap();
        assert!(step(vec![], later).is_empty());
        assert!(starts(&control::load(&dir).unwrap()).is_none());
        control::include(&dir, &folder).unwrap();
        let sent = step(vec![("200 OK", off), ("200 OK", "{}")], later);
        assert!(sent[1].starts_with("PUT /api/hackatime "), "{sent:?}");
        assert!(sent[1].contains("\"names\": false"), "{sent:?}");
        let st = load_state(&dir);
        assert!(choice() == Some(true) && st.total && st.by_default);
        // Off before it began means it never does.
        let _ = std::fs::remove_file(dir.join(STATE_FILE));
        control::set_hackatime(&dir, false).unwrap();
        assert!(step(vec![], later + day).is_empty());
        assert_eq!(choice(), Some(false));
    }

    #[test]
    fn a_pause_stops_the_total_too() {
        let r = rig("pause-total");
        control::set_hackatime(&r.dir, true).unwrap();
        save_state(
            &r.dir,
            &State {
                total: true,
                ..State::default()
            },
        );
        // Nothing to say about someone who never paused.
        r.step(&fake_src("http://127.0.0.1:1"), NOW);
        assert_eq!(pause_changed(Some(&r.cfg), &r.dir), None);
        assert!(r.requests().is_empty());

        control::set_paused(&r.dir, true).unwrap();
        assert_eq!(pause_changed(Some(&r.cfg), &r.dir), None);
        let sent = r.requests();
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert!(sent[0].starts_with("PUT /api/hackatime/pauses "));
        assert!(sent[0].contains("null"), "{sent:?}");
        // Told once, not at every sync.
        r.step(&fake_src("http://127.0.0.1:1"), NOW + 300);
        assert!(r.requests().is_empty());

        // Resumed without network: said, and the next sync sends it.
        control::set_paused(&r.dir, false).unwrap();
        let gone = Config {
            server: "http://127.0.0.1:1".into(),
            token: "t".into(),
        };
        assert!(pause_changed(Some(&gone), &r.dir).is_some());
        r.step(&fake_src("http://127.0.0.1:1"), NOW + 600);
        let sent = r.requests();
        assert!(sent.len() == 1 && !sent[0].contains("null"), "{sent:?}");
    }

    #[test]
    fn excluding_a_folder_without_network_is_finished_by_the_next_sync() {
        let r = rig("exclude-offline");
        control::set_hackatime(&r.dir, true).unwrap();
        let st = State {
            total: true,
            by_default: true,
            ..State::default()
        };
        save_state(&r.dir, &st);
        let gone = Config {
            server: "http://127.0.0.1:1".into(),
            token: "t".into(),
        };
        let said = folder_excluded(Some(&gone), &r.dir).unwrap();
        assert!(said.contains("next sync"), "{said}");
        r.step(&fake_src("http://127.0.0.1:1"), NOW);
        let sent = r.requests();
        assert!(
            sent.iter().any(|s| s.starts_with("DELETE /api/hackatime ")),
            "{sent:?}"
        );
        assert!(!load_state(&r.dir).delete_pending);
    }

    #[test]
    fn excluding_a_folder_stops_a_total_that_came_by_itself() {
        for by_default in [true, false] {
            for at_sync in [true, false] {
                let r = rig(&format!("exclude-{by_default}-{at_sync}"));
                control::set_hackatime(&r.dir, true).unwrap();
                let st = State {
                    total: true,
                    by_default,
                    ..State::default()
                };
                save_state(&r.dir, &st);
                let folder = r.dir.join("secret");
                std::fs::create_dir_all(&folder).unwrap();
                control::exclude(&r.dir, &folder).unwrap();
                if at_sync {
                    r.step(&fake_src("http://127.0.0.1:1"), NOW);
                } else {
                    let said = folder_excluded(Some(&r.cfg), &r.dir).unwrap();
                    assert_eq!(said.contains("now off"), by_default, "{said}");
                }
                let c = control::load(&r.dir).unwrap();
                let sent = r.requests();
                assert!(!sent.iter().any(|s| s.contains("secret")), "{sent:?}");
                assert_eq!(c.hackatime, Some(!by_default));
                let deleted = sent.iter().any(|s| s.starts_with("DELETE /api/hackatime "));
                assert_eq!(deleted, by_default, "{sent:?}");
                let line = status_line(&r.dir, &c, None);
                assert_eq!(line.contains("a folder is excluded"), by_default, "{line}");
            }
        }
    }

    #[test]
    fn a_refused_switch_changes_nothing_and_old_servers_are_told_apart() {
        let dir = rig("total2").dir;
        let cfg = |url: &str| Config {
            server: url.into(),
            token: "t".into(),
        };
        let (url, h) = fake_server_seq(vec![("409 Conflict", "sign in with Hack Club first")]);
        let res = total_on(
            &cfg(&url),
            &dir,
            true,
            false,
            &mut &b""[..],
            &mut Vec::new(),
        );
        h.join().unwrap();
        assert!(res.unwrap_err().contains("sign in with Hack Club first"));
        assert_eq!(control::load(&dir).unwrap().hackatime, None);

        let (url, h) = fake_server_seq(vec![
            ("404 Not Found", "nothing here"),
            ("200 OK", r#"{"on":false}"#),
            ("500 Server Error", ""),
        ]);
        let c = cfg(&url);
        assert_eq!(sync::hackatime_total(&c), Ok(None));
        assert!(sync::hackatime_total(&c).unwrap().is_some());
        assert!(sync::hackatime_total(&c).is_err());
        h.join().unwrap();
    }

    #[test]
    fn the_list_says_why_nothing_is_added() {
        let say = |v: serde_json::Value| total_words(&Ok(Some(v)));
        let status = |s: &str| say(serde_json::json!({"on": true, "status": s}));
        assert!(status("ok").contains("time it didn't see"));
        assert!(status("private").contains("public stats are off"));
        assert!(status("unreachable").contains("tries again"));
        assert!(say(serde_json::json!({"on": false})).starts_with("off"));
        assert!(total_words(&Ok(None)).contains("no longer"));
    }

    // ---- history ----

    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    /// A Hackatime that answers every summaries request from `rows_for(date)`.
    fn multi_fake(
        rows_for: impl Fn(&str) -> usize + Send + Sync + 'static,
        failing: Arc<AtomicBool>,
        asked: Arc<Mutex<Vec<(String, String)>>>,
    ) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                let Ok(mut c) = conn else { break };
                let mut buf = [0u8; 4096];
                let n = c.read(&mut buf).unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).to_string();
                let line = head.lines().next().unwrap_or("").to_string();
                let q = |k: &str| {
                    line.split(&format!("{k}="))
                        .nth(1)
                        .and_then(|r| r.split(['&', ' ']).next())
                        .unwrap_or("")
                        .to_string()
                };
                let (a, b) = (q("start"), q("end"));
                asked.lock().unwrap().push((a.clone(), b.clone()));
                let (status, body) = if failing.load(Ordering::SeqCst) && a.as_str() < "2024-06-01"
                {
                    ("500 Server Error", "{}".to_string())
                } else {
                    let mut days = Vec::new();
                    let mut d = a.clone();
                    while d <= b {
                        let projects: Vec<_> = (0..rows_for(&d))
                            .map(|i| serde_json::json!({"name": format!("p{i}"), "total_seconds": 60 + i}))
                            .collect();
                        days.push(serde_json::json!({"range": {"date": d}, "projects": projects}));
                        d = shift(&d, 1).unwrap();
                    }
                    ("200 OK", serde_json::json!({"data": days}).to_string())
                };
                let reply = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = c.write_all(reply.as_bytes());
            }
        });
        url
    }

    type Put = (String, String, Vec<(String, String)>);

    /// (from, to, rows) of every PUT Ember got.
    fn puts(r: &Rig) -> Vec<Put> {
        r.requests()
            .iter()
            .filter(|q| q.starts_with("PUT "))
            .map(|q| {
                let v: serde_json::Value =
                    serde_json::from_str(q.split("\r\n\r\n").nth(1).unwrap()).unwrap();
                let rows = v["days"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|d| {
                        (
                            d["date"].as_str().unwrap().to_string(),
                            d["project"].as_str().unwrap().to_string(),
                        )
                    })
                    .collect();
                (
                    v["from"].as_str().unwrap().to_string(),
                    v["to"].as_str().unwrap().to_string(),
                    rows,
                )
            })
            .collect()
    }

    fn run_until_done(r: &Rig, src: &Source, max_runs: i64) -> i64 {
        for i in 0..max_runs {
            r.step(src, NOW + 700 * (i + 1));
            if load_state(&r.dir).history_done {
                return i + 1;
            }
        }
        panic!("history never finished");
    }

    #[test]
    fn history_walks_back_to_2020_in_small_touching_chunks() {
        let r = rig("hist");
        r.turn_on(Some("42"), NOW);
        let asked = Arc::new(Mutex::new(Vec::new()));
        // 2025 is dense (3 projects a day, over 400 rows a window); the rest has one.
        let url = multi_fake(
            |d| if d.starts_with("2025") { 3 } else { 1 },
            Arc::new(AtomicBool::new(false)),
            asked.clone(),
        );
        let src = fake_src(&url);
        run_until_done(&r, &src, 30);
        let all = puts(&r);
        assert!(all.iter().any(|p| p.0 < p.1), "history was sent");
        for (from, to, rows) in &all {
            assert!(rows.len() <= CHUNK_ROWS, "{from}..{to} has {}", rows.len());
            assert!(from.as_str() >= HISTORY_FLOOR, "{from}");
            assert!(day_number(to).unwrap() - day_number(from).unwrap() < MAX_RANGE_DAYS);
            assert!(rows.iter().all(|(d, _)| d >= from && d <= to));
        }
        for (a, b) in asked.lock().unwrap().iter() {
            assert!(a.as_str() >= HISTORY_FLOOR);
            assert!(
                day_number(b).unwrap() - day_number(a).unwrap() < MAX_RANGE_DAYS,
                "{a}..{b}"
            );
        }
        // Every day from the floor to today is inside an upload.
        let mut covered = std::collections::BTreeMap::new();
        let mut chunks: Vec<_> = all.iter().map(|p| (p.0.clone(), p.1.clone())).collect();
        chunks.sort();
        chunks.dedup();
        for d in 0..(day_number("2025-12-06").unwrap() - day_number(HISTORY_FLOOR).unwrap()) {
            let day = shift(HISTORY_FLOOR, d).unwrap();
            covered.insert(
                day.clone(),
                chunks.iter().any(|(a, b)| *a <= day && day <= *b),
            );
        }
        assert!(covered.values().all(|v| *v), "a day was not covered");
        // After done: only the two-day refresh runs.
        let before = asked.lock().unwrap().len();
        r.step(&src, NOW + 700 * 40);
        assert_eq!(asked.lock().unwrap().len(), before + 1);
    }

    #[test]
    fn a_failure_resumes_where_it_stopped() {
        let r = rig("resume");
        r.turn_on(Some("42"), NOW);
        let failing = Arc::new(AtomicBool::new(true));
        let url = multi_fake(|_| 1, failing.clone(), Arc::new(Mutex::new(Vec::new())));
        let src = fake_src(&url);
        for i in 1..=4 {
            r.step(&src, NOW + 700 * i);
        }
        let st = load_state(&r.dir);
        assert!(!st.history_done);
        let stuck = st.history_oldest.clone().unwrap();
        assert!(stuck.as_str() < "2025-01-01" && stuck.as_str() >= "2024-06-01");
        let first = puts(&r);
        failing.store(false, Ordering::SeqCst);
        run_until_done(&r, &src, 20);
        let second = puts(&r);
        // The windows already sent are not sent again.
        let sent_before: Vec<_> = first.iter().map(|p| (p.0.clone(), p.1.clone())).collect();
        for p in &second {
            if p.0 == p.1 || p.0 >= stuck {
                continue;
            }
            assert!(!sent_before.contains(&(p.0.clone(), p.1.clone())));
            assert!(p.1 < stuck, "{}..{} overlaps what was done", p.0, p.1);
        }
    }

    #[test]
    fn a_huge_window_takes_several_syncs_and_loses_no_rows() {
        let r = rig("huge");
        r.turn_on(Some("42"), NOW);
        let url = multi_fake(
            |d| if d >= "2024-12-07" { 14 } else { 0 },
            Arc::new(AtomicBool::new(false)),
            Arc::new(Mutex::new(Vec::new())),
        );
        let src = fake_src(&url);
        r.step(&src, NOW + 700);
        let first_run = puts(&r);
        assert!(
            first_run.len() <= 1 + MAX_PUTS_PER_RUN,
            "{}",
            first_run.len()
        );
        assert!(!load_state(&r.dir).history_done);
        let runs = run_until_done(&r, &src, 30);
        assert!(runs >= 1);
        let mut rows = std::collections::HashSet::new();
        for p in first_run.iter().chain(puts(&r).iter()) {
            assert!(p.2.len() <= CHUNK_ROWS);
            rows.extend(p.2.iter().cloned());
        }
        // 365 days (2024-12-07 to 2025-12-06) with 14 projects each.
        assert_eq!(rows.len(), 365 * 14);
    }

    #[test]
    fn public_stats_off_resets_history_progress() {
        let r = rig("histreset");
        control::set_hackatime(&r.dir, true).unwrap();
        save_state(
            &r.dir,
            &State {
                account: Some("42".into()),
                stats_off: Some(false),
                stats_checked: Some(NOW - STATS_EVERY - 1),
                history_oldest: Some("2024-01-01".into()),
                ..State::default()
            },
        );
        let (url, h) = fake_server_seq(vec![(
            "403 Forbidden",
            r#"{"error":"user has disabled public stats"}"#,
        )]);
        r.step(&fake_src(&url), NOW);
        h.join().unwrap();
        let st = load_state(&r.dir);
        assert!(st.history_oldest.is_none() && !st.history_done);
    }
}
