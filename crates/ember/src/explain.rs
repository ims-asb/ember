// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember explain`: where one day's time went, action by action, and which
//! rule decided each one. Other trackers give you a number; this shows the
//! working behind it, so a short day is never a mystery. Runs on the local log
//! only and sends nothing.

use std::collections::BTreeMap;

use ember_core::{Reason, Rules, Why};

/// Lines shown without `--all`.
const SHOWN: usize = 40;

/// One plain sentence for a reason.
pub fn sentence(reason: Reason, rules: &Rules) -> String {
    match reason {
        Reason::First => "first action, nothing before it to count from".into(),
        Reason::Working => "you were working: the gap since your last action counts".into(),
        Reason::Reading => "reading and testing after the AI finished".into(),
        Reason::Break(gap) => format!(
            "a break ({}): gaps over {} don't count ({} after the AI finished)",
            short(gap),
            short(rules.heartbeat_gap),
            short(rules.reply_window)
        ),
        Reason::ReadCap => {
            "only another prompt after the AI finished: reading time capped by its length".into()
        }
        Reason::Generic => format!(
            "a generic prompt (like \"continue\"): capped at {}",
            short(rules.generic_cap)
        ),
        Reason::Busy => "sent while the AI was still busy: counts the time it takes to type".into(),
        Reason::TypingSpent => "sent while the AI was still busy, but typing time is used up for now: capped until an edit, test or commit".into(),
        Reason::Streak => "prompt after prompt with no edit, test or commit: capped".into(),
        Reason::EmptyEdit => "an edit that changed no lines: ignored".into(),
        Reason::Blind => "a long run of edits nobody measured: capped".into(),
        Reason::CommitTooSoon => format!(
            "another commit within {}: earns nothing",
            short(rules.commit_gap)
        ),
        Reason::Active => "you were using the keyboard or mouse in a terminal, editor or AI app".into(),
        Reason::Art => "you were using the keyboard or mouse in an art app you chose".into(),
        Reason::ArtSpent => format!(
            "{} in art apps with no break of {}, so it stopped counting",
            short(rules.art_allowance),
            short(rules.art_break)
        ),
        Reason::Phone => format!(
            "read and typed on your phone after the AI finished: counts by its length, up to {}",
            short(rules.phone_cap)
        ),
        Reason::ActiveSpent => format!(
            "at the keyboard, but over {} of that with no edit, test or commit",
            short(rules.active_allowance)
        ),
    }
}

/// The short name of a capping rule, for the summary.
pub(crate) fn cap_name(reason: Reason) -> Option<&'static str> {
    match reason {
        Reason::ReadCap => Some("short replies after the AI finished"),
        Reason::Generic => Some("generic prompts"),
        Reason::Busy | Reason::TypingSpent => Some("prompts while the AI was busy"),
        Reason::Streak => Some("prompts with no hand work between"),
        Reason::Blind => Some("unmeasured edits"),
        Reason::CommitTooSoon => Some("commits too close together"),
        Reason::ActiveSpent => Some("time at the keyboard with no hand work"),
        Reason::ArtSpent => Some("art app time with no break"),
        Reason::Phone => Some("reading on your phone past the limit"),
        _ => None,
    }
}

/// Whether a line is worth showing without `--all`: something other than
/// plain counted work decided it.
fn notable(w: &Why) -> bool {
    !matches!(
        w.reason,
        Reason::Working | Reason::Reading | Reason::Active | Reason::Art
    )
}

