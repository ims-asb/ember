// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember-server backup <file>`: one consistent copy of the database.
//!
//! The database is in WAL mode, so the live file must never be copied with
//! `cp`. This uses SQLite's `VACUUM INTO`, which makes a clean, single-file
//! copy while the server keeps running, then checks the copy.

use rusqlite::{Connection, OpenFlags};

const USAGE: &str = "usage:
  ember-server backup <file>   write a consistent copy of the database to <file> (must not exist yet)";

/// Copy the database at `db_path` to `dest`. Returns the text to print.
pub fn run(db_path: &str, args: &[String]) -> Result<String, String> {
    let [dest] = args else {
        return Err(USAGE.into());
    };
    if dest.starts_with('-') {
        return Err(USAGE.into());
    }
    if !std::path::Path::new(db_path).is_file() {
        return Err(format!("no database at {db_path}"));
    }
    // Make the file ourselves, empty and private, before any data goes in:
    // the copy holds every account's token hash. `create_new` also makes
    // "never overwrite" atomic. VACUUM INTO accepts an empty file.
    let mut open = std::fs::OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    match open.open(dest) {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(format!("{dest} already exists; pick a new name"));
        }
        Err(e) => return Err(format!("backup failed: can't create {dest}: {e}")),
    }
    let sql = |e: rusqlite::Error| format!("backup failed: {e}");
    let src =
        Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_WRITE).map_err(sql)?;
    src.busy_timeout(std::time::Duration::from_secs(30))
        .map_err(sql)?;
    if let Err(e) = src.execute("VACUUM INTO ?1", [dest]) {
        let _ = std::fs::remove_file(dest);
        return Err(sql(e));
    }
    drop(src);
    // Check the copy, not the original: this is what a restore would use.
    let copy = Connection::open_with_flags(dest, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(sql)?;
    let verdict: String = copy
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .map_err(sql)?;
    if verdict != "ok" {
        let _ = std::fs::remove_file(dest);
        return Err(format!(
            "backup failed its check ({verdict}); removed {dest}"
        ));
    }
    let users: i64 = copy
        .query_row("SELECT COUNT(*) FROM users", [], |r| r.get(0))
        .map_err(sql)?;
    let bytes = std::fs::metadata(dest).map(|m| m.len()).unwrap_or(0);
    Ok(format!(
        "Backed up {users} accounts ({bytes} bytes) to {dest}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    fn tmp(name: &str) -> String {
        let dir = std::env::temp_dir().join(format!("ember-backup-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.to_string_lossy().into()
    }

    #[test]
    fn a_backup_holds_what_the_live_database_holds() {
        let dir = tmp("ok");
        let live = format!("{dir}/live.db");
        let conn = crate::db::open(&live).unwrap();
        conn.execute(
            "INSERT INTO users (username, token_hash, created_at) VALUES ('luke', 'h', 1)",
            [],
        )
        .unwrap();
        // Keep the connection open: the row may still be only in the WAL.
        let out = format!("{dir}/copy.db");
        let msg = run(&live, &args(&[&out])).unwrap();
        assert!(msg.contains("1 accounts"), "{msg}");
        let copy = Connection::open(&out).unwrap();
        let name: String = copy
            .query_row("SELECT username FROM users", [], |r| r.get(0))
            .unwrap();
        assert_eq!(name, "luke");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&out).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "{mode:o}");
        }
        drop(conn);
    }

    #[test]
    fn it_never_overwrites_and_needs_a_database() {
        let dir = tmp("refuse");
        let live = format!("{dir}/live.db");
        drop(crate::db::open(&live).unwrap());
        let out = format!("{dir}/copy.db");
        std::fs::write(&out, "precious").unwrap();
        let err = run(&live, &args(&[&out])).unwrap_err();
        assert!(err.contains("already exists"), "{err}");
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "precious");
        let err = run(&format!("{dir}/nope.db"), &args(&[&format!("{dir}/x.db")])).unwrap_err();
        assert!(err.contains("no database"), "{err}");
        assert!(run(&live, &args(&[])).unwrap_err().starts_with("usage"));
        assert!(run(&live, &args(&["--force"]))
            .unwrap_err()
            .starts_with("usage"));
    }
}
