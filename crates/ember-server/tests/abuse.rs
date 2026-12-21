//! The server against cheaters, on the real binary: backdating, future days,
//! the 24-hour cap, shrinking logs, bad tokens and flooding.

mod common;
use common::*;
use serde_json::json;

fn sync_body(entries: i64, days: Vec<serde_json::Value>) -> serde_json::Value {
    json!({"ledger_entries": entries, "ledger_head": HEAD, "days": days})
}

/// The server only takes time that could have passed: a day can't hold more than the time
/// since its midnight (or since the account's start), and all projects together at most
/// twice that. So the amounts here are fractions of the room on the day with the most
/// of it, which keeps the test the same whatever the time of day it runs at.
fn roomiest_day() -> (String, i64) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let tod = now.rem_euclid(86_400);
    // Today has `tod` seconds so far; yesterday's room is what is left of it after the
    // account's start (a day before it was made).
    if tod >= 43_200 {
        (date_ago(0), tod - 120)
    } else {
        (date_ago(1), 86_400 - tod - 120)
    }
}

#[test]
fn time_that_has_not_passed_cannot_be_claimed() {
    let s = Server::start("cap", true);
    let a = agent();
    let tok = signup(&a, &s.base, "capper", "10.0.0.2");
    let url = format!("{}/api/sync", s.base);
    let (date, room) = roomiest_day();
    let post = |days: Vec<serde_json::Value>, n: i64| {
        send(
            &a,
            "POST",
            &url,
            Some(&tok),
            Some("10.0.0.2"),
            Some(sync_body(n, days)),
        )
    };
    let part = |pct: i64| room * pct / 100;

    // One project over the room is refused; many projects together over twice the room too.
    assert_eq!(post(vec![day(&date, "one", part(110))], 1).0, 400);
    let days: Vec<_> = (0..5)
        .map(|i| day(&date, &format!("p{i}"), part(50)))
        .collect();
    assert_eq!(post(days, 1).0, 400);
    // 90% in two projects (180% of the room in all) is fine; a third project that
    // takes it past twice the room, in the same sync or a later one, is not.
    assert_eq!(
        post(
            vec![day(&date, "big", part(90)), day(&date, "next", part(90))],
            1
        )
        .0,
        200
    );
    assert_eq!(post(vec![day(&date, "third", part(40))], 2).0, 400);
    assert_eq!(post(vec![day(&date, "third", part(15))], 2).0, 200);
    // Re-syncing the same project replaces it, so it cannot be doubled.
    assert_eq!(post(vec![day(&date, "big", part(90))], 3).0, 200);
    // Negative and impossible numbers.
    assert_eq!(post(vec![day(&date, "x", -5)], 4).0, 400);
    let mut bad = day(&date, "x", 100);
    bad["inferred_secs"] = json!(500);
    assert_eq!(post(vec![bad], 4).0, 400, "inferred above credited");
}

/// KNOWN GAP (by design for now): day totals in a plain sync are self-reported. A user
/// with no events at all can still claim as much time as has passed. Receipts are the
/// check. (A full 24 h for a day still running is refused, see above.)
#[test]
fn self_reported_time_is_accepted_up_to_what_has_passed() {
    let s = Server::start("selfreport", true);
    let a = agent();
    let tok = signup(&a, &s.base, "liar", "10.0.0.3");
    let (date, room) = roomiest_day();
    let (c, b) = send(
        &a,
        "POST",
        &format!("{}/api/sync", s.base),
        Some(&tok),
        Some("10.0.0.3"),
        Some(sync_body(0, vec![day(&date, "nothing", room * 9 / 10)])),
    );
    assert_eq!(
        c, 200,
        "documents that the profile total is unverified: {b}"
    );
    let (_, body) = send(
        &a,
        "GET",
        &format!("{}/api/users/liar", s.base),
        None,
        Some("10.0.0.3"),
        None,
    );
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    println!(
        "profile of a user with 0 ledger entries: {} h",
        v["total_credited_secs"].as_i64().unwrap() / 3600
    );
    let (c, _) = send(
        &a,
        "POST",
        &format!("{}/api/sync", s.base),
        Some(&tok),
        Some("10.0.0.3"),
        Some(sync_body(0, vec![day(&date, "nothing", 86_400)])),
    );
    assert_eq!(c, 400, "24 h on a day that has not passed is refused");
}

