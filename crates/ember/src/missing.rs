// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember missing`: you worked and the time isn't there. This looks at the
//! stretch you name and says what Ember had then and why the rest didn't count,
//! from the local log and settings alone.
//!
//! When that doesn't explain it, `--send` tells the people who run the server.
//! It sends the day, the times, your note and the codes of what was found here:
//! no project names, folders or file names. It never adds time. An answer shows
//! up here the next time.

use std::collections::BTreeMap;
use std::io::{BufRead, IsTerminal, Write};

use ember_core::{explain as whys_of, utc_date, BlockKind, Filing, Reason, Rules};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::appctl::{self, ToolSetup};
use crate::control::{self, Control};
use crate::explain::{cap_name, clock, long};
use crate::{activity, cli, desk, moves, remote, setup, store, sync, tz};

const DAY: i64 = 86_400;
pub const MAX_NOTE: usize = 1_000;
/// Gaps this short between what counted aren't worth explaining.
const WHOLE: i64 = 60;
/// Nothing in the log for this long is worth naming.
const QUIET: i64 = 300;

/// One reason time is missing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Cause {
    /// A fixed word. Only this is ever sent, never `text`.
    pub code: &'static str,
    pub text: String,
    /// What to do about it.
    pub fix: Option<String>,
}

fn cause(code: &'static str, text: impl Into<String>, fix: Option<&str>) -> Cause {
    Cause {
        code,
        text: text.into(),
        fix: fix.map(str::to_string),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Found {
    pub from: i64,
    pub to: i64,
    /// Seconds of yours in the stretch.
    pub counted: i64,
    pub projects: Vec<(String, i64)>,
    pub causes: Vec<Cause>,
}

/// What Ember knows about this computer now, besides the log.
pub struct Here<'a> {
    pub now: i64,
    pub offset: i64,
    pub control: &'a Control,
    pub pauses: &'a [(i64, Option<i64>)],
    pub tools: &'a [ToolSetup],
    /// Whether this desktop lets Ember see the keyboard and mouse.
    pub sees_desktop: bool,
    pub signed_in: bool,
    pub last_sync: Option<i64>,
}

fn overlap(a: (i64, i64), b: (i64, i64)) -> i64 {
    (a.1.min(b.1) - a.0.max(b.0)).max(0)
}

/// What the log has for `from..to`, and why the rest of it isn't there.
pub fn look<E: Filing + Clone>(events: &[E], from: i64, to: i64, here: &Here) -> Found {
    let span = (from, to);
    let rules = Rules::default();
    // Some rules look back hours: give them the days around it, as the app does.
    let near: Vec<E> = events
        .iter()
        .filter(|e| (from - 6 * DAY..to + DAY).contains(&e.event().ts))
        .cloned()
        .collect();
    let (mut counted, mut alone) = (0, 0);
    let mut projects: BTreeMap<String, i64> = BTreeMap::new();
    for b in ember_core::pieces(&near, rules) {
        let secs = overlap((b.start, b.end), span);
        if b.kind == BlockKind::Agent {
            alone += secs;
        } else if secs > 0 {
            counted += secs;
            *projects.entry(b.project).or_default() += secs;
        }
    }
    let mut projects: Vec<(String, i64)> = projects
        .into_iter()
        .filter(|(_, secs)| *secs >= WHOLE)
        .collect();
    projects.sort_by_key(|p| -p.1);

    let mut causes = Vec::new();
    if to - from - counted >= WHOLE {
        causes = why(events, &near, span, alone, here);
    }
    if counted >= WHOLE {
        if projects.len() > 1 {
            causes.push(cause(
                "projects",
                "What counted went to more than one project, listed above.",
                Some("`ember move` puts time under another project"),
            ));
        }
        if !here.signed_in {
            causes.push(cause(
                "signed_out",
                "You aren't signed in, so this time is only on this computer.",
                Some("`ember login`"),
            ));
        } else if here.last_sync.is_none_or(|at| at < to.min(here.now - 900)) {
            causes.push(cause(
                "not_synced",
                "What counted hasn't all reached the server yet, so your profile shows less.",
                Some("`ember sync`"),
            ));
        }
    }
    Found {
        from,
        to,
        counted,
        projects,
        causes,
    }
}

fn why<E: Filing + Clone>(
    all: &[E],
    near: &[E],
    (from, to): (i64, i64),
    alone: i64,
    here: &Here,
) -> Vec<Cause> {
    let mut out = Vec::new();
    let at = |ts: i64| clock(ts + here.offset);
    let paused: Vec<(i64, i64)> = here
        .pauses
        .iter()
        .map(|(a, b)| ((*a).max(from), b.unwrap_or(here.now).min(to)))
        .filter(|(a, b)| a < b)
        .collect();
    for (a, b) in &paused {
        out.push(cause(
            "paused",
            format!("Ember was paused from {} to {}.", at(*a), at(*b)),
            Some("`ember pause --for 1h` starts counting again by itself"),
        ));
    }
    let asleep: i64 = paused.iter().map(|(a, b)| b - a).sum();
    let in_span = |ts: i64| (from..=to).contains(&ts);
    let any = near.iter().any(|e| in_span(e.event().ts));
    let first = all.iter().map(|e| e.event().ts).min();
    if first.is_none_or(|t| t > to) {
        out.push(cause(
            "before_ember",
            match first {
                Some(t) => format!(
                    "Ember's log on this computer starts on {}, after this.",
                    utc_date(t + here.offset)
                ),
                None => "Ember hasn't logged anything on this computer yet.".into(),
            },
            Some("`ember doctor` checks the setup"),
        ));
    } else if !any && asleep < to - from {
        out.push(cause(
            "nothing_logged",
            "Nothing you did then reached Ember: no prompt, edit, test or commit.",
            Some("restart the tool you used, then run `ember doctor`"),
        ));
    }

    let last = near.iter().map(|e| e.event().ts).max();
    if let Some(t) = first.filter(|t| any && *t - from >= QUIET) {
        out.push(cause(
            "before_ember",
            format!("Ember's log on this computer starts at {} then.", at(t)),
            None,
        ));
    }
    // A break is known only once you're back: this is the one you're not back from.
    if let Some(t) = last.filter(|t| any && *t < to) {
        let quiet = to - t - paused.iter().map(|p| overlap(*p, (t, to))).sum::<i64>();
        if quiet >= QUIET {
            out.push(cause(
                "quiet_since",
                format!("After {} nothing you did reached Ember.", at(t)),
                Some("if you used an AI tool since, run `ember doctor`"),
            ));
        }
    }

    let whys: Vec<_> = whys_of(near, Rules::default())
        .into_iter()
        .filter(|w| w.ts > from)
        .collect();
    let gaps: Vec<i64> = whys
        .iter()
        .filter_map(|w| match w.reason {
            Reason::Break(gap) => Some(overlap((w.ts - gap, w.ts), (from, to))),
            _ => None,
        })
        .filter(|secs| *secs >= WHOLE)
        .collect();
    if any && !gaps.is_empty() {
        out.push(cause(
            "breaks",
            format!(
                "{} with no sign of you in an app that counts, {} in all. Browsers count only \
                 for a moment, and chats, videos and games don't.",
                if gaps.len() == 1 {
                    "A stretch".to_string()
                } else {
                    format!("{} stretches", gaps.len())
                },
                long(gaps.iter().sum())
            ),
            None,
        ));
    }
    let mut caps: BTreeMap<&str, i64> = BTreeMap::new();
    for w in whys.iter().filter(|w| w.ts <= to) {
        if let Some(name) = cap_name(w.reason) {
            *caps.entry(name).or_default() += (w.uncapped - w.earned).max(0);
        }
    }
    for (name, secs) in caps.into_iter().filter(|(_, s)| *s >= WHOLE) {
        out.push(cause(
            "rule",
            format!("{} taken off by a rule: {name}.", long(secs)),
            Some("`ember explain --web` shows each one"),
        ));
    }
    if alone >= WHOLE {
        out.push(cause(
            "ai_alone",
            format!(
                "{} of it was the AI working on its own, which never counts.",
                long(alone)
            ),
            None,
        ));
    }
    setup_causes(here, &mut out);
    out
}

/// What is set up in a way that misses time, then or now.
fn setup_causes(here: &Here, out: &mut Vec<Cause>) {
    let off: Vec<String> = here
        .tools
        .iter()
        .filter(|t| t.found && t.state != "on")
        .map(|t| t.label.clone().unwrap_or_else(|| t.tool.clone()))
        .collect();
    if !off.is_empty() {
        out.push(cause(
            "tool_off",
            format!("On this computer but not connected: {}.", off.join(", ")),
            Some("`ember setup`"),
        ));
    }
    if !activity::is_on(here.control) {
        out.push(cause(
            "activity_off",
            "Reading and coding by hand aren't counted: that part is off.",
            Some("`ember auto on activity`"),
        ));
    } else if !here.sees_desktop {
        out.push(cause(
            "desktop_unseen",
            "Ember can't see the keyboard, mouse or app in front on this desktop, so only \
             prompts, edits, tests and commits count.",
            Some("`ember auto on activity` says what this desktop needs"),
        ));
    }
    let folders = here.control.excluded.len();
    if folders > 0 {
        out.push(cause(
            "excluded",
            format!(
                "You excluded {folders} folder{}. Work in {} is never logged.",
                if folders == 1 { "" } else { "s" },
                if folders == 1 { "it" } else { "them" }
            ),
            Some("`ember exclude --list`"),
        ));
    }
}

/// Look at `from..to` on this computer.
pub fn check(from: i64, to: i64) -> Result<Found, String> {
    let dir = store::data_dir()?;
    let events = store::load_filed()?;
    Ok(look(
        &events,
        from,
        to,
        &Here {
            now: store::now(),
            offset: i64::from(tz::utc_offset_minutes()) * 60,
            control: &control::load(&dir)?,
            pauses: &remote::pauses(&dir),
            tools: &appctl::tools_at(&setup::home()?, &store::self_path()),
            sees_desktop: desk::supported(),
            signed_in: sync::load_config().is_ok(),
            last_sync: sync::last_sync_time(&dir),
        },
    ))
}

// ---- telling the server ----------------------------------------------------------

pub const KINDS: [&str; 4] = ["missing", "too_much", "project", "other"];

/// A report you sent, as the server gives it back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sent {
    pub id: i64,
    pub day: String,
    pub status: String,
    #[serde(default)]
    pub answer: Option<String>,
}

