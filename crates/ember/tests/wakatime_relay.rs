// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember wakatime on` with the real binary and its background process: what a
//! plugin sends reaches Ember and the place from before, also when that place was
//! down and the process was stopped in between, and `off` puts everything back.
//! Both servers are small stand-ins on localhost.

// `on` also adds the entry that starts Ember with the computer. On Windows that is
// in the registry, and a test must not change that.
#![cfg(not(windows))]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const EMBER: &str = env!("CARGO_BIN_EXE_ember");
const OLD_KEY: &str = "0f3c2d1e-old-key";
const TOKEN: &str = "ember-token-77aa";

/// Read one request: its head and its body.
fn read_all(conn: &mut TcpStream) -> (String, String) {
    let mut data = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let text = String::from_utf8_lossy(&data).into_owned();
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let length = head
                .lines()
                .find_map(|l| {
                    l.to_ascii_lowercase()
                        .strip_prefix("content-length:")?
                        .trim()
                        .parse()
                        .ok()
                })
                .unwrap_or(0);
            if body.len() >= length {
                return (head.to_string(), body.to_string());
            }
        }
        match conn.read(&mut buf) {
            Ok(n) if n > 0 => data.extend_from_slice(&buf[..n]),
            _ => return (text, String::new()),
        }
    }
}

struct Fake {
    address: String,
    got: Arc<Mutex<Vec<(String, String)>>>,
    down: Arc<AtomicBool>,
}

impl Fake {
    fn start() -> Fake {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let got = Arc::new(Mutex::new(Vec::new()));
        let down = Arc::new(AtomicBool::new(false));
        let (g, d) = (Arc::clone(&got), Arc::clone(&down));
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                let mut conn = conn.unwrap();
                let one = read_all(&mut conn);
                let status = if d.load(Ordering::Relaxed) {
                    "503 Down"
                } else {
                    g.lock().unwrap().push(one);
                    "201 Created"
                };
                let _ = write!(
                    conn,
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
                );
            }
        });
        Fake { address, got, down }
    }

    /// What it took, once that is `n` requests.
    fn wait_for(&self, n: usize) -> Vec<(String, String)> {
        let end = Instant::now() + Duration::from_secs(40);
        while Instant::now() < end {
            let got = self.got.lock().unwrap().clone();
            if got.len() >= n {
                return got;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("got only {:?}", self.got.lock().unwrap());
    }
}

struct Home(PathBuf);

impl Home {
    fn new() -> Home {
        let dir = std::env::temp_dir().join(format!("ember-wakatime-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("ember")).unwrap();
        Home(dir)
    }

    fn ember(&self, args: &[&str]) -> String {
        let mut cmd = Command::new(EMBER);
        cmd.args(args)
            .env("EMBER_DIR", self.0.join("ember"))
            .env("HOME", &self.0)
            .env("USERPROFILE", &self.0)
            .env("XDG_CONFIG_HOME", self.0.join("config"))
            .env("EMBER_AUTO_SYNC", "0")
            .env_remove("WAKATIME_HOME")
            .env_remove("WAKATIME_API_KEY");
        for v in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
            cmd.env_remove(v).env_remove(v.to_lowercase());
        }
        let out = cmd.output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(out.status.success(), "ember {args:?}: {err}");
        String::from_utf8(out.stdout).unwrap()
    }

    /// End the background process and wait until it is gone.
    fn stop_relay(&self) {
        let lock = self.0.join("ember/wakatime-relay.lock");
        let Ok(text) = std::fs::read_to_string(&lock) else {
            return;
        };
        let pid = text.split(' ').next().unwrap().to_string();
        let _ = Command::new("kill").args(["-9", &pid]).output();
        std::thread::sleep(Duration::from_millis(300));
        // Where nothing cleans up ended processes, as in some containers, its
        // number still looks taken.
        let _ = std::fs::remove_file(lock);
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        self.stop_relay();
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn setting(cfg: &Path, key: &str) -> String {
    let text = std::fs::read_to_string(cfg).unwrap();
    let line = text.lines().find(|l| l.starts_with(key)).unwrap();
    line.split_once('=').unwrap().1.trim().to_string()
}

#[test]
fn both_places_get_it_through_an_outage_and_a_restart() {
    let (ember, old) = (Fake::start(), Fake::start());
    let home = Home::new();
    let cfg = home.0.join(".wakatime.cfg");
    let original = format!(
        "[settings]\napi_url={}/api/hackatime/v1\napi_key  = {OLD_KEY}\ndebug = false",
        old.address
    );
    std::fs::write(&cfg, &original).unwrap();
    std::fs::write(
        home.0.join("ember/config.json"),
        serde_json::json!({"server": ember.address, "token": TOKEN}).to_string(),
    )
    .unwrap();

    let said = home.ember(&["wakatime", "on"]);
    assert!(
        said.starts_with("On. Editor time goes to: 127.0.0.1"),
        "{said}"
    );
    assert!(!said.contains(OLD_KEY));
    let beat = |n: u32| {
        let agent: ureq::Agent = ureq::Agent::config_builder().proxy(None).build().into();
        let url = format!("{}/users/current/heartbeats.bulk", setting(&cfg, "api_url"));
        let auth = format!("Bearer {}", setting(&cfg, "api_key"));
        let mut res = agent
            .post(url)
            .header("Authorization", auth)
            .send(format!("[{{\"time\": {n}.0}}]"))
            .unwrap();
        assert_eq!(res.status().as_u16(), 201);
        let v: serde_json::Value = res.body_mut().read_json().unwrap();
        assert_eq!(v["responses"][0][1], 201);
    };
    beat(1);
    ember.wait_for(1);
    old.wait_for(1);
    old.down.store(true, Ordering::Relaxed);
    beat(2);
    beat(3);
    // Ember doesn't wait for the other.
    ember.wait_for(3);
    home.stop_relay();
    old.down.store(false, Ordering::Relaxed);
    assert!(home.ember(&["wakatime", "status"]).starts_with("on\n"));
    let got = old.wait_for(3);
    let bodies: Vec<&str> = got.iter().map(|g| g.1.as_str()).collect();
    assert_eq!(
        bodies,
        [
            "[{\"time\": 1.0}]",
            "[{\"time\": 2.0}]",
            "[{\"time\": 3.0}]"
        ]
    );
    for (head, body) in ember.wait_for(3) {
        assert!(head.contains(TOKEN) && !head.contains(OLD_KEY) && !body.contains(OLD_KEY));
    }
    assert!(got.iter().all(|(head, _)| !head.contains(TOKEN)));

    home.ember(&["wakatime", "off"]);
    assert_eq!(std::fs::read_to_string(&cfg).unwrap(), original);
}
