// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Token stats per model. On, but only read when you ask. `ember tokens off` stops it.
//!
//! Claude Code and Codex already write how many tokens each reply used into
//! their own session logs. `ember tokens` reads those
//! logs and adds the numbers up per model. It keeps nothing: no new file, no
//! ledger entry, and nothing is ever uploaded or synced. Prompt text, file
//! names and project names are never read out of the logs, only the model name,
//! the time and the token counts.
//!
//! Each model also gets an estimated cost, from the list prices in
//! [`crate::prices`]. It is worked out on this computer; nothing is looked up.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use ember_core::parse_rfc3339;
use serde_json::Value;

use crate::prices::{self, Reply};
use crate::store;

/// Token counts for one model.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Usage {
    pub input: u64,
    pub cached: u64,
    pub output: u64,
    /// Estimated cost in nanodollars. Zero when the model has no known price,
    /// which [`render`] shows as unknown.
    pub cost: u64,
}

impl Usage {
    fn add(&mut self, other: Usage) {
        self.input = self.input.saturating_add(other.input);
        self.cached = self.cached.saturating_add(other.cached);
        self.output = self.output.saturating_add(other.output);
        self.cost = self.cost.saturating_add(other.cost);
    }
}

/// One reply's counts and estimated cost. `input` in [`Usage`] includes what
/// was written to the cache.
fn usage_of(model: &str, reply: Reply) -> Usage {
    Usage {
        input: reply.input + reply.cache_write_5m + reply.cache_write_1h,
        cached: reply.cache_read,
        output: reply.output,
        cost: prices::cost(model, reply).unwrap_or(0),
    }
}

fn flag_path() -> Result<PathBuf, String> {
    Ok(store::data_dir()?.join("tokens_off"))
}

pub fn enabled() -> bool {
    flag_path().is_ok_and(|p| !p.exists())
}

/// No single reply has more tokens than this, so a bigger count is damage. It
/// also keeps the sums on one reply far from the largest number that fits.
const MOST_PER_REPLY: u64 = 1_000_000_000;

fn num(v: &Value, key: &str) -> u64 {
    v.get(key)
        .and_then(Value::as_u64)
        .filter(|n| *n <= MOST_PER_REPLY)
        .unwrap_or(0)
}

/// Claude Code's replies by message id: the model, the time and the counts.
pub(crate) type Replies = HashMap<String, (String, i64, Usage)>;

/// Read Claude Code transcript lines. A reply is written several times as it
/// streams, all with the same message id, so only the last copy is counted.
/// Forking a session copies its replies into the new transcript, so `replies`
/// is shared by all of them.
pub(crate) fn read_claude(text: &str, replies: &mut Replies) {
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(msg) = v.get("message") else {
            continue;
        };
        let (Some(model), Some(id), Some(u)) = (
            msg.get("model").and_then(Value::as_str),
            msg.get("id").and_then(Value::as_str),
            msg.get("usage"),
        ) else {
            continue;
        };
        if model.starts_with('<') {
            continue; // "<synthetic>" placeholders
        }
        let Some(ts) = v
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(parse_rfc3339)
        else {
            continue;
        };
        // The split by cache lifetime is nested; older logs only have the total.
        let written = num(u, "cache_creation_input_tokens");
        let hour = u
            .get("cache_creation")
            .map_or(0, |c| num(c, "ephemeral_1h_input_tokens"))
            .min(written);
        let usage = usage_of(
            model,
            Reply {
                input: num(u, "input_tokens"),
                cache_read: num(u, "cache_read_input_tokens"),
                cache_write_5m: written - hour,
                cache_write_1h: hour,
                output: num(u, "output_tokens"),
                fast: u.get("speed").and_then(Value::as_str) == Some("fast"),
            },
        );
        replies.insert(id.to_string(), (model.to_string(), ts, usage));
    }
}

pub(crate) fn add_replies(replies: Replies, since: i64, out: &mut BTreeMap<String, Usage>) {
    for (model, ts, usage) in replies.into_values() {
        if ts >= since {
            out.entry(model).or_default().add(usage);
        }
    }
}

/// Read Codex rollout lines. The model comes from the latest `turn_context`;
/// each `token_count` event carries that turn's usage in `last_token_usage`.
pub fn read_codex(text: &str, since: i64, out: &mut BTreeMap<String, Usage>) {
    let mut model = String::from("unknown");
    let mut prev_total: Option<Value> = None;
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(p) = v.get("payload") else {
            continue;
        };
        match v.get("type").and_then(Value::as_str) {
            Some("turn_context") => {
                if let Some(m) = p.get("model").and_then(Value::as_str) {
                    model = m.to_string();
                }
            }
            Some("event_msg") if p.get("type").and_then(Value::as_str) == Some("token_count") => {
                let Some(info) = p.get("info").filter(|i| !i.is_null()) else {
                    continue;
                };
                // Codex repeats the same event; skip it when the running total
                // hasn't moved.
                let total = info.get("total_token_usage").cloned();
                if total.is_some() && total == prev_total {
                    continue;
                }
                prev_total = total;
                let Some(last) = info.get("last_token_usage") else {
                    continue;
                };
                let Some(ts) = v
                    .get("timestamp")
                    .and_then(Value::as_str)
                    .and_then(parse_rfc3339)
                else {
                    continue;
                };
                if ts < since {
                    continue;
                }
                let cached = num(last, "cached_input_tokens");
                let usage = usage_of(
                    &model,
                    Reply {
                        input: num(last, "input_tokens").saturating_sub(cached),
                        cache_read: cached,
                        output: num(last, "output_tokens"),
                        ..Reply::default()
                    },
                );
                out.entry(model.clone()).or_default().add(usage);
            }
            _ => {}
        }
    }
}

