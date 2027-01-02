use super::*;
use crate::api::router;
use axum::body::Body;
use axum::http::Request;
use http_body_util::BodyExt;
use std::sync::Mutex;
use tower::ServiceExt;

const SLACK: &str = "U0LUKE";

/// Hackatime as its own code works (`stats_controller.rb`, `heartbeatable.rb`):
/// heartbeats, spans and counts with a two-minute timeout.
#[derive(Default)]
struct Fake {
    beats: Vec<(f64, &'static str, &'static str)>,
    /// Answer every request with this status.
    fail: Option<u16>,
    banned: bool,
    asked: Mutex<Vec<String>>,
}

impl Fake {
    /// A heartbeat a minute, both ends included.
    fn beat(mut self, from: i64, mins: i64, project: &'static str, category: &'static str) -> Fake {
        for m in 0..=mins {
            self.beats.push(((from + m * 60) as f64, project, category));
        }
        self.beats.sort_by(|a, b| a.0.total_cmp(&b.0));
        self
    }

    fn param(path: &str, name: &str) -> Option<String> {
        let (_, query) = path.split_once('?')?;
        let raw = query
            .split('&')
            .find_map(|p| p.strip_prefix(&format!("{name}=")))?;
        let mut out = Vec::new();
        let mut bytes = raw.bytes();
        while let Some(b) = bytes.next() {
            if b == b'%' {
                let hex = [bytes.next()?, bytes.next()?];
                out.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
            } else {
                out.push(b);
            }
        }
        String::from_utf8(out).ok()
    }

    fn time(path: &str, name: &str) -> f64 {
        ember_core::parse_rfc3339(&Fake::param(path, name).unwrap()).unwrap() as f64
    }

    fn times(&self, project: &str, keep: impl Fn(&str) -> bool) -> Vec<f64> {
        self.beats
            .iter()
            .filter(|b| b.1 == project && keep(b.2))
            .map(|b| b.0)
            .collect()
    }

    fn spans(&self, project: &str, lo: f64, hi: f64) -> Vec<Value> {
        let mut out = Vec::new();
        let times: Vec<f64> = self
            .times(project, |_| true)
            .into_iter()
            .filter(|t| (lo..=hi).contains(t))
            .collect();
        let mut start = times.first().copied();
        for (i, &t) in times.iter().enumerate() {
            let next = times.get(i + 1).copied();
            if next.is_none_or(|n| n - t > 120.0) {
                let end = if next.is_some() { t + 120.0 } else { t };
                if end > start.unwrap() {
                    out.push(json!({"start_time": start, "end_time": end, "duration": end - start.unwrap()}));
                }
                start = next;
            }
        }
        out
    }

    fn hand_secs(&self, project: &str, lo: f64, hi: f64) -> i64 {
        let skip = ["ai coding", "browsing", "meeting", "communicating"];
        let times = self.times(project, |c| !skip.contains(&c));
        let pairs = times.windows(2).filter(|w| w[1] >= lo && w[1] <= hi);
        pairs.map(|w| (w[1] - w[0]).min(120.0)).sum::<f64>() as i64
    }
}

impl Source for Fake {
    fn get(&self, path: &str) -> Result<(u16, Value), String> {
        self.asked.lock().unwrap().push(path.to_string());
        if let Some(code) = self.fail {
            return if code == 0 {
                Err("no route".into())
            } else {
                Ok((code, json!({"error": "no"})))
            };
        }
        let Some(rest) = path.strip_prefix(&format!("/api/v1/users/{SLACK}/")) else {
            return Ok((404, json!({"error": "User not found"})));
        };
        if rest == "trust_factor" {
            let level = if self.banned { "red" } else { "blue" };
            return Ok((200, json!({"trust_level": level, "trust_value": 0})));
        }
        if rest.starts_with("projects?") {
            let (lo, hi) = (Fake::time(path, "since"), Fake::time(path, "until"));
            let mut names: Vec<&str> = self
                .beats
                .iter()
                .filter(|b| (lo..=hi).contains(&b.0))
                .map(|b| b.1)
                .collect();
            names.sort();
            names.dedup();
            return Ok((200, json!({ "projects": names })));
        }
        let (lo, hi) = (Fake::time(path, "start_date"), Fake::time(path, "end_date"));
        if rest.starts_with("heartbeats/spans?") {
            let project = Fake::param(path, "project").unwrap();
            return Ok((200, json!({ "spans": self.spans(&project, lo, hi) })));
        }
        assert!(rest.contains("no_ai_coding=true") && rest.contains("boundary_aware=true"));
        let project = Fake::param(path, "filter_by_project").unwrap();
        Ok((
            200,
            json!({ "total_seconds": self.hand_secs(&project, lo, hi) }),
        ))
    }
}

/// 10:00 UTC the day before yesterday: inside the days every read asks about.
fn ten() -> i64 {
    (now().div_euclid(DAY) - 2) * DAY + 10 * 3_600
}

fn date(ts: i64) -> String {
    ember_core::utc_date(ts)
}

/// An app with luke (signed in with Hack Club) and sam (not), linked for luke.
fn setup() -> (Router, AppState) {
    let conn = db::open(":memory:").unwrap();
    db::create_user(&conn, "luke", "tok", 0).unwrap();
    db::create_user(&conn, "sam", "tok2", 0).unwrap();
    db::set_slack_id(&conn, 1, Some(SLACK)).unwrap();
    db::create_program_key(&conn, "prog", "key", 0).unwrap();
    conn.execute(
        "INSERT INTO hackatime_links (user_id, since) VALUES (1, 1)",
        [],
    )
    .unwrap();
    let state = AppState::new(conn, true);
    (router(state.clone()), state)
}

fn block(s: &AppState, start: i64, end: i64, project: &str, kind: &str) {
    db::lock(&s.conn)
        .execute(
            "INSERT INTO blocks (user_id, project, start_ts, end_ts, kind, tool)
             VALUES (1, ?1, ?2, ?3, ?4, 'claude-code')",
            params![project, start, end, kind],
        )
        .unwrap();
}

