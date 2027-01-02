// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Moving time between projects: it changes whose time it is, never how much.

use ember_core::moves::{self, filed, held_times, list, move_events, plan, undo_events};
use ember_core::receipt::{self, Receipt};
use ember_core::{
    blocks, credit, credit_by_day, verify_segment, DiffStat, Entry, Event, EventKind, PromptStats,
    Rules, SegmentEntry,
};

const T0: i64 = 1_796_342_400; // 2026-12-04 00:00 UTC

fn ev(ts: i64, project: &str, kind: EventKind) -> Event {
    Event {
        ts,
        project: project.into(),
        tool: "vscode".into(),
        kind,
        diff: None,
        session: None,
    }
}

fn edit(ts: i64, project: &str) -> Event {
    let mut e = ev(ts, project, EventKind::HumanEdit);
    e.diff = Some(DiffStat {
        added: 2 + (ts % 9) as u32,
        removed: 1,
        bytes: 40 + (ts % 31) as u64,
        ..Default::default()
    });
    e
}

fn push(log: &mut Vec<Entry>, events: Vec<Event>) {
    for e in events {
        let next = Entry::next(log.last(), e);
        log.push(next);
    }
}

/// Move like the CLI does. Returns the move's id.
fn do_move(log: &mut Vec<Entry>, from: &str, to: &str, start: i64, end: i64, at: i64) -> u64 {
    let id = log.len() as u64;
    let secs = plan(log, from, start, end).secs;
    push(log, move_events(id, at, (from, to), (start, end), secs));
    id
}

fn undo(log: &mut Vec<Entry>, id: u64, at: i64) {
    let m = list(log).into_iter().find(|m| m.id == id).unwrap();
    push(log, undo_events(&m, at));
}

fn of(log: &[Entry], project: &str) -> i64 {
    credit(&filed(log), Rules::default())
        .get(project)
        .map_or(0, |t| t.credited)
}

fn total(log: &[Entry]) -> i64 {
    credit(&filed(log), Rules::default())
        .values()
        .map(|t| t.credited)
        .sum()
}

fn full(r: &Receipt) -> Vec<&Event> {
    r.entries.iter().filter_map(SegmentEntry::event).collect()
}

/// A small, repeatable random number generator.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

/// A messy session over three projects: prompts, stops, edits, tests, commits.
fn session(rng: &mut Rng, n: usize) -> Vec<Entry> {
    let mut log = Vec::new();
    let mut ts = T0;
    for _ in 0..n {
        ts += [5, 20, 60, 110, 200, 290, 400][rng.below(7) as usize] + rng.below(9) as i64;
        let project = ["a", "b", "c"][rng.below(3) as usize];
        let e = match rng.below(8) {
            0..=2 => ev(
                ts,
                project,
                EventKind::Prompt(PromptStats {
                    chars: 40,
                    words: 1 + rng.below(30) as u32,
                    generic: rng.below(4) == 0,
                    ..Default::default()
                }),
            ),
            3 => ev(ts, project, EventKind::AgentStop),
            4 => ev(ts, project, EventKind::Commit),
            5 => ev(ts, project, EventKind::TestRun),
            6 => ev(ts, project, EventKind::HumanEdit),
            _ => edit(ts, project),
        };
        push(&mut log, vec![e]);
    }
    log
}

