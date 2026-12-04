// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! WakaTime-style heartbeats: reading them, judging them and turning them into
//! editor time. No I/O here; `db.rs` stores the result.
//!
//! Privacy: a heartbeat carries a file path or URL (`entity`), a line number
//! and a branch. None of those are read into `Beat`, so none can be stored.

use std::collections::BTreeMap;

use serde_json::Value;

/// Most heartbeats one request may carry.
pub const MAX_BULK: usize = 1000;
/// Two heartbeats further apart than this are separate stretches of work.
pub const TIMEOUT_SECS: i64 = 120;
/// Same limit sync puts on project names.
const MAX_PROJECT_BYTES: usize = 100;
/// Editor time can't pass a full day.
const DAY_SECS: i64 = 86_400;

/// What we keep of a heartbeat. Time is in milliseconds so that two beats a
/// fraction of a second apart stay different.
#[derive(Debug, Clone, PartialEq)]
pub struct Beat {
    pub time_ms: i64,
    pub project: String,
    pub category: String,
    pub is_write: bool,
}

#[derive(Debug, PartialEq)]
pub enum Verdict {
    Keep(Beat),
    /// Fine to receive, but not hand work (AI or browser), so it isn't stored.
    /// The plugin still gets "accepted" so it doesn't retry.
    Skipped,
    /// Bad data. The plugin should drop it, not retry.
    Refused(String),
}

/// Pull the list of heartbeats out of a request body. Plugins send a JSON
/// array; a single object, `{"heartbeats": [...]}` and Hackatime's
/// `{"hackatime": {"heartbeats": [...]}}` are accepted too.
pub fn parse_body(bytes: &[u8]) -> Result<Vec<Value>, String> {
    let v: Value = serde_json::from_slice(bytes).map_err(|_| "body must be JSON".to_string())?;
    let items = match v {
        Value::Array(items) => items,
        Value::Object(ref o) if o.contains_key("hackatime") => {
            match &v["hackatime"]["heartbeats"] {
                Value::Array(items) => items.clone(),
                _ => return Err("no heartbeats found".into()),
            }
        }
        Value::Object(ref o) if o.contains_key("heartbeats") => match &v["heartbeats"] {
            Value::Array(items) => items.clone(),
            _ => return Err("no heartbeats found".into()),
        },
        Value::Object(_) => vec![v],
        _ => return Err("body must be a heartbeat or a list of heartbeats".into()),
    };
    if items.is_empty() {
        return Err("no heartbeats found".into());
    }
    if items.len() > MAX_BULK {
        return Err(format!("at most {MAX_BULK} heartbeats per request"));
    }
    Ok(items)
}

fn time_of(v: &Value) -> Option<f64> {
    let t = match &v["time"] {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => s.trim().parse().ok()?,
        _ => return None,
    };
    t.is_finite().then_some(t)
}

/// Categories that aren't hand work. Hackatime's only AI category is
/// `ai coding`; anything else starting with "ai " is treated the same way.
fn not_hand_work(h: &Value, category: &str) -> bool {
    let ai_category = category == "ai coding" || category == "ai" || category.starts_with("ai ");
    let ai_fields = h
        .as_object()
        .map(|o| o.iter().any(|(k, v)| k.starts_with("ai_") && !v.is_null()))
        .unwrap_or(false);
    let browser = category == "browsing" || matches!(h["type"].as_str(), Some("domain" | "url"));
    ai_category || ai_fields || browser
}

fn clean_project(h: &Value, last: &mut Option<String>) -> Result<Option<String>, String> {
    let raw = h["project"].as_str().unwrap_or("");
    let name: String = raw.chars().filter(|c| !c.is_control()).collect();
    let name = name.trim();
    // The plugin's way of saying "same project as the one before".
    let name = if name == "<<LAST_PROJECT>>" {
        match last {
            Some(p) => p.clone(),
            None => return Ok(None),
        }
    } else if name.is_empty() {
        "unknown".to_string()
    } else {
        name.to_string()
    };
    if name.len() > MAX_PROJECT_BYTES {
        return Err("project names must be at most 100 bytes".into());
    }
    *last = Some(name.clone());
    Ok(Some(name))
}