fn day(s: &AppState, ts: i64, project: &str, credited: i64, alone: i64) {
    let conn = db::lock(&s.conn);
    for table in ["days (user_id,", "device_days (device, user_id,"] {
        let device = if table.starts_with("device") {
            "'default',"
        } else {
            ""
        };
        conn.execute(
            &format!(
                "INSERT INTO {table} project, date, credited_secs, inferred_secs,
                     agent_alone_secs, prompts, generic_prompts)
                 VALUES ({device} 1, ?1, ?2, ?3, 0, ?4, 1, 0)"
            ),
            params![project, date(ts), credited, alone],
        )
        .unwrap();
    }
}

/// Read until nothing is due, as the server would over the next minutes.
fn read_all(s: &AppState, fake: &Fake) {
    let mut at = now();
    for _ in 0..40 {
        step(s, fake, at).unwrap();
        at += 61;
    }
}

fn added(s: &AppState) -> Vec<(i64, i64, String)> {
    let conn = db::lock(&s.conn);
    pieces(&conn, 1, &date(ten() - 400 * DAY), &date(now()))
        .unwrap()
        .into_iter()
        .map(|p| (p.start, p.end, p.project))
        .collect()
}

fn added_secs(s: &AppState) -> i64 {
    added(s).iter().map(|p| p.1 - p.0).sum()
}

async fn call(app: &Router, method: &str, uri: &str, token: Option<&str>) -> (StatusCode, String) {
    send(app, method, uri, token, Value::Null).await
}

/// `call` with a JSON body, or none for null.
async fn send(
    app: &Router,
    method: &str,
    uri: &str,
    token: Option<&str>,
    body: Value,
) -> (StatusCode, String) {
    let body = match body {
        Value::Null => Body::empty(),
        v => Body::from(v.to_string()),
    };
    let mut req = Request::builder().method(method).uri(uri);
    if let Some(t) = token {
        req = req.header("authorization", format!("Bearer {t}"));
    }
    let res = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
    let code = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (code, String::from_utf8_lossy(&bytes).into_owned())
}

async fn get_json(app: &Router, uri: &str) -> Value {
    let (code, body) = call(app, "GET", uri, None).await;
    assert_eq!(code, StatusCode::OK, "{uri}: {body}");
    serde_json::from_str(&body).unwrap()
}

#[test]
fn hand_coding_ember_never_saw_is_added() {
    let (_, s) = setup();
    read_all(&s, &Fake::default().beat(ten(), 60, "game", "coding"));
    assert_eq!(added(&s), vec![(ten(), ten() + 3_600, "game".into())]);
}

#[test]
fn the_same_minutes_count_once() {
    let (_, s) = setup();
    // An hour on Hackatime; Ember credited the middle 20 minutes.
    block(&s, ten() + 1_200, ten() + 2_400, "game", "human");
    day(&s, ten(), "game", 1_200, 0);
    let fake = Fake::default().beat(ten(), 60, "game", "coding");
    read_all(&s, &fake);
    assert_eq!(
        added(&s),
        vec![
            (ten(), ten() + 1_200, "game".into()),
            (ten() + 2_400, ten() + 3_600, "game".into())
        ]
    );
    // Ember finds out later that it had the rest too (another computer syncs).
    block(&s, ten(), ten() + 3_600, "other", "human");
    day(&s, ten(), "other", 3_600, 0);
    assert_eq!(added_secs(&s), 0);
}

#[test]
fn heartbeats_while_the_ai_runs_alone_add_nothing() {
    let (_, s) = setup();
    block(&s, ten(), ten() + 3_600, "game", "agent");
    read_all(&s, &Fake::default().beat(ten(), 60, "game", "coding"));
    assert_eq!(added_secs(&s), 0);
}

#[test]
fn ai_coding_on_hackatime_adds_nothing() {
    let (_, s) = setup();
    read_all(&s, &Fake::default().beat(ten(), 180, "game", "ai coding"));
    assert_eq!(added_secs(&s), 0);
}

#[test]
fn only_the_hand_coding_part_of_a_mixed_stretch_is_added() {
    let (_, s) = setup();
    // One unbroken stretch: an hour by hand, two hours of AI, half an hour by hand.
    let fake = Fake::default()
        .beat(ten(), 60, "game", "coding")
        .beat(ten() + 3_660, 119, "game", "ai coding")
        .beat(ten() + 10_800, 30, "game", "coding");
    let allowed = fake.hand_secs("game", 0.0, f64::MAX);
    assert_eq!(allowed, 3_600 + 120 + 1_800);
    read_all(&s, &fake);
    let got = added_secs(&s);
    assert!(got <= allowed, "{got} > {allowed}");
    assert!(got >= allowed - 600, "{got} is far below {allowed}");
    // And it is in the right place: the middle of the AI's time stays out.
    let ai = [(ten() + 4_500, ten() + 10_000)];
    for (s, e, _) in added(&s) {
        assert_eq!(intervals::overlap(&[(s, e)], &ai), 0);
    }
}

#[test]
fn interleaved_ai_time_never_adds_more_than_hackatimes_own_count() {
    let (_, s) = setup();
    // Six minutes of AI, one lone minute by hand, over and over.
    let mut fake = Fake::default();
    for i in 0..40 {
        fake = fake.beat(ten() + i * 480, 5, "game", "ai coding").beat(
            ten() + i * 480 + 360,
            1,
            "game",
            "coding",
        );
    }
    let allowed = fake.hand_secs("game", 0.0, f64::MAX);
    read_all(&s, &fake);
    assert!(added_secs(&s) <= allowed, "{} > {allowed}", added_secs(&s));
}

#[test]
fn time_ember_sent_there_is_not_read_back() {
    let (_, s) = setup();
    // Under a name Ember uses, and whatever category it has by then.
    let fake = Fake::default()
        .beat(ten(), 60, "ember - game", "ai coding")
        .beat(ten() + 7_200, 60, "ember - game", "coding")
        .beat(ten() + 14_400, 30, "ember-game", "coding");
    read_all(&s, &fake);
    assert_eq!(added_secs(&s), 1_800);
    let asked = fake.asked.lock().unwrap();
    assert!(!asked.iter().any(|a| a.contains("ember%20-%20game")));
}