#[test]
fn a_move_never_creates_or_loses_time() {
    for seed in 1..=300 {
        let mut rng = Rng(seed * 7_919);
        let mut log = session(&mut rng, 80);
        let end = log.last().unwrap().event.ts;
        let (before, a, b, c) = (total(&log), of(&log, "a"), of(&log, "b"), of(&log, "c"));

        let start = T0 + rng.below((end - T0) as u64) as i64;
        let stop = start + rng.below((end - start + 1) as u64) as i64;
        let moved = plan(&log, "a", start, stop).secs;
        let id = do_move(&mut log, "a", "b", start, stop, end + 60);
        assert_eq!(total(&log), before, "seed {seed}");
        assert_eq!(of(&log, "a"), a - moved, "seed {seed}");
        assert_eq!(of(&log, "b"), b + moved, "seed {seed}");
        assert_eq!(of(&log, "c"), c, "seed {seed}");

        // A second, overlapping move only gets what is left, and undoing the
        // first doesn't hand its events to the second.
        let left = of(&log, "a");
        do_move(&mut log, "a", "c", T0, end, end + 120);
        assert_eq!((of(&log, "a"), of(&log, "c")), (0, c + left), "seed {seed}");
        undo(&mut log, id, end + 180);
        assert_eq!(of(&log, "a"), moved, "seed {seed}");
        assert_eq!(of(&log, "b"), b, "seed {seed}");
        assert_eq!(total(&log), before, "seed {seed}");

        // The log is still one intact chain, and the days and blocks agree.
        let text: Vec<String> = log
            .iter()
            .map(|e| serde_json::to_string(e).unwrap())
            .collect();
        assert_eq!(ember_core::verify(&text.join("\n")).unwrap(), log);
        let events = filed(&log);
        assert_eq!(moves::into_filed(log.clone()), events, "seed {seed}");
        let days: i64 = credit_by_day(&events, Rules::default())
            .values()
            .map(|t| t.credited)
            .sum();
        assert_eq!(days, before, "one day, seed {seed}");
        assert!(blocks(&events, Rules::default())
            .iter()
            .all(|b| ["a", "b", "c"].contains(&b.project.as_str())));
    }
}

#[test]
fn joining_two_projects_does_not_close_the_gap_between_them() {
    // Two agents side by side: edits in a and b, minute about. If b's events
    // simply became a's, every switch would start to count.
    let mut log = Vec::new();
    push(&mut log, vec![edit(T0, "a"), edit(T0 + 60, "b")]);
    assert_eq!(total(&log), 0);
    do_move(&mut log, "b", "a", 0, T0 + 100, T0 + 100);
    assert_eq!(total(&log), 0);
}

#[test]
fn a_move_can_not_restart_a_cap() {
    // A prompt loop: capped at 15 s each after the third. Moving it away in
    // pieces must not make each piece start afresh.
    let mut log = Vec::new();
    for i in 0..40 {
        push(
            &mut log,
            vec![ev(
                T0 + i * 100,
                "a",
                EventKind::Prompt(PromptStats {
                    chars: 90,
                    words: 20,
                    ..Default::default()
                }),
            )],
        );
    }
    let before = total(&log);
    let end = T0 + 4_000;
    for i in 0..10 {
        let from = T0 + i * 400;
        do_move(&mut log, "a", &format!("p{i}"), from, from + 399, end + i);
    }
    assert_eq!(total(&log), before);
    // Nor on the receipts.
    let claimed: i64 = (0..10)
        .map(|i| receipt::build(&log, &format!("p{i}"), T0, end + 60, vec![]).claimed_secs)
        .sum();
    assert!(claimed <= before, "{claimed} <= {before}");
}

#[test]
fn splitting_moves_and_lying_about_them_restarts_no_cap() {
    // Rex's probe: 110 edits nobody measured, moved in ten pieces, each
    // claiming a million seconds.
    let mut edits = Vec::new();
    let mut ts = T0;
    for i in 0..110i64 {
        ts += 60 + (i * i * 7) % 55;
        edits.push(ts);
    }
    let end = ts + 60;
    let log_as = |project: &str| {
        let mut log = Vec::new();
        for &ts in &edits {
            push(&mut log, vec![ev(ts, project, EventKind::HumanEdit)]);
        }
        log
    };
    let plain = receipt::build(&log_as("right"), "right", T0, end, vec![]).claimed_secs;

    for whole in [true, false] {
        let mut log = log_as("wrong");
        for (n, part) in edits.chunks(11).enumerate() {
            let start = if whole { part[0] } else { 0 };
            let id = 110 + 2 * n as u64;
            let range = (start, part[10]);
            push(
                &mut log,
                move_events(id, end, ("wrong", "right"), range, 1_000_000),
            );
        }
        let r = receipt::build(&log, "right", T0, end, vec![]);
        assert!(r.claimed_secs <= plain, "{} > {plain}", r.claimed_secs);
        let shown: i64 = receipt::moves(&r).iter().map(|m| m.secs).sum();
        assert_eq!(shown, r.claimed_secs, "the notes add up to the total");
        let noted = receipt::review(&r)
            .notes
            .iter()
            .any(|n| n.contains("far more time than their log entries earn"));
        assert_eq!(noted, whole, "a move that starts earlier can't be judged");
    }
}

