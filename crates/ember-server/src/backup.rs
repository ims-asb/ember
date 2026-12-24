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
  ember-server restore <file>   put this backup in place of the database (stop the server first)";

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

/// A backup is older than the database it replaces, so putting it back would
/// undo what people did since: a deleted account would return, a revoked token
/// would work again, a private project would be public. Carry those over from
/// the replaced database. `None` if it is not a later state of this backup
/// (say, a new empty one made after the disk was lost).
fn carry_over(conn: &mut Connection, old: &str) -> rusqlite::Result<Option<usize>> {
    conn.execute("ATTACH DATABASE ?1 AS old", [old])?;
    // The seal key is made once per database, so it says whether they are the same.
    let same: Option<bool> = conn
        .query_row(
            "SELECT a.value = b.value FROM main.settings a JOIN old.settings b USING (key)
             WHERE key = 'seal_key'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    if same != Some(true) {
        conn.execute("DETACH DATABASE old", [])?;
        return Ok(None);
    }
    let deleted = conn
        .prepare("SELECT id FROM main.users WHERE id NOT IN (SELECT id FROM old.users)")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<i64>>>()?;
    for user in &deleted {
        crate::db::delete_account(conn, *user)?;
    }
    conn.execute_batch(
        "BEGIN;
         UPDATE main.users SET token_hash = o.token_hash, suspended_at = o.suspended_at,
             suspend_reason = o.suspend_reason
             FROM old.users o WHERE o.id = main.users.id;
         UPDATE main.program_keys SET revoked = 1
             WHERE key_hash IN (SELECT key_hash FROM old.program_keys WHERE revoked = 1);
         INSERT OR IGNORE INTO main.private_projects (user_id, project)
             SELECT user_id, project FROM old.private_projects
             WHERE user_id IN (SELECT id FROM main.users);
         COMMIT;
         DETACH DATABASE old;",
    )?;
    Ok(Some(deleted.len()))
}

/// Put `args[0]` in place of the database at `db_path`. The database it
/// replaces is kept beside it. Returns the text to print.
pub fn restore(db_path: &str, args: &[String]) -> Result<String, String> {
    let [from] = args else {
        return Err(RESTORE_USAGE.into());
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
    let mut conn = crate::db::open(&new_text).map_err(|e| give_up(&e))?;
    let mut notes = Vec::new();
    let carried = if readable {
        carry_over(&mut conn, db_path)
    } else {
        Ok(None)
    };
    match carried {
        Ok(Some(n)) => notes.push(format!(
            "Kept from the replaced database: {n} accounts deleted since the backup stay deleted, \
             and tokens, suspensions, revoked program keys and private projects are as they were."
        )),
        Ok(None) if !had_db => {}
        // A half-done carry-over is worse than none, and so is no server at all:
        // start again from a clean copy and say so.
        other => {
            drop(conn);
            std::fs::copy(from, &new).map_err(|e| give_up(&e))?;
            conn = crate::db::open(&new_text).map_err(|e| give_up(&e))?;
            let why = match other {
                Err(e) => format!("it could not be read: {e}"),
                _ if !readable => "it could not be read".into(),
                _ => "it is a different database".into(),
            };
            notes.push(format!(
                "NOTE: nothing was carried over from the replaced database ({why}). Accounts \
                 deleted and tokens revoked since the backup are back."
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

    #[test]
    fn a_restore_brings_back_data_but_not_what_people_undid() {
        let dir = tmp("restore");
        let live = format!("{dir}/live.db");
        let copy = format!("{dir}/copy.db");
        let mut conn = fresh(&live);
        for n in ["ann", "bob", "cy"] {
            add_user(&conn, n);
        }
        crate::db::set_repo(&conn, 1, "game", "https://github.com/a/b").unwrap();
        run(&live, &args(&[&copy])).unwrap();

        // Since the backup: ann's repo link is lost by accident, bob deletes the
        // account, cy revokes a token and hides a project, dee signs up.
        conn.execute("DELETE FROM project_repos", []).unwrap();
        crate::db::delete_account(&mut conn, 2).unwrap();
        crate::db::revoke_token(&conn, 3).unwrap();
        crate::db::set_private(&conn, 3, "diary", true).unwrap();
        crate::db::set_suspended(&conn, 3, Some((9, "spam"))).unwrap();
        add_user(&conn, "dee");

        let err = restore(&live, &args(&[&copy])).unwrap_err();
        assert!(err.contains("stop the server first"), "{err}");
        assert_eq!(names(&conn), ["ann", "cy", "dee"], "nothing was changed");
        drop(conn);

        let text = restore(&live, &args(&[&copy])).unwrap();
        assert!(text.contains("1 accounts deleted since"), "{text}");
        let conn = crate::db::open(&live).unwrap();
        assert_eq!(names(&conn), ["ann", "cy"]);
        assert!(crate::db::repo_for(&conn, 1, "game").unwrap().is_some());
        assert!(crate::db::user_for_token(&conn, "token-ann")
            .unwrap()
            .is_some());
        assert!(crate::db::user_for_token(&conn, "token-cy")
            .unwrap()
            .is_none());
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
            ["ann", "cy", "dee"]
        );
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
