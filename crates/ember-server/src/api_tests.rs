// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

use super::*;
use axum::body::Body;
use axum::http::Request;
use ember_core::ledger::SegmentEntry;
use ember_core::receipt::{self, Receipt};
use http_body_util::BodyExt;
use tower::ServiceExt;

fn app() -> Router {
    router(AppState::new(db::open(":memory:").unwrap(), true))
}

pub(crate) async fn call(
    app: &Router,
    method: &str,
    uri: &str,
    token: Option<&str>,
    body: serde_json::Value,
) -> (StatusCode, String) {
    let mut req = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json");
    if let Some(t) = token {
        req = req.header("authorization", format!("Bearer {t}"));
    }
    let body = if method == "GET" {
        Body::empty()
    } else {
        Body::from(body.to_string())
    };
    let res = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

/// Sign-up from `peer`, with an optional `X-Forwarded-For`.
async fn signup_from(app: &Router, peer: &str, xff: Option<&str>, name: &str) -> StatusCode {
    let mut req = Request::builder()
        .method("POST")
        .uri("/api/signup")
        .header("content-type", "application/json");
    if let Some(x) = xff {
        req = req.header("x-forwarded-for", x);
    }
    let mut req = req
        .body(Body::from(json!({"username": name}).to_string()))
        .unwrap();
    let addr = std::net::SocketAddr::new(peer.parse().unwrap(), 4000);
    req.extensions_mut().insert(ConnectInfo(addr));
    app.clone().oneshot(req).await.unwrap().status()
}

fn app_trusting(list: Option<&str>) -> Router {
    let how = crate::proxy::ClientAddr::from_settings(false, list).unwrap();
    router(AppState::new(db::open(":memory:").unwrap(), true).with_client_addr(how))
}

#[tokio::test]
async fn visitors_behind_one_proxy_get_separate_limits() {
    let app = app_trusting(Some("10.0.0.1"));
    // Visitor A uses up the 10 sign-ups per minute, then is held.
    for i in 0..10 {
        let s = signup_from(&app, "10.0.0.1", Some("198.51.100.1"), &format!("a{i}")).await;
        assert_eq!(s, StatusCode::CREATED);
    }
    let held = signup_from(&app, "10.0.0.1", Some("198.51.100.1"), "a10").await;
    assert_eq!(held, StatusCode::TOO_MANY_REQUESTS);
    // Visitor B, same proxy, still has a full allowance.
    let b = signup_from(&app, "10.0.0.1", Some("198.51.100.2"), "bob").await;
    assert_eq!(b, StatusCode::CREATED);
}

#[tokio::test]
async fn a_visitor_cannot_pick_their_limit_bucket() {
    // Untrusted peer: the header is ignored, so changing it gains nothing.
    let app = app_trusting(Some("10.0.0.1"));
    for i in 0..10 {
        let x = format!("198.51.100.{i}");
        let s = signup_from(&app, "203.0.113.9", Some(&x), &format!("u{i}")).await;
        assert_eq!(s, StatusCode::CREATED);
    }
    let s = signup_from(&app, "203.0.113.9", Some("198.51.100.99"), "more").await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
    // With nothing trusted, the same holds for a would-be proxy.
    let app = app_trusting(None);
    for i in 0..10 {
        let x = format!("198.51.100.{i}");
        signup_from(&app, "10.0.0.1", Some(&x), &format!("u{i}")).await;
    }
    let s = signup_from(&app, "10.0.0.1", Some("198.51.100.99"), "more").await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
}

pub(crate) fn today() -> String {
    ember_core::utc_date(now())
}

pub(crate) fn day(project: &str, credited: i64) -> serde_json::Value {
    json!({"date": today(), "project": project, "credited_secs": credited, "inferred_secs": 0,
           "agent_alone_secs": 600, "prompts": 3, "generic_prompts": 0})
}

const HEAD: &str = "9e6cc4d7dfb19749be3808b07b230d2e67781686b1ac0dec606dc7f33739461c";

pub(crate) async fn signup_token(app: &Router, name: &str) -> String {
    let (code, body) = call(app, "POST", "/api/signup", None, json!({"username": name})).await;
    assert_eq!(code, StatusCode::CREATED, "{body}");
    serde_json::from_str::<serde_json::Value>(&body).unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string()
}

#[tokio::test]
async fn export_returns_the_accounts_data_and_needs_a_token() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let other = signup_token(&app, "sam").await;
    let (code, body) = call(&app, "GET", "/api/me/export", Some(&token), json!({})).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["account"]["username"], "luke");
    assert!(v["days"].is_array() && v["syncs"].is_array() && v["submissions"].is_array());
    assert!(!body.contains(&token) && !body.contains("token_hash"));
    assert!(!body.contains("sam") && !body.contains(&other));
    let (code, _) = call(&app, "GET", "/api/me/export", None, json!({})).await;
    assert_eq!(code, StatusCode::UNAUTHORIZED);
    let (code, _) = call(&app, "GET", "/api/me/export", Some("nope"), json!({})).await;
    assert_eq!(code, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn delete_needs_the_username_and_removes_the_account() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let other = signup_token(&app, "sam").await;

    let (code, _) = call(
        &app,
        "DELETE",
        "/api/me",
        Some(&token),
        json!({"confirm": "sam"}),
    )
    .await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    let (code, _) = call(&app, "DELETE", "/api/me", Some(&token), json!({})).await;
    assert!(code.is_client_error());
    let (code, _) = call(&app, "DELETE", "/api/me", None, json!({"confirm": "luke"})).await;
    assert_eq!(code, StatusCode::UNAUTHORIZED);
    let (code, _) = call(&app, "GET", "/api/me", Some(&token), json!({})).await;
    assert_eq!(code, StatusCode::OK, "still there after refused deletes");

    let (code, body) = call(
        &app,
        "DELETE",
        "/api/me",
        Some(&token),
        json!({"confirm": "luke"}),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{body}");
    let (code, _) = call(&app, "GET", "/api/me", Some(&token), json!({})).await;
    assert_eq!(code, StatusCode::UNAUTHORIZED, "token no longer works");
    let (code, _) = call(&app, "GET", "/api/users/luke", None, json!({})).await;
    assert_eq!(code, StatusCode::NOT_FOUND, "profile is gone");
    let (code, _) = call(&app, "GET", "/api/me", Some(&other), json!({})).await;
    assert_eq!(code, StatusCode::OK, "other accounts untouched");
    // The name can be signed up for again.
    let (code, _) = call(
        &app,
        "POST",
        "/api/signup",
        None,
        json!({"username": "luke"}),
    )
    .await;
    assert_eq!(code, StatusCode::CREATED);
}

#[test]
fn account_routes_use_the_signin_rate_class() {
    assert_eq!(rates_for("/api/me").0, "browser-signin");
    assert_eq!(rates_for("/api/me/export").0, "signin");
}

#[test]
fn a_club_can_sign_in_together_from_one_address() {
    let l = limit::Limiter::default();
    for _person in 0..20 {
        for path in [
            "/api/device/start",
            "/auth/login",
            "/auth/login/device",
            "/auth/callback",
            "/api/me",
        ] {
            let (class, rate, _) = rates_for(path);
            assert!(l.allow(class, rate, 0.0), "{path}");
        }
    }
}

#[tokio::test]
async fn only_new_rows_in_a_sync_count_toward_what_an_account_stores() {
    use crate::storage::{BLOCK_COST, DAY_ROW_COST};
    let s = AppState::new(db::open(":memory:").unwrap(), true);
    let app = router(s.clone());
    let token = signup_token(&app, "ann").await;
    let (user, _) = db::user_for_token(&db::lock(&s.conn), &token)
        .unwrap()
        .unwrap();
    let today = ember_core::utc_date(now());
    // Empty rows with made-up names take room too.
    let body = |name: &str, blocks: i64| {
        let days: Vec<_> = (0..100)
            .map(|i| {
                json!({"project": format!("{name}{i}"), "date": today, "credited_secs": 0,
                       "inferred_secs": 0, "agent_alone_secs": 0, "prompts": 0,
                       "generic_prompts": 0})
            })
            .collect();
        let from = now() - 3_600;
        let blocks: Vec<_> = (0..blocks)
            .map(|i| {
                json!({"start": from + i * 60, "end": from + i * 60 + 30, "project": "p",
                       "tool": "codex", "kind": "agent"})
            })
            .collect();
        json!({"ledger_entries": 1, "ledger_head": HEAD, "days": days,
               "blocks_from": from, "blocks": blocks})
    };
    // Room for exactly one sync like this.
    let cost = 100 * DAY_ROW_COST + 20 * BLOCK_COST;
    s.charge_storage(user, 100_000_000 - cost).unwrap();
    let send = |b| call(&app, "POST", "/api/sync", Some(&token), b);
    for _ in 0..5 {
        let (code, text) = send(body("a", 20)).await;
        assert_eq!(code, StatusCode::OK, "{text}");
    }
    for more in [body("b", 20), body("a", 21)] {
        let (code, text) = send(more).await;
        assert_eq!(code, StatusCode::TOO_MANY_REQUESTS, "{text}");
    }
}

#[tokio::test]
async fn one_account_can_only_store_so_much_a_day() {
    let s = AppState::new(db::open(":memory:").unwrap(), true);
    let app = router(s.clone());
    let a = signup_token(&app, "hoarder").await;
    let b = signup_token(&app, "calm").await;
    let (user, _) = db::user_for_token(&db::lock(&s.conn), &a).unwrap().unwrap();
    s.charge_storage(user, 99_998_500).unwrap();
    let url = "/api/v1/users/current/heartbeats";
    let beat = json!({"time": now(), "project": "p"});
    let (code, text) = call(&app, "POST", url, Some(&a), beat.clone()).await;
    assert_eq!(code, StatusCode::ACCEPTED, "{text}");
    let (code, text) = call(&app, "POST", url, Some(&a), beat.clone()).await;
    assert_eq!(code, StatusCode::TOO_MANY_REQUESTS);
    assert!(text.contains("try again tomorrow"), "{text}");
    let (code, text) = call(&app, "POST", url, Some(&b), beat).await;
    assert_eq!(code, StatusCode::ACCEPTED, "{text}");
}

#[tokio::test]
async fn me_says_who_a_token_belongs_to() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let (code, body) = call(&app, "GET", "/api/me", Some(&token), json!({})).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    assert!(body.contains("\"username\":\"luke\""));
    let (code, _) = call(&app, "GET", "/api/me", Some("nope"), json!({})).await;
    assert_eq!(code, StatusCode::UNAUTHORIZED);
    let (code, _) = call(&app, "GET", "/api/me", None, json!({})).await;
    assert_eq!(code, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn signup_sync_and_public_profile() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let (code, body) = call(&app, "POST", "/api/sync", Some(&token),
        json!({"ledger_entries": 10, "ledger_head": HEAD, "days": [day("my-game", 3600), day("site", 600)]})).await;
    assert_eq!(code, StatusCode::OK, "{body}");

    let (code, body) = call(&app, "GET", "/api/users/luke", None, json!(null)).await;
    assert_eq!(code, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["total_credited_secs"], 4200);
    assert_eq!(v["projects"][0]["project"], "my-game");

    // Syncing the same day again replaces, never doubles.
    call(
        &app,
        "POST",
        "/api/sync",
        Some(&token),
        json!({"ledger_entries": 12, "ledger_head": HEAD, "days": [day("my-game", 4000)]}),
    )
    .await;
    let (_, body) = call(&app, "GET", "/api/users/luke", None, json!(null)).await;
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["total_credited_secs"], 4600);

    let (code, html) = call(&app, "GET", "/u/luke", None, json!(null)).await;
    assert_eq!(code, StatusCode::OK);
    assert!(html.contains("1h 16m"));
}

#[tokio::test]
async fn bad_tokens_and_closed_signup() {
    let app = app();
    let (code, _) = call(
        &app,
        "POST",
        "/api/sync",
        Some("nope"),
        json!({"ledger_entries": 1, "ledger_head": HEAD, "days": []}),
    )
    .await;
    assert_eq!(code, StatusCode::UNAUTHORIZED);
    let closed = router(AppState::new(db::open(":memory:").unwrap(), false));
    let (code, _) = call(
        &closed,
        "POST",
        "/api/signup",
        None,
        json!({"username": "luke"}),
    )
    .await;
    assert_eq!(code, StatusCode::FORBIDDEN);
    let (code, _) = call(
        &app,
        "POST",
        "/api/signup",
        None,
        json!({"username": "<script>"}),
    )
    .await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn impossible_numbers_and_shrinking_logs_are_rejected() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let sync = |entries: i64, days: serde_json::Value| json!({"ledger_entries": entries, "ledger_head": HEAD, "days": days});
    let (code, _) = call(
        &app,
        "POST",
        "/api/sync",
        Some(&token),
        sync(5, json!([day("a", 50_000), day("b", 50_000)])),
    )
    .await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "more than 24h in one day");
    let mut future = day("a", 60);
    future["date"] = json!("2999-01-01");
    let (code, _) = call(
        &app,
        "POST",
        "/api/sync",
        Some(&token),
        sync(5, json!([future])),
    )
    .await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    let (code, _) = call(
        &app,
        "POST",
        "/api/sync",
        Some(&token),
        sync(5, json!([day("a", 60)])),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    let (code, body) = call(
        &app,
        "POST",
        "/api/sync",
        Some(&token),
        sync(3, json!([day("a", 60)])),
    )
    .await;
    assert_eq!(code, StatusCode::CONFLICT, "{body}");
}

#[tokio::test]
async fn profile_html_escapes_project_names() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    call(&app, "POST", "/api/sync", Some(&token),
        json!({"ledger_entries": 1, "ledger_head": HEAD, "days": [day("<img src=x onerror=alert(1)>", 60)]})).await;
    let (_, html) = call(&app, "GET", "/u/luke", None, json!(null)).await;
    // The page has one picture of its own: the share card.
    assert!(!html.contains("<img src=x"));
    assert!(html.contains("&lt;img"));
}

#[tokio::test]
async fn unknown_profile_is_404() {
    let (code, _) = call(&app(), "GET", "/api/users/nobody", None, json!(null)).await;
    assert_eq!(code, StatusCode::NOT_FOUND);
}

/// A receipt for "game" built from a small ledger whose events start at
/// `base`: five entries, one of them another project's.
pub(crate) fn receipt_at(base: i64) -> (serde_json::Value, Vec<ember_core::Entry>) {
    use ember_core::event::PromptStats;
    use ember_core::{Entry, Event, EventKind};
    let ev = |ts, project: &str, kind| Event {
        ts: base + ts,
        project: project.into(),
        tool: "t".into(),
        kind,
        diff: None,
        session: None,
    };
    let prompt = || {
        EventKind::Prompt(PromptStats {
            chars: 30,
            words: 6,
            generic: false,
            sim: None,
            bag: None,
            headless: false,
        })
    };
    let events = vec![
        ev(0, "game", prompt()),
        ev(60, "<b>secret</b>", EventKind::HumanEdit),
        ev(200, "game", EventKind::AgentStop),
        ev(260, "game", EventKind::HumanEdit),
        ev(300, "game", prompt()),
    ];
    let mut ledger: Vec<Entry> = Vec::new();
    for e in events {
        let next = Entry::next(ledger.last(), e);
        ledger.push(next);
    }
    let r = receipt::build(&ledger, "game", base, base + 400, vec![]);
    (serde_json::to_value(&r).unwrap(), ledger)
}

/// The same, an hour ago by the real clock, so it is recent but over.
pub(crate) fn receipt_json() -> (serde_json::Value, Vec<ember_core::Entry>) {
    receipt_at(now() - 3_600)
}

/// Sync the whole ledger and return the server's seal.
async fn sync_ledger(app: &Router, token: &str, ledger: &[ember_core::Entry]) -> serde_json::Value {
    let head = ledger.last().unwrap().hash.clone();
    let (code, body) = call(
        app,
        "POST",
        "/api/sync",
        Some(token),
        json!({"ledger_entries": ledger.len(), "ledger_head": head, "days": []}),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{body}");
    serde_json::from_str::<serde_json::Value>(&body).unwrap()["seal"].clone()
}

fn reply(body: &str) -> serde_json::Value {
    serde_json::from_str(body).unwrap()
}

/// Words the receipt page never uses about a receipt.
fn assert_no_verdict_words(html: &str) {
    let lower = html.to_lowercase();
    for w in [
        "approved",
        "safe",
        "clean",
        "trusted",
        "verified human",
        "not fraud",
    ] {
        assert!(!lower.contains(w), "{w} in {html}");
    }
}

#[tokio::test]
async fn the_reviewer_card_is_stored_shown_first_and_matches_the_json() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let (r, ledger) = receipt_json();
    sync_ledger(&app, &token, &ledger).await;
    let first = submit_ok(&app, &token, r.clone()).await;
    let id = first["id"].as_str().unwrap();
    let (_, body) = call(
        &app,
        "GET",
        &format!("/api/submissions/{id}"),
        None,
        json!(null),
    )
    .await;
    let v = reply(&body);
    let want = receipt::card_facts(&parse(r));
    assert_eq!(v["card"], serde_json::to_value(&want).unwrap());
    assert_eq!(v["card"]["prompts"], 2);
    assert_eq!(v["card"]["hand_edits"], 1);
    assert_eq!(v["verified_secs"], v["review"]["claimed_secs"]);
    assert_eq!(v["witnessed_secs"], v["review"]["claimed_secs"]);
    assert!(!body.contains("secret"), "{body}");
    let (_, html) = call(&app, "GET", &format!("/s/{id}"), None, json!(null)).await;
    assert!(!html.contains("secret"), "other projects stay hidden");
    let card = html.find("<h2>For the reviewer</h2>").unwrap();
    assert!(card < html.find("Credited time by tool").unwrap());
    assert!(html.contains("Optional - Override Hours Spent Justification"));
    assert!(
        html.contains(&format!("Receipt id: {id}")),
        "no address set"
    );
    assert!(html.contains("<dt>Server address</dt><dd>not set</dd>"));
    assert!(html.contains("not checked (3 actions, needs 21)"), "{html}");
    assert_no_verdict_words(&html);
}

#[tokio::test]
async fn receipts_are_rechecked_and_shown() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let (mut r, _) = receipt_json();
    let claimed = r["claimed_secs"].as_i64().unwrap();
    assert!(claimed > 0);
    r["claimed_secs"] = json!(claimed + 7_200);
    let (code, body) = call(&app, "POST", "/api/submissions", Some(&token), r).await;
    assert_eq!(code, StatusCode::CREATED, "{body}");
    let reply = reply(&body);
    let flags = reply["review"]["flags"].to_string();
    assert!(flags.contains("Claims"), "{flags}");
    assert_eq!(reply["held"], true);
    let id = reply["id"].as_str().unwrap();

    let (code, body) = call(
        &app,
        "GET",
        &format!("/api/submissions/{id}"),
        None,
        json!(null),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    assert!(!body.contains("secret"), "other projects must stay hidden");
    assert!(!body.contains("event_sha256"));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&body).unwrap()["held"],
        true
    );
    let (code, html) = call(&app, "GET", &format!("/s/{id}"), None, json!(null)).await;
    assert_eq!(code, StatusCode::OK);
    assert!(html.contains("<strong>Held</strong>"), "{html}");
    assert!(html.contains("Claims"));
    assert_no_verdict_words(&html);
    assert!(html.contains("Sealed checkpoints"));
    assert!(!html.contains("<b>"));

    let (code, _) = call(&app, "GET", "/s/nope", None, json!(null)).await;
    assert_eq!(code, StatusCode::NOT_FOUND);
    let (code, _) = call(&app, "POST", "/api/submissions", None, receipt_json().0).await;
    assert_eq!(code, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_public_receipt_never_shows_the_device_id() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let id = "0123456789abcdef0123456789abcdef";
    let (mut r, _) = receipt_json();
    r["device"] = json!(id);
    let (code, body) = call(&app, "POST", "/api/submissions", Some(&token), r).await;
    assert_eq!(code, StatusCode::CREATED, "{body}");
    let sub = reply(&body)["id"].as_str().unwrap().to_string();

    let uri = format!("/api/submissions/{sub}");
    let (code, text) = call(&app, "GET", &uri, None, json!(null)).await;
    assert_eq!(code, StatusCode::OK, "{text}");
    assert!(
        reply(&text)["receipt"].is_object(),
        "a public receipt: {text}"
    );
    assert!(!text.contains(id), "{uri} shows a device id");
    let uri = format!("/s/{sub}");
    let (code, html) = call(&app, "GET", &uri, None, json!(null)).await;
    assert_eq!(code, StatusCode::OK);
    assert!(!html.contains(id), "{uri} shows a device id");
}

/// An app plus its database, so a test can act as the operator.
pub(crate) fn app_and_conn() -> (Router, Arc<Mutex<Connection>>) {
    let state = AppState::new(db::open(":memory:").unwrap(), true);
    let conn = state.conn.clone();
    (router(state), conn)
}

fn admin(conn: &Arc<Mutex<Connection>>, args: &[&str]) -> Result<String, String> {
    let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    crate::users::run(&db::lock(conn), &args, now())
}

#[tokio::test]
async fn a_suspended_token_gets_403_on_every_write() {
    let (app, conn) = app_and_conn();
    let token = signup_token(&app, "luke").await;
    admin(&conn, &["suspend", "luke", "--reason", "fake hours"]).unwrap();

    let sync_body = json!({"ledger_entries": 1, "ledger_head": HEAD, "days": [day("game", 600)]});
    let hb = format!("Basic {}", base64_of(&token));
    let writes = [
        ("POST", "/api/sync", sync_body.clone()),
        (
            "PUT",
            "/api/projects/game/visibility",
            json!({"private": true}),
        ),
        (
            "PUT",
            "/api/projects/game",
            json!({"repo_url": "https://github.com/a/b"}),
        ),
        ("POST", "/api/submissions", receipt_json().0),
    ];
    for (method, uri, body) in writes {
        let (code, text) = call(&app, method, uri, Some(&token), body).await;
        assert_eq!(code, StatusCode::FORBIDDEN, "{method} {uri}: {text}");
        assert!(text.contains("suspended"), "{uri}: {text}");
    }
    let (code, v) = post_hb(
        &app,
        "/api/hackatime/v1/users/current/heartbeats",
        Some(&hb),
        beat(0.0, "game"),
    )
    .await;
    assert_eq!(code, StatusCode::FORBIDDEN, "{v}");
    let (code, _) = post_hb(
        &app,
        "/api/hackatime/v1/users/current/heartbeats.bulk",
        Some(&hb),
        json!([beat(0.0, "game")]),
    )
    .await;
    assert_eq!(code, StatusCode::FORBIDDEN);

    // A wrong token is still 401, not 403: nothing is revealed about accounts.
    let (code, _) = call(&app, "POST", "/api/sync", Some("nope"), sync_body.clone()).await;
    assert_eq!(code, StatusCode::UNAUTHORIZED);

    // Lifting the suspension gives the same token its writes back.
    admin(&conn, &["unsuspend", "luke"]).unwrap();
    let (code, text) = call(&app, "POST", "/api/sync", Some(&token), sync_body).await;
    assert_eq!(code, StatusCode::OK, "{text}");
}

fn base64_of(token: &str) -> String {
    basic(token).trim_start_matches("Basic ").to_string()
}