/// Every `.jsonl` file under `dir` (symlinks skipped) changed since `since`.
fn jsonl_files(dir: &Path, since: i64, prefix: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries.flatten() {
            let path = e.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|x| x == "jsonl")
                && path
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with(prefix))
            {
                let fresh = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .is_none_or(|d| d.as_secs() as i64 >= since);
                if fresh {
                    out.push(path);
                }
            }
        }
    }
    out.sort();
    out
}

fn home_dir(var: &str, default: &str) -> Option<PathBuf> {
    std::env::var_os(var).map(PathBuf::from).or_else(|| {
        std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(|h| PathBuf::from(h).join(default))
    })
}

pub fn collect(since: i64) -> BTreeMap<String, Usage> {
    let mut out = BTreeMap::new();
    if let Some(dir) = home_dir("CLAUDE_CONFIG_DIR", ".claude") {
        let mut replies = Replies::new();
        for f in jsonl_files(&dir.join("projects"), since, "") {
            if let Ok(text) = std::fs::read_to_string(&f) {
                read_claude(&text, &mut replies);
            }
        }
        add_replies(replies, since, &mut out);
    }
    if let Some(dir) = crate::codex::sessions_dir() {
        for f in jsonl_files(&dir, since, "rollout-") {
            if let Ok(text) = std::fs::read_to_string(&f) {
                read_codex(&text, since, &mut out);
            }
        }
    }
    out
}

/// Nanodollars as dollars, to the cent.
fn dollars(nanos: u64) -> String {
    match nanos.saturating_add(5_000_000) / 10_000_000 {
        0 if nanos > 0 => "<$0.01".into(),
        cents => format!("${}.{:02}", cents / 100, cents % 100),
    }
}

pub fn render(stats: &BTreeMap<String, Usage>, days: i64) -> String {
    if stats.is_empty() {
        return format!("No Claude Code or Codex token usage found in the last {days} days.\n");
    }
    let mut rows: Vec<_> = stats.iter().collect();
    rows.sort_by_key(|(_, u)| {
        std::cmp::Reverse(u.input.saturating_add(u.cached).saturating_add(u.output))
    });
    let mut s =
        format!("Tokens in the last {days} days (read from your own logs, never uploaded)\n");
    let line = |name: &str, u: Usage, cost: &str| {
        format!(
            "{name:<28} {:>12} {:>12} {:>12} {cost:>10}\n",
            u.input, u.cached, u.output
        )
    };
    s.push_str(&format!(
        "{:<28} {:>12} {:>12} {:>12} {:>10}\n",
        "model", "input", "cached", "output", "est. cost"
    ));
    let mut total = Usage::default();
    let mut unknown = 0;
    for (m, u) in &rows {
        total.add(**u);
        // A reply with no tokens costs nothing whatever the model is.
        let priced = prices::cost(m, Reply::default()).is_some();
        unknown += usize::from(!priced);
        let cost = if priced {
            dollars(u.cost)
        } else {
            "unknown".into()
        };
        s.push_str(&line(m, **u, &cost));
    }
    let cost = if unknown == rows.len() {
        "unknown".into()
    } else {
        dollars(total.cost)
    };
    s.push_str(&line("total", total, &cost));
    s.push_str(&format!(
        "\nCost is an estimate: API list prices as of {}. A subscription or plan bills differently.\n",
        prices::AS_OF
    ));
    if unknown > 0 && unknown < rows.len() {
        s.push_str(&format!(
            "The total leaves out {unknown} model(s) with no known price.\n"
        ));
    }
    s
}

