// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Makes the sample project for the Ember Replay demo (`replay/demo.html`).
//!
//! The project, the person and every event are made up here. The hours are not:
//! each receipt goes through the same `build` and `review` the server uses, so
//! the demo can't claim time that Ember wouldn't count.
//!
//!     cargo run -p ember-core --example replay_sample > sample.json
//!
//! The output holds only what a public receipt already shows: times, kinds,
//! counts, commit titles and what the review said.

use ember_core::blocks::{agent_alone, pieces};
use ember_core::receipt::{build, credited_intervals, review, Commit, CommitStat, Timelapse};
use ember_core::{BlockKind, DiffStat, Entry, Event, EventKind, PromptStats, Rules};
use serde_json::{json, Value};

const PROJECT: &str = "snail-mail";
const MIN: i64 = 60;
const HOUR: i64 = 60 * MIN;
const DAY: i64 = 24 * HOUR;
/// Saturday 14 November 2026, 00:00.
const FIRST_DAY: i64 = 1_794_614_400;

/// A small fixed generator, so every run makes the same project.
struct Dice(u64);

impl Dice {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A number from `low` to `high`, both included.
    fn roll(&mut self, low: i64, high: i64) -> i64 {
        low + (self.next() % (high - low + 1) as u64) as i64
    }
}

struct Story {
    dice: Dice,
    now: i64,
    events: Vec<Event>,
    commits: Vec<Commit>,
    /// Lines edited since the last commit: added, removed.
    open: (i64, i64),
}

impl Story {
    fn push(&mut self, tool: &str, kind: EventKind, diff: Option<DiffStat>) {
        self.events.push(Event {
            ts: self.now,
            project: PROJECT.into(),
            tool: tool.into(),
            kind,
            diff,
            session: (tool == "claude-code").then_some(1),
        });
    }

    fn day(&mut self, day: i64, hour: i64, minute: i64) {
        self.now = FIRST_DAY + day * DAY + hour * HOUR + minute * MIN + self.dice.roll(3, 50);
    }

    fn wait(&mut self, low: i64, high: i64) {
        self.now += self.dice.roll(low, high);
    }

    fn lines(&mut self, lines: i64) -> Option<DiffStat> {
        let removed = lines * self.dice.roll(5, 32) / 100;
        let added = lines - removed;
        self.open.0 += added;
        self.open.1 += removed;
        Some(DiffStat {
            added: added as u32,
            removed: removed as u32,
            bytes: (lines * self.dice.roll(27, 44) + self.dice.roll(0, 25)) as u64,
            files: self.dice.roll(1, 3) as u32,
            secs: 0,
        })
    }

    /// Ask the AI for something. It works for `minutes` and changes `lines`.
    fn ask(&mut self, words: i64, minutes: i64, lines: i64) {
        // There is no prompt text, not even a made-up one. The fingerprints are
        // random, as different prompts' fingerprints are.
        let bag = std::array::from_fn(|_| self.dice.next() as u16);
        let stats = PromptStats {
            chars: (words * self.dice.roll(48, 61) / 10) as u32,
            words: words as u32,
            generic: words <= 4,
            sim: Some(self.dice.next()),
            bag: Some(bag),
            headless: false,
        };
        self.push("claude-code", EventKind::Prompt(stats), None);
        let end = self.now + minutes * MIN + self.dice.roll(-25, 25);
        let edits = (lines / 45).clamp(1, 9);
        let mut left = lines;
        for i in 0..edits {
            let gap = (end - self.now) / (edits - i + 1);
            self.now += (gap + self.dice.roll(-gap / 4, gap / 4)).max(4);
            let part = if i + 1 == edits {
                left
            } else {
                (left / (edits - i) * self.dice.roll(60, 140) / 100).max(2)
            };
            left = (left - part).max(3);
            let diff = self.lines(part);
            self.push("claude-code", EventKind::AgentTool, diff);
        }
        self.now = end.max(self.now + 5);
        self.push("claude-code", EventKind::AgentStop, None);
    }

    /// Read what it did, then change `lines` by hand over `edits` saves.
    fn edit(&mut self, edits: i64, lines: i64) {
        for i in 0..edits {
            self.wait(38, 104);
            let part =
                (lines / edits + self.dice.roll(-lines / edits / 2, lines / edits / 2) + i % 3)
                    .max(1);
            let diff = self.lines(part);
            self.push("vscode", EventKind::HumanEdit, diff);
        }
    }