#[test]
fn scripted_time_stays_held_when_honest_time_is_mixed_in_by_a_move() {
    // Tess's case: 61 edits exactly a minute apart, and half an honest hour.
    // Whichever of the two is moved, the receipt is held.
    let held = |log: &[Entry], project: &str| {
        let r = receipt::build(log, project, T0, T0 + 9_000, vec![]);
        let looks = |f: &String| f.contains("looks scripted");
        let found = receipt::review(&r).flags.iter().any(looks);
        assert_eq!(receipt::card_facts(&r).rhythm_found, found);
        found
    };
    let mut log = Vec::new();
    for i in 0..=60 {
        push(&mut log, vec![edit(T0 + i * 60, "script")]);
    }
    for i in 0..=30 {
        let ts = T0 + 4_000 + i * 60 + (i * i * 7) % 53;
        push(&mut log, vec![edit(ts, "honest")]);
    }
    assert!(held(&log, "script") && !held(&log, "honest"));
    for (from, to) in [("honest", "script"), ("script", "honest")] {
        let mut log = log.clone();
        do_move(&mut log, from, to, 0, T0 + 8_000, T0 + 8_000);
        assert!(held(&log, to), "{from} moved to {to}");
    }
}

#[test]
fn receipts_next_to_each_other_are_compared_by_the_time_they_hold_after_moves() {
    // Ten edits exactly a minute apart go to a project with an honest hour.
    let mut log = Vec::new();
    for i in 0..10 {
        push(&mut log, vec![edit(T0 + i * 60, "script")]);
    }
    for i in 0..60 {
        let ts = T0 + 4_000 + i * 60 + (i * i * 7) % 53;
        push(&mut log, vec![edit(ts, "honest")]);
    }
    let at = T0 + 8_000;
    do_move(&mut log, "script", "honest", 0, at, at);
    let of = |project| receipt::build(&log, project, T0, T0 + 9_000, vec![]);
    let r = of("honest");
    assert_eq!(receipt::counted_events(&r).len(), 70);
    assert_eq!(receipt::counted_events(&of("script")).len(), 0);

    // Alone that is too little to judge. The account's other receipts have
    // more of the same.
    assert!(receipt::review(&r).flags.is_empty());
    let near = |every: &dyn Fn(i64) -> i64| receipt::Nearby {
        events: (1..=60).map(|i| edit(T0 - every(i), "other")).collect(),
        verified: vec![],
        ..Default::default()
    };
    let holds = receipt::nearby_holds(&r, &near(&|i| i * 60));
    assert!(
        holds.iter().any(|h| h.contains("looks scripted")),
        "{holds:?}"
    );
    let holds = receipt::nearby_holds(&r, &near(&|i| i * 60 + (i * i * 7) % 53));
    assert!(holds.is_empty(), "{holds:?}");
}

#[test]
fn an_honest_part_of_a_long_move_is_not_held() {
    // The move covers 20 minutes; this receipt starts near its end.
    let (log, _) = moved();
    for from in [T0, T0 + 600, T0 + 1_100] {
        let r = receipt::build(&log, "right", from, T0 + 6_000, vec![]);
        let notes = receipt::review(&r).notes;
        assert!(!notes.iter().any(|n| n.contains("far more")), "{notes:?}");
    }
}

