//! Simulated people run through the credit rules.
//!
//! Each persona builds a realistic (or dishonest) stream of events, then we check the
//! hours that come out are sensible. Run `cargo test -p ember-core --test personas --
//! --nocapture` to print the hours table.
//!
//! Cheaters with scripts are covered in `redteam.rs`; this file is mostly honest people
//! plus invariants.

use ember_core::event::DiffStat;
use ember_core::{credit, credit_by_day, Event, EventKind, ProjectTotals, PromptStats, Rules};
use std::collections::BTreeMap;

const MIN: i64 = 60;
const HOUR: i64 = 3600;
/// 2026-12-04 00:00 UTC.
const DAY0: i64 = 1_796_342_400;

/// Tiny deterministic random numbers so runs are repeatable.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    /// Uniform in `lo..=hi`.
    fn range(&mut self, lo: i64, hi: i64) -> i64 {
        lo + (self.next() % (hi - lo + 1) as u64) as i64
    }
}

fn ev(ts: i64, project: &str, kind: EventKind) -> Event {
    Event {
        ts,
        project: project.into(),
        tool: "sim".into(),
        kind,
        diff: None,
        session: None,
    }
}
/// A real edit: tools that can measure report a diffstat, and no two real edits are
/// exactly the same size, so the size here varies with the timestamp.
fn edit(ts: i64, p: &str) -> Event {
    let mut e = ev(ts, p, EventKind::HumanEdit);
    let n = 3 + (ts % 17) as u32;
    e.diff = Some(DiffStat {
        added: n,
        removed: n / 2,
        bytes: n as u64 * 30,
        ..Default::default()
    });
    e
}
/// An edit from a source that can't measure it (no diffstat).
fn blind_edit(ts: i64, p: &str) -> Event {
    ev(ts, p, EventKind::HumanEdit)
}
fn stop(ts: i64, p: &str) -> Event {
    ev(ts, p, EventKind::AgentStop)
}
fn agent_tool(ts: i64, p: &str) -> Event {
    ev(ts, p, EventKind::AgentTool)
}
fn prompt(ts: i64, p: &str, words: u32) -> Event {
    let stats = PromptStats {
        chars: words * 6,
        words,
        generic: false,
        ..Default::default()
    };
    ev(ts, p, EventKind::Prompt(stats))
}
fn generic(ts: i64, p: &str) -> Event {
    ev(
        ts,
        p,
        EventKind::Prompt(PromptStats {
            chars: 8,
            words: 1,
            generic: true,
            ..Default::default()
        }),
    )
}

fn run(events: &[Event]) -> BTreeMap<String, ProjectTotals> {
    credit(events, Rules::default())
}
fn total(t: &BTreeMap<String, ProjectTotals>) -> i64 {
    t.values().map(|p| p.credited).sum()
}
fn hours(secs: i64) -> f64 {
    secs as f64 / HOUR as f64
}

// ---------------------------------------------------------------- honest people

/// A real flow-state session: edits every 20-100 s for 3 hours, tests and commits now
/// and then, one 10-minute break. Nearly all of the focused time should count.
fn flow_state_coder(seed: u64) -> (Vec<Event>, i64, i64) {
    let mut rng = Rng(seed);
    let mut events = vec![];
    let mut t = DAY0 + 9 * HOUR;
    let start = t;
    let end = start + 3 * HOUR;
    let mut break_taken = false;
    let mut last_commit = i64::MIN / 2;
    while t < end {
        let mut e = match rng.range(0, 9) {
            // A test run reports how long it ran.
            0 => {
                let mut e = ev(t, "game", EventKind::TestRun);
                e.diff = Some(DiffStat {
                    secs: 4,
                    ..Default::default()
                });
                e
            }
            // Real people don't commit twice within 5 minutes (rule 7).
            1 if t - last_commit > 5 * MIN => {
                last_commit = t;
                let mut e = ev(t, "game", EventKind::Commit);
                e.diff = Some(DiffStat {
                    added: 20,
                    removed: 4,
                    files: 2,
                    bytes: 700,
                    ..Default::default()
                });
                e
            }
            _ => edit(t, "game"),
        };
        e.ts = t;
        events.push(e);
        t += rng.range(20, 100);
        if !break_taken && t > start + 90 * MIN {
            t += 10 * MIN; // coffee: a real break, should not count
            break_taken = true;
        }
    }
    let last = events.last().unwrap().ts;
    (events, last - start, 10 * MIN)
}

