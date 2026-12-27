// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember auto on hackatime-send --project NAME`: send the hours Ember credited
//! for a project to your own Hackatime, as `ember - NAME`.
//!
//! The Ember server says what may be sent (`hackatime_send.rs` there), and this
//! computer sends it, with the Hackatime key already in your WakaTime config.
//! The key goes to Hackatime and nowhere else.
//!
//! Before sending, it asks Hackatime what it already has around those times and
//! leaves out every minute some editor or tool was seen there. So a program that
//! adds up `game` and `ember - game` never counts a minute twice.
//!
//! Everything goes as "ai coding", hand coding too: Hack Club programs count
//! that for less, and Ember's hours must never pass for more than they are.

use std::path::Path;
use std::time::Duration;

use ember_core::pushed::{self, is_pushed, HACKATIME_TIMEOUT, PUSHED_PREFIX};
use ember_core::{encode, intervals, utc_rfc3339};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::hackatime::{self, ago, agreed, can_ask, Source};
use crate::sync::{self, Config};
use crate::{control, store, wakatime};

/// Seconds between two tries.
const EVERY: i64 = 3_600;
const STATE_FILE: &str = "hackatime-send.json";
/// Hackatime takes at most this many heartbeats at once.
const BATCH: usize = 100;
/// Requests with heartbeats in one run: a background sync shouldn't take long.
const MAX_BATCHES: usize = 10;
/// How much of Hackatime is asked about at once.
const LOOK: i64 = 6 * 3_600;

type Iv = (i64, i64);

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
struct State {
    /// You turned it on, on this computer.
    #[serde(default)]
    on: bool,
    #[serde(default)]
    last_try: Option<i64>,
    #[serde(default)]
    last_error: Option<String>,
    #[serde(default)]
    retry_until: Option<i64>,
}

