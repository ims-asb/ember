//! Storage: one SQLite file. Small on purpose; the server only ever sees
//! per-project, per-day totals.

use std::collections::HashSet;
use std::sync::{Mutex, MutexGuard};

use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};

/// Lock a mutex, even if a thread panicked while holding it. The data is
/// still good (SQLite rolls back half-done work), and answering 500 forever
/// would be worse.
pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

use crate::heartbeats::{self, Beat};

pub fn open(path: &str) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA foreign_keys = ON;
         CREATE TABLE IF NOT EXISTS users (
             id          INTEGER PRIMARY KEY,
             username    TEXT NOT NULL UNIQUE,
             token_hash  TEXT NOT NULL UNIQUE,
             created_at  INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS days (
             user_id          INTEGER NOT NULL REFERENCES users(id),
             project          TEXT NOT NULL,
             date             TEXT NOT NULL,
             credited_secs    INTEGER NOT NULL,
             inferred_secs    INTEGER NOT NULL,
             agent_alone_secs INTEGER NOT NULL,
             prompts          INTEGER NOT NULL,
             generic_prompts  INTEGER NOT NULL,
             PRIMARY KEY (user_id, project, date)
         );
         CREATE TABLE IF NOT EXISTS syncs (
             user_id        INTEGER NOT NULL REFERENCES users(id),
             at             INTEGER NOT NULL,
             ledger_entries INTEGER NOT NULL,
             ledger_head    TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS private_projects (
             user_id INTEGER NOT NULL REFERENCES users(id),
             project TEXT NOT NULL,
             PRIMARY KEY (user_id, project)
         );
         CREATE TABLE IF NOT EXISTS submissions (
             id          TEXT PRIMARY KEY,
             user_id     INTEGER NOT NULL REFERENCES users(id),
             project     TEXT NOT NULL,
             created_at  INTEGER NOT NULL,
             claimed_secs INTEGER NOT NULL,
             receipt     TEXT NOT NULL,
             review      TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS settings (
             key   TEXT PRIMARY KEY,
             value TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS project_repos (
             user_id   INTEGER NOT NULL REFERENCES users(id),
             project   TEXT NOT NULL,
             repo_url  TEXT NOT NULL,
             PRIMARY KEY (user_id, project)
         );
         CREATE TABLE IF NOT EXISTS program_keys (
             id         INTEGER PRIMARY KEY,
             name       TEXT NOT NULL UNIQUE,
             key_hash   TEXT NOT NULL UNIQUE,
             created_at INTEGER NOT NULL,
             revoked    INTEGER NOT NULL DEFAULT 0
         );
         -- WakaTime heartbeats: only time, project, category and is_write.
         -- Never a file path, line number or branch.
         CREATE TABLE IF NOT EXISTS heartbeats (
             user_id   INTEGER NOT NULL REFERENCES users(id),
             time_ms   INTEGER NOT NULL,
             project   TEXT NOT NULL,
             category  TEXT NOT NULL,
             is_write  INTEGER NOT NULL,
             PRIMARY KEY (user_id, time_ms, project)
         );
         -- Editor time rolled up from heartbeats. Kept apart from `days`, which
         -- holds ledger time, so the two are never added together.
         CREATE TABLE IF NOT EXISTS editor_days (
             user_id  INTEGER NOT NULL REFERENCES users(id),
             project  TEXT NOT NULL,
             date     TEXT NOT NULL,
             secs     INTEGER NOT NULL,
             PRIMARY KEY (user_id, project, date)
         );",
    )?;
    // Every sync reads this user's highest entry count; without the index that
    // is a full scan, and a month of syncs at scale slows the server ~100x.
    conn.execute(
        "CREATE INDEX IF NOT EXISTS syncs_user ON syncs(user_id, ledger_entries)",
        [],
    )?;
    // Added with Hack Club sign-in: the Hack Club identity id behind an account.
    let has_hc: bool = conn
        .prepare("SELECT 1 FROM pragma_table_info('users') WHERE name = 'hc_id'")?
        .exists([])?;
    let has_verified: bool = conn
        .prepare("SELECT 1 FROM pragma_table_info('submissions') WHERE name = 'verified_secs'")?
        .exists([])?;
    if !has_verified {
        conn.execute_batch(
            "ALTER TABLE submissions ADD COLUMN win_from INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE submissions ADD COLUMN win_to INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE submissions ADD COLUMN verified_secs INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    let has_span: bool = conn
        .prepare("SELECT 1 FROM pragma_table_info('submissions') WHERE name = 'first_ts'")?
        .exists([])?;
    if !has_span {
        // The first and last event time of the submitted project (0 = unknown).
        conn.execute_batch(
            "ALTER TABLE submissions ADD COLUMN first_ts INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE submissions ADD COLUMN last_ts INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    let has_last_sync: bool = conn
        .prepare("SELECT 1 FROM pragma_table_info('users') WHERE name = 'last_sync_at'")?
        .exists([])?;
    if !has_last_sync {
        conn.execute_batch("ALTER TABLE users ADD COLUMN last_sync_at INTEGER;")?;
    }
    if !has_hc {
        conn.execute_batch(
            "ALTER TABLE users ADD COLUMN hc_id TEXT;
             CREATE UNIQUE INDEX IF NOT EXISTS users_hc_id ON users(hc_id);",
        )?;
    }
    Ok(conn)
}

pub fn setting(conn: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT value FROM settings WHERE key = ?1",
        params![key],
        |r| r.get(0),
    )
    .optional()
}

pub fn set_setting(conn: &Connection, key: &str, value: &str) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2)
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

pub fn hash_token(token: &str) -> String {
    Sha256::digest(token.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn create_user(
    conn: &Connection,
    username: &str,
    token: &str,
    now: i64,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO users (username, token_hash, created_at) VALUES (?1, ?2, ?3)",
        params![username, hash_token(token), now],
    )?;
    Ok(())
}

pub fn user_for_token(conn: &Connection, token: &str) -> rusqlite::Result<Option<(i64, String)>> {
    conn.query_row(
        "SELECT id, username FROM users WHERE token_hash = ?1",
        params![hash_token(token)],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
}

pub fn user_id(conn: &Connection, username: &str) -> rusqlite::Result<Option<i64>> {
    conn.query_row(
        "SELECT id FROM users WHERE username = ?1",
        params![username],
        |r| r.get(0),
    )
    .optional()
}

/// The most entries any earlier sync reported. A log only ever grows, so a
/// smaller count later means it was cut or replaced.
pub fn last_ledger_entries(conn: &Connection, user: i64) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT COALESCE(MAX(ledger_entries), 0) FROM syncs WHERE user_id = ?1",
        params![user],
        |r| r.get(0),
    )
}

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize, PartialEq)]
pub struct DayRow {
    pub date: String,
    pub project: String,
    pub credited_secs: i64,
    pub inferred_secs: i64,
    pub agent_alone_secs: i64,
    pub prompts: i64,
    pub generic_prompts: i64,
}

pub fn save_sync(
    conn: &mut Connection,
    user: i64,
    rows: &[DayRow],
    entries: i64,
    head: &str,
    now: i64,
) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    for r in rows {
        tx.execute(
            "INSERT INTO days (user_id, project, date, credited_secs, inferred_secs,
                               agent_alone_secs, prompts, generic_prompts)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT (user_id, project, date) DO UPDATE SET
               credited_secs = excluded.credited_secs,
               inferred_secs = excluded.inferred_secs,
               agent_alone_secs = excluded.agent_alone_secs,
               prompts = excluded.prompts,
               generic_prompts = excluded.generic_prompts",
            params![
                user,
                r.project,
                r.date,
                r.credited_secs,
                r.inferred_secs,
                r.agent_alone_secs,
                r.prompts,
                r.generic_prompts
            ],
        )?;
    }
    // Only store a row when the head changed since this user's last row, so
    // the table doesn't grow every 5 minutes. The first row for a head keeps
    // its time: receipt anchoring (anchor_flags) checks entries against `at`.
    let last_head: Option<String> = tx
        .query_row(
            "SELECT ledger_head FROM syncs WHERE user_id = ?1 ORDER BY rowid DESC LIMIT 1",
            params![user],
            |r| r.get(0),
        )
        .optional()?;
    if last_head.as_deref() != Some(head) {
        tx.execute(
            "INSERT INTO syncs (user_id, at, ledger_entries, ledger_head) VALUES (?1, ?2, ?3, ?4)",
            params![user, now, entries, head],
        )?;
    }
    tx.execute(
        "UPDATE users SET last_sync_at = ?1 WHERE id = ?2",
        params![now, user],
    )?;
    tx.commit()
}

