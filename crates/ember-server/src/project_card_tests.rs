use super::*;
use axum::body::Body;
use axum::http::Request;
use http_body_util::BodyExt;
use tower::ServiceExt;

fn conn() -> (Connection, i64) {
    let conn = db::open(":memory:").unwrap();
    db::create_user(&conn, "luke", "tok", now()).unwrap();
    let id = db::user_id(&conn, "luke").unwrap().unwrap();
    (conn, id)
}

fn day(conn: &Connection, user: i64, project: &str, date: &str, secs: i64) {
    conn.execute(
        "INSERT INTO days (user_id, project, date, credited_secs, inferred_secs,
             agent_alone_secs, prompts, generic_prompts)
         VALUES (?1, ?2, ?3, ?4, 0, 0, 0, 0)",
        params![user, project, date, secs],
    )
    .unwrap();
}

fn receipt(conn: &Connection, user: i64, id: &str, project: &str, from: i64, secs: i64) {
    conn.execute(
        "INSERT INTO submissions (id, user_id, project, created_at, claimed_secs, receipt,
             review, win_from, win_to, verified_secs)
         VALUES (?1, ?2, ?3, 0, ?5, '{}', '{}', ?4, ?4 + ?5, ?5)",
        params![id, user, project, from, secs],
    )
    .unwrap();
}

async fn get_png(app: &Router, uri: &str) -> (StatusCode, Vec<u8>) {
    let res = app
        .clone()
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let code = res.status();
    let body = res.into_body().collect().await.unwrap().to_bytes();
    (code, body.to_vec())
}

#[test]
fn the_card_gives_hours_only_when_they_are_verified() {
    let (conn, user) = conn();
    day(&conn, user, "game", "2026-12-01", 7_200);
    day(&conn, user, "game", "2026-12-04", 3_600);
    let svg = load(&conn, user, "luke", "game").unwrap().unwrap();
    assert!(svg.contains(">game<") && svg.contains(">by luke<"), "{svg}");
    assert!(svg.contains(">2 days<") && svg.contains(">with time logged<"));
    assert!(!svg.contains("verified") && !svg.contains("3h"), "{svg}");
    let last = crate::live::day_number("2026-12-04").unwrap();
    assert!(
        svg.contains(&format!(">{}<", date(last))),
        "ends on the last active day"
    );

    receipt(&conn, user, "s1", "game", 1_000, 5_400);
    let svg = load(&conn, user, "luke", "game").unwrap().unwrap();
    assert!(svg.contains(">1h 30m<") && svg.contains(">verified<"));
    assert!(load(&conn, user, "luke", "nope").unwrap().is_none());
}

#[test]
fn any_name_makes_a_card_that_draws() {
    let (conn, user) = conn();
    let long = "a-very-long-name-".repeat(6);
    for name in [
        "</text><script>x",
        "\u{6e38}\u{620f}",
        "a\u{1}b",
        "  ",
        &long,
    ] {
        day(&conn, user, name, "2026-12-01", 7_200);
        let svg = load(&conn, user, "luke", name).unwrap().unwrap();
        assert!(!svg.contains("<script"), "{svg}");
        assert!(graphics::render_png(&svg).is_some(), "{name:?}");
    }
    assert!(drawable("\u{6e38}\u{620f}").is_none());
    let (short, _) = drawable(&long).unwrap();
    assert!(short.ends_with("...") && short.len() < 60, "{short}");
    // The widest letters still stay clear of the total.
    let (wide, size) = drawable(&"W".repeat(60)).unwrap();
    assert!((wide.len() - 3) as f64 * size < 700.0, "{wide} at {size}");
    assert_eq!(drawable("game").unwrap(), ("game".to_string(), 68.0));
}

#[tokio::test]
async fn private_projects_and_suspended_accounts_have_no_card() {
    let (conn, user) = conn();
    day(&conn, user, "game", "2026-12-01", 7_200);
    let state = AppState::new(conn, true);
    let shared = state.conn.clone();
    let app = crate::api::router(state);
    let uri = "/u/luke/game/card.png";
    let (code, png) = get_png(&app, uri).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(&png[1..4], b"PNG");
    assert_eq!(
        get_png(&app, "/u/luke/nope/card.png").await.0,
        StatusCode::NOT_FOUND
    );
    // The finished card is cached, but hiding the project hides it at once.
    db::set_private(&db::lock(&shared), user, "game", true).unwrap();
    assert_eq!(get_png(&app, uri).await.0, StatusCode::NOT_FOUND);
    db::set_private(&db::lock(&shared), user, "game", false).unwrap();
    assert_eq!(get_png(&app, uri).await.0, StatusCode::OK);
    db::set_suspended(&db::lock(&shared), user, Some((now(), "test"))).unwrap();
    assert_eq!(get_png(&app, uri).await.0, StatusCode::NOT_FOUND);
}

#[test]
fn verified_projects_leave_private_ones_out() {
    let (conn, user) = conn();
    receipt(&conn, user, "a", "small", 1_000, 600);
    receipt(&conn, user, "b", "big<b>", 10_000, 7_200);
    receipt(&conn, user, "c", "secret", 90_000, 9_000);
    receipt(&conn, user, "d", "held", 200_000, 0);
    db::set_private(&conn, user, "secret", true).unwrap();
    let got = verified(&conn, user).unwrap();
    let names: Vec<_> = got.iter().map(|p| (p.project.as_str(), p.secs)).collect();
    assert_eq!(names, [("big<b>", 7_200), ("small", 600)]);
    let html = verified_html("luke", &got);
    assert!(html.contains("big&lt;b&gt;") && !html.contains("secret"));
    assert_eq!(verified_html("luke", &[]), "");
}

/// The page, its preview tags and its Share section, for someone with verified
/// time, someone without, and someone new.
#[tokio::test]
async fn pages_lead_with_what_is_true_and_can_be_shared() {
    let (conn, user) = conn();
    let app = |conn| {
        let state = AppState::new(conn, true);
        (state.conn.clone(), crate::api::router(state))
    };
    let (shared, app) = app(conn);
    let page = |uri: &'static str| {
        let app = app.clone();
        async move { String::from_utf8(get_png(&app, uri).await.1).unwrap() }
    };
    let html = page("/u/luke").await;
    assert!(html.contains("No time logged yet.") && !html.contains("class=share"));

    day(&db::lock(&shared), user, "game", "2026-12-01", 7_200);
    let html = page("/u/luke").await;
    assert!(html.contains(
        "<p class=today>2h 00m</p><p class=muted>logged, all time. None of it is verified yet."
    ));
    assert!(html.contains("class=share"));
    // A preview gives no hours that aren't verified.
    assert!(
        html.contains("og:description' content='1 day building'"),
        "{html}"
    );

    receipt(&db::lock(&shared), user, "a", "game", 1_000, 3_600);
    let html = page("/u/luke").await;
    assert!(html.contains("<p class=today>1h 00m</p><p class=muted>backed by receipts"));
    assert!(html.contains("Verified projects"));
    let html = page("/u/luke/game").await;
    assert!(html.contains("og:image' content='/u/luke/game/card.png'"));
    assert!(html.contains("og:title' content='game by luke on Ember'"));
    assert!(html.contains("[![ember](/badge/luke/game.svg)](/u/luke/game)"));
}