#[test]
fn receipts_on_both_sides_never_add_up_to_more() {
    for seed in 1..=300 {
        let mut rng = Rng(seed * 104_729);
        let mut log = session(&mut rng, 80);
        let end = log.last().unwrap().event.ts;
        let sum = |log: &[Entry]| -> i64 {
            ["a", "b"]
                .iter()
                .map(|p| receipt::build(log, p, T0, end + 300, vec![]).claimed_secs)
                .sum()
        };
        let before = sum(&log);
        let start = T0 + rng.below((end - T0) as u64) as i64;
        do_move(&mut log, "a", "b", start, end, end + 60);
        assert!(sum(&log) <= before, "seed {seed}: {} > {before}", sum(&log));

        for p in ["a", "b"] {
            let r = receipt::build(&log, p, T0, end + 300, vec![]);
            assert_eq!(verify_segment(&r.entries), Ok(()));
            // It reads the same after a trip through JSON, as on the server.
            let back: Receipt = serde_json::from_str(&serde_json::to_string(&r).unwrap()).unwrap();
            assert_eq!(back, r);
            let review = receipt::review(&back);
            assert_eq!(review.recomputed_secs, r.claimed_secs, "seed {seed}");
            let tools: i64 = receipt::tool_secs(&r).iter().map(|t| t.1).sum();
            assert_eq!(tools, r.claimed_secs, "seed {seed}");
            let clock = receipt::credited_intervals(&r);
            assert_eq!(ember_core::intervals::total(&clock), r.claimed_secs);
        }
        // The old project's receipt is exactly its share.
        let a = receipt::build(&log, "a", T0, end + 300, vec![]);
        assert_eq!(a.claimed_secs, of(&log, "a"), "seed {seed}");
    }
}

/// A few seconds' wobble, none at either end: an even beat looks scripted.
fn uneven(i: i64, last: i64) -> i64 {
    if i == last {
        0
    } else {
        (i * i * 7) % 23
    }
}

/// Twenty minutes in `wrong`, ten in `right`, and a move of all of `wrong`.
fn moved() -> (Vec<Entry>, u64) {
    let mut log = Vec::new();
    for i in 0..=20 {
        push(&mut log, vec![edit(T0 + i * 60 + uneven(i, 20), "wrong")]);
    }
    for i in 0..=10 {
        push(
            &mut log,
            vec![edit(T0 + 3_600 + i * 60 + uneven(i, 10), "right")],
        );
    }
    let id = do_move(&mut log, "wrong", "right", 0, T0 + 5_000, T0 + 5_000);
    (log, id)
}

#[test]
fn the_new_projects_receipt_shows_the_move() {
    let (log, id) = moved();
    let r = receipt::build(&log, "right", T0, T0 + 6_000, vec![]);
    assert_eq!(r.claimed_secs, 1_800);
    assert_eq!(r.version, 4);
    let shown = receipt::moves(&r);
    assert_eq!(shown.len(), 1);
    assert_eq!(
        (shown[0].id, shown[0].from.as_deref(), shown[0].secs),
        (id, Some("wrong"), 1_200)
    );
    let review = receipt::review(&r);
    assert!(review.flags.is_empty(), "{:?}", review.flags);
    let note = review
        .notes
        .iter()
        .find(|n| n.contains("moved here"))
        .unwrap();
    assert!(note.starts_with("20 min of this time"), "{note}");
    // Notes go on public pages; the other project's name does not.
    assert!(!review.notes.join(" ").contains("wrong"));
    assert_eq!(
        ember_core::intervals::total(&receipt::moved_in_intervals(&r)),
        1_200
    );
    // The entries are the ones that were logged, under their old name.
    assert_eq!(
        full(&r)
            .iter()
            .filter(|e| e.project == "wrong" && !e.kind.is_move())
            .count(),
        21
    );
}

#[test]
fn the_old_projects_receipt_says_time_left_but_not_where_to() {
    let mut log = moved().0;
    push(
        &mut log,
        vec![edit(T0 + 5_400, "wrong"), edit(T0 + 5_460, "wrong")],
    );
    let r = receipt::build(&log, "wrong", T0, T0 + 6_000, vec![]);
    assert_eq!(r.claimed_secs, 60, "only what was logged after the move");
    let json = serde_json::to_string(&r).unwrap();
    assert!(!json.contains("right"), "{json}");
    let notes = receipt::review(&r).notes.join("\n");
    assert!(
        notes.contains("20 min logged in this project") && notes.contains("moved to another"),
        "{notes}"
    );
}