#[derive(Debug, serde::Serialize, PartialEq)]
pub struct ProjectSummary {
    pub project: String,
    pub credited_secs: i64,
    pub agent_alone_secs: i64,
    pub prompts: i64,
    pub last_active: String,
}

/// Per-project totals for a user, most time first. `since` is a `YYYY-MM-DD` date.
pub fn projects(
    conn: &Connection,
    user: i64,
    since: &str,
) -> rusqlite::Result<Vec<ProjectSummary>> {
    let mut stmt = conn.prepare(
        "SELECT project, SUM(credited_secs), SUM(agent_alone_secs), SUM(prompts), MAX(date)
         FROM days WHERE user_id = ?1 AND date >= ?2
         GROUP BY project ORDER BY SUM(credited_secs) DESC, project",
    )?;
    let rows = stmt.query_map(params![user, since], |r| {
        Ok(ProjectSummary {
            project: r.get(0)?,
            credited_secs: r.get(1)?,
            agent_alone_secs: r.get(2)?,
            prompts: r.get(3)?,
            last_active: r.get(4)?,
        })
    })?;
    rows.collect()
}

/// One earlier sync: the log had `entries` entries, the last one hashed to
/// `head`, and the server saw it at `at` (server clock).
pub struct SyncHead {
    pub entries: i64,
    pub head: String,
    pub at: i64,
}

/// Every sync this user has made. Receipts are checked against these.
pub fn sync_heads(conn: &Connection, user: i64) -> rusqlite::Result<Vec<SyncHead>> {
    let mut stmt =
        conn.prepare("SELECT ledger_entries, ledger_head, at FROM syncs WHERE user_id = ?1")?;
    let rows = stmt.query_map(params![user], |r| {
        Ok(SyncHead {
            entries: r.get(0)?,
            head: r.get(1)?,
            at: r.get(2)?,
        })
    })?;
    rows.collect()
}

pub struct Submission {
    pub user: i64,
    pub username: String,
    pub project: String,
    pub created_at: i64,
    pub receipt: String,
    pub review: String,
}

pub struct NewSubmission<'a> {
    pub id: &'a str,
    pub user: i64,
    pub project: &'a str,
    pub claimed_secs: i64,
    pub receipt: &'a str,
    pub review: &'a str,
    pub from: i64,
    pub to: i64,
    pub verified_secs: i64,
    /// First and last event time of the project in this receipt.
    pub first_ts: i64,
    pub last_ts: i64,
}

/// Earlier submissions from this user (any project) whose event times overlap
/// `first..=last`: (project, first_ts, last_ts).
pub fn overlapping(
    conn: &Connection,
    user: i64,
    first: i64,
    last: i64,
) -> rusqlite::Result<Vec<(String, i64, i64)>> {
    let mut stmt = conn.prepare(
        "SELECT project, first_ts, last_ts FROM submissions
         WHERE user_id = ?1 AND last_ts > 0 AND first_ts <= ?3 AND ?2 <= last_ts",
    )?;
    let rows = stmt.query_map(params![user, first, last], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
    })?;
    rows.collect()
}

pub fn save_submission(conn: &Connection, s: &NewSubmission, now: i64) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO submissions (id, user_id, project, created_at, claimed_secs, receipt, review,
                                  win_from, win_to, verified_secs, first_ts, last_ts)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            s.id,
            s.user,
            s.project,
            now,
            s.claimed_secs,
            s.receipt,
            s.review,
            s.from,
            s.to,
            s.verified_secs,
            s.first_ts,
            s.last_ts
        ],
    )?;
    Ok(())
}