#[test]
fn two_projects_at_once_count_once() {
    let (_, s) = setup();
    let fake =
        Fake::default()
            .beat(ten(), 60, "game", "coding")
            .beat(ten() + 1_800, 60, "site", "coding");
    read_all(&s, &fake);
    assert_eq!(
        added(&s),
        vec![
            (ten(), ten() + 3_600, "game".into()),
            (ten() + 3_600, ten() + 5_400, "site".into())
        ]
    );
}

#[test]
fn ember_time_with_no_clock_times_comes_off_too() {
    let (_, s) = setup();
    let fake = Fake::default().beat(ten(), 180, "game", "coding");
    read_all(&s, &fake);
    assert_eq!(added_secs(&s), 3 * 3_600);
    // An older client: an hour credited and half an hour of AI, no blocks.
    day(&s, ten(), "game", 3_600, 1_800);
    assert_eq!(added_secs(&s), 3 * 3_600 - 5_400);
}

#[test]
fn a_day_never_passes_24_hours() {
    let (_, s) = setup();
    let midnight = ten() - 10 * 3_600;
    block(&s, midnight, midnight + 3_600, "game", "human");
    // More credited than fits with a whole day on Hackatime.
    day(&s, ten(), "game", 20 * 3_600, 0);
    let fake = Fake::default().beat(midnight, 24 * 60 - 1, "game", "coding");
    read_all(&s, &fake);
    let on_day: i64 = added(&s)
        .iter()
        .filter(|p| p.0 < midnight + DAY)
        .map(|p| p.1 - p.0)
        .sum();
    assert!(on_day + 20 * 3_600 <= DAY, "{on_day}");
}

#[test]
fn time_on_a_receipt_is_never_added_even_if_the_blocks_lie() {
    let (_, s) = setup();
    let fake = Fake::default().beat(ten(), 60, "game", "coding");
    read_all(&s, &fake);
    // The computer said its hour was at night; the receipt says 10:00.
    block(&s, ten() - 30_000, ten() - 26_400, "game", "human");
    day(&s, ten(), "game", 3_600, 0);
    let iv = [(ten(), ten() + 3_600)];
    submit(
        &s,
        "r1",
        "game",
        (ten() - 60, ten() + 3_700),
        Some(&iv),
        100,
    );
    assert_eq!(added_secs(&s), 0);
}

fn submit(s: &AppState, id: &str, project: &str, win: Iv, iv: Option<&[Iv]>, at: i64) {
    let secs = iv.map_or(0, intervals::total);
    let new = db::NewSubmission {
        id,
        user: 1,
        project,
        claimed_secs: secs,
        receipt: &json!({"version": 3, "project": project, "from": win.0, "to": win.1,
            "entries": [], "commits": [], "claimed_secs": secs})
        .to_string(),
        review: &json!({"review": {"chain_ok": true, "claimed_secs": secs, "flags": [],
            "notes": []}, "held": false})
        .to_string(),
        from: win.0,
        to: win.1,
        verified_secs: secs,
        first_ts: win.0,
        last_ts: win.1,
        intervals: iv,
        verified_intervals: iv,
    };
    db::save_submission(&db::lock(&s.conn), &new, at).unwrap();
}

#[tokio::test]
async fn receipts_show_hackatime_apart_and_only_once() {
    let (app, s) = setup();
    let fake = Fake::default().beat(ten(), 120, "game", "coding").beat(
        ten() + 20_000,
        60,
        "site",
        "coding",
    );
    read_all(&s, &fake);
    // Ember verified the second hour; the first is only on Hackatime.
    let iv = [(ten() + 3_600, ten() + 7_200)];
    let win = (ten() - 600, ten() + 8_000);
    let (r1, r2) = ("1".repeat(32), "2".repeat(32));
    submit(&s, &r1, "game", win, Some(&iv), 100);
    submit(&s, &r2, "game", win, Some(&[]), 200);
    let v = get_json(&app, &format!("/api/submissions/{r1}")).await;
    assert_eq!(v["hackatime_secs"], 3_600, "this project only: {v}");
    assert_eq!(v["verified_secs"], 3_600, "unchanged");
    let v = get_json(&app, &format!("/api/submissions/{r2}")).await;
    assert_eq!(v["hackatime_secs"], 0, "the first receipt has it");
    let (_, html) = call(&app, "GET", &format!("/s/{r1}"), None).await;
    assert!(html.contains("Also on Hackatime") && html.contains("not part of the hours above"));
    let (_, html) = call(&app, "GET", &format!("/s/{r2}"), None).await;
    assert!(!html.contains("Also on Hackatime"));
}

