use super::*;
use crate::db;
use axum::body::Body;
use axum::http::Request;
use http_body_util::BodyExt;
use tower::ServiceExt;

/// 2026-12-04 05:01 UTC.
const NOW: i64 = 1_796_360_508;
/// Midnight UTC on 2026-12-04.
const MIDNIGHT: i64 = NOW - NOW % 86_400;

/// A card whose week has this much verified time.
fn week(secs: i64) -> CardFacts {
    CardFacts {
        verified_week: secs,
        verified_all: secs,
        ..CardFacts::default()
    }
}

fn new_cache() -> Cache {
    std::sync::Mutex::new(std::collections::HashMap::new())
}

fn bytes(n: u8) -> std::sync::Arc<Vec<u8>> {
    std::sync::Arc::new(vec![n])
}

#[test]
fn cards_are_kept_for_five_minutes_then_redrawn() {
    let cache = new_cache();
    let key = (1, 20_000, false);
    assert!(cache_get(&cache, &key, NOW).is_none());
    cache_put(&cache, key, NOW, bytes(1));
    assert_eq!(*cache_get(&cache, &key, NOW + 299).unwrap(), vec![1]);
    assert!(cache_get(&cache, &key, NOW + 300).is_none(), "expired");
    // Another account, day or format is another card.
    assert!(cache_get(&cache, &(2, 20_000, false), NOW).is_none());
    assert!(cache_get(&cache, &(1, 20_001, false), NOW).is_none());
    assert!(cache_get(&cache, &(1, 20_000, true), NOW).is_none());
}

