// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Read your own Hackatime totals on this computer, with the key already in
//! your WakaTime config. The key goes to Hackatime and nowhere else: not to
//! the Ember server, not into a URL, not into an error message.
//!
//! Hackatime numbers are reported by this computer and not checked by Ember.
//! They are never added to any Ember total.

use std::fmt;
use std::time::Duration;

use crate::sync::Config;
use crate::wakatime;

const SUFFIX: &str = "/api/hackatime/v1";
#[allow(dead_code)] // used by `ember auto` in the next PR
const STATS_OFF_BODY: &str = "user has disabled public stats";
const MAX_RANGE_DAYS: i64 = 366;
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

/// Where to read Hackatime and with which key.
#[derive(Clone)]
pub struct Source {
    pub api_url: String,
    key: String,
    /// The settings came from Ember's backup because `wakatime on` is active.
    pub from_backup: bool,
}

impl fmt::Debug for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Source")
            .field("api_url", &self.api_url)
            .field("key", &"***")
            .field("from_backup", &self.from_backup)
            .finish()
    }
}

impl Source {
    pub fn host(&self) -> String {
        wakatime::host_of(&self.api_url)
    }

    #[cfg(test)]
    pub(crate) fn for_test(api_url: &str, key: &str) -> Source {
        Source {
            api_url: api_url.to_string(),
            key: key.to_string(),
            from_backup: false,
        }
    }
}

/// One project's seconds on one UTC day, as Hackatime counts them.
#[derive(Debug, Clone, PartialEq)]
pub struct Day {
    pub date: String,
    pub project: String,
    pub secs: i64,
}

/// A Hackatime failure. The text never holds the key.
#[derive(Debug, Clone, PartialEq)]
pub struct HtError {
    pub msg: String,
    /// Seconds from a 429's `Retry-After`.
    pub retry_after: Option<u64>,
}

impl fmt::Display for HtError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.msg)
    }
}

fn err(msg: impl Into<String>) -> HtError {
    HtError {
        msg: msg.into(),
        retry_after: None,
    }
}

fn clean_key(key: &str) -> bool {
    !key.is_empty() && !key.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// All the rules for finding a Hackatime key, with no file or network access.
/// Returns `None` when there is nothing safe to use.
pub fn source_from(
    cfg_text: Option<&str>,
    backup_text: Option<&str>,
    cfg: Option<&Config>,
) -> Option<Source> {
    let text = cfg_text.unwrap_or("");
    let set = |k: &str| wakatime::get(text, k).is_some_and(|v| !v.is_empty());
    if set("import_cfg") || set("api_key_vault_cmd") {
        return None;
    }
    let mut url = wakatime::get(text, "api_url").filter(|v| !v.is_empty())?;
    let mut key = wakatime::get(text, "api_key").unwrap_or_default();
    let mut from_backup = false;
    if let Some(c) = cfg {
        if url.trim_end_matches('/') == wakatime::api_url(&c.server) {
            // `ember wakatime on` is active: the real settings are in the backup.
            let v: serde_json::Value = serde_json::from_str(backup_text?).ok()?;
            url = v["api_url"].as_str().filter(|u| !u.is_empty())?.to_string();
            key = v["api_key"].as_str().unwrap_or_default().to_string();
            from_backup = true;
        }
    }
    let url = url.trim_end_matches('/').to_string();
    let host = wakatime::host_of(&url);
    if !url.starts_with("https://") || !url.ends_with(SUFFIX) || host.is_empty() {
        return None;
    }
    if host.contains('@') || host.chars().any(char::is_whitespace) {
        return None;
    }
    if !clean_key(&key) {
        return None;
    }
    if let Some(c) = cfg {
        if host == wakatime::host_of(&c.server) || key == c.token {
            return None;
        }
    }
    Some(Source {
        api_url: url,
        key,
        from_backup,
    })
}

/// Look for a Hackatime key on this computer. Makes no network call.
pub fn source(cfg: Option<&Config>) -> Option<Source> {
    if std::env::var_os("WAKATIME_API_KEY").is_some_and(|v| !v.is_empty()) {
        return None;
    }
    let path = wakatime::cfg_path().ok()?;
    let text = std::fs::read_to_string(&path).ok();
    let backup = crate::store::data_dir()
        .ok()
        .and_then(|d| std::fs::read_to_string(d.join(wakatime::BACKUP)).ok());
    source_from(text.as_deref(), backup.as_deref(), cfg)
}

/// Where the settings were found, for messages. Never the key.
pub fn where_found(src: &Source) -> String {
    if src.from_backup {
        "in Ember's backup, wakatime-backup.json".to_string()
    } else {
        match wakatime::cfg_path() {
            Ok(p) => format!("in {}", p.display()),
            Err(_) => "in your WakaTime config".to_string(),
        }
    }
}

/// Remove control characters and cut to `max` bytes on a character boundary.
fn tidy(s: &str, max: usize) -> String {
    let t: String = s.chars().filter(|c| !c.is_control()).collect();
    let t = t.trim();
    let mut end = t.len().min(max);
    while !t.is_char_boundary(end) {
        end -= 1;
    }
    t[..end].to_string()
}

struct Reply {
    status: u16,
    body: String,
    retry_after: Option<u64>,
}

fn http_get(url: &str, key: Option<&str>, timeout: Duration) -> Result<Reply, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(timeout))
        .max_redirects(0)
        .build()
        .into();
    let mut req = agent.get(url);
    if let Some(k) = key {
        req = req.header("Authorization", format!("Bearer {k}"));
    }
    let mut res = req.call().map_err(|e| e.to_string())?;
    let status = res.status().as_u16();
    let retry_after = res
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok());
    let body = res.body_mut().read_to_string().unwrap_or_default();
    Ok(Reply {
        status,
        body,
        retry_after,
    })
}