pub fn run(rest: &[&str]) -> Result<(), String> {
    match rest {
        ["on"] => {
            match std::fs::remove_file(flag_path()?) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.to_string()),
            }
            println!("Token stats are on. Run `ember tokens` to see them.");
            println!(
                "They are read from Claude Code and Codex logs when you ask, and never uploaded."
            );
            Ok(())
        }
        ["off"] => {
            store::ensure_dir()?;
            store::write_private(&flag_path()?, "off\n")?;
            println!("Token stats are off.");
            Ok(())
        }
        _ => {
            if !enabled() {
                return Err("token stats are off. Turn them on with `ember tokens on`".into());
            }
            let mut days = 7i64;
            let mut i = 0;
            while i < rest.len() {
                if rest[i] == "--days" {
                    days = rest
                        .get(i + 1)
                        .and_then(|d| d.parse().ok())
                        .filter(|d| (1..=365).contains(d))
                        .ok_or("--days needs a number from 1 to 365")?;
                    i += 2;
                } else {
                    return Err(format!("unexpected `{}`", rest[i]));
                }
            }
            print!("{}", render(&collect(store::now() - days * 86_400), days));
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claude(text: &str, since: i64) -> BTreeMap<String, Usage> {
        let mut replies = Replies::new();
        read_claude(text, &mut replies);
        let mut out = BTreeMap::new();
        add_replies(replies, since, &mut out);
        out
    }

    #[test]
    fn claude_counts_last_copy_per_message() {
        let text = r#"{"timestamp":"2026-12-04T10:00:00Z","message":{"id":"m1","model":"claude-sonnet-5-5","usage":{"input_tokens":2,"cache_creation_input_tokens":100,"cache_read_input_tokens":50,"output_tokens":5}}}
{"timestamp":"2026-12-04T10:00:01Z","message":{"id":"m1","model":"claude-sonnet-5-5","usage":{"input_tokens":2,"cache_creation_input_tokens":100,"cache_read_input_tokens":50,"output_tokens":40}}}
{"timestamp":"2026-12-04T10:01:00Z","message":{"id":"m2","model":"<synthetic>","usage":{"input_tokens":9,"output_tokens":9}}}
not json
{"type":"user","message":{"role":"user","content":"secret prompt"}}"#;
        let out = claude(text, 0);
        assert_eq!(out.len(), 1);
        assert_eq!(
            out["claude-sonnet-5-5"],
            Usage {
                input: 102,
                cached: 50,
                output: 40,
                // 2 input, 50 cache reads, 100 cache writes, 40 output.
                cost: 2 * 2_000 + 50 * 100 + 100 * 2_500 + 40 * 10_000,
            }
        );
        let later = claude(text, parse_rfc3339("2026-12-05T00:00:00Z").unwrap());
        assert!(later.is_empty());
    }

    #[test]
    fn hour_long_cache_writes_are_priced_higher() {
        let text = r#"{"timestamp":"2026-12-04T10:00:00Z","message":{"id":"m1","model":"claude-sonnet-4-6","usage":{"cache_creation_input_tokens":1000,"cache_creation":{"ephemeral_1h_input_tokens":1000,"ephemeral_5m_input_tokens":0}}}}"#;
        let out = claude(text, 0);
        let u = out["claude-sonnet-4-6"];
        assert_eq!((u.input, u.cost), (1000, 1000 * 6_000));
    }

    #[test]
    fn the_total_says_what_it_leaves_out() {
        let priced = usage_of(
            "claude-opus-5-6",
            Reply {
                output: 1_000_000,
                ..Reply::default()
            },
        );
        let mut m = BTreeMap::from([("claude-opus-5-6".to_string(), priced)]);
        assert!(!render(&m, 7).contains("leaves out"));
        m.insert("mystery".into(), Usage::default());
        let s = render(&m, 7);
        assert!(s.contains("$20.00") && s.contains("unknown"), "{s}");
        assert!(s.contains("leaves out 1 model"), "{s}");
        assert!(s.contains(prices::AS_OF));
    }

    #[test]
    fn codex_uses_turn_model_and_skips_repeats() {
        let text = r#"{"timestamp":"2026-12-04T10:00:00Z","type":"turn_context","payload":{"model":"gpt-5-codex"}}
{"timestamp":"2026-12-04T10:00:05Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":1200},"last_token_usage":{"input_tokens":1000,"cached_input_tokens":400,"output_tokens":200}}}}
{"timestamp":"2026-12-04T10:00:05Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":1200},"last_token_usage":{"input_tokens":1000,"cached_input_tokens":400,"output_tokens":200}}}}
{"timestamp":"2026-12-04T10:00:06Z","type":"event_msg","payload":{"type":"token_count","info":null}}"#;
        let mut out = BTreeMap::new();
        read_codex(text, 0, &mut out);
        assert_eq!(
            out["gpt-5-codex"],
            Usage {
                input: 600,
                cached: 400,
                output: 200,
                cost: 600 * 1_250 + 400 * 125 + 200 * 10_000,
            }
        );
    }

    #[test]
    fn render_never_prints_anything_but_models_and_counts() {
        let mut m = BTreeMap::new();
        m.insert(
            "a".to_string(),
            Usage {
                input: 1,
                cached: 2,
                output: 3,
                cost: 0,
            },
        );
        let s = render(&m, 7);
        assert!(s.contains("total"));
        // An unpriced model is unknown, never $0.00.
        assert!(s.contains("unknown") && !s.contains('$'), "{s}");
        assert!(render(&BTreeMap::new(), 7).starts_with("No "));
    }
}