#[tokio::test]
async fn suspended_pages_show_no_numbers_and_nothing_is_deleted() {
    let (app, conn) = app_and_conn();
    let token = signup_token(&app, "luke").await;
    let (code, _) = call(
        &app,
        "POST",
        "/api/sync",
        Some(&token),
        json!({"ledger_entries": 1, "ledger_head": HEAD, "days": [day("game", 5_400)]}),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    let (r, _) = receipt_json();
    let (code, body) = call(&app, "POST", "/api/submissions", Some(&token), r).await;
    assert_eq!(code, StatusCode::CREATED, "{body}");
    let id = reply(&body)["id"].as_str().unwrap().to_string();
    let pages = [
        "/u/luke".to_string(),
        "/u/luke/game".to_string(),
        "/api/users/luke".to_string(),
        "/api/users/luke/projects/game".to_string(),
        "/api/users/luke/projects/nonexistent".to_string(),
        format!("/s/{id}"),
        format!("/api/submissions/{id}"),
    ];
    // Before: numbers are there.
    let (_, before) = call(&app, "GET", "/u/luke", None, json!(null)).await;
    assert!(before.contains("1h 30m"), "{before}");
    let counts = |c: &Arc<Mutex<Connection>>| -> (i64, i64) {
        let c = db::lock(c);
        let n = |t: &str| {
            c.query_row(&format!("SELECT COUNT(*) FROM {t}"), [], |r| r.get(0))
                .unwrap()
        };
        (n("days"), n("submissions"))
    };
    let before_counts = counts(&conn);

    admin(&conn, &["suspend", "luke"]).unwrap();
    for uri in &pages {
        let (code, text) = call(&app, "GET", uri, None, json!(null)).await;
        assert_eq!(code, StatusCode::OK, "{uri}");
        assert!(text.contains("This account is suspended"), "{uri}: {text}");
        // The random submission id can contain digits like "5400" by chance.
        let text = text.replace(&id, "");
        for number in [
            "1h 30m", "5400", "credited", "claimed", "Claimed", "game", "verified",
        ] {
            assert!(!text.contains(number), "{uri} leaks `{number}`: {text}");
        }
    }
    assert_eq!(counts(&conn), before_counts, "nothing is deleted");

    admin(&conn, &["unsuspend", "luke"]).unwrap();
    let (_, after) = call(&app, "GET", "/u/luke", None, json!(null)).await;
    assert!(after.contains("1h 30m"));
    let (_, after) = call(&app, "GET", &format!("/s/{id}"), None, json!(null)).await;
    assert!(after.contains("Claimed"));
}

#[tokio::test]
async fn a_renamed_account_keeps_its_token_and_data() {
    let (app, conn) = app_and_conn();
    let token = signup_token(&app, "squatter").await;
    let (code, _) = call(
        &app,
        "POST",
        "/api/sync",
        Some(&token),
        json!({"ledger_entries": 1, "ledger_head": HEAD, "days": [day("game", 600)]}),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    admin(&conn, &["rename", "squatter", "luke-2"]).unwrap();
    assert_eq!(
        call(&app, "GET", "/u/squatter", None, json!(null)).await.0,
        StatusCode::NOT_FOUND
    );
    let (code, body) = call(&app, "GET", "/api/users/luke-2", None, json!(null)).await;
    assert_eq!(code, StatusCode::OK);
    assert!(body.contains("600"));
    let (code, _) = call(
        &app,
        "PUT",
        "/api/projects/game/visibility",
        Some(&token),
        json!({"private": false}),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "the token still works");
}

/// A receipt whose events were reported by the given tools, 60 seconds apart.
pub(crate) fn receipt_by_tools(tools: &[&str]) -> serde_json::Value {
    use ember_core::{Entry, Event, EventKind};
    let base = now() - 3_600;
    let mut ledger: Vec<Entry> = Vec::new();
    for (i, tool) in tools.iter().enumerate() {
        let e = Event {
            ts: base + 60 * i as i64,
            project: "game".into(),
            tool: tool.to_string(),
            kind: EventKind::HumanEdit,
            diff: None,
            session: None,
        };
        let next = Entry::next(ledger.last(), e);
        ledger.push(next);
    }
    let r = receipt::build(&ledger, "game", base, base + 600, vec![]);
    serde_json::to_value(&r).unwrap()
}

#[tokio::test]
async fn the_receipt_page_lists_time_per_tool_and_calls_out_unknown_ones() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let evil = "<img src=x onerror=alert(1)>";
    let long = "x".repeat(100);
    let r = receipt_by_tools(&["cursor", "cursor", "cursor", "git", evil, &long]);
    let (code, body) = call(&app, "POST", "/api/submissions", Some(&token), r).await;
    assert_eq!(code, StatusCode::CREATED, "{body}");
    let id = reply(&body)["id"].as_str().unwrap().to_string();

    let (_, html) = call(&app, "GET", &format!("/s/{id}"), None, json!(null)).await;
    assert!(html.contains("Credited time by tool"));
    assert!(html.contains("<code>cursor</code>"), "{html}");
    assert!(html.contains("<code>git</code>"));
    assert_eq!(
        html.matches("unknown tool, reported by the client").count(),
        2,
        "{html}"
    );
    assert!(!html.contains("<img"), "tool names must be escaped");
    assert!(html.contains("&lt;img"));
    assert!(!html.contains(&long), "long names are cut short");
    assert!(!html.contains("counting rules have changed"), "{html}");

    let (_, json_body) = call(
        &app,
        "GET",
        &format!("/api/submissions/{id}"),
        None,
        json!(null),
    )
    .await;
    let v: serde_json::Value = serde_json::from_str(&json_body).unwrap();
    let tools = v["tools"].as_array().unwrap();
    assert_eq!(tools[0]["tool"], "cursor");
    assert_eq!(tools[0]["secs"], 120);
    assert_eq!(tools[0]["known"], true);
    let evil_row = tools.iter().find(|t| t["tool"] == evil).unwrap();
    assert_eq!(evil_row["known"], false);
    let total: i64 = tools.iter().map(|t| t["secs"].as_i64().unwrap()).sum();
    assert_eq!(total, v["review"]["recomputed_secs"].as_i64().unwrap());
}

#[tokio::test]
async fn the_receipt_page_keeps_its_policy_and_adds_no_script() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let r = receipt_by_tools(&["cursor", "cursor"]);
    let (_, body) = call(&app, "POST", "/api/submissions", Some(&token), r).await;
    let id = reply(&body)["id"].as_str().unwrap().to_string();
    let res = raw_get(&app, &format!("/s/{id}")).await;
    assert_eq!(res.headers()["content-security-policy"], CSP);
    let (_, html) = call(&app, "GET", &format!("/s/{id}"), None, json!(null)).await;
    assert!(!html.contains("<script"));
}

#[tokio::test]
async fn an_honest_receipt_has_no_flags_and_counts_as_verified() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let (r, ledger) = receipt_json();
    let claimed = r["claimed_secs"].as_i64().unwrap();
    let seal = sync_ledger(&app, &token, &ledger).await;
    // An old receipt (no `seals` field) still parses; a new one carries its seal.
    let mut with_seal = r.clone();
    with_seal["seals"] = json!([seal]);
    let mut without = r;
    without.as_object_mut().unwrap().remove("seals");
    let (code, body) = call(&app, "POST", "/api/submissions", Some(&token), without).await;
    assert_eq!(code, StatusCode::CREATED, "{body}");
    let first = reply(&body);
    assert_eq!(first["review"]["flags"], json!([]));
    assert_eq!(first["review"]["notes"], json!([]));
    assert_eq!(first["held"], false);
    assert_eq!(first["anchored_heads"], 1);
    assert_eq!(first["witnessed_secs"], claimed);
    let page = format!("/s/{}", first["id"].as_str().unwrap());
    let (_, html) = call(&app, "GET", &page, None, json!(null)).await;
    assert!(
        html.contains("<p class=ok>No holds. No notes.</p>"),
        "{html}"
    );
    assert!(!html.contains("<strong>Held</strong>"));
    assert_no_verdict_words(&html);

    // The second repeats the first one's hours: only a note says so.
    let (_, body) = call(&app, "POST", "/api/submissions", Some(&token), with_seal).await;
    let second = reply(&body);
    assert_eq!(second["sealed"], 1);
    let notes = second["review"]["notes"].to_string();
    assert!(notes.contains("overlap counts once"), "{notes}");
    let flags = second["review"]["flags"].to_string();
    assert!(!flags.contains("overlap"), "{flags}");
    assert!(!flags.contains("did not verify"), "{flags}");
    assert_eq!(second["held"], false);
    let page = format!("/s/{}", second["id"].as_str().unwrap());
    let (_, html) = call(&app, "GET", &page, None, json!(null)).await;
    assert!(html.contains("<p class=ok>No holds.</p>"), "{html}");
    assert!(html.contains("<strong>Notes</strong>"));
    assert!(html.contains("overlap counts once"));
    assert!(!html.contains("<strong>Held</strong>"));
    assert_no_verdict_words(&html);
    let (_, body) = call(&app, "GET", "/api/users/luke", None, json!(null)).await;
    assert_eq!(reply(&body)["verified_secs"], claimed);
}

#[tokio::test]
async fn a_first_honest_receipt_produces_no_flags_at_all() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let (r, ledger) = receipt_json();
    sync_ledger(&app, &token, &ledger).await;
    let (_, body) = call(&app, "POST", "/api/submissions", Some(&token), r).await;
    assert_eq!(reply(&body)["review"]["flags"], json!([]));
}

#[tokio::test]
async fn rewritten_logs_dont_match_earlier_syncs() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let (r, ledger) = receipt_json();
    sync_ledger(&app, &token, &ledger).await;

    let mut forged = r;
    forged["entries"][4]["hash"] = json!("f".repeat(64));
    let (_, body) = call(&app, "POST", "/api/submissions", Some(&token), forged).await;
    let flags = reply(&body)["review"]["flags"].to_string();
    assert!(flags.contains("rewritten"), "{flags}");
}

#[tokio::test]
async fn the_sync_reply_carries_a_seal_the_receipt_can_present() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let (r, ledger) = receipt_json();
    let seal = sync_ledger(&app, &token, &ledger).await;
    assert_eq!(seal["entries"], 5);
    assert_eq!(seal["head"], ledger[4].hash);

    let mut good = r.clone();
    good["seals"] = json!([seal.clone(), seal.clone()]);
    let (_, body) = call(&app, "POST", "/api/submissions", Some(&token), good).await;
    let reply_good = reply(&body);
    assert_eq!(reply_good["sealed"], 1, "a repeated seal counts once");
    let flags = reply_good["review"]["flags"].to_string();
    assert!(!flags.contains("did not verify"), "{flags}");

    // Changing anything the seal covers makes it fail.
    let mut bent = seal.clone();
    bent["time"] = json!(seal["time"].as_i64().unwrap() - 7_200);
    let mut bad = r.clone();
    bad["seals"] = json!([bent]);
    let (_, body) = call(&app, "POST", "/api/submissions", Some(&token), bad).await;
    let reply_bad = reply(&body);
    assert_eq!(reply_bad["sealed"], 0);
    let flags = reply_bad["review"]["flags"].to_string();
    assert!(flags.contains("1 seals did not verify"), "{flags}");
    let id = reply_bad["id"].as_str().unwrap();
    let (_, html) = call(&app, "GET", &format!("/s/{id}"), None, json!(null)).await;
    assert!(html.contains("did not verify"));

    // Another account can't present it as its own.
    let other = signup_token(&app, "mallory").await;
    let mut stolen = r;
    stolen["seals"] = json!([seal]);
    let (_, body) = call(&app, "POST", "/api/submissions", Some(&other), stolen).await;
    let flags = reply(&body)["review"]["flags"].to_string();
    assert!(flags.contains("did not verify"), "{flags}");
}

#[tokio::test]
async fn bad_receipts_are_refused() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let (r, _) = receipt_json();
    let mut v1 = r.clone();
    v1["version"] = json!(1);
    let (code, _) = call(&app, "POST", "/api/submissions", Some(&token), v1).await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "version 1 is retired");

    let (old, _) = receipt_at(1_000);
    let (code, _) = call(&app, "POST", "/api/submissions", Some(&token), old).await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "before 2020");

    let (future, _) = receipt_at(now() + 86_400);
    let (code, _) = call(&app, "POST", "/api/submissions", Some(&token), future).await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "in the future");
}

/// A ledger of human edits: each `(project, offset)` is one event, `offset`
/// seconds after an hour ago. Events must be given in time order, at least
/// 30 s apart per project. Every edit but each project's first and last is
/// nudged (the same for every project at that offset) by up to 22 s, so the rhythm looks like a person's (a perfectly
/// even one is held as scripted) while the credited span stays the same.
fn edits_ledger(events: &[(&str, i64)]) -> (i64, Vec<ember_core::Entry>) {
    use ember_core::{Entry, Event, EventKind};
    let base = now() - 3_600;
    // Offsets where some project starts or stops stay put, so every
    // project's credited span is exactly what the test says.
    let mut ends: HashMap<&str, (i64, i64)> = HashMap::new();
    for (project, offset) in events {
        let e = ends.entry(project).or_insert((*offset, *offset));
        *e = (e.0.min(*offset), e.1.max(*offset));
    }
    let fixed: HashSet<i64> = ends.values().flat_map(|(a, b)| [*a, *b]).collect();
    let mut ledger: Vec<Entry> = Vec::new();
    for (project, offset) in events {
        let nudge = if fixed.contains(offset) {
            0
        } else {
            let k = offset / 30;
            (k * k * 7 + 3 * k) % 23
        };
        let e = Event {
            session: None,
            ts: base + offset + nudge,
            project: project.to_string(),
            tool: "cursor".into(),
            kind: EventKind::HumanEdit,
            // A real change, so the "no diffstat" cap doesn't apply.
            diff: Some(ember_core::DiffStat {
                // Varied, since identical diffstats are a scripting flag.
                added: 3 + (offset % 7) as u32,
                removed: (offset % 3) as u32,
                bytes: 80 + (offset % 53) as u64,
                ..Default::default()
            }),
        };
        let next = Entry::next(ledger.last(), e);
        ledger.push(next);
    }
    (base, ledger)
}

fn receipt_for(
    ledger: &[ember_core::Entry],
    project: &str,
    from: i64,
    to: i64,
) -> serde_json::Value {
    serde_json::to_value(receipt::build(ledger, project, from, to, vec![])).unwrap()
}

/// A receipt that keeps other projects' times to itself (as older clients
/// did), so only the server's cross-receipt check stops double counting.
fn receipt_without_hints(
    ledger: &[ember_core::Entry],
    project: &str,
    from: i64,
    to: i64,
) -> serde_json::Value {
    let mut r = receipt::build(ledger, project, from, to, vec![]);
    for e in &mut r.entries {
        if let ember_core::SegmentEntry::Redacted { ts, human, .. } = e {
            *ts = None;
            *human = None;
        }
    }
    r.claimed_secs = receipt::recompute(&r).credited;
    serde_json::to_value(r).unwrap()
}

async fn submit_ok(app: &Router, token: &str, r: serde_json::Value) -> serde_json::Value {
    let (code, body) = call(app, "POST", "/api/submissions", Some(token), r).await;
    assert_eq!(code, StatusCode::CREATED, "{body}");
    reply(&body)
}

async fn verified_of(app: &Router, uri: &str) -> i64 {
    let (code, body) = call(app, "GET", uri, None, json!(null)).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    v["verified_secs"]
        .as_i64()
        .or_else(|| v["data"]["verified_secs"].as_i64())
        .unwrap()
}

#[tokio::test]
async fn the_same_half_hour_under_five_project_names_counts_once() {
    // RT-13: one real half hour, claimed as five projects. Each receipt is
    // honest-looking on its own (the other four are redacted), but the
    // clock only had 30 minutes in it.
    let app = app();
    let token = signup_token(&app, "luke").await;
    let names = ["p1", "p2", "p3", "p4", "p5"];
    let mut events = Vec::new();
    for minute in 0..=30 {
        for n in names {
            events.push((n, minute * 60));
        }
    }
    let (base, ledger) = edits_ledger(&events);
    sync_ledger(&app, &token, &ledger).await;
    let mut replies = Vec::new();
    for n in names {
        let r = receipt_without_hints(&ledger, n, base, base + 1_800);
        assert_eq!(r["claimed_secs"], 1_800, "each claims the whole half hour");
        replies.push(submit_ok(&app, &token, r).await);
    }
    let verified: Vec<_> = replies.iter().map(|r| &r["verified_secs"]).collect();
    assert_eq!(json!(verified), json!([1_800, 0, 0, 0, 0]));
    assert_eq!(verified_of(&app, "/api/users/luke").await, 1_800);
    assert_eq!(
        verified_of(&app, "/api/users/luke/projects/p1").await,
        1_800
    );
    for n in &names[1..] {
        assert_eq!(
            verified_of(&app, &format!("/api/users/luke/projects/{n}")).await,
            0
        );
    }
    assert_eq!(verified_of(&app, "/api/v1/users/luke/stats").await, 1_800);
    // The later receipts say why.
    let note = replies[4]["review"]["notes"].to_string();
    assert!(
        note.contains("30 min overlap an earlier receipt for another project"),
        "{note}"
    );
    assert!(!replies[4]["review"]["flags"]
        .to_string()
        .contains("overlap"));
    assert!(!replies[0]["review"]["notes"]
        .to_string()
        .contains("overlap"));
}

#[tokio::test]
async fn alternating_projects_every_minute_cannot_double_an_hour() {
    // RT-07: one hour, minute by minute in project a, then b, then a...
    let app = app();
    let token = signup_token(&app, "luke").await;
    let events: Vec<(&str, i64)> = (0..60)
        .map(|m| (if m % 2 == 0 { "a" } else { "b" }, m * 60))
        .collect();
    let (base, ledger) = edits_ledger(&events);
    sync_ledger(&app, &token, &ledger).await;
    for n in ["a", "b"] {
        submit_ok(&app, &token, receipt_for(&ledger, n, base, base + 3_600)).await;
    }
    let total = verified_of(&app, "/api/users/luke").await;
    assert!(
        total > 0 && total <= 3_600,
        "an hour of clock, not two: {total}"
    );
    let (a, b) = (
        verified_of(&app, "/api/users/luke/projects/a").await,
        verified_of(&app, "/api/users/luke/projects/b").await,
    );
    assert_eq!(a + b, total);
    assert!(
        a > 1_000 && b > 1_000,
        "both still keep their own time: {a} {b}"
    );
}

#[tokio::test]
async fn program_totals_count_a_resubmitted_receipts_new_time() {
    // Two `ember receipt --submit` runs on one day: the second 24-hour
    // window overlaps the first. The account's verified time is the whole
    // 30 minutes; the program's verified column should be too.
    let state = AppState::new(db::open(":memory:").unwrap(), true);
    let conn = state.conn.clone();
    let app = router(state);
    let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    crate::programs::run(&db::lock(&conn), &args(&["create", "glow", "Glow"]), 1).unwrap();
    let out = crate::programs::run(&db::lock(&conn), &args(&["key", "glow"]), 2).unwrap();
    let key = out
        .lines()
        .find(|l| l.starts_with("ember_pk_"))
        .unwrap()
        .to_string();
    let token = signup_token(&app, "luke").await;
    let events: Vec<(&str, i64)> = (0..=30).map(|m| ("p", m * 60)).collect();
    let (base, ledger) = edits_ledger(&events);
    // Each receipt right after its own sync, as `ember receipt --submit` does.
    let first = &ledger[..21];
    sync_ledger(&app, &token, first).await;
    submit_ok(&app, &token, receipt_for(first, "p", base, base + 1_230)).await;
    let after_first = verified_of(&app, "/api/users/luke/projects/p").await;
    sync_ledger(&app, &token, &ledger).await;
    submit_ok(&app, &token, receipt_for(&ledger, "p", base, base + 1_800)).await;
    let after_second = verified_of(&app, "/api/users/luke/projects/p").await;
    assert!(
        after_first > 1_000 && after_second > after_first + 500,
        "{after_first} {after_second}"
    );

    let (code, body) = call(
        &app,
        "POST",
        "/api/programs/glow/crews",
        Some(&key),
        json!({"name": "Owls", "team": "Sun"}),
    )
    .await;
    assert_eq!(code, StatusCode::CREATED, "{body}");
    let crew = reply(&body)["id"].as_i64().unwrap();
    let (code, body) = call(
        &app,
        "PUT",
        &format!("/api/programs/glow/crews/{crew}/members/luke"),
        Some(&key),
        json!({"project": "p"}),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{body}");
    let week = ember_core::utc_date(base + 1_800);
    // The two receipts end ten minutes apart. If a week starts between
    // them they fall in different weeks and this check means nothing.
    let monday = |t: i64| (t.div_euclid(86_400) + 3).div_euclid(7);
    if monday(base + 1_200) != monday(base + 1_800) {
        return;
    }
    let (code, body) = call(
        &app,
        "GET",
        &format!("/api/programs/glow/totals?week={week}"),
        Some(&key),
        json!(null),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{body}");
    let t = reply(&body);
    assert_eq!(
        t["crews"][0]["members"][0]["verified_secs"], after_second,
        "{t}"
    );
}

#[tokio::test]
async fn partly_overlapping_receipts_get_only_the_remainder() {
    // a covers minutes 0-20, b covers 10-30: b keeps its last ten minutes.
    let app = app();
    let token = signup_token(&app, "luke").await;
    let mut events = Vec::new();
    for minute in 0..=30 {
        if minute <= 20 {
            events.push(("a", minute * 60));
        }
        if minute >= 10 {
            events.push(("b", minute * 60));
        }
    }
    let (base, ledger) = edits_ledger(&events);
    sync_ledger(&app, &token, &ledger).await;
    let receipt = |p| receipt_without_hints(&ledger, p, base, base + 1_800);
    submit_ok(&app, &token, receipt("a")).await;
    let second = submit_ok(&app, &token, receipt("b")).await;
    assert!(second["review"]["notes"]
        .to_string()
        .contains("10 min overlap an earlier receipt"));
    assert!(!second["review"]["flags"].to_string().contains("overlap"));
    assert_eq!(verified_of(&app, "/api/users/luke/projects/a").await, 1_200);
    assert_eq!(verified_of(&app, "/api/users/luke/projects/b").await, 600);
    assert_eq!(verified_of(&app, "/api/users/luke").await, 1_800);
}

#[tokio::test]
async fn an_old_style_receipt_is_still_accepted_and_still_counted_once() {
    // Version 2: redacted entries have only their links. Stripping the
    // hints from a version 3 receipt gives exactly that.
    let app = app();
    let token = signup_token(&app, "luke").await;
    let events: Vec<(&str, i64)> = (0..30)
        .flat_map(|m| [("a", m * 60), ("b", m * 60)])
        .collect();
    let (base, ledger) = edits_ledger(&events);
    sync_ledger(&app, &token, &ledger).await;
    let old_style = |project: &str| {
        let mut r = receipt_for(&ledger, project, base, base + 1_800);
        r["version"] = json!(2);
        for e in r["entries"].as_array_mut().unwrap() {
            if let Some(o) = e.as_object_mut() {
                o.remove("ts");
                o.remove("human");
            }
        }
        r
    };
    for n in ["a", "b"] {
        submit_ok(&app, &token, old_style(n)).await;
    }
    let total = verified_of(&app, "/api/users/luke").await;
    assert!(total > 1_000 && total <= 1_800, "{total}");
}

/// Add a move of everything logged under `from` to the end of a log.
fn move_all(ledger: &mut Vec<ember_core::Entry>, from: &str, to: &str, at: i64) {
    let id = ledger.len() as u64;
    let secs = ember_core::moves::plan(ledger, from, 0, at).secs;
    for e in ember_core::moves::move_events(id, at, (from, to), (0, at), secs) {
        let next = ember_core::Entry::next(ledger.last(), e);
        ledger.push(next);
    }
}

#[tokio::test]
async fn moved_time_is_verified_once_for_its_new_project() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let mut events: Vec<(&str, i64)> = (0..=20).map(|m| ("wrong", m * 60)).collect();
    events.extend((40..=50).map(|m| ("right", m * 60)));
    let (base, mut ledger) = edits_ledger(&events);
    sync_ledger(&app, &token, &ledger).await;
    move_all(&mut ledger, "wrong", "right", base + 3_100);
    sync_ledger(&app, &token, &ledger).await;

    let r = receipt_for(&ledger, "right", base, base + 3_200);
    let claimed = r["claimed_secs"].as_i64().unwrap();
    let v = submit_ok(&app, &token, r).await;
    assert_eq!(v["held"], json!(false), "{v}");
    assert!(v["review"]["notes"].to_string().contains("moved here"));
    assert_eq!(verified_of(&app, "/api/users/luke").await, claimed);
    // The old project has nothing left to claim.
    let r = receipt_for(&ledger, "wrong", base, base + 3_200);
    assert_eq!(r["claimed_secs"], 0);
}

#[tokio::test]
async fn a_move_the_server_saw_late_still_takes_its_time_away() {
    // The log was synced as it was written; the move never was. The old
    // project must not get the moved time back as "witnessed".
    let app = app();
    let token = signup_token(&app, "luke").await;
    let events: Vec<(&str, i64)> = (0..=20).map(|m| ("wrong", m * 60)).collect();
    let (base, mut ledger) = edits_ledger(&events);
    sync_ledger(&app, &token, &ledger).await;
    move_all(&mut ledger, "wrong", "right", base + 1_300);
    let v = submit_ok(
        &app,
        &token,
        receipt_for(&ledger, "wrong", base, base + 1_400),
    )
    .await;
    assert_eq!(v["witnessed_secs"], 0, "{v}");
    assert_eq!(verified_of(&app, "/api/users/luke").await, 0);
}

#[tokio::test]
async fn submitted_time_can_not_be_moved_and_submitted_again() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let events: Vec<(&str, i64)> = (0..=20).map(|m| ("wrong", m * 60)).collect();
    let (base, mut ledger) = edits_ledger(&events);
    sync_ledger(&app, &token, &ledger).await;
    let first = submit_ok(
        &app,
        &token,
        receipt_for(&ledger, "wrong", base, base + 1_300),
    )
    .await;
    assert_eq!(first["held"], json!(false));
    // The CLI would refuse this move; a changed client might not.
    move_all(&mut ledger, "wrong", "right", base + 1_400);
    sync_ledger(&app, &token, &ledger).await;
    let r = receipt_for(&ledger, "right", base, base + 1_500);
    let v = submit_ok(&app, &token, r).await;
    assert_eq!(v["held"], json!(true));
    let holds = v["review"]["flags"].to_string();
    assert!(holds.contains("20 min of the time moved here"), "{holds}");
    assert_eq!(verified_of(&app, "/api/users/luke/projects/right").await, 0);
    assert_eq!(verified_of(&app, "/api/users/luke").await, 1_200);
}

