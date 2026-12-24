//! RED TEAM: proof-of-concept attacks on the credit rules and receipt review.
//!
//! Every test below states the DEFENSE we want. A test that FAILS marks an open gap
//! (see docs/redteam-findings.md). Tests named `control_*` pass today and guard
//! defenses that already work. Nothing here changes any rule.

use ember_core::event::PromptStats;
use ember_core::receipt::{self, Commit};
use ember_core::{credit, Entry, Event, EventKind, Rules};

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
fn fresh_prompt(ts: i64, p: &str) -> Event {
    ev(
        ts,
        p,
        EventKind::Prompt(PromptStats::from_text(
            "refactor the parser so errors carry line numbers",
        )),
    )
}
fn chain(events: Vec<Event>) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    for e in events {
        let n = Entry::next(out.last(), e);
        out.push(n);
    }
    out
}
fn fake_commits(from: i64, to: i64) -> Vec<Commit> {
    // One commit an hour is enough to dodge "over an hour with no commits".
    (0..=((to - from) / 3600))
        .map(|i| Commit {
            hash: format!("{i:040x}"),
            time: from + i * 3600,
            subject: "wip".into(),
            stat: None,
        })
        .collect()
}
const H: i64 = 3600;

/// Receipt for the whole log, reviewed. Returns (recomputed secs, holds).
fn review(events: Vec<Event>, project: &str, from: i64, to: i64) -> (i64, Vec<String>) {
    let rv = review_full(events, project, from, to);
    (rv.recomputed_secs, rv.flags)
}

/// Receipt for the whole log, reviewed: the whole review, holds and notes.
fn review_full(events: Vec<Event>, project: &str, from: i64, to: i64) -> receipt::Review {
    let ledger = chain(events);
    let r = receipt::build(&ledger, project, from, to, fake_commits(from, to));
    receipt::review(&r)
}

/// RT-01: a cron job logs a fake `human_edit` every 119 s (just under heartbeat_gap).
/// 20 wall hours, zero human effort. Want: flagged or credited well under wall time.
#[test]
fn rt01_fake_edit_every_119s_earns_full_time() {
    let wall = 20 * H;
    let events: Vec<Event> = (0..=wall / 119)
        .map(|i| ev(i * 119, "p", EventKind::HumanEdit))
        .collect();
    let (secs, flags) = review(events, "p", 0, wall);
    assert!(
        !flags.is_empty() || secs < wall / 2,
        "credited {}h of {}h wall time with no flag (cadence is perfectly regular)",
        secs / H,
        wall / H
    );
}

/// RT-02: fresh prompt every 4m50s. Real attack needs no forging: `claude -p "<new text>"`
/// in a loop fires the real hooks. One hand edit is added to silence the "no hand edits"
/// note (a pure prompt loop is held today: see control_pure_prompt_loop_is_held). Each agent stop is followed by a prompt 290 s later,
/// inside reply_window (300 s), so every gap is credited as "inferred reading".
#[test]
fn rt02_fresh_prompt_every_290s_earns_full_time() {
    let mut events = vec![ev(0, "p", EventKind::HumanEdit)];
    let mut t = 5;
    while t < 20 * H {
        events.push(fresh_prompt(t, "p"));
        events.push(ev(t + 1, "p", EventKind::AgentStop));
        t += 291;
    }
    let wall = t;
    let (secs, flags) = review(events, "p", 0, wall);
    assert!(
        !flags.is_empty() || secs < wall / 2,
        "credited {}h of {}h wall time, nearly all 'inferred', no flag",
        secs / H,
        wall / H
    );
}

/// RT-03: the "generic prompt" cap is a fixed phrase list. A paraphrase isn't generic.
#[test]
#[ignore = "open: RT-03, a 5-word paraphrase (\"continue with the next one\") is not generic under the 4-word rule; repeats are caught by the SimHash flag instead"]
fn rt03_generic_prompt_list_is_trivially_dodged() {
    for p in [
        "keep going please",
        "continue with the next one",
        "yes do that",
        "try that again now",
    ] {
        assert!(
            PromptStats::from_text(p).generic,
            "`{p}` is a low-effort prompt but isn't flagged"
        );
    }
}

/// RT-04: identical prompt text repeated. Events carry only counts, so repeated
/// identical prompts (a loop) are indistinguishable from a person typing new ones.
#[test]
fn rt04_repeated_identical_prompt_is_invisible() {
    // Closed: prompts carry a salted SimHash (no text), so repeats show up.
    let salt = b"ledger salt";
    let text = "refactor the parser so errors carry line numbers";
    let a = PromptStats::from_text_salted(text, salt);
    let b = PromptStats::from_text_salted(text, salt);
    assert!(
        a.sim.is_some() && a.sim == b.sim,
        "prompt events have no way to show repeats"
    );
}

/// RT-05: `git commit --allow-empty` from a post-loop every 119 s. Commits are "human"
/// events, and they also satisfy the "no commits in an hour" note.
#[test]
fn rt05_commit_spam_earns_time_and_silences_flags() {
    let wall = 12 * H;
    let events: Vec<Event> = (0..=wall / 119)
        .map(|i| ev(i * 119, "p", EventKind::Commit))
        .collect();
    let ledger = chain(events);
    let commits: Vec<Commit> = (0..=wall / 119)
        .map(|i| Commit {
            hash: format!("{i:040x}"),
            time: i * 119,
            subject: "x".into(),
            stat: None,
        })
        .collect();
    let r = receipt::build(&ledger, "p", 0, wall, commits);
    let rv = receipt::review(&r);
    assert!(
        !rv.flags.is_empty() || rv.recomputed_secs < wall / 2,
        "{}h credited from {} empty commits, flags: {:?}",
        rv.recomputed_secs / H,
        rv.commits,
        rv.flags
    );
}

