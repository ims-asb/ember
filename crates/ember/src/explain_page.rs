// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! The page `ember explain --web` opens: each day as a timeline, every stretch
//! of it counted or not, and the rule that decided it.
//!
//! It is one private file on this computer. The server never gets single
//! actions, so it could not draw this, and the page loads nothing from the web.
//! The rules themselves stay in `ember_core`: this only draws what
//! [`ember_core::explain`] says, in the words of [`explain::sentence`].

use std::collections::BTreeMap;
use std::path::PathBuf;

use ember_core::{explain as whys_of, utc_date, Block, Filing, Reason, Rules, Why};

use crate::explain::{cap_name, clock, long, sentence, short};
use crate::{store, sync, tz};

const DAY: i64 = 86_400;
const FONT: &[u8] = include_bytes!("../../../site/fonts/figtree-latin.woff2");

/// What a stretch came to. Read from the seconds, not from the rule, so a new
/// rule shows up right without a change here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Counted,
    Part,
    Not,
    /// The AI on its own.
    Ai,
}

impl Outcome {
    fn class(self) -> &'static str {
        match self {
            Outcome::Counted => "yes",
            Outcome::Part => "part",
            Outcome::Not => "no",
            Outcome::Ai => "ai",
        }
    }
}

/// One line of the page.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Stretch {
    start: i64,
    end: i64,
    earned: i64,
    outcome: Outcome,
    project: String,
    /// The tools of its actions, in the order they first showed up.
    tools: Vec<String>,
    actions: usize,
    /// The deciding rule; none for the AI's own time.
    reason: Option<Reason>,
}

impl Stretch {
    fn of(w: &Why) -> Self {
        // The gap this action ended: what it could have earned, or the break.
        let len = match w.reason {
            Reason::Break(gap) => gap,
            _ => w.uncapped.max(w.earned),
        };
        Stretch {
            start: w.ts.saturating_sub(len.max(0)),
            end: w.ts,
            earned: w.earned,
            outcome: if w.earned <= 0 {
                Outcome::Not
            } else if w.earned < w.uncapped {
                Outcome::Part
            } else {
                Outcome::Counted
            },
            project: w.project.clone(),
            tools: vec![w.tool.clone()],
            actions: 1,
            reason: Some(w.reason),
        }
    }

    fn ai(b: Block) -> Self {
        Stretch {
            start: b.start,
            end: b.end,
            earned: 0,
            outcome: Outcome::Ai,
            project: b.project,
            tools: vec![b.tool],
            actions: 0,
            reason: None,
        }
    }

    fn is_break(&self) -> bool {
        matches!(self.reason, Some(Reason::Break(_)))
    }

    /// The style of its mark: a rule holding time back looks different from
    /// there being nothing to count.
    fn class(&self) -> &'static str {
        if self.is_break() || (self.outcome == Outcome::Not && self.start == self.end) {
            "no gap"
        } else {
            self.outcome.class()
        }
    }

    /// Whether `next` carries straight on from this one: same place, same
    /// rule, no time between.
    fn joins(&self, next: &Stretch) -> bool {
        self.reason.is_some()
            && self.reason == next.reason
            && self.outcome == next.outcome
            && self.project == next.project
            && !self.is_break()
            && (self.end == next.start || self.reason == Some(Reason::EmptyEdit))
    }
}

struct Day {
    /// Local `YYYY-MM-DD`.
    date: String,
    stretches: Vec<Stretch>,
    counted: i64,
    ai: i64,
    /// Per capping rule: seconds it took off, and how often.
    caps: BTreeMap<&'static str, (i64, usize)>,
}

/// `alone` is when the AI worked on its own that day.
fn day<E: Filing>(
    date: String,
    events: &[E],
    alone: Vec<Block>,
    project: Option<&str>,
    rules: Rules,
) -> Day {
    let wanted = |p: &str| project.is_none_or(|want| want == p);
    // Credit the whole day, then pick the project: switching projects affects
    // what each one earns.
    let mut stretches: Vec<Stretch> = Vec::new();
    let (mut counted, mut caps) = (0, BTreeMap::<_, (i64, usize)>::new());
    for w in whys_of(events, rules).iter().filter(|w| wanted(&w.project)) {
        counted += w.earned;
        if w.uncapped > w.earned {
            let c = caps
                .entry(cap_name(w.reason).unwrap_or("other rules"))
                .or_default();
            c.0 += w.uncapped - w.earned;
            c.1 += 1;
        }
        let next = Stretch::of(w);
        match stretches.last_mut() {
            Some(last) if last.joins(&next) => {
                last.end = next.end;
                last.earned += next.earned;
                last.actions += 1;
                for t in next.tools {
                    if !last.tools.contains(&t) {
                        last.tools.push(t);
                    }
                }
            }
            _ => stretches.push(next),
        }
    }
    let mut ai = 0;
    for b in alone.into_iter().filter(|b| wanted(&b.project)) {
        ai += b.end - b.start;
        stretches.push(Stretch::ai(b));
    }
    stretches.sort_by_key(|s| (s.start, s.end));
    Day {
        date,
        stretches,
        counted,
        ai,
        caps,
    }
}