fn redact(text: &str, key: &str) -> String {
    if key.is_empty() {
        text.to_string()
    } else {
        text.replace(key, "***")
    }
}

fn failure(src: &Source, r: &Reply) -> HtError {
    let json_err = serde_json::from_str::<serde_json::Value>(&r.body)
        .ok()
        .and_then(|v| v["error"].as_str().map(|e| tidy(&redact(e, &src.key), 200)));
    let msg = match r.status {
        401 | 403 => format!(
            "Hackatime said {}: the key in {} was not accepted",
            r.status,
            where_found(src)
        ),
        429 => "Hackatime said 429: too many requests, will wait".to_string(),
        s => match json_err {
            Some(e) if !e.is_empty() => format!("Hackatime said {s}: {e}"),
            _ => format!("Hackatime said {s}"),
        },
    };
    HtError {
        msg: redact(&msg, &src.key),
        retry_after: if r.status == 429 { r.retry_after } else { None },
    }
}

fn send(src: &Source, url: &str, timeout: Duration) -> Result<Reply, HtError> {
    let r = http_get(url, Some(&src.key), timeout).map_err(|e| {
        err(redact(
            &format!("could not reach {}: {}", src.host(), tidy(&e, 200)),
            &src.key,
        ))
    })?;
    if (300..400).contains(&r.status) {
        return Err(err(format!(
            "Hackatime at {} answered with a redirect; not following it",
            src.host()
        )));
    }
    if !(200..300).contains(&r.status) {
        return Err(failure(src, &r));
    }
    Ok(r)
}

/// Hackatime's numeric user id. Nothing is shown or sent before this works:
/// it turns away an Ember address left in the config, which has no
/// `users/current` route.
pub fn account(src: &Source, timeout: Duration) -> Result<String, HtError> {
    let r = send(src, &format!("{}/users/current", src.api_url), timeout)?;
    let v: serde_json::Value = serde_json::from_str(&r.body)
        .map_err(|_| err(format!("{} did not answer like Hackatime", src.host())))?;
    match v["data"]["id"].as_str() {
        Some(id) if (1..=20).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit()) => {
            Ok(id.to_string())
        }
        _ => Err(err(format!("{} did not answer like Hackatime", src.host()))),
    }
}