#[tokio::test]
async fn the_owner_can_list_submitted_windows() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let events: Vec<(&str, i64)> = (0..=10).map(|m| ("game", m * 60)).collect();
    let (base, ledger) = edits_ledger(&events);
    let mut r = receipt_for(&ledger, "game", base, base + 700);
    r["device"] = json!("laptop01");
    submit_ok(&app, &token, r).await;
    let (code, _) = call(&app, "GET", "/api/submitted", None, json!(null)).await;
    assert_eq!(code, StatusCode::UNAUTHORIZED);
    let (code, body) = call(&app, "GET", "/api/submitted", Some(&token), json!(null)).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    let v = reply(&body);
    let s = &v["submitted"][0];
    assert_eq!(s["project"], "game");
    assert_eq!((&s["from"], &s["to"]), (&json!(base), &json!(base + 700)));
    assert_eq!(s["device"], "laptop01");
    let other = signup_token(&app, "ann").await;
    let (_, body) = call(&app, "GET", "/api/submitted", Some(&other), json!(null)).await;
    assert_eq!(reply(&body)["submitted"], json!([]));
}

#[tokio::test]
async fn a_private_project_time_was_moved_from_is_never_named() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let events: Vec<(&str, i64)> = (0..=20).map(|m| ("hushhush", m * 60)).collect();
    let (base, mut ledger) = edits_ledger(&events);
    move_all(&mut ledger, "hushhush", "right", base + 1_300);
    let r = receipt_for(&ledger, "right", base, base + 1_400);
    let id = submit_ok(&app, &token, r).await["id"]
        .as_str()
        .unwrap()
        .to_string();
    let json_uri = format!("/api/submissions/{id}");
    let (_, body) = call(&app, "GET", &json_uri, None, json!(null)).await;
    assert!(body.contains("hushhush"), "public projects are in the data");
    let (code, _) = call(
        &app,
        "PUT",
        "/api/projects/hushhush/visibility",
        Some(&token),
        json!({ "private": true }),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    for uri in [json_uri, format!("/s/{id}")] {
        let (code, body) = call(&app, "GET", &uri, None, json!(null)).await;
        assert_eq!(code, StatusCode::OK);
        assert!(!body.contains("hushhush"), "{uri}: {body}");
        assert!(body.contains("moved here"), "{uri} still shows the move");
    }
}

#[tokio::test]
async fn moves_that_hold_nothing_do_not_leak_a_private_name() {
    // Ember leaves undone moves off a receipt. A client that doesn't, or
    // one with more moves than the server reads, still names the source.
    for copies in [1, 501] {
        let app = app();
        let token = signup_token(&app, "luke").await;
        let events: Vec<(&str, i64)> = (0..=10).map(|m| ("right", m * 60)).collect();
        let (base, mut ledger) = edits_ledger(&events);
        let at = base + 700;
        for id in 0..copies {
            let pair = ("hushhush", "right");
            let mut both = ember_core::moves::move_events(id, at, pair, (0, at), 0);
            if copies == 1 {
                let undo = ember_core::EventKind::MoveUndone { id };
                both.push(ember_core::Event {
                    kind: undo,
                    ..both[1].clone()
                });
            }
            for e in both {
                let next = ember_core::Entry::next(ledger.last(), e);
                ledger.push(next);
            }
        }
        let mut r = receipt::build(&ledger, "right", base, at, vec![]);
        r.version = receipt::VERSION;
        for (shown, e) in r.entries.iter_mut().zip(&ledger) {
            if e.event.project == "right" {
                *shown = SegmentEntry::Full(e.clone());
            }
        }
        assert!(receipt::moves(&r).is_empty());
        let v = submit_ok(&app, &token, json!(r)).await;
        let uri = format!("/api/submissions/{}", v["id"].as_str().unwrap());
        let (_, body) = call(&app, "GET", &uri, None, json!(null)).await;
        assert!(body.contains("hushhush"), "named while it is public");
        let hide = json!({ "private": true });
        let path = "/api/projects/hushhush/visibility";
        let (code, _) = call(&app, "PUT", path, Some(&token), hide).await;
        assert_eq!(code, StatusCode::OK);
        let (_, body) = call(&app, "GET", &uri, None, json!(null)).await;
        assert!(!body.contains("hushhush"), "{copies} moves: {body}");
    }
}

#[tokio::test]
async fn receipt_versions_outside_the_supported_range_are_refused() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    for version in [0, 1, receipt::VERSION + 1] {
        let mut r = receipt_json().0;
        r["version"] = json!(version);
        let (code, body) = call(&app, "POST", "/api/submissions", Some(&token), r).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "version {version}: {body}");
    }
}

#[tokio::test]
async fn a_failed_receipt_does_not_use_up_the_time() {
    // A receipt with nothing seen by the server verifies 0, so it must not
    // hold the minutes: the same hours can be submitted again after syncing.
    let app = app();
    let token = signup_token(&app, "luke").await;
    let events: Vec<(&str, i64)> = (0..=10).map(|m| ("a", m * 60)).collect();
    let (base, ledger) = edits_ledger(&events);
    submit_ok(&app, &token, receipt_for(&ledger, "a", base, base + 600)).await;
    assert_eq!(verified_of(&app, "/api/users/luke").await, 0);
    sync_ledger(&app, &token, &ledger).await;
    submit_ok(&app, &token, receipt_for(&ledger, "a", base, base + 600)).await;
    assert_eq!(verified_of(&app, "/api/users/luke").await, 600);
}

pub(crate) fn parse(r: serde_json::Value) -> Receipt {
    serde_json::from_value(r).unwrap()
}

#[tokio::test]
async fn profile_shows_today_and_a_chart() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    call(
        &app,
        "POST",
        "/api/sync",
        Some(&token),
        json!({"ledger_entries": 1, "ledger_head": HEAD, "days": [day("game", 5_400)]}),
    )
    .await;
    let (_, body) = call(&app, "GET", "/api/users/luke", None, json!(null)).await;
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["today_credited_secs"], 5_400);
    assert!(v["last_sync_at"].as_i64().is_some());
    let (_, html) = call(&app, "GET", "/u/luke", None, json!(null)).await;
    assert!(html.contains("1h 30m"), "{html}");
    assert!(html.contains("<svg"));
    assert!(html.contains("http-equiv=refresh"));
    assert!(html.contains("just now"));
}

struct FakeHackClub;

impl auth::Provider for FakeHackClub {
    fn authorize_url(&self, state: &str) -> String {
        format!("https://auth.example/authorize?state={state}")
    }
    fn identity(&self, code: &str) -> Result<auth::Identity, String> {
        match code {
            "bad" => Err("Hack Club didn't accept the sign-in".into()),
            _ => Ok(auth::Identity {
                id: format!("ident!{code}"),
                first_name: Some("Luke".into()),
                slack_id: (code != "noslack").then(|| format!("U{}", code.to_uppercase())),
            }),
        }
    }
}

fn hc_app() -> Router {
    router(
        AppState::new(db::open(":memory:").unwrap(), false)
            .with_hackclub(Arc::new(FakeHackClub), "https://ember.example/"),
    )
}

#[tokio::test]
async fn a_sign_in_on_an_old_address_moves_to_the_public_one() {
    let app = hc_app();
    let go = |uri: &'static str, host: &'static str| {
        let app = app.clone();
        async move {
            let req = Request::get(uri).header(header::HOST, host);
            let res = app.oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
            let loc = res.headers()[header::LOCATION]
                .to_str()
                .unwrap()
                .to_string();
            (loc, res.headers().contains_key(header::SET_COOKIE))
        }
    };
    let (loc, cookie) = go("/auth/login", "old.example").await;
    assert_eq!(loc, "https://ember.example/auth/login?moved=1");
    assert!(!cookie);
    let (loc, _) = go("/auth/login?device=AB-CD", "old.example").await;
    assert_eq!(loc, "https://ember.example/auth/login?moved=1&device=AB-CD");
    // On the public address, or already moved once, sign-in starts.
    for (uri, host) in [
        ("/auth/login", "ember.example"),
        ("/auth/login?moved=1", "old.example"),
    ] {
        let (loc, cookie) = go(uri, host).await;
        assert!(
            !loc.starts_with("https://ember.example/auth/login"),
            "{loc}"
        );
        assert!(cookie);
    }
}

/// Start a sign-in; returns the state and the cookie header to send back.
async fn start_login(app: &Router) -> (String, String) {
    let res = app
        .clone()
        .oneshot(Request::get("/auth/login").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FOUND);
    let loc = res.headers()[header::LOCATION]
        .to_str()
        .unwrap()
        .to_string();
    let state = loc.split("state=").nth(1).unwrap().to_string();
    let set = res.headers()[header::SET_COOKIE].to_str().unwrap();
    assert!(set.contains("HttpOnly") && set.contains("Secure"), "{set}");
    let cookie = set.split(';').next().unwrap().to_string();
    (state, cookie)
}

