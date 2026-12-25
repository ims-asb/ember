// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

use super::*;
use crate::control;

const TOKEN: &str = "ember-token";
const KEY: &str = "old-key-5d1f";

/// A stand-in server: keeps what it got and answers with what it is told to.
struct Fake {
    url: String,
    got: Arc<Mutex<Vec<Got>>>,
    /// Status and body for a request; None: 201 and a WakaTime answer.
    says: Arc<Mutex<Box<Says>>>,
}

#[derive(Clone, Debug, PartialEq)]
struct Got {
    line: String,
    auth: String,
    agent: String,
    body: String,
}

type Says = dyn Fn(&Got) -> Option<(u16, String)> + Send;

impl Fake {
    fn new() -> Fake {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let url = format!("http://{}{BASE}", listener.local_addr().unwrap());
        let got = Arc::new(Mutex::new(Vec::new()));
        let says: Arc<Mutex<Box<Says>>> = Arc::new(Mutex::new(Box::new(|_| None)));
        let (g, s) = (Arc::clone(&got), Arc::clone(&says));
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                let mut conn = conn.unwrap();
                let Ok(req) = read_request(&mut conn) else {
                    continue;
                };
                let one = Got {
                    line: format!("{} {}", req.method, req.onward()),
                    auth: req.header("authorization").unwrap_or_default().into(),
                    agent: req.header("user-agent").unwrap_or_default().into(),
                    body: String::from_utf8(req.body.clone()).unwrap(),
                };
                let (status, body) = hold(&s)(&one).unwrap_or((201, "{}".into()));
                hold(&g).push(one);
                let a = Answer {
                    status,
                    kind: "application/json".into(),
                    wait: None,
                    body: body.into_bytes(),
                };
                write_answer(&mut conn, &a);
            }
        });
        Fake { url, got, says }
    }

    fn say(&self, f: impl Fn(&Got) -> Option<(u16, String)> + Send + 'static) {
        *hold(&self.says) = Box::new(f);
    }

    fn bodies(&self) -> Vec<String> {
        hold(&self.got).iter().map(|g| g.body.clone()).collect()
    }
}

/// An address nobody answers at.
fn nowhere() -> String {
    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    format!("http://{}{BASE}", l.local_addr().unwrap())
}

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ember-relay-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A relay for `ember` and the place at `before`, with its state on disk.
fn relay(dir: &Path, ember: Option<&Fake>, before: Option<&str>) -> Relay {
    if let Some(f) = ember {
        let server = f.url.strip_suffix(BASE).unwrap();
        let text = json!({"server": server, "token": TOKEN}).to_string();
        std::fs::write(dir.join("config.json"), text).unwrap();
    }
    let target = before.map(|url| Target {
        url: url.into(),
        key: KEY.into(),
    });
    let state = load(dir).unwrap_or_else(|| new_state(&dir.join("cfg"), target).unwrap());
    save(dir, &state).unwrap();
    let cfg = format!(
        "[settings]\napi_url = {}\napi_key = {}\n[project_api_key]\n/work = work-key\n",
        state.url(),
        state.key
    );
    std::fs::write(&state.cfg, cfg).unwrap();
    Relay::new(dir, state).unwrap()
}

fn request(method: &str, path: &str, key: &str, body: &str) -> Request {
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    let auth = format!("Basic {}", explain_page::base64(key.as_bytes()));
    Request {
        method: method.into(),
        path: path.into(),
        query: query
            .split('&')
            .filter(|q| !q.is_empty())
            .map(str::to_string)
            .collect(),
        headers: vec![
            ("Host".into(), "127.0.0.1".into()),
            ("Authorization".into(), auth),
            ("User-Agent".into(), "wakatime/1 vscode/2".into()),
            ("Content-Type".into(), "application/json".into()),
        ],
        body: body.into(),
    }
}

const BULK: &str = "/users/current/heartbeats.bulk";