/// What a report says about this computer: fixed words and numbers only.
pub fn facts(found: &Found, connected: &[String]) -> Vec<String> {
    let mut out = vec![
        format!("ember {}", crate::update::current_version()),
        format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
        format!(
            "counted {}m of {}m",
            found.counted / 60,
            (found.to - found.from) / 60
        ),
    ];
    let mut codes: Vec<&str> = found.causes.iter().map(|c| c.code).collect();
    codes.dedup();
    if !codes.is_empty() {
        out.push(format!("found: {}", codes.join(" ")));
    }
    if !connected.is_empty() {
        out.push(format!("connected: {}", connected.join(" ")));
    }
    out
}

pub fn body(
    found: &Found,
    kind: &str,
    note: &str,
    connected: &[String],
    offset: i64,
) -> serde_json::Value {
    let end = match clock(found.to + offset).as_str() {
        // The day's end, and not its start.
        "00:00" => "24:00".to_string(),
        t => t.to_string(),
    };
    json!({
        "kind": kind,
        "day": utc_date(found.from + offset),
        "from": clock(found.from + offset),
        "to": end,
        "note": note.trim(),
        "facts": facts(found, connected),
    })
}

/// Send it. `found` is what [`check`] said about the same stretch.
pub fn send(found: &Found, kind: &str, note: &str) -> Result<(), String> {
    if !KINDS.contains(&kind) {
        return Err(format!("--kind is one of {}", KINDS.join(", ")));
    }
    if note.chars().count() > MAX_NOTE {
        return Err(format!("the note can be {MAX_NOTE} characters at most"));
    }
    let cfg = sync::load_config().map_err(|_| "sign in first: `ember login`".to_string())?;
    let offset = i64::from(tz::utc_offset_minutes()) * 60;
    let payload = body(found, kind, note, &appctl::connected()?, offset);
    sync::send_missing(&cfg, &payload)
}

