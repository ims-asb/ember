// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Server seals: a signed note saying "I saw this log state at this time".
//!
//! The seal is an HMAC-SHA256 over `user id | ledger_entries | ledger_head |
//! server_time`, keyed by a secret only the server knows. Nobody else can make
//! one, so a valid seal in a receipt proves the server saw that exact log state
//! at that time.

use ember_core::receipt::Seal;
use rusqlite::Connection;
use sha2::{Digest, Sha256};

const BLOCK: usize = 64;

/// HMAC-SHA256 as written in RFC 2104.
pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut k = [0u8; BLOCK];
    if key.len() > BLOCK {
        k[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    inner.update(k.map(|b| b ^ 0x36));
    inner.update(msg);
    let mut outer = Sha256::new();
    outer.update(k.map(|b| b ^ 0x5c));
    outer.update(inner.finalize());
    outer.finalize().into()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn mac(key: &[u8], user: i64, entries: i64, head: &str, time: i64) -> String {
    hex(&hmac_sha256(
        key,
        format!("{user}|{entries}|{head}|{time}").as_bytes(),
    ))
}

pub fn make(key: &[u8], user: i64, entries: i64, head: &str, time: i64) -> Seal {
    Seal {
        user,
        entries,
        head: head.to_string(),
        time,
        mac: mac(key, user, entries, head, time),
    }
}

/// Whether this server issued `seal` to `user`.
pub fn verify(key: &[u8], user: i64, seal: &Seal) -> bool {
    if seal.user != user {
        return false;
    }
    let want = mac(key, seal.user, seal.entries, &seal.head, seal.time);
    // Look at every byte so the time taken doesn't hint at where they differ.
    want.len() == seal.mac.len()
        && want
            .bytes()
            .zip(seal.mac.bytes())
            .fold(0, |diff, (a, b)| diff | (a ^ b))
            == 0
}

/// The seal key: `EMBER_SEAL_KEY` when set, otherwise a random one made on
/// first start and kept in the database so seals survive restarts.
pub fn load_key(conn: &Connection, from_env: Option<String>) -> rusqlite::Result<Vec<u8>> {
    if let Some(k) = from_env.filter(|k| !k.is_empty()) {
        return Ok(k.into_bytes());
    }
    if let Some(k) = crate::db::setting(conn, "seal_key")? {
        return Ok(k.into_bytes());
    }
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("the system has a random number source");
    let key = hex(&bytes);
    crate::db::set_setting(conn, "seal_key", &key)?;
    Ok(key.into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_matches_the_rfc_4231_vectors() {
        let out = hmac_sha256(&[0x0b; 20], b"Hi There");
        assert_eq!(
            hex(&out),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
        let out = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(
            hex(&out),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        // A key longer than one block is hashed first (test case 6).
        let out = hmac_sha256(
            &[0xaa; 131],
            b"Test Using Larger Than Block-Size Key - Hash Key First",
        );
        assert_eq!(
            hex(&out),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    #[test]
    fn seals_verify_only_for_their_user_and_contents() {
        let key = b"secret";
        let seal = make(key, 7, 12, &"a".repeat(64), 5_000);
        assert!(verify(key, 7, &seal));
        assert!(!verify(key, 8, &seal), "another account's seal");
        assert!(!verify(b"other key", 7, &seal));
        let mut bent = seal.clone();
        bent.entries = 13;
        assert!(!verify(key, 7, &bent));
        let mut bent = seal;
        bent.time = 4_000;
        assert!(!verify(key, 7, &bent));
    }

    #[test]
    fn a_generated_key_survives_restarts() {
        let path = std::env::temp_dir().join(format!("ember-seal-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let p = path.to_str().unwrap();
        let first = load_key(&crate::db::open(p).unwrap(), None).unwrap();
        let again = load_key(&crate::db::open(p).unwrap(), None).unwrap();
        assert_eq!(first, again);
        assert!(first.len() >= 32);
        let env = load_key(&crate::db::open(p).unwrap(), Some("from-env".into())).unwrap();
        assert_eq!(env, b"from-env");
        let _ = std::fs::remove_file(&path);
    }
}