fn beat(r: &Relay, n: u32) -> u16 {
    let body = format!("[ {{\"time\": {n}.10, \"entity\":\"/a\"}} ]");
    r.handle(&request("POST", BULK, &r.state().key, &body))
        .status
}

fn to_ember(r: &Relay) -> Result<(), Option<u64>> {
    drain(&r.ember, 0, &mut Alone::new(), &|h, b| r.send_ember(h, b))
}

fn to_before(r: &Relay, fails: u32, alone: &mut Alone) -> Result<(), Option<u64>> {
    drain(&r.before, fails, alone, &|h, b| r.send_before(h, b))
}

#[test]
fn both_places_get_the_same_bytes_each_with_its_own_key() {
    let (ember, old) = (Fake::new(), Fake::new());
    let dir = folder("both");
    let r = relay(&dir, Some(&ember), Some(&old.url));
    // Spaces, order and numbers as odd as a plugin may send them.
    let body = "[{\"time\":1.50,  \"x\":1e3,\"entity\":\"/é\"},\n{\"time\":2}]";
    let a = r.handle(&request("POST", BULK, &r.state().key, body));
    assert_eq!(a.status, 201);
    let v: serde_json::Value = serde_json::from_slice(&a.body).unwrap();
    assert_eq!(v["responses"].as_array().unwrap().len(), 2);
    assert_eq!(v["responses"][1][1], 201);
    assert!(v["responses"][1][0]["data"]["id"].is_string());
    let a = r.handle(&request(
        "POST",
        "/users/current/heartbeats?x=1",
        &r.state().key,
        "{\"time\":3}",
    ));
    assert_eq!(a.status, 202);
    assert_eq!(to_ember(&r), Ok(()));
    assert_eq!(to_before(&r, 0, &mut Alone::new()), Ok(()));
    let basic = |k: &str| format!("Basic {}", explain_page::base64(k.as_bytes()));
    for (fake, auth) in [(&ember, format!("Bearer {TOKEN}")), (&old, basic(KEY))] {
        let got = hold(&fake.got).clone();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].line, format!("POST {BULK}"));
        assert_eq!(got[0].body, body);
        assert_eq!(got[0].auth, auth);
        assert_eq!(got[0].agent, "wakatime/1 vscode/2");
        assert_eq!(got[1].line, "POST /users/current/heartbeats?x=1");
        assert_eq!(got[1].body, "{\"time\":3}");
    }
    assert!(r.ember.list().is_empty() && r.before.list().is_empty());
}

#[test]
fn a_place_that_is_down_holds_up_nobody_and_a_restart_loses_nothing() {
    let (ember, old) = (Fake::new(), Fake::new());
    let dir = folder("down");
    let r = relay(&dir, Some(&ember), Some(&old.url));
    old.say(|_| Some((503, "down".into())));
    for n in 0..5 {
        assert_eq!(beat(&r, n), 201);
    }
    assert_eq!(to_ember(&r), Ok(()));
    assert_eq!(ember.bodies().len(), 5);
    assert_eq!(to_before(&r, 0, &mut Alone::new()), Err(None));
    // It stopped at the first: a place in trouble isn't sent the rest.
    assert_eq!(old.bodies().len(), 1);
    let state = r.state();
    let lines = waiting_lines(&dir, &state, None);
    assert!(
        lines[0].contains("5 requests (127.0.0.1") && lines[0].contains("said 503"),
        "{lines:?}"
    );
    // What is on disk names no key.
    for f in std::fs::read_dir(dir.join(QUEUE).join(BEFORE))
        .unwrap()
        .flatten()
    {
        let text = std::fs::read_to_string(f.path()).unwrap();
        assert!(
            !text.contains(KEY) && !text.contains(&state.key) && !text.contains("uthorization")
        );
    }
    drop(r);

    let r = relay(&dir, Some(&ember), None);
    beat(&r, 5);
    old.say(|_| None);
    hold(&old.got).clear();
    assert_eq!(to_before(&r, 4, &mut Alone::new()), Ok(()));
    let times: Vec<String> = old.bodies();
    let want: Vec<String> = (0..6)
        .map(|n| format!("[ {{\"time\": {n}.10, \"entity\":\"/a\"}} ]"))
        .collect();
    assert_eq!(times, want);
    assert!(waiting_lines(&dir, &r.state(), None).is_empty());
}

