//! Storage: one SQLite file. Small on purpose; the server only ever sees
//! per-project, per-day totals.

use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};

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
         CREATE TABLE IF NOT EXISTS audit_log (
             seq     INTEGER PRIMARY KEY,
             at      INTEGER NOT NULL,
             actor   TEXT NOT NULL,
             action  TEXT NOT NULL,
             subject TEXT NOT NULL,
             detail  TEXT NOT NULL,
             prev    TEXT NOT NULL,
             hash    TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS submissions (
             id          TEXT PRIMARY KEY,
             user_id     INTEGER NOT NULL REFERENCES users(id),
             project     TEXT NOT NULL,
             created_at  INTEGER NOT NULL,
             claimed_secs INTEGER NOT NULL,
             receipt     TEXT NOT NULL,
             review      TEXT NOT NULL
         );",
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
    if !has_hc {
        conn.execute_batch(
            "ALTER TABLE users ADD COLUMN hc_id TEXT;
             CREATE UNIQUE INDEX IF NOT EXISTS users_hc_id ON users(hc_id);",
        )?;
    }
    Ok(conn)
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
    tx.execute(
        "INSERT INTO syncs (user_id, at, ledger_entries, ledger_head) VALUES (?1, ?2, ?3, ?4)",
        params![user, now, entries, head],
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
}

pub fn save_submission(conn: &Connection, s: &NewSubmission, now: i64) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO submissions (id, user_id, project, created_at, claimed_secs, receipt, review,
                                  win_from, win_to, verified_secs)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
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
            s.verified_secs
        ],
    )?;
    Ok(())
}

pub fn submission(conn: &Connection, id: &str) -> rusqlite::Result<Option<Submission>> {
    conn.query_row(
        "SELECT u.username, s.project, s.created_at, s.receipt, s.review
         FROM submissions s JOIN users u ON u.id = s.user_id WHERE s.id = ?1",
        params![id],
        |r| {
            Ok(Submission {
                username: r.get(0)?,
                project: r.get(1)?,
                created_at: r.get(2)?,
                receipt: r.get(3)?,
                review: r.get(4)?,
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

/// When this user last synced (server clock), if ever.
pub fn last_sync_at(conn: &Connection, user: i64) -> rusqlite::Result<Option<i64>> {
    conn.query_row(
        "SELECT MAX(at) FROM syncs WHERE user_id = ?1",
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
        let (project, from, to, secs) = row?;
        let overlaps = counted
            .iter()
            .any(|(p, f, t)| *p == project && from <= *t && *f <= to);
        if !overlaps {
            total += secs;
            counted.push((project, from, to));
        }
    }
    Ok(total)
}

/// Add one entry to the hash-chained audit log. Call with the connection lock
/// held so entries never race for the same position.
pub fn audit_append(
    conn: &Connection,
    at: i64,
    actor: &str,
    action: ember_core::audit::Action,
    subject: &str,
    detail: &str,
) -> rusqlite::Result<()> {
    let last = audit_all(conn, Some(1))?.pop();
    let e = ember_core::audit::AuditEntry::next(last.as_ref(), at, actor, action, subject, detail);
    conn.execute(
        "INSERT INTO audit_log (seq, at, actor, action, subject, detail, prev, hash)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            e.seq as i64,
            e.at,
            e.actor,
            serde_json::to_value(e.action)
                .unwrap()
                .as_str()
                .unwrap_or(""),
            e.subject,
            e.detail,
            e.prev,
            e.hash
        ],
    )?;
    Ok(())
}

/// The audit log, oldest first. With `last_n`, only the final n entries.
pub fn audit_all(
    conn: &Connection,
    last_n: Option<i64>,
) -> rusqlite::Result<Vec<ember_core::audit::AuditEntry>> {
    let mut stmt = conn.prepare(
        "SELECT seq, at, actor, action, subject, detail, prev, hash FROM (
             SELECT * FROM audit_log ORDER BY seq DESC LIMIT ?1
         ) ORDER BY seq",
    )?;
    let rows = stmt.query_map(params![last_n.unwrap_or(i64::MAX)], |r| {
        let action: String = r.get(3)?;
        Ok(ember_core::audit::AuditEntry {
            seq: r.get::<_, i64>(0)? as u64,
            at: r.get(1)?,
            actor: r.get(2)?,
            action: serde_json::from_value(serde_json::Value::String(action))
                .unwrap_or(ember_core::audit::Action::Analyzed),
            subject: r.get(4)?,
            detail: r.get(5)?,
            prev: r.get(6)?,
            hash: r.get(7)?,
        })
    })?;
    rows.collect()
}

/// The newest submissions (id, account id, receipt JSON), for copy detection.
pub fn recent_receipts(
    conn: &Connection,
    limit: i64,
) -> rusqlite::Result<Vec<(String, i64, String)>> {
    let mut stmt = conn.prepare(
        "SELECT id, user_id, receipt FROM submissions ORDER BY created_at DESC LIMIT ?1",
    )?;
    let rows = stmt.query_map(params![limit], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    rows.collect()
}