#[test]
fn logs_can_only_grow_and_tokens_are_checked() {
    let s = Server::start("tokens", true);
    let a = agent();
    let tok = signup(&a, &s.base, "grower", "10.0.0.4");
    let other = signup(&a, &s.base, "someone-else", "10.0.0.5");
    let url = format!("{}/api/sync", s.base);
    let post = |t: Option<&str>, n: i64| {
        send(
            &a,
            "POST",
            &url,
            t,
            Some("10.0.0.4"),
            Some(sync_body(n, vec![day(&date_ago(0), "p", 60)])),
        )
    };
    assert_eq!(post(Some(&tok), 50).0, 200);
    assert_eq!(
        post(Some(&tok), 10).0,
        409,
        "a shrinking log means it was reset"
    );
    assert_eq!(
        post(Some(&other), 10).0,
        200,
        "other accounts keep their own counter"
    );
    assert_eq!(post(None, 60).0, 401);
    assert_eq!(post(Some("deadbeef"), 60).0, 401);
    // Duplicate usernames and bad names.
    let (c, _) = send(
        &a,
        "POST",
        &format!("{}/api/signup", s.base),
        None,
        Some("10.0.0.6"),
        Some(json!({"username": "Grower"})),
    );
    assert_eq!(c, 409, "usernames are case-insensitive");
    for bad in [
        "a",
        "has space",
        "x'; drop table users;--",
        &"z".repeat(40),
        "emoji🔥",
    ] {
        let (c, _) = send(
            &a,
            "POST",
            &format!("{}/api/signup", s.base),
            None,
            Some("10.0.0.7"),
            Some(json!({"username": bad})),
        );
        assert_eq!(c, 400, "{bad}");
    }
}

#[test]
fn oversized_and_malformed_bodies_are_rejected_quickly() {
    let s = Server::start("bodies", true);
    let a = agent();
    let tok = signup(&a, &s.base, "bodies", "10.0.0.8");
    let url = format!("{}/api/sync", s.base);
    // 300 KB of day rows is over the 256 KB limit.
    let days: Vec<_> = (0..3000)
        .map(|i| day(&date_ago(0), &format!("project-number-{i}"), 1))
        .collect();
    let (c, _) = send(
        &a,
        "POST",
        &url,
        Some(&tok),
        Some("10.0.0.8"),
        Some(sync_body(1, days)),
    );
    assert!(c == 413 || c == 400, "{c}");
    let (c, _) = send(
        &a,
        "POST",
        &url,
        Some(&tok),
        Some("10.0.0.8"),
        Some(json!({"nope": 1})),
    );
    assert!(c == 422 || c == 400, "{c}");
    // The server is still alive afterwards.
    assert_eq!(
        send(&a, "GET", &format!("{}/healthz", s.base), None, None, None).0,
        200
    );
}

#[test]
fn flooding_from_one_address_is_rate_limited() {
    let s = Server::start("flood", true);
    let a = agent();
    let tok = signup(&a, &s.base, "flooder", "10.9.9.9");
    let url = format!("{}/api/sync", s.base);
    let mut codes = vec![];
    for n in 1..=45 {
        codes.push(
            send(
                &a,
                "POST",
                &url,
                Some(&tok),
                Some("10.9.9.9"),
                Some(sync_body(n, vec![day(&date_ago(0), "p", 60)])),
            )
            .0,
        );
    }
    // One account may sync 30 times a minute in a burst.
    assert_eq!(codes.iter().filter(|c| **c == 200).count(), 30, "{codes:?}");
    assert!(codes.iter().filter(|c| **c == 429).count() >= 14);
    // A different address and account is not affected.
    let t2 = signup(&a, &s.base, "calm", "10.9.9.10");
    assert_eq!(
        send(
            &a,
            "POST",
            &url,
            Some(&t2),
            Some("10.9.9.10"),
            Some(sync_body(1, vec![day(&date_ago(0), "p", 60)]))
        )
        .0,
        200
    );
    // Sign-ups: 10 a minute per address.
    let mut signups = vec![];
    for i in 0..14 {
        signups.push(
            send(
                &a,
                "POST",
                &format!("{}/api/signup", s.base),
                None,
                Some("10.8.8.8"),
                Some(json!({"username": format!("bot{i}")})),
            )
            .0,
        );
    }
    assert_eq!(
        signups.iter().filter(|c| **c == 201).count(),
        10,
        "{signups:?}"
    );
}
