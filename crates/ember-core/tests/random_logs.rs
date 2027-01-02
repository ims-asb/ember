// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Random logs and random damage. Anyone can post a receipt to the server, so
//! nothing in one may crash it, and some sums must hold whatever the log says.
//!
//! The logs come from a seeded generator: a failure names its seed, and the same
//! seed always makes the same log. `EMBER_RANDOM_LOGS=20000` runs more of them.

use ember_core::event::{PromptStats, BAG_SLOTS, OWN_PROGRAM_TOOL};
use ember_core::receipt::{self, Commit, Nearby, Receipt, Seal};
use ember_core::{analyze, blocks, credit, credit_with_tools, explain, pieces, report};
use ember_core::{DiffStat, Entry, Event, EventKind, Rules, SegmentEntry, ACTIVITY_TOOL};

/// SplitMix64: small, and good enough to pick test cases.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    /// Below `n`.
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    /// True about once in `n` times.
    fn one_in(&mut self, n: u64) -> bool {
        self.below(n) == 0
    }
    fn pick<'a, T: ?Sized>(&mut self, from: &[&'a T]) -> &'a T {
        from[self.below(from.len() as u64) as usize]
    }
}

fn cases() -> u64 {
    std::env::var("EMBER_RANDOM_LOGS")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(400)
}

const START: i64 = 1_750_000_000;

/// Times no real clock shows, next to the edges of what fits.
fn odd_time(rng: &mut Rng) -> i64 {
    match rng.below(8) {
        0 => i64::MIN,
        1 => i64::MAX,
        2 => i64::MIN + rng.below(100_000) as i64,
        3 => i64::MAX - rng.below(100_000) as i64,
        4 => 0,
        5 => -1,
        6 => rng.next() as i64,
        _ => START,
    }
}

fn odd_u32(rng: &mut Rng) -> u32 {
    match rng.below(4) {
        0 => 0,
        1 => u32::MAX,
        2 => rng.next() as u32,
        _ => rng.below(200) as u32,
    }
}

fn prompt(rng: &mut Rng, hostile: bool) -> PromptStats {
    let words = [
        "fix", "the", "parser", "login", "ember", "é", "日本", "tests",
    ];
    let text: Vec<&str> = (0..1 + rng.below(30)).map(|_| rng.pick(&words)).collect();
    let mut p = PromptStats::from_text(&text.join(" "));
    if rng.one_in(2) {
        p.sim = Some(rng.next());
        p.bag = Some([0u16; BAG_SLOTS].map(|_| rng.next() as u16));
    }
    if hostile && rng.one_in(3) {
        (p.chars, p.words) = (odd_u32(rng), odd_u32(rng));
    }
    p
}

fn event(rng: &mut Rng, ts: i64, hostile: bool) -> Event {
    let diff = |rng: &mut Rng| {
        rng.one_in(2).then(|| {
            let n = |rng: &mut Rng| match hostile {
                true => odd_u32(rng),
                false => rng.below(60) as u32,
            };
            DiffStat {
                added: n(rng),
                removed: n(rng),
                bytes: u64::from(n(rng)) * if hostile { u64::from(u32::MAX) } else { 1 },
                files: n(rng),
                secs: n(rng),
            }
        })
    };
    let secs = if hostile {
        odd_u32(rng)
    } else {
        rng.below(300) as u32
    };
    let edge = |rng: &mut Rng| match hostile {
        true => odd_time(rng),
        false => START + rng.below(86_400) as i64,
    };
    let kind = match rng.below(if hostile { 12 } else { 9 }) {
        0 | 1 => EventKind::Prompt(prompt(rng, hostile)),
        2 => EventKind::AgentStop,
        3 => EventKind::AgentTool,
        4 | 5 => EventKind::HumanEdit,
        6 => EventKind::TestRun,
        7 => EventKind::Commit,
        8 => EventKind::Active { secs },
        9 => EventKind::MovedOut {
            id: rng.below(4),
            start: edge(rng),
            end: edge(rng),
            secs: edge(rng),
        },
        10 => EventKind::MovedIn {
            id: rng.below(4),
            from: rng.pick(&["game", "site"]).into(),
            start: edge(rng),
            end: edge(rng),
            secs: edge(rng),
        },
        _ => EventKind::MoveUndone { id: rng.below(4) },
    };
    let tool = match kind {
        EventKind::Active { .. } => {
            rng.pick(&[ACTIVITY_TOOL, OWN_PROGRAM_TOOL, "blender", "krita"])
        }
        _ => rng.pick(&["claude-code", "codex", "vscode", "chatgpt-web", "git", "é"]),
    };
    Event {
        ts,
        project: rng.pick(&["game", "site", "日本"]).into(),
        tool: tool.into(),
        diff: diff(rng),
        session: rng.one_in(2).then(|| rng.below(3) as u32),
        kind,
    }
}