    fn test(&mut self) {
        self.wait(22, 75);
        let diff = DiffStat {
            files: self.dice.roll(6, 14) as u32,
            secs: self.dice.roll(3, 19) as u32,
            ..DiffStat::default()
        };
        self.push("cli", EventKind::TestRun, Some(diff));
    }

    /// Commit everything edited since the last commit.
    fn commit(&mut self, subject: &str) {
        let (added, removed) = self.open;
        self.commit_part(subject, added * 86 / 100, removed * 70 / 100);
    }

    fn commit_part(&mut self, subject: &str, added: i64, removed: i64) {
        self.wait(30, 80);
        self.open = (0, 0);
        let stat = CommitStat {
            added: added.max(1) as u32,
            removed: removed as u32,
            files: self.dice.roll(2, 7) as u32,
        };
        let diff = DiffStat {
            added: stat.added,
            removed: stat.removed,
            files: stat.files,
            ..DiffStat::default()
        };
        self.push("git", EventKind::Commit, Some(diff));
        self.commits.push(Commit {
            hash: format!(
                "{:016x}{:016x}{:08x}",
                self.dice.next(),
                self.dice.next(),
                self.dice.next() as u32
            ),
            time: self.now,
            subject: subject.into(),
            stat: Some(stat),
        });
    }
}

fn story() -> Story {
    let mut s = Story {
        dice: Dice(20_261_114),
        now: 0,
        events: Vec::new(),
        commits: Vec::new(),
        open: (0, 0),
    };

    // Saturday: from nothing to a snail that moves.
    s.day(0, 14, 5);
    s.ask(58, 4, 210);
    s.edit(3, 14);
    s.test();
    s.commit("empty garden");
    s.wait(60, 110);
    s.ask(41, 5, 150);
    s.edit(6, 46);
    s.ask(19, 2, 38);
    s.edit(5, 30);
    s.test();
    s.edit(3, 12);
    s.commit("a snail!! it moves");
    s.edit(6, 44);
    s.ask(23, 3, 60);
    s.edit(4, 25);
    s.commit("slow down, snail");

    // Sunday: the slime trail and the letters.
    s.day(1, 10, 32);
    s.ask(36, 4, 95);
    s.edit(7, 61);
    s.test();
    s.commit("slime trail");
    s.edit(4, 26);
    s.ask(64, 9, 230);
    s.edit(5, 32);
    s.ask(12, 2, 24);
    s.edit(6, 55);
    s.test();
    s.commit("letters you can pick up");
    s.ask(3, 1, 9);
    s.edit(6, 38);
    s.test();
    s.commit("fix: letter stuck on snail");

    // Monday evening: a short one.
    s.day(2, 19, 41);
    s.edit(5, 34);
    s.ask(47, 6, 170);
    s.edit(6, 42);
    s.test();
    s.edit(2, 9);
    s.commit("mailboxes");

    // Wednesday: a long AI run with nobody at the keyboard.
    s.day(4, 20, 8);
    s.ask(83, 26, 390);
    s.wait(200, 260);
    s.edit(5, 37);
    s.test();
    s.ask(28, 4, 70);
    s.edit(5, 33);
    s.test();
    s.commit("snails can climb walls now");

    // Thursday: a level editor, written by hand and thrown away.
    s.day(5, 19, 24);
    s.edit(15, 460);
    s.test();
    s.edit(7, 190);
    s.commit_part("level editor, kind of", 31, 4);
    s.edit(8, 240);
    s.ask(17, 2, 16);
    s.edit(6, 90);
    s.commit_part("delete the level editor, bad idea", 21, 34);

    // Saturday: the long day.
    s.day(7, 13, 2);
    s.ask(52, 7, 185);
    s.edit(6, 48);
    s.test();
    s.commit("rain. snail likes rain");
    s.edit(5, 41);
    s.ask(31, 4, 92);
    s.edit(6, 39);
    s.commit("a beetle who wants a tip");
    s.ask(71, 13, 260);
    s.wait(150, 220);
    s.edit(7, 66);
    s.test();
    s.ask(9, 1, 14);
    s.edit(4, 21);
    s.commit("night deliveries");
    s.edit(5, 28);
    s.test();
    s.commit("fix: snail fell out of the world");

    // Sunday: finish it.
    s.day(8, 11, 6);
    s.ask(44, 5, 140);
    s.edit(7, 58);
    s.commit("title screen");
    s.edit(6, 52);
    s.ask(26, 3, 66);
    s.edit(4, 23);
    s.test();
    s.commit("tiny hats");
    s.ask(38, 6, 120);
    s.edit(8, 47);
    s.test();
    s.edit(3, 8);
    s.test();
    s.commit("it's done. i think");
    s
}