#[test]
fn flow_state_coder_gets_almost_all_their_time() {
    for seed in 1..=20 {
        let (events, wall, brk) = flow_state_coder(seed * 7919);
        let t = run(&events);
        let credited = total(&t);
        let focused = wall - brk;
        assert!(
            credited <= focused + 100,
            "seed {seed}: {credited} credited vs {focused} focused"
        );
        assert!(
            credited as f64 >= focused as f64 * 0.97,
            "seed {seed}: only {:.2}h of {:.2}h focused time credited",
            hours(credited),
            hours(focused)
        );
        assert_eq!(t["game"].inferred, 0, "no AI involved, nothing inferred");
    }
}

/// The edge of rule 2: a 120 s gap counts, a 121 s gap does not.
#[test]
fn heartbeat_boundary_is_exact() {
    let t = run(&[edit(0, "a"), edit(120, "a")]);
    assert_eq!(t["a"].credited, 120);
    let t = run(&[edit(0, "a"), edit(121, "a")]);
    assert_eq!(total(&t), 0);
}

/// A human pair-programming with an agent: prompt, agent works 3 min, reads for ~1 min,
/// follows up. Over 2 hours, credit is well under wall time and AI time is separate.
#[test]
fn ai_pair_coder_is_credited_for_reading_not_waiting() {
    let mut rng = Rng(42);
    let mut events = vec![];
    let mut t = DAY0 + 14 * HOUR;
    let start = t;
    let (mut human_think, mut agent_run) = (0, 0);
    while t < start + 2 * HOUR {
        events.push(prompt(t, "app", 25));
        let run_len = rng.range(60, 300);
        for k in 1..4 {
            events.push(agent_tool(t + run_len * k / 4, "app"));
        }
        events.push(stop(t + run_len, "app"));
        let read = rng.range(20, 150);
        // The human reads, fixes something by hand (an edit unlocks the full reading
        // window), then sends the next prompt a second later. Prompts with no hand
        // work between them would hit the streak cap instead (see credit.rs).
        events.push(edit(t + run_len + read, "app"));
        human_think += read;
        agent_run += run_len;
        t += run_len + read + 1;
    }
    events.push(prompt(t, "app", 25));
    let tot = run(&events);
    let c = &tot["app"];
    // We credit the reading time (inferred) and none of the agent's solo time.
    assert!(
        c.credited <= human_think + 150,
        "credited {} vs thinking {}",
        c.credited,
        human_think
    );
    assert!(
        c.credited as f64 >= human_think as f64 * 0.95,
        "credited {} vs thinking {}",
        c.credited,
        human_think
    );
    // Nearly all of it is inferred; only the 1 s between each edit and the next prompt is not.
    assert!(
        c.inferred as f64 >= human_think as f64 * 0.95,
        "inferred {} vs thinking {}",
        c.inferred,
        human_think
    );
    assert!(
        c.agent_alone as f64 >= agent_run as f64 * 0.95,
        "agent time is reported"
    );
    assert!(
        c.credited < 2 * HOUR / 2,
        "less than half of wall time is human time here"
    );
}

