use super::*;
use crate::api::router;
use axum::body::Body;
use axum::http::Request;
use ember_core::pushed::beats;
use http_body_util::BodyExt;
use tower::ServiceExt;

/// luke (token `tok`) and sam (`tok2`), on a server that has this on.
fn setup() -> (Router, AppState) {
    let conn = db::open(":memory:").unwrap();
    db::create_user(&conn, "luke", "tok", 0).unwrap();
    db::create_user(&conn, "sam", "tok2", 0).unwrap();
    configure(&conn, Some("on")).unwrap();
    let state = AppState::new(conn, true);
    (router(state.clone()), state)
}

/// Midnight UTC, `n` days ago.
fn midnight(n: i64) -> i64 {
    (now().div_euclid(DAY) - n) * DAY
}

/// 10:00 UTC three days ago: over long enough at any time of day.
fn ten() -> i64 {
    midnight(3) + 10 * 3_600
}

fn sql(s: &AppState, text: &str) {
    db::lock(&s.conn).execute_batch(text).unwrap();
}

/// Credited time on the clock, with a day total to match.
fn work(s: &AppState, project: &str, start: i64, secs: i64) {
    block(s, project, start, start + secs, "human");
    credit(s, project, start, secs);
}

fn block(s: &AppState, project: &str, start: i64, end: i64, kind: &str) {
    db::lock(&s.conn)
        .execute(
            "INSERT INTO blocks (user_id, project, start_ts, end_ts, kind, tool)
             VALUES (1, ?1, ?2, ?3, ?4, 'claude-code')",
            params![project, start, end, kind],
        )
        .unwrap();
}

fn credit(s: &AppState, project: &str, ts: i64, secs: i64) {
    db::lock(&s.conn)
        .execute(
            "INSERT INTO days VALUES (1, ?1, ?2, ?3, 0, 0, 1, 0)
             ON CONFLICT DO UPDATE SET credited_secs = credited_secs + excluded.credited_secs",
            params![project, ember_core::utc_date(ts), secs],
        )
        .unwrap();
}

fn chose(s: &AppState, project: &str, since: i64) {
    db::lock(&s.conn)
        .execute(
            "INSERT OR REPLACE INTO hackatime_send VALUES (1, ?1, ?2)",
            params![project, since],
        )
        .unwrap();
}

async fn send(
    app: &Router,
    method: &str,
    path: &str,
    token: &str,
    body: Value,
) -> (StatusCode, Value) {
    let body = match body {
        Value::Null => Body::empty(),
        v => Body::from(v.to_string()),
    };
    let req = Request::builder()
        .method(method)
        .uri(format!("/api/hackatime/send{path}"))
        .header("authorization", format!("Bearer {token}"))
        .body(body)
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let code = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    (code, serde_json::from_str(&text).unwrap_or(json!(text)))
}

fn list(v: &Value) -> Vec<Stretch> {
    v["stretches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| {
            let at = |k: &str| x[k].as_i64().unwrap();
            let project = x["project"].as_str().unwrap().to_string();
            (project, (at("start"), at("end")))
        })
        .collect()
}

async fn open(app: &Router) -> Vec<Stretch> {
    let (code, v) = send(app, "GET", "", "tok", Value::Null).await;
    assert_eq!(code, StatusCode::OK, "{v}");
    list(&v)
}

/// What a computer does: send all that is open, except when Hackatime is busy.
async fn run(app: &Router, busy: &[Iv]) -> Vec<Stretch> {
    let got = claim_only(app, busy).await;
    let done: Vec<Value> = got.iter().map(|(_, (s, e))| json!([s, e])).collect();
    let (code, _) = send(app, "POST", "/done", "tok", json!({ "stretches": done })).await;
    assert_eq!(code, StatusCode::OK);
    got
}

async fn claim_only(app: &Router, busy: &[Iv]) -> Vec<Stretch> {
    let claims: Vec<Value> = open(app)
        .await
        .iter()
        .map(|(p, iv)| {
            json!({"project": p, "start": iv.0, "end": iv.1,
                   "keep": intervals::subtract(&[*iv], busy)})
        })
        .collect();
    let (code, v) = send(app, "POST", "/claim", "tok", json!({ "stretches": claims })).await;
    assert_eq!(code, StatusCode::OK, "{v}");
    list(&v)
}