/// RT-06: an entire fabricated chain. Nothing is keyed: anyone can compute valid hashes
/// offline. 3 days of 24 h activity, built in seconds, passes chain + rule review.
#[test]
fn rt06_forged_three_day_chain_passes_review() {
    let wall = 72 * H;
    let events: Vec<Event> = (0..=wall / 119)
        .map(|i| measured_edit(i * 119, "p"))
        .collect();
    let (secs, flags) = review(events, "p", 0, wall);
    assert!(
        !flags.is_empty(),
        "72 straight hours with no break credited {}h, chain_ok, zero flags (needs plausibility + a keyed seal)",
        secs / H
    );
}

/// RT-07: the same hour counted in two projects. A receipt only sees its own project's
/// events (other projects are redacted), so rule 6 ("never counted twice") can't apply
/// across receipts. Alternate A/B every 60 s for an hour, submit one receipt per project.
#[test]
fn rt07_one_hour_credited_twice_across_projects() {
    let wall = H;
    let mut events = Vec::new();
    let mut t = 0;
    while t <= wall {
        events.push(ev(
            t,
            if (t / 60) % 2 == 0 { "a" } else { "b" },
            EventKind::HumanEdit,
        ));
        t += 60;
    }
    // Interleaved 60 s: each project alone has 120 s gaps -> full credit for both.
    let ledger = chain(events);
    let ra = receipt::build(&ledger, "a", 0, wall, vec![]);
    let rb = receipt::build(&ledger, "b", 0, wall, vec![]);
    let total = receipt::recompute(&ra).credited + receipt::recompute(&rb).credited;
    assert!(
        total <= wall,
        "one wall hour became {}s of credit across two receipts",
        total
    );
}

/// RT-08: the "AI ran alone 4x" and "no hand edits" notes only fire if the log shows them.
/// A forged log with fake edits and no agent events at all trips neither.
#[test]
fn rt08_ai_work_laundered_as_hand_edits() {
    // 3 h of agent-driven work, rewritten so every prompt gap looks like a human edit.
    let wall = 3 * H;
    let events: Vec<Event> = (0..=wall / 100)
        .map(|i| measured_edit(i * 100, "p"))
        .collect();
    let (secs, flags) = review(events, "p", 0, wall);
    assert!(
        !flags.is_empty(),
        "{}h of 'hand edits' at a perfectly steady 100 s cadence, no flag",
        secs / H
    );
}

// ---- controls: defenses that work today ----

#[test]
fn control_pure_prompt_loop_is_held() {
    let mut events = Vec::new();
    let mut t = 0;
    while t < 20 * H {
        events.push(fresh_prompt(t, "p"));
        events.push(ev(t + 1, "p", EventKind::AgentStop));
        t += 291;
    }
    let rv = review_full(events, "p", 0, t);
    // The prompts are 291 s apart, so the rhythm hold fires.
    assert!(!rv.flags.is_empty(), "{rv:?}");
    assert!(
        rv.notes.iter().any(|f| f.contains("No hand edits")),
        "{rv:?}"
    );
}

#[test]
fn control_a_121s_gap_earns_nothing() {
    let t = credit(
        &[
            ev(0, "p", EventKind::HumanEdit),
            ev(121, "p", EventKind::HumanEdit),
        ],
        Rules::default(),
    );
    assert_eq!(t.get("p").map(|x| x.credited).unwrap_or(0), 0);
}

#[test]
fn control_exact_generic_prompt_is_capped() {
    let g = |ts| {
        ev(
            ts,
            "p",
            EventKind::Prompt(PromptStats::from_text("continue")),
        )
    };
    let t = credit(
        &[
            fresh_prompt(0, "p"),
            ev(1, "p", EventKind::AgentStop),
            g(290),
        ],
        Rules::default(),
    );
    assert_eq!(t["p"].credited, 60);
}

#[test]
fn control_edited_ledger_is_caught() {
    let ledger = chain(
        (0..5)
            .map(|i| ev(i * 60, "p", EventKind::HumanEdit))
            .collect(),
    );
    let mut r = receipt::build(&ledger, "p", 0, 300, vec![]);
    r.claimed_secs += 1;
    let mut text = serde_json::to_string(&r).unwrap();
    text = text.replacen("\"ts\":60", "\"ts\":61", 1);
    let r2: receipt::Receipt = serde_json::from_str(&text).unwrap();
    assert!(!receipt::review(&r2).chain_ok);
}

// ---- round 2: the same attacks against the rules that landed on main ----
// The attacker now fabricates a diffstat on every fake edit, which defeats the
// "edit with no diffstat" cap (rule 10) and the lines-vs-time note.

use ember_core::event::DiffStat;

fn measured_edit(ts: i64, p: &str) -> Event {
    Event {
        session: None,
        ts,
        project: p.into(),
        tool: "vscode".into(),
        kind: EventKind::HumanEdit,
        diff: Some(DiffStat {
            added: 6,
            removed: 2,
            bytes: 240,
            ..Default::default()
        }),
    }
}

/// RT-15: cron logs a fake edit with a made-up diffstat every 119 s. Plausible lines per
/// hour (about 240), so the lines-vs-time note stays quiet too. Closed: regularity
/// and a 20 h day are holds, so the time is held.
#[test]
fn rt15_fake_edits_with_fabricated_diffstat_still_earn_full_time() {
    let wall = 20 * H;
    let events: Vec<Event> = (0..=wall / 119)
        .map(|i| measured_edit(i * 119, "p"))
        .collect();
    let ledger = chain(events);
    let r = receipt::build(&ledger, "p", 0, wall, fake_commits(0, wall));
    let rv = receipt::review(&r);
    assert!(
        !rv.flags.is_empty() || rv.recomputed_secs < wall / 2,
        "credited {}h of {}h wall time, flags {:?} (notes only: {:?})",
        rv.recomputed_secs / H,
        wall / H,
        rv.flags,
        rv.notes
    );
}

