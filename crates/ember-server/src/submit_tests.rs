// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

use super::*;
use crate::api::tests::{app_and_conn, call, parse, receipt_at, receipt_json, signup_token};

const BASE: i64 = 1_700_000_000;

fn point(entries: i64, hash: &str, at: i64) -> db::SyncHead {
    db::SyncHead {
        entries,
        head: hash.to_string(),
        at,
    }
}

#[test]
fn faked_clocks_are_flagged() {
    let r = parse(receipt_at(BASE).0);
    // The server saw 3 entries long before entry 2's timestamp.
    let heads = [point(3, r.entries[2].hash(), BASE - 600)];
    let a = anchor_flags(&r.entries, &heads, &[], BASE + 10_000);
    assert_eq!(a.matched, 1);
    assert!(
        a.flags.iter().any(|f| f.contains("clock was changed")),
        "{:?}",
        a.flags
    );
    let a = anchor_flags(&r.entries, &[], &[], BASE - 500);
    assert!(
        a.flags.iter().any(|f| f.contains("future")),
        "{:?}",
        a.flags
    );
    let a = anchor_flags(&r.entries, &[], &[], BASE + 10_000);
    assert!(a.flags.is_empty(), "{:?}", a.flags);
}

#[test]
fn timestamps_before_2020_are_flagged() {
    let r = parse(receipt_at(1_000).0);
    let a = anchor_flags(&r.entries, &[], &[], BASE);
    assert!(a.flags.iter().any(|f| f.contains("before 2020")));
}

#[test]
fn entries_first_seen_long_after_their_time_are_unwitnessed() {
    let r = parse(receipt_at(BASE).0);
    let day_later = BASE + 86_400;
    let heads = [point(5, r.entries[4].hash(), day_later)];
    let a = anchor_flags(&r.entries, &heads, &[], day_later + 60);
    assert!(a.flags.is_empty(), "{:?}", a.flags);
    assert!(
        a.notes.iter().any(|n| n.contains("more than 6 hours")),
        "{:?}",
        a.notes
    );
    assert_eq!(a.unwitnessed.len(), 4, "the other project's is redacted");

    // Within six hours is fine.
    let heads = [point(5, r.entries[4].hash(), BASE + 3_600)];
    let a = anchor_flags(&r.entries, &heads, &[], BASE + 4_000);
    assert!(a.notes.is_empty() && a.unwitnessed.is_empty());
}

#[test]
fn the_first_sync_that_covers_an_entry_is_the_one_that_counts() {
    let r = parse(receipt_at(BASE).0);
    // Entries 0..3 were seen at once; entries 3 and 4 only a day later.
    let heads = [
        point(3, r.entries[2].hash(), BASE + 600),
        point(5, r.entries[4].hash(), BASE + 86_400),
    ];
    let a = anchor_flags(&r.entries, &heads, &[], BASE + 90_000);
    assert_eq!(a.matched, 2);
    let mut late: Vec<u64> = a.unwitnessed.iter().copied().collect();
    late.sort();
    // Entries 3 and 4 are late; entry 1 is another project's (redacted).
    assert_eq!(late, vec![3, 4]);
}

#[test]
fn codex_events_imported_late_get_the_softer_note() {
    let (mut json, _) = receipt_at(BASE);
    for e in json["entries"].as_array_mut().unwrap() {
        if e["event"]["project"] == "game" {
            e["event"]["tool"] = json!("codex");
        }
    }
    let r = parse(json);
    let day_later = BASE + 86_400;
    let heads = [point(5, r.entries[4].hash(), day_later)];
    let a = anchor_flags(&r.entries, &heads, &[], day_later + 60);
    assert!(a.flags.is_empty(), "no accusation: {:?}", a.flags);
    assert!(
        a.notes
            .iter()
            .any(|n| n
                .starts_with("4 Codex events were imported more than 6 hours after they happened")),
        "{:?}",
        a.notes
    );
    assert!(
        !a.notes
            .iter()
            .any(|n| n.contains("entries were first seen")),
        "codex isn't also counted as ordinary lateness"
    );
    assert_eq!(a.unwitnessed.len(), 4, "still not counted as verified");
}

#[test]
fn entries_after_the_last_sync_are_unwitnessed() {
    let r = parse(receipt_at(BASE).0);
    let heads = [point(3, r.entries[2].hash(), BASE + 300)];
    let a = anchor_flags(&r.entries, &heads, &[], BASE + 400);
    assert!(
        a.notes
            .iter()
            .any(|n| n.starts_with("2 entries had not been synced")),
        "{:?}",
        a.notes
    );
    let mut late: Vec<u64> = a.unwitnessed.iter().copied().collect();
    late.sort();
    assert_eq!(late, vec![3, 4]);
}