#[tokio::test]
async fn program_reads_get_one_total_and_the_split() {
    let (app, s) = setup();
    block(&s, ten() + 1_800, ten() + 3_600, "game", "human");
    day(&s, ten(), "game", 1_800, 0);
    let fake = Fake::default().beat(ten(), 60, "game", "coding").beat(
        ten() + 10_000,
        30,
        "secret",
        "coding",
    );
    db::set_private(&db::lock(&s.conn), 1, "secret", true).unwrap();
    read_all(&s, &fake);
    // Ember 30m, plus 30m of game and up to 30m of secret by hand.
    let extra = added_secs(&s);
    assert!((3_400..=3_600).contains(&extra), "{extra}");
    let total = 1_800 + extra;

    let v = get_json(
        &app,
        "/api/v1/users/luke/stats?features=projects&hackatime=true",
    )
    .await;
    assert_eq!(v["data"]["total_seconds"], total);
    assert_eq!(v["data"]["ember"]["ember_seconds"], 1_800);
    assert_eq!(v["data"]["ember"]["hackatime_seconds"], extra);
    assert_eq!(v["data"]["ember"]["hackatime"], "on");
    assert_eq!(v["data"]["verified_secs"], 0, "Hackatime is never verified");
    let rows = v["data"]["projects"].as_array().unwrap();
    assert_eq!(rows[0]["name"], "game");
    assert_eq!(rows[0]["total_seconds"], 3_600);
    assert_eq!(rows[0]["hackatime_seconds"], 1_800);
    assert_eq!(rows[1]["name"], "Private project");
    assert!(!v.to_string().contains("secret"));

    // Asking about it by name finds nothing, as for any private project.
    let v = get_json(
        &app,
        "/api/v1/users/luke/stats?filter_by_project=secret&hackatime=true",
    )
    .await;
    assert_eq!(v["data"]["total_seconds"], 0);

    // Every route agrees on the total.
    let day = date(ten());
    let v = get_json(
        &app,
        "/api/v1/users/luke/stats?total_seconds=true&hackatime=true",
    )
    .await;
    assert_eq!(v["total_seconds"], total);
    let uri =
        format!("/api/hackatime/v1/users/luke/summaries?start={day}&end={day}&hackatime=true");
    let v = get_json(&app, &uri).await;
    assert_eq!(v["data"][0]["grand_total"]["total_seconds"], total);
    assert_eq!(v["data"][0]["hackatime_seconds"], extra);
    assert_eq!(v["cumulative_total"]["ember_seconds"], 1_800);
    assert_eq!(v["cumulative_total"]["hackatime_seconds"], extra);
    let v = get_json(
        &app,
        "/api/summary?user=luke&interval=all_time&hackatime=true",
    )
    .await;
    let sum: i64 = v["projects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["total"].as_i64().unwrap())
        .sum();
    assert_eq!(sum, total);
    assert_eq!(v["ember"]["ember_seconds"], 1_800);
    assert_eq!(v["ember"]["hackatime_seconds"], extra);
    let (_, body) = call(
        &app,
        "GET",
        "/api/v1/programs/users/stats?usernames=luke&hackatime=true",
        Some("key"),
    )
    .await;
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["users"][0]["total_seconds"], total);
    let (_, body) = call(
        &app,
        "GET",
        "/api/v1/stats?username=luke&hackatime=true",
        Some("key"),
    )
    .await;
    assert_eq!(body, total.to_string());
    let uri = "/api/v1/stats?username=luke&format=json&hackatime=true";
    let (_, body) = call(&app, "GET", uri, Some("key")).await;
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["total_seconds"], total);
    assert_eq!(v["ember"]["ember_seconds"], 1_800);
    assert_eq!(v["ember"]["hackatime_seconds"], extra);
    let (_, body) = call(
        &app,
        "GET",
        "/api/v1/users/luke/heartbeats/spans?hackatime=true",
        Some("key"),
    )
    .await;
    let v: Value = serde_json::from_str(&body).unwrap();
    let spans = v["spans"].as_array().unwrap();
    let sum: i64 = spans.iter().map(|x| x["duration"].as_i64().unwrap()).sum();
    assert_eq!(sum, total);
    assert!(spans.iter().any(|x| x["source"] == "hackatime"));

    // A program that doesn't ask for it gets Ember's own time and nothing else.
    for more in ["", "&hackatime=false", "&hackatime=1"] {
        for uri in [
            "/api/v1/users/luke/stats?features=projects",
            "/api/v1/users/luke/stats?total_seconds=true",
            "/api/v1/users/luke/projects/details?",
            "/api/v1/users/luke/project/game?",
            "/api/summary?user=luke&interval=all_time",
            &format!("/api/hackatime/v1/users/luke/summaries?start={day}&end={day}"),
            "/api/v1/programs/users/stats?usernames=luke",
            "/api/v1/stats?username=luke",
            "/api/v1/stats?username=luke&format=json",
            "/api/v1/users/luke/heartbeats/spans?",
        ] {
            let uri = format!("{uri}{more}");
            let (code, body) = call(&app, "GET", &uri, Some("key")).await;
            assert_eq!(code, StatusCode::OK, "{uri}: {body}");
            assert!(body == "1800" || body.contains(":1800"), "{uri}: {body}");
            for leak in [
                "hackatime".to_string(),
                "ember_seconds".into(),
                format!(":{total}"),
                format!(":{extra}"),
            ] {
                assert!(!body.contains(&leak), "{uri} has {leak}: {body}");
            }
        }
    }
}

#[tokio::test]
async fn the_profile_shows_the_split_and_embers_numbers_stay() {
    let (app, s) = setup();
    block(&s, ten() + 1_800, ten() + 3_600, "game", "human");
    day(&s, ten(), "game", 1_800, 0);
    read_all(&s, &Fake::default().beat(ten(), 60, "game", "coding"));
    let v = get_json(&app, "/api/users/luke").await;
    assert_eq!(v["total_credited_secs"], 1_800);
    assert_eq!(v["verified_secs"], 0);
    assert_eq!(v["combined"]["total_secs"], 3_600);
    assert_eq!(v["combined"]["ember_secs"], 1_800);
    assert_eq!(v["combined"]["hackatime_secs"], 1_800);
    let (_, html) = call(&app, "GET", "/u/luke", None).await;
    assert!(html.contains("With Hackatime") && html.contains("30m from Hackatime"));
    let (_, html) = call(&app, "GET", "/u/luke/game", None).await;
    assert!(html.contains("more from Hackatime"));
    assert_eq!(
        get_json(&app, "/api/users/sam").await["combined"],
        Value::Null
    );
}

/// `ember wakatime on` sends each editor heartbeat to Hackatime and to Ember.
#[tokio::test]
async fn editor_time_sent_to_both_counts_once_in_the_total() {
    let (app, s) = setup();
    block(&s, ten() + 1_800, ten() + 3_600, "game", "human");
    day(&s, ten(), "game", 1_800, 0);
    read_all(&s, &Fake::default().beat(ten(), 60, "game", "coding"));
    let before = get_json(&app, "/api/users/luke").await["combined"].clone();
    assert_eq!(before["total_secs"], 3_600);
    db::lock(&s.conn)
        .execute("UPDATE users SET created_at = ?1", [ten() - DAY])
        .unwrap();
    let beats: Vec<Value> = (0..=60)
        .map(|m| json!({"time": ten() + m * 60, "project": "game", "entity": "a.gd", "category": "coding"}))
        .collect();
    // Twice, as when an answer got lost on the way.
    for _ in 0..2 {
        let req = Request::post("/api/hackatime/v1/users/current/heartbeats.bulk")
            .header("authorization", "Bearer tok")
            .body(Body::from(Value::from(beats.clone()).to_string()))
            .unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::CREATED);
    }
    let v = get_json(&app, "/api/users/luke").await;
    assert_eq!(v["editor_secs"], 3_600, "stored");
    assert_eq!(v["combined"], before);
    assert_eq!(v["total_credited_secs"], 1_800);
}

