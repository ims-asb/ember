use super::*;
use crate::api;

use crate::auth;
use axum::body::Body;
use axum::http::Request as HttpRequest;
use http_body_util::BodyExt;
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

/// Signs in whoever the code names: `luke` is Slack member `ULUKE`.
struct FakeHackClub;

impl auth::Provider for FakeHackClub {
    fn authorize_url(&self, state: &str) -> String {
        format!("https://auth.example/authorize?state={state}")
    }
    fn identity(&self, code: &str) -> Result<Identity, String> {
        Ok(Identity {
            id: format!("ident!{code}"),
            first_name: Some(code.into()),
            slack_id: (code != "noslack").then(|| format!("U{}", code.to_uppercase())),
        })
    }
}

struct Site {
    app: Router,
    conn: Arc<Mutex<Connection>>,
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: String,
}

/// One browser: its cookies, and the CSRF token of the page it last saw.
#[derive(Default)]
struct Browser {
    cookies: std::collections::BTreeMap<String, String>,
}

impl Site {
    fn new(approvers: &str) -> Site {
        let state = AppState::new(db::open(":memory:").unwrap(), true)
            .with_hackclub(Arc::new(FakeHackClub), "https://ember.example")
            .with_program_approvers(parse_approvers(Some(approvers)).unwrap());
        Site {
            conn: state.conn.clone(),
            app: api::router(state),
        }
    }

    async fn send(&self, b: &mut Browser, method: &str, uri: &str, form: &str) -> Reply {
        let cookies: Vec<String> = b.cookies.iter().map(|(k, v)| format!("{k}={v}")).collect();
        let mut req = HttpRequest::builder().method(method).uri(uri);
        if !cookies.is_empty() {
            req = req.header("cookie", cookies.join("; "));
        }
        if method == "POST" {
            req = req.header("content-type", "application/x-www-form-urlencoded");
        }
        let req = req.body(Body::from(form.to_string())).unwrap();
        let res = self.app.clone().oneshot(req).await.unwrap();
        let (status, headers) = (res.status(), res.headers().clone());
        for c in headers.get_all("set-cookie") {
            let (k, v) = c.to_str().unwrap().split_once('=').unwrap();
            let v = v.split(';').next().unwrap();
            if v.is_empty() {
                b.cookies.remove(k);
            } else {
                b.cookies.insert(k.into(), v.into());
            }
        }
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        Reply {
            status,
            headers,
            body: String::from_utf8(bytes.to_vec()).unwrap(),
        }
    }

    async fn page(&self, b: &mut Browser) -> String {
        let r = self.send(b, "GET", "/programs", "").await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        r.body
    }

    async fn try_sign_in(&self, who: &str) -> (Browser, Reply) {
        let mut b = Browser::default();
        let r = self
            .send(&mut b, "GET", "/auth/login?for=programs", "")
            .await;
        let to = r.headers["location"].to_str().unwrap();
        let state = to.split_once("state=").unwrap().1.to_string();
        let r = self
            .send(
                &mut b,
                "GET",
                &format!("/auth/callback?code={who}&state={state}"),
                "",
            )
            .await;
        (b, r)
    }

    async fn sign_in(&self, who: &str) -> Browser {
        let (b, r) = self.try_sign_in(who).await;
        assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
        assert_eq!(r.headers["location"], "/programs");
        assert!(b.cookies.contains_key(COOKIE));
        b
    }

    /// Send a form the way the page would, with the session's own token.
    async fn post(&self, b: &mut Browser, to: &str, form: &str) -> Reply {
        let html = self.page(b).await;
        let csrf = html
            .split_once("name=csrf value='")
            .map(|(_, rest)| rest.split('\'').next().unwrap().to_string())
            .unwrap_or_default();
        self.send(
            b,
            "POST",
            &format!("/programs/{to}"),
            &format!("csrf={csrf}&{form}"),
        )
        .await
    }

    fn count(&self, sql: &str) -> i64 {
        db::lock(&self.conn)
            .query_row(sql, [], |r| r.get(0))
            .unwrap()
    }
}