async fn finish_login(app: &Router, uri: &str, cookie: &str) -> (StatusCode, String) {
    let res = app
        .clone()
        .oneshot(
            Request::get(uri)
                .header(header::COOKIE, cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

fn token_from(page: &str) -> String {
    page.split("--token ").nth(1).unwrap()[..64].to_string()
}

async fn post_json(
    app: &Router,
    uri: &str,
    body: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let res = app
        .clone()
        .oneshot(
            Request::post(uri)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
    )
}

#[tokio::test]
async fn terminal_sign_in_hands_the_token_to_the_terminal_once() {
    let app = hc_app();
    let (st, v) = post_json(&app, "/api/device/start", serde_json::json!({})).await;
    assert_eq!(st, StatusCode::OK);
    let dc = v["device_code"].as_str().unwrap().to_string();
    let uc = v["user_code"].as_str().unwrap().to_string();
    assert!(v["verification_url"]
        .as_str()
        .unwrap()
        .ends_with(&format!("device={uc}")));

    let poll = serde_json::json!({ "device_code": dc });
    assert_eq!(
        post_json(&app, "/api/device/poll", poll.clone()).await.0,
        StatusCode::ACCEPTED
    );

    // The browser opens the link: it gets a page to check the code on,
    // not a redirect to Hack Club.
    let res = app
        .clone()
        .oneshot(
            Request::get(format!("/auth/login?device={uc}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let confirm_cookie = res.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let html =
        String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    assert!(html.contains(&uc));
    let nonce = html
        .split("name=nonce value='")
        .nth(1)
        .unwrap()
        .split('\'')
        .next()
        .unwrap()
        .to_string();

    let post_confirm = |cookie: Option<String>, nonce: String| {
        let app = app.clone();
        let uc = uc.clone();
        async move {
            let mut req = Request::post("/auth/login/device")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
            if let Some(c) = cookie {
                req = req.header(header::COOKIE, c);
            }
            app.oneshot(
                req.body(Body::from(format!("code={uc}&nonce={nonce}")))
                    .unwrap(),
            )
            .await
            .unwrap()
        }
    };
    // No cookie (a form posted from another site) or a wrong nonce: refused.
    assert_eq!(
        post_confirm(None, nonce.clone()).await.status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post_confirm(Some(confirm_cookie.clone()), "wrong".into())
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    let res = post_confirm(Some(confirm_cookie), nonce).await;
    // A page that moves on, not a redirect: `form-action 'self'` would
    // block a redirect from this form to Hack Club.
    assert_eq!(res.status(), StatusCode::OK);
    assert!(res.headers().get(header::LOCATION).is_none());
    assert_eq!(res.headers()["content-security-policy"], CSP);
    let cookie = res.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let page =
        String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    let refresh = "content=\"0;url=https://auth.example/authorize?state=";
    let state = page.split(refresh).nth(1).unwrap();
    let state = state.split('"').next().unwrap().to_string();
    let (status, page) = finish_login(
        &app,
        &format!("/auth/callback?code=c1&state={state}"),
        &cookie,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        !page.contains("--token"),
        "token must not be shown in the browser"
    );

    let (st, v) = post_json(&app, "/api/device/poll", poll.clone()).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["token"].as_str().unwrap().len(), 64);
    // Handed over once.
    assert_eq!(
        post_json(&app, "/api/device/poll", poll).await.0,
        StatusCode::GONE
    );
}

#[tokio::test]
async fn terminal_sign_in_rejects_unknown_codes() {
    let app = hc_app();
    let res = app
        .clone()
        .oneshot(
            Request::get("/auth/login?device=NOPE-NOPE")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let (st, _) = post_json(
        &app,
        "/api/device/poll",
        serde_json::json!({"device_code": "x"}),
    )
    .await;
    assert_eq!(st, StatusCode::GONE);
}

#[tokio::test]
async fn sign_in_stores_the_slack_id_and_keeps_it() {
    let state = AppState::new(db::open(":memory:").unwrap(), false)
        .with_hackclub(Arc::new(FakeHackClub), "https://ember.example/");
    let app = router(state.clone());
    let (st, cookie) = start_login(&app).await;
    let uri = format!("/auth/callback?code=c1&state={st}");
    assert_eq!(finish_login(&app, &uri, &cookie).await.0, StatusCode::OK);
    let found = {
        let conn = db::lock(&state.conn);
        db::user_by_identifier(&conn, "UC1").unwrap()
    };
    assert_eq!(found.map(|f| f.1).as_deref(), Some("luke"));

    // An account made before Slack ids were stored gets one at its next sign-in.
    {
        let conn = db::lock(&state.conn);
        conn.execute("UPDATE users SET slack_id = NULL", [])
            .unwrap();
        assert!(db::user_for_slack(&conn, "UC1").unwrap().is_none());
    }
    let (st, cookie) = start_login(&app).await;
    let uri = format!("/auth/callback?code=c1&state={st}");
    finish_login(&app, &uri, &cookie).await;
    let conn = db::lock(&state.conn);
    assert!(db::user_for_slack(&conn, "UC1").unwrap().is_some());
    // A sign-in with no Slack id never erases the stored one.
    db::set_slack_id(&conn, 1, None).unwrap();
    assert!(db::user_for_slack(&conn, "UC1").unwrap().is_some());
}

#[tokio::test]
async fn hack_club_sign_in_creates_then_reuses_an_account() {
    let app = hc_app();
    let (state, cookie) = start_login(&app).await;
    let (code, page) = finish_login(
        &app,
        &format!("/auth/callback?code=c1&state={state}"),
        &cookie,
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{page}");
    assert!(page.contains("Welcome, <strong>luke</strong>"));
    assert!(page.contains("ember login --server https://ember.example --token"));
    let first = token_from(&page);
    let (code, _) = call(
        &app,
        "POST",
        "/api/sync",
        Some(&first),
        json!({"ledger_entries": 1, "ledger_head": HEAD, "days": []}),
    )
    .await;
    assert_eq!(code, StatusCode::OK);

    // Signing in again finds the same account and rotates the token.
    let (state, cookie) = start_login(&app).await;
    let (_, page) = finish_login(
        &app,
        &format!("/auth/callback?code=c1&state={state}"),
        &cookie,
    )
    .await;
    assert!(
        page.contains("Signed in as <strong>luke</strong>"),
        "{page}"
    );
    let second = token_from(&page);
    assert_ne!(first, second);
    let (code, _) = call(
        &app,
        "POST",
        "/api/sync",
        Some(&first),
        json!({"ledger_entries": 1, "ledger_head": HEAD, "days": []}),
    )
    .await;
    assert_eq!(
        code,
        StatusCode::UNAUTHORIZED,
        "old token must stop working"
    );

    // A different person with the same first name gets their own account.
    let (state, cookie) = start_login(&app).await;
    let (_, page) = finish_login(
        &app,
        &format!("/auth/callback?code=c2&state={state}"),
        &cookie,
    )
    .await;
    assert!(page.contains("Welcome, <strong>luke-2</strong>"), "{page}");
}

#[tokio::test]
async fn forged_or_replayed_callbacks_are_refused() {
    let app = hc_app();
    let (state, _cookie) = start_login(&app).await;
    let uri = format!("/auth/callback?code=c1&state={state}");
    // Wrong browser (no matching cookie).
    let (code, _) = finish_login(&app, &uri, "ember_state=someone-else").await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    // A state the server never issued.
    let (code, _) = finish_login(&app, "/auth/callback?code=c1&state=abc", "ember_state=abc").await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    // Hack Club refusing the code.
    let (state, cookie) = start_login(&app).await;
    let (code, _) = finish_login(
        &app,
        &format!("/auth/callback?code=bad&state={state}"),
        &cookie,
    )
    .await;
    assert_eq!(code, StatusCode::BAD_GATEWAY);
    // Used once: a replay fails.
    let (state, cookie) = start_login(&app).await;
    let uri = format!("/auth/callback?code=c1&state={state}");
    assert_eq!(finish_login(&app, &uri, &cookie).await.0, StatusCode::OK);
    assert_eq!(
        finish_login(&app, &uri, &cookie).await.0,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn sign_in_is_off_unless_configured() {
    let (code, _) = call(&app(), "GET", "/auth/login", None, json!(null)).await;
    assert_eq!(code, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn sign_in_and_sync_are_rate_limited() {
    let app = app();
    let mut codes = Vec::new();
    for i in 0..12 {
        let (code, _) = call(
            &app,
            "POST",
            "/api/signup",
            None,
            json!({"username": format!("u{i}")}),
        )
        .await;
        codes.push(code);
    }
    assert_eq!(
        codes.iter().filter(|c| **c == StatusCode::CREATED).count(),
        10
    );
    assert_eq!(codes[11], StatusCode::TOO_MANY_REQUESTS);

    // Syncs count per account, so one busy account doesn't block another.
    let app = super::tests::app();
    let a = signup_token(&app, "aaa").await;
    let b = signup_token(&app, "bbb").await;
    let body = json!({"ledger_entries": 1, "ledger_head": HEAD, "days": []});
    for _ in 0..30 {
        assert_eq!(
            call(&app, "POST", "/api/sync", Some(&a), body.clone())
                .await
                .0,
            StatusCode::OK
        );
    }
    assert_eq!(
        call(&app, "POST", "/api/sync", Some(&a), body.clone())
            .await
            .0,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        call(&app, "POST", "/api/sync", Some(&b), body).await.0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn the_daily_cap_holds_across_syncs_and_old_days_are_refused() {
    let app = app();
    let t = signup_token(&app, "luke").await;
    let sync =
        |days: serde_json::Value| json!({"ledger_entries": 1, "ledger_head": HEAD, "days": days});
    let (code, _) = call(
        &app,
        "POST",
        "/api/sync",
        Some(&t),
        sync(json!([day("a", 40_000)])),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    // A second computer's project may overlap the first, up to twice what
    // has passed today in all, but a third can't push past that...
    let (code, body) = call(
        &app,
        "POST",
        "/api/sync",
        Some(&t),
        sync(json!([day("b", 40_000)])),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{body}");
    let (code, body) = call(
        &app,
        "POST",
        "/api/sync",
        Some(&t),
        sync(json!([day("c", 40_000)])),
    )
    .await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{body}");
    // ...but replacing the same project's row is fine.
    let (code, _) = call(
        &app,
        "POST",
        "/api/sync",
        Some(&t),
        sync(json!([day("a", 45_000)])),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    // Days from before the account existed are refused.
    let mut old = day("a", 600);
    old["date"] = json!("2020-01-01");
    let (code, body) = call(&app, "POST", "/api/sync", Some(&t), sync(json!([old]))).await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    assert!(body.contains("too far back"), "{body}");
}

#[tokio::test]
async fn only_clean_receipts_count_as_verified_and_overlaps_count_once() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let (r, ledger) = receipt_json();
    let claimed = r["claimed_secs"].as_i64().unwrap();
    sync_ledger(&app, &token, &ledger).await;
    for _ in 0..2 {
        let (code, _) = call(&app, "POST", "/api/submissions", Some(&token), r.clone()).await;
        assert_eq!(code, StatusCode::CREATED);
    }
    let mut inflated = r.clone();
    inflated["claimed_secs"] = json!(claimed + 7_200);
    call(&app, "POST", "/api/submissions", Some(&token), inflated).await;
    let (_, body) = call(&app, "GET", "/api/users/luke", None, json!(null)).await;
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["verified_secs"], claimed, "{v}");
    let (_, html) = call(&app, "GET", "/u/luke", None, json!(null)).await;
    assert!(html.contains("backed by receipts"));
}

const HB: &str = "/api/hackatime/v1/users/current/heartbeats";
const HB_BULK: &str = "/api/hackatime/v1/users/current/heartbeats.bulk";

/// POST with an exact `Authorization` header value.
async fn post_hb(
    app: &Router,
    uri: &str,
    auth: Option<&str>,
    body: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let mut req = Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json");
    if let Some(a) = auth {
        req = req.header("authorization", a);
    }
    let res = app
        .clone()
        .oneshot(req.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let v =
        serde_json::from_slice(&bytes).unwrap_or_else(|_| json!(String::from_utf8_lossy(&bytes)));
    (status, v)
}

fn basic(token: &str) -> String {
    format!("Basic {}", heartbeats::base64_encode(token.as_bytes()))
}

/// 23:00 UTC yesterday: after the account was made (with its day of
/// slack) and a long way from midnight for the next 50 minutes.
fn base_time() -> f64 {
    ((now() / 86_400) * 86_400 - 3_600) as f64
}

fn beat(offset: f64, project: &str) -> serde_json::Value {
    json!({"time": base_time() + offset, "project": project, "category": "coding",
           "entity": "/home/luke/secret/main.rs", "type": "file", "is_write": true,
           "lineno": 7, "branch": "feature-x"})
}

async fn editor_secs(app: &Router, name: &str) -> i64 {
    let (_, body) = call(
        app,
        "GET",
        &format!("/api/users/{name}?days=3"),
        None,
        json!(null),
    )
    .await;
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    v["editor_secs"].as_i64().unwrap()
}

#[tokio::test]
async fn heartbeats_take_basic_and_bearer_and_refuse_bad_keys() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let (code, v) = post_hb(&app, HB, Some(&basic(&token)), beat(0.0, "game")).await;
    assert_eq!(code, StatusCode::ACCEPTED, "{v}");
    assert_eq!(v["data"]["project"], "game");
    let (code, _) = post_hb(
        &app,
        HB,
        Some(&format!("Bearer {token}")),
        beat(30.0, "game"),
    )
    .await;
    assert_eq!(code, StatusCode::ACCEPTED);
    // The plain WakaTime path works too.
    let (code, _) = post_hb(
        &app,
        "/api/v1/users/current/heartbeats",
        Some(&basic(&token)),
        beat(60.0, "game"),
    )
    .await;
    assert_eq!(code, StatusCode::ACCEPTED);
    for auth in [
        Some(basic("wrong").as_str()),
        Some("Bearer wrong"),
        Some("Basic !!"),
        None,
    ] {
        let (code, _) = post_hb(&app, HB, auth, beat(0.0, "game")).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED, "{auth:?}");
    }
    let (code, _) = post_hb(
        &app,
        HB_BULK,
        Some(&basic("wrong")),
        json!([beat(0.0, "game")]),
    )
    .await;
    assert_eq!(code, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn bulk_heartbeats_answer_one_pair_each_and_roll_up() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let beats = json!([beat(0.0, "game"), beat(60.0, "game"), beat(120.0, "site")]);
    let (code, v) = post_hb(&app, HB_BULK, Some(&basic(&token)), beats).await;
    assert_eq!(code, StatusCode::CREATED, "{v}");
    let responses = v["responses"].as_array().unwrap();
    assert_eq!(responses.len(), 3);
    assert!(responses.iter().all(|r| r[1] == 201));
    // game: 60 + 60. site is the newest beat, so it is worth nothing yet.
    assert_eq!(editor_secs(&app, "luke").await, 120);
    let (_, body) = call(&app, "GET", "/api/users/luke?days=3", None, json!(null)).await;
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        v["editor_projects"][0],
        json!({"project": "game", "secs": 120})
    );
    assert_eq!(v["total_credited_secs"], 0, "ledger time is separate");
}

#[tokio::test]
async fn bulk_over_a_thousand_is_refused() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let many: Vec<_> = (0..1001).map(|i| beat(i as f64, "game")).collect();
    let (code, _) = post_hb(&app, HB_BULK, Some(&basic(&token)), json!(many)).await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    let (code, _) = post_hb(&app, HB_BULK, Some(&basic(&token)), json!([])).await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    let many: Vec<_> = (0..1000).map(|i| beat(i as f64, "game")).collect();
    let (code, _) = post_hb(&app, HB_BULK, Some(&basic(&token)), json!(many)).await;
    assert_eq!(code, StatusCode::CREATED);
}

#[tokio::test]
async fn resent_heartbeats_are_not_counted_twice() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let beats = json!([beat(0.0, "game"), beat(60.0, "game"), beat(100.0, "game")]);
    for _ in 0..3 {
        let (code, _) = post_hb(&app, HB_BULK, Some(&basic(&token)), beats.clone()).await;
        assert_eq!(code, StatusCode::CREATED);
    }
    assert_eq!(editor_secs(&app, "luke").await, 100);
    // Same time in another project is a different heartbeat.
    post_hb(&app, HB, Some(&basic(&token)), beat(100.0, "other")).await;
    assert_eq!(editor_secs(&app, "luke").await, 100);
}

#[tokio::test]
async fn two_minute_rule_and_late_arrivals() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    // Offsets 0, 60, 120 are close together; 1000 is after a long break.
    let beats = json!([
        beat(0.0, "a"),
        beat(60.0, "a"),
        beat(120.0, "a"),
        beat(1000.0, "a")
    ]);
    post_hb(&app, HB_BULK, Some(&basic(&token)), beats).await;
    assert_eq!(editor_secs(&app, "luke").await, 60 + 60 + 120);
    // A beat that arrives late, from the middle of the break, splits it.
    post_hb(&app, HB, Some(&basic(&token)), beat(200.0, "a")).await;
    assert_eq!(editor_secs(&app, "luke").await, 60 + 60 + 80 + 120);
}

#[tokio::test]
async fn ai_heartbeats_are_not_counted() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let mut ai = beat(0.0, "game");
    ai["category"] = json!("ai coding");
    let mut ai_two = beat(60.0, "game");
    ai_two["category"] = json!("ai coding");
    ai_two["ai_model"] = json!("claude");
    let (code, v) = post_hb(
        &app,
        HB_BULK,
        Some(&basic(&token)),
        json!([ai, ai_two, beat(600.0, "game")]),
    )
    .await;
    assert_eq!(code, StatusCode::CREATED);
    // Answered as saved, so plugins don't retry.
    assert!(v["responses"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r[1] == 201));
    assert_eq!(editor_secs(&app, "luke").await, 0);
    let (code, _) = post_hb(&app, HB, Some(&basic(&token)), ai).await;
    assert_eq!(code, StatusCode::ACCEPTED);
}

#[tokio::test]
async fn entity_lineno_and_branch_are_never_stored() {
    let state = AppState::new(db::open(":memory:").unwrap(), true);
    let app = router(state.clone());
    let token = signup_token(&app, "luke").await;
    post_hb(
        &app,
        HB_BULK,
        Some(&basic(&token)),
        json!([beat(0.0, "game"), beat(60.0, "game")]),
    )
    .await;
    let conn = state.conn.lock().unwrap();
    let columns: Vec<String> = conn
        .prepare("SELECT name FROM pragma_table_info('heartbeats')")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        columns,
        ["user_id", "time_ms", "project", "category", "is_write"]
    );
    let rows: Vec<String> = conn
        .prepare("SELECT project || category || time_ms || is_write FROM heartbeats")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(rows.len(), 2);
    let all = rows.join(" ");
    for secret in ["secret", "main.rs", "feature-x", "/home"] {
        assert!(!all.contains(secret), "{secret} was stored");
    }
}

#[tokio::test]
async fn future_and_too_old_times_are_refused() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let at = |t: i64| json!({"time": t, "project": "game", "category": "coding"});
    let (new, old) = (now(), 0);
    for t in [new + 3_600, new + 86_400, old, new - 10 * 86_400] {
        let (code, _) = post_hb(&app, HB, Some(&basic(&token)), at(t)).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{t}");
    }
    // In bulk, the bad ones are answered 400 and the good one is kept.
    let (code, v) = post_hb(
        &app,
        HB_BULK,
        Some(&basic(&token)),
        json!([at(new + 3_600), at(new - 60), at(new - 3 * 86_400)]),
    )
    .await;
    assert_eq!(code, StatusCode::CREATED);
    let codes: Vec<_> = v["responses"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r[1].clone())
        .collect();
    assert_eq!(codes, [400, 201, 400]);
    // Five minutes ahead (clock drift) and just under a day before the
    // account existed are fine.
    let (code, _) = post_hb(&app, HB, Some(&basic(&token)), at(new + 240)).await;
    assert_eq!(code, StatusCode::ACCEPTED);
    let (code, _) = post_hb(&app, HB, Some(&basic(&token)), at(new - 86_000)).await;
    assert_eq!(code, StatusCode::ACCEPTED);
}

#[tokio::test]
async fn heartbeats_have_their_own_rate_limit() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let mut codes = Vec::new();
    for i in 0..125 {
        let (code, _) = post_hb(&app, HB, Some(&basic(&token)), beat(i as f64, "game")).await;
        codes.push(code);
    }
    assert_eq!(codes[119], StatusCode::ACCEPTED);
    assert_eq!(codes[124], StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn profile_page_shows_editor_time_on_its_own_line() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let (_, html) = call(&app, "GET", "/u/luke", None, json!(null)).await;
    assert!(!html.contains("Editor time from WakaTime plugins"));
    let beats = json!([
        beat(0.0, "my<game>"),
        beat(60.0, "my<game>"),
        beat(100.0, "my<game>")
    ]);
    post_hb(&app, HB_BULK, Some(&basic(&token)), beats).await;
    let (_, html) = call(&app, "GET", "/u/luke?days=3", None, json!(null)).await;
    assert!(
        html.contains("Editor time from WakaTime plugins:</strong> 1m"),
        "{html}"
    );
    assert!(html.contains("my&lt;game&gt;"));
}

const BAR: &str = "/api/hackatime/v1/users/current/statusbar/today";

async fn get_bar(app: &Router, uri: &str, auth: Option<&str>) -> (StatusCode, serde_json::Value) {
    let mut req = Request::builder().method("GET").uri(uri);
    if let Some(a) = auth {
        req = req.header("authorization", a);
    }
    let res = app
        .clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(json!(null)),
    )
}

/// Editor time today without going through the request window: `minutes`
/// of heartbeats a minute apart, from the start of today (UTC).
fn add_editor_minutes(state: &AppState, name: &str, minutes: i64) {
    let mut conn = db::lock(&state.conn);
    let user = db::user_id(&conn, name).unwrap().unwrap();
    let start = (now() / 86_400) * 86_400 * 1000;
    let beats: Vec<_> = (0..=minutes)
        .map(|i| heartbeats::Beat {
            time_ms: start + i * 60_000,
            project: "game".into(),
            category: "coding".into(),
            is_write: false,
        })
        .collect();
    db::save_heartbeats(&mut conn, user, &beats).unwrap();
}

#[tokio::test]
async fn statusbar_shows_both_times_and_total_is_the_larger() {
    let state = AppState::new(db::open(":memory:").unwrap(), true);
    let app = router(state.clone());
    let token = signup_token(&app, "luke").await;
    let (code, v) = get_bar(&app, BAR, Some(&basic(&token))).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(
        v["data"]["grand_total"],
        json!({"text": "0m", "total_seconds": 0})
    );

    add_editor_minutes(&state, "luke", 45);
    let (_, v) = get_bar(&app, BAR, Some(&basic(&token))).await;
    assert_eq!(
        v["data"]["grand_total"],
        json!({"text": "45m editor", "total_seconds": 2700})
    );

    let (code, _) = call(
        &app,
        "POST",
        "/api/sync",
        Some(&token),
        json!({"ledger_entries": 1, "ledger_head": HEAD, "days": [day("game", 4800)]}),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    let bearer = format!("Bearer {token}");
    for uri in [BAR, "/api/v1/users/current/statusbar/today"] {
        let (code, v) = get_bar(&app, uri, Some(&bearer)).await;
        assert_eq!(code, StatusCode::OK, "{uri}");
        assert_eq!(
            v["data"]["grand_total"],
            json!({"text": "1h 20m AI-assisted \u{b7} 45m editor", "total_seconds": 4800}),
            "the larger of the two, never the sum"
        );
    }
    // Editor time bigger than ledger time wins.
    add_editor_minutes(&state, "luke", 120);
    let (_, v) = get_bar(&app, BAR, Some(&basic(&token))).await;
    assert_eq!(v["data"]["grand_total"]["total_seconds"], 7200);
}

#[tokio::test]
async fn statusbar_needs_a_good_key() {
    let app = app();
    signup_token(&app, "luke").await;
    for auth in [Some(basic("wrong")), Some("Bearer wrong".to_string()), None] {
        let (code, _) = get_bar(&app, BAR, auth.as_deref()).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED, "{auth:?}");
    }
}

#[tokio::test]
async fn statusbar_has_its_own_rate_limit() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let mut codes = Vec::new();
    for _ in 0..65 {
        codes.push(get_bar(&app, BAR, Some(&basic(&token))).await.0);
    }
    assert_eq!(codes[59], StatusCode::OK);
    assert_eq!(codes[64], StatusCode::TOO_MANY_REQUESTS);
    // Heartbeats are counted separately.
    let (code, _) = post_hb(&app, HB, Some(&basic(&token)), beat(0.0, "game")).await;
    assert_eq!(code, StatusCode::ACCEPTED);
}

#[tokio::test]
async fn a_heartbeat_request_prunes_old_rows_but_keeps_editor_days() {
    let state = AppState::new(db::open(":memory:").unwrap(), true);
    let app = router(state.clone());
    let token = signup_token(&app, "luke").await;
    let old_ms = (now() - 60 * 86_400) * 1000;
    {
        let conn = db::lock(&state.conn);
        conn.execute(
            "INSERT INTO heartbeats VALUES (1, ?1, 'old', 'coding', 0)",
            [old_ms],
        )
        .unwrap();
        // The editor time the old heartbeat earned on its day.
        conn.execute(
            "INSERT INTO editor_days VALUES (1, 'old', ?1, 600)",
            [ember_core::utc_date(old_ms / 1000)],
        )
        .unwrap();
    }
    let (code, _) = post_hb(&app, HB, Some(&basic(&token)), beat(0.0, "game")).await;
    assert_eq!(code, StatusCode::ACCEPTED);
    let conn = db::lock(&state.conn);
    let count = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(
        count("SELECT COUNT(*) FROM heartbeats WHERE project = 'old'"),
        0
    );
    assert_eq!(
        count("SELECT COUNT(*) FROM heartbeats WHERE project = 'game'"),
        1
    );
    // Saving a heartbeat re-counts the day of the one before it, so the
    // number can change, but the day must stay.
    assert_eq!(
        count("SELECT COUNT(*) FROM editor_days WHERE project = 'old'"),
        1
    );
}

/// Sync one row on `date` (and an offset, when given).
async fn sync_day(
    app: &Router,
    token: &str,
    date: &str,
    project: &str,
    secs: i64,
    zone: Option<(i32, i64)>,
) -> StatusCode {
    let mut row = day(project, secs);
    row["date"] = json!(date);
    let mut body = json!({"ledger_entries": 1, "ledger_head": HEAD, "days": [row]});
    if let Some((minutes, from)) = zone {
        body["utc_offset_minutes"] = json!(minutes);
        body["window_from"] = json!(from);
    }
    call(app, "POST", "/api/sync", Some(token), body).await.0
}

async fn profile(app: &Router, name: &str) -> serde_json::Value {
    let (_, body) = call(
        app,
        "GET",
        &format!("/api/users/{name}?days=3"),
        None,
        json!(null),
    )
    .await;
    serde_json::from_str(&body).unwrap()
}

#[tokio::test]
async fn the_last_seven_days_are_the_seven_the_chart_draws() {
    let (app, conn) = app_and_conn();
    let token = signup_token(&app, "luke").await;
    db::lock(&conn)
        .execute(
            "UPDATE users SET created_at = ?1",
            rusqlite::params![now() - 20 * 86_400],
        )
        .unwrap();
    let hour_on = |days_ago: i64| {
        let mut row = day("game", 3_600);
        row["date"] = json!(ember_core::utc_date(now() - days_ago * 86_400));
        row
    };
    // An hour on each of the last ten days.
    let rows: Vec<_> = (0..10).map(hour_on).collect();
    let body = json!({"ledger_entries": 1, "ledger_head": HEAD, "days": rows});
    let (code, body) = call(&app, "POST", "/api/sync", Some(&token), body).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    let (_, html) = call(&app, "GET", "/u/luke", None, json!(null)).await;
    assert!(
        html.contains("<strong>7h 00m</strong> in the last 7 days"),
        "{html}"
    );
    for days in [1, 7, 9] {
        let uri = format!("/api/users/luke?days={days}");
        let (_, body) = call(&app, "GET", &uri, None, json!(null)).await;
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["total_credited_secs"], days * 3_600, "{days} days");
        let uri = format!("/api/users/luke/projects/game?days={days}");
        let (_, body) = call(&app, "GET", &uri, None, json!(null)).await;
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["daily"].as_array().unwrap().len() as i64, days);
    }
}

#[test]
fn local_days_at_the_edges_of_the_world() {
    let ts = 1_796_360_508; // 2026-12-04 05:01 UTC
    assert_eq!(local_date(ts, 0), "2026-12-04");
    assert_eq!(local_date(ts, 14 * 60), "2026-12-04"); // 19:01 there
    assert_eq!(local_date(ts, -12 * 60), "2026-12-03"); // 17:01 the day before
    let (from, to) = local_day_ms(ts, 14 * 60);
    assert_eq!(to - from, 86_400_000);
    assert_eq!(from / 1000, 1_796_342_400 - 14 * 3600); // 00:00 at +14:00
    let (from, _) = local_day_ms(ts, -12 * 60);
    assert_eq!(from / 1000, 1_796_256_000 + 12 * 3600); // 00:00 on the 3rd at -12:00
    assert_eq!(zone_label(0), "UTC");
    assert_eq!(zone_label(840), "UTC+14");
    assert_eq!(zone_label(-720), "UTC-12");
    assert_eq!(zone_label(330), "UTC+5:30");
    assert_eq!(zone_label(-210), "UTC-3:30");
}

#[tokio::test]
async fn today_is_the_users_own_day() {
    let app = app();
    let utc_today = ember_core::utc_date(now());
    let mut differing = 0;
    for (name, minutes) in [("kiri", 840), ("baker", -720), ("plain", 0)] {
        let token = signup_token(&app, name).await;
        let local = local_date(now(), minutes);
        // A row for the user's own today counts as today. A row for UTC's
        // today only does when the two days are the same day.
        assert_eq!(
            sync_day(&app, &token, &local, "game", 600, Some((minutes, 0))).await,
            StatusCode::OK
        );
        let v = profile(&app, name).await;
        assert_eq!(v["utc_offset_minutes"], minutes);
        assert_eq!(v["today_credited_secs"], 600, "{name}");
        if local != utc_today {
            differing += 1;
        }
    }
    // +14 and -12 are 26 hours apart: at least one is on another date than UTC.
    assert!(differing >= 1);
}

#[tokio::test]
async fn without_an_offset_today_is_utc() {
    let app = app();
    let token = signup_token(&app, "old").await;
    // An older client sends no offset at all.
    assert_eq!(
        sync_day(&app, &token, &today(), "game", 600, None).await,
        StatusCode::OK
    );
    let v = profile(&app, "old").await;
    assert_eq!(v["utc_offset_minutes"], 0);
    assert_eq!(v["today_credited_secs"], 600);
    let (_, html) = call(&app, "GET", "/u/old", None, json!(null)).await;
    assert!(html.contains("today (UTC)"), "{html}");
}

#[tokio::test]
async fn offsets_outside_the_real_range_are_refused() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    for bad in [841, -721, 5000] {
        let code = sync_day(&app, &token, &today(), "game", 60, Some((bad, 0))).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{bad}");
    }
    for ok in [840, -720] {
        let local = local_date(now(), ok);
        let code = sync_day(&app, &token, &local, "game", 60, Some((ok, 0))).await;
        assert_eq!(code, StatusCode::OK, "{ok}");
    }
}

#[tokio::test]
async fn project_page_and_html_use_the_users_day() {
    let app = app();
    let token = signup_token(&app, "kiri").await;
    let local = local_date(now(), 840);
    sync_day(&app, &token, &local, "game", 900, Some((840, 0))).await;
    let (code, body) = call(
        &app,
        "GET",
        "/api/users/kiri/projects/game",
        None,
        json!(null),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["today_credited_secs"], 900);
    assert_eq!(v["utc_offset_minutes"], 840);
    let (_, html) = call(&app, "GET", "/u/kiri/game", None, json!(null)).await;
    assert!(html.contains("today (UTC+14)"), "{html}");
    let (_, html) = call(&app, "GET", "/u/kiri", None, json!(null)).await;
    assert!(html.contains("today (UTC+14)"), "{html}");
}

#[tokio::test]
async fn statusbar_uses_the_users_day_for_both_kinds_of_time() {
    for minutes in [840, -720] {
        let state = AppState::new(db::open(":memory:").unwrap(), true);
        let app = router(state.clone());
        let token = signup_token(&app, "luke").await;
        let local = local_date(now(), minutes);
        sync_day(&app, &token, &local, "game", 3000, Some((minutes, 0))).await;
        {
            // Eleven heartbeats a minute apart, starting at the user's midnight.
            let mut conn = db::lock(&state.conn);
            let user = db::user_id(&conn, "luke").unwrap().unwrap();
            let start = local_day_ms(now(), minutes).0;
            let beats: Vec<_> = (0..=10)
                .map(|i| heartbeats::Beat {
                    time_ms: start + i * 60_000,
                    project: "game".into(),
                    category: "coding".into(),
                    is_write: false,
                })
                .collect();
            db::save_heartbeats(&mut conn, user, &beats).unwrap();
        }
        let (code, v) = get_bar(&app, BAR, Some(&basic(&token))).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(
            v["data"]["grand_total"],
            json!({"text": "50m AI-assisted \u{b7} 10m editor", "total_seconds": 3000}),
            "{minutes}"
        );
        assert_eq!(profile(&app, "luke").await["editor_today_secs"], 600);
    }
}

#[tokio::test]
async fn changing_offset_replaces_the_window_instead_of_doubling_it() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    // Old client: UTC days.
    assert_eq!(
        sync_day(&app, &token, &today(), "game", 600, None).await,
        StatusCode::OK
    );
    // New client at an offset whose date differs from UTC's.
    let minutes = if local_date(now(), 840) != today() {
        840
    } else {
        -720
    };
    let local = local_date(now(), minutes);
    assert_ne!(local, today());
    let from = (now() / 86_400) * 86_400 - 86_400;
    assert_eq!(
        sync_day(&app, &token, &local, "game", 600, Some((minutes, from))).await,
        StatusCode::OK
    );
    let v = profile(&app, "luke").await;
    assert_eq!(v["total_credited_secs"], 600, "same time, counted once");
    assert_eq!(v["today_credited_secs"], 600);
    // Same offset again: ordinary replace, nothing is deleted.
    assert_eq!(
        sync_day(&app, &token, &local, "other", 300, Some((minutes, from))).await,
        StatusCode::OK
    );
    assert_eq!(profile(&app, "luke").await["total_credited_secs"], 900);
}

#[tokio::test]
async fn a_username_in_any_case_finds_every_public_page() {
    let app = app();
    let token = signup_token(&app, "Luke").await; // stored as "luke"
    sync_day(&app, &token, &today(), "Game", 600, None).await;
    for page in [
        "/u/Luke",
        "/u/LUKE/Game",
        "/recap/Luke",
        "/api/users/Luke",
        "/api/users/Luke/stats",
        "/api/users/Luke/blocks",
        "/api/users/Luke/live",
        "/api/users/Luke/projects/Game",
    ] {
        let req = Request::get(page).body(Body::empty()).unwrap();
        let code = app.clone().oneshot(req).await.unwrap().status();
        assert_eq!(code, StatusCode::OK, "{page}");
    }
    // The page shows and links the name as it is stored.
    let (_, html) = call(&app, "GET", "/u/Luke", None, json!(null)).await;
    assert!(html.contains("/u/luke/Game"), "{html}");
    // A project's name keeps its case: "game" is another project.
    let (code, _) = call(&app, "GET", "/u/luke/game", None, json!(null)).await;
    let (nope, _) = call(&app, "GET", "/u/luke/nothing", None, json!(null)).await;
    assert_eq!(code, nope);
}

// ---- RT-09: day rows are the client's word ----

fn limits(offset_minutes: i32, created_ago: i64) -> DayLimits {
    DayLimits {
        offset_minutes,
        created: now() - created_ago,
        now: now(),
    }
}

#[test]
fn a_date_holds_only_the_time_that_has_passed() {
    // The test clock reads 13:30 UTC.
    let l = limits(0, 0);
    assert_eq!(l.allowed(&today()), 13 * 3600 + 1800 + SLACK);
    // Yesterday: only from one day before the account existed (13:30).
    let yesterday = ember_core::utc_date(now() - 86_400);
    assert_eq!(l.allowed(&yesterday), 86_400 - (13 * 3600 + 1800));
    // Older days and tomorrow hold nothing.
    assert_eq!(l.allowed(&ember_core::utc_date(now() - 2 * 86_400)), 0);
    assert_eq!(l.allowed(&ember_core::utc_date(now() + 86_400)), 0);
    // An older account has whole past days.
    assert_eq!(limits(0, 30 * 86_400).allowed(&yesterday), 86_400);
    // At +14:00 it is 03:30 the next morning; the date is the UTC tomorrow.
    let east = limits(840, 0);
    let tomorrow = ember_core::utc_date(now() + 86_400);
    assert_eq!(east.latest_date(), tomorrow);
    assert_eq!(east.allowed(&tomorrow), 3 * 3600 + 1800 + SLACK);
    // At -12:00 it is 01:30 on the same date, and UTC's tomorrow is refused.
    let west = limits(-720, 0);
    assert_eq!(west.latest_date(), today());
    assert_eq!(west.allowed(&today()), 3600 + 1800 + SLACK);
}

#[tokio::test]
async fn a_fresh_account_cannot_store_more_than_a_day_in_one_request() {
    let app = app();
    let token = signup_token(&app, "mallory").await;
    let date = |back: i64| ember_core::utc_date(now() - back * 86_400);
    let row = |back: i64, secs: i64| {
        let mut r = day("p", secs);
        r["date"] = json!(date(back));
        r
    };
    let send =
        |days: serde_json::Value| json!({"ledger_entries": 1, "ledger_head": HEAD, "days": days});
    // 24 h on each of three days: refused.
    let (code, _) = call(
        &app,
        "POST",
        "/api/sync",
        Some(&token),
        send(json!([row(2, 86_400), row(1, 86_400), row(0, 86_400)])),
    )
    .await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    // One second more than today holds: refused. Exactly what it holds: fine.
    let today_max = 13 * 3600 + 1800 + SLACK;
    let (code, _) = call(
        &app,
        "POST",
        "/api/sync",
        Some(&token),
        send(json!([row(0, today_max + 1)])),
    )
    .await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    let yesterday_max = 86_400 - (13 * 3600 + 1800);
    let (code, body) = call(
        &app,
        "POST",
        "/api/sync",
        Some(&token),
        send(json!([row(0, today_max), row(1, yesterday_max)])),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{body}");
    let (_, body) = call(&app, "GET", "/api/users/mallory?days=3", None, json!(null)).await;
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    // Together that is a day and five minutes of slack, never 72 h.
    assert_eq!(v["total_credited_secs"], today_max + yesterday_max);
    assert!(today_max + yesterday_max <= 86_400 + SLACK);
    // A second project (a second computer) can overlap, but nothing past
    // twice the time that has passed: a date is never more than two devices'
    // worth.
    let mut other = day("q", today_max);
    other["date"] = json!(today());
    let (code, _) = call(
        &app,
        "POST",
        "/api/sync",
        Some(&token),
        send(json!([other])),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    let mut third = day("r", 1);
    third["date"] = json!(today());
    let (code, _) = call(
        &app,
        "POST",
        "/api/sync",
        Some(&token),
        send(json!([third])),
    )
    .await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn tomorrow_is_only_allowed_where_it_is_tomorrow() {
    let app = app();
    let tomorrow = ember_core::utc_date(now() + 86_400);
    for (name, minutes, ok) in [
        ("utc", 0, false),
        ("baker", -720, false),
        ("kiri", 840, true),
    ] {
        let token = signup_token(&app, name).await;
        let mut row = day("p", 60);
        row["date"] = json!(tomorrow);
        let (code, body) = call(
            &app,
            "POST",
            "/api/sync",
            Some(&token),
            json!({"ledger_entries": 1, "ledger_head": HEAD, "utc_offset_minutes": minutes,
                   "days": [row]}),
        )
        .await;
        let want = if ok {
            StatusCode::OK
        } else {
            StatusCode::BAD_REQUEST
        };
        assert_eq!(code, want, "{name}: {body}");
    }
}

#[tokio::test]
async fn a_receipt_window_before_the_account_existed_is_refused() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let (mut r, _) = receipt_json();
    r["from"] = json!(now() - 3 * 86_400);
    r["to"] = json!(now() - 2 * 86_400);
    let (code, body) = call(&app, "POST", "/api/submissions", Some(&token), r).await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("before this account existed"), "{body}");
}

/// An honest user with two computers, each with its own log and project:
/// both can sync a busy day without being refused, and neither's log is
/// treated as a copy of the other's (their chains share no hashes).
#[tokio::test]
async fn two_computers_with_their_own_logs_are_not_refused() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    // Laptop: 11 h so far today, in project `laptop`.
    let (code, body) = call(
        &app,
        "POST",
        "/api/sync",
        Some(&token),
        json!({"ledger_entries": 50, "ledger_head": HEAD, "days": [day("laptop", 40_000)]}),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{body}");
    // Desktop (a different log, a different head), working in parallel.
    let other = "1".repeat(64);
    let (code, body) = call(
        &app,
        "POST",
        "/api/sync",
        Some(&token),
        json!({"ledger_entries": 60, "ledger_head": other, "days": [day("desktop", 30_000)]}),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{body}");
    // Together they pass the time that has passed (13.5 h), but not twice it.
    let (_, body) = call(&app, "GET", "/api/users/luke?days=3", None, json!(null)).await;
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["total_credited_secs"], 70_000);
}

// ---- per-device sync ----

/// A log of `n` human edits a minute apart from `base`, made by `tool`
/// (so two computers' logs share times but not hashes).
fn edits_log(base: i64, n: i64, tool: &str) -> Vec<ember_core::Entry> {
    use ember_core::{Entry, Event, EventKind};
    let mut ledger: Vec<Entry> = Vec::new();
    let mut ts = base;
    for i in 0..n {
        // 60 to 119 seconds apart, not evenly (even gaps look scripted).
        ts += if i == 0 { 0 } else { 60 + (i * 37) % 60 };
        let e = Event {
            session: None,
            ts,
            project: "game".into(),
            tool: tool.into(),
            kind: EventKind::HumanEdit,
            // Real edits differ in size (identical diffstats are flagged).
            diff: Some(ember_core::event::DiffStat {
                added: 1 + (i as u32 * 7) % 9,
                removed: (i as u32 * 3) % 5,
                bytes: 80 + i as u64 * 13 + (i as u64 * 5) % 11,
                files: 0,
                secs: 0,
            }),
        };
        let next = Entry::next(ledger.last(), e);
        ledger.push(next);
    }
    ledger
}

async fn sync_device(
    app: &Router,
    token: &str,
    device: Option<&str>,
    ledger: &[ember_core::Entry],
    days: Vec<serde_json::Value>,
) -> (StatusCode, String) {
    let mut body = json!({
        "ledger_entries": ledger.len(),
        "ledger_head": ledger.last().unwrap().hash,
        "days": days,
    });
    if let Some(d) = device {
        body["device"] = json!(d);
    }
    call(app, "POST", "/api/sync", Some(token), body).await
}

#[tokio::test]
async fn a_shorter_log_from_a_second_computer_is_accepted() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let base = now() - 7_200;
    let long = edits_log(base, 20, "laptop-tool");
    let short = edits_log(base, 5, "desktop-tool");
    let (code, body) = sync_device(&app, &token, Some("laptop"), &long, vec![]).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    // Fewer entries than the laptop has, but it is another computer.
    let (code, body) = sync_device(&app, &token, Some("desktop"), &short, vec![]).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    // Each computer's own log still can't shrink.
    let (code, _) = sync_device(&app, &token, Some("laptop"), &long[..10], vec![]).await;
    assert_eq!(code, StatusCode::CONFLICT);
    let (code, _) = sync_device(&app, &token, Some("desktop"), &short[..2], vec![]).await;
    assert_eq!(code, StatusCode::CONFLICT);
    // And each can grow.
    let (code, body) = sync_device(
        &app,
        &token,
        Some("desktop"),
        &edits_log(base, 8, "desktop-tool"),
        vec![],
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn each_computer_replaces_only_its_own_day_rows() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let base = now() - 7_200;
    let a = edits_log(base, 3, "a");
    let b = edits_log(base, 4, "b");
    sync_device(&app, &token, Some("a"), &a, vec![day("game", 600)]).await;
    sync_device(&app, &token, Some("b"), &b, vec![day("game", 900)]).await;
    let (_, body) = call(&app, "GET", "/api/users/luke?days=3", None, json!(null)).await;
    assert_eq!(reply(&body)["total_credited_secs"], 1_500, "{body}");
    // Computer `a` syncs again with a new total: only its share changes.
    let a2 = edits_log(base, 6, "a");
    let (code, body) = sync_device(&app, &token, Some("a"), &a2, vec![day("game", 700)]).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    let (_, body) = call(&app, "GET", "/api/users/luke?days=3", None, json!(null)).await;
    assert_eq!(reply(&body)["total_credited_secs"], 1_600, "{body}");
}

/// The same half hour worked on two computers (say a remote session
/// open on both) counts as 30 minutes, not 60.
#[tokio::test]
async fn the_same_half_hour_on_two_computers_counts_once() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let base = now() - 7_200;
    let laptop = edits_log(base, 21, "laptop-tool");
    let desktop = edits_log(base, 21, "desktop-tool");
    assert_ne!(laptop[0].hash, desktop[0].hash);

    let mut verified = Vec::new();
    for (device, ledger) in [("laptop", &laptop), ("desktop", &desktop)] {
        let (code, body) = sync_device(&app, &token, Some(device), ledger, vec![]).await;
        assert_eq!(code, StatusCode::OK, "{body}");
        let mut r = receipt::build(ledger, "game", base, base + 3_000, vec![]);
        r.device = device.to_string();
        let seal: receipt::Seal = serde_json::from_value(reply(&body)["seal"].clone()).unwrap();
        r.attach_seals(&[seal]);
        let (code, text) = call(
            &app,
            "POST",
            "/api/submissions",
            Some(&token),
            serde_json::to_value(&r).unwrap(),
        )
        .await;
        assert_eq!(code, StatusCode::CREATED, "{text}");
        assert!(
            !reply(&text)["review"]["flags"]
                .to_string()
                .contains("Held out"),
            "an honest receipt is not held: {text}"
        );
        assert!(
            reply(&text)["review"]["notes"]
                .to_string()
                .contains("overlap")
                == (device == "desktop")
        );
        assert!(!reply(&text)["review"]["flags"]
            .to_string()
            .contains("overlap"));
        let (_, profile) = call(&app, "GET", "/api/users/luke", None, json!(null)).await;
        verified.push(reply(&profile)["verified_secs"].as_i64().unwrap());
    }
    let alone = receipt::build(&laptop, "game", base, base + 3_000, vec![]).claimed_secs;
    assert!(
        (1_500..=2_100).contains(&alone),
        "about 30 minutes: {alone}"
    );
    assert_eq!(verified[0], alone, "the first computer counts in full");
    assert_eq!(
        verified[1], alone,
        "the second adds nothing for the same time"
    );
}

#[tokio::test]
async fn a_client_with_no_device_is_the_default_device() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let base = now() - 7_200;
    let log = edits_log(base, 10, "t");
    // An old client sends no device; naming "default" is the same computer.
    let (code, body) = sync_device(&app, &token, None, &log, vec![]).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    let (code, _) = sync_device(&app, &token, Some("default"), &log[..5], vec![]).await;
    assert_eq!(
        code,
        StatusCode::CONFLICT,
        "same device, so it can't shrink"
    );
    let (code, _) = sync_device(&app, &token, Some(""), &log[..5], vec![]).await;
    assert_eq!(code, StatusCode::CONFLICT, "an empty id is the default too");
    let (_, body) = call(&app, "GET", "/api/devices", Some(&token), json!(null)).await;
    let list = reply(&body)["devices"].as_array().unwrap().clone();
    assert_eq!(list.len(), 1, "{body}");
    assert_eq!(list[0]["device"], "default");
    assert_eq!(list[0]["entries"], 10);
}

#[tokio::test]
async fn device_ids_must_be_plain_words() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let log = edits_log(now() - 7_200, 3, "t");
    for bad in ["a b", "x/y", "<b>", &"z".repeat(65), "é"] {
        let (code, _) = sync_device(&app, &token, Some(bad), &log, vec![]).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{bad}");
    }
    let (code, body) = sync_device(&app, &token, Some(&"z".repeat(64)), &log, vec![]).await;
    assert_eq!(code, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn device_ids_are_private_and_in_the_export() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let other = signup_token(&app, "sam").await;
    let id = "0123456789abcdef0123456789abcdef";
    let log = edits_log(now() - 7_200, 4, "t");
    let (code, body) = sync_device(&app, &token, Some(id), &log, vec![day("game", 600)]).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    assert!(!body.contains(id), "the sync reply doesn't echo it");

    // Nothing public shows it.
    for uri in [
        "/api/users/luke",
        "/api/users/luke/projects/game",
        "/api/users/luke/blocks",
        "/u/luke",
        "/u/luke/game",
        "/leaderboard",
        "/api/users",
    ] {
        let (_, text) = call(&app, "GET", uri, None, json!(null)).await;
        assert!(!text.contains(id), "{uri} shows a device id");
    }
    // The list needs the account's own token.
    let (code, _) = call(&app, "GET", "/api/devices", None, json!(null)).await;
    assert_eq!(code, StatusCode::UNAUTHORIZED);
    let (_, text) = call(&app, "GET", "/api/devices", Some(&other), json!(null)).await;
    assert!(!text.contains(id), "another account can't see it");
    let (code, text) = call(&app, "GET", "/api/devices", Some(&token), json!(null)).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(reply(&text)["devices"][0]["device"], id);

    // The account export has it, for the owner only.
    let (_, text) = call(&app, "GET", "/api/me/export", Some(&token), json!(null)).await;
    assert!(text.contains(id), "export lists the device");
    let v = reply(&text);
    assert_eq!(v["syncs"][0]["device"], id);
    assert_eq!(v["devices"][0]["device"], id);
    let (_, text) = call(&app, "GET", "/api/me/export", Some(&other), json!(null)).await;
    assert!(!text.contains(id));
}

// ---- device limits ----

fn app_with_cap(cap: i64) -> Router {
    router(AppState::new(db::open(":memory:").unwrap(), true).with_max_devices(cap))
}

#[tokio::test]
async fn the_default_cap_is_ten_computers() {
    assert_eq!(DEFAULT_MAX_DEVICES, 10);
    let app = app();
    let token = signup_token(&app, "luke").await;
    let base = now() - 7_200;
    for i in 0..10 {
        let log = edits_log(base, 3, &format!("t{i}"));
        let (code, body) = sync_device(&app, &token, Some(&format!("pc{i}")), &log, vec![]).await;
        assert_eq!(code, StatusCode::OK, "pc{i}: {body}");
    }
    // An 11th is refused, clearly.
    let log = edits_log(base, 3, "t10");
    let (code, body) = sync_device(&app, &token, Some("pc10"), &log, vec![]).await;
    assert_eq!(code, StatusCode::CONFLICT, "{body}");
    assert!(
        body.contains("10 computers") && body.contains("ember devices remove"),
        "{body}"
    );
    // The ten already there keep syncing.
    let log = edits_log(base, 5, "t3");
    let (code, body) = sync_device(&app, &token, Some("pc3"), &log, vec![]).await;
    assert_eq!(code, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn the_cap_is_per_account_and_configurable() {
    let app = app_with_cap(2);
    let a = signup_token(&app, "luke").await;
    let b = signup_token(&app, "sam").await;
    let log = edits_log(now() - 7_200, 3, "t");
    for (token, dev) in [(&a, "x1"), (&a, "x2"), (&b, "y1"), (&b, "y2")] {
        let (code, body) = sync_device(&app, token, Some(dev), &log, vec![]).await;
        assert_eq!(code, StatusCode::OK, "{dev}: {body}");
    }
    let (code, body) = sync_device(&app, &a, Some("x3"), &log, vec![]).await;
    assert_eq!(code, StatusCode::CONFLICT, "{body}");
    assert!(body.contains("2 computers"), "{body}");
}

#[tokio::test]
async fn retiring_a_computer_frees_a_slot_and_keeps_its_time() {
    let app = app_with_cap(2);
    let token = signup_token(&app, "luke").await;
    let base = now() - 7_200;
    let (code, _) = sync_device(
        &app,
        &token,
        Some("laptop-1111"),
        &edits_log(base, 3, "a"),
        vec![day("game", 600)],
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    let (code, _) = sync_device(
        &app,
        &token,
        Some("desktop-2222"),
        &edits_log(base, 3, "b"),
        vec![day("game", 900)],
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    let (code, _) = sync_device(
        &app,
        &token,
        Some("third-3333"),
        &edits_log(base, 3, "c"),
        vec![],
    )
    .await;
    assert_eq!(code, StatusCode::CONFLICT);

    // Retire the laptop by a prefix.
    let (code, body) = call(
        &app,
        "DELETE",
        "/api/devices/lapt",
        Some(&token),
        json!(null),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{body}");
    assert_eq!(reply(&body)["retired"], "laptop-1111");
    let (_, body) = call(&app, "GET", "/api/devices", Some(&token), json!(null)).await;
    let list = reply(&body)["devices"].as_array().unwrap().clone();
    assert_eq!(list.len(), 1, "{body}");
    assert_eq!(list[0]["device"], "desktop-2222");

    // Its counted time is still there.
    let (_, body) = call(&app, "GET", "/api/users/luke?days=3", None, json!(null)).await;
    assert_eq!(reply(&body)["total_credited_secs"], 1_500, "{body}");
    // And the freed slot can be used.
    let (code, body) = sync_device(
        &app,
        &token,
        Some("third-3333"),
        &edits_log(base, 3, "c"),
        vec![day("game", 100)],
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{body}");
    let (_, body) = call(&app, "GET", "/api/users/luke?days=3", None, json!(null)).await;
    assert_eq!(reply(&body)["total_credited_secs"], 1_600, "{body}");
    // The export still shows the retired computer.
    let (_, text) = call(&app, "GET", "/api/me/export", Some(&token), json!(null)).await;
    assert!(text.contains("laptop-1111"));
}

#[tokio::test]
async fn a_retired_computer_that_syncs_again_needs_a_free_slot() {
    let app = app_with_cap(1);
    let token = signup_token(&app, "luke").await;
    let base = now() - 7_200;
    sync_device(
        &app,
        &token,
        Some("old-aaaa"),
        &edits_log(base, 3, "a"),
        vec![],
    )
    .await;
    let (code, _) = call(
        &app,
        "DELETE",
        "/api/devices/old-aaaa",
        Some(&token),
        json!(null),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    sync_device(
        &app,
        &token,
        Some("new-bbbb"),
        &edits_log(base, 3, "b"),
        vec![],
    )
    .await;
    // The slot is taken, so the old one can't come back.
    let (code, _) = sync_device(
        &app,
        &token,
        Some("old-aaaa"),
        &edits_log(base, 4, "a"),
        vec![],
    )
    .await;
    assert_eq!(code, StatusCode::CONFLICT);
    call(
        &app,
        "DELETE",
        "/api/devices/new-bbbb",
        Some(&token),
        json!(null),
    )
    .await;
    let (code, _) = sync_device(
        &app,
        &token,
        Some("old-aaaa"),
        &edits_log(base, 4, "a"),
        vec![],
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    let (_, body) = call(&app, "GET", "/api/devices", Some(&token), json!(null)).await;
    assert_eq!(reply(&body)["devices"][0]["device"], "old-aaaa");
}

#[tokio::test]
async fn retiring_needs_the_owner_a_real_prefix_and_one_match() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let other = signup_token(&app, "sam").await;
    let log = edits_log(now() - 7_200, 3, "t");
    sync_device(&app, &token, Some("abcd1111"), &log, vec![]).await;
    sync_device(&app, &token, Some("abcd2222"), &log, vec![]).await;
    let (code, _) = call(&app, "DELETE", "/api/devices/abcd1111", None, json!(null)).await;
    assert_eq!(code, StatusCode::UNAUTHORIZED);
    let (code, _) = call(
        &app,
        "DELETE",
        "/api/devices/abcd1111",
        Some(&other),
        json!(null),
    )
    .await;
    assert_eq!(code, StatusCode::NOT_FOUND, "another account's computer");
    let (code, _) = call(&app, "DELETE", "/api/devices/ab", Some(&token), json!(null)).await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "too short a prefix");
    let (code, body) = call(
        &app,
        "DELETE",
        "/api/devices/abcd",
        Some(&token),
        json!(null),
    )
    .await;
    assert_eq!(code, StatusCode::CONFLICT, "{body}");
    assert!(body.contains("2 computers start with that"), "{body}");
    let (code, _) = call(
        &app,
        "DELETE",
        "/api/devices/zzzz",
        Some(&token),
        json!(null),
    )
    .await;
    assert_eq!(code, StatusCode::NOT_FOUND);
    // Nothing was retired by the failures.
    let (_, body) = call(&app, "GET", "/api/devices", Some(&token), json!(null)).await;
    assert_eq!(reply(&body)["devices"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn healthz_answers() {
    let (code, body) = call(&app(), "GET", "/healthz", None, json!(null)).await;
    assert_eq!((code, body.as_str()), (StatusCode::OK, "ok"));
}

#[tokio::test]
async fn landing_page_links_to_source() {
    let (code, body) = call(&app(), "GET", "/", None, json!(null)).await;
    assert_eq!(code, StatusCode::OK);
    assert!(body.contains("https://github.com/ims-asb/ember"));
}

#[tokio::test]
async fn landing_page_has_the_sign_in_link() {
    let (code, body) = call(&app(), "GET", "/", None, json!(null)).await;
    assert_eq!(code, StatusCode::OK);
    // The marker in site/index.html must be swapped for the link, so a
    // rename of the marker can't silently drop sign-in from the home page.
    assert!(body.contains("<a href=\"/auth/login\">Sign in with Hack Club</a>"));
    assert!(!body.contains("<!--signin-->"));
    // Its relative asset paths resolve to routes this server has.
    assert!(body.contains("href=\"favicon.svg\""));
    assert!(body.contains("url(fonts/figtree-latin.woff2)"));
}

const ODD: &str = "my game <script>alert(1)</script> & co";

async fn synced_odd_project() -> (Router, String) {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let body = json!({"ledger_entries": 3, "ledger_head": HEAD, "days": [day(ODD, 1800), day("site", 600)]});
    let (code, text) = call(&app, "POST", "/api/sync", Some(&token), body).await;
    assert_eq!(code, StatusCode::OK, "{text}");
    (app, token)
}

async fn get_json(app: &Router, uri: &str) -> serde_json::Value {
    let (code, text) = call(app, "GET", uri, None, json!(null)).await;
    assert_eq!(code, StatusCode::OK, "{text}");
    serde_json::from_str(&text).unwrap()
}

#[tokio::test]
async fn project_page_json_and_html() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let body = json!({"ledger_entries": 3, "ledger_head": HEAD, "days": [day("game", 1800), day("site", 600)]});
    call(&app, "POST", "/api/sync", Some(&token), body).await;
    let (mut r, _) = receipt_json();
    r["claimed_secs"] = json!(r["claimed_secs"].as_i64().unwrap() + 7_200);
    let (code, text) = call(&app, "POST", "/api/submissions", Some(&token), r).await;
    assert_eq!(code, StatusCode::CREATED, "{text}");
    let id = serde_json::from_str::<serde_json::Value>(&text).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    let v = get_json(&app, "/api/users/luke/projects/game").await;
    assert_eq!(v["total_credited_secs"], 1800, "other projects stay out");
    assert_eq!(v["today_credited_secs"], 1800);
    assert_eq!(v["daily"].as_array().unwrap().len(), 1);
    assert_eq!(v["repo_url"], json!(null));
    assert_eq!(v["receipts"][0]["id"], id.as_str());
    assert!(
        v["receipts"][0]["claimed_secs"].as_i64() > v["receipts"][0]["supported_secs"].as_i64()
    );
    assert_eq!(v["verified_secs"], 0, "an inflated claim is not verified");

    let (code, html) = call(&app, "GET", "/u/luke/game", None, json!(null)).await;
    assert_eq!(code, StatusCode::OK);
    assert!(html.contains("<h1>game</h1>"));
    assert!(html.contains(&format!("href='/s/{id}'")));
    assert!(html.contains("Claimed") && html.contains("Log supports"));
    assert!(html.contains("id=today") && html.contains("id=synced"));
    assert!(html.contains("<svg"));
    assert!(html.contains("data-json='/api/users/luke/projects/game?days=30'"));
    assert!(html.contains("<noscript><meta http-equiv=refresh"));
    assert!(html.contains("setInterval") && html.contains("30000"));

    let (code, _) = call(&app, "GET", "/u/luke/nothing", None, json!(null)).await;
    assert_eq!(code, StatusCode::NOT_FOUND);
    let (code, _) = call(&app, "GET", "/u/nobody/game", None, json!(null)).await;
    assert_eq!(code, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn verified_time_is_counted_per_project() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let (r, ledger) = receipt_json();
    sync_ledger(&app, &token, &ledger).await;
    let (code, _) = call(&app, "POST", "/api/submissions", Some(&token), r).await;
    assert_eq!(code, StatusCode::CREATED);
    let mine = get_json(&app, "/api/users/luke").await["verified_secs"].clone();
    assert!(mine.as_i64().unwrap() > 0, "an honest receipt is verified");
    let v = get_json(&app, "/api/users/luke/projects/game").await;
    assert_eq!(v["verified_secs"], mine);
    assert_eq!(v["receipts"][0]["verified_secs"], mine);
}

#[tokio::test]
async fn project_names_with_spaces_and_html_are_safe() {
    let (app, _) = synced_odd_project().await;
    let enc = ember_core::encode(ODD);
    let (code, html) = call(&app, "GET", &format!("/u/luke/{enc}"), None, json!(null)).await;
    assert_eq!(code, StatusCode::OK, "{html}");
    assert!(!html.contains("<script>alert"), "name must be escaped");
    assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt; &amp; co"));
    assert!(html.contains(&format!(
        "data-json='/api/users/luke/projects/{enc}?days=30'"
    )));

    let v = get_json(&app, &format!("/api/users/luke/projects/{enc}")).await;
    assert_eq!(v["project"], ODD);

    // The profile links to it with an encoded address and an escaped name.
    let (_, profile) = call(&app, "GET", "/u/luke", None, json!(null)).await;
    assert!(profile.contains(&format!("<a href='/u/luke/{enc}'>")));
    assert!(!profile.contains("<script>alert"));
    assert!(profile.contains("<a href='/u/luke/site'>site</a>"));
}

#[tokio::test]
async fn linking_a_repo_needs_a_token_and_a_github_url() {
    let (app, token) = synced_odd_project().await;
    let enc = ember_core::encode(ODD);
    let uri = format!("/api/projects/{enc}");
    let json_uri = format!("/api/users/luke/projects/{enc}");
    let url = json!({"repo_url": "https://github.com/hackclub/ember"});
    let (code, _) = call(&app, "PUT", &uri, None, url.clone()).await;
    assert_eq!(code, StatusCode::UNAUTHORIZED);
    let (code, _) = call(&app, "PUT", &uri, Some("wrong"), url.clone()).await;
    assert_eq!(code, StatusCode::UNAUTHORIZED);

    for bad in [
        "https://gitlab.com/o/r",
        "http://github.com/o/r",
        "https://github.com/o/r?x=1",
        "https://github.com/o/r/tree/main",
        "https://github.com/o",
        "javascript:alert(1)",
        "https://github.com/o/r'onmouseover='x",
    ] {
        let (code, _) = call(&app, "PUT", &uri, Some(&token), json!({"repo_url": bad})).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{bad}");
    }
    let v = get_json(&app, &json_uri).await;
    assert_eq!(v["repo_url"], json!(null), "nothing was stored");

    let (code, text) = call(&app, "PUT", &uri, Some(&token), url).await;
    assert_eq!(code, StatusCode::OK, "{text}");
    let v = get_json(&app, &json_uri).await;
    assert_eq!(v["repo_url"], "https://github.com/hackclub/ember");
    let (_, html) = call(&app, "GET", &format!("/u/luke/{enc}"), None, json!(null)).await;
    assert!(html.contains("href='https://github.com/hackclub/ember'"));

    // Links are per user: someone else's project of the same name is untouched.
    let other = signup_token(&app, "ana").await;
    let body = json!({"ledger_entries": 1, "ledger_head": HEAD, "days": [day(ODD, 60)]});
    call(&app, "POST", "/api/sync", Some(&other), body).await;
    let v = get_json(&app, &format!("/api/users/ana/projects/{enc}")).await;
    assert_eq!(v["repo_url"], json!(null));
}

#[tokio::test]
async fn commits_link_to_the_repo_only_when_linked_and_hex() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let (mut r, _) = receipt_json();
    let good = "0123456789abcdef0123456789abcdef01234567";
    r["commits"] = json!([
        {"hash": good, "time": 1_100, "subject": "add jumping"},
        {"hash": "zz'><script>x</script>", "time": 1_200, "subject": "sneaky"},
    ]);
    let (_, text) = call(&app, "POST", "/api/submissions", Some(&token), r).await;
    let id = serde_json::from_str::<serde_json::Value>(&text).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    let (_, html) = call(&app, "GET", &format!("/s/{id}"), None, json!(null)).await;
    assert!(!html.contains("/commit/"), "no repo linked yet");
    assert!(html.contains("<code>01234567</code>"));

    let url = json!({"repo_url": "https://github.com/hackclub/ember"});
    let (code, _) = call(&app, "PUT", "/api/projects/game", Some(&token), url).await;
    assert_eq!(code, StatusCode::OK);
    let (_, html) = call(&app, "GET", &format!("/s/{id}"), None, json!(null)).await;
    assert!(html.contains(&format!(
        "<a href='https://github.com/hackclub/ember/commit/{good}' rel=noopener><code>01234567</code></a>"
    )));
    assert_eq!(
        html.matches("/commit/").count(),
        1,
        "non-hex hash is not linked"
    );
    assert!(!html.contains("<script>x"));
    assert!(html.contains("href='/u/luke/game'"));
}

#[tokio::test]
async fn rotating_a_token_replaces_it() {
    let app = app();
    let old = signup_token(&app, "luke").await;
    let (code, body) = call(&app, "POST", "/api/token/rotate", Some(&old), json!(null)).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    let new = serde_json::from_str::<serde_json::Value>(&body).unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(new.len(), 64);
    assert_ne!(new, old);

    let uri = "/api/projects/game/visibility";
    let body = json!({"private": true});
    let (code, _) = call(&app, "PUT", uri, Some(&old), body.clone()).await;
    assert_eq!(code, StatusCode::UNAUTHORIZED);
    let (code, _) = call(&app, "PUT", uri, Some(&new), body).await;
    assert_ne!(code, StatusCode::UNAUTHORIZED);
    // The old token can't rotate again, and only a hash is stored.
    let (code, _) = call(&app, "POST", "/api/token/rotate", Some(&old), json!(null)).await;
    assert_eq!(code, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn revoking_a_token_ends_it_for_good() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let (code, _) = call(
        &app,
        "DELETE",
        "/api/token?force=1",
        Some(&token),
        json!(null),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    for (method, uri) in [("DELETE", "/api/token"), ("POST", "/api/token/rotate")] {
        let (code, _) = call(&app, method, uri, Some(&token), json!(null)).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED, "{method} {uri}");
    }
    let uri = "/api/projects/game/visibility";
    let (code, _) = call(&app, "PUT", uri, Some(&token), json!({"private": true})).await;
    assert_eq!(code, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn token_routes_need_a_token_and_hold_only_hashes() {
    let state = AppState::new(db::open(":memory:").unwrap(), true);
    let conn = state.conn.clone();
    let app = router(state);
    for method in ["POST", "DELETE"] {
        let uri = if method == "POST" {
            "/api/token/rotate"
        } else {
            "/api/token"
        };
        let (code, _) = call(&app, method, uri, None, json!(null)).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);
        let (code, _) = call(&app, method, uri, Some("nope"), json!(null)).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);
    }
    let old = signup_token(&app, "luke").await;
    let (_, body) = call(&app, "POST", "/api/token/rotate", Some(&old), json!(null)).await;
    let new = serde_json::from_str::<serde_json::Value>(&body).unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();
    let stored: String = db::lock(&conn)
        .query_row("SELECT token_hash FROM users", [], |r| r.get(0))
        .unwrap();
    assert_eq!(stored, db::hash_token(&new));
    assert_ne!(stored, new);
    let (code, _) = call(
        &app,
        "DELETE",
        "/api/token?force=1",
        Some(&new),
        json!(null),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    let stored: String = db::lock(&conn)
        .query_row("SELECT token_hash FROM users", [], |r| r.get(0))
        .unwrap();
    assert!(stored.starts_with("revoked:"));
}

#[tokio::test]
async fn revoking_needs_force_unless_hack_club_can_sign_you_back_in() {
    let state = AppState::new(db::open(":memory:").unwrap(), true);
    let conn = state.conn.clone();
    let app = router(state);
    let plain = signup_token(&app, "plain").await;
    db::create_hc_user(&db::lock(&conn), "hc", "hc-id-1", None, "hc-token", now()).unwrap();

    // Plain sign-up account: refused with a clear 409, token still works.
    let (code, body) = call(&app, "DELETE", "/api/token", Some(&plain), json!(null)).await;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(body.contains("locks you out for good") && body.contains("force=1"));
    let (code, _) = call(
        &app,
        "DELETE",
        "/api/token?force=0",
        Some(&plain),
        json!(null),
    )
    .await;
    assert_eq!(code, StatusCode::CONFLICT);
    let (code, _) = call(&app, "POST", "/api/token/rotate", Some(&plain), json!(null)).await;
    assert_eq!(code, StatusCode::OK, "rotate is always allowed");

    // Hack Club account: revoked without force.
    let (code, _) = call(&app, "DELETE", "/api/token", Some("hc-token"), json!(null)).await;
    assert_eq!(code, StatusCode::OK);
    let (code, _) = call(&app, "DELETE", "/api/token", Some("hc-token"), json!(null)).await;
    assert_eq!(code, StatusCode::UNAUTHORIZED);
}

#[test]
fn token_routes_use_the_signin_rate_limit() {
    assert_eq!(rates_for("/api/token/rotate").0, "signin");
    assert_eq!(rates_for("/api/token").0, "signin");
    assert!(rates_for("/api/token").2.is_none());
}

#[test]
fn new_routes_are_rate_limited() {
    assert_eq!(rates_for("/api/projects/game").0, "link");
    assert!(rates_for("/api/projects/game").2.is_some());
    assert_eq!(rates_for("/u/luke/game").0, "project");
    assert_eq!(rates_for("/api/users/luke/projects/game").0, "project");
    assert_eq!(rates_for("/u/luke").0, "read");
}

#[tokio::test]
async fn linking_is_throttled_per_account() {
    let (app, token) = synced_odd_project().await;
    let url = json!({"repo_url": "https://github.com/o/r"});
    let mut codes = Vec::new();
    for _ in 0..12 {
        let (code, _) = call(&app, "PUT", "/api/projects/x", Some(&token), url.clone()).await;
        codes.push(code);
    }
    assert_eq!(codes[0], StatusCode::OK);
    assert_eq!(codes[11], StatusCode::TOO_MANY_REQUESTS);
}

#[test]
fn dates_must_be_real_days() {
    assert!(valid_date("2026-02-28"));
    assert!(valid_date("2028-02-29"));
    for bad in [
        "2026-02-31",
        "2026-02-29",
        "0000-00-00",
        "2026-13-01",
        "2026-00-10",
        "2026-1-01",
        "2026-11-1x",
    ] {
        assert!(!valid_date(bad), "{bad}");
    }
}

#[tokio::test]
async fn fake_dates_and_huge_syncs_are_refused() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let mut fake = day("a", 60);
    fake["date"] = json!("2026-02-31");
    let (code, _) = call(
        &app,
        "POST",
        "/api/sync",
        Some(&token),
        json!({"ledger_entries": 1, "ledger_head": HEAD, "days": [fake]}),
    )
    .await;
    assert_eq!(code, StatusCode::BAD_REQUEST);

    let many = |n: usize| vec![day("a", 1); n];
    let (code, body) = call(
        &app,
        "POST",
        "/api/sync",
        Some(&token),
        json!({"ledger_entries": 1, "ledger_head": HEAD, "days": many(401)}),
    )
    .await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("too many rows"), "{body}");
    let limits = DayLimits {
        offset_minutes: 0,
        created: now(),
        now: now(),
    };
    assert!(check_rows(&[], &limits).is_ok());
}

async fn sync_rows(
    app: &Router,
    token: &str,
    days: Vec<serde_json::Value>,
) -> (StatusCode, String) {
    let body = json!({"ledger_entries": 1, "ledger_head": HEAD, "days": days});
    call(app, "POST", "/api/sync", Some(token), body).await
}

#[tokio::test]
async fn a_project_twice_in_one_day_cant_overflow_the_totals() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let joined = json!({"joined": true});
    let (code, body) = call(&app, "PUT", "/api/leaderboard/me", Some(&token), joined).await;
    assert_eq!(code, StatusCode::OK, "{body}");

    // The second row would wrap the day's sum around to a negative number
    // that passes the cap, then overwrite the first and be stored whole.
    let rows = vec![day("a", 60), day("a", i64::MAX - 30)];
    let (code, body) = sync_rows(&app, &token, rows).await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("twice"), "{body}");
    // A plain repeat is refused too: only one of the two could be stored.
    let (code, body) = sync_rows(&app, &token, vec![day("a", 60), day("a", 60)]).await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{body}");
    // A huge number for another project is refused, not added up.
    let rows = vec![day("a", 60), day("b", i64::MAX)];
    let (code, body) = sync_rows(&app, &token, rows).await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{body}");
    // Prompts are held to a day's worth too.
    let mut loud = day("a", 60);
    loud["prompts"] = json!(i64::MAX);
    let (code, body) = sync_rows(&app, &token, vec![loud]).await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("too many prompts"), "{body}");

    // Nothing was stored, and an honest sync and every board still work.
    let (code, body) = sync_rows(&app, &token, vec![day("a", 60), day("b", 120)]).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    for uri in [
        "/api/leaderboard",
        "/api/leaderboard?period=day",
        "/leaderboard",
        "/api/users/luke",
    ] {
        let (code, body) = call(&app, "GET", uri, None, json!(null)).await;
        assert_eq!(code, StatusCode::OK, "{uri}: {body}");
    }
    let (_, body) = call(&app, "GET", "/api/leaderboard", None, json!(null)).await;
    let v = reply(&body);
    assert_eq!(v["entries"][0]["username"], "luke", "{body}");
    assert_eq!(v["entries"][0]["credited_secs"], 180, "{body}");
}

#[test]
fn day_rows_are_bounded_before_they_are_summed() {
    let limits = DayLimits {
        offset_minutes: 0,
        created: now() - 10 * 86_400,
        now: now(),
    };
    let row = |project: &str, secs: i64| DayRow {
        date: ember_core::utc_date(now()),
        project: project.into(),
        credited_secs: secs,
        inferred_secs: 0,
        agent_alone_secs: 0,
        prompts: 0,
        generic_prompts: 0,
    };
    assert!(check_rows(&[row("a", 60), row("b", 60)], &limits).is_ok());
    for rows in [
        vec![row("a", 60), row("a", i64::MAX - 30)],
        vec![row("a", 60), row("b", i64::MAX)],
        vec![row("a", i64::MAX), row("b", i64::MAX)],
    ] {
        assert!(check_rows(&rows, &limits).is_err());
    }
}

#[test]
fn a_poisoned_lock_is_recovered() {
    let state = AppState::new(db::open(":memory:").unwrap(), true);
    let conn = Arc::clone(&state.conn);
    let _ = std::thread::spawn(move || {
        let _guard = conn.lock().unwrap();
        panic!("poison it");
    })
    .join();
    assert!(state.conn.is_poisoned());
    let conn = db::lock(&state.conn);
    assert!(db::user_id(&conn, "nobody").unwrap().is_none());
}

#[tokio::test]
async fn a_poisoned_lock_doesnt_break_the_routes() {
    let state = AppState::new(db::open(":memory:").unwrap(), true);
    let conn = Arc::clone(&state.conn);
    let _ = std::thread::spawn(move || {
        let _guard = conn.lock().unwrap();
        panic!("poison it");
    })
    .join();
    let app = router(state);
    let (code, _) = call(
        &app,
        "POST",
        "/api/signup",
        None,
        json!({"username": "luke"}),
    )
    .await;
    assert_eq!(code, StatusCode::CREATED);
}

#[tokio::test]
async fn syncs_with_the_same_head_add_no_rows() {
    let state = AppState::new(db::open(":memory:").unwrap(), true);
    let conn = Arc::clone(&state.conn);
    let app = router(state);
    let token = signup_token(&app, "luke").await;
    let other = "a".repeat(64);
    let sync = |entries: i64, head: &str| json!({"ledger_entries": entries, "ledger_head": head, "days": [day("a", 60)]});
    for (entries, head) in [
        (5, HEAD),
        (5, HEAD),
        (5, HEAD),
        (6, other.as_str()),
        (6, other.as_str()),
    ] {
        let (code, body) = call(&app, "POST", "/api/sync", Some(&token), sync(entries, head)).await;
        assert_eq!(code, StatusCode::OK, "{body}");
    }
    let conn = db::lock(&conn);
    let user = db::user_id(&conn, "luke").unwrap().unwrap();
    let heads = db::sync_heads(&conn, user).unwrap();
    assert_eq!(heads.len(), 2, "one row per head");
    assert_eq!(
        heads.iter().map(|h| h.head.as_str()).collect::<Vec<_>>(),
        [HEAD, other.as_str()]
    );
    assert!(db::last_sync_at(&conn, user).unwrap().is_some());
}

async fn raw_get(app: &Router, uri: &str) -> axum::http::Response<Body> {
    let req = Request::builder().uri(uri).body(Body::empty()).unwrap();
    app.clone().oneshot(req).await.unwrap()
}

#[tokio::test]
async fn html_pages_get_security_headers_and_json_gets_nosniff() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    call(
        &app,
        "POST",
        "/api/sync",
        Some(&token),
        json!({"ledger_entries": 1, "ledger_head": HEAD, "days": [day("a", 60)]}),
    )
    .await;
    let res = raw_get(&app, "/u/luke").await;
    let h = res.headers();
    assert_eq!(h["x-content-type-options"], "nosniff");
    assert_eq!(h["x-frame-options"], "DENY");
    assert_eq!(h["referrer-policy"], "same-origin");
    assert_eq!(h["content-security-policy"], CSP);
    let csp = h["content-security-policy"].to_str().unwrap();
    assert!(csp.starts_with("default-src 'none'; style-src 'unsafe-inline'; img-src 'self'; font-src 'self'; script-src 'self' 'unsafe-inline'; connect-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'"), "{csp}");

    let res = raw_get(&app, "/api/users/luke").await;
    assert_eq!(res.headers()["x-content-type-options"], "nosniff");
    assert!(res.headers().get("content-security-policy").is_none());
    assert!(res.headers().get("x-frame-options").is_none());
    let res = raw_get(&app, "/healthz").await;
    assert_eq!(res.headers()["x-content-type-options"], "nosniff");
}

#[tokio::test]
async fn private_receipts_hide_name_commits_and_events() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let (r, _) = receipt_json();
    let project = r["project"].as_str().unwrap().to_string();
    let subjects: Vec<String> = r["commits"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["subject"].as_str().map(String::from))
        .collect();
    let (_, body) = call(&app, "POST", "/api/submissions", Some(&token), r).await;
    let id = reply(&body)["id"].as_str().unwrap().to_string();
    let uri = format!("/api/projects/{}/visibility", ember_core::encode(&project));
    let (code, _) = call(&app, "PUT", &uri, Some(&token), json!({"private": true})).await;
    assert!(code.is_success());

    let (_, body) = call(
        &app,
        "GET",
        &format!("/api/submissions/{id}"),
        None,
        json!(null),
    )
    .await;
    let j = reply(&body);
    assert_eq!(j["project"], PRIVATE_NAME);
    assert_eq!(j["private"], true);
    assert!(j["receipt"].is_null());
    assert!(!body.contains(&project), "{body}");
    let (_, html) = call(&app, "GET", &format!("/s/{id}"), None, json!(null)).await;
    assert!(!html.contains(&project));
    for s in &subjects {
        assert!(!html.contains(s.as_str()), "{s}");
        assert!(!body.contains(s.as_str()), "{s}");
    }
}

#[tokio::test]
async fn receipt_page_says_commits_are_unchecked() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let (r, _) = receipt_json();
    let (_, body) = call(&app, "POST", "/api/submissions", Some(&token), r).await;
    let id = serde_json::from_str::<serde_json::Value>(&body).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (_, html) = call(&app, "GET", &format!("/s/{id}"), None, json!(null)).await;
    assert!(html.contains("Commits (reported by the submitter, not checked)"));
    assert!(html.contains("can't see the repository"));
}

#[tokio::test]
async fn a_timelapse_summary_is_shown_as_unchecked_and_bad_ones_are_refused() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let (mut r, _) = receipt_json();
    let good = json!({"from": 100, "to": 700, "frames": 61, "active_secs": 600,
        "pauses": 0, "repeated": 3, "camera_frames": 0, "looks_frozen": false,
        "head": "a".repeat(64)});
    for (key, value) in [("head", json!("<script>")), ("active_secs", json!(9000))] {
        r["timelapse"] = good.clone();
        r["timelapse"][key] = value;
        let (code, body) = call(&app, "POST", "/api/submissions", Some(&token), r.clone()).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{body}");
    }
    r["timelapse"] = good;
    let (_, body) = call(&app, "POST", "/api/submissions", Some(&token), r).await;
    let id = serde_json::from_str::<serde_json::Value>(&body).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (_, html) = call(&app, "GET", &format!("/s/{id}"), None, json!(null)).await;
    assert!(html.contains("Kindle timelapse (reported by the submitter, not checked)"));
    assert!(html.contains("61 (0 with camera)"));
}

#[tokio::test]
async fn a_read_check_is_shown_as_unchecked_and_changes_nothing_else() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let (mut r, _) = receipt_json();
    for bad in [
        json!({"lines": 0, "seen": 0}),
        json!({"lines": 5, "seen": 6}),
        json!({"lines": 10_000_001, "seen": 0}),
    ] {
        r["read_check"] = bad;
        let (code, body) = call(&app, "POST", "/api/submissions", Some(&token), r.clone()).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{body}");
    }
    r["read_check"] = json!({"lines": 340, "seen": 12});
    let (code, body) = call(&app, "POST", "/api/submissions", Some(&token), r.clone()).await;
    assert!(code.is_success(), "{body}");
    let with: serde_json::Value = serde_json::from_str(&body).unwrap();
    let id = with["id"].as_str().unwrap();
    let (_, html) = call(&app, "GET", &format!("/s/{id}"), None, json!(null)).await;
    assert!(html.contains("Read check (reported by the submitter, not checked)"));
    assert!(html.contains("12 of 340 AI lines"), "{html}");

    // The same receipt without it, on a server of its own: same hours, same holds.
    let app = self::app();
    let token = signup_token(&app, "luke").await;
    r.as_object_mut().unwrap().remove("read_check");
    let (_, body) = call(&app, "POST", "/api/submissions", Some(&token), r).await;
    let without: serde_json::Value = serde_json::from_str(&body).unwrap();
    for key in ["claimed_secs", "verified_secs", "held", "review"] {
        assert_eq!(with[key], without[key], "{key}");
    }
    let id = without["id"].as_str().unwrap();
    let (_, html) = call(&app, "GET", &format!("/s/{id}"), None, json!(null)).await;
    assert!(!html.contains("Read check"));
}

#[tokio::test]
async fn terminal_tries_are_shown_as_unchecked_and_change_nothing_else() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let (mut r, _) = receipt_json();
    let stuck = json!({"what": "tests", "failed": 4, "mins": 38, "worked": true});
    for bad in [
        json!({"runs": 0, "failed": 0, "fixed": 0}),
        json!({"runs": 3, "failed": 4, "fixed": 1, "longest": stuck}),
        json!({"runs": 9, "failed": 3, "fixed": 1, "longest": stuck}),
        json!({"runs": 9, "failed": 5, "fixed": 0, "longest": stuck}),
        json!({"runs": 9, "failed": 5, "fixed": 1}),
    ] {
        r["tries"] = bad;
        let (code, body) = call(&app, "POST", "/api/submissions", Some(&token), r.clone()).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{body}");
    }
    r["tries"] = json!({"runs": 12, "failed": 5, "fixed": 2, "longest": stuck});
    let (code, body) = call(&app, "POST", "/api/submissions", Some(&token), r.clone()).await;
    assert!(code.is_success(), "{body}");
    let with: serde_json::Value = serde_json::from_str(&body).unwrap();
    let id = with["id"].as_str().unwrap();
    let (_, html) = call(&app, "GET", &format!("/s/{id}"), None, json!(null)).await;
    assert!(html.contains("Terminal tries (reported by the submitter, not checked)"));
    assert!(
        html.contains("12 runs in a terminal, 5 failed. Most in a row: tests failed 4 times over 38 min, then worked."),
        "{html}"
    );

    // The same receipt without them, on a server of its own: same hours, same holds.
    let app = self::app();
    let token = signup_token(&app, "luke").await;
    r.as_object_mut().unwrap().remove("tries");
    let (_, body) = call(&app, "POST", "/api/submissions", Some(&token), r).await;
    let without: serde_json::Value = serde_json::from_str(&body).unwrap();
    for key in ["claimed_secs", "verified_secs", "held", "review"] {
        assert_eq!(with[key], without[key], "{key}");
    }
    let id = without["id"].as_str().unwrap();
    let (_, html) = call(&app, "GET", &format!("/s/{id}"), None, json!(null)).await;
    assert!(!html.contains("Terminal tries"));
}