fn load(dir: &Path) -> State {
    std::fs::read_to_string(dir.join(STATE_FILE))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn save(dir: &Path, st: &State) -> Result<(), String> {
    let text = serde_json::to_string_pretty(st).map_err(|e| e.to_string())?;
    store::write_private(&dir.join(STATE_FILE), &text)
}

// ---- one run --------------------------------------------------------------

fn iv(v: &Value) -> Option<Iv> {
    Some((v["start"].as_i64()?, v["end"].as_i64()?)).filter(|(s, e)| s < e)
}

fn stretches(v: &Value) -> Result<Vec<(String, Iv)>, String> {
    v["stretches"]
        .as_array()
        .and_then(|l| {
            l.iter()
                .map(|x| Some((x["project"].as_str()?.to_string(), iv(x)?)))
                .collect()
        })
        .ok_or("the server's answer made no sense".into())
}

/// When Hackatime already has something, around the given stretches. Any
/// answer that isn't clear is an error: then nothing is sent.
fn busy(src: &Source, around: &[Iv], timeout: Duration) -> Result<Vec<Iv>, hackatime::HtError> {
    let ask_about = intervals::merge(
        around
            .iter()
            .map(|(s, e)| (s - HACKATIME_TIMEOUT, e + HACKATIME_TIMEOUT + 1))
            .collect(),
    );
    let mut out = Vec::new();
    for (mut from, to) in ask_about {
        while from < to {
            let until = to.min(from + LOOK);
            let path = format!(
                "/api/v1/my/heartbeats?start_time={}&end_time={}",
                encode(&utc_rfc3339(from)),
                encode(&utc_rfc3339(until))
            );
            let v = hackatime::ask(src, &path, None, timeout)?;
            out.extend(busy_from(&v).ok_or_else(|| {
                hackatime::HtError::new("Hackatime's list of heartbeats made no sense")
            })?);
            from = until;
        }
    }
    Ok(intervals::merge(out))
}

fn busy_from(v: &Value) -> Option<Vec<Iv>> {
    let mut out = Vec::new();
    for beat in v["heartbeats"].as_array()? {
        let time = beat["time"].as_f64()?;
        // No program can pick a heartbeat without a project.
        let project = beat["project"].as_str().unwrap_or("");
        if project.is_empty() {
            continue;
        }
        // Hackatime counts up to two minutes on either side, depending on the
        // page. Ember's own heartbeats only stand for the time before them.
        let after = if is_pushed(project) {
            0
        } else {
            HACKATIME_TIMEOUT
        };
        out.push((
            time.floor() as i64 - HACKATIME_TIMEOUT,
            time.ceil() as i64 + after,
        ));
    }
    Some(out)
}

/// One heartbeat. The same stretch always gives the same ones, on any computer
/// and in any version, because Hackatime drops exact repeats: so sending
/// something again after a lost answer changes nothing.
fn beat(project: &str, page: &str, time: i64) -> Value {
    json!({
        "time": time,
        "project": format!("{PUSHED_PREFIX}{project}"),
        "entity": page,
        "type": "app",
        "category": "ai coding",
        "user_agent": "ember/1",
        "machine": "ember",
        "is_write": false,
    })
}

/// Whether Hackatime took every heartbeat of a batch.
fn all_taken(answer: &Value, sent: usize) -> bool {
    answer["responses"]
        .as_array()
        .is_some_and(|l| l.len() == sent && l.iter().all(|r| r[1] == 201))
}

/// Send, and return the stretches that arrived whole.
fn send(
    src: &Source,
    list: &[(String, Iv)],
    pages: &Value,
    timeout: Duration,
) -> (Vec<Iv>, Result<(), hackatime::HtError>) {
    let mut beats: Vec<(usize, Value)> = Vec::new();
    for (i, (project, (s, e))) in list.iter().enumerate() {
        let page = pages[project].as_str().unwrap_or("Ember");
        let times = pushed::beats(*s, *e);
        beats.extend(times.into_iter().map(|t| (i, beat(project, page, t))));
    }
    // Each stretch with where its last heartbeat is.
    let mut ends = vec![0; list.len()];
    for (at, (i, _)) in beats.iter().enumerate() {
        ends[*i] = at + 1;
    }
    let mut taken = 0;
    let mut result = Ok(());
    for chunk in beats.chunks(BATCH).take(MAX_BATCHES) {
        let body: Value = chunk.iter().map(|(_, b)| b.clone()).collect();
        let path = "/api/hackatime/v1/users/current/heartbeats.bulk";
        match hackatime::ask(src, path, Some(&body), timeout) {
            Ok(v) if all_taken(&v, chunk.len()) => taken += chunk.len(),
            Ok(_) => {
                result = Err(hackatime::HtError::new(
                    "Hackatime didn't take all heartbeats",
                ));
                break;
            }
            Err(e) => {
                result = Err(e);
                break;
            }
        }
    }
    let done = list
        .iter()
        .zip(ends)
        .filter(|(_, end)| *end > 0 && *end <= taken)
        .map(|((_, iv), _)| *iv)
        .collect();
    (done, result)
}

fn one_run(cfg: &Config, src: &Source, timeout: Duration) -> Result<(), hackatime::HtError> {
    let own = |e: String| hackatime::HtError::new(e);
    let said = sync::hackatime_send(cfg)
        .map_err(own)?
        .filter(|v| v["available"] == true)
        .ok_or_else(|| own("this Ember server doesn't send hours to Hackatime".into()))?;
    if said["projects"].as_array().is_none_or(Vec::is_empty) {
        return Ok(());
    }
    let open = stretches(&said).map_err(own)?;
    let times: Vec<Iv> = open.iter().map(|(_, iv)| *iv).collect();
    let busy = busy(src, &times, timeout)?;
    let claims: Vec<Value> = open
        .iter()
        .map(|(project, (s, e))| {
            json!({
                "project": project, "start": s, "end": e,
                "keep": intervals::subtract(&[(*s, *e)], &busy),
            })
        })
        .collect();
    // Written down there before anything goes out, so no crash and no second
    // computer can send a minute twice.
    let said = sync::hackatime_send_claim(cfg, &json!({ "stretches": claims })).map_err(own)?;
    let list = stretches(&said).map_err(own)?;
    let (done, result) = send(src, &list, &said["pages"], timeout);
    if !done.is_empty() {
        sync::hackatime_send_done(cfg, &done).map_err(own)?;
    }
    result
}

/// After a sync that worked. Never fails it: problems are written down for
/// `ember auto` to show.
pub fn step(
    cfg: &Config,
    dir: &Path,
    now: i64,
    timeout: Duration,
    find: impl Fn(&Config) -> Option<Source>,
) {
    let mut st = load(dir);
    if !st.on || control::load(dir).map_or(true, |c| c.paused) {
        return;
    }
    if st.last_try.is_some_and(|t| t <= now && now - t < EVERY)
        || st.retry_until.is_some_and(|t| now < t)
    {
        return;
    }
    st.last_try = Some(now);
    // Before the work, so syncs that run at the same time don't all start it.
    if save(dir, &st).is_err() {
        return;
    }
    let result = match find(cfg) {
        Some(src) => one_run(cfg, &src, timeout),
        None => Err(hackatime::HtError::new(NO_KEY)),
    };
    // It may have been turned off meanwhile.
    st.on = load(dir).on;
    st.retry_until = None;
    st.last_error = result.err().map(|e| {
        st.retry_until = e.retry_after.map(|s| now.saturating_add(s as i64));
        e.msg
    });
    let _ = save(dir, &st);
}

// ---- the switch -----------------------------------------------------------

const NO_KEY: &str = "no Hackatime key found on this computer";

fn consent(project: &str, hackatime_host: &str, server_host: &str) -> String {
    format!(
        "Ember can send the hours it credits you for \"{project}\" to your own Hackatime.\n\
         \n\
         If you turn this on, this computer will, about once an hour:\n\
         \x20 ask {server_host} which hours from now on are ready (a day is\n\
         \x20   sent about 6 hours after it ends)\n\
         \x20 ask {hackatime_host} what it already has at those times, and\n\
         \x20   leave those minutes out\n\
         \x20 send the rest to {hackatime_host} as \"{PUSHED_PREFIX}{project}\",\n\
         \x20   all of it marked as AI coding, with a link to your Ember page\n\
         \n\
         It will not:\n\
         \x20 send more than Ember credited, or anything from before now\n\
         \x20 send your Hackatime key anywhere but {hackatime_host}\n\
         \n\
         Good to know:\n\
         \x20 These hours count in your Hackatime totals and leaderboards.\n\
         \x20 Ember can't take back what was sent.\n\
         \x20 Each program decides if it accepts these hours. Ask before you use\n\
         \x20   them, and never hand in the same hours from Ember and Hackatime.\n\
         \n\
         Turn off: ember auto off hackatime-send\n"
    )
}

/// `ember auto on|off hackatime-send [--project NAME] [--yes]`.
pub fn run(on: bool, rest: &[&str]) -> Result<(), String> {
    use std::io::IsTerminal;
    let project = crate::cli::flag(rest, "--project")?;
    let cfg = sync::load_config().map_err(|_| "not logged in yet: run `ember login` first")?;
    let dir = store::ensure_dir()?;
    if !on {
        println!("{}", turn_off(&cfg, &dir, project)?);
        return Ok(());
    }
    let project =
        project.ok_or("say which project: ember auto on hackatime-send --project NAME")?;
    let src = hackatime::source(Some(&cfg)).ok_or(NO_KEY)?;
    let stdin = std::io::stdin();
    let yes = rest.contains(&"--yes");
    can_ask(yes, stdin.is_terminal())?;
    turn_on(
        &cfg,
        &src,
        &dir,
        project,
        yes,
        &mut stdin.lock(),
        &mut std::io::stdout(),
    )
}

fn turn_on(
    cfg: &Config,
    src: &Source,
    dir: &Path,
    project: &str,
    yes: bool,
    input: &mut dyn std::io::BufRead,
    out: &mut dyn std::io::Write,
) -> Result<(), String> {
    let can = sync::hackatime_send(cfg)?.is_some_and(|v| v["available"] == true);
    if !can {
        return Err("this Ember server doesn't send hours to Hackatime. Not turned on.".into());
    }
    hackatime::account(src, hackatime::DEFAULT_TIMEOUT).map_err(|e| e.msg)?;
    let text = consent(project, &src.host(), &wakatime::host_of(&cfg.server));
    if !agreed(&text, yes, input, out) {
        return Ok(());
    }
    sync::hackatime_send_on(cfg, project)?;
    save(
        dir,
        &State {
            on: true,
            ..State::default()
        },
    )?;
    let _ = writeln!(
        out,
        "On. The first hours arrive about 6 hours after today ends. See how it goes: ember auto"
    );
    Ok(())
}

fn turn_off(cfg: &Config, dir: &Path, project: Option<&str>) -> Result<String, String> {
    // This computer stops first, whatever the server says.
    if project.is_none() {
        save(dir, &State::default())?;
    }
    let left = sync::hackatime_send_off(cfg, project).map_err(|e| match project {
        None => format!("Off on this computer. The server wasn't told, so run it again: {e}"),
        Some(_) => e,
    })?;
    let names: Vec<&str> = left["projects"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p["project"].as_str())
        .collect();
    if names.is_empty() {
        save(dir, &State::default())?;
        return Ok("Off. What is on Hackatime already stays there.".into());
    }
    Ok(format!(
        "Off for that project. Still sent: {}",
        names.join(", ")
    ))
}

/// The line in `ember auto`.
pub fn auto_line(dir: &Path, now: i64) -> String {
    let st = load(dir);
    let words = match (&st.last_error, st.last_try) {
        _ if !st.on => {
            "off   Ember hours aren't sent to Hackatime. Turn on: ember auto on hackatime-send --project NAME"
                .to_string()
        }
        (Some(e), _) => format!("on    last try failed: {e}"),
        (None, Some(t)) => format!("on    sending Ember hours to Hackatime, last try {}", ago(now, t)),
        (None, None) => "on    sending Ember hours to Hackatime, not tried yet".to_string(),
    };
    format!("hackatime-send  {words}\n")
}

#[cfg(test)]
#[path = "hackatime_send_tests.rs"]
mod tests;