pub fn submission(conn: &Connection, id: &str) -> rusqlite::Result<Option<Submission>> {
    conn.query_row(
        "SELECT s.user_id, u.username, s.project, s.created_at, s.receipt, s.review
         FROM submissions s JOIN users u ON u.id = s.user_id WHERE s.id = ?1",
        params![id],
        |r| {
            Ok(Submission {
                user: r.get(0)?,
                username: r.get(1)?,
                project: r.get(2)?,
                created_at: r.get(3)?,
                receipt: r.get(4)?,
                review: r.get(5)?,
            })
        },
    )
    .optional()
}

#[derive(Debug, serde::Serialize, PartialEq)]
pub struct DayTotal {
    pub date: String,
    pub credited_secs: i64,
    pub agent_alone_secs: i64,
}

/// A user's totals per day (all projects), oldest first.
pub fn daily(conn: &Connection, user: i64, since: &str) -> rusqlite::Result<Vec<DayTotal>> {
    let mut stmt = conn.prepare(
        "SELECT date, SUM(credited_secs), SUM(agent_alone_secs)
         FROM days WHERE user_id = ?1 AND date >= ?2
         GROUP BY date ORDER BY date",
    )?;
    let rows = stmt.query_map(params![user, since], |r| {
        Ok(DayTotal {
            date: r.get(0)?,
            credited_secs: r.get(1)?,
            agent_alone_secs: r.get(2)?,
        })
    })?;
    rows.collect()
}

/// When this user last synced (server clock), if ever. Syncs with an
/// unchanged head don't add a `syncs` row, so the time is kept on the user.
pub fn last_sync_at(conn: &Connection, user: i64) -> rusqlite::Result<Option<i64>> {
    conn.query_row(
        "SELECT COALESCE(
             (SELECT last_sync_at FROM users WHERE id = ?1),
             (SELECT MAX(at) FROM syncs WHERE user_id = ?1))",
        params![user],
        |r| r.get(0),
    )
}

/// The account linked to a Hack Club identity, if any.
pub fn user_for_hc(conn: &Connection, hc_id: &str) -> rusqlite::Result<Option<(i64, String)>> {
    conn.query_row(
        "SELECT id, username FROM users WHERE hc_id = ?1",
        params![hc_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
}

pub fn create_hc_user(
    conn: &Connection,
    username: &str,
    hc_id: &str,
    token: &str,
    now: i64,
) -> rusqlite::Result<i64> {
    conn.execute(
        "INSERT INTO users (username, token_hash, created_at, hc_id) VALUES (?1, ?2, ?3, ?4)",
        params![username, hash_token(token), now, hc_id],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Replace a user's token. The old one stops working.
pub fn set_token(conn: &Connection, user: i64, token: &str) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE users SET token_hash = ?1 WHERE id = ?2",
        params![hash_token(token), user],
    )?;
    Ok(())
}

/// Whether the account is linked to a Hack Club identity, so signing in again
/// can always give it a new token.
pub fn has_hc(conn: &Connection, user: i64) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT hc_id IS NOT NULL FROM users WHERE id = ?1",
        params![user],
        |r| r.get(0),
    )
}

/// Make a user's token stop working, with nothing to replace it. The stored
/// value isn't a hash, so no token can ever match it.
pub fn revoke_token(conn: &Connection, user: i64) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE users SET token_hash = 'revoked:' || hex(randomblob(16)) WHERE id = ?1",
        params![user],
    )?;
    Ok(())
}