/// The whole report. `whys` are one day's actions, already filtered to the
/// project asked for; `agent_alone` is the AI's solo time over the same.
pub fn render(
    whys: &[Why],
    agent_alone: i64,
    title: &str,
    offset_secs: i64,
    all: bool,
    rules: &Rules,
) -> String {
    let mut out = format!("Where your time went: {title} (local times)\n\n");
    if whys.is_empty() {
        out.push_str("No actions logged then. Run `ember doctor` if you expected some.\n");
        return out;
    }
    let counted: i64 = whys.iter().map(|w| w.earned).sum();
    // Split the way `ember report` does: inferred time is reading after the
    // AI, everything else is time you worked, capped or not.
    let reading: i64 = whys.iter().filter(|w| w.inferred).map(|w| w.earned).sum();
    let working = counted - reading;
    let actions = whys.iter().filter(|w| w.action != "active").count();
    out.push_str(&format!(
        "Counted: {} from {} action{}\n",
        long(counted),
        actions,
        plural(actions)
    ));
    out.push_str(&format!("  while you worked       {}\n", long(working)));
    out.push_str(&format!("  reading after the AI   {}\n", long(reading)));

    let breaks = whys
        .iter()
        .filter(|w| matches!(w.reason, Reason::Break(_)))
        .count();
    let mut caps: BTreeMap<&str, (i64, usize)> = BTreeMap::new();
    // A rule that took nothing off isn't listed: the page skips it too.
    for w in whys.iter().filter(|w| w.uncapped > w.earned) {
        if let Some(name) = cap_name(w.reason) {
            let c = caps.entry(name).or_default();
            c.0 += w.uncapped.saturating_sub(w.earned);
            c.1 += 1;
        }
    }
    out.push_str("\nNot counted:\n");
    out.push_str(&format!(
        "  {breaks} break{} between actions (Ember counts only the time between them)\n",
        plural(breaks)
    ));
    for (name, (secs, n)) in &caps {
        out.push_str(&format!("  {} off by rules: {name} ({n})\n", long(*secs)));
    }
    out.push_str(&format!(
        "  {} of the AI working alone (never counted as yours)\n",
        long(agent_alone)
    ));

    let lines: Vec<&Why> = whys.iter().filter(|w| all || notable(w)).collect();
    if lines.is_empty() {
        out.push_str("\nNo rule held anything back. `--all` lists every action.\n");
        return out;
    }
    out.push_str(if all {
        "\nEvery action:\n"
    } else {
        "\nWhere a break or a rule decided it (`--all` lists every action):\n"
    });
    let cut = if all { lines.len() } else { SHOWN };
    for w in lines.iter().take(cut) {
        let got = if w.uncapped > w.earned {
            format!("{} of {}", short(w.earned), short(w.uncapped))
        } else {
            short(w.earned)
        };
        out.push_str(&format!(
            "  {}  {:<16} {:<15} {:<6} {:>10}  {}\n",
            clock(w.ts + offset_secs),
            trim(&w.project, 16),
            trim(&w.tool, 15),
            w.action,
            got,
            sentence(w.reason, rules)
        ));
    }
    if lines.len() > cut {
        out.push_str(&format!(
            "  ...and {} more. `--all` lists every action.\n",
            lines.len() - cut
        ));
    }
    out
}