/// Days since 1970-01-01 for `YYYY-MM-DD`.
fn day_number(date: &str) -> Option<i64> {
    let b = date.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let y: i64 = date.get(0..4)?.parse().ok()?;
    let m: i64 = date.get(5..7)?.parse().ok()?;
    let d: i64 = date.get(8..10)?.parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

/// Daily project totals from `start` to `end` (both `YYYY-MM-DD`, UTC days).
pub fn fetch_days(
    src: &Source,
    start: &str,
    end: &str,
    timeout: Duration,
) -> Result<Vec<Day>, HtError> {
    let (Some(a), Some(b)) = (day_number(start), day_number(end)) else {
        return Err(err("bad date"));
    };
    if b < a || b - a + 1 > MAX_RANGE_DAYS {
        return Err(err("Hackatime reads at most 366 days at a time"));
    }
    let url = format!(
        "{}/users/current/summaries?start={start}&end={end}&timezone=UTC",
        src.api_url
    );
    let r = send(src, &url, timeout)?;
    let v: serde_json::Value = serde_json::from_str(&r.body)
        .map_err(|_| err(format!("{} did not answer like Hackatime", src.host())))?;
    let mut out: Vec<Day> = Vec::new();
    for d in v["data"].as_array().into_iter().flatten() {
        let Some(date) = d["range"]["date"]
            .as_str()
            .filter(|s| day_number(s).is_some())
        else {
            continue;
        };
        for p in d["projects"].as_array().into_iter().flatten() {
            let (Some(name), Some(secs)) = (p["name"].as_str(), p["total_seconds"].as_f64()) else {
                continue;
            };
            let name = tidy(name, 100);
            if name.is_empty() || !secs.is_finite() || secs < 1.0 {
                continue;
            }
            let secs = secs as i64;
            match out.iter_mut().find(|x| x.date == date && x.project == name) {
                Some(x) => x.secs += secs,
                None => out.push(Day {
                    date: date.to_string(),
                    project: name,
                    secs,
                }),
            }
        }
    }
    Ok(out)
}

/// Whether the person turned public stats off on Hackatime. Asked with no key,
/// because with the person's own key Hackatime answers 200 either way.
#[allow(dead_code)] // used by `ember auto` in the next PR
pub fn public_stats_off(src: &Source, id: &str, timeout: Duration) -> Option<bool> {
    let base = src.api_url.strip_suffix(SUFFIX)?;
    let r = http_get(&format!("{base}/api/v1/users/{id}/stats"), None, timeout).ok()?;
    match r.status {
        200 => Some(false),
        403 => {
            let said = serde_json::from_str::<serde_json::Value>(&r.body)
                .ok()
                .and_then(|v| v["error"].as_str().map(String::from));
            (said.as_deref() == Some(STATS_OFF_BODY)).then_some(true)
        }
        _ => None,
    }
}

fn hours_minutes(secs: i64) -> String {
    format!("{}h {}m", secs / 3600, secs % 3600 / 60)
}

/// The extra lines for `ember wakatime status`. `None` when no key was found.
pub fn status_lines(cfg: Option<&Config>) -> Option<String> {
    let src = source(cfg)?;
    Some(status_text(&src, DEFAULT_TIMEOUT))
}

fn status_text(src: &Source, timeout: Duration) -> String {
    let first = format!(
        "Hackatime: key found for {} ({})",
        src.host(),
        where_found(src)
    );
    if let Err(e) = account(src, timeout) {
        return format!("{first}\nHackatime: {e}");
    }
    let today = ember_core::day::utc_date(crate::store::now());
    match fetch_days(src, &today, &today, timeout) {
        Ok(days) => {
            let secs: i64 = days.iter().map(|d| d.secs).sum();
            format!(
                "{first}\nToday (UTC) on Hackatime: {}, as Hackatime counts it (read just now, not sent to Ember)",
                hours_minutes(secs)
            )
        }
        Err(e) => format!("{first}\nHackatime: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::tests::fake_server_seq;

    const KEY: &str = "ht-key-123";
    const HT: &str = "[settings]\napi_url = https://hackatime.hackclub.com/api/hackatime/v1\napi_key = ht-key-123\n";

    fn cfg() -> Config {
        Config {
            server: "https://ember.example".into(),
            token: "ember-token".into(),
        }
    }

    fn fake_src(url: &str) -> Source {
        Source::for_test(&format!("{url}/api/hackatime/v1"), KEY)
    }

    fn quick() -> Duration {
        Duration::from_secs(5)
    }

    #[test]
    fn source_rules() {
        let c = cfg();
        let s = source_from(Some(HT), None, Some(&c)).unwrap();
        assert_eq!(s.host(), "hackatime.hackclub.com");
        assert!(!s.from_backup);
        // no api_url: the key belongs to wakatime.com
        assert!(source_from(Some("[settings]\napi_key = k\n"), None, Some(&c)).is_none());
        // wakatime.com
        let wt = "[settings]\napi_url = https://api.wakatime.com/api/v1\napi_key = k\n";
        assert!(source_from(Some(wt), None, Some(&c)).is_none());
        // plain http
        let http = HT.replace("https://", "http://");
        assert!(source_from(Some(&http), None, Some(&c)).is_none());
        // key is Ember's token
        let tok = HT.replace(KEY, "ember-token");
        assert!(source_from(Some(&tok), None, Some(&c)).is_none());
        // key with a space
        assert!(source_from(Some(&HT.replace(KEY, "a b")), None, Some(&c)).is_none());
        // import_cfg
        let imp = format!("{HT}import_cfg = ~/x\n");
        assert!(source_from(Some(&imp), None, Some(&c)).is_none());
        // Ember's own host
        let own =
            "[settings]\napi_url = https://ember.example/other/api/hackatime/v1\napi_key = k\n";
        assert!(source_from(Some(own), None, Some(&c)).is_none());
    }

    #[test]
    fn active_ember_reads_the_backup() {
        let c = cfg();
        let on =
            "[settings]\napi_url = https://ember.example/api/hackatime/v1\napi_key = ember-token\n";
        let backup = format!(
            r#"{{"api_url":"https://hackatime.hackclub.com/api/hackatime/v1","api_key":"{KEY}"}}"#
        );
        let s = source_from(Some(on), Some(&backup), Some(&c)).unwrap();
        assert!(s.from_backup);
        assert_eq!(s.host(), "hackatime.hackclub.com");
        assert!(source_from(Some(on), None, Some(&c)).is_none());
    }

    #[test]
    fn debug_hides_the_key() {
        let s = source_from(Some(HT), None, Some(&cfg())).unwrap();
        assert!(!format!("{s:?}").contains(KEY));
    }

    #[test]
    fn account_accepts_only_a_numeric_id() {
        let (url, h) = fake_server_seq(vec![("200 OK", r#"{"data":{"id":"12345"}}"#)]);
        assert_eq!(account(&fake_src(&url), quick()).unwrap(), "12345");
        let seen = h.join().unwrap();
        assert!(seen[0].starts_with("GET /api/hackatime/v1/users/current "));
        assert!(seen[0].contains(&format!("Bearer {KEY}")));
        for (st, body) in [
            ("404 Not Found", "{}"),
            ("200 OK", r#"{"data":{"id":null}}"#),
            ("200 OK", r#"{"data":{}}"#),
            ("200 OK", r#"{"data":{"id":"12a"}}"#),
        ] {
            let (url, h) = fake_server_seq(vec![(st, body)]);
            assert!(account(&fake_src(&url), quick()).is_err());
            h.join().unwrap();
        }
    }

    #[test]
    fn fetch_days_sends_bearer_and_utc_and_parses_oddities() {
        let long = "x".repeat(150);
        let body: &'static str = Box::leak(
            format!(
                r#"{{"data":[{{"range":{{"date":"2026-12-06"}},"projects":[
                {{"name":"Other","total_seconds":60.5}},
                {{"name":"","total_seconds":9}},
                {{"name":"{long}","total_seconds":30}},
                {{"name":"nosecs"}},
                {{"name":"zero","total_seconds":0}},
                {{"name":"game","total_seconds":100}},
                {{"name":"game","total_seconds":20}}]}},
                {{"range":{{"date":"nope"}},"projects":[]}}]}}"#
            )
            .into_boxed_str(),
        );
        let (url, h) = fake_server_seq(vec![("200 OK", body)]);
        let days = fetch_days(&fake_src(&url), "2026-12-06", "2026-12-06", quick()).unwrap();
        let seen = h.join().unwrap();
        assert!(seen[0].contains(&format!("Bearer {KEY}")));
        let line = seen[0].lines().next().unwrap();
        assert!(line.contains("timezone=UTC") && !line.contains("api_key") && !line.contains(KEY));
        assert_eq!(days.len(), 3);
        assert!(days.iter().any(|d| d.project == "game" && d.secs == 120));
        assert!(days.iter().any(|d| d.project == "Other" && d.secs == 60));
        assert!(days.iter().any(|d| d.project.len() == 100));
    }

    #[test]
    fn errors_never_hold_the_key() {
        for st in ["400 Bad Request", "401 Unauthorized", "500 Server Error"] {
            let body: &'static str =
                Box::leak(format!(r#"{{"error":"bad key {KEY} here"}}"#).into_boxed_str());
            let (url, h) = fake_server_seq(vec![(st, body)]);
            let e = fetch_days(&fake_src(&url), "2026-12-06", "2026-12-06", quick()).unwrap_err();
            h.join().unwrap();
            assert!(!e.msg.contains(KEY), "{}", e.msg);
            assert!(e.msg.contains("Hackatime said"));
        }
    }

    #[test]
    fn a_429_carries_retry_after() {
        let (url, h) = fake_server_seq(vec![("429 Too Many Requests\r\nRetry-After: 600", "{}")]);
        let e = fetch_days(&fake_src(&url), "2026-12-06", "2026-12-06", quick()).unwrap_err();
        h.join().unwrap();
        assert_eq!(e.retry_after, Some(600));
    }

    #[test]
    fn a_367_day_range_is_refused_without_a_request() {
        // Nothing listens here: a request would fail with "could not reach".
        let src = fake_src("http://127.0.0.1:1");
        let e = fetch_days(&src, "2025-01-01", "2026-01-02", quick()).unwrap_err();
        assert!(e.msg.contains("366"));
        // 366 days exactly is allowed (fails only on the network).
        let e = fetch_days(&src, "2025-01-01", "2026-01-01", quick()).unwrap_err();
        assert!(e.msg.contains("could not reach"));
    }

    #[test]
    fn a_redirect_is_an_error_and_is_not_followed() {
        let (other, other_h) = fake_server_seq(vec![("200 OK", "{}")]);
        let status: &'static str =
            Box::leak(format!("302 Found\r\nLocation: {other}/steal").into_boxed_str());
        let (url, h) = fake_server_seq(vec![(status, "")]);
        let e = fetch_days(&fake_src(&url), "2026-12-06", "2026-12-06", quick()).unwrap_err();
        h.join().unwrap();
        assert!(e.msg.contains("redirect") || e.msg.contains("could not reach"));
        // the second server never got a request, so its thread is still waiting
        assert!(!other_h.is_finished());
    }

    #[test]
    fn public_stats_answers() {
        let src_for = |url: &str| fake_src(url);
        let (url, h) = fake_server_seq(vec![(
            "403 Forbidden",
            r#"{"error":"user has disabled public stats"}"#,
        )]);
        assert_eq!(public_stats_off(&src_for(&url), "7", quick()), Some(true));
        let seen = h.join().unwrap();
        assert!(seen[0].starts_with("GET /api/v1/users/7/stats "));
        assert!(!seen[0].to_lowercase().contains("authorization"));
        let (url, h) = fake_server_seq(vec![("403 Forbidden", r#"{"error":"proxy"}"#)]);
        assert_eq!(public_stats_off(&src_for(&url), "7", quick()), None);
        h.join().unwrap();
        let (url, h) = fake_server_seq(vec![("200 OK", "{}")]);
        assert_eq!(public_stats_off(&src_for(&url), "7", quick()), Some(false));
        h.join().unwrap();
    }

    #[test]
    fn a_silent_server_is_not_known() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let t = std::thread::spawn(move || {
            let _c = l.accept();
            std::thread::sleep(Duration::from_millis(800));
        });
        let src = fake_src(&url);
        assert_eq!(
            public_stats_off(&src, "7", Duration::from_millis(200)),
            None
        );
        t.join().unwrap();
    }

    #[test]
    fn status_text_shows_today_and_failures() {
        let (url, h) = fake_server_seq(vec![
            ("200 OK", r#"{"data":{"id":"5"}}"#),
            (
                "200 OK",
                r#"{"data":[{"range":{"date":"2026-12-06"},"projects":[{"name":"a","total_seconds":4800}]}]}"#,
            ),
        ]);
        let t = status_text(&fake_src(&url), quick());
        h.join().unwrap();
        assert!(t.contains("1h 20m") && t.contains("not sent to Ember") && !t.contains(KEY));
        let (url, h) = fake_server_seq(vec![("404 Not Found", "{}")]);
        let t = status_text(&fake_src(&url), quick());
        h.join().unwrap();
        assert!(t.contains("Hackatime said 404") && !t.contains("Today"));
    }
}
