//! The server against cheaters, on the real binary: backdating, future days,
//! the 24-hour cap, shrinking logs, bad tokens and flooding.

mod common;
use common::*;
use serde_json::json;

fn sync_body(entries: i64, days: Vec<serde_json::Value>) -> serde_json::Value {
    json!({"ledger_entries": entries, "ledger_head": HEAD, "days": days})
}

#[test]
fn backdater_cannot_add_old_days() {
    let s = Server::start("backdate", true);
    let a = agent();
    let tok = signup(&a, &s.base, "backdater", "10.0.0.1");
    let url = format!("{}/api/sync", s.base);
    let post = |days: Vec<serde_json::Value>, n: i64| send(&a, "POST", &url, Some(&tok), Some("10.0.0.1"), Some(sync_body(n, days)));

    // A brand-new account claiming last month, last year: refused.
    for ago in [3, 10, 30, 90, 365] {
        let (c, b) = post(vec![day(&date_ago(ago), "p", 3600)], 1);
        assert_eq!(c, 400, "{ago} days ago was accepted: {b}");
    }
    // Yesterday and today are fine (one day of slack for time zones).
    assert_eq!(post(vec![day(&date_ago(1), "p", 3600)], 1).0, 200);
    assert_eq!(post(vec![day(&date_ago(0), "p", 3600)], 2).0, 200);
    // The future is refused.
    assert_eq!(post(vec![day(&date_ago(-3), "p", 3600)], 3).0, 400);
    // Garbage dates are refused.
    assert_eq!(post(vec![day("2026-13-45", "p", 3600)], 3).0, 400);
    assert_eq!(post(vec![day("yesterday", "p", 3600)], 3).0, 400);

    // So an account made today can hold at most ~2 days of time.
    let (_, body) = send(&a, "GET", &format!("{}/api/users/backdater?days=3650", s.base), None, Some("10.0.0.1"), None);
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert!(v["total_credited_secs"].as_i64().unwrap() <= 2 * 86_400);
}

#[test]
fn twenty_four_hour_cap_holds_across_projects_and_syncs() {
    let s = Server::start("cap", true);
    let a = agent();
    let tok = signup(&a, &s.base, "capper", "10.0.0.2");
    let url = format!("{}/api/sync", s.base);
    let today = date_ago(0);
    let post = |days: Vec<serde_json::Value>, n: i64| send(&a, "POST", &url, Some(&tok), Some("10.0.0.2"), Some(sync_body(n, days)));

    // 25 hours split over five projects in one sync.
    let days: Vec<_> = (0..5).map(|i| day(&today, &format!("p{i}"), 5 * 3600 + 1)).collect();
    assert_eq!(post(days, 1).0, 400);
    // 20 h in one project, then 5 h more in another across a second sync.
    assert_eq!(post(vec![day(&today, "big", 20 * 3600)], 1).0, 200);
    assert_eq!(post(vec![day(&today, "other", 5 * 3600)], 2).0, 400);
    assert_eq!(post(vec![day(&today, "other", 4 * 3600)], 2).0, 200);
    // Re-syncing the same project replaces it, so it cannot be doubled.
    assert_eq!(post(vec![day(&today, "big", 20 * 3600)], 3).0, 200);
    // Negative and impossible numbers.
    assert_eq!(post(vec![day(&today, "x", -5)], 4).0, 400);
    let mut bad = day(&today, "x", 100);
    bad["inferred_secs"] = json!(500);
    assert_eq!(post(vec![bad], 4).0, 400, "inferred above credited");
}

/// KNOWN GAP (by design for now): day totals in a plain sync are self-reported. A user
/// with no events at all can still claim a full 24 h today. Receipts are the check.
#[test]
fn self_reported_full_day_is_accepted_today() {
    let s = Server::start("selfreport", true);
    let a = agent();
    let tok = signup(&a, &s.base, "liar", "10.0.0.3");
    let (c, _) = send(&a, "POST", &format!("{}/api/sync", s.base), Some(&tok), Some("10.0.0.3"),
        Some(sync_body(0, vec![day(&date_ago(0), "nothing", 86_400)])));
    assert_eq!(c, 200, "documents that the profile total is unverified");
    let (_, body) = send(&a, "GET", &format!("{}/api/users/liar", s.base), None, Some("10.0.0.3"), None);
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    println!("profile of a user with 0 ledger entries: {} h", v["total_credited_secs"].as_i64().unwrap() / 3600);
}