pub(crate) fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub(crate) fn base64(bytes: &[u8]) -> String {
    const SET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = c
            .iter()
            .fold(0u32, |n, b| n << 8 | u32::from(*b))
            .wrapping_shl(8 * (3 - c.len() as u32));
        for i in 0..4 {
            if i <= c.len() {
                out.push(SET[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// `Wed` and `23 Dec` for a local `YYYY-MM-DD`.
fn day_name(date: &str) -> (&'static str, String) {
    const WEEK: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTH: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let ts = midnight(date).unwrap_or(0);
    let month = date.get(5..7).and_then(|m| m.parse::<usize>().ok());
    (
        WEEK[ts.div_euclid(DAY).rem_euclid(7) as usize],
        format!(
            "{} {}",
            date.get(8..).unwrap_or("").trim_start_matches('0'),
            MONTH[month.unwrap_or(1).clamp(1, 12) - 1]
        ),
    )
}

/// The start of `YYYY-MM-DD`, as if it were UTC.
fn midnight(date: &str) -> Option<i64> {
    ember_core::parse_rfc3339(&format!("{date}T00:00:00Z"))
}

/// Hours and minutes, or seconds when that is all there is.
fn brief(secs: i64) -> String {
    if (1..60).contains(&secs) {
        short(secs)
    } else {
        long(secs)
    }
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

fn row(id: &str, s: &Stretch, offset: i64, rules: &Rules) -> String {
    let (from, to) = (clock(s.start + offset), clock(s.end + offset));
    let when = if from == to {
        from
    } else {
        format!("{from}&ndash;{to}")
    };
    let len = s.end - s.start;
    let (amount, verdict) = match s.outcome {
        Outcome::Counted => (short(s.earned), "counted".to_string()),
        Outcome::Part => (short(s.earned), format!("counted of {}", short(len))),
        Outcome::Not => (short(len), "not counted".to_string()),
        Outcome::Ai => (short(len), "AI alone".to_string()),
    };
    let why = match s.reason {
        Some(r) => capital(&sentence(r, rules)),
        None => "The AI was working on its own: never counted as yours".into(),
    };
    let actions = if s.actions > 1 {
        format!(" &middot; {} actions", s.actions)
    } else {
        String::new()
    };
    format!(
        "<li id={id} class='{}'><time>{when}</time><div class=got><b>{amount}</b> {verdict}</div>\
         <div class=why>{}<small>{} &middot; {}{actions}</small></div></li>",
        s.class(),
        esc(&why),
        esc(&s.project),
        esc(&s.tools.join(", ")),
    )
}

/// The day as two lanes, zoomed to the hours that have something in them.
fn strip(n: usize, d: &Day, offset: i64) -> String {
    let local = |t: i64| t + offset;
    let base = midnight(&d.date).unwrap_or(0);
    let hour = |t: i64| (local(t) - base).clamp(0, DAY);
    let first = d.stretches.iter().map(|s| hour(s.start)).min().unwrap_or(0);
    let last = d.stretches.iter().map(|s| hour(s.end)).max().unwrap_or(DAY);
    let from = first / 3_600;
    let to = (last + 3_599) / 3_600;
    let to = to.max(from + 1);
    let span = ((to - from) * 3_600) as f64;
    let at = |secs: i64| (secs - from * 3_600) as f64 / span * 100.0;
    let (mut you, mut ai) = (String::new(), String::new());
    let mut mark = |i: usize, s: &Stretch, start: i64, end: i64, class: &str| {
        if end <= start {
            return;
        }
        let lane = if s.outcome == Outcome::Ai {
            &mut ai
        } else {
            &mut you
        };
        lane.push_str(&format!(
            "<a href='#d{n}r{i}' tabindex=-1 class='{class}' style='left:{:.3}%;width:{:.3}%' \
             title='{} {}'></a>",
            at(hour(start)),
            at(hour(end)) - at(hour(start)),
            clock(local(s.start)),
            esc(&s.project).replace('\'', "&#39;"),
        ));
    };
    for (i, s) in d.stretches.iter().enumerate() {
        match s.outcome {
            Outcome::Part => {
                // The credit sits at the end of the gap, next to the action.
                // Joined stretches show their total the same way.
                mark(i, s, s.start, s.end - s.earned, "no");
                mark(i, s, s.end - s.earned, s.end, "yes");
            }
            _ => mark(i, s, s.start, s.end, s.class()),
        }
    }
    let hours = to - from;
    let step = (hours + 7) / 8;
    let axis: String = (0..=hours)
        .step_by(step as usize)
        .map(|h| {
            format!(
                "<span{} style='left:{:.3}%'>{}</span>",
                if h == hours { " class=end" } else { "" },
                h as f64 / hours as f64 * 100.0,
                from + h
            )
        })
        .collect();
    format!(
        "<div class=strip aria-hidden=true><i>You</i><div class=lane>{you}</div>\
         <i>AI</i><div class='lane thin'>{ai}</div><i></i><div class=axis>{axis}</div></div>\
         <p class=key aria-hidden=true><span class=yes>counted</span><span class=no>held back by a rule</span>\
         <span class=gap>break</span><span class=ai>AI alone</span></p>"
    )
}

fn section(n: usize, d: &Day, offset: i64, rules: &Rules) -> String {
    let (week, date) = day_name(&d.date);
    let mut out = format!("<section id=d{n}><h2>{week} {date}</h2>");
    if d.stretches.is_empty() {
        out.push_str("<p>Nothing logged this day.</p></section>");
        return out;
    }
    let held: i64 = d.caps.values().map(|c| c.0).sum();
    out.push_str(&format!(
        "<p class=sum><b>{}</b> counted</p><p class=rest>{} held back by rules &middot; {} AI alone</p>",
        long(d.counted),
        brief(held),
        brief(d.ai)
    ));
    out.push_str(&strip(n, d, offset));
    if !d.caps.is_empty() {
        let mut caps: Vec<_> = d.caps.iter().collect();
        caps.sort_by_key(|(_, c)| -c.0);
        out.push_str("<h3>Held back by rules</h3><table>");
        for (name, (secs, times)) in caps {
            out.push_str(&format!(
                "<tr><td>{}<td>{times}&times;<td>{}",
                capital(name),
                short(*secs)
            ));
        }
        out.push_str("</table>");
    }
    out.push_str("<h3>Every stretch</h3><ol>");
    for (i, s) in d.stretches.iter().enumerate() {
        out.push_str(&row(&format!("d{n}r{i}"), s, offset, rules));
    }
    out.push_str("</ol></section>");
    out
}

const CSS: &str = include_str!("explain_page.css");
const JS: &str = include_str!("explain_page.js");

/// The page for the `days` days up to and including `last` (local
/// `YYYY-MM-DD`). Each day is cut at local midnight and credited on its own,
/// like `ember explain` and a sync, so the totals match.
pub fn render<E: Filing + Clone>(
    events: &[E],
    last: &str,
    days: i64,
    project: Option<&str>,
    offset: i64,
    rules: Rules,
) -> Result<String, String> {
    let end = midnight(last).ok_or(format!("`{last}` is not a date"))?;
    let mut by_day: BTreeMap<String, Vec<E>> = (0..days.max(1))
        .map(|i| (utc_date(end - i * DAY), Vec::new()))
        .collect();
    for e in events {
        if let Some(v) = by_day.get_mut(&utc_date(e.event().ts + offset)) {
            v.push(e.clone());
        }
    }
    let mut alone = ember_core::agent_alone_by_day_at(events, rules, offset);
    let days: Vec<Day> = by_day
        .into_iter()
        .map(|(date, ev)| {
            let alone = alone.remove(&date).unwrap_or_default();
            day(date, &ev, alone, project, rules)
        })
        .collect();
    let most = days.iter().map(|d| d.counted).max().unwrap_or(0).max(1);
    let mut nav = String::new();
    let mut body = String::new();
    for (n, d) in days.iter().enumerate() {
        let (week, date) = day_name(&d.date);
        nav.push_str(&format!(
            "<a href='#d{n}'><span class=col><i style='height:{}%'></i></span>\
             <b>{week}</b> <span>{date}</span> <span>{}</span></a>",
            d.counted * 100 / most,
            long(d.counted)
        ));
        body.push_str(&section(n, d, offset, &rules));
    }
    let what = project.map_or("All projects".to_string(), esc);
    Ok(frame(
        "Why did this count?",
        "",
        &format!(
            "<h1>Why did this count?</h1>\
             <p class=rest>{what} &middot; local times &middot; this file is only on your computer</p>\
             <nav aria-label=Days>{nav}</nav>\
             <div id=show role=group aria-label='Show' hidden><button data-show=all aria-pressed=true>All</button>\
             <button data-show=yes aria-pressed=false>Counted</button>\
             <button data-show=no aria-pressed=false>Not counted</button></div>\
             {body}"
        ),
        JS,
    ))
}

/// A whole private page: `body` under Ember's name, in its font and colours. It
/// loads nothing from the web.
pub(crate) fn frame(title: &str, css: &str, body: &str, js: &str) -> String {
    format!(
        "<!doctype html><html lang=en><head><meta charset=utf-8>\
         <meta name=viewport content='width=device-width,initial-scale=1'>\
         <meta name=referrer content=no-referrer>\
         <title>{title} ember</title>\
         <style>@font-face{{font-family:Figtree;font-weight:300 900;src:url(data:font/woff2;base64,{font}) format('woff2')}}\n{CSS}{css}</style></head>\
         <body><header><svg viewBox='0 0 100 100' aria-hidden=true>\
         <g fill='#ff8c37'><rect x=10 y=12 width=20 height=76 rx=5 /><rect x=10 y=12 width=56 height=20 rx=5 />\
         <rect x=72 y=12 width=18 height=20 rx=5 /><rect x=10 y=68 width=80 height=20 rx=5 /></g>\
         <rect x=10 y=40 width=62 height=20 rx=5 fill='#ec3750'/></svg>ember</header>\
         <main>{body}</main><script>{js}</script></body></html>\n",
        font = base64(FONT),
    )
}

/// Today in local time, `YYYY-MM-DD`.
pub fn today(offset: i64) -> String {
    utc_date(store::now() + offset)
}

/// Write the page for the local log to `out`, or to `explain.html` in the data
/// folder. Only you can read the file.
pub fn write(
    last: Option<&str>,
    days: i64,
    project: Option<&str>,
    out: Option<PathBuf>,
) -> Result<PathBuf, String> {
    let offset = i64::from(tz::utc_offset_minutes()) * 60;
    // Moved time shows under the project it was moved to.
    let events = store::load_filed()?;
    let last = last.map_or_else(|| today(offset), String::from);
    let page = render(&events, &last, days, project, offset, Rules::default())?;
    let path = match out {
        Some(p) => p,
        None => store::ensure_dir()?.join("explain.html"),
    };
    store::write_private(&path, &page)?;
    Ok(path)
}

/// Write the last week's page and open it in the browser.
pub fn open_week() -> Result<PathBuf, String> {
    let path = write(None, 7, None, None)?;
    sync::open_in_browser(&path.to_string_lossy());
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ember_core::blocks::agent_alone;
    use ember_core::{credit, DiffStat, Event, EventKind, Filed, PromptStats};

    /// 2026-12-09 00:00 UTC.
    const D9: i64 = 1_796_774_400;

    fn ev(ts: i64, project: &str, kind: EventKind) -> Event {
        let diff = matches!(kind, EventKind::HumanEdit).then_some(DiffStat {
            added: 5 + (ts % 90) as u32,
            removed: 1,
            bytes: 90,
            ..Default::default()
        });
        Event {
            ts: D9 + ts,
            project: project.into(),
            tool: "claude-code".into(),
            kind,
            diff,
            session: None,
        }
    }

    fn prompt(text: &str) -> EventKind {
        EventKind::Prompt(PromptStats::from_text(text))
    }

    /// Three edits, a prompt, 10 minutes of AI, "continue" 4 minutes after it
    /// stops, then a long break.
    fn sample() -> Vec<Event> {
        vec![
            ev(36_000, "game", EventKind::HumanEdit),
            ev(36_060, "game", EventKind::HumanEdit),
            ev(36_160, "game", EventKind::HumanEdit),
            ev(36_200, "game", prompt("add a jump to player.rs please")),
            ev(36_800, "game", EventKind::AgentStop),
            ev(37_040, "game", prompt("continue")),
            ev(50_000, "site", EventKind::HumanEdit),
            ev(57_000, "game", EventKind::Commit),
        ]
    }

    #[test]
    fn stretches_add_up_to_the_credit() {
        let rules = Rules::default();
        let alone = agent_alone(&sample(), rules);
        let d = day("2026-12-09".into(), &sample(), alone, None, rules);
        let totals = credit(&sample(), rules);
        let earned: i64 = d.stretches.iter().map(|s| s.earned).sum();
        assert_eq!(earned, totals.values().map(|t| t.credited).sum::<i64>());
        assert_eq!(earned, d.counted);
        assert_eq!(d.ai, totals.values().map(|t| t.agent_alone).sum::<i64>());
        // The two edits ran on from each other: one stretch.
        let work = &d.stretches[1];
        assert_eq!((work.outcome, work.earned), (Outcome::Counted, 200));
        assert_eq!((work.actions, work.tools.len()), (3, 1));
        assert_eq!(work.end - work.start, work.earned);
        // Your own stretches never cover the same second twice.
        let mut yours: Vec<_> = d
            .stretches
            .iter()
            .filter(|s| s.outcome != Outcome::Ai)
            .collect();
        yours.sort_by_key(|s| s.start);
        assert!(yours.windows(2).all(|w| w[0].end <= w[1].start));
    }

    #[test]
    fn a_capped_stretch_says_how_much_and_why() {
        let html = render(&sample(), "2026-12-09", 1, None, 0, Rules::default()).unwrap();
        assert!(html.contains("counted of 4m"), "{html}");
        assert!(html.contains("A generic prompt"), "{html}");
        assert!(html.contains("10m</b> AI alone"), "{html}");
        assert!(html.contains("A break ("), "{html}");
        assert!(html.contains("not counted"), "{html}");
    }

    /// The morning's `game` time is moved to `jump`, as `load_filed` gives it.
    /// The move entries are kept in, to check that they never show.
    #[test]
    fn moved_time_shows_under_its_new_project_and_the_move_is_no_action() {
        let rules = Rules::default();
        let (start, end) = (D9 + 36_000, D9 + 37_040);
        let mut log = sample();
        log.push(ev(
            57_030,
            "game",
            EventKind::MovedOut {
                id: 8,
                start,
                end,
                secs: 260,
            },
        ));
        log.push(ev(
            57_060,
            "jump",
            EventKind::MovedIn {
                id: 8,
                from: "game".into(),
                start,
                end,
                secs: 260,
            },
        ));
        let filed: Vec<Filed> = log
            .into_iter()
            .map(|event| Filed {
                project: if event.ts <= end {
                    "jump".into()
                } else {
                    event.project.clone()
                },
                event,
                budget: None,
            })
            .collect();
        let date = || "2026-12-09".to_string();
        let before = day(
            date(),
            &sample(),
            agent_alone(&sample(), rules),
            None,
            rules,
        );
        let after = day(date(), &filed, agent_alone(&filed, rules), None, rules);
        assert_eq!((after.counted, after.ai), (260, 600));
        assert_eq!((after.counted, after.ai), (before.counted, before.ai));
        assert_eq!(after.stretches.len(), before.stretches.len());
        let jump = day(
            date(),
            &filed,
            agent_alone(&filed, rules),
            Some("jump"),
            rules,
        );
        assert_eq!((jump.counted, jump.ai), (260, 600));
        let game = day(
            date(),
            &filed,
            agent_alone(&filed, rules),
            Some("game"),
            rules,
        );
        assert_eq!((game.counted, game.ai, game.stretches.len()), (0, 0, 1));
    }

    #[test]
    fn a_project_filter_hides_the_others() {
        let html = render(
            &sample(),
            "2026-12-09",
            1,
            Some("game"),
            0,
            Rules::default(),
        )
        .unwrap();
        assert!(html.contains("game &middot;") && !html.contains("site &middot;"));
    }

    #[test]
    fn days_are_local_and_empty_ones_say_so() {
        // 23:30 UTC on the 9th is the 10th in UTC+8.
        let late = vec![ev(84_600, "game", EventKind::Commit)];
        let html = render(&late, "2026-12-10", 2, None, 8 * 3_600, Rules::default()).unwrap();
        assert!(html.contains("<h2>Wed 9 Dec</h2><p>Nothing logged"));
        assert!(html.contains("<h2>Thu 10 Dec</h2><p class=sum>"));
        assert!(html.contains("<time>07:30</time>"));
        assert!(render(&late, "2026-99-10", 2, None, 0, Rules::default()).is_err());
    }

    #[test]
    fn names_cannot_become_markup_and_nothing_loads_from_the_web() {
        let mut events = sample();
        for e in &mut events {
            e.project = "<img src=x onerror=alert(1)>'\"".into();
            e.tool = "</script><script>".into();
        }
        let html = render(&events, "2026-12-09", 1, None, 0, Rules::default()).unwrap();
        assert!(!html.contains("<img") && !html.contains("</script><script>"));
        assert!(!html.contains("'\"") && !html.contains(">'&quot;"));
        assert!(!html.contains("http:") && !html.contains("https:"));
    }

    #[test]
    fn base64_matches_the_standard() {
        for (raw, want) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(raw.as_bytes()), want);
        }
    }
}
