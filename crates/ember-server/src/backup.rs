// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember-server backup <file>`: one consistent copy of the database.
//! `ember-server backup --into <dir>`: the same for the timer, which also tidies.
//! `ember-server restore <file>`: put a backup in place of the database.
//!
//! The database is in WAL mode, so the live file must never be copied with
//! `cp`. This uses SQLite's `VACUUM INTO`, which makes a clean, single-file
//! copy while the server keeps running, then checks the copy.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use rusqlite::{params, Connection, OpenFlags, OptionalExtension};

const USAGE: &str = "usage:
  ember-server backup <file>        write a consistent copy of the database to <file> (must not exist yet)
  ember-server backup --into <dir>  the same, named by time, then tidy old backups in <dir>";

const RESTORE_USAGE: &str = "usage:
  ember-server restore <file> [--exact]   put this backup in place of the database (stop the
                                          server first). Accounts, receipts and approvals since
                                          the backup are kept, unless you add --exact";

/// Backups older than this are deleted, so a deleted account is gone from them too.
const KEEP: Duration = Duration::from_secs(14 * 86_400);
/// Backups newer than this are all kept; older ones are thinned to one a day.
const KEEP_ALL: Duration = Duration::from_secs(2 * 86_400);
/// Never tidied away, however old or however full the disk.
const KEEP_NEWEST: usize = 2;

/// One backup file in a folder.
#[derive(Clone, Debug)]
pub struct Backup {
    pub path: PathBuf,
    pub modified: SystemTime,
}

/// The backups in `dir` (`ember-*.db`), newest first.
pub fn list(dir: &Path) -> std::io::Result<Vec<Backup>> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let meta = entry.metadata()?;
        if meta.is_file() && name.starts_with("ember-") && name.ends_with(".db") {
            out.push(Backup {
                path: entry.path(),
                modified: meta.modified()?,
            });
        }
    }
    out.sort_by(|a, b| b.modified.cmp(&a.modified).then(b.path.cmp(&a.path)));
    Ok(out)
}

fn utc_day(t: SystemTime) -> u64 {
    t.duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() / 86_400)
}

/// Which backups to delete: over 14 days old, or more than two days old with a
/// newer one from the same day. `backups` is newest first.
fn outdated(backups: &[Backup], now: SystemTime) -> Vec<PathBuf> {
    let mut days = HashSet::new();
    let mut out = Vec::new();
    for (i, b) in backups.iter().enumerate() {
        let age = now.duration_since(b.modified).unwrap_or_default();
        let extra = !days.insert(utc_day(b.modified)) && age > KEEP_ALL;
        if i >= KEEP_NEWEST && (age > KEEP || extra) {
            out.push(b.path.clone());
        }
    }
    out
}

/// Make room for a new backup: while less than `need` bytes are free, delete
/// the oldest, but never the newest two.
fn make_room(dir: &Path, need: u64) -> Result<(), String> {
    loop {
        let Some(free) = crate::storage::free_bytes(dir).filter(|f| *f < need) else {
            return Ok(());
        };
        let all = list(dir).map_err(|e| format!("backup failed: {e}"))?;
        if all.len() <= KEEP_NEWEST {
            return Err(format!(
                "backup failed: only {} MB free, {} MB needed",
                free >> 20,
                need >> 20
            ));
        }
        let oldest = &all[all.len() - 1].path;
        std::fs::remove_file(oldest).map_err(|e| format!("backup failed: {e}"))?;
        eprintln!("low on disk space: deleted old backup {}", oldest.display());
    }
}

/// The disk space the server needs left over to keep taking uploads
/// (`EMBER_MIN_FREE_MB`), and some to grow into before the next backup.
fn keep_free() -> u64 {
    let min_free = std::env::var("EMBER_MIN_FREE_MB")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map_or(crate::storage::MIN_FREE, |mb| mb.saturating_mul(1 << 20));
    min_free.saturating_add(100 << 20)
}

/// Delete the oldest backups until `keep` bytes are free, but never the newest
/// two. Backups are copies of the whole database: left alone on a small disk
/// they take the room the server needs, and it refuses every upload.
fn leave_room(dir: &Path, keep: u64, free: impl Fn() -> Option<u64>) -> Result<String, String> {
    let mut text = String::new();
    while free().is_some_and(|f| f < keep) {
        let all = list(dir).map_err(|e| format!("cannot tidy {}: {e}", dir.display()))?;
        if all.len() <= KEEP_NEWEST {
            text.push_str(&format!(
                "\nWARNING: the disk is nearly full and only {KEEP_NEWEST} backups are left: \
                 the server may refuse uploads"
            ));
            break;
        }
        let oldest = &all[all.len() - 1].path;
        std::fs::remove_file(oldest)
            .map_err(|e| format!("cannot delete {}: {e}", oldest.display()))?;
        text.push_str(&format!(
            "\nLow on disk space: deleted old backup {}",
            oldest.display()
        ));
    }
    Ok(text)
}