/// Everything the server holds about one account, as JSON. Token hashes are
/// left out on purpose. Receipts are included whole (they are the person's own
/// data, which they chose to submit).
pub fn export_account(conn: &Connection, user: i64) -> rusqlite::Result<serde_json::Value> {
    use serde_json::{json, Value};

    fn rows(
        conn: &Connection,
        sql: &str,
        user: i64,
        map: impl Fn(&rusqlite::Row) -> rusqlite::Result<Value>,
    ) -> rusqlite::Result<Vec<Value>> {
        let mut stmt = conn.prepare(sql)?;
        let found = stmt.query_map(params![user], |r| map(r))?;
        found.collect()
    }

    let account = conn.query_row(
        "SELECT username, created_at, last_sync_at, hc_id FROM users WHERE id = ?1",
        params![user],
        |r| {
            let hc: Option<String> = r.get(3)?;
            Ok(json!({
                "username": r.get::<_, String>(0)?,
                "created_at": r.get::<_, i64>(1)?,
                "last_sync_at": r.get::<_, Option<i64>>(2)?,
                "hack_club_id": hc,
            }))
        },
    )?;
    let days = rows(
        conn,
        "SELECT project, date, credited_secs, inferred_secs, agent_alone_secs, prompts, generic_prompts
         FROM days WHERE user_id = ?1 ORDER BY date, project",
        user,
        |r| {
            Ok(json!({
                "project": r.get::<_, String>(0)?,
                "date": r.get::<_, String>(1)?,
                "credited_secs": r.get::<_, i64>(2)?,
                "inferred_secs": r.get::<_, i64>(3)?,
                "agent_alone_secs": r.get::<_, i64>(4)?,
                "prompts": r.get::<_, i64>(5)?,
                "generic_prompts": r.get::<_, i64>(6)?,
            }))
        },
    )?;
    let syncs = rows(
        conn,
        "SELECT at, ledger_entries, ledger_head FROM syncs WHERE user_id = ?1 ORDER BY rowid",
        user,
        |r| {
            Ok(json!({
                "at": r.get::<_, i64>(0)?,
                "ledger_entries": r.get::<_, i64>(1)?,
                "ledger_head": r.get::<_, String>(2)?,
            }))
        },
    )?;
    let submissions = rows(
        conn,
        "SELECT id, project, created_at, claimed_secs, verified_secs, win_from, win_to,
                first_ts, last_ts, receipt, review
         FROM submissions WHERE user_id = ?1 ORDER BY created_at",
        user,
        |r| {
            // Receipts and reviews are stored as JSON text; give them back as JSON.
            let parse = |t: String| serde_json::from_str::<Value>(&t).unwrap_or(Value::String(t));
            Ok(json!({
                "id": r.get::<_, String>(0)?,
                "project": r.get::<_, String>(1)?,
                "created_at": r.get::<_, i64>(2)?,
                "claimed_secs": r.get::<_, i64>(3)?,
                "verified_secs": r.get::<_, i64>(4)?,
                "window_from": r.get::<_, i64>(5)?,
                "window_to": r.get::<_, i64>(6)?,
                "first_ts": r.get::<_, i64>(7)?,
                "last_ts": r.get::<_, i64>(8)?,
                "receipt": parse(r.get(9)?),
                "review": parse(r.get(10)?),
            }))
        },
    )?;
    let heartbeats = rows(
        conn,
        "SELECT time_ms, project, category, is_write FROM heartbeats
         WHERE user_id = ?1 ORDER BY time_ms",
        user,
        |r| {
            Ok(json!({
                "time_ms": r.get::<_, i64>(0)?,
                "project": r.get::<_, String>(1)?,
                "category": r.get::<_, String>(2)?,
                "is_write": r.get::<_, i64>(3)? != 0,
            }))
        },
    )?;
    let editor_days = rows(
        conn,
        "SELECT project, date, secs FROM editor_days WHERE user_id = ?1 ORDER BY date, project",
        user,
        |r| {
            Ok(json!({
                "project": r.get::<_, String>(0)?,
                "date": r.get::<_, String>(1)?,
                "secs": r.get::<_, i64>(2)?,
            }))
        },
    )?;
    let private_projects = rows(
        conn,
        "SELECT project FROM private_projects WHERE user_id = ?1 ORDER BY project",
        user,
        |r| Ok(Value::String(r.get(0)?)),
    )?;
    let project_repos = rows(
        conn,
        "SELECT project, repo_url FROM project_repos WHERE user_id = ?1 ORDER BY project",
        user,
        |r| {
            Ok(json!({
                "project": r.get::<_, String>(0)?,
                "repo_url": r.get::<_, String>(1)?,
            }))
        },
    )?;
    Ok(json!({
        "account": account,
        "days": days,
        "syncs": syncs,
        "submissions": submissions,
        "heartbeats": heartbeats,
        "editor_days": editor_days,
        "private_projects": private_projects,
        "project_repos": project_repos,
        // The server stores no seals; it signs them on the fly and keeps nothing.
        "seals": [],
    }))
}

/// Whether `text` names `name` as a whole word (names are letters, digits, `-` and `_`).
fn mentions(text: &str, name: &str) -> bool {
    text.to_lowercase()
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
        .any(|word| word == name)
}

/// Operator log rows about this user keep only the user id: the name in
/// `target` becomes `user <id>` and the free-text `reason` is dropped. The
/// `admin_log` table comes from the moderation tools, so it may not exist.
fn scrub_admin_log(conn: &Connection, user: i64) -> rusqlite::Result<()> {
    let has_table: bool = conn
        .prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'admin_log'")?
        .exists([])?;
    if !has_table {
        return Ok(());
    }
    let name: String = conn.query_row(
        "SELECT lower(username) FROM users WHERE id = ?1",
        params![user],
        |r| r.get(0),
    )?;
    let rows: Vec<(i64, String, String)> = {
        let mut stmt = conn.prepare("SELECT id, target, reason FROM admin_log")?;
        let found = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        found.collect::<rusqlite::Result<_>>()?
    };
    for (id, target, reason) in rows {
        if mentions(&target, &name) || mentions(&reason, &name) {
            conn.execute(
                "UPDATE admin_log SET target = ?1, reason = '[removed]' WHERE id = ?2",
                params![format!("user {user}"), id],
            )?;
        }
    }
    Ok(())
}

/// Delete an account and every row tied to it, in one transaction. Tables are
/// found by their `user_id` column, so a table added later is covered too.
/// Returns how many rows went (the user row included).
pub fn delete_account(conn: &mut Connection, user: i64) -> rusqlite::Result<usize> {
    let tx = conn.transaction()?;
    let tables: Vec<String> = {
        let mut stmt = tx.prepare(
            "SELECT m.name FROM sqlite_master m
             WHERE m.type = 'table' AND m.name NOT LIKE 'sqlite_%'
               AND EXISTS (SELECT 1 FROM pragma_table_info(m.name) WHERE name = 'user_id')",
        )?;
        let names = stmt.query_map([], |r| r.get(0))?;
        names.collect::<rusqlite::Result<_>>()?
    };
    scrub_admin_log(&tx, user)?;
    let mut gone = 0;
    for table in tables {
        gone += tx.execute(
            &format!("DELETE FROM \"{table}\" WHERE user_id = ?1"),
            params![user],
        )?;
    }
    gone += tx.execute("DELETE FROM users WHERE id = ?1", params![user])?;
    tx.commit()?;
    Ok(gone)
}

/// Raw `syncs` rows older than this are pruned (see `prune_syncs`).
const SYNC_KEEP_SECS: i64 = 400 * 86_400;

/// Delete `syncs` rows older than 400 days, at most once an hour. Two rows
/// per user always stay: the earliest, and the one with the highest entry
/// count (the "logs only grow" check and receipt anchoring rely on it).
/// Receipts cover at most 90 days, so older rows can no longer witness one.
pub fn prune_syncs(conn: &mut Connection, now: i64) -> rusqlite::Result<usize> {
    let tx = conn.transaction()?;
    let last = setting(&tx, "syncs_pruned_at")?.and_then(|v| v.parse::<i64>().ok());
    if last.is_some_and(|t| now - t < PRUNE_EVERY_SECS) {
        return Ok(0);
    }
    let gone = tx.execute(
        "DELETE FROM syncs
         WHERE at < ?1
           AND rowid NOT IN (SELECT MIN(rowid) FROM syncs GROUP BY user_id)
           AND rowid NOT IN (
               SELECT s.rowid FROM syncs s
               WHERE s.rowid = (SELECT s2.rowid FROM syncs s2 WHERE s2.user_id = s.user_id
                                ORDER BY s2.ledger_entries DESC, s2.rowid DESC LIMIT 1))",
        params![now - SYNC_KEEP_SECS],
    )?;
    set_setting(&tx, "syncs_pruned_at", &now.to_string())?;
    tx.commit()?;
    Ok(gone)
}