#[tokio::test]
async fn private_projects_are_hidden_but_counted() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    call(&app, "POST", "/api/sync", Some(&token),
        json!({"ledger_entries": 1, "ledger_head": HEAD, "days": [day("secret-game", 3600), day("site", 600)]})).await;

    // Needs a token, and a real body.
    let uri = "/api/projects/secret-game/visibility";
    let (code, _) = call(&app, "PUT", uri, None, json!({"private": true})).await;
    assert_eq!(code, StatusCode::UNAUTHORIZED);
    let (code, _) = call(&app, "PUT", uri, Some("nope"), json!({"private": true})).await;
    assert_eq!(code, StatusCode::UNAUTHORIZED);
    let (code, _) = call(&app, "PUT", uri, Some(&token), json!({"hidden": 1})).await;
    assert!(code.is_client_error());

    // Public by default.
    let (_, body) = call(&app, "GET", "/api/users/luke", None, json!(null)).await;
    assert!(body.contains("secret-game"));

    let (code, body) = call(&app, "PUT", uri, Some(&token), json!({"private": true})).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    let (_, body) = call(&app, "GET", "/api/users/luke", None, json!(null)).await;
    assert!(!body.contains("secret-game"), "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["projects"][0]["project"], "Private project");
    assert_eq!(v["projects"][0]["credited_secs"], 3600);
    assert_eq!(v["projects"][1]["project"], "site");
    assert_eq!(v["total_credited_secs"], 4200, "still counted");
    let (_, html) = call(&app, "GET", "/u/luke", None, json!(null)).await;
    assert!(!html.contains("secret-game"));
    assert!(html.contains("Private project"));

    // Other people's projects with the same name aren't affected.
    let other = signup_token(&app, "ann").await;
    call(
        &app,
        "POST",
        "/api/sync",
        Some(&other),
        json!({"ledger_entries": 1, "ledger_head": HEAD, "days": [day("secret-game", 60)]}),
    )
    .await;
    let (_, body) = call(&app, "GET", "/api/users/ann", None, json!(null)).await;
    assert!(body.contains("secret-game"));

    // And it can be turned back off.
    call(&app, "PUT", uri, Some(&token), json!({"private": false})).await;
    let (_, body) = call(&app, "GET", "/api/users/luke", None, json!(null)).await;
    assert!(body.contains("secret-game"));
}