const TTY: &str =
    "slug=tty&name=TTY&url=https%3A%2F%2Ftty.hackclub.com&about=Terminal+apps%2C+hours+for+review";

fn key_in(html: &str) -> String {
    let at = html.find("ember_pk_").expect("a key on the page");
    html[at..at + "ember_pk_".len() + 64].to_string()
}

#[tokio::test]
async fn an_organizer_gets_a_key_after_one_approval() {
    let site = Site::new("ULUKE");
    let mut org = site.sign_in("tess").await;
    let r = site.post(&mut org, "request", TTY).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let html = site.page(&mut org).await;
    assert!(html.contains("Waiting for a yes"), "{html}");
    assert!(html.contains("https://ember.example/programs"));
    assert!(html.contains("/team/ULUKE"), "says who to ask");
    assert!(!html.contains("value='approve'"), "not theirs to decide");
    // No program and no key yet, whatever they send.
    let r = site.post(&mut org, "key", "id=1").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(site.count("SELECT COUNT(*) FROM programs"), 0);

    let mut luke = site.sign_in("luke").await;
    let html = site.page(&mut luke).await;
    for shown in ["TTY", "https://tty.hackclub.com", "UTESS", "Terminal apps"] {
        assert!(html.contains(shown), "{shown}");
    }
    let r = site
        .post(&mut luke, "decide", "id=1&decision=approve")
        .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    // The approver runs the server, but the program isn't theirs to open.
    let r = site.post(&mut luke, "key", "id=1").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    let r = site.post(&mut org, "key", "id=1").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.headers["cache-control"], "no-store");
    let key = key_in(&r.body);
    {
        let conn = db::lock(&site.conn);
        assert!(programs::authorize_key(&conn, &key, "tty").is_ok());
        assert!(programs::authorize_key(&conn, &key, "other").is_err());
    }
    let html = site.page(&mut org).await;
    assert!(html.contains("tty-key-1") && !html.contains(&key));

    // The key opens the review pages, like one made on the server.
    let r = site
        .send(
            &mut org,
            "POST",
            "/p/tty/login",
            &format!("key={key}&reviewer=Tess"),
        )
        .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);

    // The organizer can revoke it, and it is all in the operator's log.
    let r = site.post(&mut org, "revoke", "id=1&key=tty-key-1").await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert!(programs::authorize_key(&db::lock(&site.conn), &key, "tty").is_err());
    let log: Vec<String> = db::admin_log(&db::lock(&site.conn), 10)
        .unwrap()
        .into_iter()
        .map(|r| r.action)
        .collect();
    for action in ["program-approve", "program-key", "program-key-revoke"] {
        assert!(log.iter().any(|a| a == action), "{action}: {log:?}");
    }
}