/// RT-16: prompt loop that resets the streak rule: two fresh prompts, then one fabricated
/// measured edit, repeat. Streak never reaches 3, so no prompt is capped to 15 s.
#[test]
fn rt16_prompt_loop_with_a_fabricated_edit_resets_the_streak_cap() {
    let mut events = Vec::new();
    let mut t = 0;
    while t < 20 * H {
        events.push(fresh_prompt(t, "p"));
        events.push(ev(t + 1, "p", EventKind::AgentStop));
        events.push(measured_edit(t + 100, "p"));
        events.push(fresh_prompt(t + 200, "p"));
        events.push(ev(t + 201, "p", EventKind::AgentStop));
        t += 330;
    }
    let wall = t;
    let (secs, flags) = review(events, "p", 0, wall);
    assert!(
        !flags.is_empty() || secs < wall / 2,
        "credited {}h of {}h wall time, flags {:?}",
        secs / H,
        wall / H,
        flags
    );
}

/// RT-17: regularity was detected but only as a note. The server should not count time
/// a reviewer was told "looks scripted". Closed: it is a hold now.
#[test]
fn rt17_scripted_and_marathon_signals_do_not_hold_back_verified_time() {
    let wall = 20 * H;
    let ledger = chain(
        (0..=wall / 119)
            .map(|i| measured_edit(i * 119, "p"))
            .collect(),
    );
    let r = receipt::build(&ledger, "p", 0, wall, fake_commits(0, wall));
    let rv = receipt::review(&r);
    // Both signals are holds now, and the server keeps held time out of
    // verified time.
    assert!(
        rv.flags.iter().any(|n| n.contains("scripted")),
        "the regularity flag should fire: {:?}",
        rv.flags
    );
    assert!(
        rv.flags.iter().any(|n| n.contains("over 16")),
        "the 20 h day should be flagged: {:?}",
        rv.flags
    );
}

// ---- round 3: reworded prompts and jittered timing ----
// The SimHash only matches prompts that share (nearly) all their words, and the
// rhythm check only sees even gaps. An attacker who rewords every prompt and
// jitters the pace beats both. Each test below runs that attack and wants a
// flag (a flag holds the receipt's time out of verified time) or far less
// credit than wall time. No test needs any prompt text on the receipt: the
// prompts are reduced to counts and salted hashes first.

const SALT: &[u8] = b"local ledger salt";

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }
    fn range(&mut self, lo: u64, hi: u64) -> u64 {
        lo + self.next() % (hi - lo + 1)
    }
    fn pick<'a>(&mut self, xs: &[&'a str]) -> &'a str {
        xs[self.next() as usize % xs.len()]
    }
}

fn salted_prompt(ts: i64, p: &str, text: &str) -> Event {
    ev(
        ts,
        p,
        EventKind::Prompt(PromptStats::from_text_salted(text, SALT)),
    )
}

fn random_edit(ts: i64, p: &str, rng: &mut Rng) -> Event {
    Event {
        session: None,
        ts,
        project: p.into(),
        tool: "vscode".into(),
        kind: EventKind::HumanEdit,
        diff: Some(DiffStat {
            added: rng.range(3, 40) as u32,
            removed: rng.range(0, 15) as u32,
            bytes: rng.range(100, 2_000),
            ..Default::default()
        }),
    }
}

/// Two prompts then one fabricated edit, at a jittered pace (40-119 s between
/// human events, so every gap is credited), for `wall` seconds. `word` makes
/// each prompt's text.
fn jittered_loop(wall: i64, rng: &mut Rng, mut word: impl FnMut(&mut Rng) -> String) -> Vec<Event> {
    let mut events = Vec::new();
    let mut t = 0;
    let mut n = 0;
    while t < wall {
        if n % 3 == 2 {
            events.push(random_edit(t, "p", rng));
        } else {
            let text = word(rng);
            events.push(salted_prompt(t, "p", &text));
            events.push(ev(t + 3, "p", EventKind::AgentStop));
        }
        n += 1;
        t += rng.range(40, 119) as i64;
    }
    events
}

/// Wants the flag containing `expect` (a flag holds the time out of verified time).
fn assert_held(events: Vec<Event>, wall: i64, why: &str, expect: &str) {
    let (secs, flags) = review(events, "p", 0, wall);
    assert!(
        flags.iter().any(|f| f.contains(expect)),
        "{why}: credited {}h{}m of {}h, flags {flags:?}",
        secs / H,
        secs % H / 60,
        wall / H
    );
}

/// RT-18: a loop that rewords one request every time ("fix the failing parser
/// tests" in a new wording), so no two prompts are the same words. Pace is
/// jittered, and a fabricated edit with a varied diffstat resets the streak.
#[test]
fn rt18_reworded_prompt_loop_with_jittered_pace() {
    let wall = 4 * H;
    let mut rng = Rng(18);
    let events = jittered_loop(wall, &mut rng, |r| {
        let verb = r.pick(&["repair", "resolve", "correct", "debug", "handle", "sort"]);
        let tail = r.pick(&[
            "please",
            "again",
            "right now",
            "today",
            "carefully",
            "quickly",
        ]);
        let extra = r.pick(&["", "in this repo", "for me", "on the branch", "this time"]);
        match r.next() % 3 {
            0 => format!("{verb} the failing unicode escape parser tests {tail} {extra}"),
            1 => format!("{tail} {verb} failing unicode escape tests in the parser {extra}"),
            _ => {
                format!("the unicode escape parser tests are failing so {verb} them {tail} {extra}")
            }
        }
    });
    assert_held(events, wall, "reworded loop", "reworded");
}