/// Only five minutes of time before the bell. Should earn roughly five minutes, never more.
#[test]
fn five_minutes_before_school_earns_at_most_five_minutes() {
    let mut events = vec![];
    // 8:50 to 8:55, scattered edits.
    for s in [0, 25, 70, 110, 160, 210, 250, 300] {
        events.push(edit(DAY0 + 8 * HOUR + 50 * MIN + s, "hw"));
    }
    let c = total(&run(&events));
    assert!(c <= 5 * MIN, "{c}");
    assert!(c >= 4 * MIN, "{c}");
}

/// Five minutes where most of it is a prompt sent and the agent working while the student
/// packs a bag: only the stretches near human actions count.
#[test]
fn five_minutes_mostly_agent_time_earns_little() {
    let t0 = DAY0 + 8 * HOUR + 50 * MIN;
    let events = vec![
        prompt(t0, "hw", 20),
        stop(t0 + 240, "hw"),
        prompt(t0 + 290, "hw", 10),
    ];
    let c = run(&events);
    assert!(c["hw"].credited <= 60, "{:?}", c["hw"]);
    assert_eq!(c["hw"].agent_alone, 240);
}

/// Jumping between five projects every 20-90 s for an hour. The total never exceeds the
/// wall clock and is within a few percent of it (they really were busy).
#[test]
fn multitasker_across_five_projects_is_never_double_counted() {
    let mut rng = Rng(7);
    let projects = ["web", "bot", "game", "docs", "site"];
    let mut events = vec![];
    let mut t = DAY0 + 10 * HOUR;
    let start = t;
    while t < start + HOUR {
        let p = projects[rng.range(0, 4) as usize];
        events.push(edit(t, p));
        t += rng.range(20, 90);
    }
    let wall = events.last().unwrap().ts - start;
    let tot = run(&events);
    let c = total(&tot);
    assert!(c <= wall, "credited {c}s in a {wall}s hour");
    assert!(c as f64 >= wall as f64 * 0.9, "only {c}s of {wall}s");
    assert!(
        tot.len() >= 4,
        "time spread over the projects: {}",
        tot.len()
    );
}

/// Same idea with agents running in each project at once: you can't be credited for more
/// human time than has passed, however many agents you have going.
#[test]
fn five_agents_at_once_cannot_beat_the_clock() {
    let mut rng = Rng(99);
    let projects = ["a", "b", "c", "d", "e"];
    let mut events = vec![];
    let mut t = DAY0 + 20 * HOUR;
    let start = t;
    while t < start + 2 * HOUR {
        let p = projects[rng.range(0, 4) as usize];
        events.push(prompt(t, p, 15));
        events.push(stop(t + rng.range(30, 400), p));
        t += rng.range(10, 60);
    }
    let wall = events.iter().map(|e| e.ts).max().unwrap() - start;
    let tot = run(&events);
    let c = total(&tot);
    assert!(c <= wall, "credited {c}s over {wall}s of wall clock");
}

// ---------------------------------------------------------------- dishonest people

/// Sends only prompts, never touches an editor: "continue" every time the agent stops.
/// Each reply is capped at 60 s and the agent's own run time is not credited.
#[test]
fn prompt_only_farmer_saying_continue_gets_little() {
    let mut events = vec![];
    let mut t = DAY0 + HOUR;
    for _ in 0..40 {
        events.push(generic(t, "farm"));
        events.push(stop(t + 120, "farm"));
        t += 120 + 200; // replies 200 s after it stops
    }
    let tot = run(&events);
    let c = &tot["farm"];
    // 40 cycles x 320 s = 3.5 h of wall clock. Generic replies cap at 60 s each.
    assert!(c.credited <= 40 * 60, "{:?}", c);
    assert_eq!(c.generic_prompts, 40);
}

/// A cron job emitting a bare "edit" (no diffstat) every 119 s all day. After 10 in a
/// row each further one is capped (rule 10), so this is now cheap.
#[test]
fn blind_edit_metronome_earns_little() {
    let events: Vec<Event> = (0..=(24 * HOUR / 119))
        .map(|i| blind_edit(DAY0 + i * 119, "fake"))
        .collect();
    let c = total(&run(&events));
    assert!(c < 4 * HOUR, "blind faker earned {:.1}h", hours(c));
}

