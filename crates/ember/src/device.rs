// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! This computer's device id.
//!
//! A random 128-bit id made on first use and kept in `<data dir>/device`
//! (mode 0600). It is sent with every sync so the server can tell this
//! computer's log from your other computers' logs. It holds no information
//! about the machine (no hostname, no user name) and is never shown publicly.

use std::path::Path;

/// The id for the data folder `dir`: read from `device`, or made and saved.
/// A damaged file is replaced.
pub fn load_or_create(dir: &Path) -> Result<String, String> {
    let path = dir.join("device");
    if let Ok(text) = std::fs::read_to_string(&path) {
        let id = text.trim();
        if valid(id) {
            return Ok(id.to_string());
        }
    }
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| format!("cannot make a device id: {e}"))?;
    let id: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    crate::store::create_private_dir(dir)
        .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    crate::store::write_private(&path, &id)?;
    Ok(id)
}

/// The same rule the server applies: 1 to 64 of letters, digits, `-`, `_`.
fn valid(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// This computer's id. If the data folder can't be written the sync still
/// works as the old "default" device (`None`).
pub fn current() -> Option<String> {
    #[cfg(test)]
    {
        Some("test-device".to_string())
    }
    #[cfg(not(test))]
    {
        crate::store::data_dir()
            .and_then(|d| load_or_create(&d))
            .ok()
    }
}

/// `ember devices`: list the computers this account has synced from.
/// `ember devices remove ID_PREFIX`: retire one (its counted time stays).
pub fn run(rest: &[&str]) -> Result<(), String> {
    match rest {
        [] => list(),
        ["remove", prefix] => {
            let cfg = crate::sync::load_config()?;
            if current().is_some_and(|me| me.starts_with(prefix)) {
                return Err(
                    "that is this computer. Retire another one, or delete ~/.ember/device on this computer after retiring it from another"
                        .into(),
                );
            }
            let id = crate::sync::retire_device(&cfg, prefix)?;
            println!(
                "retired {}. Its counted time stays; it no longer counts toward your computer limit.",
                label(&id)
            );
            Ok(())
        }
        _ => Err("usage: ember devices [remove ID_PREFIX]".into()),
    }
}

fn list() -> Result<(), String> {
    let cfg = crate::sync::load_config()?;
    let me = current();
    let devices = crate::sync::list_devices(&cfg)?;
    if devices.is_empty() {
        println!("no computers have synced yet. Run `ember sync`.");
        return Ok(());
    }
    let now = crate::store::now();
    for d in &devices {
        println!("{}", line(d, me.as_deref(), now));
    }
    println!("`ember devices remove <id>` retires one (the id's first 4 characters will do).");
    Ok(())
}

/// A short name for an id: its first 8 characters (the old default device
/// has a name of its own).
pub fn label(id: &str) -> String {
    if id == "default" {
        "default (older client)".into()
    } else {
        id.chars().take(8).collect()
    }
}

/// One line of the list: label, entries, last sync (as "5 minutes ago" and the
/// UTC time), and a mark on this computer.
pub fn line(d: &serde_json::Value, me: Option<&str>, now: i64) -> String {
    let id = d["device"].as_str().unwrap_or("?");
    let seen = d["last_seen"].as_i64().unwrap_or(0);
    let you = if me == Some(id) {
        "  (this computer)"
    } else {
        ""
    };
    format!(
        "{}  {} entries  last synced {} ago ({}){you}",
        label(id),
        d["entries"].as_i64().unwrap_or(0),
        ago(now - seen),
        utc_stamp(seen),
    )
}

/// `2026-12-04 13:30 UTC`.
fn utc_stamp(ts: i64) -> String {
    let rem = ts.rem_euclid(86_400);
    format!(
        "{} {:02}:{:02} UTC",
        ember_core::utc_date(ts),
        rem / 3_600,
        rem % 3_600 / 60
    )
}

/// "5 minutes", "3 hours", "2 days".
fn ago(secs: i64) -> String {
    let secs = secs.max(0);
    match secs {
        0..=59 => "under a minute".into(),
        60..=3_599 => format!("{} minutes", secs / 60),
        3_600..=86_399 => format!("{} hours", secs / 3_600),
        _ => format!("{} days", secs / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ember-device-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_line_has_a_short_label_and_the_last_sync() {
        let d = serde_json::json!({
            "device": "0123456789abcdef0123456789abcdef",
            "entries": 42,
            "last_seen": 1_700_000_000,
        });
        let line = line(&d, None, 1_700_000_000 + 300);
        assert!(line.starts_with("01234567  42 entries"), "{line}");
        assert!(
            line.contains("5 minutes ago (2023-11-14 22:13 UTC)"),
            "{line}"
        );
        assert!(!line.contains("89abcdef"), "only a short label: {line}");
        assert!(!line.contains("this computer"));
        let mine = super::line(&d, Some("0123456789abcdef0123456789abcdef"), 1_700_000_000);
        assert!(mine.ends_with("(this computer)"), "{mine}");
        let old = serde_json::json!({"device": "default", "entries": 3, "last_seen": 0});
        assert!(super::line(&old, None, 10).starts_with("default (older client)"));
    }

    #[test]
    fn ago_reads_plainly() {
        assert_eq!(ago(10), "under a minute");
        assert_eq!(ago(300), "5 minutes");
        assert_eq!(ago(7_200), "2 hours");
        assert_eq!(ago(3 * 86_400), "3 days");
    }

    #[test]
    fn made_once_and_kept() {
        let dir = temp("once");
        let a = load_or_create(&dir).unwrap();
        assert_eq!(a.len(), 32);
        assert!(valid(&a));
        assert_eq!(load_or_create(&dir).unwrap(), a);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_folders_two_ids() {
        let (x, y) = (temp("x"), temp("y"));
        assert_ne!(load_or_create(&x).unwrap(), load_or_create(&y).unwrap());
        let _ = std::fs::remove_dir_all(&x);
        let _ = std::fs::remove_dir_all(&y);
    }

    #[cfg(unix)]
    #[test]
    fn file_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp("mode");
        load_or_create(&dir).unwrap();
        let mode = std::fs::metadata(dir.join("device"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn damaged_file_is_replaced() {
        let dir = temp("bad");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("device"), "not valid!\n").unwrap();
        let id = load_or_create(&dir).unwrap();
        assert!(valid(&id));
        assert_eq!(load_or_create(&dir).unwrap(), id);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