/// A log of up to `most` events. A hostile one has impossible times and sizes.
fn log(rng: &mut Rng, most: u64, hostile: bool) -> Vec<Event> {
    let mut ts = START;
    (0..1 + rng.below(most))
        .map(|_| {
            ts += match rng.below(10) {
                0 => 0,
                1..=6 => rng.below(120) as i64,
                7 | 8 => rng.below(1_200) as i64,
                _ => rng.below(20_000) as i64,
            };
            let at = if hostile && rng.one_in(6) {
                odd_time(rng)
            } else {
                ts
            };
            event(rng, at, hostile)
        })
        .collect()
}

fn chain(events: Vec<Event>) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    for e in events {
        let next = Entry::next(out.last(), e);
        out.push(next);
    }
    out
}

/// Change a receipt the way someone with a text editor could.
fn damage(rng: &mut Rng, r: &mut Receipt) {
    for _ in 0..rng.below(4) {
        match rng.below(9) {
            0 => r.entries.reverse(),
            1 => {
                let keep = rng.below(r.entries.len() as u64 + 1) as usize;
                r.entries.truncate(keep);
            }
            2 => {
                if let Some(last) = r.entries.last().cloned() {
                    r.entries.push(last);
                }
            }
            3 => r.from = odd_time(rng),
            4 => r.to = odd_time(rng),
            5 => r.claimed_secs = odd_time(rng),
            6 => {
                for e in &mut r.entries {
                    if let SegmentEntry::Full(full) = e {
                        if rng.one_in(3) {
                            *e = SegmentEntry::redact_bare(full);
                        }
                    }
                }
            }
            7 => {
                for e in &mut r.entries {
                    if let SegmentEntry::Full(full) = e {
                        if rng.one_in(5) {
                            full.seq = rng.next();
                            full.hash = rng.pick(&["", "é", "abc"]).into();
                        }
                    }
                }
            }
            _ => r.seals.push(Seal {
                user: rng.next() as i64,
                entries: odd_time(rng),
                head: "é".into(),
                time: odd_time(rng),
                mac: String::new(),
            }),
        }
    }
}

fn receipt_of(rng: &mut Rng, hostile: bool) -> Receipt {
    let ledger = chain(log(rng, 60, hostile));
    let commits = (0..rng.below(5))
        .map(|i| Commit {
            hash: if hostile {
                rng.pick(&["", "é", "日本日本日本"]).into()
            } else {
                format!("{i:040x}")
            },
            time: if hostile {
                odd_time(rng)
            } else {
                START + rng.below(50_000) as i64
            },
            subject: "wip".into(),
            stat: None,
        })
        .collect();
    let (from, to) = (START - 86_400, START + 7 * 86_400);
    let mut r = receipt::build(&ledger, "game", from, to, commits);
    if hostile {
        damage(rng, &mut r);
    }
    r
}