#[tokio::test]
async fn signing_in_here_makes_no_account_and_keeps_the_token() {
    let site = Site::new("ULUKE");
    {
        let conn = db::lock(&site.conn);
        db::create_hc_user(&conn, "tess", "ident!tess", Some("UTESS"), "old-token", 1).unwrap();
    }
    site.sign_in("tess").await;
    site.sign_in("newcomer").await;
    assert_eq!(site.count("SELECT COUNT(*) FROM users"), 1);
    assert!(db::user_for_token(&db::lock(&site.conn), "old-token")
        .unwrap()
        .is_some());
    // A normal sign-in never opens a session here.
    let mut b = Browser::default();
    let r = site.send(&mut b, "GET", "/auth/login", "").await;
    let state = r.headers["location"]
        .to_str()
        .unwrap()
        .split_once("state=")
        .unwrap()
        .1
        .to_string();
    // Nor does claiming afterwards that it was one.
    b.cookies
        .insert("ember_state".into(), format!("{STATE_PREFIX}{state}"));
    let r = site
        .send(
            &mut b,
            "GET",
            &format!("/auth/callback?code=x&state={STATE_PREFIX}{state}"),
            "",
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(!b.cookies.contains_key(COOKIE));
}

#[tokio::test]
async fn only_an_approver_can_decide() {
    let site = Site::new("ULUKE, UREX");
    let mut org = site.sign_in("tess").await;
    site.post(&mut org, "request", TTY).await;
    for who in ["tess", "mallory"] {
        let mut b = site.sign_in(who).await;
        let r = site.post(&mut b, "decide", "id=1&decision=approve").await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{who}");
    }
    // Not from another site either: no token, someone else's token, no cookie.
    let mut luke = site.sign_in("luke").await;
    for form in ["id=1&decision=approve", "csrf=x&id=1&decision=approve"] {
        let r = site.send(&mut luke, "POST", "/programs/decide", form).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN);
    }
    let r = site
        .send(
            &mut Browser::default(),
            "POST",
            "/programs/decide",
            "id=1&decision=approve",
        )
        .await;
    assert_eq!(r.headers["location"], "/programs");
    assert_eq!(site.count("SELECT COUNT(*) FROM programs"), 0);
    // The second approver can, once.
    let mut rex = site.sign_in("rex").await;
    let r = site.post(&mut rex, "decide", "id=1&decision=approve").await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    let r = site
        .post(&mut luke, "decide", "id=1&decision=decline")
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn one_organizer_cannot_touch_another_ones_program() {
    let site = Site::new("ULUKE");
    let mut org = site.sign_in("tess").await;
    site.post(&mut org, "request", TTY).await;
    let mut luke = site.sign_in("luke").await;
    let mut mallory = site.sign_in("mallory").await;
    site.post(&mut mallory, "cancel", "id=1").await;
    assert_eq!(site.count("SELECT COUNT(*) FROM program_requests"), 1);
    site.post(&mut luke, "decide", "id=1&decision=approve")
        .await;
    let r = site.post(&mut org, "key", "id=1").await;
    let key = key_in(&r.body);
    for (to, form) in [("key", "id=1"), ("revoke", "id=1&key=tty-key-1")] {
        let r = site.post(&mut mallory, to, form).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{to}");
    }
    // Nor can someone with a program of their own reach into it.
    let form = TTY.replace("tty&", "evil&");
    site.post(&mut mallory, "request", &form).await;
    site.post(&mut luke, "decide", "id=2&decision=approve")
        .await;
    site.post(&mut mallory, "revoke", "id=2&key=tty-key-1")
        .await;
    assert!(programs::authorize_key(&db::lock(&site.conn), &key, "tty").is_ok());
    assert!(!site.page(&mut mallory).await.contains("tty-key-1"));
}

#[tokio::test]
async fn turning_a_program_off_stops_its_keys_and_sessions() {
    let site = Site::new("ULUKE");
    let mut org = site.sign_in("tess").await;
    site.post(&mut org, "request", TTY).await;
    let mut luke = site.sign_in("luke").await;
    site.post(&mut luke, "decide", "id=1&decision=approve")
        .await;
    let key = key_in(&site.post(&mut org, "key", "id=1").await.body);
    let login = format!("key={key}&reviewer=Tess");
    site.send(&mut org, "POST", "/p/tty/login", &login).await;
    let r = site.send(&mut org, "GET", "/p/tty", "").await;
    assert_eq!(r.status, StatusCode::OK);

    site.post(&mut luke, "decide", "id=1&decision=off").await;
    assert!(db::program_for_key(&db::lock(&site.conn), &key)
        .unwrap()
        .is_none());
    let r = site.send(&mut org, "GET", "/p/tty", "").await;
    assert_eq!(r.headers["location"], "/p/tty/login");
    let r = site.post(&mut org, "key", "id=1").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // On again: the old key stays dead, a new one works.
    site.post(&mut luke, "decide", "id=1&decision=on").await;
    assert!(db::program_for_key(&db::lock(&site.conn), &key)
        .unwrap()
        .is_none());
    let r = site.post(&mut org, "key", "id=1").await;
    assert!(r.body.contains("tty-key-2") && key_in(&r.body) != key);
}

#[tokio::test]
async fn requests_are_checked_and_limited() {
    let site = Site::new("ULUKE");
    let mut org = site.sign_in("tess").await;
    for (from, to) in [
        ("slug=tty", "slug=T+T"),
        ("slug=tty", "slug=-tty"),
        ("name=TTY", "name="),
        ("name=TTY", "name=T%E2%80%AETY"),
        ("url=https", "url=javascript"),
        ("url=https%3A%2F%2Ftty.hackclub.com", "url=https%3A%2F%2F"),
        ("about=Terminal", "about=a%0Ab"),
    ] {
        let r = site.post(&mut org, "request", &TTY.replace(from, to)).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{to}");
        assert!(r.body.contains("role=alert"), "{to}");
    }
    assert_eq!(site.count("SELECT COUNT(*) FROM program_requests"), 0);
    // What was typed comes back, escaped.
    let r = site
        .post(
            &mut org,
            "request",
            "slug=!&name=%3Cb%3E%27x&url=https%3A%2F%2Fa.b&about=c",
        )
        .await;
    assert!(r.body.contains("&lt;b&gt;&#39;x"), "{}", r.body);
    assert!(!r.body.contains("<b>'x"));

    let r = site.post(&mut org, "request", TTY).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    let again = TTY.replace("tty&", "tty2&");
    let r = site.post(&mut org, "request", &again).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.body.contains("already have a request"), "{}", r.body);
    // Someone else can't ask for the same short name, waiting or made.
    let mut other = site.sign_in("sam").await;
    let r = site.post(&mut other, "request", TTY).await;
    assert!(r.body.contains("is taken"), "{}", r.body);
    db::lock(&site.conn)
        .execute(
            "INSERT INTO programs (slug, name, created_at) VALUES ('tty2', 'x', 1)",
            [],
        )
        .unwrap();
    let r = site.post(&mut other, "request", &again).await;
    assert!(r.body.contains("is taken"), "{}", r.body);

    // Declined again and again, a person runs out of tries.
    let mut luke = site.sign_in("luke").await;
    site.post(&mut luke, "decide", "id=1&decision=decline")
        .await;
    for id in 2..=MAX_REQUESTS {
        let r = site.post(&mut org, "request", TTY).await;
        assert_eq!(r.status, StatusCode::SEE_OTHER, "{id}: {}", r.body);
        let form = format!("id={id}&decision=decline");
        site.post(&mut luke, "decide", &form).await;
    }
    let r = site.post(&mut org, "request", TTY).await;
    assert!(r.body.contains("a lot of requests"), "{}", r.body);
}