#[tokio::test]
async fn the_switch_needs_a_slack_id_and_off_forgets_everything() {
    let (app, s) = setup();
    let uri = "/api/hackatime";
    assert_eq!(
        call(&app, "PUT", uri, None).await.0,
        StatusCode::UNAUTHORIZED
    );
    let (code, body) = call(&app, "PUT", uri, Some("tok2")).await;
    assert_eq!(code, StatusCode::CONFLICT, "{body}");
    db::set_slack_id(&db::lock(&s.conn), 2, Some("U0SAM")).unwrap();
    assert_eq!(call(&app, "PUT", uri, Some("tok2")).await.0, StatusCode::OK);

    read_all(&s, &Fake::default().beat(ten(), 60, "game", "coding"));
    assert!(added_secs(&s) > 0);
    let (_, body) = call(&app, "GET", uri, Some("tok")).await;
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        (v["on"].clone(), v["status"].clone()),
        (json!(true), json!("ok"))
    );
    assert_eq!(
        call(&app, "DELETE", uri, Some("tok")).await.0,
        StatusCode::OK
    );
    let left: i64 = db::lock(&s.conn)
        .query_row(
            "SELECT COUNT(*) FROM hackatime_spans WHERE user_id = 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(left, 0);
    let (_, body) = call(&app, "GET", uri, Some("tok")).await;
    assert!(body.contains("false"));
}

#[tokio::test]
async fn the_server_wide_off_switch_hides_it_at_once() {
    let (app, s) = setup();
    read_all(&s, &Fake::default().beat(ten(), 60, "game", "coding"));
    assert!(added_secs(&s) > 0);
    assert!(configure(&db::lock(&s.conn), Some("off"))
        .unwrap()
        .is_none());
    assert_eq!(added_secs(&s), 0);
    let v = get_json(&app, "/api/v1/users/luke/stats?hackatime=true").await;
    assert_eq!(v["data"]["total_seconds"], 0);
    assert!(v["data"].get("ember").is_none());
    let code = call(&app, "PUT", "/api/hackatime", Some("tok")).await.0;
    assert_eq!(code, StatusCode::NOT_FOUND);
    // Back on: what was read is still there.
    assert!(configure(&db::lock(&s.conn), None).unwrap().is_some());
    assert!(added_secs(&s) > 0);
    assert!(configure(&db::lock(&s.conn), Some("http://evil.example")).is_err());
}

fn status(s: &AppState) -> Status {
    link(&db::lock(&s.conn), 1).unwrap().unwrap().status
}

fn make_due(s: &AppState) {
    db::lock(&s.conn)
        .execute("UPDATE hackatime_links SET next_at = 0", [])
        .unwrap();
}

#[test]
fn a_ban_or_private_stats_removes_the_time_and_an_outage_keeps_it() {
    let hour = || Fake::default().beat(ten(), 60, "game", "coding");
    let cases = [
        (Some(0), false, Status::Unreachable, true),
        (Some(500), false, Status::Unreachable, true),
        (Some(429), false, Status::Unreachable, true),
        (Some(403), false, Status::Private, false),
        (Some(404), false, Status::NotFound, false),
        (None, true, Status::Banned, false),
    ];
    for (fail, banned, want, kept) in cases {
        let (_, s) = setup();
        read_all(&s, &hour());
        assert_eq!(status(&s), Status::Ok);
        make_due(&s);
        let bad = Fake {
            fail,
            banned,
            ..hour()
        };
        step(&s, &bad, now()).unwrap();
        assert_eq!(status(&s), want);
        assert_eq!(added_secs(&s) > 0, kept, "{want:?}");
    }
}

#[test]
fn one_hackatime_account_cant_feed_two_ember_accounts() {
    let (_, s) = setup();
    db::set_slack_id(&db::lock(&s.conn), 2, Some(SLACK)).unwrap();
    let fake = Fake::default().beat(ten(), 60, "game", "coding");
    read_all(&s, &fake);
    assert_eq!(status(&s), Status::Shared);
    assert_eq!(added_secs(&s), 0);
    assert!(fake.asked.lock().unwrap().is_empty(), "not even asked");
}

#[test]
fn history_goes_back_a_year_and_reading_again_adds_nothing() {
    let (_, s) = setup();
    let old = ten() - 200 * DAY;
    let fake = Fake::default()
        .beat(ten(), 60, "game", "coding")
        .beat(old, 60, "old", "coding")
        .beat(ten() - 500 * DAY, 60, "older", "coding");
    read_all(&s, &fake);
    let first = added(&s);
    let names: Vec<&str> = first.iter().map(|p| p.2.as_str()).collect();
    assert_eq!(names, ["old", "game"]);
    // Again now, and again after the weekly re-read.
    for later in [0, 8 * DAY] {
        make_due(&s);
        let mut at = now() + later;
        for _ in 0..40 {
            step(&s, &fake, at).unwrap();
            at += 61;
        }
        assert_eq!(added(&s), first);
    }
}

#[test]
fn turning_it_off_during_a_read_saves_nothing() {
    let (_, s) = setup();
    let fake = Fake::default().beat(ten(), 60, "game", "coding");
    let due = next_due(&db::lock(&s.conn), now()).unwrap().unwrap();
    let found = read(&fake, &due, now());
    let mut conn = db::lock(&s.conn);
    conn.execute("DELETE FROM hackatime_links", []).unwrap();
    save(&mut conn, &due, found, now()).unwrap();
    let rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM hackatime_spans", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 0);
}

#[test]
fn a_run_stays_inside_its_request_budget_and_leaves_out_the_rest() {
    let (_, s) = setup();
    let mut fake = Fake::default();
    for i in 0..600 {
        let at = ten() - 20 * DAY + i * 2_400;
        fake = fake
            .beat(at, 8, "game", "ai coding")
            .beat(at + 540, 10, "game", "coding");
    }
    step(&s, &fake, now()).unwrap();
    let asked = fake.asked.lock().unwrap().len() as u32;
    assert!(asked <= MAX_REQUESTS + 2 * 60, "{asked}");
    let allowed = fake.hand_secs("game", 0.0, f64::MAX);
    assert!(added_secs(&s) <= allowed);
    assert!(link(&db::lock(&s.conn), 1).unwrap().unwrap().partial);
}