#[test]
fn is_private_helper_works_per_user() {
    let conn = db::open(":memory:").unwrap();
    db::create_user(&conn, "luke", "t1", 0).unwrap();
    db::create_user(&conn, "ann", "t2", 0).unwrap();
    let (luke, ann) = (
        db::user_id(&conn, "luke").unwrap().unwrap(),
        db::user_id(&conn, "ann").unwrap().unwrap(),
    );
    assert!(!db::is_private(&conn, luke, "p").unwrap());
    db::set_private(&conn, luke, "p", true).unwrap();
    db::set_private(&conn, luke, "p", true).unwrap();
    assert!(db::is_private(&conn, luke, "p").unwrap());
    assert!(!db::is_private(&conn, ann, "p").unwrap());
    db::set_private(&conn, luke, "p", false).unwrap();
    assert!(!db::is_private(&conn, luke, "p").unwrap());
}

#[tokio::test]
async fn private_projects_have_no_public_page_json_or_link() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let body = json!({"ledger_entries": 1, "ledger_head": HEAD, "days": [day("secret-game", 3600), day("site", 600)]});
    call(&app, "POST", "/api/sync", Some(&token), body).await;
    let (mut r, _) = receipt_json();
    r["commits"] = json!([{"hash": "abc1234", "time": 1_100, "subject": "x"}]);
    let (_, text) = call(&app, "POST", "/api/submissions", Some(&token), r).await;
    let id = serde_json::from_str::<serde_json::Value>(&text).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let url = json!({"repo_url": "https://github.com/o/r"});
    // Public: the page works, and a repo can be linked.
    for p in ["secret-game", "game"] {
        let (code, _) = call(&app, "GET", &format!("/u/luke/{p}"), None, json!(null)).await;
        assert_eq!(code, StatusCode::OK, "{p}");
    }
    let (code, _) = call(&app, "PUT", "/api/projects/game", Some(&token), url.clone()).await;
    assert_eq!(code, StatusCode::OK);
    let (_, html) = call(&app, "GET", &format!("/s/{id}"), None, json!(null)).await;
    assert!(html.contains("/commit/abc1234"));

    for p in ["secret-game", "game"] {
        let uri = format!("/api/projects/{p}/visibility");
        call(&app, "PUT", &uri, Some(&token), json!({"private": true})).await;
    }
    for uri in [
        "/u/luke/secret-game",
        "/api/users/luke/projects/secret-game",
    ] {
        let (code, body) = call(&app, "GET", uri, None, json!(null)).await;
        assert_eq!(code, StatusCode::NOT_FOUND, "{uri}");
        assert!(!body.contains("3600") && !body.contains("1h"), "{uri}");
    }
    let (code, _) = call(&app, "PUT", "/api/projects/secret-game", Some(&token), url).await;
    assert_eq!(
        code,
        StatusCode::NOT_FOUND,
        "no linking on a private project"
    );

    // The profile shows no link to it, and the receipt page hides the
    // name, the project link and the commit links.
    let (_, html) = call(&app, "GET", "/u/luke", None, json!(null)).await;
    assert!(!html.contains("secret-game"));
    assert!(!html.contains("/u/luke/Private"), "nothing to link to");
    assert!(html.contains("Private project"));
    assert!(html.contains("<a href='/u/luke/site'>site</a>"));
    let (_, html) = call(&app, "GET", &format!("/s/{id}"), None, json!(null)).await;
    assert!(html.contains("<h1>Private project</h1>"), "{html}");
    assert!(!html.contains("/commit/") && !html.contains("/u/luke/game"));
    assert!(!html.contains("abc1234"), "commits are hidden too");
    assert!(html.contains("hidden: this is a private project"));

    // Public again: the page is back.
    let uri = "/api/projects/secret-game/visibility";
    call(&app, "PUT", uri, Some(&token), json!({"private": false})).await;
    let (code, _) = call(&app, "GET", "/u/luke/secret-game", None, json!(null)).await;
    assert_eq!(code, StatusCode::OK);
}

