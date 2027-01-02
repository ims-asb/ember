use super::*;
use crate::sync::tests::{cfg, fake_server_seq};

const T: i64 = 1_800_000_000;

fn dir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("ember-htsend-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn src(url: &str) -> Source {
    Source::for_test(&format!("{url}/api/hackatime/v1"), "ht-key-123")
}

fn quick() -> Duration {
    Duration::from_secs(5)
}

fn leak(v: Value) -> &'static str {
    Box::leak(v.to_string().into_boxed_str())
}

fn body(req: &str) -> Value {
    serde_json::from_str(&req[req.find("\r\n\r\n").unwrap() + 4..]).unwrap()
}

fn open(list: &[(i64, i64)]) -> Value {
    let list: Vec<Value> = list
        .iter()
        .map(|(s, e)| json!({"project": "my game", "start": s, "end": e}))
        .collect();
    json!({"available": true, "projects": [{"project": "my game"}], "stretches": list,
           "pages": {"my game": "https://ember.example/u/luke/my%20game"}})
}

fn on(dir: &Path) {
    save(
        dir,
        &State {
            on: true,
            ..State::default()
        },
    )
    .unwrap();
}

#[test]
fn a_run_leaves_out_what_hackatime_has_and_confirms_what_arrived() {
    let d = dir("run");
    on(&d);
    // An editor beat at T+1000: two minutes on either side stay out.
    let beats = json!({"heartbeats": [
        {"time": (T + 1_000) as f64 + 0.5, "project": "my game", "category": "coding"},
        {"time": T + 300, "project": null, "category": "browsing"}]});
    let taken: Vec<Value> = pushed::beats(T, T + 880)
        .iter()
        .map(|_| json!([{"id": 1}, 201]))
        .collect();
    let (ht, ht_seen) = fake_server_seq(vec![
        ("200 OK", leak(beats)),
        ("201 Created", leak(json!({ "responses": taken }))),
    ]);
    let (ember, seen) = fake_server_seq(vec![
        ("200 OK", leak(open(&[(T, T + 1_800)]))),
        ("200 OK", leak(open(&[(T, T + 880)]))),
        ("200 OK", r#"{"ok":true}"#),
    ]);
    step(&cfg(&ember), &d, T + 90_000, quick(), |_| Some(src(&ht)));
    let st = load(&d);
    assert_eq!((st.on, st.last_error), (true, None));

    let seen = seen.join().unwrap();
    assert!(seen[0].starts_with("GET /api/hackatime/send "));
    assert_eq!(
        body(&seen[1])["stretches"],
        json!([{"project": "my game", "start": T, "end": T + 1_800,
                "keep": [[T, T + 880], [T + 1_121, T + 1_800]]}])
    );
    assert_eq!(body(&seen[2]), json!({"stretches": [[T, T + 880]]}));
    assert!(!seen.concat().contains("ht-key-123"), "the key stays here");

    let ht_seen = ht_seen.join().unwrap();
    assert!(ht_seen[0].starts_with("GET /api/v1/my/heartbeats?start_time="));
    assert!(ht_seen[1].starts_with("POST /api/hackatime/v1/users/current/heartbeats.bulk "));
    let sent = body(&ht_seen[1]);
    let sent = sent.as_array().unwrap();
    assert_eq!(sent.len(), 8);
    assert_eq!(sent[0]["time"], T + 120);
    assert_eq!(sent[7]["time"], T + 880);
    assert!(sent
        .iter()
        .all(|b| b["project"] == "ember - my game" && b["category"] == "ai coding"));
    assert_eq!(sent[0]["entity"], "https://ember.example/u/luke/my%20game");
}

#[test]
fn nothing_goes_out_when_hackatime_cant_be_checked() {
    for (status, answer) in [
        ("500 Internal Server Error", "{}"),
        ("401 Unauthorized", r#"{"error":"Unauthorized"}"#),
        ("200 OK", "<html>"),
        ("200 OK", r#"{"heartbeats": null}"#),
        ("200 OK", r#"{"heartbeats": [{"project": "x"}]}"#),
    ] {
        let d = dir("unsure");
        on(&d);
        let (ht, ht_seen) = fake_server_seq(vec![(status, answer)]);
        let (ember, seen) = fake_server_seq(vec![("200 OK", leak(open(&[(T, T + 1_800)])))]);
        step(&cfg(&ember), &d, T + 90_000, quick(), |_| Some(src(&ht)));
        // One request each: no claim, no heartbeat.
        assert_eq!(ht_seen.join().unwrap().len(), 1);
        assert_eq!(seen.join().unwrap().len(), 1);
        assert!(load(&d).last_error.is_some(), "{status} {answer}");
    }
}

#[test]
fn a_refused_batch_is_not_confirmed() {
    // Hackatime says 201 for the whole and 422 for one heartbeat.
    for answer in [
        json!({"responses": [[{"id": 1}, 201], [{"error": "no"}, 422]]}),
        json!({"responses": [[{"id": 1}, 201]]}),
        json!({}),
    ] {
        let (ht, h) = fake_server_seq(vec![("201 Created", leak(answer))]);
        let list = [("g".to_string(), (T, T + 240))];
        let (done, result) = send(&src(&ht), &list, &Value::Null, quick());
        h.join().unwrap();
        assert!(done.is_empty() && result.is_err());
    }
}

#[test]
fn what_arrived_before_a_failure_is_confirmed() {
    let ok: Vec<Value> = (0..100).map(|_| json!([{}, 201])).collect();
    let (ht, h) = fake_server_seq(vec![
        ("201 Created", leak(json!({ "responses": ok }))),
        ("503 Service Unavailable", ""),
    ]);
    // 60 heartbeats each: the second one is split over two batches.
    let a = (T, T + 7_200);
    let b = (T + 10_000, T + 17_200);
    let list = [("g".to_string(), a), ("g".to_string(), b)];
    let (done, result) = send(&src(&ht), &list, &Value::Null, quick());
    h.join().unwrap();
    assert_eq!(done, [a]);
    assert!(result.is_err());
}

#[test]
fn off_paused_or_too_soon_asks_nobody() {
    let d = dir("quiet");
    let none = cfg("http://127.0.0.1:9");
    let never = |_: &Config| -> Option<Source> { panic!("looked for a key") };
    // Never turned on.
    step(&none, &d, T, quick(), never);
    assert!(!d.join(STATE_FILE).exists());
    on(&d);
    control::set_paused(&d, true).unwrap();
    step(&none, &d, T, quick(), never);
    control::set_paused(&d, false).unwrap();
    // Tried just now, and told to wait.
    for (last_try, retry_until) in [(Some(T - 60), None), (None, Some(T + 5))] {
        let st = State {
            on: true,
            last_try,
            retry_until,
            ..State::default()
        };
        save(&d, &st).unwrap();
        step(&none, &d, T, quick(), never);
        assert_eq!(load(&d), st);
    }
}

#[test]
fn embers_own_heartbeats_only_cover_the_time_before_them() {
    let v = json!({"heartbeats": [
        {"time": 1_000, "project": "ember - game"},
        {"time": 5_000, "project": "game"},
        {"time": 9_000, "project": ""}]});
    assert_eq!(busy_from(&v), Some(vec![(880, 1_000), (4_880, 5_120)]));
}

#[test]
fn turning_it_on_asks_first_and_needs_the_server() {
    let d = dir("on");
    let account = r#"{"data":{"id":"77"}}"#;
    let try_on = |ember: &str, ht: &str, yes: bool, answer: &str| {
        let mut out = Vec::new();
        let r = turn_on(
            &cfg(ember),
            &src(ht),
            &d,
            "my game",
            yes,
            &mut answer.as_bytes(),
            &mut out,
        );
        (r, String::from_utf8(out).unwrap())
    };
    // A server that has it off.
    let (ember, h) = fake_server_seq(vec![("200 OK", r#"{"available":false,"projects":[]}"#)]);
    let (r, out) = try_on(&ember, "http://127.0.0.1:9", true, "");
    h.join().unwrap();
    assert!(r.is_err() && out.is_empty());
    // Only a clear yes counts.
    let (ember, h) = fake_server_seq(vec![("200 OK", leak(open(&[])))]);
    let (ht, h2) = fake_server_seq(vec![("200 OK", account)]);
    let (r, out) = try_on(&ember, &ht, false, "\n");
    h.join().unwrap();
    h2.join().unwrap();
    assert!(r.is_ok() && out.contains("Not turned on") && !load(&d).on);
    for words in ["\"ember - my game\"", "AI coding", "can't take back"] {
        assert!(out.contains(words), "{words}");
    }
    let (ember, h) = fake_server_seq(vec![("200 OK", leak(open(&[]))), ("200 OK", "{}")]);
    let (ht, h2) = fake_server_seq(vec![("200 OK", account)]);
    let (r, _) = try_on(&ember, &ht, false, "y\n");
    let (seen, _) = (h.join().unwrap(), h2.join().unwrap());
    assert!(r.is_ok() && load(&d).on);
    assert_eq!(body(&seen[1]), json!({"project": "my game"}));
}

#[test]
fn turning_it_off_stops_here_even_without_the_server() {
    let d = dir("off");
    on(&d);
    assert!(turn_off(&cfg("http://127.0.0.1:9"), &d, None).is_err());
    assert!(!load(&d).on);
    // One of two projects: the other goes on.
    on(&d);
    let (ember, h) = fake_server_seq(vec![("200 OK", r#"{"projects":[{"project":"b"}]}"#)]);
    let said = turn_off(&cfg(&ember), &d, Some("a")).unwrap();
    assert_eq!(body(&h.join().unwrap()[0]), json!({"project": "a"}));
    assert!(said.contains("Still sent: b") && load(&d).on);
    let (ember, h) = fake_server_seq(vec![("200 OK", r#"{"projects":[]}"#)]);
    turn_off(&cfg(&ember), &d, Some("b")).unwrap();
    h.join().unwrap();
    assert!(!load(&d).on);
}