/// `run` without the routes, which allow only so many requests a minute.
fn run_direct(s: &AppState, at: i64, busy: &[Iv], confirm: bool) -> Vec<Stretch> {
    let conn = db::lock(&s.conn);
    let c = Credited::load(&conn, 1, at).unwrap();
    let claims: Vec<_> = sendable(&conn, 1, &c)
        .unwrap()
        .send
        .into_iter()
        .map(|(p, iv)| ((p, iv), intervals::subtract(&[iv], busy)))
        .collect();
    write_claims(&conn, 1, &c, &claims).unwrap();
    let got = unconfirmed(&conn, 1, &c).unwrap();
    if confirm {
        conn.execute(
            "UPDATE hackatime_sent SET state = 'sent' WHERE state = 'claimed'",
            [],
        )
        .unwrap();
    }
    got
}

fn secs(l: &[Stretch]) -> i64 {
    l.iter().map(|(_, (s, e))| e - s).sum()
}

fn p(project: &str, start: i64, end: i64) -> Stretch {
    (project.into(), (start, end))
}

#[tokio::test]
async fn off_unless_the_server_and_the_person_say_so() {
    let (app, s) = setup();
    work(&s, "game", ten(), 3_600);
    // The server allows it, the person never chose.
    assert!(open(&app).await.is_empty());
    chose(&s, "game", 0);
    assert_eq!(open(&app).await, [p("game", ten(), ten() + 3_600)]);
    // The default for a server is off, whatever people chose before.
    configure(&db::lock(&s.conn), None).unwrap();
    let (_, v) = send(&app, "GET", "", "tok", Value::Null).await;
    assert_eq!(v["available"], false);
    assert!(list(&v).is_empty());
    let claims = json!({"stretches": [{"project": "game", "start": ten(),
        "end": ten() + 3_600, "keep": [[ten(), ten() + 3_600]]}]});
    for (method, path, body) in [
        ("PUT", "", json!({"project": "game"})),
        ("POST", "/claim", claims),
    ] {
        let (code, _) = send(&app, method, path, "tok", body).await;
        assert_eq!(code, StatusCode::NOT_FOUND, "{method} {path}");
    }
    let conn = db::lock(&s.conn);
    assert!(configure(&conn, Some("yes please")).is_err());
    assert!(!configure(&conn, Some("off")).unwrap());
}

#[tokio::test]
async fn choosing_a_project_starts_now_and_keeps_its_start() {
    let (app, s) = setup();
    work(&s, "game", ten(), 3_600);
    let (code, v) = send(&app, "PUT", "", "tok", json!({"project": "game"})).await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert_eq!(
        v["projects"],
        json!([{"project": "game", "private": false, "sent_secs": 0}])
    );
    // Hours from before stay here.
    assert!(open(&app).await.is_empty());
    // Choosing it again doesn't move the start.
    chose(&s, "game", 5);
    send(&app, "PUT", "", "tok", json!({"project": "game"})).await;
    assert_eq!(open(&app).await.len(), 1);

    let (code, _) = send(&app, "PUT", "", "tok", json!({"project": "typo"})).await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    let (code, _) = send(&app, "PUT", "", "nobody", json!({"project": "game"})).await;
    assert_eq!(code, StatusCode::UNAUTHORIZED);
    // Someone else's account knows nothing of it.
    let (_, v) = send(&app, "GET", "", "tok2", Value::Null).await;
    assert_eq!((&v["projects"], list(&v).len()), (&json!([]), 0));
}

#[tokio::test]
async fn private_projects_are_never_sent() {
    let (app, s) = setup();
    work(&s, "game", ten(), 3_600);
    db::set_private(&db::lock(&s.conn), 1, "game", true).unwrap();
    let (code, _) = send(&app, "PUT", "", "tok", json!({"project": "game"})).await;
    assert_eq!(code, StatusCode::CONFLICT);
    db::set_private(&db::lock(&s.conn), 1, "game", false).unwrap();
    chose(&s, "game", 0);
    // Claimed, and made private before it was sent.
    assert_eq!(claim_only(&app, &[]).await.len(), 1);
    db::set_private(&db::lock(&s.conn), 1, "game", true).unwrap();
    assert!(claim_only(&app, &[]).await.is_empty());
}

#[tokio::test]
async fn only_credited_time_of_chosen_projects_on_finished_days() {
    let (app, s) = setup();
    chose(&s, "game", ten() + 600);
    // Credited, but it starts before the project was chosen.
    work(&s, "game", ten(), 1_800);
    // The AI alone, another project, and today.
    block(&s, "game", ten() + 7_200, ten() + 9_000, "agent");
    work(&s, "other", ten() + 10_000, 3_000);
    work(&s, "game", now() - 900, 600);
    assert_eq!(open(&app).await, [p("game", ten() + 600, ten() + 1_800)]);
}