pub fn user_created_at(conn: &Connection, user: i64) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT created_at FROM users WHERE id = ?1",
        params![user],
        |r| r.get(0),
    )
}

/// Credited seconds stored for `date`, leaving out `except` projects (the ones
/// a sync is about to replace).
pub fn credited_on(
    conn: &Connection,
    user: i64,
    date: &str,
    except: &[&str],
) -> rusqlite::Result<i64> {
    let mut stmt =
        conn.prepare("SELECT project, credited_secs FROM days WHERE user_id = ?1 AND date = ?2")?;
    let rows = stmt.query_map(params![user, date], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
    })?;
    let mut total = 0;
    for row in rows {
        let (project, secs) = row?;
        if !except.contains(&project.as_str()) {
            total += secs;
        }
    }
    Ok(total)
}

/// Time backed by clean receipts. Overlapping receipts for the same project
/// count once: a later receipt whose window overlaps one already counted is
/// skipped.
pub fn verified_secs(conn: &Connection, user: i64) -> rusqlite::Result<i64> {
    verified_secs_in(conn, user, &[], 0, i64::MAX)
}

/// The same, for one project.
pub fn project_verified_secs(conn: &Connection, user: i64, project: &str) -> rusqlite::Result<i64> {
    verified_secs_in(conn, user, &[project.to_string()], 0, i64::MAX)
}

/// Like `verified_secs`, but only receipts whose whole window lies inside
/// `from..=to` (unix seconds) and, when `projects` isn't empty, only those projects.
pub fn verified_secs_in(
    conn: &Connection,
    user: i64,
    projects: &[String],
    from: i64,
    to: i64,
) -> rusqlite::Result<i64> {
    let mut stmt = conn.prepare(
        "SELECT project, win_from, win_to, verified_secs FROM submissions
         WHERE user_id = ?1 AND verified_secs > 0 ORDER BY created_at, id",
    )?;
    let rows = stmt.query_map(params![user], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, i64>(3)?,
        ))
    })?;
    let mut counted: Vec<(String, i64, i64)> = Vec::new();
    let mut total = 0;
    for row in rows {
        let (project, win_from, win_to, secs) = row?;
        if win_from < from || win_to > to {
            continue;
        }
        if !projects.is_empty() && !projects.contains(&project) {
            continue;
        }
        let overlaps = counted
            .iter()
            .any(|(p, f, t)| *p == project && win_from <= *t && *f <= win_to);
        if !overlaps {
            total += secs;
            counted.push((project, win_from, win_to));
        }
    }
    Ok(total)
}

/// Whether this user hid the project's name on public pages. Other routes
/// that show a project name publicly should call this.
pub fn is_private(conn: &Connection, user: i64, project: &str) -> rusqlite::Result<bool> {
    conn.prepare("SELECT 1 FROM private_projects WHERE user_id = ?1 AND project = ?2")?
        .exists(params![user, project])
}

pub fn set_private(
    conn: &Connection,
    user: i64,
    project: &str,
    private: bool,
) -> rusqlite::Result<()> {
    if private {
        conn.execute(
            "INSERT OR IGNORE INTO private_projects (user_id, project) VALUES (?1, ?2)",
            params![user, project],
        )?;
    } else {
        conn.execute(
            "DELETE FROM private_projects WHERE user_id = ?1 AND project = ?2",
            params![user, project],
        )?;
    }
    Ok(())
}

/// All of a user's private project names, for pages that list many projects.
pub fn private_projects(conn: &Connection, user: i64) -> rusqlite::Result<HashSet<String>> {
    let mut stmt = conn.prepare("SELECT project FROM private_projects WHERE user_id = ?1")?;
    let rows = stmt.query_map(params![user], |r| r.get(0))?;
    rows.collect()
}

/// Per-project credited seconds between two `YYYY-MM-DD` dates (both included),
/// most time first. When `only` isn't empty, just those projects.
pub fn project_secs_between(
    conn: &Connection,
    user: i64,
    from: &str,
    to: &str,
    only: &[String],
) -> rusqlite::Result<Vec<(String, i64)>> {
    let mut stmt = conn.prepare(
        "SELECT project, SUM(credited_secs) FROM days
         WHERE user_id = ?1 AND date >= ?2 AND date <= ?3
         GROUP BY project ORDER BY SUM(credited_secs) DESC, project",
    )?;
    let rows = stmt.query_map(params![user, from, to], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let mut out = Vec::new();
    for row in rows {
        let row: (String, i64) = row?;
        if only.is_empty() || only.contains(&row.0) {
            out.push(row);
        }
    }
    Ok(out)
}

/// Credited seconds of every user between two dates (both included).
pub fn all_secs_between(conn: &Connection, from: &str, to: &str) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT COALESCE(SUM(credited_secs), 0) FROM days WHERE date >= ?1 AND date <= ?2",
        params![from, to],
        |r| r.get(0),
    )
}

/// Every project name a user has logged time on, A to Z.
pub fn project_names(conn: &Connection, user: i64) -> rusqlite::Result<Vec<String>> {
    let mut stmt =
        conn.prepare("SELECT DISTINCT project FROM days WHERE user_id = ?1 ORDER BY project")?;
    let rows = stmt.query_map(params![user], |r| r.get(0))?;
    rows.collect()
}

/// Dates a user was active (credited time above zero), newest first.
pub fn active_dates(conn: &Connection, user: i64) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT date FROM days WHERE user_id = ?1 GROUP BY date
         HAVING SUM(credited_secs) > 0 ORDER BY date DESC",
    )?;
    let rows = stmt.query_map(params![user], |r| r.get(0))?;
    rows.collect()
}