#[test]
fn answers_that_are_no_yes_keep_the_time() {
    let old = Fake::new();
    let dir = folder("answers");
    let r = relay(&dir, None, Some(&old.url));
    beat(&r, 1);
    // A hotel's sign-in page, a moved server, a key that was changed, too many.
    for (status, body) in [
        (200, "<html>"),
        (302, "{}"),
        (401, "{}"),
        (404, "{}"),
        (429, "{}"),
        (500, "{}"),
    ] {
        old.say(move |_| Some((status, body.into())));
        assert_eq!(to_before(&r, 0, &mut Alone::new()), Err(None), "{status}");
        assert_eq!(r.before.list().len(), 1, "{status}");
    }
    // Only an answer about the data itself gives it up, and says so.
    old.say(|_| Some((400, "{}".into())));
    assert_eq!(to_before(&r, 0, &mut Alone::new()), Ok(()));
    assert!(r.before.list().is_empty());
    let lines = waiting_lines(&dir, &r.state(), None);
    assert!(lines[0].ends_with("given up on: 1"), "{lines:?}");
}

#[test]
fn nobody_there_keeps_the_time() {
    let dir = folder("nobody");
    let r = relay(&dir, None, Some(&nowhere()));
    beat(&r, 1);
    assert_eq!(to_before(&r, 0, &mut Alone::new()), Err(None));
    assert_eq!(r.before.list().len(), 1);
}

#[test]
fn single_heartbeats_that_failed_are_sent_again_alone() {
    let old = Fake::new();
    let dir = folder("partly");
    let r = relay(&dir, None, Some(&old.url));
    old.say(|_| {
        Some((
            201,
            json!({"responses": [[{}, 201], [{}, 503], [{}, 400]]}).to_string(),
        ))
    });
    let body = "[{\"time\":1},{\"time\":2.0 },{\"time\":3}]";
    r.handle(&request("POST", BULK, &r.state().key, body));
    let mut alone = Alone::new();
    assert_eq!(to_before(&r, 0, &mut alone), Err(None));
    old.say(|_| None);
    assert_eq!(to_before(&r, 1, &mut alone), Ok(()));
    assert_eq!(old.bodies(), [body, "[{\"time\":2.0 }]"]);
}

#[test]
fn one_request_that_always_fails_does_not_block_the_rest_for_good() {
    let old = Fake::new();
    let dir = folder("poison");
    let r = relay(&dir, None, Some(&old.url));
    old.say(|g| g.body.contains(" 1.10").then(|| (500, "{}".into())));
    for n in 1..4 {
        beat(&r, n);
    }
    let mut alone = Alone::new();
    // It could be the place: wait first.
    assert_eq!(to_before(&r, 0, &mut alone), Err(None));
    assert_eq!(r.before.list().len(), 3);
    assert_eq!(to_before(&r, 3, &mut alone), Err(None));
    assert_eq!(r.before.list().len(), 1);
    for n in 10..18 {
        beat(&r, n);
        assert_eq!(to_before(&r, 0, &mut alone), Err(None));
        assert_eq!(r.before.list().len(), 1);
    }
    beat(&r, 18);
    assert_eq!(to_before(&r, 0, &mut alone), Ok(()));
    assert!(r.before.list().is_empty());

    // All fail: that is the place, and nothing is given up on.
    old.say(|_| Some((500, "{}".into())));
    beat(&r, 1);
    beat(&r, 2);
    for fails in 0..30 {
        assert_eq!(to_before(&r, fails, &mut alone), Err(None));
    }
    assert_eq!(r.before.list().len(), 2);
}