/// Your reports and their answers, newest first. Empty when signed out or when
/// the server is too old to take any.
pub fn sent() -> Result<Vec<Sent>, String> {
    match sync::load_config() {
        Ok(cfg) => sync::missing_sent(&cfg),
        Err(_) => Ok(Vec::new()),
    }
}

// ---- the command -----------------------------------------------------------------

/// `2h 05m` of the stretch, then every cause with its fix.
pub fn render(found: &Found, offset: i64) -> String {
    let (day, a, b) = (
        utc_date(found.from + offset),
        clock(found.from + offset),
        clock(found.to + offset),
    );
    let mut out = format!(
        "{day}, {a} to {b}: {} counted of {}\n",
        long(found.counted),
        long(found.to - found.from)
    );
    for (project, secs) in &found.projects {
        out.push_str(&format!("  {:<28} {}\n", project, long(*secs)));
    }
    if found.causes.is_empty() {
        out.push_str("\nAll of it counted.\n");
        return out;
    }
    out.push('\n');
    for c in &found.causes {
        out.push_str(&format!("- {}\n", c.text));
        if let Some(fix) = &c.fix {
            out.push_str(&format!("  {fix}\n"));
        }
    }
    out
}

/// [`check`] for a local day and `HH:MM` times, for the app.
pub fn check_times(date: &str, start: &str, end: &str) -> Result<Found, String> {
    let offset = i64::from(tz::utc_offset_minutes()) * 60;
    let args = ["--date", date, "--start", start, "--end", end];
    let (from, to) = range(&args, store::now(), offset)?;
    check(from, to)
}