#[test]
fn the_cache_never_holds_more_than_its_cap() {
    let cache = new_cache();
    for i in 0..(CACHE_CAP as i64 * 3) {
        cache_put(&cache, (i, 1, false), NOW + i, bytes(0));
        assert!(cache.lock().unwrap().len() <= CACHE_CAP);
    }
    // The newest are still there, the oldest were dropped.
    let last = CACHE_CAP as i64 * 3 - 1;
    assert!(cache_get(&cache, &(last, 1, false), NOW + last).is_some());
    assert!(cache_get(&cache, &(0, 1, false), NOW + last).is_none());
    // Expired cards go first, whatever the size.
    cache_put(&cache, (9_999, 1, false), NOW + 100_000, bytes(0));
    assert_eq!(cache.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_second_request_is_served_from_the_cache_but_suspension_still_wins() {
    let conn = db::open(":memory:").unwrap();
    db::create_user(&conn, "luke", "tok", now()).unwrap();
    let luke = db::user_id(&conn, "luke").unwrap().unwrap();
    let state = AppState::new(conn, true);
    let shared = state.conn.clone();
    let app = crate::api::router(state);

    let (_, _, first) = get(&app, "/u/luke/fingerprint.svg").await;
    // New time arrives, but the cached card is served for five minutes.
    block(
        &db::lock(&shared),
        luke,
        "web",
        "cursor",
        now() - 1800,
        now() - 900,
    );
    let (_, _, second) = get(&app, "/u/luke/fingerprint.svg").await;
    assert_eq!(first, second);
    // A suspended account is checked before the cache.
    db::set_suspended(&db::lock(&shared), luke, Some((now(), "test"))).unwrap();
    assert_eq!(
        get(&app, "/u/luke/fingerprint.svg").await.0,
        StatusCode::NOT_FOUND
    );
}

#[test]
fn the_verified_total_only_reads_the_cards_week() {
    let (conn, user) = conn_with("luke");
    let sub = |id: &str, from: i64, to: i64| {
        conn.execute(
            "INSERT INTO submissions (id, user_id, project, created_at, claimed_secs, receipt,
                                      review, win_from, win_to, verified_secs)
             VALUES (?1, ?2, 'web', 0, 600, '{}', '{}', ?3, ?4, 600)",
            rusqlite::params![id, user, from, to],
        )
        .unwrap();
    };
    sub("old", MIDNIGHT - 30 * 86_400, MIDNIGHT - 30 * 86_400 + 600);
    sub("new", MIDNIGHT + 100, MIDNIGHT + 700);
    let week = day_start(local_day(NOW, 0) - 6, 0);
    let total = db::verified_secs_in(&conn, user, &[], week, MIDNIGHT + 86_400).unwrap();
    assert_eq!(total, 600, "the old receipt is outside the week");
    let svg = card_for(&conn, "luke", NOW).unwrap().unwrap();
    assert!(svg.contains(">10m<"), "{svg}");
}

#[test]
fn after_a_quiet_week_the_card_draws_the_last_busy_one() {
    let (conn, user) = conn_with("luke");
    let then = MIDNIGHT - 20 * 86_400;
    block(&conn, user, "web", "cursor", then + 3600, then + 7200);
    let svg = card_for(&conn, "luke", NOW).unwrap().unwrap();
    assert!(
        svg.contains(&format!("fill='{RED}'><title>cursor")),
        "{svg}"
    );
    assert!(svg.contains(">Sat Nov 14<") && !svg.contains(">Fri Dec 4<"));
    // The page itself only draws the real last seven days.
    assert_eq!(profile_week(&conn, user, NOW).unwrap(), "");
}

#[test]
fn a_card_without_verified_time_counts_days_not_hours() {
    let facts = CardFacts {
        days: 12,
        streak: 3,
        ..CardFacts::default()
    };
    let svg = fingerprint_svg("luke", &[], &facts, MIDNIGHT / 86_400, 0);
    assert!(svg.contains(">12 days<") && svg.contains(">3-day streak<"));
    assert!(!svg.contains("verified"), "{svg}");
    let svg = fingerprint_svg("luke", &[], &CardFacts::default(), MIDNIGHT / 86_400, 0);
    assert!(!svg.contains("streak") && !svg.contains("0m"), "{svg}");
}

fn conn_with(user: &str) -> (Connection, i64) {
    let conn = db::open(":memory:").unwrap();
    db::create_user(&conn, user, "tok", NOW - 90 * 86_400).unwrap();
    let id = db::user_id(&conn, user).unwrap().unwrap();
    (conn, id)
}

fn block(conn: &Connection, user: i64, project: &str, tool: &str, start: i64, end: i64) {
    conn.execute(
        "INSERT INTO blocks (user_id, project, start_ts, end_ts, kind, tool)
         VALUES (?1, ?2, ?3, ?4, 'human', ?5)",
        rusqlite::params![user, project, start, end, tool],
    )
    .unwrap();
}

fn bar(from: i64, to: i64, tool: &str, private: bool) -> Bar {
    Bar {
        from,
        to,
        tool: tool.into(),
        project: if private { String::new() } else { "web".into() },
        private,
    }
}

/// The x of the first rect with this fill (and a title).
fn x_of(svg: &str, fill: &str) -> f64 {
    let at = svg.find(&format!("fill='{fill}'><title>")).expect(fill);
    let head = &svg[..at];
    let x = &head[head.rfind("x='").unwrap() + 3..];
    x[..x.find('\'').unwrap()].parse().unwrap()
}

#[test]
fn the_card_is_bars_in_brand_colours_with_the_wordmark_and_tagline() {
    let bars = [
        bar(MIDNIGHT + 3600, MIDNIGHT + 7200, "claude-code", false),
        bar(MIDNIGHT + 8000, MIDNIGHT + 9000, "codex", false),
        bar(MIDNIGHT + 10_000, MIDNIGHT + 11_000, "cursor", false),
        bar(MIDNIGHT + 12_000, MIDNIGHT + 13_000, "git", false),
    ];
    let svg = fingerprint_svg("luke", &bars, &week(3 * 3600), MIDNIGHT / 86_400, 0);
    assert!(svg.starts_with("<svg xmlns='http://www.w3.org/2000/svg'"));
    assert!(svg.ends_with("</svg>"));
    for c in [ORANGE, RED, INK, CREAM, YELLOW, BLUE] {
        assert!(svg.contains(c), "missing {c}");
    }
    assert!(svg.contains(">ember</text>"));
    assert!(svg.contains("Show you did it."));
    assert!(!svg.contains("Show your work"));
    assert!(svg.contains(">3h 00m<") || svg.contains(">3h<"), "{svg}");
    // Seven day labels, oldest first, the last one today (Fri 12-04).
    // (The account's name starts at the same place.)
    assert_eq!(svg.matches("<text x='60' y='").count(), 8);
    assert!(svg.contains(">Fri Dec 4<") && svg.contains(">Sat Nov 28<"));
    // Bars only: no circles, no scripts, nothing from outside, no rival fonts.
    for bad in [
        "<circle", "<ellipse", "<script", "<image", "href", "Funnel", "indigo",
    ] {
        assert!(!svg.contains(bad), "{bad}");
    }
    assert!(svg.matches("<rect").count() > 40);
}

#[test]
fn a_bar_moves_with_the_users_utc_offset() {
    // 08:00 UTC is 10:00 on a +02:00 clock.
    let bars = [bar(MIDNIGHT + 8 * 3600, MIDNIGHT + 9 * 3600, "git", false)];
    let utc = fingerprint_svg("luke", &bars, &week(3600), local_day(NOW, 0), 0);
    let plus2 = fingerprint_svg("luke", &bars, &week(3600), local_day(NOW, 120), 120);
    let (sx, sw) = (170.0, 970.0);
    assert!((x_of(&utc, BLUE) - (sx + sw * 8.0 / 24.0)).abs() < 0.2);
    assert!((x_of(&plus2, BLUE) - (sx + sw * 10.0 / 24.0)).abs() < 0.2);
    // The page strip uses the same clock, and says so in the bar's title.
    let strip = day_strip(&bars, local_day(NOW, 120), 120, "c");
    assert!(strip.contains("10:00-11:00"), "{strip}");
    let strip = day_strip(&bars, local_day(NOW, 0), 0, "c");
    assert!(strip.contains("08:00-09:00"), "{strip}");
    // A negative offset can push the same moment to the day before.
    assert_eq!(local_day(MIDNIGHT + 3600, -120), MIDNIGHT / 86_400 - 1);
}

#[test]
fn a_day_strip_is_inline_svg_with_no_script() {
    let bars = [bar(MIDNIGHT + 3600, MIDNIGHT + 7200, "claude-code", false)];
    let strip = day_strip(&bars, MIDNIGHT / 86_400, 0, "Today");
    assert!(strip.contains("<svg viewBox="));
    assert!(strip.contains(ORANGE) && strip.contains("currentColor"));
    assert!(!strip.contains("<script") && !strip.contains("onload"));
    // A day with nothing draws nothing.
    assert_eq!(day_strip(&bars, MIDNIGHT / 86_400 - 3, 0, "x"), "");
}

#[test]
fn made_up_tool_names_are_never_drawn() {
    let evil = "<script>alert(1)</script>";
    let bars = [bar(MIDNIGHT + 100, MIDNIGHT + 900, evil, false)];
    let svg = fingerprint_svg("luke", &bars, &week(800), MIDNIGHT / 86_400, 0);
    assert!(!svg.contains("alert"));
    assert!(svg.contains(">other<"));
}

#[test]
fn private_projects_are_grey_and_unlabeled() {
    let (conn, user) = conn_with("luke");
    block(
        &conn,
        user,
        "secret-game",
        "claude-code",
        MIDNIGHT + 3600,
        MIDNIGHT + 7200,
    );
    block(
        &conn,
        user,
        "open-web",
        "cursor",
        MIDNIGHT + 10_800,
        MIDNIGHT + 14_400,
    );
    db::set_private(&conn, user, "secret-game", true).unwrap();
    let svg = card_for(&conn, "luke", NOW).unwrap().unwrap();
    // Drawn, in grey, with no name, no tool colour and no title.
    assert!(
        svg.contains(&format!("fill='{PRIVATE_GREY}'></rect>")),
        "{svg}"
    );
    assert!(!svg.contains("secret-game"));
    assert!(!svg.contains("claude-code"));
    assert!(svg.contains(">private<"));
    // The public project is labeled and coloured.
    assert!(svg.contains("open-web"));
    assert!(svg.contains(&format!("fill='{RED}'><title>cursor")));
    // The page strip follows the same rule.
    let strip = profile_week(&conn, user, NOW).unwrap();
    assert!(!strip.contains("secret-game"));
}

#[test]
fn times_are_rounded_to_a_quarter_hour_and_the_agent_is_left_out() {
    let (conn, user) = conn_with("luke");
    block(
        &conn,
        user,
        "web",
        "cursor",
        MIDNIGHT + 3600 + 100,
        MIDNIGHT + 3600 + 200,
    );
    conn.execute(
        "INSERT INTO blocks (user_id, project, start_ts, end_ts, kind, tool)
         VALUES (?1, 'web', ?2, ?3, 'agent', 'claude-code')",
        rusqlite::params![user, MIDNIGHT + 20_000, MIDNIGHT + 30_000],
    )
    .unwrap();
    let bars = load_bars(&conn, user, MIDNIGHT, MIDNIGHT + 86_400, None).unwrap();
    assert_eq!(bars.len(), 1, "agent time is never credited");
    assert_eq!(
        (bars[0].from, bars[0].to),
        (MIDNIGHT + 3600, MIDNIGHT + 4500)
    );
}

/// Three 5-minute stretches are drawn as three quarter hours. A total of the
/// bars (45m) under the page's exact one (15m) would look like a mistake.
#[test]
fn a_strip_gives_no_total_of_its_rounded_bars() {
    let (conn, user) = conn_with("luke");
    for hour in 1..=3 {
        let from = MIDNIGHT + hour * 3600 + 300;
        block(&conn, user, "web", "cursor", from, from + 300);
    }
    let bars = load_bars(&conn, user, MIDNIGHT, MIDNIGHT + 86_400, None).unwrap();
    assert_eq!(covered_secs(&bars, MIDNIGHT, MIDNIGHT + 86_400), 45 * 60);
    let caption = |strip: String| {
        let (_, rest) = strip.split_once("<figcaption class=muted>").unwrap();
        rest.split_once("</figcaption>").unwrap().0.to_string()
    };
    assert_eq!(
        caption(profile_week(&conn, user, MIDNIGHT + 20_000).unwrap()),
        "Start and end times are rounded out to a quarter hour."
    );
    let receipt = caption(receipt_strip(&conn, user, "web", MIDNIGHT + 20_000).unwrap());
    assert!(
        receipt
            .ends_with("this project only. Start and end times are rounded out to a quarter hour."),
        "{receipt}"
    );
    assert!(!receipt.contains("45m"), "{receipt}");
}

#[test]
fn the_receipt_strip_shows_only_that_project() {
    let (conn, user) = conn_with("luke");
    block(
        &conn,
        user,
        "web",
        "cursor",
        MIDNIGHT + 3600,
        MIDNIGHT + 7200,
    );
    block(
        &conn,
        user,
        "other",
        "codex",
        MIDNIGHT + 10_800,
        MIDNIGHT + 14_400,
    );
    let strip = receipt_strip(&conn, user, "web", MIDNIGHT + 8000).unwrap();
    assert!(strip.contains(RED) && !strip.contains(YELLOW));
    assert!(!strip.contains("other"));
    assert_eq!(
        receipt_strip(&conn, user, "none", MIDNIGHT + 8000).unwrap(),
        ""
    );
}

async fn get(app: &axum::Router, uri: &str) -> (StatusCode, axum::http::HeaderMap, String) {
    let res = app
        .clone()
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let (status, headers) = (res.status(), res.headers().clone());
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        headers,
        String::from_utf8_lossy(&bytes).into_owned(),
    )
}