/// The timer's backup: a new file named by time, then delete outdated ones.
/// Nothing old goes unless the new one passed its check (except to make room).
fn into_dir(db_path: &str, dir: &Path) -> Result<String, String> {
    if !dir.is_dir() {
        return Err(format!("backup failed: no folder at {}", dir.display()));
    }
    let size = std::fs::metadata(db_path).map_or(0, |m| m.len());
    make_room(dir, size + crate::storage::MIN_FREE / 2)?;
    let secs = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let of_day = secs.rem_euclid(86_400);
    let name = format!(
        "ember-{}-{:02}{:02}{:02}.db",
        ember_core::utc_date(secs),
        of_day / 3_600,
        of_day / 60 % 60,
        of_day % 60
    );
    let mut text = run(db_path, &[dir.join(name).to_string_lossy().into_owned()])?;
    let all = list(dir).map_err(|e| format!("cannot tidy {}: {e}", dir.display()))?;
    for old in outdated(&all, SystemTime::now()) {
        std::fs::remove_file(&old).map_err(|e| format!("cannot delete {}: {e}", old.display()))?;
        text.push_str(&format!("\nDeleted old backup {}", old.display()));
    }
    text.push_str(&leave_room(dir, keep_free(), || {
        crate::storage::free_bytes(dir)
    })?);
    Ok(text)
}