#[tokio::test]
async fn never_more_than_was_credited_on_a_day() {
    let (app, s) = setup();
    chose(&s, "game", 0);
    // Blocks bridge short gaps: an hour on the clock, 50 minutes credited.
    block(&s, "game", ten(), ten() + 3_600, "human");
    credit(&s, "game", ten(), 3_000);
    assert_eq!(secs(&run(&app, &[]).await), 3_000);
    assert!(open(&app).await.is_empty());

    // The project was chosen in the middle: all bridged time may be after that.
    let next = ten() - DAY;
    block(&s, "web", next, next + 3_600, "human");
    credit(&s, "web", next, 3_000);
    chose(&s, "web", next + 1_800);
    assert_eq!(secs(&open(&app).await), 1_200);
}

#[tokio::test]
async fn no_minute_goes_twice_not_even_after_a_move_or_off_and_on() {
    let (app, s) = setup();
    chose(&s, "game", 0);
    chose(&s, "web", 0);
    work(&s, "game", ten(), 3_600);
    assert_eq!(run(&app, &[]).await.len(), 1);
    assert!(run(&app, &[]).await.is_empty());

    // A second computer had an hour that overlaps it by half.
    work(&s, "web", ten() + 1_800, 3_600);
    assert_eq!(
        run(&app, &[]).await,
        [p("web", ten() + 3_600, ten() + 5_400)]
    );

    // All of it is moved to `web`.
    sql(
        &s,
        "UPDATE blocks SET project = 'web';
         UPDATE days SET credited_secs = 7200 WHERE project = 'web';
         DELETE FROM days WHERE project = 'game';",
    );
    assert!(open(&app).await.is_empty());
    let (code, v) = send(&app, "DELETE", "", "tok", Value::Null).await;
    assert_eq!((code, &v["projects"]), (StatusCode::OK, &json!([])));
    chose(&s, "web", 0);
    assert!(open(&app).await.is_empty());
}

#[tokio::test]
async fn what_hackatime_already_has_stays_out_for_good() {
    let (app, s) = setup();
    chose(&s, "game", 0);
    work(&s, "game", ten(), 3_600);
    let got = run(&app, &[(ten() + 600, ten() + 1_200)]).await;
    assert_eq!(
        got,
        [
            p("game", ten(), ten() + 600),
            p("game", ten() + 1_200, ten() + 3_600)
        ]
    );
    // Also if those heartbeats are gone the next time.
    assert!(open(&app).await.is_empty());
    let (_, v) = send(&app, "GET", "", "tok", Value::Null).await;
    assert_eq!(v["projects"][0]["sent_secs"], 3_000);
}

#[tokio::test]
async fn a_claim_that_was_never_confirmed_comes_back_the_same() {
    let (app, s) = setup();
    chose(&s, "game", 0);
    work(&s, "game", ten(), 3_600);
    let first = claim_only(&app, &[]).await;
    assert_eq!(first, [p("game", ten(), ten() + 3_600)]);
    // The computer died. The next one, and a second computer, get the same.
    assert!(open(&app).await.is_empty());
    assert_eq!(run(&app, &[]).await, first);
    assert!(run(&app, &[]).await.is_empty());

    // Claimed, and then that time was no longer credited.
    work(&s, "game", ten() + 8_000, 1_000);
    assert_eq!(claim_only(&app, &[]).await.len(), 1);
    sql(
        &s,
        &format!("DELETE FROM blocks WHERE start_ts = {}", ten() + 8_000),
    );
    assert!(claim_only(&app, &[]).await.is_empty());
}

#[tokio::test]
async fn credit_that_shrank_after_it_was_sent_comes_off_later_time() {
    let (app, s) = setup();
    chose(&s, "game", 0);
    work(&s, "game", ten() - DAY, 3_600);
    assert_eq!(secs(&run(&app, &[]).await), 3_600);
    // A later sync takes back 1,000 seconds of that day.
    sql(&s, "UPDATE days SET credited_secs = 2600");
    work(&s, "game", ten(), 3_600);
    assert_eq!(secs(&run(&app, &[]).await), 2_600);
    // All days together: exactly what is credited now.
    assert!(open(&app).await.is_empty());
}