#[tokio::test]
async fn the_card_route_serves_svg_and_hides_suspended_and_missing_users() {
    let conn = db::open(":memory:").unwrap();
    db::create_user(&conn, "luke", "tok", now()).unwrap();
    db::create_user(&conn, "ada", "tok2", now()).unwrap();
    let luke = db::user_id(&conn, "luke").unwrap().unwrap();
    let ada = db::user_id(&conn, "ada").unwrap().unwrap();
    block(&conn, luke, "web", "cursor", now() - 1800, now() - 900);
    block(&conn, ada, "web", "cursor", now() - 1800, now() - 900);
    let state = AppState::new(conn, true);
    let shared = state.conn.clone();
    let app = crate::api::router(state);

    let (code, headers, body) = get(&app, "/u/luke/fingerprint.svg").await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(headers["content-type"], "image/svg+xml; charset=utf-8");
    assert!(headers["content-security-policy"]
        .to_str()
        .unwrap()
        .contains("default-src 'none'"));
    assert!(body.contains("luke") && body.contains("Show you did it."));
    // Case doesn't matter, like the profile.
    assert_eq!(get(&app, "/u/Luke/fingerprint.svg").await.0, StatusCode::OK);

    db::set_suspended(&db::lock(&shared), ada, Some((now(), "test"))).unwrap();
    let (code, _, body) = get(&app, "/u/ada/fingerprint.svg").await;
    assert_eq!(code, StatusCode::NOT_FOUND);
    assert!(!body.contains("<svg"));
    let (code, ..) = get(&app, "/u/nobody/fingerprint.svg").await;
    assert_eq!(code, StatusCode::NOT_FOUND);
    // Unsuspending brings it back.
    db::set_suspended(&db::lock(&shared), ada, None).unwrap();
    assert_eq!(get(&app, "/u/ada/fingerprint.svg").await.0, StatusCode::OK);
}

