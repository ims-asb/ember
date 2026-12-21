//! Helpers: start the real `ember-server` binary on a free port with a temp database.
#![allow(dead_code)]

use std::io::Read;
use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

pub struct Server {
    pub child: Child,
    pub base: String,
    pub db: std::path::PathBuf,
    dir: std::path::PathBuf,
}

impl Server {
    /// `behind_fly`: pretend to be on Fly so each client's `fly-client-ip` header is
    /// trusted. Without it every test client shares 127.0.0.1 and the per-address
    /// rate limits (10 sign-ups a minute) apply to the whole test.
    pub fn start(name: &str, behind_fly: bool) -> Server {
        Self::start_in(name, behind_fly, None)
    }

    /// Start on an existing database (a directory made by an earlier `Server`).
    pub fn start_in(name: &str, behind_fly: bool, reuse: Option<std::path::PathBuf>) -> Server {
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let dir = reuse.unwrap_or_else(|| {
            std::env::temp_dir().join(format!("ember-{name}-{}-{port}", std::process::id()))
        });
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("ember.db");
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ember-server"));
        cmd.env("EMBER_DB", &db)
            .env("EMBER_ADDR", format!("127.0.0.1:{port}"))
            .env("EMBER_OPEN_SIGNUP", "1")
            .env_remove("EMBER_PUBLIC_URL")
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if behind_fly {
            cmd.env("FLY_APP_NAME", "test");
        } else {
            cmd.env_remove("FLY_APP_NAME");
        }
        let child = cmd.spawn().expect("start ember-server");
        let base = format!("http://127.0.0.1:{port}");
        let s = Server {
            child,
            base,
            db,
            dir,
        };
        let t0 = Instant::now();
        loop {
            if ureq::get(&format!("{}/healthz", s.base)).call().is_ok() {
                return s;
            }
            assert!(
                t0.elapsed() < Duration::from_secs(20),
                "server did not start"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Resident memory of the server process in MB (Linux only).
    pub fn rss_mb(&self) -> f64 {
        let mut s = String::new();
        std::fs::File::open(format!("/proc/{}/status", self.child.id()))
            .and_then(|mut f| f.read_to_string(&mut s))
            .ok();
        s.lines()
            .find_map(|l| l.strip_prefix("VmRSS:"))
            .and_then(|v| v.trim().trim_end_matches("kB").trim().parse::<f64>().ok())
            .map(|kb| kb / 1024.0)
            .unwrap_or(0.0)
    }

    /// Database size on disk (main file plus WAL) in MB.
    pub fn db_mb(&self) -> f64 {
        let size = |p: std::path::PathBuf| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
        let wal = self.db.with_extension("db-wal");
        (size(self.db.clone()) + size(wal)) as f64 / 1_048_576.0
    }

    /// CPU seconds (user + system) the server process has used.
    pub fn cpu_secs(&self) -> f64 {
        let stat =
            std::fs::read_to_string(format!("/proc/{}/stat", self.child.id())).unwrap_or_default();
        // Fields after the ")" of the command name: utime is field 14, stime field 15.
        let rest = stat.rsplit(')').next().unwrap_or("");
        let f: Vec<&str> = rest.split_whitespace().collect();
        let tick = 100.0;
        let get = |i: usize| f.get(i).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
        (get(11) + get(12)) / tick
    }
}

impl Server {
    /// Stop the process but keep the database directory, returning it.
    pub fn stop_keep_db(mut self) -> std::path::PathBuf {
        let _ = self.child.kill();
        let _ = self.child.wait();
        std::mem::take(&mut self.dir)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if !self.dir.as_os_str().is_empty() {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

pub const HEAD: &str = "9e6cc4d7dfb19749be3808b07b230d2e67781686b1ac0dec606dc7f33739461c";

/// UTC date `ago` days from now, as `YYYY-MM-DD`.
pub fn date_ago(ago: i64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let z = (now - ago * 86_400).div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

pub fn day(date: &str, project: &str, credited: i64) -> serde_json::Value {
    serde_json::json!({"date": date, "project": project, "credited_secs": credited,
        "inferred_secs": 0, "agent_alone_secs": 0, "prompts": 3, "generic_prompts": 0})
}

/// A tiny HTTP helper that returns (status, body) for 2xx and 4xx alike.
pub fn send(
    agent: &ureq::Agent,
    method: &str,
    url: &str,
    token: Option<&str>,
    ip: Option<&str>,
    body: Option<serde_json::Value>,
) -> (u16, String) {
    let hdr = |t: Option<&str>, ip: Option<&str>| {
        (t.map(|t| format!("Bearer {t}")), ip.map(str::to_string))
    };
    let (auth, ip) = hdr(token, ip);
    let res = if method == "GET" {
        let mut req = agent.get(url);
        if let Some(a) = &auth {
            req = req.header("authorization", a.as_str());
        }
        if let Some(i) = &ip {
            req = req.header("fly-client-ip", i.as_str());
        }
        req.call()
    } else {
        let mut req = agent.post(url);
        if let Some(a) = &auth {
            req = req.header("authorization", a.as_str());
        }
        if let Some(i) = &ip {
            req = req.header("fly-client-ip", i.as_str());
        }
        match body {
            Some(b) => req.send_json(b),
            None => req.send_empty(),
        }
    };
    match res {
        Ok(mut r) => (
            r.status().as_u16(),
            r.body_mut().read_to_string().unwrap_or_default(),
        ),
        Err(ureq::Error::StatusCode(c)) => (c, String::new()),
        Err(e) => panic!("{method} {url}: {e}"),
    }
}

pub fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .into()
}

pub fn signup(agent: &ureq::Agent, base: &str, name: &str, ip: &str) -> String {
    let (c, b) = send(
        agent,
        "POST",
        &format!("{base}/api/signup"),
        None,
        Some(ip),
        Some(serde_json::json!({"username": name})),
    );
    assert_eq!(c, 201, "{b}");
    serde_json::from_str::<serde_json::Value>(&b).unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string()
}