#[test]
fn odd_answers_are_not_trusted() {
    struct Odd;
    impl Source for Odd {
        fn get(&self, path: &str) -> Result<(u16, Value), String> {
            Ok((
                200,
                if path.ends_with("trust_factor") {
                    json!({"trust_level": "green"})
                } else if path.contains("/projects?") {
                    json!({"projects": ["a,b", "", 5, "x\u{0}", "kairos - game", "ok"]})
                } else if path.contains("/spans?") {
                    json!({"spans": [
                        {"start_time": -1e300, "end_time": 1e300}, {"start_time": 5}, null,
                        {"start_time": 900.0, "end_time": 100.0}]})
                } else {
                    json!({"total_seconds": 1e300})
                },
            ))
        }
    }
    let (_, s) = setup();
    for i in 0..20 {
        step(&s, &Odd, now() + i * 61).unwrap();
    }
    let per_day = added(&s).iter().fold(HashMap::new(), |mut m, p| {
        *m.entry(date(p.0)).or_insert(0) += p.1 - p.0;
        m
    });
    assert!(per_day.values().all(|v| *v <= DAY));
    assert!(added(&s)
        .iter()
        .all(|p| p.2 == "ok" && p.1 <= now() + 20 * 61));
}

#[test]
fn a_year_of_time_adds_up_quickly() {
    let (_, s) = setup();
    {
        let mut conn = db::lock(&s.conn);
        let tx = conn.transaction().unwrap();
        for i in 0..12_000 {
            let at = now() - 364 * DAY + i * 2_600;
            tx.execute(
                "INSERT INTO hackatime_spans VALUES (1, 'g', ?1, ?2)",
                params![at, at + 1_500],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO blocks (user_id, project, start_ts, end_ts, kind, tool)
                 VALUES (1, 'g', ?1, ?2, 'human', 'x')",
                params![at + 1_000, at + 2_000],
            )
            .unwrap();
        }
        tx.commit().unwrap();
    }
    let began = std::time::Instant::now();
    assert_eq!(added_secs(&s), 12_000 * 1_000);
    assert!(began.elapsed() < Duration::from_secs(5));
}

#[test]
fn the_minutes_shown_add_up() {
    let data = json!({"combined": {"total_secs": 10_800, "ember_secs": 3_602,
        "hackatime_secs": 7_198, "projects": []}});
    let html = profile_html(&data, 7);
    assert!(html.contains("<strong>3h 00m</strong>"), "{html}");
    assert!(
        html.contains("1h 00m from Ember and 2h 00m from Hackatime"),
        "{html}"
    );
}

#[test]
fn ai_time_left_out_of_the_blocks_still_comes_off() {
    let (_, s) = setup();
    // The day says an hour credited and an hour of AI alone. The blocks only
    // own up to the credited hour.
    block(&s, ten(), ten() + 3_600, "game", "human");
    day(&s, ten(), "game", 3_600, 3_600);
    let fake = Fake::default().beat(ten() + 3_600, 120, "game", "coding");
    read_all(&s, &fake);
    assert_eq!(added_secs(&s), 7_200 - 3_600);
    // Half of it sent: only the other half comes off on top.
    block(&s, ten() + 3_600, ten() + 5_400, "game", "agent");
    assert_eq!(added_secs(&s), 7_200 - 1_800 - 1_800);
}

#[test]
fn hidden_ai_time_in_several_projects_all_comes_off() {
    let (_, s) = setup();
    block(&s, ten() - 600, ten(), "notes", "human");
    day(&s, ten(), "notes", 600, 0);
    day(&s, ten(), "a", 0, 3_600);
    day(&s, ten(), "b", 0, 3_600);
    read_all(&s, &Fake::default().beat(ten(), 180, "game", "coding"));
    // Ten minutes of each could have been during the work on notes.
    assert_eq!(added_secs(&s), 3 * 3_600 - 2 * 3_000);
}

#[test]
fn agents_side_by_side_take_off_no_more_than_the_clock() {
    let (_, s) = setup();
    // Two agents run for the same hour while the person works in a third
    // project for half of it. The blocks hold that hour once.
    block(&s, ten(), ten() + 1_800, "notes", "human");
    block(&s, ten() + 1_800, ten() + 3_600, "a", "agent");
    day(&s, ten(), "notes", 1_800, 0);
    day(&s, ten(), "a", 0, 3_600);
    day(&s, ten(), "b", 0, 3_600);
    read_all(&s, &Fake::default().beat(ten(), 120, "game", "coding"));
    assert_eq!(
        added(&s),
        vec![(ten() + 3_600, ten() + 7_200, "game".into())]
    );
}

#[test]
fn a_real_log_with_agents_side_by_side_loses_nothing() {
    use ember_core::{Event, EventKind, Rules};
    let (_, s) = setup();
    let ev = |mins: i64, project: &str, kind: EventKind| Event {
        ts: ten() + mins * 60,
        project: project.into(),
        tool: "claude-code".into(),
        kind,
        diff: None,
        session: None,
    };
    let prompt = |mins, project| ev(mins, project, EventKind::Prompt(Default::default()));
    let events = vec![
        prompt(0, "a"),
        prompt(1, "b"),
        ev(3, "notes", EventKind::TestRun),
        ev(4, "notes", EventKind::TestRun),
        ev(30, "a", EventKind::AgentStop),
        prompt(31, "a"),
        ev(50, "b", EventKind::AgentStop),
        ev(60, "a", EventKind::AgentStop),
        ev(61, "a", EventKind::TestRun),
    ];
    for b in ember_core::blocks(&events, Rules::default()) {
        block(&s, b.start, b.end, &b.project, b.kind.as_str());
    }
    let mut alone = 0;
    for ((_, project), t) in ember_core::credit_by_day_at(&events, Rules::default(), 0) {
        day(&s, ten(), &project, t.credited, t.agent_alone);
        alone += t.agent_alone;
    }
    assert!(
        alone > 90 * 60,
        "both agents count the same minutes: {alone}"
    );
    // Two hours by hand afterwards: all of it is added.
    let fake = Fake::default().beat(ten() + 7_200, 120, "game", "coding");
    read_all(&s, &fake);
    assert_eq!(added_secs(&s), 7_200);
}