#[tokio::test]
async fn the_png_is_a_real_1200_by_630_picture_with_the_same_rules() {
    let conn = db::open(":memory:").unwrap();
    db::create_user(&conn, "luke", "tok", now()).unwrap();
    db::create_user(&conn, "ada", "tok2", now()).unwrap();
    let luke = db::user_id(&conn, "luke").unwrap().unwrap();
    let ada = db::user_id(&conn, "ada").unwrap().unwrap();
    block(&conn, luke, "web", "cursor", now() - 1800, now() - 900);
    db::set_suspended(&conn, ada, Some((now(), "test"))).unwrap();
    let app = crate::api::router(AppState::new(conn, true));

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/u/luke/fingerprint.png")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "image/png");
    assert_eq!(res.headers()["cache-control"], "public, max-age=300");
    let png = res.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    // The IHDR chunk holds the width and height.
    assert_eq!(u32::from_be_bytes(png[16..20].try_into().unwrap()), 1200);
    assert_eq!(u32::from_be_bytes(png[20..24].try_into().unwrap()), 630);
    assert!(
        png.len() > 5_000 && png.len() <= MAX_PNG_BYTES,
        "{}",
        png.len()
    );

    assert_eq!(
        get(&app, "/u/ada/fingerprint.png").await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get(&app, "/u/nobody/fingerprint.png").await.0,
        StatusCode::NOT_FOUND
    );
}