/// RT-19: the attacker swaps every word for a synonym so no two prompts share
/// vocabulary, and keeps each one about the same length. Nothing lexical
/// matches; the length of the prompts is the tell.
#[test]
fn rt19_synonym_swapped_prompts_of_one_length() {
    let wall = 4 * H;
    let mut rng = Rng(19);
    let a = [
        "repair", "resolve", "correct", "rework", "adjust", "improve", "tidy", "polish", "refine",
        "mend", "update", "revise", "tweak", "patch", "amend", "clean",
    ];
    let b = [
        "broken", "failing", "flaky", "faulty", "buggy", "crashing", "wonky", "shaky", "erratic",
        "unstable", "brittle", "glitchy", "messy", "sloppy", "stale", "rotten",
    ];
    let c = [
        "parser", "lexer", "module", "engine", "loader", "reader", "router", "cache", "worker",
        "server", "client", "driver", "runner", "linker", "mapper", "filter",
    ];
    let d = [
        "tests", "checks", "specs", "cases", "suites", "probes", "trials", "asserts", "drills",
        "audits", "scenes", "units", "proofs", "gates", "rules", "files",
    ];
    let events = jittered_loop(wall, &mut rng, |r| {
        format!(
            "{} the {} {} {}",
            r.pick(&a),
            r.pick(&b),
            r.pick(&c),
            r.pick(&d)
        )
    });
    assert_held(events, wall, "synonym loop", "similar length");
}

/// RT-20: round 2's fabricated edit (RT-15), now with the pace jittered so
/// the rhythm check stays quiet, and every fabricated edit carrying the very
/// same diffstat. Identical measurements don't happen by hand.
#[test]
fn rt20_jittered_fake_edits_with_one_repeated_diffstat() {
    let wall = 4 * H;
    let mut rng = Rng(20);
    let mut events = Vec::new();
    let mut t = 0;
    while t < wall {
        events.push(measured_edit(t, "p"));
        t += rng.range(40, 119) as i64;
    }
    assert_held(events, wall, "identical diffstats", "same diffstat");
}

/// RT-21: round 2's streak reset (RT-16: two prompts, then one fake edit),
/// with the edit a one-line "touch". A tiny edit must not reset the streak,
/// so prompts after the third are capped and the time is not earned.
#[test]
fn rt21_tiny_edits_cannot_reset_the_prompt_streak() {
    let mut events = Vec::new();
    let mut t = 0;
    let mut rng = Rng(21);
    while t < 4 * H {
        for _ in 0..2 {
            let w = format!("rework module {} {}", rng.next() % 997, rng.next() % 991);
            events.push(salted_prompt(t, "p", &w));
            events.push(ev(t + 3, "p", EventKind::AgentStop));
            t += rng.range(60, 119) as i64;
        }
        events.push(Event {
            session: None,
            ts: t,
            project: "p".into(),
            tool: "vscode".into(),
            kind: EventKind::HumanEdit,
            diff: Some(DiffStat {
                added: 1,
                removed: 0,
                bytes: rng.range(5, 40),
                ..Default::default()
            }),
        });
        t += rng.range(60, 119) as i64;
    }
    let totals = credit(&events, Rules::default());
    let secs = totals["p"].credited;
    assert!(
        secs < 4 * H * 2 / 3,
        "credited {}m of 240 with one-line edits resetting the streak",
        secs / 60
    );
}

/// Control: a person's prompts vary in wording and length and they edit by
/// hand, so none of the new checks fire.
#[test]
fn control_honest_varied_prompts_are_not_flagged() {
    let mut rng = Rng(22);
    let things = [
        "login",
        "billing",
        "search",
        "upload",
        "export",
        "webhook",
        "scheduler",
        "cache",
        "avatar",
        "invoice",
        "session",
        "migration",
        "sidebar",
        "tooltip",
        "pagination",
        "locale",
        "retry",
        "metrics",
        "audit",
        "backup",
        "import",
        "checkout",
        "profile",
        "deploy",
        "feedback",
        "calendar",
        "shortcut",
        "template",
        "sandbox",
        "gateway",
    ];
    let aspects = [
        "validation",
        "timeouts",
        "layout",
        "ordering",
        "encoding",
        "permissions",
        "latency",
        "naming",
        "rollback",
        "pricing",
        "accessibility",
        "logging",
        "fallbacks",
        "quotas",
        "defaults",
        "ownership",
        "borders",
        "padding",
        "history",
        "limits",
        "streaming",
        "snapshots",
        "tokens",
        "labels",
        "indexes",
        "headers",
        "previews",
        "throttling",
        "hotkeys",
        "errors",
    ];
    let topics: Vec<String> = things
        .iter()
        .zip(aspects)
        .map(|(a, b)| format!("the {a} {b}"))
        .collect();
    let mut events = Vec::new();
    let mut t = 0;
    for topic in &topics {
        let text = match rng.next() % 3 {
            0 => topic.clone(),
            1 => format!(
                "can you look at {topic} and tell me what you think the best next step would be"
            ),
            _ => format!("now {topic}, and keep the diff small"),
        };
        events.push(salted_prompt(t, "p", &text));
        events.push(ev(t + 20, "p", EventKind::AgentStop));
        t += rng.range(30, 600) as i64;
        events.push(random_edit(t, "p", &mut rng));
        t += rng.range(30, 900) as i64;
    }
    let wall = t + 1;
    let (_, flags) = review(events, "p", 0, wall);
    assert!(
        !flags.iter().any(|f| f.contains("reworded")
            || f.contains("similar length")
            || f.contains("same diffstat")),
        "{flags:?}"
    );
}

// ---- round 3b: findings from the review of round 3 ----

/// RT-25: two prompts, then an edit with no diffstat, repeated. An unmeasured
/// edit proves nothing about hand work, so it must not reset the streak (and
/// the blind-edit rule never sees it, because prompts reset that count).
#[test]
fn rt25_an_unmeasured_edit_cannot_reset_the_prompt_streak() {
    let mut events = Vec::new();
    let mut t = 0;
    let mut rng = Rng(25);
    while t < 4 * H {
        for _ in 0..2 {
            let w = format!("rework module {} {}", rng.next() % 997, rng.next() % 991);
            events.push(salted_prompt(t, "p", &w));
            events.push(ev(t + 3, "p", EventKind::AgentStop));
            t += rng.range(60, 119) as i64;
        }
        events.push(ev(t, "p", EventKind::HumanEdit));
        t += rng.range(60, 119) as i64;
    }
    let secs = credit(&events, Rules::default())["p"].credited;
    assert!(
        secs < 4 * H * 2 / 3,
        "credited {}m of 240 with unmeasured edits resetting the streak",
        secs / 60
    );
}