fn rows(s: &AppState) -> i64 {
    db::lock(&s.conn)
        .query_row("SELECT COUNT(*) FROM hackatime_spans", [], |r| r.get(0))
        .unwrap()
}

/// Sixty made-up projects, each full of two-minute stretches.
struct Flood;

impl Source for Flood {
    fn get(&self, path: &str) -> Result<(u16, Value), String> {
        let (lo, hi) = match path.contains("start_date=") {
            true => (Fake::time(path, "start_date"), Fake::time(path, "end_date")),
            false => (0.0, 0.0),
        };
        let (lo, hi) = (lo as i64, hi as i64);
        let body = if path.ends_with("trust_factor") {
            json!({"trust_level": "blue"})
        } else if path.contains("/projects?") {
            json!({"projects": (0..MAX_PROJECTS).map(|i| format!("p{i:02}")).collect::<Vec<_>>()})
        } else if path.contains("/spans?") {
            let project = Fake::param(path, "project").unwrap();
            let shift = project[1..].parse::<i64>().unwrap() * 4;
            let spans: Vec<Value> = (0..(hi - lo - shift) / 241)
                .map(|i| lo + shift + i * 241)
                .map(|at| json!({"start_time": at, "end_time": at + 120}))
                .collect();
            json!({ "spans": spans })
        } else {
            json!({ "total_seconds": hi - lo })
        };
        Ok((200, body))
    }
}

#[test]
fn a_flood_of_projects_stays_small_and_quick() {
    let (_, s) = setup();
    let mut at = now();
    let mut slowest = Duration::ZERO;
    for _ in 0..7 {
        let due = next_due(&db::lock(&s.conn), at).unwrap().unwrap();
        let found = read(&Flood, &due, at);
        for (_, list) in &found.as_ref().ok().unwrap().windows {
            assert!(list.len() <= MAX_WINDOW_ROWS);
            assert!(list.windows(2).all(|w| w[0].1 .1 <= w[1].1 .0), "overlap");
        }
        let began = std::time::Instant::now();
        save(&mut db::lock(&s.conn), &due, found, at).unwrap();
        slowest = slowest.max(began.elapsed());
        at += 61;
        make_due(&s);
        assert!(rows(&s) <= MAX_ROWS as i64);
    }
    assert_eq!(rows(&s), MAX_ROWS as i64);
    assert!(link(&db::lock(&s.conn), 1).unwrap().unwrap().partial);
    assert!(slowest < Duration::from_secs(1), "saving took {slowest:?}");
    let began = std::time::Instant::now();
    assert!(added_secs(&s) > 0);
    let took = began.elapsed();
    println!("save {slowest:?}, read {took:?}");
    assert!(took < Duration::from_secs(1), "reading took {took:?}");
    // The newest time is what stays.
    let newest = added(&s).last().unwrap().1;
    assert!(now() - newest < 600, "{newest}");
}

#[test]
fn time_left_out_in_one_step_of_the_walk_stays_marked() {
    let (_, s) = setup();
    let due = |s: &AppState| next_due(&db::lock(&s.conn), i64::MAX).unwrap().unwrap();
    let found = |partial, walk_at| {
        Ok(Read {
            windows: vec![],
            oldest: 0,
            walk_at,
            done: true,
            partial,
        })
    };
    for (partial, walk, want) in [(true, 5, true), (false, 5, true), (false, 6, false)] {
        let d = due(&s);
        save(&mut db::lock(&s.conn), &d, found(partial, walk), 10).unwrap();
        let got = link(&db::lock(&s.conn), 1).unwrap().unwrap().partial;
        assert_eq!(got, want, "{partial} {walk}");
    }
}

#[tokio::test]
async fn why_nothing_is_added_is_not_public() {
    let every_page = [
        "/api/users/luke",
        "/u/luke",
        "/u/luke/game",
        "/api/users/luke/projects/game",
        "/api/v1/users/luke/stats?hackatime=true",
        "/api/v1/users/luke/stats?total_seconds=true&hackatime=true",
        "/api/v1/users/luke/projects/details?hackatime=true",
        "/api/summary?user=luke&interval=all_time&hackatime=true",
        "/api/hackatime/v1/users/luke/summaries?start=2026-01-01&end=2026-01-02&hackatime=true",
    ];
    let (app, s) = setup();
    day(&s, ten(), "game", 60, 0);
    let mut public: Vec<Vec<String>> = Vec::new();
    for status in Status::ALL {
        db::lock(&s.conn)
            .execute(
                "UPDATE hackatime_links SET status = ?1",
                params![status.as_str()],
            )
            .unwrap();
        let mut seen = Vec::new();
        for uri in every_page {
            let (code, body) = call(&app, "GET", uri, None).await;
            assert_eq!(code, StatusCode::OK, "{uri}");
            seen.push(body);
        }
        public.push(seen);
        // The person and a program with a key get the reason.
        let (_, own) = call(&app, "GET", "/api/hackatime", Some("tok")).await;
        let uri = "/api/v1/programs/users/stats?usernames=luke&hackatime=true";
        let (_, program) = call(&app, "GET", uri, Some("key")).await;
        for body in [own, program] {
            assert!(body.contains(&format!("\"{}\"", status.as_str())), "{body}");
        }
    }
    for (status, seen) in Status::ALL.iter().zip(&public) {
        for (uri, (got, first)) in every_page.iter().zip(seen.iter().zip(&public[0])) {
            assert_eq!(got, first, "{uri} differs for {status:?}");
        }
    }
    let v = get_json(&app, "/api/v1/users/luke/stats?hackatime=true").await;
    assert_eq!(v["data"]["ember"]["hackatime"], Status::PUBLIC);
}