#[tokio::test]
async fn private_names_are_hidden_in_editor_projects() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let beats = json!([
        beat(0.0, "secret-editor"),
        beat(60.0, "secret-editor"),
        beat(120.0, "site")
    ]);
    let (code, _) = post_hb(&app, HB_BULK, Some(&basic(&token)), beats).await;
    assert_eq!(code, StatusCode::CREATED);
    let uri = "/api/projects/secret-editor/visibility";
    call(&app, "PUT", uri, Some(&token), json!({"private": true})).await;
    let (_, body) = call(&app, "GET", "/api/users/luke?days=3", None, json!(null)).await;
    assert!(!body.contains("secret-editor"), "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        v["editor_projects"][0],
        json!({"project": "Private project", "secs": 120})
    );
    assert_eq!(v["editor_secs"], 120, "still counted");
    let (_, html) = call(&app, "GET", "/u/luke?days=3", None, json!(null)).await;
    assert!(!html.contains("secret-editor"));
}

const EXT: &str = "/api/external/hackatime";

fn day_ago(n: i64) -> String {
    ember_core::utc_date(now() - n * 86_400)
}

fn ext_body(account: &str, from: &str, to: &str, rows: &[(&str, &str, i64)]) -> serde_json::Value {
    let days: Vec<_> = rows
        .iter()
        .map(|(d, p, s)| json!({"date": d, "project": p, "secs": s}))
        .collect();
    json!({"account": account, "from": from, "to": to, "days": days})
}

#[tokio::test]
async fn external_totals_show_labelled_and_change_no_total() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let before = profile(&app, "luke").await;
    let summaries = "/api/hackatime/v1/users/current/summaries?start=2026-01-01&end=2026-12-31";
    let (_, sum_before) = call(&app, "GET", summaries, Some(&token), json!(null)).await;
    let (d1, d2) = (day_ago(1), day_ago(0));
    let body = ext_body(
        "12345",
        &d1,
        &d2,
        &[(&d2, "game", 4800), (&d1, "site", 600)],
    );
    let (code, v) = call(&app, "PUT", EXT, Some(&token), body).await;
    assert_eq!(code, StatusCode::OK, "{v}");
    let after = profile(&app, "luke").await;
    let h = &after["external"]["hackatime"];
    assert_eq!(h["secs"], 5400);
    assert_eq!(h["reported_by"], "user's computer");
    assert_eq!(h["checked"], false);
    assert_eq!(h["projects"][0], json!({"project": "game", "secs": 4800}));
    assert_eq!(before["external"], json!({}));
    for k in [
        "total_credited_secs",
        "verified_secs",
        "today_credited_secs",
        "editor_secs",
    ] {
        assert_eq!(before[k], after[k], "{k}");
    }
    let (_, sum_after) = call(&app, "GET", summaries, Some(&token), json!(null)).await;
    assert_eq!(sum_before, sum_after, "the Hackatime-shaped API ignores it");
    let (_, html) = call(&app, "GET", "/u/luke?days=7", None, json!(null)).await;
    assert!(html.contains("From Hackatime") && html.contains("Not checked by Ember"));
}

#[tokio::test]
async fn external_window_replace_drops_old_rows() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let (d1, d2) = (day_ago(1), day_ago(0));
    let first = ext_body("1", &d1, &d2, &[(&d1, "game", 60), (&d1, "site", 60)]);
    call(&app, "PUT", EXT, Some(&token), first).await;
    let second = ext_body("1", &d1, &d2, &[(&d1, "game", 90)]);
    call(&app, "PUT", EXT, Some(&token), second).await;
    let p = profile(&app, "luke").await;
    assert_eq!(
        p["external"]["hackatime"]["projects"],
        json!([{"project": "game", "secs": 90}])
    );
}

#[tokio::test]
async fn external_refuses_bad_uploads() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let (d1, d2) = (day_ago(1), day_ago(0));
    let ok_row = [(d1.as_str(), "game", 60)];
    let many: Vec<(String, String, i64)> =
        (0..401).map(|i| (d1.clone(), format!("p{i}"), 1)).collect();
    let many_rows: Vec<_> = many
        .iter()
        .map(|(d, p, s)| (d.as_str(), p.as_str(), *s))
        .collect();
    let long = "x".repeat(101);
    let cases: Vec<(&str, serde_json::Value)> = vec![
        ("2019", ext_body("1", "2019-12-30", "2019-12-31", &[])),
        (
            "two days ahead",
            ext_body("1", &d2, &ember_core::utc_date(now() + 2 * 86_400), &[]),
        ),
        ("outside window", ext_body("1", &d2, &d2, &ok_row)),
        ("401 rows", ext_body("1", &d1, &d2, &many_rows)),
        (
            "101 byte project",
            ext_body("1", &d1, &d2, &[(&d1, &long, 1)]),
        ),
        ("negative", ext_body("1", &d1, &d2, &[(&d1, "g", -1)])),
        (
            "over a day",
            ext_body("1", &d1, &d2, &[(&d1, "a", 50_000), (&d1, "b", 40_000)]),
        ),
        ("367 days", ext_body("1", &day_ago(366), &d2, &[])),
        ("letters", ext_body("12a", &d1, &d2, &[])),
        ("from after to", ext_body("1", &d2, &d1, &[])),
    ];
    for (what, body) in cases {
        let (code, v) = call(&app, "PUT", EXT, Some(&token), body).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{what}: {v}");
    }
    let (code, _) = call(&app, "PUT", EXT, None, ext_body("1", &d1, &d2, &[])).await;
    assert_eq!(code, StatusCode::UNAUTHORIZED);
    assert_eq!(profile(&app, "luke").await["external"], json!({}));
}

#[tokio::test]
async fn external_second_account_is_refused_until_delete() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let (d1, d2) = (day_ago(1), day_ago(0));
    let rows = [(d1.as_str(), "game", 60)];
    let (code, _) = call(
        &app,
        "PUT",
        EXT,
        Some(&token),
        ext_body("1", &d1, &d2, &rows),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    let (code, _) = call(
        &app,
        "PUT",
        EXT,
        Some(&token),
        ext_body("2", &d1, &d2, &rows),
    )
    .await;
    assert_eq!(code, StatusCode::CONFLICT);
    let (code, v) = call(&app, "DELETE", EXT, Some(&token), json!(null)).await;
    assert_eq!(code, StatusCode::OK);
    assert!(v.contains("\"removed\":1"), "{v}");
    let (code, _) = call(&app, "DELETE", EXT, Some(&token), json!(null)).await;
    assert_eq!(code, StatusCode::OK, "also when there is nothing");
    let (code, _) = call(
        &app,
        "PUT",
        EXT,
        Some(&token),
        ext_body("2", &d1, &d2, &rows),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
}

#[tokio::test]
async fn external_private_names_are_hidden() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let (d1, d2) = (day_ago(1), day_ago(0));
    call(
        &app,
        "PUT",
        "/api/projects/secret-ht/visibility",
        Some(&token),
        json!({"private": true}),
    )
    .await;
    call(
        &app,
        "PUT",
        EXT,
        Some(&token),
        ext_body("1", &d1, &d2, &[(&d1, "secret-ht", 60)]),
    )
    .await;
    let (_, body) = call(&app, "GET", "/api/users/luke?days=7", None, json!(null)).await;
    assert!(!body.contains("secret-ht"), "{body}");
    assert!(body.contains("Private project"));
    let (_, html) = call(&app, "GET", "/u/luke?days=7", None, json!(null)).await;
    assert!(!html.contains("secret-ht"));
}

#[test]
fn external_routes_have_their_own_rate_class() {
    assert_eq!(rates_for(EXT).0, "external");
}

fn block(start: i64, end: i64, project: &str) -> serde_json::Value {
    json!({"start": start, "end": end, "project": project, "tool": "vscode", "kind": "human"})
}

async fn sync_blocks(
    app: &Router,
    token: &str,
    from: i64,
    blocks: Vec<serde_json::Value>,
) -> (StatusCode, String) {
    let body = json!({
        "ledger_entries": 1, "ledger_head": "a".repeat(64), "days": [],
        "blocks_from": from, "blocks": blocks,
    });
    call(app, "POST", "/api/sync", Some(token), body).await
}

#[tokio::test]
async fn review_core_a_long_agent_wait_makes_a_block_the_sync_refuses() {
    use ember_core::{Event, EventKind, PromptStats};
    let state = AppState::new(db::open(":memory:").unwrap(), true);
    let app = router(state.clone());
    let token = signup_token(&app, "luke").await;
    // An account that has existed for a week.
    db::lock(&state.conn)
        .execute("UPDATE users SET created_at = created_at - 7 * 86400", [])
        .unwrap();
    let t = now();
    // Prompt 26 h ago; the agent waits on a permission prompt overnight
    // and its turn ends (Stop) 10 minutes ago. Nothing else logged.
    let ev = |ts: i64, kind: EventKind| Event {
        ts,
        project: "game".into(),
        tool: "claude-code".into(),
        kind,
        diff: None,
        session: None,
    };
    let stats = PromptStats {
        chars: 60,
        words: 10,
        ..Default::default()
    };
    let events = vec![
        ev(t - 26 * 3_600, EventKind::Prompt(stats)),
        ev(t - 600, EventKind::AgentStop),
    ];
    let blocks = ember_core::blocks(&events, ember_core::Rules::default());
    assert_eq!(blocks.len(), 1);
    let longest = blocks.iter().map(|b| b.end - b.start).max().unwrap();
    eprintln!("core made a block of {longest} s");
    let blocks: Vec<serde_json::Value> = blocks
        .iter()
        .map(|b| serde_json::to_value(b).unwrap())
        .collect();
    let from = t - 2 * 86_400;
    let (code, body) = sync_blocks(&app, &token, from, blocks).await;
    assert_eq!(code, StatusCode::OK, "{body}");
}

async fn blocks_of(app: &Router, uri: &str) -> serde_json::Value {
    blocks_for(app, uri, None).await
}

async fn blocks_for(app: &Router, uri: &str, token: Option<&str>) -> serde_json::Value {
    let (code, body) = call(app, "GET", uri, token, json!({})).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    serde_json::from_str(&body).unwrap()
}