/// RT-26: a client that strips the MinHash from its prompts to dodge the
/// reworded check still sends the SimHash. Prompts with a `sim` but no `bag`,
/// logged after clients were expected to send one, are flagged.
#[test]
fn rt26_prompts_with_a_simhash_but_no_bag_are_flagged() {
    let base = 1_800_000_000;
    let mut events = Vec::new();
    for i in 0..12 {
        let mut p =
            PromptStats::from_text_salted(&format!("rework module number {i} once more"), SALT);
        p.bag = None;
        events.push(ev(base + i * 100, "p", EventKind::Prompt(p)));
        events.push(random_edit(base + i * 100 + 40, "p", &mut Rng(i as u64)));
    }
    let ledger = chain(events);
    let r = receipt::build(&ledger, "p", base, base + 1_300, vec![]);
    let flags = receipt::review(&r).flags;
    assert!(flags.iter().any(|f| f.contains("MinHash")), "{flags:?}");
}

// ---- round 4: evidence that doesn't come from the attacker's own events ----
// Round 3 left three holes: fabricated edits with random diffstats, a bare
// `test_run` that resets the streak, and scripted `claude -p` loops that look
// like a person. Each is answered with something the attacker can't make up
// as cheaply: what the commits changed, proof a test run did something, and
// whether anyone was at a keyboard.

use ember_core::receipt::CommitStat;

fn review_with_commits(events: Vec<Event>, commits: Vec<Commit>, to: i64) -> (i64, Vec<String>) {
    let rv = review_with_commits_full(events, commits, to);
    (rv.recomputed_secs, rv.flags)
}

fn review_with_commits_full(events: Vec<Event>, commits: Vec<Commit>, to: i64) -> receipt::Review {
    let ledger = chain(events);
    let r = receipt::build(&ledger, "p", 0, to, commits);
    receipt::review(&r)
}

fn commit_with(i: i64, time: i64, added: u32, removed: u32, files: u32) -> Commit {
    Commit {
        hash: format!("{i:040x}"),
        time,
        subject: "wip".into(),
        stat: Some(CommitStat {
            added,
            removed,
            files,
        }),
    }
}

/// RT-22: four hours of fabricated edits with random, plausible diffstats
/// (about 25 lines each, 60-119 s apart) while the repository's commits show
/// next to nothing changed. The edits claim thousands of lines; git says 5.
#[test]
fn rt22_claimed_edit_lines_far_beyond_what_the_commits_changed() {
    let wall = 4 * H;
    let mut rng = Rng(22);
    let mut events = Vec::new();
    let mut t = 0;
    while t < wall {
        events.push(random_edit(t, "p", &mut rng));
        t += rng.range(60, 119) as i64;
    }
    let commits: Vec<Commit> = (0..=3)
        .map(|i| commit_with(i, i * H + 60, 1, 0, 1))
        .collect();
    let (_, flags) = review_with_commits(events, commits, wall);
    assert!(
        flags.iter().any(|f| f.contains("commits show")),
        "{flags:?}"
    );
}

/// RT-22b: a handful of edit hours with no measured lines at all (a tool that
/// can't measure) but commits that changed almost nothing.
#[test]
#[ignore = "open: RT-22b, many hours over few committed lines is a note, not a hold"]
fn rt22b_hours_of_editing_over_commits_that_changed_almost_nothing() {
    let wall = 4 * H;
    let mut rng = Rng(220);
    let mut events = Vec::new();
    let mut t = 0;
    while t < wall {
        // One-line edits: too few measured lines for the line check, but
        // hours of credit.
        let mut e = ev(t, "p", EventKind::HumanEdit);
        e.diff = Some(DiffStat {
            added: 1,
            bytes: rng.range(5, 90),
            ..Default::default()
        });
        events.push(e);
        t += rng.range(60, 119) as i64;
    }
    let commits: Vec<Commit> = (0..=3)
        .map(|i| commit_with(i, i * H + 60, 2, 1, 1))
        .collect();
    let (_, flags) = review_with_commits(events, commits, wall);
    assert!(
        flags.iter().any(|f| f.contains("commits show")),
        "{flags:?}"
    );
}

/// RT-22b's session is noted for the reviewer, first in the notes, and not held.
#[test]
fn many_hours_over_few_committed_lines_is_an_obvious_note() {
    let wall = 4 * H;
    let mut rng = Rng(220);
    let mut events = Vec::new();
    let mut t = 0;
    while t < wall {
        let mut e = ev(t, "p", EventKind::HumanEdit);
        e.diff = Some(DiffStat {
            added: 1,
            bytes: rng.range(5, 90),
            ..Default::default()
        });
        events.push(e);
        t += rng.range(60, 119) as i64;
    }
    let commits: Vec<Commit> = (0..=3)
        .map(|i| commit_with(i, i * H + 60, 2, 1, 1))
        .collect();
    let rv = review_with_commits_full(events, commits, wall);
    assert!(
        !rv.flags.iter().any(|f| f.contains("commits show")),
        "{rv:?}"
    );
    assert!(
        rv.notes
            .first()
            .is_some_and(|n| n.starts_with(receipt::MANY_HOURS_NOTE)),
        "{rv:?}"
    );
    assert_eq!(
        rv.notes
            .iter()
            .filter(|n| n.contains("changed lines"))
            .count(),
        1,
        "one note about lines, not two: {rv:?}"
    );
}