/// Everything the server works out about a receipt it was sent.
fn look_at(r: &Receipt, other: &Receipt) {
    let ai: Vec<i64> = receipt::ai_times(other).map(|(_, ts)| ts).collect();
    let review = receipt::review_beside(r, &ai);
    let nearby = Nearby {
        events: receipt::counted_events(other)
            .into_iter()
            .map(|(_, e)| e)
            .collect(),
        verified: receipt::credited_intervals(other),
        typing: receipt::typing_only(other),
        active: receipt::doubted(other, &ai),
        ai,
        art: receipt::art_time(other),
        held_elsewhere: receipt::credited_intervals(other),
    };
    receipt::nearby_holds(r, &nearby);
    receipt::other_log(r, other);
    receipt::card_facts(r);
    receipt::tool_secs(r);
    receipt::moves(r);
    receipt::moved_in_intervals(r);
    receipt::other_projects(r);
    r.event_span();
    let now = Some(START + 86_400);
    let analysis = analyze::analyze(
        r,
        &analyze::Context {
            now,
            prior: Vec::new(),
        },
    );
    report::render_html(r, &review, &analysis);
}

/// Run `check` on many seeds, and say which one failed.
fn for_each_seed(check: impl Fn(&mut Rng) + std::panic::RefUnwindSafe) {
    for seed in 0..cases() {
        let ran = std::panic::catch_unwind(|| check(&mut Rng(seed)));
        assert!(ran.is_ok(), "failed on seed {seed} (the reason is above)");
    }
}

#[test]
fn no_receipt_can_crash_the_server() {
    for_each_seed(|rng| {
        let (r, other) = (receipt_of(rng, true), receipt_of(rng, true));
        look_at(&r, &other);
    });
}

#[test]
fn no_log_can_crash_the_credit_rules() {
    for_each_seed(|rng| {
        let events = log(rng, 80, true);
        explain(&events, Rules::default());
        pieces(&events, Rules::default());
        blocks(&events, Rules::default());
        ember_core::credit_by_day(&events, Rules::default());
    });
}

/// The numbers a person sees in different places are the same number.
#[test]
fn every_total_adds_up() {
    for_each_seed(|rng| {
        let events = log(rng, 80, false);
        let (totals, by_tool) = credit_with_tools(&events, Rules::default());
        let credited: i64 = totals.values().map(|t| t.credited).sum();
        assert_eq!(by_tool.values().sum::<i64>(), credited, "by tool");
        let explained: i64 = explain(&events, Rules::default())
            .iter()
            .map(|w| w.earned)
            .sum();
        assert_eq!(explained, credited, "explained");

        let first = events.iter().map(|e| e.ts).min().unwrap_or(0);
        let last = events.iter().map(|e| e.ts).max().unwrap_or(0);
        let longest = i64::from(Rules::default().active_span as u32);
        assert!(
            (0..=last - first + longest).contains(&credited),
            "{credited} s from {} s of clock",
            last - first
        );
    });
}

/// The order entries were written in doesn't matter, only their times. Events
/// in the same second keep their order, so give each its own.
#[test]
fn the_order_of_the_log_does_not_matter() {
    for_each_seed(|rng| {
        let mut events = log(rng, 80, false);
        for (i, e) in events.iter_mut().enumerate() {
            e.ts += i as i64;
        }
        let in_order = credit(&events, Rules::default());
        for i in (1..events.len()).rev() {
            events.swap(i, rng.below(i as u64 + 1) as usize);
        }
        assert_eq!(credit(&events, Rules::default()), in_order);
    });
}

/// As many commits as fit in the server's 16 MB limit. Comparing each with every
/// other one, or with every event, takes minutes here and seconds in a release.
#[test]
fn a_receipt_full_of_commits_is_quick_to_check() {
    let events = (0..20_000)
        .map(|i| Event {
            ts: START + i * 30,
            project: "game".into(),
            tool: "git".into(),
            kind: EventKind::Commit,
            diff: None,
            session: None,
        })
        .collect();
    let commits = (0..200_000)
        .map(|i| Commit {
            hash: String::new(),
            time: START - 86_400 + i % 2,
            subject: String::new(),
            stat: None,
        })
        .collect();
    let r = receipt::build(&chain(events), "game", START, START + 7 * 86_400, commits);
    let started = std::time::Instant::now();
    analyze::analyze(&r, &analyze::Context::default());
    let took = started.elapsed();
    println!("took {took:?}");
    assert!(took.as_secs() < 20, "took {took:?}");
}