/// Spamming events in the same second can't make time.
#[test]
fn event_spam_does_not_multiply_time() {
    let mut events = vec![];
    for i in 0..10 {
        for _ in 0..1000 {
            events.push(edit(DAY0 + i * 100, "spam"));
        }
    }
    let c = total(&run(&events));
    assert!(c <= 9 * 100, "{c}");
}

/// Backdater: claims time by stamping events in the past. The rules only look at the gaps
/// between events, so order and absolute time don't matter: backdating alone never adds
/// hours. (The server limits how far back a day may be; see ember-server/tests/abuse.rs.)
#[test]
fn backdating_events_does_not_change_hours() {
    let make = |offset: i64| -> Vec<Event> {
        vec![
            prompt(offset, "a", 20),
            stop(offset + 100, "a"),
            prompt(offset + 160, "a", 20),
            edit(offset + 200, "a"),
            edit(offset + 260, "a"),
        ]
    };
    let now = run(&make(DAY0));
    let last_year = run(&make(DAY0 - 365 * 86_400));
    assert_eq!(now, last_year);
}

/// Shuffled event order (a backdater appending old events after new ones) is credited
/// the same as sorted order.
#[test]
fn appending_old_events_late_is_the_same_as_in_order() {
    let mut rng = Rng(5);
    let mut events: Vec<Event> = (0..300)
        .map(|i| edit(DAY0 + i * 50 + rng.range(0, 20), "a"))
        .collect();
    let sorted = run(&events);
    for i in (1..events.len()).rev() {
        let j = (rng.next() % (i as u64 + 1)) as usize;
        events.swap(i, j);
    }
    assert_eq!(run(&events), sorted);
}

// ---------------------------------------------------------------- invariants

/// Whatever mix of events we throw at it, these must always hold.
#[test]
fn random_chaos_keeps_the_invariants() {
    let mut rng = Rng(2026);
    let projects = ["a", "b", "c"];
    for round in 0..200 {
        let n = rng.range(1, 400);
        let mut events = vec![];
        for _ in 0..n {
            let ts = DAY0 + rng.range(0, 6 * HOUR);
            let p = projects[rng.range(0, 2) as usize];
            events.push(match rng.range(0, 7) {
                0 => prompt(ts, p, rng.range(1, 80) as u32),
                1 => generic(ts, p),
                2 | 3 => stop(ts, p),
                4 => agent_tool(ts, p),
                5 => ev(ts, p, EventKind::Commit),
                6 => ev(ts, p, EventKind::TestRun),
                _ => edit(ts, p),
            });
        }
        let t = run(&events);
        let human_ts: Vec<i64> = events
            .iter()
            .filter(|e| e.kind.is_human())
            .map(|e| e.ts)
            .collect();
        let span = match (human_ts.iter().min(), human_ts.iter().max()) {
            (Some(a), Some(b)) => b - a,
            _ => 0,
        };
        assert!(
            total(&t) <= span,
            "round {round}: credited {} over a {span}s span",
            total(&t)
        );
        for (name, p) in &t {
            assert!(
                p.credited >= 0 && p.inferred >= 0 && p.agent_alone >= 0,
                "{name}: {p:?}"
            );
            assert!(p.inferred <= p.credited, "{name}: {p:?}");
            assert!(p.generic_prompts <= p.prompts, "{name}: {p:?}");
        }
    }
}

/// A day boundary splits a stretch at midnight but never invents time.
#[test]
fn days_never_sum_to_more_than_the_whole() {
    let events: Vec<Event> = (0..2000)
        .map(|i| edit(DAY0 + 20 * HOUR + i * 15, "a"))
        .collect();
    let whole = total(&run(&events));
    let by_day: i64 = credit_by_day(&events, Rules::default())
        .values()
        .map(|p| p.credited)
        .sum();
    assert!(by_day <= whole);
    assert!(
        whole - by_day <= 2 * MIN,
        "midnight split loses {}s",
        whole - by_day
    );
}