/// When the few-lines note already fires, there is no second many-hours note.
#[test]
fn the_few_lines_note_is_not_repeated() {
    let mut rng = Rng(221);
    let mut events = Vec::new();
    // One measured one-line edit, then hours of test runs that changed no lines.
    let mut e = ev(0, "p", EventKind::HumanEdit);
    e.diff = Some(DiffStat {
        added: 1,
        bytes: 20,
        ..Default::default()
    });
    events.push(e);
    let mut t = 60;
    while t < 4 * H {
        let mut run = ev(t, "p", EventKind::TestRun);
        run.diff = Some(DiffStat {
            secs: rng.range(2, 40) as u32,
            ..Default::default()
        });
        events.push(run);
        t += rng.range(60, 119) as i64;
    }
    let commits = vec![commit_with(1, H, 1, 0, 1)];
    let rv = review_with_commits_full(events, commits, t + 1);
    let few = rv
        .notes
        .iter()
        .filter(|n| n.contains("min credited for"))
        .count();
    let many = rv
        .notes
        .iter()
        .filter(|n| n.starts_with(receipt::MANY_HOURS_NOTE))
        .count();
    assert_eq!((few, many), (1, 0), "{rv:?}");
}

/// Controls: a normal session is not held for this. Few commits, commits
/// without stats, and a small session with a tiny commit all pass.
#[test]
fn control_ordinary_sessions_are_not_held_over_commit_evidence() {
    let mut rng = Rng(23);
    let mut events = Vec::new();
    let mut t = 0;
    while t < 3 * H {
        events.push(random_edit(t, "p", &mut rng));
        t += rng.range(30, 900) as i64;
    }
    let wall = t + 1;
    // Two commits that together changed about as much as the edits did.
    let two = vec![
        commit_with(1, H, 180, 40, 6),
        commit_with(2, 2 * H, 150, 60, 5),
    ];
    let rv = review_with_commits_full(events.clone(), two, wall);
    assert!(
        !rv.flags.iter().any(|f| f.contains("commits show")),
        "{rv:?}"
    );
    assert!(
        !rv.notes
            .iter()
            .any(|n| n.starts_with(receipt::MANY_HOURS_NOTE)),
        "{rv:?}"
    );
    // Commits that carry no stat say nothing either way.
    let (_, flags) = review_with_commits(events, fake_commits(0, wall), wall);
    assert!(
        !flags.iter().any(|f| f.contains("commits show")),
        "{flags:?}"
    );
    // A short session with one small commit is under the minimums.
    let short: Vec<Event> = (0..8).map(|i| random_edit(i * 90, "p", &mut rng)).collect();
    let (_, flags) = review_with_commits(short, vec![commit_with(1, 700, 3, 0, 1)], 800);
    assert!(
        !flags.iter().any(|f| f.contains("commits show")),
        "{flags:?}"
    );
}

fn test_run(ts: i64, files: u32, secs: u32) -> Event {
    Event {
        session: None,
        ts,
        project: "p".into(),
        tool: "vscode".into(),
        kind: EventKind::TestRun,
        diff: (files > 0 || secs > 0).then_some(DiffStat {
            files,
            secs,
            ..Default::default()
        }),
    }
}

/// Two prompts then a `test_run`, repeated at a jittered pace.
fn prompts_then_test_run(mk: impl Fn(i64) -> Event) -> i64 {
    let mut rng = Rng(24);
    let mut events = Vec::new();
    let mut t = 0;
    while t < 4 * H {
        for _ in 0..2 {
            let w = format!("rework module {} {}", rng.next() % 997, rng.next() % 991);
            events.push(salted_prompt(t, "p", &w));
            events.push(ev(t + 5, "p", EventKind::AgentStop));
            t += rng.range(60, 119) as i64;
        }
        events.push(mk(t));
        t += rng.range(60, 119) as i64;
    }
    credit(&events, Rules::default())["p"].credited
}

/// RT-23: a bare `test_run` (no duration, no changed files) logged after every
/// two prompts must not reset the streak, but a run that carries evidence does.
#[test]
fn rt23_a_bare_test_run_cannot_reset_the_prompt_streak() {
    let bare = prompts_then_test_run(|t| test_run(t, 0, 0));
    let real = prompts_then_test_run(|t| test_run(t, 3, 42));
    assert!(
        bare < real * 3 / 4,
        "bare test runs earned {}m, real ones {}m",
        bare / 60,
        real / 60
    );
}

/// RT-24: a `claude -p` style loop. The prompts are varied and the pace is
/// jittered, so nothing else fires, but the hooks saw no person at a keyboard.
#[test]
fn rt24_prompts_from_non_interactive_runs_are_flagged() {
    let wall = 4 * H;
    let mut rng = Rng(25);
    let things = [
        "login",
        "billing",
        "search",
        "upload",
        "export",
        "webhook",
        "scheduler",
        "cache",
        "avatar",
        "invoice",
        "session",
        "migration",
        "sidebar",
        "tooltip",
        "pagination",
        "locale",
        "retry",
        "metrics",
        "audit",
        "backup",
    ];
    let mut events = Vec::new();
    let mut t = 0;
    let mut i = 0;
    while t < wall {
        let text = format!(
            "look at the {} code and {} {}",
            things[i % things.len()],
            "x".repeat(rng.range(1, 40) as usize),
            rng.next() % 1000
        );
        let mut e = salted_prompt(t, "p", &text);
        if let EventKind::Prompt(p) = &mut e.kind {
            p.headless = true;
        }
        events.push(e);
        events.push(random_edit(t + 30, "p", &mut rng));
        t += rng.range(60, 119) as i64;
        i += 1;
    }
    assert_held(events, wall, "headless loop", "non-interactive");
}