/// Time that paid for a day with too much stays here, also once that day is
/// longer ago than anything that may still be sent.
#[test]
fn time_that_was_held_back_is_never_sent_later() {
    let (_, s) = setup();
    chose(&s, "game", 0);
    let day = ten() - 20 * DAY;
    let go = |days: i64| secs(&run_direct(&s, day + days * DAY, &[], true));
    work(&s, "game", day, 3_600);
    assert_eq!(go(1), 3_600);
    sql(&s, "UPDATE days SET credited_secs = 0");
    work(&s, "game", day + 5 * DAY, 3_600);
    for later in 6..20 {
        assert_eq!(go(later), 0, "{later} days later");
    }
    // It was paid for once. What comes after is sent.
    work(&s, "game", day + 18 * DAY, 3_600);
    assert_eq!(go(19), 3_600);

    // Now none of the 7,200 sent is credited, and there is nothing to pay
    // with until long after.
    sql(&s, "UPDATE days SET credited_secs = 0");
    work(&s, "game", day + 60 * DAY, 9_000);
    assert_eq!(go(61), 9_000 - 7_200);
}

/// Old totals stay on the days of the old time zone. That isn't too much sent.
#[test]
fn another_time_zone_holds_nothing_back() {
    let (_, s) = setup();
    sql(&s, "UPDATE users SET utc_offset_minutes = 480 WHERE id = 1");
    chose(&s, "game", 0);
    let day = midnight(40);
    for d in 0..5 {
        // 09:00 to 10:00 in China, which is the evening before in California.
        work(&s, "game", day + d * DAY + 3_600, 3_600);
    }
    assert_eq!(secs(&run_direct(&s, day + 6 * DAY, &[], true)), 5 * 3_600);
    sql(
        &s,
        "UPDATE users SET utc_offset_minutes = -480 WHERE id = 1",
    );
    work(&s, "game", day + 20 * DAY + 20 * 3_600, 3_600);
    assert_eq!(secs(&run_direct(&s, day + 22 * DAY, &[], true)), 3_600);
}

#[tokio::test]
async fn held_receipts_keep_their_time_here() {
    let (app, s) = setup();
    chose(&s, "game", 0);
    work(&s, "game", ten(), 3_600);
    let hold = |id: &str, iv: Iv, held: bool| {
        sql(
            &s,
            &format!(
                "INSERT INTO submissions (id, user_id, project, created_at, claimed_secs, receipt,
                     review, win_from, win_to, first_ts, last_ts, intervals)
                 VALUES ('{id}', 1, 'game', {at}, 60, '{{}}', '{{\"held\":{held}}}',
                     {a}, {b}, {a}, {b}, '[[{a},{b}]]')",
                at = iv.1,
                a = iv.0,
                b = iv.1
            ),
        );
    };
    hold("fine", (ten(), ten() + 600), false);
    hold("held", (ten() + 1_200, ten() + 3_600), true);
    assert_eq!(open(&app).await, [p("game", ten(), ten() + 1_200)]);
}