/// Prints the hours table for the README/PR.
#[test]
fn print_persona_table() {
    let (flow, wall, _) = flow_state_coder(1);
    let rows: Vec<(&str, i64, i64)> = vec![
        ("flow-state coder (3h at desk)", total(&run(&flow)), wall),
        (
            "scripted faker (24h of edits)",
            {
                let e: Vec<Event> = (0..(24 * HOUR / 119))
                    .map(|i| edit(DAY0 + i * 119, "f"))
                    .collect();
                total(&run(&e))
            },
            24 * HOUR,
        ),
    ];
    for (name, c, wall) in rows {
        println!(
            "{name:<34} credited {:>5.2}h of {:>5.2}h wall",
            hours(c),
            hours(wall)
        );
    }
}

/// Someone steering an AI for four hours: they read and answer when it stops,
/// and often type the next prompt while it still runs. Every `work_every`
/// minutes they edit something themselves.
fn prompt_heavy(seed: u64, chars: (i64, i64), work_every: Option<i64>) -> Vec<Event> {
    let mut rng = Rng(seed * 7_919 + 1);
    let (mut t, mut next) = (0, work_every.unwrap_or(i64::MAX / 60) * MIN);
    let mut events = Vec::new();
    let typed = |t: i64, rng: &mut Rng| {
        let chars = rng.range(chars.0, chars.1) as u32;
        let stats = PromptStats {
            chars,
            words: chars / 6 + 1,
            ..Default::default()
        };
        // Typed at about 60 words a minute, after a moment to think.
        let took = rng.range(5, 20) + i64::from(chars) / 5;
        (ev(t + took, "app", EventKind::Prompt(stats)), t + took)
    };
    while t < 4 * HOUR {
        let (e, at) = typed(t + rng.range(10, 60), &mut rng);
        events.push(e);
        t = at;
        // None to three more while it runs.
        for _ in 0..rng.range(0, 3) {
            let (e, at) = typed(t + rng.range(20, 200), &mut rng);
            events.push(e);
            t = at;
        }
        t += rng.range(60, 300);
        events.push(stop(t, "app"));
        if t > next {
            t += 60;
            events.push(edit(t, "app"));
            next = t + work_every.unwrap_or_default() * MIN;
        }
    }
    events
}

/// What the typing allowance (rule 6) costs someone honest who mostly prompts.
#[test]
fn prompt_heavy_people_keep_most_of_their_typing_time() {
    let flat = Rules {
        busy_prompt_cap: 15,
        typing_window: 120,
        ..Rules::default()
    };
    let unlimited = Rules {
        typing_allowance: 100_000,
        ..Rules::default()
    };
    for (name, chars) in [("medium", (40, 160)), ("long", (100, 300))] {
        for work_every in [Some(30), Some(60), None] {
            let mut secs = [0; 3];
            let mut prompts = 0;
            for seed in 1..=30 {
                let events = prompt_heavy(seed, chars, work_every);
                for (sum, rules) in secs.iter_mut().zip([flat, Rules::default(), unlimited]) {
                    let t = credit(&events, rules)["app"];
                    *sum += t.credited;
                    prompts = t.prompts;
                }
            }
            let [old, new, free] = secs.map(|s| s / 30 / MIN);
            println!(
                "{name} prompts, about {prompts}, hand work every {work_every:?} min: \
                 flat 15 s {old}m, now {new}m, with no allowance limit {free}m"
            );
            assert!(new >= old + 9, "{old} {new}");
            if work_every.is_some() {
                assert!(new * 100 >= free * 80, "{new} of {free}");
            }
        }
    }
}