fn main() {
    let s = story();
    let mut ledger: Vec<Entry> = Vec::new();
    for event in &s.events {
        let entry = Entry::next(ledger.last(), event.clone());
        ledger.push(entry);
    }

    // Four receipts, the way a person sends them. Days are counted from the
    // first one. The third number is the day a timelapse was recorded, if any.
    let windows = [
        (0, 1, Some(0)),
        (2, 4, Some(4)),
        (5, 5, None),
        (6, 8, Some(8)),
    ];
    let mut receipts: Vec<Value> = Vec::new();
    for (first, last, recorded) in windows {
        let from = FIRST_DAY + first * DAY;
        let to = FIRST_DAY + (last + 1) * DAY - 1;
        let commits = s
            .commits
            .iter()
            .filter(|c| (from..=to).contains(&c.time))
            .cloned()
            .collect();
        let mut r = build(&ledger, PROJECT, from, to, commits);
        r.claimed_secs = credited_intervals(&r).iter().map(|(a, b)| b - a).sum();
        r.timelapse = recorded.map(|day| timelapse(&s.events, day));
        let checked = review(&r);
        let own: Vec<Event> = s
            .events
            .iter()
            .filter(|e| (from..=to).contains(&e.ts))
            .cloned()
            .collect();
        let alone: Vec<_> = pieces(&own, Rules::default())
            .into_iter()
            .filter(|b| b.kind == BlockKind::Agent)
            .map(|b| json!([b.start, b.end]))
            .collect();
        let listed: i64 = agent_alone(&own, Rules::default())
            .iter()
            .map(|b| b.end - b.start)
            .sum();
        assert_eq!(listed, checked.agent_alone_secs);
        assert!(checked.chain_ok);
        // As the server does: any hold keeps the whole receipt out of the hours.
        let held = !checked.flags.is_empty();
        receipts.push(json!({
            "from": from,
            "to": to,
            "claimed": r.claimed_secs,
            "verified": if held { 0 } else { r.claimed_secs },
            "agent_alone": checked.agent_alone_secs,
            "holds": checked.flags,
            "credited": credited_intervals(&r),
            "alone": alone,
            "events": own.iter().map(compact).collect::<Vec<_>>(),
            "commits": r.commits.iter().map(|c| {
                let stat = c.stat.unwrap();
                json!([c.time, c.subject, stat.added, stat.removed, stat.files])
            }).collect::<Vec<_>>(),
            "timelapse": r.timelapse.map(|t| json!([t.from, t.to])),
        }));
    }
    println!(
        "{}",
        json!({ "project": PROJECT, "person": "mika", "receipts": receipts })
    );
}

fn timelapse(events: &[Event], day: i64) -> Timelapse {
    let start = FIRST_DAY + day * DAY;
    let times = || {
        events
            .iter()
            .map(|e| e.ts)
            .filter(move |t| (start..start + DAY).contains(t))
    };
    let (from, to) = (times().min().unwrap(), times().max().unwrap());
    let t = Timelapse {
        from,
        to,
        frames: ((to - from) / 10) as u64,
        active_secs: to - from,
        pauses: 0,
        repeated: 0,
        camera_frames: 0,
        looks_frozen: false,
        head: "0".repeat(64),
    };
    assert!(t.is_plausible());
    t
}

/// `[time, kind, number]`: words for a prompt, changed lines for an edit.
fn compact(e: &Event) -> Value {
    let lines = e.diff.map_or(0, |d| d.lines());
    match e.kind {
        EventKind::Prompt(p) => json!([e.ts, "prompt", p.words]),
        EventKind::AgentTool => json!([e.ts, "ai", lines]),
        EventKind::AgentStop => json!([e.ts, "stop", 0]),
        EventKind::HumanEdit => json!([e.ts, "edit", lines]),
        EventKind::TestRun => json!([e.ts, "test", 0]),
        EventKind::Commit => json!([e.ts, "commit", lines]),
        _ => unreachable!("the story has no other kinds"),
    }
}