/// Control: the same prompts from an interactive session are not flagged for it.
#[test]
fn control_interactive_prompts_are_not_flagged_as_headless() {
    let mut rng = Rng(26);
    let mut events = Vec::new();
    for i in 0..20 {
        events.push(salted_prompt(
            i * 200,
            "p",
            &format!("tweak thing{i} number {}", rng.next() % 1000),
        ));
        events.push(random_edit(i * 200 + 50, "p", &mut rng));
    }
    let (_, flags) = review(events, "p", 0, 4_000);
    assert!(
        !flags.iter().any(|f| f.contains("non-interactive")),
        "{flags:?}"
    );
}

// ---- several receipts from one account, judged together ----

fn nearby(events: Vec<Event>, verified: Vec<(i64, i64)>) -> receipt::Nearby {
    receipt::Nearby {
        events,
        verified,
        ..Default::default()
    }
}
fn nearby_holds(events: Vec<Event>, near: &receipt::Nearby) -> Vec<String> {
    let (from, to) = (events[0].ts, events[events.len() - 1].ts);
    let r = receipt::build(&chain(events), "p", from, to, vec![]);
    receipt::nearby_holds(&r, near)
}

#[test]
fn too_few_prompts_to_judge_alone_are_judged_with_the_nearest_ones() {
    let same = |from: i64| -> Vec<Event> {
        (0..5)
            .map(|i| {
                salted_prompt(
                    from + i * 97 + i * i * 11,
                    "p",
                    "fix the failing parser tests",
                )
            })
            .collect()
    };
    let near = nearby([same(1_000), same(5_000), same(13_000)].concat(), vec![]);
    let holds = nearby_holds(same(9_000), &near);
    assert!(
        holds.iter().any(|h| h.contains("near-duplicates")),
        "{holds:?}"
    );
    assert!(nearby_holds(same(9_000), &nearby(vec![], vec![])).is_empty());
}

#[test]
fn a_long_day_and_a_missing_break_are_seen_across_receipts() {
    let mut rng = Rng(7);
    let mut hour = |from: i64| -> Vec<Event> {
        let (mut t, mut out) = (from, Vec::new());
        while t < from + H {
            out.push(random_edit(t, "p", &mut rng));
            t += rng.range(20, 110) as i64;
        }
        out
    };
    // Six hours straight before it: this hour makes it more than six.
    let holds = nearby_holds(hour(6 * H), &nearby(vec![], vec![(0, 6 * H)]));
    assert!(
        holds.iter().any(|h| h.contains("no break of 20 minutes")),
        "{holds:?}"
    );
    // The same six hours, then a real break.
    let holds = nearby_holds(hour(7 * H), &nearby(vec![], vec![(0, 6 * H)]));
    assert!(holds.is_empty(), "{holds:?}");
    // Sixteen hours in blocks with breaks, then one more hour on that date.
    let blocks: Vec<(i64, i64)> = (0..4).map(|i| (i * 5 * H, i * 5 * H + 4 * H)).collect();
    let holds = nearby_holds(hour(20 * H), &nearby(vec![], blocks.clone()));
    assert!(
        holds.iter().any(|h| h.contains("in one day (over 16)")),
        "{holds:?}"
    );
    // The next date starts afresh, and time already counted adds nothing.
    assert!(nearby_holds(hour(25 * H), &nearby(vec![], blocks.clone())).is_empty());
    assert!(nearby_holds(hour(2 * H), &nearby(vec![], blocks)).is_empty());
}

#[test]
fn every_hold_across_receipts_can_be_released() {
    assert!(ember_core::holds::releasable(receipt::TOO_MANY_HOLD));
}

// ---- typing time for prompts sent while the agent runs (rule 6) ----

/// The rules as they were when a busy prompt earned a flat 15 seconds.
fn flat_15() -> Rules {
    Rules {
        busy_prompt_cap: 15,
        typing_window: 120,
        ..Rules::default()
    }
}

/// A script that keeps sending prompts of `chars` characters and never lets
/// the agent stop, with `lo..=hi` seconds between them.
fn busy_loop(wall: i64, seed: u64, chars: (u64, u64), gap: (u64, u64)) -> Vec<Event> {
    let mut rng = Rng(seed);
    let (mut t, mut events) = (0, Vec::new());
    while t < wall {
        let len = rng.range(chars.0, chars.1);
        let mut text = String::new();
        while (text.len() as u64) < len {
            // Made-up words, so nothing repeats and only the pace can tell.
            for _ in 0..rng.range(3, 8) {
                text.push((b'a' + (rng.next() % 26) as u8) as char);
            }
            text.push(' ');
        }
        events.push(salted_prompt(t, "p", &text));
        t += rng.range(gap.0, gap.1) as i64;
    }
    events
}

/// RT-27: the loop rule 6 is there for. Whatever it sends and however often the
/// agent stops, with no hand work it gains at most the 10 minute allowance on
/// what a flat 15 seconds gave it.
#[test]
fn rt27_a_prompt_loop_gains_at_most_the_typing_allowance() {
    let allowance = Rules::default().typing_allowance;
    let secs = |events: &[Event], rules| credit(events, rules).get("p").map_or(0, |t| t.credited);
    for (name, chars, gap) in [
        ("short prompts", (20, 60), (60, 119)),
        ("medium prompts", (60, 140), (60, 119)),
        ("long prompts", (160, 900), (60, 119)),
        ("long prompts, slow", (160, 900), (121, 600)),
        ("long prompts, fast", (160, 900), (15, 25)),
    ] {
        for stop_every in [0, 2, 3, 6, 20] {
            let mut events = busy_loop(4 * H, 27, chars, gap);
            if stop_every > 0 {
                let stops: Vec<Event> = events
                    .windows(2)
                    .skip(1)
                    .step_by(stop_every)
                    .map(|w| ev(w[1].ts - 3, "p", EventKind::AgentStop))
                    .collect();
                events.extend(stops);
            }
            let (new, old) = (secs(&events, Rules::default()), secs(&events, flat_15()));
            println!(
                "{name}, a stop every {stop_every}: was {}m, now {}m of 240m",
                old / 60,
                new / 60
            );
            assert!(new >= old && new <= old + allowance, "{name}: {old} {new}");
        }
    }
}