#[tokio::test]
async fn a_program_made_on_the_server_meanwhile_is_not_handed_over() {
    let site = Site::new("ULUKE");
    let mut org = site.sign_in("tess").await;
    site.post(&mut org, "request", TTY).await;
    db::lock(&site.conn)
        .execute(
            "INSERT INTO programs (slug, name, created_at) VALUES ('tty', 'Real', 1)",
            [],
        )
        .unwrap();
    let mut luke = site.sign_in("luke").await;
    let r = site
        .post(&mut luke, "decide", "id=1&decision=approve")
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    let r = site.post(&mut org, "key", "id=1").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn five_working_keys_at_most() {
    let site = Site::new("ULUKE");
    let mut luke = site.sign_in("luke").await;
    site.post(&mut luke, "request", TTY).await;
    site.post(&mut luke, "decide", "id=1&decision=approve")
        .await;
    for _ in 0..MAX_KEYS {
        let r = site.post(&mut luke, "key", "id=1").await;
        assert_eq!(r.status, StatusCode::OK);
    }
    let r = site.post(&mut luke, "key", "id=1").await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    site.post(&mut luke, "revoke", "id=1&key=tty-key-3").await;
    let r = site.post(&mut luke, "key", "id=1").await;
    assert!(r.body.contains("tty-key-6"), "{}", r.body);
}

#[tokio::test]
async fn closed_without_approvers() {
    let site = Site::new("");
    let mut b = Browser::default();
    assert!(site.page(&mut b).await.contains("doesn't take requests"));
    let (mut b, _) = site.try_sign_in("tess").await;
    assert!(site.page(&mut b).await.contains("doesn't take requests"));
    let r = site.send(&mut b, "POST", "/programs/request", TTY).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert_eq!(site.count("SELECT COUNT(*) FROM program_requests"), 0);
    assert_eq!(site.count("SELECT COUNT(*) FROM organizer_sessions"), 0);
}

#[tokio::test]
async fn suspended_people_and_people_without_slack_are_refused() {
    let site = Site::new("ULUKE");
    let (_, r) = site.try_sign_in("noslack").await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(r.body.contains("Link your Slack"));
    let mut org = site.sign_in("tess").await;
    site.post(&mut org, "request", TTY).await;
    let mut luke = site.sign_in("luke").await;
    site.post(&mut luke, "decide", "id=1&decision=approve")
        .await;
    {
        let conn = db::lock(&site.conn);
        db::create_hc_user(&conn, "tess", "ident!tess", Some("UTESS"), "t", 1).unwrap();
        let (user, _) = db::user_for_hc(&conn, "ident!tess").unwrap().unwrap();
        db::set_suspended(&conn, user, Some((1, "x"))).unwrap();
    }
    // The session they had is over too.
    let r = site.post(&mut org, "key", "id=1").await;
    assert_eq!(r.headers["location"], "/programs");
    assert_eq!(site.count("SELECT COUNT(*) FROM program_keys"), 0);
    let (_, r) = site.try_sign_in("tess").await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn deleting_an_account_forgets_what_it_asked_for() {
    let site = Site::new("ULUKE");
    let mut org = site.sign_in("tess").await;
    site.post(&mut org, "request", TTY).await;
    let mut luke = site.sign_in("luke").await;
    {
        let mut conn = db::lock(&site.conn);
        db::create_hc_user(&conn, "tess", "ident!tess", Some("UTESS"), "t", 1).unwrap();
        let (user, _) = db::user_for_hc(&conn, "ident!tess").unwrap().unwrap();
        let export = db::export_account(&conn, user).unwrap();
        assert_eq!(export["program_requests"][0]["slug"], "tty");
        db::delete_account(&mut conn, user).unwrap();
    }
    assert_eq!(site.count("SELECT COUNT(*) FROM program_requests"), 0);
    assert_eq!(
        site.count("SELECT COUNT(*) FROM organizer_sessions WHERE hc_id = 'ident!tess'"),
        0
    );
    assert!(site.page(&mut luke).await.contains("None waiting"));
}

#[tokio::test]
async fn the_cookie_is_locked_down_and_signing_out_ends_it() {
    let site = Site::new("ULUKE");
    let (mut b, r) = site.try_sign_in("tess").await;
    let cookie = r
        .headers
        .get_all("set-cookie")
        .iter()
        .find_map(|v| v.to_str().unwrap().strip_prefix("ember_programs="))
        .unwrap();
    for flag in ["HttpOnly", "SameSite=Lax", "Secure", "Path=/programs"] {
        assert!(cookie.contains(flag), "{flag}: {cookie}");
    }
    let sid = b.cookies[COOKIE].clone();
    assert_eq!(
        site.count("SELECT COUNT(*) FROM organizer_sessions WHERE length(id_hash) = 64"),
        1
    );
    let r = site.post(&mut b, "logout", "").await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    b.cookies.insert(COOKIE.into(), sid);
    assert!(site.page(&mut b).await.contains("Sign in with Hack Club"));
}

#[test]
fn approvers_must_be_slack_ids() {
    assert_eq!(parse_approvers(None).unwrap(), Vec::<String>::new());
    assert_eq!(
        parse_approvers(Some(" U012ABC, W9 ,")).unwrap(),
        ["U012ABC", "W9"]
    );
    for bad in ["luke", "@luke", "u012abc", "U"] {
        assert!(parse_approvers(Some(bad)).is_err(), "{bad}");
    }
}