/// Decide what to do with one heartbeat. `earliest` and `latest` are unix
/// seconds. `last_project` is carried from one heartbeat to the next.
pub fn judge(h: &Value, earliest: i64, latest: i64, last_project: &mut Option<String>) -> Verdict {
    if !h.is_object() {
        return Verdict::Refused("a heartbeat must be a JSON object".into());
    }
    let category = h["category"].as_str().unwrap_or("").trim().to_lowercase();
    let category = if category.is_empty() {
        "coding".to_string()
    } else {
        category
    };
    if not_hand_work(h, &category) {
        return Verdict::Skipped;
    }
    let Some(t) = time_of(h) else {
        return Verdict::Refused("time must be a number of seconds since 1970".into());
    };
    if t < earliest as f64 || t > latest as f64 {
        return Verdict::Refused("time is outside the accepted range".into());
    }
    let project = match clean_project(h, last_project) {
        Ok(Some(p)) => p,
        Ok(None) => return Verdict::Skipped,
        Err(m) => return Verdict::Refused(m),
    };
    Verdict::Keep(Beat {
        time_ms: (t * 1000.0).round() as i64,
        project,
        category,
        is_write: h["is_write"].as_bool().unwrap_or(false),
    })
}

/// Editor seconds per project for the heartbeats of one UTC day.
///
/// `beats` are that day's heartbeats (`time_ms`, project), oldest first, from
/// every project together. Each one is worth the time until the next one, but
/// never more than two minutes, and goes to its own project. `next_after` is
/// the first heartbeat after the day, so the last one of the day can be worth
/// something. A heartbeat with nothing after it yet is worth nothing, so the
/// number can only grow when more arrive. The day's total never passes 24h.
pub fn credit(beats: &[(i64, String)], next_after: Option<i64>) -> BTreeMap<String, i64> {
    let mut ms: BTreeMap<String, i64> = BTreeMap::new();
    for (i, (time, project)) in beats.iter().enumerate() {
        let next = beats.get(i + 1).map(|b| b.0).or(next_after);
        if let Some(next) = next {
            let gap = (next - time).clamp(0, TIMEOUT_SECS * 1000);
            *ms.entry(project.clone()).or_default() += gap;
        }
    }
    let mut left = DAY_SECS;
    ms.into_iter()
        .map(|(project, ms)| {
            let secs = (ms / 1000).min(left);
            left -= secs;
            (project, secs)
        })
        .filter(|(_, secs)| *secs > 0)
        .collect()
}

fn base64_value(c: u8) -> Option<u32> {
    match c {
        b'A'..=b'Z' => Some((c - b'A') as u32),
        b'a'..=b'z' => Some((c - b'a') as u32 + 26),
        b'0'..=b'9' => Some((c - b'0') as u32 + 52),
        b'+' | b'-' => Some(62),
        b'/' | b'_' => Some(63),
        _ => None,
    }
}