#[tokio::test]
async fn a_claim_can_only_name_what_is_open() {
    let (app, s) = setup();
    chose(&s, "game", 0);
    work(&s, "game", ten(), 3_600);
    let (a, b) = (ten(), ten() + 3_600);
    let one = |project: &str, s: i64, e: i64, keep: Value| json!({"stretches": [{"project": project, "start": s, "end": e, "keep": keep}]});
    for body in [
        one("game", a, b + 600, json!([[a, b + 600]])),
        one("other", a, b, json!([[a, b]])),
    ] {
        let (code, v) = send(&app, "POST", "/claim", "tok", body).await;
        assert_eq!((code, list(&v).len()), (StatusCode::OK, 0));
    }
    for body in [
        json!({}),
        one("game", a, b, json!([[b, a]])),
        one("game", a, b, json!("all")),
    ] {
        let (code, _) = send(&app, "POST", "/claim", "tok", body).await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
    }
    // More than the stretch: cut to it. The same one twice: once.
    let mut twice = one("game", a, b, json!([[a - 9_000, b + 9_000]]));
    let same = twice["stretches"][0].clone();
    twice["stretches"].as_array_mut().unwrap().push(same);
    let (_, v) = send(&app, "POST", "/claim", "tok", twice).await;
    assert_eq!(list(&v), [p("game", a, b)]);
    // Confirming something nobody claimed changes nothing.
    let (code, _) = send(
        &app,
        "POST",
        "/done",
        "tok2",
        json!({"stretches": [[a, b]]}),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(claim_only(&app, &[]).await.len(), 1);
}

/// Days are the person's own, so nothing is sent before their day is over, and
/// no stretch runs over their midnight.
#[tokio::test]
async fn days_are_the_persons_own() {
    let (app, s) = setup();
    sql(&s, "UPDATE users SET utc_offset_minutes = 480 WHERE id = 1");
    chose(&s, "game", 0);
    // 23:30 to 00:30 in China.
    let night = midnight(3) + 16 * 3_600;
    block(&s, "game", night - 1_800, night + 1_800, "human");
    credit(&s, "game", night - DAY, 1_800); // that date, in China
    credit(&s, "game", night + DAY, 0);
    sql(
        &s,
        &format!(
            "UPDATE days SET date = '{}' WHERE credited_secs = 1800;
             UPDATE days SET date = '{}', credited_secs = 1800 WHERE credited_secs = 0;",
            ember_core::utc_date(midnight(3)),
            ember_core::utc_date(midnight(2)),
        ),
    );
    assert_eq!(
        open(&app).await,
        [
            p("game", night - 1_800, night),
            p("game", night, night + 1_800)
        ]
    );
}

/// Seconds Hackatime counts for a project after these stretches were sent.
fn counted(sent: &[Stretch], project: &str) -> i64 {
    let mut times: Vec<i64> = sent
        .iter()
        .filter(|x| x.0 == project)
        .flat_map(|(_, (s, e))| beats(*s, *e))
        .collect();
    times.push(0); // an old heartbeat, so the first one counts too
    times.sort_unstable();
    times.windows(2).map(|w| (w[1] - w[0]).min(120)).sum()
}

/// Two months of random days, late syncs, days that lose credit, trips, busy
/// times and lost answers. Whenever something is sent, Hackatime then counts
/// no more for that project than Ember credits, and no two stretches overlap.
#[test]
fn hackatime_never_counts_more_than_ember_credited() {
    let mut seed = 11u64;
    let mut rand = |n: i64| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        ((seed >> 33) as i64) % n
    };
    let (mut total, mut shrunk) = (0, 0);
    for _ in 0..25 {
        let (_, s) = setup();
        let mut at = midnight(70);
        for project in ["a", "b"] {
            chose(&s, project, at - rand(6 * DAY));
        }
        let mut sent: Vec<Stretch> = Vec::new();
        for _ in 0..20 {
            // A late sync of one day of one project, from some computer.
            let project = ["a", "b", "c"][rand(3) as usize];
            let mut start = at - (2 + rand(6)) * DAY;
            let end = start + DAY;
            while start < end - 6_000 {
                let len = 30 + rand(5_000);
                let kind = ["human", "inferred"][rand(2) as usize];
                block(&s, project, start, start + len, kind);
                credit(&s, project, start, len - rand(len.min(400)));
                start += len + rand(20_000);
            }
            // Some day, maybe long ago, loses credit.
            if rand(3) == 0 {
                let date = ember_core::utc_date(at - rand(30) * DAY);
                sql(
                    &s,
                    &format!(
                        "UPDATE days SET credited_secs = credited_secs / {} WHERE date = '{date}'",
                        2 + rand(5)
                    ),
                );
            }
            if rand(8) == 0 {
                let offset = [-480, 0, 480][rand(3) as usize];
                sql(
                    &s,
                    &format!("UPDATE users SET utc_offset_minutes = {offset}"),
                );
            }
            let a = at - rand(8 * DAY);
            let busy = [(a, a + rand(DAY))];
            let before = sent.clone();
            sent.extend(run_direct(&s, at, &busy, rand(3) > 0));
            sent.sort();
            sent.dedup();
            for project in ["a", "b", "c"] {
                let credited: i64 = db::lock(&s.conn)
                    .query_row(
                        "SELECT COALESCE(SUM(credited_secs), 0) FROM days WHERE project = ?1",
                        params![project],
                        |r| r.get(0),
                    )
                    .unwrap();
                let now = counted(&sent, project);
                if now != counted(&before, project) {
                    assert!(project != "c" && now <= credited, "{project}");
                } else if now > credited {
                    shrunk += 1;
                }
            }
            at += rand(5) * DAY;
        }
        total += secs(&sent);
        let mut clock: Vec<Iv> = sent.iter().map(|x| x.1).collect();
        clock.sort_unstable();
        assert!(clock.windows(2).all(|w| w[0].1 <= w[1].0), "overlap");
    }
    assert!(
        total > 100 * 3_600 && shrunk > 0,
        "the test tried next to nothing: {total} s, {shrunk}"
    );
}
