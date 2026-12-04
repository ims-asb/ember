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
        })
        .collect()
}
const H: i64 = 3600;

/// Receipt for the whole log, reviewed. Returns (recomputed secs, flags).
fn review(events: Vec<Event>, project: &str, from: i64, to: i64) -> (i64, Vec<String>) {
    let ledger = chain(events);
    let r = receipt::build(&ledger, project, from, to, fake_commits(from, to));
    let rv = receipt::review(&r);
    (rv.recomputed_secs, rv.flags)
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
/// flag (a pure prompt loop IS flagged today: see control_pure_prompt_loop_is_flagged). Each agent stop is followed by a prompt 290 s later,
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
#[ignore = "open: RT-03, generic prompts are an exact phrase list (left for the prompt-rule work)"]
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
#[ignore = "open: RT-04, prompt events carry no fingerprint, so repeats are invisible"]
fn rt04_repeated_identical_prompt_is_invisible() {
    let a = PromptStats::from_text("refactor the parser so errors carry line numbers");
    let b = PromptStats::from_text("refactor the parser so errors carry line numbers");
    // Want a content-free fingerprint (e.g. salted hash) so reviewers can see repeats.
    let json = serde_json::to_value(a).unwrap();
    assert!(
        json.get("fingerprint").is_some() || a != b,
        "prompt events have no way to show repeats"
    );
}

/// RT-05: `git commit --allow-empty` from a post-loop every 119 s. Commits are "human"
/// events, and they also satisfy the "no commits in an hour" flag.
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
#[ignore = "open: RT-06, a 72 h unbroken log has no plausibility flag in the review (the seal and witness rule stop forging it, not this)"]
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

/// RT-08: the "AI ran alone 4x" and "no hand edits" flags only fire if the log shows them.
/// A forged log with fake edits and no agent events at all trips neither.
#[test]
#[ignore = "open: RT-08, steady-cadence forged hand edits are not flagged"]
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
fn control_pure_prompt_loop_is_flagged() {
    let mut events = Vec::new();
    let mut t = 0;
    while t < 20 * H {
        events.push(fresh_prompt(t, "p"));
        events.push(ev(t + 1, "p", EventKind::AgentStop));
        t += 291;
    }
    let (_, flags) = review(events, "p", 0, t);
    assert!(
        flags.iter().any(|f| f.contains("No hand edits")),
        "{flags:?}"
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
        ts,
        project: p.into(),
        tool: "vscode".into(),
        kind: EventKind::HumanEdit,
        diff: Some(DiffStat {
            added: 6,
            removed: 2,
            bytes: 240,
        }),
    }
}

/// RT-15: cron logs a fake edit with a made-up diffstat every 119 s. Plausible lines per
/// hour (about 240), so the lines-vs-time note stays quiet too. Regularity and a 20 h
/// day are only reviewer *notes*, not flags, so the receipt still verifies.
#[test]
#[ignore = "open: RT-15, fake edits with a fabricated diffstat earn ~full wall time and only draw notes"]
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
#[ignore = "open: RT-16, two prompts + one fabricated edit in a loop resets the prompt-streak cap"]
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

/// RT-17: regularity is detected but only as a note. Whatever a note says, the server
/// should not count time a reviewer was told "looks scripted" until someone looks.
#[test]
#[ignore = "open: RT-17, 'looks scripted' and 'over 16 h in a day' are notes, so the time still verifies"]
fn rt17_scripted_and_marathon_signals_do_not_hold_back_verified_time() {
    let wall = 20 * H;
    let ledger = chain(
        (0..=wall / 119)
            .map(|i| measured_edit(i * 119, "p"))
            .collect(),
    );
    let r = receipt::build(&ledger, "p", 0, wall, fake_commits(0, wall));
    let rv = receipt::review(&r);
    assert!(
        rv.notes.iter().any(|n| n.contains("scripted")),
        "the regularity note should fire: {:?}",
        rv.notes
    );
    assert!(
        !rv.flags.is_empty(),
        "20 h of 'scripted' time has no flag, so it is verified; notes: {:?}",
        rv.notes
    );
}