pub struct ProgramKey {
    pub name: String,
    pub created_at: i64,
    pub revoked: bool,
}

/// Save a program key. Only its hash is stored.
pub fn create_program_key(
    conn: &Connection,
    name: &str,
    key: &str,
    now: i64,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO program_keys (name, key_hash, created_at) VALUES (?1, ?2, ?3)",
        params![name, hash_token(key), now],
    )?;
    Ok(())
}

pub fn list_program_keys(conn: &Connection) -> rusqlite::Result<Vec<ProgramKey>> {
    let mut stmt =
        conn.prepare("SELECT name, created_at, revoked FROM program_keys ORDER BY created_at, id")?;
    let rows = stmt.query_map([], |r| {
        Ok(ProgramKey {
            name: r.get(0)?,
            created_at: r.get(1)?,
            revoked: r.get::<_, i64>(2)? != 0,
        })
    })?;
    rows.collect()
}

/// Turn a key off. False when no key has that name.
pub fn revoke_program_key(conn: &Connection, name: &str) -> rusqlite::Result<bool> {
    let n = conn.execute(
        "UPDATE program_keys SET revoked = 1 WHERE name = ?1",
        params![name],
    )?;
    Ok(n > 0)
}

/// The program a live (not revoked) key belongs to.
pub fn program_for_key(conn: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT name FROM program_keys WHERE key_hash = ?1 AND revoked = 0",
        params![hash_token(key)],
        |r| r.get(0),
    )
    .optional()
}

const DAY_MS: i64 = 86_400_000;

/// Store new heartbeats and refresh the editor time of the days they touch.
/// A heartbeat already stored (same time and project) is ignored. Returns how
/// many were new.
pub fn save_heartbeats(
    conn: &mut Connection,
    user: i64,
    beats: &[Beat],
) -> rusqlite::Result<usize> {
    let tx = conn.transaction()?;
    let mut added = 0;
    let mut days = std::collections::BTreeSet::new();
    for b in beats {
        let new = tx.execute(
            "INSERT OR IGNORE INTO heartbeats (user_id, time_ms, project, category, is_write)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![user, b.time_ms, b.project, b.category, b.is_write],
        )?;
        if new == 0 {
            continue;
        }
        added += new;
        days.insert(b.time_ms.div_euclid(DAY_MS));
        // The beat before this one is now worth more, and may be on another day.
        let before: Option<i64> = tx.query_row(
            "SELECT MAX(time_ms) FROM heartbeats WHERE user_id = ?1 AND time_ms < ?2",
            params![user, b.time_ms],
            |r| r.get(0),
        )?;
        days.extend(before.map(|t| t.div_euclid(DAY_MS)));
    }
    for day in days {
        rollup_editor_day(&tx, user, day)?;
    }
    tx.commit()?;
    Ok(added)
}

/// Heartbeat rows are only needed to work out editor time, so ones older than
/// this are deleted. `editor_days` keeps the totals.
const HEARTBEAT_KEEP_SECS: i64 = 45 * 86_400;
const PRUNE_EVERY_SECS: i64 = 3_600;

/// Delete heartbeat rows older than 45 days, at most once an hour (the time of
/// the last run is kept in `settings`). Returns how many rows went.
pub fn prune_heartbeats(conn: &mut Connection, now: i64) -> rusqlite::Result<usize> {
    let tx = conn.transaction()?;
    let last = setting(&tx, "heartbeats_pruned_at")?.and_then(|v| v.parse::<i64>().ok());
    if last.is_some_and(|t| now - t < PRUNE_EVERY_SECS) {
        return Ok(0);
    }
    let gone = tx.execute(
        "DELETE FROM heartbeats WHERE time_ms < ?1",
        params![(now - HEARTBEAT_KEEP_SECS) * 1000],
    )?;
    set_setting(&tx, "heartbeats_pruned_at", &now.to_string())?;
    tx.commit()?;
    Ok(gone)
}

/// Recompute one UTC day (counted from 1970) of a user's editor time.
fn rollup_editor_day(conn: &Connection, user: i64, day: i64) -> rusqlite::Result<()> {
    let (start, end) = (day * DAY_MS, (day + 1) * DAY_MS);
    let mut stmt = conn.prepare(
        "SELECT time_ms, project FROM heartbeats
         WHERE user_id = ?1 AND time_ms >= ?2 AND time_ms < ?3 ORDER BY time_ms, project",
    )?;
    let beats = stmt
        .query_map(params![user, start, end], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<(i64, String)>>>()?;
    let next_after: Option<i64> = conn.query_row(
        "SELECT MIN(time_ms) FROM heartbeats WHERE user_id = ?1 AND time_ms >= ?2",
        params![user, end],
        |r| r.get(0),
    )?;
    let date = ember_core::utc_date(day * 86_400);
    conn.execute(
        "DELETE FROM editor_days WHERE user_id = ?1 AND date = ?2",
        params![user, date],
    )?;
    for (project, secs) in heartbeats::credit(&beats, next_after) {
        conn.execute(
            "INSERT INTO editor_days (user_id, project, date, secs) VALUES (?1, ?2, ?3, ?4)",
            params![user, project, date, secs],
        )?;
    }
    Ok(())
}

/// Editor seconds per project since a `YYYY-MM-DD` date, most time first.
pub fn editor_projects(
    conn: &Connection,
    user: i64,
    since: &str,
) -> rusqlite::Result<Vec<(String, i64)>> {
    let mut stmt = conn.prepare(
        "SELECT project, SUM(secs) FROM editor_days WHERE user_id = ?1 AND date >= ?2
         GROUP BY project ORDER BY SUM(secs) DESC, project",
    )?;
    let rows = stmt.query_map(params![user, since], |r| Ok((r.get(0)?, r.get(1)?)))?;
    rows.collect()
}

/// Editor seconds on one UTC date, all projects.
pub fn editor_on(conn: &Connection, user: i64, date: &str) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT COALESCE(SUM(secs), 0) FROM editor_days WHERE user_id = ?1 AND date = ?2",
        params![user, date],
        |r| r.get(0),
    )
}