fn range(rest: &[&str], now: i64, offset: i64) -> Result<(i64, i64), String> {
    let midnight = match cli::flag(rest, "--date")? {
        Some(d) => ember_core::parse_rfc3339(&format!("{d}T00:00:00Z"))
            .filter(|t| utc_date(*t) == d)
            .ok_or(format!("--date needs YYYY-MM-DD, got `{d}`"))?,
        None => (now + offset).div_euclid(DAY) * DAY,
    } - offset;
    let time = |name: &str, or: i64| match cli::flag(rest, name)? {
        Some(t) => moves::clock(t),
        None => Ok(or),
    };
    let from = midnight + time("--start", 0)?;
    let to = (midnight + time("--end", DAY)?).min(now);
    if from >= to {
        return Err(
            "--end has to be later than --start, and the start can't be in the future".into(),
        );
    }
    Ok((from, to))
}

pub fn run(rest: &[&str]) -> Result<(), String> {
    let offset = i64::from(tz::utc_offset_minutes()) * 60;
    let (from, to) = range(rest, store::now(), offset)?;
    let found = check(from, to)?;
    print!("{}", render(&found, offset));
    if rest.contains(&"--send") {
        return send_asked(&found, rest, offset);
    }
    for s in sent().unwrap_or_default() {
        if let Some(answer) = s.answer {
            println!("\nAnswer to your report about {}: {answer}", s.day);
        }
    }
    println!(
        "\nWorked then and none of this explains it? Name the time and send it to the people \
         who run your Ember server:\n  ember missing --date {} --start 14:00 --end 16:00 --send",
        utc_date(from + offset)
    );
    Ok(())
}

