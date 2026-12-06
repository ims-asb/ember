// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Stoke contributors. See LICENSE.

//! `stoke-server keys ...`: program keys for Hack Club YSWS programs.
//!
//! A program key lets a program read many users' hours at once. The key is
//! shown once, when it is made; only its sha256 is stored.

use rusqlite::Connection;

use crate::db;

const USAGE: &str = "usage:
  stoke-server keys create <program-name>   make a key (shown once)
  stoke-server keys list                    show every key (never the key itself)
  stoke-server keys revoke <program-name>   turn a key off";

/// A program name is a short label: letters, digits, `-`, `_`, `.`.
fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

pub fn new_key() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| format!("no random numbers: {e}"))?;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    Ok(format!("stoke_pk_{hex}"))
}

/// Run one `keys` command (`args` is what follows the word `keys`) and return
/// the text to print.
pub fn run(conn: &Connection, args: &[String], now: i64) -> Result<String, String> {
    let sql = |e: rusqlite::Error| format!("database error: {e}");
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["create", name] => {
            if !valid_name(name) {
                return Err("program name: 1-64 characters, a-z A-Z 0-9 - _ .".into());
            }
            let key = new_key()?;
            db::create_program_key(conn, name, &key, now).map_err(|e| match e {
                rusqlite::Error::SqliteFailure(f, _)
                    if f.code == rusqlite::ErrorCode::ConstraintViolation =>
                {
                    format!("a key named `{name}` already exists (revoke it first, or pick another name)")
                }
                other => sql(other),
            })?;
            Ok(format!(
                "Key for {name} (shown once, store it now):\n{key}\n\nSend it as: Authorization: Bearer {key}"
            ))
        }
        ["list"] => {
            let keys = db::list_program_keys(conn).map_err(sql)?;
            if keys.is_empty() {
                return Ok("no program keys yet".into());
            }
            let lines: Vec<String> = keys
                .iter()
                .map(|k| {
                    let state = if k.revoked { "revoked" } else { "active" };
                    format!(
                        "{}  {state}  made {}",
                        k.name,
                        stoke_core::utc_date(k.created_at)
                    )
                })
                .collect();
            Ok(lines.join("\n"))
        }
        ["revoke", name] => {
            if db::revoke_program_key(conn, name).map_err(sql)? {
                Ok(format!("revoked the key for {name}"))
            } else {
                Err(format!("no key named `{name}`"))
            }
        }
        _ => Err(USAGE.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    fn conn() -> Connection {
        db::open(":memory:").unwrap()
    }

    fn key_from(out: &str) -> String {
        out.lines()
            .find(|l| l.starts_with("stoke_pk_"))
            .unwrap()
            .to_string()
    }

    #[test]
    fn create_list_revoke() {
        let c = conn();
        let out = run(&c, &args(&["create", "sleepover"]), 1_000).unwrap();
        let key = key_from(&out);
        assert_eq!(key.len(), "stoke_pk_".len() + 64);
        assert_eq!(
            db::program_for_key(&c, &key).unwrap().as_deref(),
            Some("sleepover")
        );

        let list = run(&c, &args(&["list"]), 0).unwrap();
        assert!(list.contains("sleepover  active"));
        assert!(!list.contains(&key), "the key is never listed");

        run(&c, &args(&["revoke", "sleepover"]), 0).unwrap();
        assert_eq!(db::program_for_key(&c, &key).unwrap(), None);
        assert!(run(&c, &args(&["list"]), 0).unwrap().contains("revoked"));
    }

    #[test]
    fn only_the_hash_is_stored() {
        let c = conn();
        let key = key_from(&run(&c, &args(&["create", "p"]), 0).unwrap());
        let stored: String = c
            .query_row("SELECT key_hash FROM program_keys", [], |r| r.get(0))
            .unwrap();
        assert_eq!(stored, db::hash_token(&key));
        assert_ne!(stored, key);
    }

    #[test]
    fn unknown_flags_and_extra_words_get_the_usage_text() {
        let c = conn();
        for bad in [
            &["list", "--all"][..],
            &["create", "p", "--force"],
            &["create", "p", "extra"],
            &["revoke", "p", "--now"],
            &["--list"],
            &[],
        ] {
            let err = run(&c, &args(bad), 0).unwrap_err();
            assert!(err.starts_with("usage"), "{bad:?}: {err}");
        }
    }

    #[test]
    fn bad_input_is_refused() {
        let c = conn();
        assert!(run(&c, &args(&["create", "bad name!"]), 0).is_err());
        assert!(run(&c, &args(&["revoke", "ghost"]), 0).is_err());
        assert!(run(&c, &args(&["frobnicate"]), 0)
            .unwrap_err()
            .contains("usage"));
        run(&c, &args(&["create", "p"]), 0).unwrap();
        let again = run(&c, &args(&["create", "p"]), 0).unwrap_err();
        assert!(again.contains("already exists"));
    }

    #[test]
    fn each_key_is_different() {
        assert_ne!(new_key().unwrap(), new_key().unwrap());
    }
}