/// A user's totals per day for one project, oldest first.
pub fn project_daily(
    conn: &Connection,
    user: i64,
    project: &str,
    since: &str,
) -> rusqlite::Result<Vec<DayTotal>> {
    let mut stmt = conn.prepare(
        "SELECT date, credited_secs, agent_alone_secs FROM days
         WHERE user_id = ?1 AND project = ?2 AND date >= ?3 ORDER BY date",
    )?;
    let rows = stmt.query_map(params![user, project, since], |r| {
        Ok(DayTotal {
            date: r.get(0)?,
            credited_secs: r.get(1)?,
            agent_alone_secs: r.get(2)?,
        })
    })?;
    rows.collect()
}

/// Everything ever credited to one project, or `None` if the project is
/// unknown (no synced days, receipts or linked repo).
pub fn project_total(conn: &Connection, user: i64, project: &str) -> rusqlite::Result<Option<i64>> {
    let known: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM days WHERE user_id = ?1 AND project = ?2)
             OR EXISTS (SELECT 1 FROM submissions WHERE user_id = ?1 AND project = ?2)
             OR EXISTS (SELECT 1 FROM project_repos WHERE user_id = ?1 AND project = ?2)",
        params![user, project],
        |r| r.get(0),
    )?;
    if !known {
        return Ok(None);
    }
    conn.query_row(
        "SELECT COALESCE(SUM(credited_secs), 0) FROM days WHERE user_id = ?1 AND project = ?2",
        params![user, project],
        |r| r.get(0),
    )
    .map(Some)
}

/// One receipt submitted for a project.
pub struct ProjectReceipt {
    pub id: String,
    pub created_at: i64,
    pub claimed_secs: i64,
    pub verified_secs: i64,
    pub review: String,
}

/// Receipts for one project, newest first.
pub fn project_receipts(
    conn: &Connection,
    user: i64,
    project: &str,
) -> rusqlite::Result<Vec<ProjectReceipt>> {
    let mut stmt = conn.prepare(
        "SELECT id, created_at, claimed_secs, verified_secs, review FROM submissions
         WHERE user_id = ?1 AND project = ?2 ORDER BY created_at DESC, id LIMIT 50",
    )?;
    let rows = stmt.query_map(params![user, project], |r| {
        Ok(ProjectReceipt {
            id: r.get(0)?,
            created_at: r.get(1)?,
            claimed_secs: r.get(2)?,
            verified_secs: r.get(3)?,
            review: r.get(4)?,
        })
    })?;
    rows.collect()
}

/// Link a project to a GitHub repo, replacing any earlier link.
pub fn set_repo(conn: &Connection, user: i64, project: &str, url: &str) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO project_repos (user_id, project, repo_url) VALUES (?1, ?2, ?3)
         ON CONFLICT (user_id, project) DO UPDATE SET repo_url = excluded.repo_url",
        params![user, project, url],
    )?;
    Ok(())
}

pub fn repo_for(conn: &Connection, user: i64, project: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT repo_url FROM project_repos WHERE user_id = ?1 AND project = ?2",
        params![user, project],
        |r| r.get(0),
    )
    .optional()
}

#[cfg(test)]
mod index_tests {
    #[test]
    fn syncs_lookup_uses_the_index() {
        let conn = super::open(":memory:").unwrap();
        let plan: String = conn
            .query_row(
                "EXPLAIN QUERY PLAN SELECT MAX(ledger_entries) FROM syncs WHERE user_id = 1",
                [],
                |r| r.get(3),
            )
            .unwrap();
        assert!(plan.contains("syncs_user"), "{plan}");
    }
}

#[cfg(test)]
mod prune_tests {
    use super::*;