#[test]
fn a_full_queue_leaves_the_rest_with_the_plugin() {
    let ember = Fake::new();
    let dir = folder("full");
    let r = relay(&dir, Some(&ember), Some(&nowhere()));
    // One file that nearly fills both.
    let big = vec![b' '; (MAX_WAITING_BYTES - 1000) as usize];
    let head = Head {
        path: BULK.into(),
        headers: Vec::new(),
        project_key: None,
        to: None,
    };
    r.before.add(&head, &big, false).unwrap();
    r.ember.add(&head, &big, false).unwrap();
    let mut taken = 0;
    while beat(&r, taken) == 201 {
        taken += 1;
        assert!(taken < 100);
    }
    let before = r.before.list();
    let a = r.handle(&request("POST", BULK, &r.state().key, "[{\"time\":1}]"));
    assert_eq!((a.status, a.wait), (503, Some(LONGEST_WAIT)));
    // Nothing waiting for the old place was thrown away for it. In Ember's own
    // queue the oldest made room.
    assert_eq!(r.before.list(), before);
    for n in 0..10 {
        beat(&r, n);
    }
    assert!(hold(&r.ember.waiting).1 < 100_000);
    assert_eq!(hold(&r.ember.health).dropped, 1);
    // The count is right after a restart too.
    let bytes = hold(&r.before.waiting).1;
    let again = Queue::open(r.before.dir.clone()).unwrap();
    assert_eq!(hold(&again.waiting).1, bytes);
}

#[test]
fn only_with_a_key_and_only_what_is_a_heartbeat() {
    let old = Fake::new();
    let dir = folder("keys");
    let r = relay(&dir, None, Some(&old.url));
    let good = r.state().key;
    let status =
        |key: &str, path: &str, body: &str| r.handle(&request("POST", path, key, body)).status;
    for key in ["", "nope", TOKEN, "work"] {
        assert_eq!(status(key, BULK, "[{}]"), 401, "{key}");
    }
    assert_eq!(status(&good, BULK, "not json"), 400);
    assert_eq!(status(&good, BULK, "{}"), 400);
    assert!(r.before.list().is_empty());
    // The key a plugin remembered itself, and a key of one project.
    assert_eq!(status(KEY, BULK, "[{}]"), 201);
    assert_eq!(status("work-key", BULK, "[{}]"), 201);
    let mut in_query = request("POST", &format!("{BULK}?api_key={good}&a=1"), "", "[{}]");
    in_query.headers.retain(|h| h.0 != "Authorization");
    assert_eq!(r.handle(&in_query).status, 201);
    to_before(&r, 0, &mut Alone::new()).unwrap();
    let got = hold(&old.got).clone();
    let basic = |k: &str| format!("Basic {}", explain_page::base64(k.as_bytes()));
    assert_eq!(got[0].auth, basic(KEY));
    assert_eq!(got[1].auth, basic("work-key"));
    assert_eq!(
        (got[2].auth.as_str(), got[2].line.as_str()),
        (
            basic(KEY).as_str(),
            "POST /users/current/heartbeats.bulk?a=1"
        )
    );
}