fn send_asked(found: &Found, rest: &[&str], offset: i64) -> Result<(), String> {
    let kind = cli::flag(rest, "--kind")?.unwrap_or("missing");
    let yes = rest.contains(&"--yes");
    let terminal = std::io::stdin().is_terminal();
    let line = |question: &str| -> Result<String, String> {
        print!("{question}");
        let _ = std::io::stdout().flush();
        let mut text = String::new();
        std::io::stdin()
            .lock()
            .read_line(&mut text)
            .map_err(|e| e.to_string())?;
        Ok(text.trim().to_string())
    };
    let note = match cli::flag(rest, "--note")? {
        Some(n) => n.to_string(),
        None if terminal && !yes => line("\nWhat were you doing? (Enter to skip) ")?,
        None => String::new(),
    };
    let payload = body(found, kind, &note, &appctl::connected()?, offset);
    println!(
        "\nThis is sent, with your username:\n{}",
        serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?
    );
    if !yes {
        if !terminal {
            return Err("not sent: there is no terminal to ask you. Add --yes".into());
        }
        if !matches!(
            line("Send it? [y/N] ")?.to_ascii_lowercase().as_str(),
            "y" | "yes"
        ) {
            println!("Not sent.");
            return Ok(());
        }
    }
    send(found, kind, &note)?;
    println!("Sent. The answer will show in `ember missing`. Your time doesn't change by itself.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ember_core::{Event, EventKind, PromptStats};

    const T: i64 = 20_000 * DAY + 10 * 3_600;

    fn ev(ts: i64, project: &str, kind: EventKind) -> Event {
        Event {
            ts,
            project: project.into(),
            tool: "claude-code".into(),
            kind,
            diff: None,
            session: None,
        }
    }

    fn prompt(ts: i64) -> Event {
        ev(
            ts,
            "secret-game",
            EventKind::Prompt(PromptStats::from_text("fix the jump in player.gd please")),
        )
    }

    fn told() -> Control {
        Control {
            activity: Some(true),
            activity_told: true,
            activity_more: true,
            activity_programs: true,
            ..Default::default()
        }
    }

    fn here<'a>(control: &'a Control, pauses: &'a [(i64, Option<i64>)]) -> Here<'a> {
        Here {
            now: T + DAY,
            offset: 0,
            control,
            pauses,
            tools: &[],
            sees_desktop: true,
            signed_in: true,
            last_sync: Some(T + DAY),
        }
    }

    fn codes(f: &Found) -> Vec<&'static str> {
        f.causes.iter().map(|c| c.code).collect()
    }

    #[test]
    fn time_that_all_counted_needs_no_reason() {
        let c = told();
        let events: Vec<Event> = (0..11)
            .map(|i| ev(T + i * 60, "a", EventKind::TestRun))
            .collect();
        let f = look(&events, T, T + 600, &here(&c, &[]));
        assert_eq!(f.counted, 600);
        assert_eq!(codes(&f), Vec::<&str>::new());
        assert!(render(&f, 0).contains("All of it counted"));
    }

    #[test]
    fn a_pause_is_named_with_its_times() {
        let c = told();
        let events = [prompt(T - 7_200)];
        let f = look(
            &events,
            T,
            T + 3_600,
            &here(&c, &[(T - 60, Some(T + 1_800))]),
        );
        assert_eq!(codes(&f), ["paused", "nothing_logged"]);
        assert!(f.causes[0].text.contains("10:00 to 10:30"), "{f:?}");
        // All of it paused: nothing was going to be logged.
        let f = look(&events, T, T + 3_600, &here(&c, &[(T - 60, None)]));
        assert_eq!(codes(&f), ["paused"]);
    }

    #[test]
    fn before_ember_and_nothing_logged_are_not_the_same() {
        let c = told();
        let f = look::<Event>(&[], T, T + 600, &here(&c, &[]));
        assert_eq!(codes(&f), ["before_ember"]);
        let f = look(&[prompt(T + 9_000)], T, T + 600, &here(&c, &[]));
        assert_eq!(codes(&f), ["before_ember"]);
        let f = look(&[prompt(T - 9_000)], T, T + 600, &here(&c, &[]));
        assert_eq!(codes(&f), ["nothing_logged"]);
    }

    #[test]
    fn the_time_before_the_first_and_after_the_last_action_is_named() {
        let c = told();
        let events = [prompt(T + 1_800), prompt(T + 1_860)];
        let f = look(&events, T, T + 3_600, &here(&c, &[]));
        assert_eq!(codes(&f), ["before_ember", "quiet_since"]);
        // Paused since then: that says it already.
        let f = look(
            &events,
            T + 1_800,
            T + 3_600,
            &here(&c, &[(T + 1_900, None)]),
        );
        assert_eq!(codes(&f), ["paused"]);
    }

    #[test]
    fn a_break_counts_only_the_part_in_the_stretch() {
        let c = told();
        let events = [prompt(T - 3_600), prompt(T + 600), prompt(T + 660)];
        let f = look(&events, T, T + 660, &here(&c, &[]));
        let b = f.causes.iter().find(|c| c.code == "breaks").unwrap();
        assert!(b.text.contains("10m in all"), "{}", b.text);
    }

    #[test]
    fn what_is_switched_off_is_said() {
        let mut c = told();
        c.activity = Some(false);
        c.excluded.push(control::Excluded {
            path: "/x/secret".into(),
            project: "secret".into(),
        });
        let tools = [ToolSetup {
            tool: "cursor".into(),
            found: true,
            state: "off",
            label: None,
        }];
        let h = Here {
            tools: &tools,
            signed_in: false,
            ..here(&c, &[])
        };
        let f = look(&[prompt(T - 9_000)], T, T + 600, &h);
        assert_eq!(
            codes(&f),
            ["nothing_logged", "tool_off", "activity_off", "excluded"]
        );
    }

    #[test]
    fn a_report_never_carries_names_from_this_computer() {
        let mut c = told();
        c.excluded.push(control::Excluded {
            path: "/home/ada/secret".into(),
            project: "secret".into(),
        });
        let events = [
            prompt(T),
            ev(T + 60, "secret-game", EventKind::TestRun),
            ev(T + 120, "secret-game", EventKind::TestRun),
            ev(T + 90, "secret-two", EventKind::TestRun),
        ];
        let f = look(&events, T, T + 7_200, &here(&c, &[]));
        assert!(!f.projects.is_empty());
        let text = body(&f, "missing", "", &["claude-code".into()], 0).to_string();
        assert!(!text.contains("secret") && !text.contains("ada"), "{text}");
        assert!(text.contains("\"from\":\"10:00\"") && text.contains("connected: claude-code"));
    }

    #[test]
    fn a_whole_day_ends_at_24() {
        let c = told();
        let day = 20_000 * DAY;
        let f = look::<Event>(&[], day, day + DAY, &here(&c, &[]));
        assert_eq!(body(&f, "missing", "", &[], 0)["to"], "24:00");
    }

    #[test]
    fn the_stretch_is_checked() {
        let now = T + 1_800;
        let r = |a: &[&str]| range(a, now, 0);
        assert_eq!(r(&[]), Ok((20_000 * DAY, now)));
        assert_eq!(
            r(&["--start", "9:00", "--end", "10:00"]),
            Ok((T - 3_600, T))
        );
        assert!(r(&["--start", "11:00"]).is_err(), "in the future");
        assert!(r(&["--start", "10:00", "--end", "9:00"]).is_err());
        assert!(r(&["--date", "2026-02-31"]).is_err());
    }
}