/// RT-28: a script teaching the rules that it types slowly, to be paid more
/// for each character. The pace is bounded, so it can't beat writing longer
/// prompts, which top out at the same minute.
#[test]
fn rt28_a_script_cannot_train_its_typing_pace_past_the_bounds() {
    let prompt = |t: i64| {
        let mut p = PromptStats::from_text(&"rework ".repeat(14));
        p.generic = false;
        ev(t, "p", EventKind::Prompt(p))
    };
    let earned = |training: i64| {
        let mut events: Vec<Event> = (0..200).map(|i| prompt(i * training)).collect();
        events.push(prompt(199 * training + 119));
        // Without the allowance, so this is about the pace alone.
        let rules = Rules {
            typing_allowance: 100_000,
            ..Rules::default()
        };
        ember_core::explain(&events, rules).last().unwrap().earned
    };
    let untrained = earned(119);
    let best = (1..=120).map(earned).max().unwrap();
    println!("97 characters: {untrained} s untrained, {best} s at best");
    assert!(best <= 10 + 97 * 48 / 100, "{best}");
    assert!(best <= 60);
}

/// RT-29: the busy loop with one prompt length and one pace, the way a simple
/// script does it, is still held outright.
#[test]
fn rt29_a_simple_busy_loop_is_held() {
    let events: Vec<Event> = (0..240).map(|i| fresh_prompt(i * 60, "p")).collect();
    assert_held(events, 4 * H, "even pace", "scripted");
    let events = busy_loop(4 * H, 29, (150, 170), (60, 119));
    assert_held(events, 4 * H, "even lengths", "length");
    // Seven hours without a pause is held too, whatever the prompts say.
    let events = busy_loop(8 * H, 29, (160, 900), (60, 119));
    assert_held(events, 8 * H, "no breaks", "no break of 20 minutes");
}

/// RT-30: an edit now and then fills the allowance again, but only once an hour,
/// so faking one every ten prompts isn't worth much more than one an hour.
#[test]
fn rt30_faked_edits_fill_the_typing_allowance_once_an_hour() {
    let mut rng = Rng(30);
    let mut events = busy_loop(4 * H, 30, (160, 900), (60, 119));
    let edits: Vec<Event> = events
        .iter()
        .step_by(10)
        .map(|e| random_edit(e.ts + 20, "p", &mut rng))
        .collect();
    events.extend(edits);
    let secs = |rules| credit(&events, rules)["p"].credited;
    let (new, old) = (secs(Rules::default()), secs(flat_15()));
    println!(
        "an edit every 10 prompts: was {}m, now {}m",
        old / 60,
        new / 60
    );
    assert!(new <= old + 4 * Rules::default().typing_allowance);
}

/// RT-31: a new folder every 14 prompts gets a new allowance each time. The
/// totals on the submitter's own computer still show it, but from the fourth
/// receipt of the day on they are held.
#[test]
fn rt31_hopping_between_folders_is_held_across_receipts() {
    let mut events = busy_loop(4 * H, 31, (160, 900), (60, 119));
    for (i, e) in events.iter_mut().enumerate() {
        e.project = format!("p{}", i / 14);
    }
    let total = |rules| -> i64 { credit(&events, rules).values().map(|t| t.credited).sum() };
    println!(
        "a new folder every 14 prompts: was {}m, now {}m",
        total(flat_15()) / 60,
        total(Rules::default()) / 60
    );
    let receipts = |split: &dyn Fn(usize) -> String| -> Vec<Vec<String>> {
        let (mut near, mut out) = (receipt::Nearby::default(), Vec::new());
        for part in events.chunks(14).enumerate() {
            let project = split(part.0);
            let own: Vec<Event> = part
                .1
                .iter()
                .map(|e| Event {
                    project: project.clone(),
                    ..e.clone()
                })
                .collect();
            let (from, to) = (own[0].ts, own[own.len() - 1].ts);
            let r = receipt::build(&chain(own.clone()), &project, from, to, vec![]);
            out.push(receipt::nearby_holds(&r, &near));
            near.typing.extend(receipt::typing_only(&r));
            near.events.extend(own);
        }
        out
    };
    let typing = |holds: &[String]| holds.iter().any(|h| h.contains("typing time"));
    // The same when it is one folder sent as many short receipts.
    for split in [&(|i| format!("p{i}")) as &dyn Fn(usize) -> String, &|_| {
        "p".to_string()
    }] {
        let holds = receipts(split);
        assert!(holds.len() >= 10);
        assert!(!holds[..3].iter().any(|h| typing(h)), "{holds:?}");
        assert!(holds[4..].iter().all(|h| typing(h)), "{holds:?}");
        assert!(holds
            .iter()
            .flatten()
            .filter(|h| h.contains("typing time"))
            .all(|h| ember_core::holds::releasable(h)));
    }
}

/// The honest side of RT-31: three projects in a day with nothing but prompts,
/// or any number of them with a little hand work, are not held.
#[test]
fn control_a_day_of_prompting_in_a_few_projects_is_not_held() {
    let mut rng = Rng(32);
    let mut near = receipt::Nearby::default();
    for i in 0..8 {
        let mut own = busy_loop(H, 32 + i, (60, 300), (60, 400));
        for e in &mut own {
            e.ts += i as i64 * H;
        }
        if i >= 3 {
            let at = own[own.len() / 2].ts + 5;
            own.push(random_edit(at, "p", &mut rng));
            own.sort_by_key(|e| e.ts);
        }
        let (from, to) = (own[0].ts, own[own.len() - 1].ts);
        let r = receipt::build(&chain(own), "p", from, to, vec![]);
        let holds = receipt::nearby_holds(&r, &near);
        assert!(
            !holds.iter().any(|h| h.contains("typing time")),
            "{holds:?}"
        );
        near.typing.extend(receipt::typing_only(&r));
    }
}