#[tokio::test]
async fn the_text_reviewers_copy_has_no_hackatime_time() {
    let (app, s) = setup();
    let id = "1".repeat(32);
    let iv = [(ten() + 3_600, ten() + 7_200)];
    let win = (ten() - 600, ten() + 8_000);
    submit(&s, &id, "game", win, Some(&iv), 100);
    db::lock(&s.conn)
        .execute(
            "UPDATE submissions SET review = json_set(review, '$.card', json('{\"prompts\": 2}'))",
            [],
        )
        .unwrap();
    let copied = |html: &str| {
        let (_, rest) = html.split_once("<textarea").expect("the text to copy");
        rest.split_once("</textarea>").unwrap().0.to_string()
    };
    let uri = format!("/s/{id}");
    let json = format!("/api/submissions/{id}");
    let text = get_json(&app, &json).await["justification"].clone();
    let (_, before) = call(&app, "GET", &uri, None).await;
    read_all(&s, &Fake::default().beat(ten(), 120, "game", "coding"));
    let (_, after) = call(&app, "GET", &uri, None).await;
    assert!(after.contains("Also on Hackatime"));
    assert_eq!(copied(&before), copied(&after));
    assert!(text.is_string());
    assert_eq!(get_json(&app, &json).await["justification"], text);
}

#[tokio::test]
async fn hackatime_names_stay_hidden_until_you_choose_to_show_them() {
    let (app, s) = setup();
    let uri = "/api/hackatime";
    let on = |names: Value| send(&app, "PUT", uri, Some("tok"), names);
    // What a client sees before it turns this on by default.
    call(&app, "DELETE", uri, Some("tok")).await;
    let (_, body) = call(&app, "GET", uri, Some("tok")).await;
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap(),
        json!({"on": false, "names": false})
    );
    let (code, body) = on(json!({"names": false})).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    assert!(body.contains(r#""names":false"#), "{body}");

    // One project Ember already shows, and one only Hackatime has.
    day(&s, ten() - DAY, "game", 600, 0);
    block(&s, ten() - DAY, ten() - DAY + 600, "game", "active");
    let beats = Fake::default().beat(ten(), 60, "game", "coding").beat(
        ten() + 2 * 3_600,
        30,
        "my-diary",
        "coding",
    );
    read_all(&s, &beats);
    assert!(added_secs(&s) > 5_000);

    let since = date(ten() - 3 * DAY);
    let public = [
        "/api/users/luke".to_string(),
        "/u/luke".into(),
        format!("/api/v1/users/luke/stats?hackatime=true&start_date={since}&features=projects"),
        format!("/api/v1/users/luke/projects/details?hackatime=true&start_date={since}"),
        format!("/api/v1/users/luke/heartbeats/spans?hackatime=true&start_date={since}"),
        "/api/hackatime/v1/users/luke/summaries?hackatime=true".into(),
    ];
    let mut named = 0;
    for uri in &public {
        let (code, body) = call(&app, "GET", uri, None).await;
        assert_eq!(code, StatusCode::OK, "{uri}: {body}");
        assert!(!body.contains("my-diary"), "{uri}: {body}");
        named += usize::from(body.contains("Private project"));
    }
    assert!(named >= 4, "the hours are still there");
    let rows = &get_json(&app, "/api/users/luke").await["combined"]["projects"];
    let names: Vec<&str> = rows
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["project"].as_str())
        .collect();
    assert_eq!(names, ["game", "Private project"]);
    // Asking for the name looks like asking for nothing.
    let asked = "/api/v1/users/luke/projects/details?hackatime=true&projects=my-diary";
    assert!(!call(&app, "GET", asked, None).await.1.contains("my-diary"));

    // Choosing to show them, and another computer's default can't undo it.
    on(json!({"names": true})).await;
    let (_, body) = call(&app, "GET", "/api/users/luke", None).await;
    assert!(body.contains("my-diary"));
    on(json!({"names": false})).await;
    let (_, body) = call(&app, "GET", "/api/users/luke", None).await;
    assert!(body.contains("my-diary"));
}

#[tokio::test]
async fn time_while_ember_was_paused_is_left_out() {
    let (app, s) = setup();
    let uri = "/api/hackatime/pauses";
    let put = |pauses: Value| send(&app, "PUT", uri, Some("tok"), json!({ "pauses": pauses }));
    read_all(&s, &Fake::default().beat(ten(), 60, "game", "coding"));
    let all = added_secs(&s);
    assert!(all >= 3_500);

    // Still paused: nothing after it. Resumed: only what lies between.
    assert_eq!(put(json!([[ten() + 600, null]])).await.0, StatusCode::OK);
    assert_eq!(added_secs(&s), 600);
    put(json!([[ten() + 600, ten() + 1_800]])).await;
    assert_eq!(added_secs(&s), all - 1_200);

    for bad in [
        json!("x"),
        json!([[0, 5]]),
        json!([[9, 5]]),
        json!([["a", null]]),
        json!(vec![json!([5, 6]); MAX_PAUSES_SENT + 1]),
    ] {
        assert_eq!(put(bad).await.0, StatusCode::BAD_REQUEST);
    }
    assert_eq!(
        call(&app, "PUT", uri, None).await.0,
        StatusCode::UNAUTHORIZED
    );

    // Turning it off forgets the pauses, and sending one doesn't turn it on.
    call(&app, "DELETE", "/api/hackatime", Some("tok")).await;
    let (_, body) = put(json!([[5, 6]])).await;
    assert!(body.contains(r#""on":false"#), "{body}");
    let left: i64 = db::lock(&s.conn)
        .query_row("SELECT COUNT(*) FROM hackatime_pauses", [], |r| r.get(0))
        .unwrap();
    assert_eq!(left, 0);
}

#[test]
fn a_database_from_before_names_could_be_hidden_still_shows_them() {
    let dir = std::env::temp_dir().join(format!("ember-ht-names-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("e.db");
    let path = path.to_str().unwrap();
    let conn = db::open(path).unwrap();
    db::create_user(&conn, "luke", "tok", 0).unwrap();
    conn.execute_batch(
        "ALTER TABLE hackatime_links DROP COLUMN names;
         INSERT INTO hackatime_links (user_id, since) VALUES (1, 1);",
    )
    .unwrap();
    drop(conn);
    let conn = db::open(path).unwrap();
    assert!(link(&conn, 1).unwrap().unwrap().names);
    drop(conn);
    let _ = std::fs::remove_dir_all(&dir);
}