#[test]
fn rendering_draws_text_with_the_bundled_font() {
    let with = render_png(&fingerprint_svg(
        "luke",
        &[],
        &week(3600),
        MIDNIGHT / 86_400,
        0,
    ))
    .unwrap();
    let without = render_png(
        &fingerprint_svg("luke", &[], &week(3600), MIDNIGHT / 86_400, 0)
            .replace("<text", "<text visibility='hidden'"),
    )
    .unwrap();
    assert_ne!(with, without, "the words are drawn");
    assert!(render_png("not svg").is_none());
}

#[test]
#[ignore]
fn write_the_sample_png() {
    let day = MIDNIGHT / 86_400;
    let svg = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/fingerprint-sample.svg"
    ))
    .unwrap();
    let _ = day;
    let png = render_png(&svg).unwrap();
    std::fs::write(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../docs/fingerprint-sample.png"
        ),
        png,
    )
    .unwrap();
}

#[tokio::test]
async fn the_profile_page_shows_a_strip_and_points_previews_at_the_card() {
    let conn = db::open(":memory:").unwrap();
    db::create_user(&conn, "luke", "tok", now()).unwrap();
    let luke = db::user_id(&conn, "luke").unwrap().unwrap();
    block(&conn, luke, "web", "claude-code", now() - 1800, now() - 900);
    let app = crate::api::router(AppState::new(conn, true));
    let (code, headers, html) = get(&app, "/u/luke").await;
    assert_eq!(code, StatusCode::OK);
    assert!(html.contains("class='daystrip week'"), "{html}");
    assert!(html.contains("property='og:image' content='/u/luke/fingerprint.png'"));
    assert!(html.contains("twitter:card"));
    // The policy is unchanged.
    assert!(headers["content-security-policy"]
        .to_str()
        .unwrap()
        .contains("script-src 'self' 'unsafe-inline'"));
}

/// Regenerates docs/fingerprint-sample.svg: `cargo test -p ember-server sample -- --ignored`.
#[test]
#[ignore]
fn write_the_sample_card() {
    let day = MIDNIGHT / 86_400;
    let mut bars = Vec::new();
    let tools = ["claude-code", "cursor", "codex", "git"];
    for d in 0..7i64 {
        let start = day_start(day - 6 + d, 120);
        for k in 0..(3 + d % 3) {
            let at = start + (8 + k * 3) * 3600 + d * 600;
            let tool = tools[((d + k) % 4) as usize];
            bars.push(Bar {
                from: at,
                to: at + 2400 + k * 900,
                tool: tool.into(),
                project: "web".into(),
                private: false,
            });
        }
        bars.push(Bar {
            from: start + 21 * 3600,
            to: start + 21 * 3600 + 2700,
            tool: String::new(),
            project: String::new(),
            private: true,
        });
    }
    let svg = fingerprint_svg("sample", &bars, &week(31 * 3600 + 20 * 60), day, 120);
    std::fs::write(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../docs/fingerprint-sample.svg"
        ),
        svg,
    )
    .unwrap();
}