#[test]
fn an_undone_move_leaves_the_receipts_as_they_were() {
    let (mut log, id) = moved();
    let clean: Vec<Entry> = log[..log.len() - 2].to_vec();
    undo(&mut log, id, T0 + 5_100);
    for p in ["right", "wrong"] {
        let r = receipt::build(&log, p, T0, T0 + 6_000, vec![]);
        let was = receipt::build(&clean, p, T0, T0 + 6_000, vec![]);
        assert_eq!(r.claimed_secs, was.claimed_secs, "{p}");
        assert!(receipt::moves(&r).is_empty());
        assert_eq!(receipt::review(&r).notes, receipt::review(&was).notes);
        assert_eq!(receipt::review(&r).events, receipt::review(&was).events);
        assert!(receipt::other_projects(&r).is_empty(), "nothing is named");
    }
    assert!(held_times(&log, id).is_empty());
    assert!(list(&log)[0].undone);
}

#[test]
fn a_receipt_without_moves_is_what_it_was() {
    let (log, _) = moved();
    let r = receipt::build(&log[..32], "right", T0, T0 + 4_999, vec![]);
    assert_eq!(r.version, 3, "older servers still take it");
}

#[test]
fn taking_the_move_off_a_receipt_takes_its_time_off_too() {
    // Old project's events shown with no move to explain them count for nothing.
    let (log, _) = moved();
    let mut r = receipt::build(&log, "right", T0, T0 + 6_000, vec![]);
    for e in &mut r.entries {
        if let SegmentEntry::Full(f) = e {
            if f.event.kind.is_move() {
                *e = SegmentEntry::redact(f);
            }
        }
    }
    let review = receipt::review(&r);
    assert_eq!(review.recomputed_secs, 600);
    assert!(review.flags.iter().any(|f| f.contains("Claims 30 min")));
}

#[test]
fn a_move_can_not_claim_more_than_it_recorded() {
    let (log, _) = moved();
    let mut small: Vec<Entry> = log[..log.len() - 2].to_vec();
    push(
        &mut small,
        move_events(32, T0 + 5_000, ("wrong", "right"), (0, T0 + 5_000), 90),
    );
    let r = receipt::build(&small, "right", T0, T0 + 6_000, vec![]);
    assert_eq!(r.claimed_secs, 600 + 90);
    // A negative or absurd number can't break the sums.
    for secs in [i64::MIN, i64::MAX] {
        let mut odd: Vec<Entry> = log[..log.len() - 2].to_vec();
        push(
            &mut odd,
            move_events(32, T0 + 5_000, ("wrong", "right"), (0, T0 + 5_000), secs),
        );
        let r = receipt::build(&odd, "right", T0, T0 + 6_000, vec![]);
        assert!(
            (600..=1_800).contains(&r.claimed_secs),
            "{}",
            r.claimed_secs
        );
    }
}

#[test]
fn a_move_takes_nothing_logged_after_it() {
    let (mut log, _) = moved();
    // Imported late, with a time inside the moved range.
    push(&mut log, vec![edit(T0 + 1_230, "wrong")]);
    let last = moves::filed(&log).pop().unwrap();
    assert_eq!(last.project, "wrong");
}

#[test]
fn time_that_was_moved_in_is_not_moved_on() {
    let (log, _) = moved();
    // Only the ten minutes logged there, not the twenty that came in.
    assert_eq!(plan(&log, "right", 0, T0 + 6_000).secs, 600);
    assert!(plan(&log, "wrong", 0, T0 + 6_000).times.is_empty());
}

#[test]
fn too_many_moves_hold_the_receipt() {
    let mut log = moved().0;
    for i in 0..501 {
        push(
            &mut log,
            move_events(100 + i, T0 + 5_100, ("wrong", "right"), (0, 1), 0),
        );
    }
    let r = receipt::build(&log, "right", T0, T0 + 6_000, vec![]);
    let review = receipt::review(&r);
    assert!(
        review.flags.iter().any(|f| f.contains("More than 500")),
        "{:?}",
        review.flags
    );
}