#[tokio::test]
async fn synced_blocks_are_public_and_a_resync_replaces_them() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let t = now();
    let from = t - 7_200;
    let first = vec![
        block(t - 3_000, t - 2_900, "web"),
        block(t - 2_000, t - 1_900, "web"),
    ];
    let (code, body) = sync_blocks(&app, &token, from, first).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    let got = blocks_for(&app, "/api/users/luke/blocks", Some(&token)).await;
    assert_eq!(got["blocks"].as_array().unwrap().len(), 2);
    assert_eq!(got["blocks"][0]["project"], "web");
    assert_eq!(got["blocks"][0]["kind"], "human");
    assert_eq!(got["blocks"][0]["tool"], "vscode");
    assert_eq!(got["truncated"], false);

    // The same window again, with one block moved: no duplicates.
    let second = vec![
        block(t - 3_000, t - 2_900, "web"),
        block(t - 1_000, t - 900, "web"),
    ];
    sync_blocks(&app, &token, from, second).await;
    let got = blocks_for(&app, "/api/users/luke/blocks", Some(&token)).await;
    let starts: Vec<i64> = got["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["start"].as_i64().unwrap())
        .collect();
    assert_eq!(starts, vec![t - 3_000, t - 1_000]);

    // An empty list clears the window.
    sync_blocks(&app, &token, from, vec![]).await;
    let got = blocks_for(&app, "/api/users/luke/blocks", Some(&token)).await;
    assert!(got["blocks"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn blocks_before_the_window_are_kept() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let t = now();
    sync_blocks(
        &app,
        &token,
        t - 10_000,
        vec![block(t - 9_000, t - 8_900, "old")],
    )
    .await;
    sync_blocks(
        &app,
        &token,
        t - 5_000,
        vec![block(t - 4_000, t - 3_900, "new")],
    )
    .await;
    let got = blocks_of(&app, "/api/users/luke/blocks").await;
    assert_eq!(got["blocks"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn old_clients_without_blocks_still_sync_and_keep_blocks() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let t = now();
    sync_blocks(
        &app,
        &token,
        t - 7_200,
        vec![block(t - 3_000, t - 2_900, "web")],
    )
    .await;
    let old = json!({"ledger_entries": 2, "ledger_head": "b".repeat(64), "days": []});
    let (code, body) = call(&app, "POST", "/api/sync", Some(&token), old).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    let got = blocks_of(&app, "/api/users/luke/blocks").await;
    assert_eq!(got["blocks"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn bad_blocks_are_refused_and_nothing_is_stored() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let t = now();
    let from = t - 7_200;
    sync_blocks(
        &app,
        &token,
        from,
        vec![block(t - 3_000, t - 2_900, "keep")],
    )
    .await;
    let overlap = vec![
        block(t - 2_000, t - 1_500, "a"),
        block(t - 1_600, t - 1_000, "b"),
    ];
    let future = vec![block(t, t + 7_200, "a")];
    let early = vec![block(from - 10, from + 10, "a")];
    let backwards = vec![block(t - 100, t - 200, "a")];
    for bad in [overlap, future, early, backwards] {
        let (code, body) = sync_blocks(&app, &token, from, bad).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{body}");
    }
    // blocks_from is needed, and no block can come from before the account
    // existed (one day of slack) or from more than 31 days back.
    let body = json!({"ledger_entries": 1, "ledger_head": "a".repeat(64), "days": [],
                      "blocks": [block(t - 100, t - 50, "a")]});
    let (code, _) = call(&app, "POST", "/api/sync", Some(&token), body).await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    let early = vec![block(t - 3 * 86_400, t - 3 * 86_400 + 60, "a")];
    let (code, body) = sync_blocks(&app, &token, t - 3 * 86_400, early).await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("too far back"), "{body}");
    let got = blocks_of(&app, "/api/users/luke/blocks").await;
    assert_eq!(
        got["blocks"].as_array().unwrap().len(),
        1,
        "earlier blocks survive"
    );
}

#[tokio::test]
async fn the_block_cap_and_a_big_request_body() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let t = now();
    let from = t - 80_000;
    let make = |n: i64| -> Vec<serde_json::Value> {
        (0..n)
            .map(|i| {
                block(
                    from + i * 10,
                    from + i * 10 + 5,
                    "a-fairly-long-project-name",
                )
            })
            .collect()
    };
    // 5000 blocks is more than the usual 256 KB body, and is accepted.
    let big = make(5000);
    assert!(json!(big).to_string().len() > 256 * 1024);
    let (code, body) = sync_blocks(&app, &token, from, big).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    let (code, body) = sync_blocks(&app, &token, from, make(5001)).await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("too many blocks"), "{body}");
    // A read returns at most 5000 rows, and says so when it cut some.
    let day = ember_core::utc_date(t);
    let (_, _) = sync_blocks(&app, &token, from, make(5000)).await;
    let uri = format!("/api/users/luke/blocks?from={day}&to={day}");
    let got = blocks_of(&app, &uri).await;
    assert!(got["blocks"].as_array().unwrap().len() <= 5000);
}

#[tokio::test]
async fn blocks_of_private_projects_show_the_generic_name() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let t = now();
    let blocks = vec![
        block(t - 3_000, t - 2_900, "secret"),
        block(t - 2_000, t - 1_900, "open"),
    ];
    sync_blocks(&app, &token, t - 7_200, blocks).await;
    let uri = "/api/projects/secret/visibility";
    call(&app, "PUT", uri, Some(&token), json!({"private": true})).await;
    let (code, text) = call(&app, "GET", "/api/users/luke/blocks", None, json!({})).await;
    assert_eq!(code, StatusCode::OK);
    assert!(!text.contains("secret"), "{text}");
    let got: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(got["blocks"][0]["project"], "Private project");
    assert_eq!(got["blocks"][1]["project"], "open");
    // Shown again once it is public.
    call(&app, "PUT", uri, Some(&token), json!({"private": false})).await;
    let got = blocks_of(&app, "/api/users/luke/blocks").await;
    assert_eq!(got["blocks"][0]["project"], "secret");
}

#[tokio::test]
async fn the_blocks_route_filters_by_day_and_refuses_bad_asks() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let t = now();
    sync_blocks(
        &app,
        &token,
        t - 7_200,
        vec![block(t - 3_000, t - 2_900, "web")],
    )
    .await;
    let day = ember_core::utc_date(t - 3_000);
    let uri = format!("/api/users/luke/blocks?from={day}&to={day}");
    assert_eq!(
        blocks_of(&app, &uri).await["blocks"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let other = ember_core::utc_date(t - 10 * 86_400);
    let uri = format!("/api/users/luke/blocks?from={other}&to={other}");
    assert!(blocks_of(&app, &uri).await["blocks"]
        .as_array()
        .unwrap()
        .is_empty());
    for bad in [
        "/api/users/luke/blocks?from=nope",
        "/api/users/luke/blocks?from=2026-12-02&to=2026-12-01",
        "/api/users/luke/blocks?from=2025-01-01&to=2026-12-01",
    ] {
        let (code, _) = call(&app, "GET", bad, None, json!({})).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{bad}");
    }
    let (code, _) = call(&app, "GET", "/api/users/nobody/blocks", None, json!({})).await;
    assert_eq!(code, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn each_user_has_their_own_blocks() {
    let app = app();
    let luke = signup_token(&app, "luke").await;
    let ann = signup_token(&app, "ann").await;
    let t = now();
    sync_blocks(
        &app,
        &luke,
        t - 7_200,
        vec![block(t - 3_000, t - 2_900, "web")],
    )
    .await;
    sync_blocks(&app, &ann, t - 7_200, vec![]).await;
    assert_eq!(
        blocks_of(&app, "/api/users/luke/blocks").await["blocks"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(blocks_of(&app, "/api/users/ann/blocks").await["blocks"]
        .as_array()
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn reading_blocks_stops_at_the_cap_and_says_so() {
    let state = AppState::new(db::open(":memory:").unwrap(), true);
    let app = router(state.clone());
    let token = signup_token(&app, "luke").await;
    let t = now();
    let rows: Vec<_> = (0..5001)
        .map(|i| crate::blocks::Checked {
            start: t - 80_000 + i * 10,
            end: t - 80_000 + i * 10 + 5,
            project: "p".into(),
            tool: "vscode".into(),
            kind: ember_core::BlockKind::Human,
        })
        .collect();
    {
        let mut conn = db::lock(&state.conn);
        let user = db::user_id(&conn, "luke").unwrap().unwrap();
        crate::blocks::replace(&mut conn, user, 0, &rows).unwrap();
    }
    let from = ember_core::utc_date(t - 86_400);
    let to = ember_core::utc_date(t);
    let uri = format!("/api/users/luke/blocks?from={from}&to={to}");
    // The cap applies before blurring; the owner sees every row it kept.
    let got = blocks_for(&app, &uri, Some(&token)).await;
    assert_eq!(got["blocks"].as_array().unwrap().len(), 5000);
    assert_eq!(got["truncated"], true);
}

#[tokio::test]
async fn blocks_days_follow_the_users_utc_offset() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let t = now();
    let body = json!({
        "ledger_entries": 1, "ledger_head": "a".repeat(64), "days": [],
        "utc_offset_minutes": 600, "blocks_from": t - 7_200,
        "blocks": [block(t - 3_000, t - 2_900, "web")],
    });
    let (code, text) = call(&app, "POST", "/api/sync", Some(&token), body).await;
    assert_eq!(code, StatusCode::OK, "{text}");
    let got = blocks_of(&app, "/api/users/luke/blocks").await;
    assert_eq!(got["utc_offset_minutes"], 600);
    assert_eq!(got["to"], local_date(t, 600));
    assert_eq!(got["blocks"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn public_blocks_are_rounded_merged_and_have_no_tool() {
    let app = app();
    let token = signup_token(&app, "luke").await;
    let t = now() / 900 * 900 - 3_600; // a quarter-hour boundary an hour ago
    let blocks = vec![
        block(t + 100, t + 200, "web"),
        block(t + 700, t + 1_000, "web"),
        block(t + 5_000, t + 5_100, "web"),
    ];
    sync_blocks(&app, &token, t - 600, blocks).await;
    let got = blocks_of(&app, "/api/users/luke/blocks").await;
    assert_eq!(got["precision"], "15min");
    let list = got["blocks"].as_array().unwrap();
    assert_eq!(list.len(), 2, "the first two touch after rounding");
    assert_eq!(list[0]["start"], t);
    assert_eq!(list[0]["end"], t + 1_800);
    assert_eq!(list[1]["start"], t + 4_500);
    assert_eq!(list[1]["end"], t + 5_400);
    for b in list {
        assert!(b.get("tool").is_none(), "{b}");
        assert_eq!(b["start"].as_i64().unwrap() % 900, 0);
        assert_eq!(b["end"].as_i64().unwrap() % 900, 0);
    }
    // Someone else's token and a made-up one don't help.
    let ann = signup_token(&app, "ann").await;
    for who in [Some(ann.as_str()), Some("nope")] {
        let got = blocks_for(&app, "/api/users/luke/blocks", who).await;
        assert_eq!(got["precision"], "15min");
    }
}

#[tokio::test]
async fn the_owner_and_program_keys_get_exact_blocks() {
    let state = AppState::new(db::open(":memory:").unwrap(), true);
    let app = router(state.clone());
    let token = signup_token(&app, "luke").await;
    let t = now();
    sync_blocks(
        &app,
        &token,
        t - 7_200,
        vec![block(t - 3_001, t - 2_903, "web")],
    )
    .await;
    let key = {
        let conn = db::lock(&state.conn);
        crate::keys::run(&conn, &["create".into(), "prog".into()], now()).unwrap()
    };
    let key = key
        .split_whitespace()
        .find(|w| w.starts_with("ember_pk_"))
        .expect("the create command prints the key")
        .to_string();
    for who in [token.as_str(), key.as_str()] {
        let got = blocks_for(&app, "/api/users/luke/blocks", Some(who)).await;
        assert_eq!(got["precision"], "exact");
        assert_eq!(got["blocks"][0]["start"], t - 3_001);
        assert_eq!(got["blocks"][0]["end"], t - 2_903);
        assert_eq!(got["blocks"][0]["tool"], "vscode");
    }
}

#[tokio::test]
async fn blocks_and_days_are_saved_together_or_not_at_all() {
    let state = AppState::new(db::open(":memory:").unwrap(), true);
    let app = router(state.clone());
    let token = signup_token(&app, "luke").await;
    let t = now();
    let day = DayRow {
        date: ember_core::utc_date(t),
        project: "web".into(),
        credited_secs: 600,
        inferred_secs: 0,
        agent_alone_secs: 0,
        prompts: 0,
        generic_prompts: 0,
    };
    let good = crate::blocks::Checked {
        start: t - 200,
        end: t - 100,
        project: "web".into(),
        tool: "vscode".into(),
        kind: ember_core::BlockKind::Human,
    };
    let mut conn = db::lock(&state.conn);
    let user = db::user_id(&conn, "luke").unwrap().unwrap();
    // Make the block insert fail: a table that refuses rows.
    conn.execute_batch(
        "CREATE TRIGGER no_blocks BEFORE INSERT ON blocks
         BEGIN SELECT RAISE(ABORT, 'no'); END;",
    )
    .unwrap();
    let head = "c".repeat(64);
    let list = [good.clone()];
    let blocks = Some((t - 600, &list[..]));
    let r = db::save_sync(
        &mut conn,
        user,
        "default",
        std::slice::from_ref(&day),
        5,
        &head,
        t,
        None,
        blocks,
    );
    assert!(r.is_err());
    let days: i64 = conn
        .query_row("SELECT COUNT(*) FROM days", [], |r| r.get(0))
        .unwrap();
    let syncs: i64 = conn
        .query_row("SELECT COUNT(*) FROM syncs", [], |r| r.get(0))
        .unwrap();
    assert_eq!((days, syncs), (0, 0), "the days were rolled back too");
    // Without the trigger both are saved.
    conn.execute_batch("DROP TRIGGER no_blocks").unwrap();
    db::save_sync(
        &mut conn,
        user,
        "default",
        &[day],
        5,
        &head,
        t,
        None,
        blocks,
    )
    .unwrap();
    let days: i64 = conn
        .query_row("SELECT COUNT(*) FROM days", [], |r| r.get(0))
        .unwrap();
    let n: i64 = conn
        .query_row("SELECT COUNT(*) FROM blocks", [], |r| r.get(0))
        .unwrap();
    assert_eq!((days, n), (1, 1));
    let _ = token;
}

/// The blocks and stats JSON behind a profile keep a suspended account's
/// hours and project names to themselves, whoever asks: a stranger, the
/// account's own token or a program key. Unsuspending brings them back.
#[tokio::test]
async fn suspended_blocks_and_stats_show_no_numbers_or_names() {
    let state = AppState::new(db::open(":memory:").unwrap(), true);
    let conn = state.conn.clone();
    let app = router(state);
    let token = signup_token(&app, "luke").await;
    let t = now();
    let (code, body) = sync_blocks(
        &app,
        &token,
        t - 7_200,
        vec![block(t - 3_000, t - 2_100, "secretgame")],
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{body}");
    let (code, body) = call(
        &app,
        "POST",
        "/api/sync",
        Some(&token),
        json!({"ledger_entries": 2, "ledger_head": HEAD,
               "days": [day("secretgame", 5_400)]}),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{body}");
    let key = {
        let c = db::lock(&conn);
        crate::keys::run(&c, &["create".into(), "prog".into()], now()).unwrap()
    };
    let key = key
        .split_whitespace()
        .find(|w| w.starts_with("ember_pk_"))
        .expect("the create command prints the key")
        .to_string();
    let uris = ["/api/users/luke/blocks", "/api/users/luke/stats"];

    // Before: the project name and the hours are there.
    for uri in uris {
        let (code, text) = call(&app, "GET", uri, None, json!(null)).await;
        assert_eq!(code, StatusCode::OK, "{uri}: {text}");
        assert!(
            text.contains("secretgame") || text.contains("5400"),
            "{uri}: {text}"
        );
    }

    admin(&conn, &["suspend", "luke", "--reason", "fake hours"]).unwrap();
    for uri in uris {
        for who in [None, Some(token.as_str()), Some(key.as_str())] {
            let (code, text) = call(&app, "GET", uri, who, json!(null)).await;
            assert_eq!(code, StatusCode::OK, "{uri}");
            let v: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(v["suspended"], true, "{uri}: {text}");
            assert_eq!(v["message"], "This account is suspended", "{uri}");
            for leak in [
                "secretgame",
                "5400",
                "blocks\"",
                "today_secs",
                "week_secs",
                "streak",
                "fake hours",
            ] {
                assert!(!text.contains(leak), "{uri} leaks `{leak}`: {text}");
            }
        }
    }

    admin(&conn, &["unsuspend", "luke"]).unwrap();
    let got = blocks_of(&app, "/api/users/luke/blocks").await;
    assert_eq!(got["blocks"][0]["project"], "secretgame");
    let (_, text) = call(&app, "GET", "/api/users/luke/stats", None, json!(null)).await;
    assert!(text.contains("\"today_secs\":5400"), "{text}");
}

// ---- review repros ----

async fn sync_dev(
    app: &Router,
    token: &str,
    device: &str,
    offset: i32,
    rows: serde_json::Value,
) -> (StatusCode, String) {
    let body = json!({"ledger_entries": 1, "ledger_head": HEAD, "device": device,
        "utc_offset_minutes": offset, "window_from": now() - 3 * 86_400, "days": rows});
    call(app, "POST", "/api/sync", Some(token), body).await
}

#[tokio::test]
async fn offset_change_keeps_the_day_before_the_window() {
    let (app, conn) = app_and_conn();
    let t = signup_token(&app, "luke").await;
    db::lock(&conn)
        .execute(
            "UPDATE users SET created_at = ?1",
            rusqlite::params![now() - 20 * 86_400],
        )
        .unwrap();
    // What the client sends (cli.rs window_start and credit_by_day_at).
    let window_start =
        |days: i64, off: i64| (now() + off - days * 86_400).div_euclid(86_400) * 86_400 - off;
    let sync_at = |minutes: i32, days: i64| {
        let off = i64::from(minutes) * 60;
        let from = window_start(days, off);
        let rows: Vec<_> = (0..=days)
            .map(|i| {
                json!({"date": ember_core::utc_date(from + off + i * 86_400),
                       "project": "game", "credited_secs": 60, "inferred_secs": 0,
                       "agent_alone_secs": 0, "prompts": 1, "generic_prompts": 0})
            })
            .collect();
        json!({"ledger_entries": 1, "ledger_head": HEAD, "device": "aaaa",
               "utc_offset_minutes": minutes, "window_from": from, "days": rows})
    };
    let stored = |date: &str| -> i64 {
        db::lock(&conn)
            .query_row(
                "SELECT COALESCE(SUM(credited_secs), 0) FROM days WHERE date = ?1",
                rusqlite::params![date],
                |r| r.get(0),
            )
            .unwrap()
    };
    // East of UTC (UTC+8): a week of days synced.
    let (c, b) = call(&app, "POST", "/api/sync", Some(&t), sync_at(480, 6)).await;
    assert_eq!(c, StatusCode::OK, "{b}");
    // The offset moves an hour (travel, or summer time), and the usual
    // automatic sync (`--days 2`) runs.
    let new_off = 540 * 60;
    let from = window_start(2, new_off);
    let before_window = ember_core::utc_date(from + new_off - 86_400);
    assert_eq!(stored(&before_window), 60);
    let (c, b) = call(&app, "POST", "/api/sync", Some(&t), sync_at(540, 2)).await;
    assert_eq!(c, StatusCode::OK, "{b}");
    assert_eq!(
        stored(&before_window),
        60,
        "{before_window} is outside the new sync's window but was deleted"
    );
}

#[tokio::test]
async fn a_new_offset_counts_each_computers_time_once() {
    let (app, conn) = app_and_conn();
    let t = signup_token(&app, "luke").await;
    db::lock(&conn)
        .execute(
            "UPDATE users SET created_at = ?1",
            rusqlite::params![now() - 20 * 86_400],
        )
        .unwrap();
    let hour_on = |days_ago: i64| {
        json!([{"date": ember_core::utc_date(now() - days_ago * 86_400), "project": "game",
                "credited_secs": 3_600, "inferred_secs": 0, "agent_alone_secs": 0,
                "prompts": 1, "generic_prompts": 0}])
    };
    // Two computers at UTC+8, each with an hour just after midnight.
    for device in ["aaaa", "bbbb"] {
        let (c, b) = sync_dev(&app, &t, device, 480, hour_on(1)).await;
        assert_eq!(c, StatusCode::OK, "{b}");
    }
    // Both move to UTC, where the same hours fall on the day before.
    for device in ["aaaa", "bbbb"] {
        let (c, b) = sync_dev(&app, &t, device, 0, hour_on(2)).await;
        assert_eq!(c, StatusCode::OK, "{b}");
    }
    let total: i64 = db::lock(&conn)
        .query_row("SELECT SUM(credited_secs) FROM days", [], |r| r.get(0))
        .unwrap();
    assert_eq!(total, 2 * 3_600, "an hour counted on two dates");
}

#[tokio::test]
async fn repro_offset_change_skips_other_devices_in_the_daily_cap() {
    let (app, conn) = app_and_conn();
    let t = signup_token(&app, "luke").await;
    db::lock(&conn)
        .execute(
            "UPDATE users SET created_at = ?1",
            rusqlite::params![now() - 20 * 86_400],
        )
        .unwrap();
    let yesterday = ember_core::utc_date(now() - 86_400);
    let row = |p: &str| {
        json!({"date": yesterday, "project": p, "credited_secs": 86_400, "inferred_secs": 0,
               "agent_alone_secs": 0, "prompts": 1, "generic_prompts": 0})
    };
    // Computer A fills the doubled cap for yesterday (2 x 24 h).
    let (c, b) = sync_dev(&app, &t, "aaaa", 0, json!([row("p1"), row("p2")])).await;
    assert_eq!(c, StatusCode::OK, "{b}");
    // A third project from A is refused: the cap is full.
    let (c, _) = sync_dev(
        &app,
        &t,
        "aaaa",
        0,
        json!([row("p1"), row("p2"), row("p3")]),
    )
    .await;
    assert_eq!(c, StatusCode::BAD_REQUEST);
    // Computer B reports a different offset and is let through anyway.
    let (c, b) = sync_dev(&app, &t, "bbbb", 60, json!([row("p3"), row("p4")])).await;
    let total: i64 = db::lock(&conn)
        .query_row(
            "SELECT SUM(credited_secs) FROM days WHERE date = ?1",
            rusqlite::params![yesterday],
            |r| r.get(0),
        )
        .unwrap();
    eprintln!("B's sync: {c} {b}; stored for {yesterday}: {total} s");
    assert!(
        total <= 2 * 86_400,
        "one date now holds {total} s, past the documented 2 x 86400 cap"
    );
}

#[test]
fn repro_check_external_day_sum_overflows() {
    let today = ember_core::utc_date(now());
    let b = ExternalBody {
        account: "1".into(),
        from: today.clone(),
        to: today.clone(),
        days: vec![
            ExternalRow {
                date: today.clone(),
                project: "a".into(),
                secs: 1,
            },
            ExternalRow {
                date: today.clone(),
                project: "b".into(),
                secs: i64::MAX,
            },
        ],
    };
    // The rule is "a day can't hold more than 86400 seconds".
    assert!(
        check_external(&b, &today).is_err(),
        "accepted i64::MAX seconds on one day"
    );
}

#[tokio::test]
async fn repro_external_overflow_end_to_end() {
    let app = app();
    let t = signup_token(&app, "luke").await;
    let d1 = ember_core::utc_date(now() - 86_400);
    let d2 = today();
    let row = |d: &str, p: &str, secs: i64| json!({"date": d, "project": p, "secs": secs});
    let body = json!({"account": "1", "from": d1, "to": d2, "days": [
        row(&d1, "a", 1), row(&d1, "b", i64::MAX),
        row(&d2, "a", 1), row(&d2, "b", i64::MAX)]});
    let (code, b) = call(&app, "PUT", "/api/external/hackatime", Some(&t), body).await;
    eprintln!("upload: {code} {b}");
    let (code, b) = call(&app, "GET", "/api/users/luke", None, json!(null)).await;
    eprintln!("public profile: {code} {b}");
    let (code, _) = call(&app, "GET", "/u/luke", None, json!(null)).await;
    eprintln!("profile page: {code}");
    assert_eq!(code, StatusCode::OK);
}

#[tokio::test]
async fn two_receipts_at_once_verify_the_same_half_hour_once() {
    // Same setup as the_same_half_hour_under_five_project_names_counts_once,
    // but the two receipts arrive together instead of one after the other.
    let app = app();
    let token = signup_token(&app, "luke").await;
    let names = ["p1", "p2"];
    let mut events = Vec::new();
    for minute in 0..=30 {
        for n in names {
            events.push((n, minute * 60));
        }
    }
    let (base, ledger) = edits_ledger(&events);
    sync_ledger(&app, &token, &ledger).await;
    let r1 = receipt_for(&ledger, "p1", base, base + 1_800);
    let r2 = receipt_for(&ledger, "p2", base, base + 1_800);
    let (a, b) = tokio::join!(
        call(&app, "POST", "/api/submissions", Some(&token), r1),
        call(&app, "POST", "/api/submissions", Some(&token), r2),
    );
    assert_eq!(a.0, StatusCode::CREATED, "{}", a.1);
    assert_eq!(b.0, StatusCode::CREATED, "{}", b.1);
    let p1 = verified_of(&app, "/api/users/luke/projects/p1").await;
    let p2 = verified_of(&app, "/api/users/luke/projects/p2").await;
    let total = verified_of(&app, "/api/users/luke").await;
    assert!(
        p1 + p2 <= 1_800,
        "one half hour of clock is verified under both projects: p1 {p1} + p2 {p2}"
    );
    assert_eq!(p1 + p2, total);
}

#[tokio::test]
async fn analysis_report_copy_detection_and_audit_log() {
    let state = AppState::new(db::open(":memory:").unwrap(), true)
        .with_reviewer_token(Some("rev-secret".into()));
    let app = router(state);
    let alice = signup_token(&app, "alice").await;
    let bob = signup_token(&app, "bob").await;
    let (r, _) = receipt_json();

    let (code, body) = call(&app, "POST", "/api/submissions", Some(&alice), r.clone()).await;
    assert_eq!(code, StatusCode::CREATED, "{body}");
    let first: serde_json::Value = serde_json::from_str(&body).unwrap();
    let id1 = first["id"].as_str().unwrap().to_string();

    // Bob submits Alice's receipt as his own: copied entries, high score.
    let (code, body) = call(&app, "POST", "/api/submissions", Some(&bob), r).await;
    assert_eq!(code, StatusCode::CREATED, "{body}");
    let second: serde_json::Value = serde_json::from_str(&body).unwrap();
    let id2 = second["id"].as_str().unwrap().to_string();
    // The submitter is not told the analysis: it would be an oracle to tune against.
    assert!(first.get("analysis").is_none() && second.get("analysis").is_none());
    assert!(second.get("report_url").is_none());

    // Both read routes need the reviewer token.
    let report = format!("/s/{id2}/report");
    let api = format!("/api/submissions/{id2}/analysis");
    for path in [&report, &api] {
        for who in [None, Some(alice.as_str()), Some("wrong")] {
            let (code, _) = call(&app, "GET", path, who, json!(null)).await;
            assert_eq!(code, StatusCode::UNAUTHORIZED, "{path}");
        }
    }
    let (code, html) = call(&app, "GET", &report, Some("rev-secret"), json!(null)).await;
    assert_eq!(code, StatusCode::OK);
    assert!(html.contains("different account"), "{html}");
    assert!(html.contains(&id1));
    assert!(!html.contains("secret"));
    let (code, body) = call(&app, "GET", &api, Some("rev-secret"), json!(null)).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    let a: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(a["verdict"], "suspicious", "{a}");
    assert!(a["receipt_findings"].to_string().contains("copied_entries"));
    let (code, _) = call(
        &app,
        "GET",
        "/s/nope/report",
        Some("rev-secret"),
        json!(null),
    )
    .await;
    assert_eq!(code, StatusCode::NOT_FOUND);

    // The audit log needs the reviewer token and has a working chain.
    let (code, _) = call(&app, "GET", "/api/audit", None, json!(null)).await;
    assert_eq!(code, StatusCode::UNAUTHORIZED);
    let (code, _) = call(&app, "GET", "/api/audit", Some(&alice), json!(null)).await;
    assert_eq!(code, StatusCode::UNAUTHORIZED);
    let (code, body) = call(&app, "GET", "/api/audit", Some("rev-secret"), json!(null)).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    let log: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(log["chain_ok"], true);
    assert_eq!(log["entries"].as_array().unwrap().len(), 4);
    assert!(log["entries"].to_string().contains("copied_entries"));
    assert!(!log["entries"].to_string().contains("secret"));
}

#[tokio::test]
async fn audit_log_is_off_without_a_reviewer_token() {
    let app = app();
    let (code, _) = call(&app, "GET", "/s/nope/report", Some("x"), json!(null)).await;
    assert_eq!(code, StatusCode::NOT_FOUND);
    let (code, _) = call(
        &app,
        "GET",
        "/api/submissions/nope/analysis",
        Some("x"),
        json!(null),
    )
    .await;
    assert_eq!(code, StatusCode::NOT_FOUND);
    let (code, _) = call(&app, "GET", "/api/audit", Some("anything"), json!(null)).await;
    assert_eq!(code, StatusCode::NOT_FOUND);
}

#[test]
fn tampering_with_the_stored_audit_log_is_detected() {
    let conn = db::open(":memory:").unwrap();
    for i in 0..3 {
        crate::blue::audit_append(
            &conn,
            i,
            "system",
            ember_core::audit::Action::Received,
            "s1",
            "",
        )
        .unwrap();
    }
    assert_eq!(
        ember_core::audit::verify(&crate::blue::audit_all(&conn, None).unwrap()),
        Ok(())
    );
    conn.execute("UPDATE audit_log SET detail = 'edited' WHERE seq = 1", [])
        .unwrap();
    assert_eq!(
        ember_core::audit::verify(&crate::blue::audit_all(&conn, None).unwrap()),
        Err(1)
    );
}