/// Copy the database at `db_path` to `dest`. Returns the text to print.
pub fn run(db_path: &str, args: &[String]) -> Result<String, String> {
    let dest = match args {
        [flag, dir] if flag == "--into" => return into_dir(db_path, Path::new(dir)),
        [dest] => dest,
        _ => return Err(USAGE.into()),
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

/// `<path><suffix>`, for the files SQLite keeps beside a database.
fn beside(path: &str, suffix: &str) -> PathBuf {
    PathBuf::from(format!("{path}{suffix}"))
}

/// Fold the live database into one file. Fails if the server still has it
/// open. `Ok(false)`: there is one, but it can't be read (a broken disk or file).
fn settle(db_path: &str) -> Result<bool, String> {
    let settled =
        Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_WRITE).and_then(|c| {
            // Leaving WAL mode needs to be the only one with the file open.
            c.query_row("PRAGMA journal_mode = DELETE", [], |r| {
                r.get::<_, String>(0)
            })
        });
    match settled {
        Ok(mode) if mode == "delete" => Ok(true),
        Ok(_) => Err("the database is in use: stop the server first".into()),
        Err(e)
            if matches!(
                e.sqlite_error_code(),
                Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
            ) =>
        {
            Err("the database is in use: stop the server first".into())
        }
        Err(_) => Ok(false),
    }
}

// A backup is older than the database it replaces. Putting it back alone would
// undo what people did since: a deleted account would return, a revoked token
// would work again, the same hours could be approved twice. So when the replaced
// database can be read, each table is one of these four. A test makes sure every
// table is on a list.

/// What people decide and can take back, and who they are. As it was in the
/// replaced database, removals included.
const AS_REPLACED: &[&str] = &[
    "users",
    "leaderboard_optin",
    "program_board_optin",
    "program_sessions",
    "organizer_sessions",
    "program_requests",
    "crews",
    "crew_members",
    "hackatime_links",
    "hackatime_spans",
    "hackatime_pauses",
    "hackatime_send",
    "external_accounts",
    "external_days",
    // Only a list: the videos are files, and are never in a backup.
    "timelapses",
];

/// Records that are only ever added to or amended. Everything in either; where
/// both have a row, the replaced database's is the later one.
const FROM_BOTH: &[&str] = &[
    "submissions",
    "approvals",
    "manual_hours",
    "hold_releases",
    "paid_entries",
    "chain_claims",
    "programs",
    "program_keys",
    "private_projects",
    "project_repos",
    "goals",
    "missing_reports",
    "devices",
    "admin_log",
    "audit_log",
    // Without it, a restore would send the same hours to Hackatime again.
    "hackatime_sent",
];

/// Like `FROM_BOTH`, for a table with no key to match rows by.
const LOG_WITHOUT_KEY: &str = "syncs";

/// What computers send again by themselves, and the server's own settings.
/// This is what a restore puts back to how it was.
#[cfg(test)]
const FROM_BACKUP: &[&str] = &[
    "days",
    "device_days",
    "blocks",
    "heartbeats",
    "editor_days",
    "settings",
];

/// Set to a new value by a restore that carries nothing over. From then on this
/// database and the one it replaced hand out the same ids to different people,
/// so rows must never be mixed between them.
const LINEAGE: &str = "restore_lineage";

/// The columns `table` has in both databases, quoted. `None` if one lacks it.
/// Never by position: columns added over time are not in the same order.
fn shared_columns(conn: &Connection, table: &str) -> rusqlite::Result<Option<String>> {
    let columns = conn
        .prepare(
            "SELECT m.name FROM pragma_table_info(?1, 'main') m
             JOIN pragma_table_info(?1, 'old') o ON o.name = m.name",
        )?
        .query_map([table], |r| Ok(format!("\"{}\"", r.get::<_, String>(0)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok((!columns.is_empty()).then(|| columns.join(", ")))
}

/// Whether `old` is a later state of this same database.
fn same_database(conn: &Connection) -> rusqlite::Result<bool> {
    // The seal key is made once per database.
    let one_origin: Option<bool> = conn
        .query_row(
            "SELECT a.value = b.value FROM main.settings a JOIN old.settings b USING (key)
             WHERE key = 'seal_key'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    let one_lineage: bool = conn.query_row(
        "SELECT (SELECT value FROM main.settings WHERE key = ?1)
             IS (SELECT value FROM old.settings WHERE key = ?1)",
        [LINEAGE],
        |r| r.get(0),
    )?;
    // Can't happen if both hold; but one person's token must never open
    // another's account, so look.
    let mixed_up: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM main.users m JOIN old.users o USING (id)
                        WHERE m.created_at <> o.created_at)",
        [],
        |r| r.get(0),
    )?;
    Ok(one_origin == Some(true) && one_lineage && !mixed_up)
}

enum Carried {
    /// How many accounts were deleted since the backup.
    Yes(usize),
    /// `old` is not a later state of this backup (say, a new empty database
    /// made after the disk was lost).
    OtherDatabase,
    /// Its records belong to accounts it doesn't have.
    Damaged,
    /// So many accounts are missing from `old` that it looks like the damage.
    TooManyGone(usize),
}

/// Bring what people decided since the backup from the database at `old`.
fn carry_over(conn: &mut Connection, old: &str) -> rusqlite::Result<Carried> {
    conn.execute("ATTACH DATABASE ?1 AS old", [old])?;
    if !same_database(conn)? {
        conn.execute("DETACH DATABASE old", [])?;
        return Ok(Carried::OtherDatabase);
    }
    let everyone: i64 = conn.query_row("SELECT COUNT(*) FROM main.users", [], |r| r.get(0))?;
    let deleted = conn
        .prepare("SELECT id FROM main.users WHERE id NOT IN (SELECT id FROM old.users)")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<i64>>>()?;
    if deleted.len() > 5 && deleted.len() as i64 * 4 > everyone {
        return Ok(Carried::TooManyGone(deleted.len()));
    }
    for user in &deleted {
        crate::db::delete_account(conn, *user)?;
    }
    // Tables come over one by one, so rows point at missing ones in between.
    // The check at the end replaces the one switched off here.
    conn.execute_batch("PRAGMA foreign_keys = OFF; BEGIN;")?;
    for table in AS_REPLACED.iter().chain(FROM_BOTH) {
        let Some(columns) = shared_columns(conn, table)? else {
            continue;
        };
        if AS_REPLACED.contains(table) {
            conn.execute(&format!("DELETE FROM main.\"{table}\""), [])?;
        }
        conn.execute(
            &format!(
                "INSERT OR REPLACE INTO main.\"{table}\" ({columns})
                 SELECT {columns} FROM old.\"{table}\""
            ),
            [],
        )?;
    }
    if let Some(columns) = shared_columns(conn, LOG_WITHOUT_KEY)? {
        conn.execute(
            &format!(
                "INSERT INTO main.syncs ({columns})
                 SELECT {columns} FROM old.syncs o WHERE NOT EXISTS (
                     SELECT 1 FROM main.syncs m
                     WHERE m.user_id = o.user_id AND m.ledger_entries = o.ledger_entries
                       AND m.at = o.at AND m.ledger_head = o.ledger_head)
                 ORDER BY o.rowid"
            ),
            [],
        )?;
    }
    // An id is never given out twice, not even a deleted account's.
    conn.execute(
        "UPDATE main.sqlite_sequence SET seq = MAX(seq,
             (SELECT o.seq FROM old.sqlite_sequence o WHERE o.name = 'users'))
         WHERE name = 'users'",
        [],
    )?;
    let dangling = conn.prepare("PRAGMA main.foreign_key_check")?.exists([])?;
    if dangling {
        return Ok(Carried::Damaged);
    }
    conn.execute_batch("COMMIT; PRAGMA foreign_keys = ON; DETACH DATABASE old;")?;
    Ok(Carried::Yes(deleted.len()))
}

/// Put `args[0]` in place of the database at `db_path`. The database it
/// replaces is kept beside it. Returns the text to print.
pub fn restore(db_path: &str, args: &[String]) -> Result<String, String> {
    let (from, exact) = match args {
        [from] => (from, false),
        [from, flag] | [flag, from] if flag == "--exact" => (from, true),
        _ => return Err(RESTORE_USAGE.into()),
    };
    if from.starts_with('-') {
        return Err(RESTORE_USAGE.into());
    }
    if !Path::new(from).is_file() {
        return Err(format!("no backup at {from}"));
    }
    let failed = |e: &dyn std::fmt::Display| format!("restore failed, nothing was changed: {e}");

    // Copy first and work on the copy: the backup itself is never written to.
    let new = beside(db_path, ".restoring");
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let _ = std::fs::remove_file(beside(db_path, &format!(".restoring{suffix}")));
    }
    let new_text = new.to_string_lossy().into_owned();
    std::fs::copy(from, &new).map_err(|e| failed(&e))?;
    #[cfg(unix)]
    std::fs::set_permissions(&new, std::os::unix::fs::PermissionsExt::from_mode(0o600))
        .map_err(|e| failed(&e))?;
    let give_up = |e: &dyn std::fmt::Display| {
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let _ = std::fs::remove_file(beside(&new_text, suffix));
        }
        failed(e)
    };
    // Look before opening it as Ember's: that would add tables to any database.
    let check = || -> rusqlite::Result<String> {
        let c = Connection::open_with_flags(&new, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        c.query_row("SELECT COUNT(*) FROM users", [], |r| r.get::<_, i64>(0))?;
        c.query_row("PRAGMA integrity_check", [], |r| r.get(0))
    };
    match check() {
        Ok(v) if v == "ok" => {}
        Ok(v) => return Err(give_up(&format!("the backup is damaged ({v})"))),
        Err(e) => return Err(give_up(&format!("this is not an Ember backup ({e})"))),
    }

    let had_db = Path::new(db_path).is_file();
    let readable = had_db && settle(db_path).map_err(|e| give_up(&e))?;
    let open = || -> rusqlite::Result<Connection> {
        let conn = crate::db::open(&new_text)?;
        // Made when the server starts, not when the database opens.
        crate::live::init(&conn)?;
        Ok(conn)
    };
    let mut conn = open().map_err(|e| give_up(&e))?;
    let mut notes = Vec::new();
    let left_out = if !had_db {
        Some(None)
    } else if exact {
        Some(Some("you asked for --exact".to_string()))
    } else if !readable {
        Some(Some("it could not be read".into()))
    } else {
        match carry_over(&mut conn, db_path) {
            Ok(Carried::Yes(n)) => {
                notes.push(format!(
                    "Kept from the replaced database: accounts as they are now ({n} deleted since \
                     the backup stay deleted), privacy choices, receipts, approvals and programs."
                ));
                None
            }
            Ok(Carried::Damaged) => Some(Some("its records don't fit together".into())),
            Ok(Carried::OtherDatabase) => Some(Some("it is a different database".into())),
            Ok(Carried::TooManyGone(n)) => {
                drop(conn);
                return Err(give_up(&format!(
                    "{n} accounts in the backup are missing from the database it would replace. \
                     If they were lost and not deleted by their owners, add --exact: the backup \
                     is then restored as it is"
                )));
            }
            Err(e) => Some(Some(format!("it could not be read: {e}"))),
        }
    };
    if let Some(why) = left_out {
        // A half-done carry-over is worse than none, and so is no server at all:
        // start again from a clean copy and say so.
        drop(conn);
        for suffix in ["-wal", "-shm", "-journal"] {
            let _ = std::fs::remove_file(beside(&new_text, suffix));
        }
        std::fs::copy(from, &new).map_err(|e| give_up(&e))?;
        conn = open().map_err(|e| give_up(&e))?;
        conn.execute(
            "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, lower(hex(randomblob(16))))",
            [LINEAGE],
        )
        .map_err(|e| give_up(&e))?;
        if let Some(why) = why {
            notes.push(format!(
                "NOTE: nothing was carried over from the replaced database ({why}). Everything \
                 since the backup is undone: deleted accounts and revoked tokens are back, and \
                 newer accounts, receipts and approvals are gone."
            ));
        }
    }
    let users: i64 = conn
        .query_row("SELECT COUNT(*) FROM users", [], |r| r.get(0))
        .map_err(|e| give_up(&e))?;
    // Fold the copy into one file too, so a single rename puts it in place.
    conn.query_row("PRAGMA journal_mode = DELETE", params![], |_| Ok(()))
        .map_err(|e| give_up(&e))?;
    drop(conn);

    let secs = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let aside = format!("{db_path}.replaced-{secs}");
    if had_db {
        for suffix in ["-wal", "-shm", ""] {
            let file = beside(db_path, suffix);
            if file.exists() {
                std::fs::rename(&file, beside(&aside, suffix)).map_err(|e| give_up(&e))?;
            }
        }
        notes.push(format!(
            "The replaced database is at {aside}. Delete it once all is well: it holds \
             everyone's data."
        ));
    }
    std::fs::rename(&new, db_path)
        .map_err(|e| format!("restore stopped half-way: move {new_text} to {db_path} ({e})"))?;
    notes.insert(0, format!("Restored {users} accounts from {from}"));
    Ok(notes.join("\n"))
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

    fn aged(name: &str, hours: u64) -> Backup {
        // Noon, so a few hours either way stay on the same day.
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(20_000 * 86_400 + 43_200);
        Backup {
            path: name.into(),
            modified: now - Duration::from_secs(hours * 3_600),
        }
    }

    fn old_ones(list: &[Backup]) -> Vec<String> {
        outdated(list, aged("", 0).modified)
            .into_iter()
            .map(|p| p.to_string_lossy().into())
            .collect()
    }

    #[test]
    fn tidying_keeps_all_recent_ones_then_one_a_day_for_two_weeks() {
        let list = [
            aged("now", 0),
            aged("6h", 6),
            aged("12h", 12),
            aged("4d", 96),
            aged("4d6h", 102),
            aged("13d", 312),
            aged("15d", 360),
        ];
        assert_eq!(old_ones(&list), ["4d6h", "15d"]);
        // Backups stopped a month ago: the last two are all there is.
        let stale = [aged("30d", 720), aged("31d", 744), aged("32d", 768)];
        assert_eq!(old_ones(&stale), ["32d"]);
    }

    #[test]
    fn the_timer_makes_a_named_backup_and_deletes_old_ones() {
        let dir = tmp("into");
        let live = format!("{dir}/live.db");
        drop(crate::db::open(&live).unwrap());
        let folder = format!("{dir}/backups");
        let call = || run(&live, &args(&["--into", &folder]));
        assert!(call().unwrap_err().contains("no folder"));
        std::fs::create_dir(&folder).unwrap();
        for (name, days) in [("ember-a.db", 1), ("ember-b.db", 20), ("notes.txt", 90)] {
            let f = std::fs::File::create(format!("{folder}/{name}")).unwrap();
            f.set_modified(SystemTime::now() - Duration::from_secs(days * 86_400))
                .unwrap();
        }
        let text = call().unwrap();
        assert!(text.contains("ember-b.db"), "{text}");
        let left = list(Path::new(&folder)).unwrap();
        assert_eq!(left.len(), 2, "{left:?}");
        assert!(left[1].path.ends_with("ember-a.db"));
        assert!(
            Path::new(&folder).join("notes.txt").exists(),
            "only backups are touched"
        );
    }

    #[test]
    fn backups_leave_the_server_room_to_take_uploads() {
        let dir = tmp("room");
        for (name, days) in [("ember-a.db", 1), ("ember-b.db", 2), ("ember-c.db", 3)] {
            let f = std::fs::File::create(format!("{dir}/{name}")).unwrap();
            f.set_modified(SystemTime::now() - Duration::from_secs(days * 86_400))
                .unwrap();
        }
        let dir = Path::new(&dir);
        // A disk where each backup takes 100 of 1000.
        let free = || Some(1_000 - 100 * list(dir).unwrap().len() as u64);
        assert_eq!(leave_room(dir, 700, free).unwrap(), "", "enough already");
        let text = leave_room(dir, 800, free).unwrap();
        assert!(text.contains("ember-c.db"), "{text}");
        assert_eq!(list(dir).unwrap().len(), 2);
        // The newest two stay however little room there is.
        let text = leave_room(dir, 900, free).unwrap();
        assert!(text.contains("WARNING"), "{text}");
        assert_eq!(list(dir).unwrap().len(), 2);
    }

    fn add_user(conn: &Connection, name: &str) {
        crate::db::create_user(conn, name, &format!("token-{name}"), 1).unwrap();
    }

    fn names(conn: &Connection) -> Vec<String> {
        conn.prepare("SELECT username FROM users ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    /// A database with a seal key, like one the server has started on.
    fn fresh(path: &str) -> Connection {
        let conn = crate::db::open(path).unwrap();
        crate::seal::load_key(&conn, None).unwrap();
        conn
    }

    fn count(conn: &Connection, from: &str) -> i64 {
        conn.query_row(&format!("SELECT COUNT(*) FROM {from}"), [], |r| r.get(0))
            .unwrap()
    }

    fn who(conn: &Connection, token: &str) -> Option<String> {
        crate::db::user_for_token(conn, token).unwrap().map(|u| u.1)
    }

    #[test]
    fn a_restore_brings_back_data_but_not_what_people_undid() {
        let dir = tmp("restore");
        let live = format!("{dir}/live.db");
        let copy = format!("{dir}/copy.db");
        let mut conn = fresh(&live);
        for n in ["ann", "bob", "cy"] {
            add_user(&conn, n);
        }
        conn.execute(
            "INSERT INTO days VALUES (1, 'game', '2026-12-01', 3600, 0, 0, 5, 0)",
            [],
        )
        .unwrap();
        run(&live, &args(&[&copy])).unwrap();

        // Since the backup: ann's hours are lost by accident, bob deletes the
        // account, cy revokes a token and hides a project, dee signs up and
        // ann takes another name.
        conn.execute("DELETE FROM days", []).unwrap();
        crate::db::delete_account(&mut conn, 2).unwrap();
        crate::db::revoke_token(&conn, 3).unwrap();
        crate::db::set_private(&conn, 3, "diary", true).unwrap();
        crate::db::set_suspended(&conn, 3, Some((9, "spam"))).unwrap();
        crate::db::rename_user(&conn, 1, "bob").unwrap();
        add_user(&conn, "dee");

        let err = restore(&live, &args(&[&copy])).unwrap_err();
        assert!(err.contains("stop the server first"), "{err}");
        assert_eq!(names(&conn), ["bob", "cy", "dee"], "nothing was changed");
        drop(conn);

        let text = restore(&live, &args(&[&copy])).unwrap();
        assert!(text.contains("1 deleted since"), "{text}");
        let conn = crate::db::open(&live).unwrap();
        assert_eq!(names(&conn), ["bob", "cy", "dee"]);
        assert_eq!(count(&conn, "days WHERE credited_secs = 3600"), 1);
        assert_eq!(who(&conn, "token-ann").as_deref(), Some("bob"));
        assert_eq!(who(&conn, "token-bob"), None);
        assert_eq!(who(&conn, "token-cy"), None);
        assert_eq!(who(&conn, "token-dee").as_deref(), Some("dee"));
        assert!(crate::db::is_private(&conn, 3, "diary").unwrap());
        assert!(crate::db::is_suspended(&conn, 3).unwrap());
        // Both the backup and the replaced database are still there.
        assert_eq!(
            names(&Connection::open(&copy).unwrap()),
            ["ann", "bob", "cy"]
        );
        let kept = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p.to_string_lossy().contains(".replaced-"))
            .unwrap();
        assert_eq!(
            names(&Connection::open(kept).unwrap()),
            ["bob", "cy", "dee"]
        );
    }

    #[test]
    fn a_token_never_opens_someone_elses_account_after_two_restores() {
        for exact in [false, true] {
            let dir = tmp(if exact { "twice-exact" } else { "twice" });
            let live = format!("{dir}/live.db");
            let (first, second) = (format!("{dir}/1.db"), format!("{dir}/2.db"));
            let mut conn = fresh(&live);
            add_user(&conn, "ann");
            run(&live, &args(&[&first])).unwrap();
            add_user(&conn, "dee");
            run(&live, &args(&[&second])).unwrap();
            // The newest account goes, so only the sequence remembers its id.
            add_user(&conn, "fay");
            crate::db::delete_account(&mut conn, 3).unwrap();
            drop(conn);

            let mut how = vec![first.as_str()];
            how.extend(exact.then_some("--exact"));
            restore(&live, &args(&how)).unwrap();
            let conn = crate::db::open(&live).unwrap();
            add_user(&conn, "eve");
            let eve = crate::db::user_id(&conn, "eve").unwrap().unwrap();
            assert_eq!(eve, if exact { 2 } else { 4 }, "exact: {exact}");
            drop(conn);

            let text = restore(&live, &args(&[&second])).unwrap();
            assert_eq!(text.contains("different database"), exact, "{text}");
            let conn = crate::db::open(&live).unwrap();
            assert_eq!(who(&conn, "token-ann").as_deref(), Some("ann"));
            assert_eq!(who(&conn, "token-dee").as_deref(), Some("dee"));
            let eve = who(&conn, "token-eve");
            assert_eq!(eve.as_deref(), (!exact).then_some("eve"));
        }
    }

    #[test]
    fn payout_records_and_opt_outs_since_the_backup_survive() {
        let dir = tmp("records");
        let live = format!("{dir}/live.db");
        let copy = format!("{dir}/copy.db");
        let mut conn = fresh(&live);
        for n in ["ann", "bob", "cy"] {
            add_user(&conn, n);
        }
        let receipt = |conn: &Connection, id: &str, user: i64| {
            conn.execute(
                "INSERT INTO submissions (id, user_id, project, created_at, claimed_secs, receipt,
                     review, verified_secs) VALUES (?1, ?2, 'game', 1, 60, '{}', '{}', 0)",
                params![id, user],
            )
            .unwrap();
        };
        conn.execute_batch(
            "INSERT INTO programs VALUES ('terra', 'Terra', NULL, 1);
             INSERT INTO manual_hours (id, program, user_id, week, secs, evidence_url, note,
                 reviewer, at) VALUES (1, 'terra', 1, 'w', 60, 'u', 'n', 'r', 1);
             INSERT INTO leaderboard_optin VALUES (1, 1), (3, 1);
             INSERT INTO program_board_optin VALUES (1, 'terra', 1), (3, 'terra', 1);
             INSERT INTO hackatime_links (user_id, since) VALUES (1, 1), (3, 1);
             INSERT INTO hackatime_spans VALUES (1, 'p', 1, 2), (3, 'p', 1, 2);
             INSERT INTO external_accounts VALUES (1, 'hackatime', '7');
             INSERT INTO external_days VALUES (1, 'hackatime', '2026-12-01', 'p', 60, 1);
             INSERT INTO syncs (user_id, at, ledger_entries, ledger_head) VALUES (1, 1, 5, 'h5');",
        )
        .unwrap();
        receipt(&conn, "old", 1);
        run(&live, &args(&[&copy])).unwrap();

        receipt(&conn, "new", 1);
        receipt(&conn, "bobs", 2);
        conn.execute_batch(
            "UPDATE submissions SET verified_secs = 60 WHERE id = 'old';
             UPDATE manual_hours SET voided_at = 5;
             INSERT INTO approvals (id, program, submission_id, user_id, week, decision,
                 approved_secs, verified_secs, note, reviewer, at)
                 VALUES (1, 'terra', 'new', 1, 'w', 'approved', 60, 60, '', 'r', 5),
                        (2, 'terra', 'bobs', 2, 'w', 'approved', 60, 60, '', 'r', 5);
             INSERT INTO hold_releases (id, program, submission_id, user_id, verified_secs,
                 reason, reviewer, at) VALUES (1, 'terra', 'old', 1, 60, 'x', 'r', 5);
             INSERT INTO paid_entries VALUES ('paid');
             INSERT INTO chain_claims VALUES ('entry', 1, 'new');
             INSERT INTO syncs (user_id, at, ledger_entries, ledger_head) VALUES (1, 6, 9, 'h9');
             DELETE FROM leaderboard_optin WHERE user_id = 1;
             DELETE FROM program_board_optin WHERE user_id = 1;
             DELETE FROM hackatime_links WHERE user_id = 1;
             DELETE FROM hackatime_spans WHERE user_id = 1;",
        )
        .unwrap();
        crate::db::delete_external(&mut conn, 1, "hackatime").unwrap();
        crate::db::delete_account(&mut conn, 2).unwrap();
        drop(conn);

        let text = restore(&live, &args(&[&copy])).unwrap();
        assert!(!text.contains("NOTE"), "{text}");
        let conn = crate::db::open(&live).unwrap();
        for (rows, want) in [
            ("submissions WHERE id = 'old' AND verified_secs = 60", 1),
            ("submissions", 2),
            ("approvals WHERE approved_secs = 60", 2),
            ("manual_hours WHERE voided_at = 5", 1),
            ("hold_releases", 1),
            ("paid_entries", 1),
            ("chain_claims WHERE source = 'new'", 1),
            ("syncs WHERE user_id = 1", 2),
            // ann opted out of each since the backup; cy did not.
            ("leaderboard_optin WHERE user_id = 1", 0),
            ("leaderboard_optin", 1),
            ("program_board_optin WHERE user_id = 1", 0),
            ("program_board_optin", 1),
            ("hackatime_links WHERE user_id = 1", 0),
            ("hackatime_links", 1),
            ("hackatime_spans WHERE user_id = 1", 0),
            ("hackatime_spans", 1),
            ("external_accounts", 0),
            ("external_days", 0),
        ] {
            assert_eq!(count(&conn, rows), want, "{rows}");
        }
    }

    #[test]
    fn a_restore_knows_what_to_do_with_every_table() {
        let conn = crate::db::open(":memory:").unwrap();
        crate::live::init(&conn).unwrap();
        let mut tables = conn
            .prepare(
                "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
            )
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<String>>>()
            .unwrap();
        tables.sort();
        let mut listed: Vec<_> = [AS_REPLACED, FROM_BOTH, FROM_BACKUP, &[LOG_WITHOUT_KEY]]
            .concat()
            .iter()
            .map(|t| t.to_string())
            .collect();
        listed.sort();
        assert_eq!(
            tables, listed,
            "a new table must be put on one of the lists"
        );
    }

    #[test]
    fn a_wiped_accounts_table_is_not_taken_for_deletions() {
        let dir = tmp("wiped");
        let live = format!("{dir}/live.db");
        let copy = format!("{dir}/copy.db");
        let conn = fresh(&live);
        for i in 0..10 {
            add_user(&conn, &format!("user{i}"));
        }
        run(&live, &args(&[&copy])).unwrap();
        conn.execute("DELETE FROM users", []).unwrap();
        drop(conn);
        let err = restore(&live, &args(&[&copy])).unwrap_err();
        assert!(
            err.contains("10 accounts") && err.contains("--exact"),
            "{err}"
        );
        assert_eq!(count(&Connection::open(&live).unwrap(), "users"), 0);
        restore(&live, &args(&[&copy, "--exact"])).unwrap();
        assert_eq!(count(&Connection::open(&live).unwrap(), "users"), 10);
    }

    #[test]
    fn a_restore_works_when_the_database_is_lost_broken_or_new() {
        let dir = tmp("lost");
        let live = format!("{dir}/live.db");
        let copy = format!("{dir}/copy.db");
        let conn = fresh(&live);
        add_user(&conn, "ann");
        run(&live, &args(&[&copy])).unwrap();
        drop(conn);

        std::fs::remove_file(&live).unwrap();
        let text = restore(&live, &args(&[&copy])).unwrap();
        assert!(!text.contains("NOTE"), "{text}");
        assert_eq!(names(&Connection::open(&live).unwrap()), ["ann"]);

        std::fs::write(&live, "not a database at all, just some text. ".repeat(200)).unwrap();
        let text = restore(&live, &args(&[&copy])).unwrap();
        assert!(text.contains("could not be read"), "{text}");
        assert_eq!(names(&Connection::open(&live).unwrap()), ["ann"]);

        // A server that started on an empty disk: ann isn't in it, but was not deleted.
        std::fs::remove_file(&live).unwrap();
        drop(fresh(&live));
        let text = restore(&live, &args(&[&copy])).unwrap();
        assert!(text.contains("different database"), "{text}");
        assert_eq!(names(&Connection::open(&live).unwrap()), ["ann"]);
    }

    #[test]
    fn a_bad_backup_changes_nothing() {
        let dir = tmp("bad");
        let live = format!("{dir}/live.db");
        let conn = fresh(&live);
        add_user(&conn, "ann");
        drop(conn);
        let bad = format!("{dir}/bad.db");
        std::fs::write(&bad, "hello").unwrap();
        for (file, why) in [
            (bad.as_str(), "not an Ember backup"),
            ("nope.db", "no backup"),
        ] {
            let err = restore(&live, &args(&[file])).unwrap_err();
            assert!(err.contains(why), "{err}");
        }
        assert!(restore(&live, &args(&[])).unwrap_err().starts_with("usage"));
        assert_eq!(names(&Connection::open(&live).unwrap()), ["ann"]);
        assert!(!Path::new(&format!("{live}.restoring")).exists());
    }
}
