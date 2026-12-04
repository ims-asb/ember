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
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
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

/// `ember devices`: the computers this account has synced from.
pub fn run() -> Result<(), String> {
    let cfg = crate::sync::load_config()?;
    let me = current();
    let list = crate::sync::list_devices(&cfg)?;
    if list.is_empty() {
        println!("no computers have synced yet. Run `ember sync`.");
        return Ok(());
    }
    for d in list {
        let id = d["device"].as_str().unwrap_or("?");
        let short: String = id.chars().take(8).collect();
        let you = if me.as_deref() == Some(id) {
            "  (this computer)"
        } else {
            ""
        };
        let label = if id == "default" {
            "default (older client)"
        } else {
            &short
        };
        println!(
            "{label}  {} entries  last synced {} ago{you}",
            d["entries"].as_i64().unwrap_or(0),
            ago(crate::store::now() - d["last_seen"].as_i64().unwrap_or(0)),
        );
    }
    Ok(())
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