    fn heartbeat_count(conn: &Connection) -> i64 {
        conn.query_row("SELECT COUNT(*) FROM heartbeats", [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn prunes_after_45_days_at_most_once_an_hour() {
        let mut conn = open(":memory:").unwrap();
        create_user(&conn, "luke", "tok", 0).unwrap();
        let now = 100 * 86_400;
        let add = |conn: &Connection, age_days: i64, project: &str| {
            conn.execute(
                "INSERT INTO heartbeats VALUES (1, ?1, ?2, 'coding', 0)",
                params![(now - age_days * 86_400) * 1000, project],
            )
            .unwrap();
        };
        add(&conn, 46, "old");
        add(&conn, 44, "recent");
        conn.execute(
            "INSERT INTO editor_days VALUES (1, 'old', '2020-01-01', 600)",
            [],
        )
        .unwrap();

        assert_eq!(prune_heartbeats(&mut conn, now).unwrap(), 1);
        assert_eq!(heartbeat_count(&conn), 1);

        // Another old row, ten minutes later: too soon, nothing is deleted.
        add(&conn, 50, "older");
        assert_eq!(prune_heartbeats(&mut conn, now + 600).unwrap(), 0);
        assert_eq!(heartbeat_count(&conn), 2);
        // An hour after the first run it goes.
        assert_eq!(prune_heartbeats(&mut conn, now + 3_600).unwrap(), 1);
        assert_eq!(heartbeat_count(&conn), 1);

        let kept: i64 = conn
            .query_row("SELECT SUM(secs) FROM editor_days", [], |r| r.get(0))
            .unwrap();
        assert_eq!(kept, 600, "rolled-up editor time stays");
    }

    fn count(conn: &Connection, sql: &str) -> i64 {
        conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    /// Two accounts, each with a row in every table that has a user_id.
    fn two_accounts() -> Connection {
        let mut conn = open(":memory:").unwrap();
        for (id, name) in [(1, "luke"), (2, "sam")] {
            conn.execute(
                "INSERT INTO users (id, username, token_hash, created_at, hc_id)
                 VALUES (?1, ?2, ?3, 100, ?4)",
                params![id, name, format!("hash-{name}"), format!("ident!{name}")],
            )
            .unwrap();
            conn.execute_batch(&format!(
                "INSERT INTO days VALUES ({id}, 'p', '2026-12-01', 60, 0, 0, 1, 0);
                 INSERT INTO syncs VALUES ({id}, 200, 5, 'head{id}');
                 INSERT INTO private_projects VALUES ({id}, 'secret');
                 INSERT INTO submissions (id, user_id, project, created_at, claimed_secs, receipt, review)
                   VALUES ('sub{id}', {id}, 'p', 300, 60, '{{\"a\":1}}', '{{\"flags\":[]}}');
                 INSERT INTO project_repos VALUES ({id}, 'p', 'https://github.com/x/y');
                 INSERT INTO heartbeats VALUES ({id}, 1000, 'p', 'coding', 1);
                 INSERT INTO editor_days VALUES ({id}, 'p', '2026-12-01', 30);"
            ))
            .unwrap();
        }
        let _ = &mut conn;
        conn
    }

    #[test]
    fn export_holds_everything_but_token_hashes() {
        let conn = two_accounts();
        let v = export_account(&conn, 1).unwrap();
        assert_eq!(v["account"]["username"], "luke");
        assert_eq!(v["days"].as_array().unwrap().len(), 1);
        assert_eq!(v["syncs"][0]["ledger_head"], "head1");
        assert_eq!(v["submissions"][0]["receipt"]["a"], 1);
        assert_eq!(v["heartbeats"][0]["time_ms"], 1000);
        assert_eq!(v["editor_days"][0]["secs"], 30);
        assert_eq!(v["private_projects"][0], "secret");
        assert_eq!(v["project_repos"][0]["repo_url"], "https://github.com/x/y");
        let text = v.to_string();
        assert!(!text.contains("hash-luke") && !text.contains("token"));
        assert!(
            !text.contains("sam") && !text.contains("sub2"),
            "only this account"
        );
    }

    #[test]
    fn delete_removes_every_row_of_one_account_only() {
        let mut conn = two_accounts();
        let gone = delete_account(&mut conn, 1).unwrap();
        assert_eq!(gone, 8);
        let tables: Vec<String> = conn
            .prepare(
                "SELECT m.name FROM sqlite_master m WHERE m.type = 'table'
                 AND EXISTS (SELECT 1 FROM pragma_table_info(m.name) WHERE name = 'user_id')",
            )
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(tables.len(), 7, "{tables:?}");
        for t in &tables {
            let mine = count(
                &conn,
                &format!("SELECT COUNT(*) FROM {t} WHERE user_id = 1"),
            );
            let theirs = count(
                &conn,
                &format!("SELECT COUNT(*) FROM {t} WHERE user_id = 2"),
            );
            assert_eq!((mine, theirs), (0, 1), "{t}");
        }
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM users WHERE id = 1"), 0);
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM users WHERE id = 2"), 1);
    }

    #[test]
    fn delete_scrubs_the_admin_log_down_to_the_user_id() {
        let mut conn = two_accounts();
        // The moderation tools may not have run yet: no table, no problem.
        delete_account(&mut conn, 2).unwrap();

        let mut conn = two_accounts();
        conn.execute_batch(
            "CREATE TABLE admin_log (id INTEGER PRIMARY KEY, at INTEGER NOT NULL,
                 action TEXT NOT NULL, target TEXT NOT NULL, reason TEXT NOT NULL);
             INSERT INTO admin_log (at, action, target, reason) VALUES
                 (1, 'suspend', 'luke', 'spam from luke'),
                 (2, 'rename', 'luke -> luke2', 'asked to'),
                 (3, 'suspend', 'sam', 'cheating'),
                 (4, 'unsuspend', 'lukewarm', 'luke is not this one');",
        )
        .unwrap();
        delete_account(&mut conn, 1).unwrap();
        let rows: Vec<(String, String, String)> = conn
            .prepare("SELECT action, target, reason FROM admin_log ORDER BY id")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(rows.len(), 4, "the log rows stay, scrubbed");
        assert_eq!(
            rows[0],
            ("suspend".into(), "user 1".into(), "[removed]".into())
        );
        assert_eq!(rows[1].1, "user 1");
        // Other people's rows are untouched.
        assert_eq!(rows[2], ("suspend".into(), "sam".into(), "cheating".into()));
        // A row that only names someone else in `target` but mentions luke in the reason is scrubbed too.
        assert_eq!(rows[3].1, "user 1");
        let all = format!("{rows:?}");
        assert!(!all.contains("spam from luke"));
    }

    #[test]
    fn old_syncs_are_pruned_but_the_anchors_stay() {
        let mut conn = open(":memory:").unwrap();
        conn.execute(
            "INSERT INTO users (id, username, token_hash, created_at) VALUES (1, 'a', 'h', 0)",
            [],
        )
        .unwrap();
        let now = 1_000 * 86_400;
        let old = now - 500 * 86_400;
        // earliest (old), middle old ones, the highest-entries old one, a new one.
        for (at, entries) in [
            (old, 1),
            (old + 10, 2),
            (old + 20, 9),
            (old + 30, 3),
            (now - 10, 4),
        ] {
            conn.execute(
                "INSERT INTO syncs VALUES (1, ?1, ?2, 'h')",
                params![at, entries],
            )
            .unwrap();
        }
        assert_eq!(prune_syncs(&mut conn, now).unwrap(), 2);
        let left: Vec<i64> = conn
            .prepare("SELECT ledger_entries FROM syncs ORDER BY rowid")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(left, vec![1, 9, 4]);
        // Max entries still answers the "logs only grow" question.
        assert_eq!(last_ledger_entries(&conn, 1).unwrap(), 9);
        // Not again within the hour.
        conn.execute("INSERT INTO syncs VALUES (1, ?1, 1, 'h')", params![old])
            .unwrap();
        assert_eq!(prune_syncs(&mut conn, now + 60).unwrap(), 0);
        assert_eq!(prune_syncs(&mut conn, now + 3_600).unwrap(), 1);
    }
}