fn plural(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

/// `HH:MM` of a local timestamp.
pub(crate) fn clock(local: i64) -> String {
    let s = local.rem_euclid(86_400);
    format!("{:02}:{:02}", s / 3_600, (s % 3_600) / 60)
}

/// `1h 05m`, `12m`, or `0m`.
pub(crate) fn long(secs: i64) -> String {
    let m = secs.max(0) / 60;
    if m >= 60 {
        format!("{}h {:02}m", m / 60, m % 60)
    } else {
        format!("{m}m")
    }
}

/// `45s`, `4m 10s`, `2h 03m`: seconds matter for single actions.
pub(crate) fn short(secs: i64) -> String {
    let s = secs.max(0);
    if s < 60 {
        format!("{s}s")
    } else if s < 3_600 {
        if s % 60 == 0 {
            format!("{}m", s / 60)
        } else {
            format!("{}m {}s", s / 60, s % 60)
        }
    } else {
        long(s)
    }
}

fn trim(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(n - 1).collect();
        t.push('…');
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn why(ts: i64, earned: i64, uncapped: i64, reason: Reason) -> Why {
        Why {
            ts,
            project: "ember".into(),
            tool: "claude-code".into(),
            action: "prompt",
            earned,
            uncapped,
            reason,
            inferred: matches!(reason, Reason::Reading | Reason::ReadCap),
        }
    }

    #[test]
    fn summary_adds_up_and_shows_only_notable_lines() {
        let rules = Rules::default();
        let whys = vec![
            why(0, 0, 0, Reason::First),
            why(60, 60, 60, Reason::Working),
            why(400, 84, 300, Reason::ReadCap),
            why(5_000, 0, 0, Reason::Break(4_600)),
        ];
        let text = render(&whys, 600, "2026-12-09", 3_600, false, &rules);
        assert!(text.contains("Counted: 2m from 4 actions"), "{text}");
        assert!(text.contains("while you worked       1m"), "{text}");
        assert!(text.contains("1 break between actions"), "{text}");
        assert!(text.contains("3m off by rules: short replies"), "{text}");
        assert!(text.contains("10m of the AI working alone"), "{text}");
        // Local time: 3600 s ahead.
        assert!(text.contains("01:06"), "{text}");
        assert!(text.contains("1m 24s of 5m"), "{text}");
        assert!(text.contains("a break (1h 16m): gaps over 2m"), "{text}");
        // Plain working lines only show with --all.
        assert!(!text.contains("01:01"), "{text}");
        let all = render(&whys, 600, "2026-12-09", 3_600, true, &rules);
        assert!(all.contains("01:01"), "{all}");
    }

    #[test]
    fn long_lists_are_cut_without_all() {
        let rules = Rules::default();
        let whys: Vec<Why> = (0..50)
            .map(|i| why(i * 1_000, 0, 0, Reason::Break(1_000)))
            .collect();
        let text = render(&whys, 0, "d", 0, false, &rules);
        assert!(text.contains("...and 10 more"), "{text}");
        assert!(!render(&whys, 0, "d", 0, true, &rules).contains("more."));
    }

    #[test]
    fn an_empty_day_says_so() {
        let text = render(&[], 0, "d", 0, false, &Rules::default());
        assert!(text.contains("No actions logged"));
    }

    #[test]
    fn every_reason_has_a_sentence() {
        let rules = Rules::default();
        for r in [
            Reason::First,
            Reason::Working,
            Reason::Reading,
            Reason::Break(500),
            Reason::ReadCap,
            Reason::Generic,
            Reason::Busy,
            Reason::TypingSpent,
            Reason::Streak,
            Reason::EmptyEdit,
            Reason::Blind,
            Reason::CommitTooSoon,
            Reason::Active,
            Reason::ActiveSpent,
            Reason::Art,
            Reason::ArtSpent,
            Reason::Phone,
        ] {
            assert!(!sentence(r, &rules).is_empty());
        }
    }
}

#[cfg(test)]
mod reading_split {
    use super::*;
    use ember_core::{credit, DiffStat, Event, EventKind, PromptStats};

    fn ev(ts: i64, tool: &str, kind: EventKind, diff: Option<DiffStat>) -> Event {
        Event {
            ts,
            project: "game".into(),
            tool: tool.into(),
            kind,
            diff,
            session: None,
        }
    }

    /// Hand edits, each followed 100 s later by "continue" to the agent, which
    /// never finishes in between. No time is "reading after the AI": `ember
    /// report` says inferred 0, so `ember explain` must say 0 too.
    #[test]
    fn a_capped_working_gap_is_not_reading_after_the_ai() {
        let rules = Rules::default();
        let mut events = Vec::new();
        for i in 0..10 {
            let t = i * 200;
            let lines = DiffStat {
                added: 5 + i as u32,
                removed: 1,
                bytes: 120,
                ..Default::default()
            };
            events.push(ev(t, "vscode", EventKind::HumanEdit, Some(lines)));
            events.push(ev(
                t + 100,
                "claude-code",
                EventKind::Prompt(PromptStats::from_text("continue")),
                None,
            ));
        }
        let t = &credit(&events, rules)["game"];
        assert_eq!(t.inferred, 0, "ember report: nothing inferred");
        let text = render(
            &ember_core::explain(&events, rules),
            0,
            "d",
            0,
            false,
            &rules,
        );
        assert!(
            text.contains("reading after the AI   0m"),
            "credited {}s, inferred {}s\n{text}",
            t.credited,
            t.inferred
        );
    }

    /// A phone prompt that counted in full had nothing taken off, so no rule
    /// is listed for it.
    #[test]
    fn a_rule_that_took_nothing_off_is_not_listed() {
        let rules = Rules::default();
        let words = |phone| {
            EventKind::Prompt(PromptStats {
                chars: 50,
                words: 10,
                phone,
                ..Default::default()
            })
        };
        let events = [
            ev(0, "claude-code", words(false), None),
            ev(100, "claude-code", EventKind::AgentStop, None),
            ev(700, "claude-code", words(true), None),
        ];
        let whys = ember_core::explain(&events, rules);
        assert_eq!(whys[1].reason, Reason::Phone);
        let text = render(&whys, 0, "d", 0, false, &rules);
        assert!(!text.contains("off by rules"), "{text}");
    }

    /// The same with no AI at all: a long run of unmeasured edits (rule 10).
    #[test]
    fn unmeasured_edits_are_not_reading_after_the_ai() {
        let rules = Rules::default();
        let events: Vec<Event> = (0..25)
            .map(|i| ev(i * 100, "vscode", EventKind::HumanEdit, None))
            .collect();
        let t = &credit(&events, rules)["game"];
        assert_eq!(t.inferred, 0, "ember report: nothing inferred");
        let text = render(
            &ember_core::explain(&events, rules),
            0,
            "d",
            0,
            false,
            &rules,
        );
        assert!(
            text.contains("reading after the AI   0m"),
            "credited {}s, inferred {}s\n{text}",
            t.credited,
            t.inferred
        );
    }
}