/// Plain base64 decoding (padding optional), enough for `Authorization: Basic`.
pub fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let (mut acc, mut bits) = (0u32, 0);
    for c in s.trim_end_matches('=').bytes() {
        acc = (acc << 6) | base64_value(c)?;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// The token from an `Authorization` header value: `Bearer <token>`, or
/// `Basic base64(<token>)` the way WakaTime plugins send their API key. A
/// `user:` or trailing `:` in the Basic form is ignored.
pub fn token_from_authorization(value: &str) -> Option<String> {
    let value = value.trim();
    if let Some(t) = value.strip_prefix("Bearer ") {
        return Some(t.trim().to_string());
    }
    let encoded = value.strip_prefix("Basic ")?;
    let decoded = String::from_utf8(base64_decode(encoded.trim())?).ok()?;
    let token = decoded.split(':').rfind(|p| !p.is_empty())?;
    Some(token.to_string())
}

#[cfg(test)]
pub fn base64_encode(data: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | ((*b as u32) << (16 - 8 * i)));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(A[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn judge_one(h: Value) -> Verdict {
        judge(&h, 1_000, 2_000, &mut None)
    }

    #[test]
    fn keeps_only_the_four_fields() {
        let v = judge_one(
            json!({"time": 1500.25, "project": "game", "category": "Coding",
            "is_write": true, "entity": "/home/me/secret.rs", "lineno": 4, "branch": "x"}),
        );
        assert_eq!(
            v,
            Verdict::Keep(Beat {
                time_ms: 1_500_250,
                project: "game".into(),
                category: "coding".into(),
                is_write: true
            })
        );
    }

    #[test]
    fn ai_and_browser_heartbeats_are_skipped() {
        for h in [
            json!({"time": 1500, "category": "ai coding", "project": "a"}),
            json!({"time": 1500, "category": "AI Coding", "project": "a"}),
            json!({"time": 1500, "project": "a", "ai_model": "claude"}),
            json!({"time": 1500, "category": "browsing", "project": "a"}),
            json!({"time": 1500, "type": "url", "project": "a"}),
        ] {
            assert_eq!(judge_one(h), Verdict::Skipped);
        }
        // Null AI fields don't count as AI.
        let h = json!({"time": 1500, "project": "a", "ai_model": null});
        assert!(matches!(judge_one(h), Verdict::Keep(_)));
    }

    #[test]
    fn times_outside_the_window_are_refused() {
        for t in [999.0, 2001.0] {
            let v = judge_one(json!({"time": t, "project": "a"}));
            assert!(matches!(v, Verdict::Refused(_)), "{t}");
        }
        assert!(matches!(
            judge_one(json!({"project": "a"})),
            Verdict::Refused(_)
        ));
        assert!(matches!(
            judge_one(json!({"time": "1500", "project": "a"})),
            Verdict::Keep(_)
        ));
        assert!(matches!(judge_one(json!(5)), Verdict::Refused(_)));
    }

    #[test]
    fn project_names_are_cleaned() {
        let mut last = None;
        let a = judge(
            &json!({"time": 1500, "project": "  one\u{0}\n "}),
            0,
            2000,
            &mut last,
        );
        assert!(matches!(a, Verdict::Keep(Beat { ref project, .. }) if project == "one"));
        let b = judge(
            &json!({"time": 1501, "project": "<<LAST_PROJECT>>"}),
            0,
            2000,
            &mut last,
        );
        assert!(matches!(b, Verdict::Keep(Beat { ref project, .. }) if project == "one"));
        let c = judge(&json!({"time": 1501}), 0, 2000, &mut None);
        assert!(matches!(c, Verdict::Keep(Beat { ref project, .. }) if project == "unknown"));
        let d = judge(
            &json!({"time": 1501, "project": "<<LAST_PROJECT>>"}),
            0,
            2000,
            &mut None,
        );
        assert_eq!(d, Verdict::Skipped);
        let long = "x".repeat(101);
        let e = judge(&json!({"time": 1501, "project": long}), 0, 2000, &mut None);
        assert!(matches!(e, Verdict::Refused(_)));
    }

    #[test]
    fn body_shapes() {
        assert_eq!(parse_body(br#"[{"time":1},{"time":2}]"#).unwrap().len(), 2);
        assert_eq!(parse_body(br#"{"time":1}"#).unwrap().len(), 1);
        assert_eq!(
            parse_body(br#"{"heartbeats":[{"time":1}]}"#).unwrap().len(),
            1
        );
        assert_eq!(
            parse_body(br#"{"hackatime":{"heartbeats":[{"time":1}]}}"#)
                .unwrap()
                .len(),
            1
        );
        assert!(parse_body(b"[]").is_err());
        assert!(parse_body(b"nope").is_err());
        let big = serde_json::to_vec(&vec![json!({"time": 1}); MAX_BULK + 1]).unwrap();
        assert!(parse_body(&big).is_err());
    }

    fn beats(times: &[(i64, &str)]) -> Vec<(i64, String)> {
        times
            .iter()
            .map(|(t, p)| (t * 1000, p.to_string()))
            .collect()
    }

    #[test]
    fn two_minute_rule() {
        // 60s, 60s, then a long break: the third is worth the full 2 minutes
        // and the last one (nothing after it yet) is worth nothing.
        let b = beats(&[(0, "a"), (60, "a"), (120, "a"), (1000, "a")]);
        assert_eq!(credit(&b, None)["a"], 60 + 60 + 120);
        // Exactly two minutes apart still counts in full; more is capped.
        let b = beats(&[(0, "a"), (120, "a"), (500, "a")]);
        assert_eq!(credit(&b, None)["a"], 240);
    }

    #[test]
    fn credit_goes_to_the_earlier_beats_project() {
        let b = beats(&[(0, "a"), (30, "b"), (90, "b")]);
        let c = credit(&b, Some(1_000_000));
        assert_eq!(c["a"], 30);
        assert_eq!(c["b"], 60 + 120);
        // The next day's first beat is 10s later: the last beat gets 10s.
        let c = credit(&beats(&[(0, "a")]), Some(10_000));
        assert_eq!(c["a"], 10);
    }

    #[test]
    fn a_day_never_passes_24_hours() {
        // Overlapping duplicates can't happen in the table, but the cap is a
        // guarantee, so check it directly with beats every second.
        let b: Vec<(i64, String)> = (0..90_000).map(|i| (i * 1000, "a".to_string())).collect();
        assert_eq!(credit(&b, None)["a"], 86_400);
    }

    #[test]
    fn authorization_forms() {
        assert_eq!(token_from_authorization("Bearer abc").unwrap(), "abc");
        let basic = format!("Basic {}", base64_encode(b"abc123"));
        assert_eq!(token_from_authorization(&basic).unwrap(), "abc123");
        let basic = format!("Basic {}", base64_encode(b"abc123:"));
        assert_eq!(token_from_authorization(&basic).unwrap(), "abc123");
        assert!(token_from_authorization("Basic !!!").is_none());
        assert!(token_from_authorization("Digest x").is_none());
    }
}