#[test]
fn signed_out_with_no_other_place_the_plugin_keeps_its_time() {
    let dir = folder("signed-out");
    let r = relay(&dir, None, None);
    assert_eq!(beat(&r, 1), 503);
    let r = relay(&dir, Some(&Fake::new()), None);
    assert_eq!(beat(&r, 1), 201);
    assert_eq!(r.ember.list().len(), 1);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn time_for_an_old_address_never_goes_to_a_new_one() {
    let (old, new) = (Fake::new(), Fake::new());
    let dir = folder("changed");
    let r = relay(&dir, None, Some(&old.url));
    beat(&r, 1);
    hold(&r.state).target = Some(Target {
        url: new.url.clone(),
        key: "new".into(),
    });
    beat(&r, 2);
    to_before(&r, 0, &mut Alone::new()).unwrap();
    assert!(old.bodies().is_empty());
    assert_eq!(new.bodies().len(), 1);
    assert!(new.bodies()[0].contains("2.10"));
}

#[test]
fn other_requests_go_where_they_went() {
    let (ember, old) = (Fake::new(), Fake::new());
    let dir = folder("other");
    let r = relay(&dir, Some(&ember), Some(&old.url));
    let ask = |method: &str, path: &str| r.handle(&request(method, path, &r.state().key, ""));
    ember.say(|_| Some((200, "ember".into())));
    old.say(|_| Some((200, "old".into())));
    assert_eq!(ask("GET", "/users/current/statusbar/today").body, b"old");
    assert_eq!(ask("POST", "/users/current/file_experts").body, b"old");
    old.say(|_| Some((500, "old".into())));
    assert_eq!(ask("GET", "/users/current/statusbar/today").body, b"ember");
    assert_eq!(ask("GET", "/users/current/goals/1").status, 500);
    // Ember is asked for the status bar alone: a file path could be in the rest.
    hold(&r.state).target = None;
    let n = ember.bodies().len();
    assert_eq!(ask("POST", "/users/current/file_experts").status, 404);
    assert_eq!(ember.bodies().len(), n);
    assert_eq!(ask("GET", "/users/current/statusbar/today").body, b"ember");
}

#[test]
fn waits_grow_and_follow_what_the_place_asks_for() {
    let waits: Vec<u64> = (1..10).map(|n| pause_after(n, None)).collect();
    assert_eq!(waits, [5, 10, 20, 40, 80, 160, 320, 600, 600]);
    assert_eq!(pause_after(1, Some(90)), 90);
    assert_eq!(pause_after(1, Some(1_000_000)), 3_600);
    assert_eq!(pause_after(u32::MAX, None), 600);
}

#[test]
fn base64_both_ways() {
    for text in ["", "a", "ab", "abc", "5d1f:"] {
        let packed = explain_page::base64(text.as_bytes());
        assert_eq!(from_base64(&packed).unwrap(), text.as_bytes());
    }
    assert_eq!(from_base64("a b"), None);
}

/// Over a real connection, in pieces, as slow plugins send it.
#[test]
fn it_reads_requests_from_the_network() {
    let dir = folder("wire");
    let r = Arc::new(relay(&dir, None, Some(&nowhere())));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let at = listener.local_addr().unwrap();
    listen(&r, listener);
    let ask = |parts: &[&str]| {
        let mut c = TcpStream::connect(at).unwrap();
        for p in parts {
            c.write_all(p.as_bytes()).unwrap();
            std::thread::sleep(Duration::from_millis(30));
        }
        let mut out = String::new();
        let _ = c.set_read_timeout(Some(Duration::from_secs(5)));
        // Until the answer is complete: the other side waits for us to close.
        let mut b = [0u8; 4096];
        while let Ok(n) = c.read(&mut b) {
            if n == 0 {
                break;
            }
            out.push_str(std::str::from_utf8(&b[..n]).unwrap());
        }
        out
    };
    let auth = format!("Authorization: Bearer {}", r.state().key);
    let post = format!("POST {BASE}{BULK} HTTP/1.1\r\n{auth}\r\n");
    let out = ask(&[
        &post[..30],
        &post[30..],
        "Content-Length: 4\r\n\r\n[{",
        "}]",
    ]);
    assert!(
        out.starts_with("HTTP/1.1 201 ") && out.ends_with("}"),
        "{out}"
    );
    assert_eq!(r.before.list().len(), 1);
    let first = |out: String| out.split(' ').nth(1).unwrap().to_string();
    assert_eq!(
        first(ask(&[&post, "Transfer-Encoding: chunked\r\n\r\n"])),
        "411"
    );
    assert_eq!(
        first(ask(&[&post, "Content-Length: 9999999\r\n\r\n"])),
        "413"
    );
    assert_eq!(first(ask(&["GET / HTTP/1.1\r\n\r\n"])), "404");
    assert_eq!(
        first(ask(&[&format!("GET {BASE}{HELLO} HTTP/1.1\r\n\r\n")])),
        "401"
    );
    let mut state = r.state();
    state.port = at.port();
    assert!(answers(&state));
    state.key = "other".into();
    assert!(!answers(&state));
}

#[test]
fn its_key_has_the_form_wakatime_cli_wants() {
    for _ in 0..50 {
        let s = new_state(Path::new("cfg"), None).unwrap();
        let parts: Vec<&str> = s.key.split('-').collect();
        let lengths: Vec<usize> = parts.iter().map(|p| p.len()).collect();
        assert_eq!(lengths, [8, 4, 4, 4, 12]);
        assert!(parts[2].starts_with('4') && parts[3].starts_with(['8', '9', 'a', 'b']));
        assert!(PORTS.contains(&s.port));
    }
}

/// Send heartbeats in one request, each a time and a file, and get the status.
fn beats(r: &Relay, list: &[(i64, &str)]) -> u16 {
    let items: Vec<_> = list
        .iter()
        .map(|(t, f)| json!({"time": t, "entity": f, "type": "file"}))
        .collect();
    let body = serde_json::Value::from(items).to_string();
    r.handle(&request("POST", BULK, &r.state().key, &body))
        .status
}

/// The files Ember was told about.
fn seen(f: &Fake) -> Vec<String> {
    let all = f.bodies();
    let of = |b: &String| serde_json::from_str::<Vec<serde_json::Value>>(b).unwrap();
    all.iter()
        .flat_map(of)
        .map(|h| h["entity"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn while_paused_only_the_old_place_gets_anything() {
    let (ember, old) = (Fake::new(), Fake::new());
    let dir = folder("paused");
    let r = relay(&dir, Some(&ember), Some(&old.url));
    let now = store::now();
    assert_eq!(beats(&r, &[(now - 100, "/before")]), 201);
    control::set_paused(&dir, true).unwrap();
    assert_eq!(beats(&r, &[(now + 1, "/during")]), 201);
    assert_eq!(r.ember.list().len(), 1, "what came in during the pause");
    assert!(to_ember(&r).is_err(), "nothing leaves while paused");
    assert!(seen(&ember).is_empty());
    to_before(&r, 0, &mut Alone::new()).unwrap();
    assert_eq!(seen(&old), ["/before", "/during"]);

    // The pause ends two minutes from now. Kept by wakatime-cli, one heartbeat
    // from the pause comes after it, together with a new one.
    control::set_paused(&dir, false).unwrap();
    let span = json!([[now, now + 120]]).to_string();
    std::fs::write(dir.join("remote_pauses.json"), span).unwrap();
    let late = [(now + 60, "/late"), (now + 121, "/after")];
    assert_eq!(beats(&r, &late), 201);
    to_ember(&r).unwrap();
    assert_eq!(seen(&ember), ["/before", "/after"]);
    to_before(&r, 0, &mut Alone::new()).unwrap();
    assert_eq!(seen(&old), ["/before", "/during", "/late", "/after"]);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn paused_with_no_old_place_the_plugin_gets_its_usual_answer() {
    let ember = Fake::new();
    let dir = folder("paused-alone");
    let r = relay(&dir, Some(&ember), None);
    control::set_paused(&dir, true).unwrap();
    assert_eq!(beats(&r, &[(store::now(), "/a")]), 201);
    assert!(r.ember.list().is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn settings_that_cannot_be_read_count_as_paused() {
    for name in ["control.json", "remote_pauses.json"] {
        let (ember, old) = (Fake::new(), Fake::new());
        let dir = folder(&format!("damaged-{name}"));
        let r = relay(&dir, Some(&ember), Some(&old.url));
        beats(&r, &[(5, "/a")]);
        std::fs::write(dir.join(name), "{").unwrap();
        assert_eq!(beats(&r, &[(6, "/b")]), 201);
        assert_eq!(r.ember.list().len(), 1);
        assert!(to_ember(&r).is_err());
        assert!(seen(&ember).is_empty());
        to_before(&r, 0, &mut Alone::new()).unwrap();
        assert_eq!(seen(&old), ["/a", "/b"]);
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[test]
fn ember_gets_nothing_from_an_excluded_folder() {
    let (ember, old) = (Fake::new(), Fake::new());
    let dir = folder("excluded");
    let r = relay(&dir, Some(&ember), Some(&old.url));
    let (secret, game) = (dir.join("secret"), dir.join("game"));
    for d in [&secret, &game] {
        std::fs::create_dir_all(d.join("src")).unwrap();
        std::fs::write(d.join("src/a.rs"), "").unwrap();
    }
    let at = |p: &Path| p.to_str().unwrap().to_string();
    let hidden = at(&secret.join("src/a.rs"));
    let shown = at(&game.join("src/a.rs"));
    // Waiting since before it was excluded, then after. Deleted files count too.
    let gone = at(&secret.join("old/gone.rs"));
    let next_to_it = at(&dir.join("secret-2/a.rs"));
    beats(&r, &[(1, &hidden), (2, &shown)]);
    control::exclude(&dir, &secret).unwrap();
    let after = [(3, &*hidden), (4, &*shown), (5, &*gone), (6, &*next_to_it)];
    assert_eq!(beats(&r, &after), 201);
    let bodies = |r: &Relay| -> Vec<String> {
        let read = |n: &u64| String::from_utf8(r.ember.read(*n).unwrap().1).unwrap();
        r.ember.list().iter().map(read).collect()
    };
    assert!(!bodies(&r)[1].contains("gone.rs"), "not even written down");
    // Nothing but excluded ones: Ember isn't asked at all.
    beats(&r, &[(7, &hidden)]);
    assert_eq!(r.ember.list().len(), 2);
    to_ember(&r).unwrap();
    assert_eq!(seen(&ember), [&*shown, &shown, &next_to_it]);
    to_before(&r, 0, &mut Alone::new()).unwrap();
    assert_eq!(seen(&old).len(), 7);

    // By the project's name, and when the plugin hides where a file is.
    let post = |beat: serde_json::Value| {
        let body = beat.to_string();
        let one = request("POST", "/users/current/heartbeats", &r.state().key, &body);
        assert_eq!(r.handle(&one).status, 202);
        let kept = r.ember.list().len();
        to_ember(&r).unwrap();
        kept
    };
    let named = |p: &str, e: &str| json!({"time": 9, "project": p, "entity": e});
    assert_eq!(post(named("secret", &shown)), 0);
    assert_eq!(post(named("<<LAST_PROJECT>>", &shown)), 0);
    assert_eq!(post(named("game", "HIDDEN.rs")), 0);
    assert_eq!(post(named("game", &shown)), 1);
    // Included again: from now on it counts.
    control::include(&dir, &secret).unwrap();
    assert_eq!(post(named("secret", &hidden)), 1);
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(unix)]
#[test]
fn a_link_into_an_excluded_folder_is_seen_through() {
    let ember = Fake::new();
    let dir = folder("excluded-link");
    let r = relay(&dir, Some(&ember), None);
    std::fs::create_dir_all(dir.join("secret")).unwrap();
    std::os::unix::fs::symlink(dir.join("secret"), dir.join("alias")).unwrap();
    control::exclude(&dir, &dir.join("secret")).unwrap();
    let file = dir.join("alias/new.rs");
    assert_eq!(beats(&r, &[(1, file.to_str().unwrap())]), 201);
    assert!(r.ember.list().is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_packed_body_goes_to_the_old_place_alone() {
    let (ember, old) = (Fake::new(), Fake::new());
    let dir = folder("packed");
    let r = relay(&dir, Some(&ember), Some(&old.url));
    let mut req = request("POST", BULK, &r.state().key, "packed");
    req.headers.push(("Content-Encoding".into(), "gzip".into()));
    assert_eq!(r.handle(&req).status, 201);
    assert!(r.ember.list().is_empty());
    to_before(&r, 0, &mut Alone::new()).unwrap();
    assert_eq!(old.bodies(), ["packed"]);
    hold(&r.state).target = None;
    assert_eq!(r.handle(&req).status, 415, "it would be lost");
    let _ = std::fs::remove_dir_all(dir);
}