#[test]
fn logs_can_only_grow_and_tokens_are_checked() {
    let s = Server::start("tokens", true);
    let a = agent();
    let tok = signup(&a, &s.base, "grower", "10.0.0.4");
    let other = signup(&a, &s.base, "someone-else", "10.0.0.5");
    let url = format!("{}/api/sync", s.base);
    let post = |t: Option<&str>, n: i64| send(&a, "POST", &url, t, Some("10.0.0.4"), Some(sync_body(n, vec![day(&date_ago(0), "p", 60)])));
    assert_eq!(post(Some(&tok), 50).0, 200);
    assert_eq!(post(Some(&tok), 10).0, 409, "a shrinking log means it was reset");
    assert_eq!(post(Some(&other), 10).0, 200, "other accounts keep their own counter");
    assert_eq!(post(None, 60).0, 401);
    assert_eq!(post(Some("deadbeef"), 60).0, 401);
    // Duplicate usernames and bad names.
    let (c, _) = send(&a, "POST", &format!("{}/api/signup", s.base), None, Some("10.0.0.6"), Some(json!({"username": "Grower"})));
    assert_eq!(c, 409, "usernames are case-insensitive");
    for bad in ["a", "has space", "x'; drop table users;--", &"z".repeat(40), "emoji🔥"] {
        let (c, _) = send(&a, "POST", &format!("{}/api/signup", s.base), None, Some("10.0.0.7"), Some(json!({"username": bad})));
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
    let days: Vec<_> = (0..3000).map(|i| day(&date_ago(0), &format!("project-number-{i}"), 1)).collect();
    let (c, _) = send(&a, "POST", &url, Some(&tok), Some("10.0.0.8"), Some(sync_body(1, days)));
    assert!(c == 413 || c == 400, "{c}");
    let (c, _) = send(&a, "POST", &url, Some(&tok), Some("10.0.0.8"), Some(json!({"nope": 1})));
    assert!(c == 422 || c == 400, "{c}");
    // The server is still alive afterwards.
    assert_eq!(send(&a, "GET", &format!("{}/healthz", s.base), None, None, None).0, 200);
}

#[test]
fn flooding_from_one_address_is_rate_limited() {
    let s = Server::start("flood", true);
    let a = agent();
    let tok = signup(&a, &s.base, "flooder", "10.9.9.9");
    let url = format!("{}/api/sync", s.base);
    let mut codes = vec![];
    for n in 1..=45 {
        codes.push(send(&a, "POST", &url, Some(&tok), Some("10.9.9.9"), Some(sync_body(n, vec![day(&date_ago(0), "p", 60)]))).0);
    }
    // One account may sync 30 times a minute in a burst.
    assert_eq!(codes.iter().filter(|c| **c == 200).count(), 30, "{codes:?}");
    assert!(codes.iter().filter(|c| **c == 429).count() >= 14);
    // A different address and account is not affected.
    let t2 = signup(&a, &s.base, "calm", "10.9.9.10");
    assert_eq!(send(&a, "POST", &url, Some(&t2), Some("10.9.9.10"), Some(sync_body(1, vec![day(&date_ago(0), "p", 60)]))).0, 200);
    // Sign-ups: 10 a minute per address.
    let mut signups = vec![];
    for i in 0..14 {
        signups.push(send(&a, "POST", &format!("{}/api/signup", s.base), None, Some("10.8.8.8"), Some(json!({"username": format!("bot{i}")}))).0);
    }
    assert_eq!(signups.iter().filter(|c| **c == 201).count(), 10, "{signups:?}");
}

/// Off Fly, the address limit uses the real socket and ignores a spoofed header.
#[test]
fn spoofed_address_header_is_ignored_off_fly() {
    let s = Server::start("spoof", false);
    let a = agent();
    let mut ok = 0;
    for i in 0..14 {
        let ip = format!("1.2.3.{i}");
        let (c, _) = send(&a, "POST", &format!("{}/api/signup", s.base), None, Some(&ip), Some(json!({"username": format!("spoof{i}")})));
        if c == 201 { ok += 1 }
    }
    assert_eq!(ok, 10, "fly-client-ip must not be trusted off Fly");
}