#[test]
fn verified_time_leaves_out_unwitnessed_entries() {
    let r = parse(receipt_at(BASE).0);
    let key = b"test key";
    // Everything seen in time: all of it counts.
    let all = [point(5, r.entries[4].hash(), BASE + 400)];
    let full = check_receipt(&r, 1, key, &all, &[], &[], &Around::default(), BASE + 500);
    assert_eq!(full.review.flags, Vec::<String>::new());
    assert_eq!(full.verified_secs, r.claimed_secs);
    assert!(full.verified_secs > 0);
    // Only the first three entries were seen: less counts, and nothing is
    // called a problem.
    let some = [point(3, r.entries[2].hash(), BASE + 300)];
    let part = check_receipt(&r, 1, key, &some, &[], &[], &Around::default(), BASE + 500);
    assert!(part.verified_secs < full.verified_secs);
    assert!(part.review.chain_ok);
    // Nothing seen: a neutral note, and nothing verified.
    let none = check_receipt(&r, 1, key, &[], &[], &[], &Around::default(), BASE + 500);
    assert_eq!(none.verified_secs, 0);
    assert!(none.review.notes.contains(
        &"Nothing in this receipt was seen by the server before it was submitted.".to_string()
    ));
    assert!(!none
        .review
        .flags
        .iter()
        .any(|f| f.contains("Nothing in this")));
    assert!(!none.held, "a note never holds");
    assert!(!full.held);
    assert!(!full
        .review
        .notes
        .iter()
        .any(|f| f.contains("Nothing in this")));
}

#[test]
fn a_scripted_looking_receipt_is_held_out_of_verified_time() {
    use ember_core::{Entry, Event, EventKind};
    let mut ledger: Vec<Entry> = Vec::new();
    for i in 0..25 {
        let event = Event {
            ts: BASE + i * 119,
            project: "game".into(),
            tool: "t".into(),
            kind: EventKind::HumanEdit,
            diff: None,
            session: None,
        };
        let next = Entry::next(ledger.last(), event);
        ledger.push(next);
    }
    let r = receipt::build(&ledger, "game", BASE, BASE + 3_100, vec![]);
    let head = ledger.last().unwrap().hash.clone();
    let heads = [point(25, &head, BASE + 3_000)];
    let c = check_receipt(
        &r,
        1,
        b"k",
        &heads,
        &[],
        &[],
        &Around::default(),
        BASE + 3_100,
    );
    assert!(
        c.review.flags.iter().any(|f| f.contains("looks scripted")),
        "{:?}",
        c.review.flags
    );
    assert_eq!(c.verified_secs, 0, "scripted-looking time is held");
    assert!(c.verified_intervals.is_empty());
    assert!(c.held);
}

#[test]
fn a_terminal_only_receipt_is_noted_not_held() {
    use ember_core::event::PromptStats;
    use ember_core::{Entry, Event, EventKind};
    // Prompts through an AI tool, no hand edits, one commit: uneven gaps
    // and prompt lengths, like a person.
    let mut events = Vec::new();
    let mut t = BASE;
    for i in 0..24i64 {
        let gap = 140 + (i * 37) % 90;
        events.push(Event {
            ts: t,
            project: "game".into(),
            tool: "claude-code".into(),
            kind: EventKind::Prompt(PromptStats {
                chars: 20 + ((i * 53) % 170) as u32,
                words: 4 + ((i * 7) % 30) as u32,
                generic: false,
                sim: None,
                bag: None,
                headless: false,
            }),
            diff: None,
            session: None,
        });
        events.push(Event {
            ts: t + gap / 2,
            project: "game".into(),
            tool: "claude-code".into(),
            kind: EventKind::AgentStop,
            diff: None,
            session: None,
        });
        t += gap;
    }
    events.push(Event {
        ts: t,
        project: "game".into(),
        tool: "git".into(),
        kind: EventKind::Commit,
        diff: None,
        session: None,
    });
    let mut ledger: Vec<Entry> = Vec::new();
    for e in events {
        let next = Entry::next(ledger.last(), e);
        ledger.push(next);
    }
    let commits = vec![receipt::Commit {
        hash: "abc".into(),
        time: t,
        subject: "Add jump".into(),
        stat: None,
    }];
    let r = receipt::build(&ledger, "game", BASE, t + 1, commits);
    let heads = [point(
        ledger.len() as i64,
        ledger.last().unwrap().hash.as_str(),
        t + 60,
    )];
    let c = check_receipt(&r, 1, b"k", &heads, &[], &[], &Around::default(), t + 120);
    assert!(c.review.flags.is_empty(), "{:?}", c.review.flags);
    assert!(
        c.review.notes.iter().any(|n| n == "No hand edits logged."),
        "{:?}",
        c.review.notes
    );
    assert!(c.verified_secs > 0);
    assert!(!c.held);
}

#[test]
fn seals_count_when_valid_and_flag_when_not() {
    let mut r = parse(receipt_at(BASE).0);
    let key = b"test key";
    let good = seal::make(key, 1, 5, r.entries[4].hash(), BASE + 400);
    r.seals = vec![good.clone()];
    let c = check_receipt(&r, 1, key, &[], &[], &[], &Around::default(), BASE + 500);
    assert_eq!(c.sealed, 1);
    assert_eq!(
        c.review.flags,
        Vec::<String>::new(),
        "a seal alone anchors it"
    );
    assert_eq!(c.verified_secs, r.claimed_secs);

    let mut tampered = good.clone();
    tampered.entries = 4;
    r.seals = vec![tampered];
    let c = check_receipt(&r, 1, key, &[], &[], &[], &Around::default(), BASE + 500);
    assert_eq!(c.sealed, 0);
    assert!(c
        .review
        .flags
        .iter()
        .any(|f| f.contains("1 seals did not verify")));
    assert_eq!(c.verified_secs, 0);

    // A genuine seal for a different log than the receipt shows.
    r.seals = vec![seal::make(key, 1, 5, &"e".repeat(64), BASE + 400)];
    let c = check_receipt(&r, 1, key, &[], &[], &[], &Around::default(), BASE + 500);
    assert!(c.review.flags.iter().any(|f| f.contains("rewritten")));
}

/// Who owns a log: whoever synced it first. Same-second syncs are ordered.
#[test]
fn the_first_account_to_sync_a_log_owns_it() {
    assert_eq!(owner(Some((5, 1)), Some((9, 2))), Owner::Me);
    assert_eq!(owner(Some((9, 2)), Some((5, 1))), Owner::Them);
    assert_eq!(owner(Some((5, 2)), Some((5, 1))), Owner::Them);
    assert_eq!(owner(Some((5, 1)), Some((5, 2))), Owner::Me);
    assert_eq!(owner(Some((5, 1)), None), Owner::Me);
    assert_eq!(owner(None, Some((5, 1))), Owner::Them);
    assert_eq!(owner(None, None), Owner::Neither);
    assert_eq!(owner(Some((5, 1)), Some((5, 1))), Owner::Neither);
}

/// How many rows each table that a submission writes to has.
fn saved(conn: &rusqlite::Connection) -> (i64, i64) {
    let count = |sql| conn.query_row(sql, [], |r| r.get(0)).unwrap();
    (
        count("SELECT COUNT(*) FROM submissions"),
        count("SELECT COUNT(*) FROM chain_claims WHERE source != ''"),
    )
}

#[tokio::test]
async fn a_receipt_is_saved_whole_or_not_at_all() {
    let (app, conn) = app_and_conn();
    let token = signup_token(&app, "luke").await;
    db::lock(&conn)
        .execute_batch(
            "CREATE TRIGGER no_receipts BEFORE INSERT ON submissions
             BEGIN SELECT RAISE(ABORT, 'no'); END;",
        )
        .unwrap();
    let send = || {
        let receipt = receipt_json().0;
        call(&app, "POST", "/api/submissions", Some(&token), receipt)
    };
    let (code, body) = send().await;
    assert_eq!(code, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert!(!body.contains("no"), "the reason stays in the log: {body}");
    // A claim left behind would make someone else's log look copied.
    assert_eq!(saved(&db::lock(&conn)), (0, 0));

    db::lock(&conn)
        .execute_batch("DROP TRIGGER no_receipts")
        .unwrap();
    let (code, body) = send().await;
    assert_eq!(code, StatusCode::CREATED, "{body}");
    let (receipts, claims) = saved(&db::lock(&conn));
    assert!(receipts == 1 && claims > 0, "{receipts} {claims}");
}

#[tokio::test]
async fn an_account_suspended_during_the_check_saves_nothing() {
    let (app, conn) = app_and_conn();
    let token = signup_token(&app, "luke").await;
    let receipt = receipt_json().0;
    let send = call(&app, "POST", "/api/submissions", Some(&token), receipt);
    // On one thread, this runs when `send` first waits: after it has read the
    // account, while the receipt is being checked.
    let suspend = async {
        let args = ["suspend", "luke"].map(String::from);
        crate::users::run(&db::lock(&conn), &args, now()).unwrap();
    };
    let ((code, body), ()) = tokio::join!(send, suspend);
    assert_eq!(code, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(saved(&db::lock(&conn)), (0, 0));
}
