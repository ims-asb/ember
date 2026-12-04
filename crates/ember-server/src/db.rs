// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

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
         -- Which account presented which log hashes (a synced head, or the entries
         -- of a submitted receipt; `source` is the submission id, or '' for a
         -- sync). The same hash under two accounts means a copied log.
         CREATE TABLE IF NOT EXISTS chain_claims (
             hash     TEXT NOT NULL,
             user_id  INTEGER NOT NULL REFERENCES users(id),
             source   TEXT NOT NULL,
             PRIMARY KEY (hash, user_id, source)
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
         CREATE TABLE IF NOT EXISTS programs (
             slug            TEXT PRIMARY KEY,
             name            TEXT NOT NULL,
             weekly_cap_secs INTEGER,
             created_at      INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS crews (
             id         INTEGER PRIMARY KEY,
             program    TEXT NOT NULL REFERENCES programs(slug),
             name       TEXT NOT NULL,
             team       TEXT NOT NULL,
             created_at INTEGER NOT NULL,
             UNIQUE (program, name)
         );
         CREATE TABLE IF NOT EXISTS crew_members (
             crew_id  INTEGER NOT NULL REFERENCES crews(id),
             user_id  INTEGER NOT NULL REFERENCES users(id),
             project  TEXT,
             added_at INTEGER NOT NULL,
             PRIMARY KEY (crew_id, user_id)
         );
         -- Every reviewer decision, never changed or deleted. The newest row for
         -- a submission is the one that counts.
         CREATE TABLE IF NOT EXISTS approvals (
             id              INTEGER PRIMARY KEY,
             program         TEXT NOT NULL,
             submission_id   TEXT NOT NULL,
             user_id         INTEGER NOT NULL,
             week            TEXT NOT NULL,
             decision        TEXT NOT NULL,
             approved_secs   INTEGER NOT NULL,
             verified_secs   INTEGER NOT NULL,
             override_reason TEXT,
             note            TEXT NOT NULL,
             reviewer        TEXT NOT NULL,
             at              INTEGER NOT NULL
         );
         -- Hours Ember can't see (hardware), entered by a reviewer with evidence.
         CREATE TABLE IF NOT EXISTS manual_hours (
             id           INTEGER PRIMARY KEY,
             program      TEXT NOT NULL,
             user_id      INTEGER NOT NULL,
             week         TEXT NOT NULL,
             secs         INTEGER NOT NULL,
             evidence_url TEXT NOT NULL,
             note         TEXT NOT NULL,
             reviewer     TEXT NOT NULL,
             at           INTEGER NOT NULL,
             voided_at    INTEGER
         );
         -- Reviewer web sign-ins. Only the hash of the cookie's session id is kept.
         CREATE TABLE IF NOT EXISTS program_sessions (
             id_hash    TEXT PRIMARY KEY,
             program    TEXT NOT NULL,
             reviewer   TEXT NOT NULL,
             csrf       TEXT NOT NULL,
             key_hash   TEXT NOT NULL,
             expires_at INTEGER NOT NULL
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
         -- Every action an operator takes with `ember-server users ...`.
         CREATE TABLE IF NOT EXISTS admin_log (
             id      INTEGER PRIMARY KEY,
             at      INTEGER NOT NULL,
             action  TEXT NOT NULL,
             target  TEXT NOT NULL,
             reason  TEXT NOT NULL
         );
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
         -- Credited stretches of time (start, end, project, tool, kind). Times
         -- and names only. A sync replaces the ones inside its window.
         CREATE TABLE IF NOT EXISTS blocks (
             user_id  INTEGER NOT NULL REFERENCES users(id),
             project  TEXT NOT NULL,
             start_ts INTEGER NOT NULL,
             end_ts   INTEGER NOT NULL,
             kind     TEXT NOT NULL,
             tool     TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS blocks_user_start ON blocks(user_id, start_ts);
         CREATE TABLE IF NOT EXISTS editor_days (
             user_id  INTEGER NOT NULL REFERENCES users(id),
             project  TEXT NOT NULL,
             date     TEXT NOT NULL,
             secs     INTEGER NOT NULL,
             PRIMARY KEY (user_id, project, date)
         );",
    )?;
    conn.execute_batch(crate::leaderboard::SCHEMA)?;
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
    let has_program: bool = conn
        .prepare("SELECT 1 FROM pragma_table_info('program_keys') WHERE name = 'program_slug'")?
        .exists([])?;
    if !has_program {
        // The program a key belongs to (older keys only read hours and have none).
        conn.execute_batch("ALTER TABLE program_keys ADD COLUMN program_slug TEXT;")?;
    }
    let has_suspended: bool = conn
        .prepare("SELECT 1 FROM pragma_table_info('users') WHERE name = 'suspended_at'")?
        .exists([])?;
    if !has_suspended {
        // Set (to the time) while an account is suspended. Nothing is deleted.
        conn.execute_batch(
            "ALTER TABLE users ADD COLUMN suspended_at INTEGER;
             ALTER TABLE users ADD COLUMN suspend_reason TEXT;",
        )?;
    }
    let has_offset: bool = conn
        .prepare("SELECT 1 FROM pragma_table_info('users') WHERE name = 'utc_offset_minutes'")?
        .exists([])?;
    if !has_offset {
        // Minutes east of UTC, from the CLI's last sync. 0 (UTC) until one is sent.
        conn.execute_batch(
            "ALTER TABLE users ADD COLUMN utc_offset_minutes INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    if !has_hc {
        conn.execute_batch(
            "ALTER TABLE users ADD COLUMN hc_id TEXT;
             CREATE UNIQUE INDEX IF NOT EXISTS users_hc_id ON users(hc_id);",
        )?;
    }
    // The Slack id Hack Club reports at sign-in. Only program-key routes show it.
    let has_slack: bool = conn
        .prepare("SELECT 1 FROM pragma_table_info('users') WHERE name = 'slack_id'")?
        .exists([])?;
    if !has_slack {
        conn.execute_batch(
            "ALTER TABLE users ADD COLUMN slack_id TEXT;
             CREATE INDEX IF NOT EXISTS users_slack_id ON users(slack_id);",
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

/// The time zone a sync reports: minutes east of UTC, and where the window of
/// days it sends begins (unix seconds).
pub struct Zone {
    pub offset_minutes: i32,
    pub window_from: Option<i64>,
}

/// The user's UTC offset in minutes (0 until a sync has sent one).
pub fn user_offset(conn: &Connection, user: i64) -> rusqlite::Result<i32> {
    conn.query_row(
        "SELECT utc_offset_minutes FROM users WHERE id = ?1",
        params![user],
        |r| r.get(0),
    )
}

/// Dates from this one on are about to be replaced by a sync that changes the
/// user's offset (see `save_sync`). `None` when it doesn't.
pub fn reset_from(
    conn: &Connection,
    user: i64,
    zone: Option<&Zone>,
) -> rusqlite::Result<Option<String>> {
    let Some(z) = zone else { return Ok(None) };
    if user_offset(conn, user)? == z.offset_minutes {
        return Ok(None);
    }
    Ok(z.window_from.map(ember_core::utc_date))
}

// One transaction saves everything a sync carries, so it takes it all.
#[allow(clippy::too_many_arguments)]
pub fn save_sync(
    conn: &mut Connection,
    user: i64,
    rows: &[DayRow],
    entries: i64,
    head: &str,
    now: i64,
    zone: Option<&Zone>,
    blocks: Option<(i64, &[crate::blocks::Checked])>,
) -> rusqlite::Result<()> {
    // Days are cut at the user's midnight, so a new offset moves the day lines.
    // Rows already stored from the sync's window were cut the old way and would
    // count the same time again, so they go; the sync carries the whole window.
    let reset = reset_from(conn, user, zone)?;
    let tx = conn.transaction()?;
    if let Some(z) = zone {
        if let Some(from) = &reset {
            tx.execute(
                "DELETE FROM days WHERE user_id = ?1 AND date >= ?2",
                params![user, from],
            )?;
        }
        tx.execute(
            "UPDATE users SET utc_offset_minutes = ?1 WHERE id = ?2",
            params![z.offset_minutes, user],
        )?;
    }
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
    // Same transaction as the days: both are saved, or neither.
    if let Some((from, list)) = blocks {
        crate::blocks::replace_in(&tx, user, from, list)?;
    }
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
#[derive(Clone)]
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
    slack_id: Option<&str>,
    token: &str,
    now: i64,
) -> rusqlite::Result<i64> {
    conn.execute(
        "INSERT INTO users (username, token_hash, created_at, hc_id, slack_id)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![username, hash_token(token), now, hc_id, slack_id],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Remember the Slack id Hack Club reported. A missing one never erases a stored one.
pub fn set_slack_id(conn: &Connection, user: i64, slack_id: Option<&str>) -> rusqlite::Result<()> {
    if let Some(id) = slack_id {
        conn.execute(
            "UPDATE users SET slack_id = ?1 WHERE id = ?2",
            params![id, user],
        )?;
    }
    Ok(())
}

/// The Hack Club identity id and Slack id behind an account (either may be unknown).
pub fn identity_of(
    conn: &Connection,
    user: i64,
) -> rusqlite::Result<(Option<String>, Option<String>)> {
    conn.query_row(
        "SELECT hc_id, slack_id FROM users WHERE id = ?1",
        params![user],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
}

/// Find an account the way Hackatime's `lookup_by_identifier` does: by username,
/// Slack id, Hack Club id or numeric id (in that order).
pub fn user_by_identifier(
    conn: &Connection,
    ident: &str,
) -> rusqlite::Result<Option<(i64, String)>> {
    if ident.is_empty() {
        return Ok(None);
    }
    let one = |sql: &str, p: &str| {
        conn.query_row(sql, params![p], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()
    };
    if let Some(found) = one(
        "SELECT id, username FROM users WHERE username = ?1",
        &ident.to_lowercase(),
    )? {
        return Ok(Some(found));
    }
    for column in ["slack_id", "hc_id"] {
        let sql = format!("SELECT id, username FROM users WHERE {column} = ?1");
        if let Some(found) = one(&sql, ident)? {
            return Ok(Some(found));
        }
    }
    match ident.parse::<i64>() {
        Ok(id) => conn
            .query_row(
                "SELECT id, username FROM users WHERE id = ?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional(),
        Err(_) => Ok(None),
    }
}

/// The account with this Slack id, if any.
pub fn user_for_slack(
    conn: &Connection,
    slack_id: &str,
) -> rusqlite::Result<Option<(i64, String)>> {
    conn.query_row(
        "SELECT id, username FROM users WHERE slack_id = ?1",
        params![slack_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
}

/// Credited seconds per day and project between two dates (both included):
/// `(date, project, secs)`, oldest day first. `only` filters like `project_secs_between`.
pub fn project_day_secs(
    conn: &Connection,
    user: i64,
    from: &str,
    to: &str,
    only: &[String],
) -> rusqlite::Result<Vec<(String, String, i64)>> {
    let mut stmt = conn.prepare(
        "SELECT date, project, credited_secs FROM days
         WHERE user_id = ?1 AND date >= ?2 AND date <= ?3 ORDER BY date, project",
    )?;
    let rows = stmt.query_map(params![user, from, to], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let row: (String, String, i64) = row?;
        if only.is_empty() || only.contains(&row.1) {
            out.push(row);
        }
    }
    Ok(out)
}

/// What each of a user's receipts looked like: (verified seconds, stored review JSON).
pub fn receipt_reviews(conn: &Connection, user: i64) -> rusqlite::Result<Vec<(i64, String)>> {
    let mut stmt =
        conn.prepare("SELECT verified_secs, review FROM submissions WHERE user_id = ?1")?;
    let rows = stmt.query_map(params![user], |r| Ok((r.get(0)?, r.get(1)?)))?;
    rows.collect()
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
/// Suspended accounts are left out.
pub fn all_secs_between(conn: &Connection, from: &str, to: &str) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT COALESCE(SUM(d.credited_secs), 0) FROM days d
         JOIN users u ON u.id = d.user_id
         WHERE u.suspended_at IS NULL AND d.date >= ?1 AND d.date <= ?2",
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

/// Editor seconds between two times (unix milliseconds), worked out from the
/// heartbeats themselves, so a day can start at the user's midnight. Only as
/// far back as heartbeats are kept.
pub fn editor_between(
    conn: &Connection,
    user: i64,
    start_ms: i64,
    end_ms: i64,
) -> rusqlite::Result<i64> {
    let mut stmt = conn.prepare(
        "SELECT time_ms, project FROM heartbeats
         WHERE user_id = ?1 AND time_ms >= ?2 AND time_ms < ?3 ORDER BY time_ms, project",
    )?;
    let beats = stmt
        .query_map(params![user, start_ms, end_ms], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?
        .collect::<rusqlite::Result<Vec<(i64, String)>>>()?;
    let next_after: Option<i64> = conn.query_row(
        "SELECT MIN(time_ms) FROM heartbeats WHERE user_id = ?1 AND time_ms >= ?2",
        params![user, end_ms],
        |r| r.get(0),
    )?;
    Ok(heartbeats::credit(&beats, next_after).values().sum())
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

// ---- moderation ------------------------------------------------------------------------------

/// Whether an operator has suspended this account.
pub fn is_suspended(conn: &Connection, user: i64) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT suspended_at IS NOT NULL FROM users WHERE id = ?1",
        params![user],
        |r| r.get(0),
    )
}

/// Suspend (`Some((time, reason))`) or unsuspend (`None`) an account.
pub fn set_suspended(
    conn: &Connection,
    user: i64,
    state: Option<(i64, &str)>,
) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE users SET suspended_at = ?1, suspend_reason = ?2 WHERE id = ?3",
        params![state.map(|s| s.0), state.map(|s| s.1), user],
    )?;
    Ok(())
}

pub fn rename_user(conn: &Connection, user: i64, new_name: &str) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE users SET username = ?1 WHERE id = ?2",
        params![new_name, user],
    )?;
    Ok(())
}

pub fn log_admin(
    conn: &Connection,
    at: i64,
    action: &str,
    target: &str,
    reason: &str,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO admin_log (at, action, target, reason) VALUES (?1, ?2, ?3, ?4)",
        params![at, action, target, reason],
    )?;
    Ok(())
}

pub struct AdminLogRow {
    pub at: i64,
    pub action: String,
    pub target: String,
    pub reason: String,
}

/// The newest `limit` log rows, newest first.
pub fn admin_log(conn: &Connection, limit: i64) -> rusqlite::Result<Vec<AdminLogRow>> {
    let mut stmt =
        conn.prepare("SELECT at, action, target, reason FROM admin_log ORDER BY id DESC LIMIT ?1")?;
    let rows = stmt.query_map(params![limit], |r| {
        Ok(AdminLogRow {
            at: r.get(0)?,
            action: r.get(1)?,
            target: r.get(2)?,
            reason: r.get(3)?,
        })
    })?;
    rows.collect()
}

pub struct UserRow {
    pub username: String,
    pub has_hc: bool,
    pub created_at: i64,
    pub last_sync_at: Option<i64>,
    pub credited_secs: i64,
    pub suspended: bool,
    pub suspend_reason: Option<String>,
}

/// Accounts, newest first. `limit` keeps only the most recent ones.
pub fn list_users(conn: &Connection, limit: Option<i64>) -> rusqlite::Result<Vec<UserRow>> {
    let mut stmt = conn.prepare(
        "SELECT u.username, u.hc_id IS NOT NULL, u.created_at,
                COALESCE(u.last_sync_at, (SELECT MAX(at) FROM syncs WHERE user_id = u.id)),
                COALESCE((SELECT SUM(credited_secs) FROM days WHERE user_id = u.id), 0),
                u.suspended_at IS NOT NULL, u.suspend_reason
         FROM users u ORDER BY u.created_at DESC, u.id DESC LIMIT ?1",
    )?;
    let rows = stmt.query_map(params![limit.unwrap_or(-1)], |r| {
        Ok(UserRow {
            username: r.get(0)?,
            has_hc: r.get(1)?,
            created_at: r.get(2)?,
            last_sync_at: r.get(3)?,
            credited_secs: r.get(4)?,
            suspended: r.get(5)?,
            suspend_reason: r.get(6)?,
        })
    })?;
    rows.collect()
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
}

/// Note that `user` presented these log hashes.
pub fn record_claims(
    conn: &Connection,
    user: i64,
    source: &str,
    hashes: &[String],
) -> rusqlite::Result<()> {
    let mut stmt = conn.prepare_cached(
        "INSERT OR IGNORE INTO chain_claims (hash, user_id, source) VALUES (?1, ?2, ?3)",
    )?;
    for h in hashes {
        stmt.execute(params![h, user, source])?;
    }
    Ok(())
}

/// Other accounts that presented any of these hashes: (account, source),
/// where source is a submission id or '' for a synced head.
pub fn claim_conflicts(
    conn: &Connection,
    user: i64,
    hashes: &[String],
) -> rusqlite::Result<Vec<(i64, String)>> {
    let mut stmt = conn.prepare_cached(
        "SELECT DISTINCT user_id, source FROM chain_claims WHERE hash = ?1 AND user_id != ?2",
    )?;
    let mut found = std::collections::BTreeSet::new();
    for h in hashes {
        let rows = stmt.query_map(params![h, user], |r| Ok((r.get(0)?, r.get(1)?)))?;
        for row in rows {
            found.insert(row?);
        }
    }
    Ok(found.into_iter().collect())
}

/// Add a flag to an earlier submission's review and take its hours out of
/// verified time.
pub fn flag_submission(conn: &Connection, id: &str, flag: &str) -> rusqlite::Result<()> {
    let Some(text): Option<String> = conn
        .query_row(
            "SELECT review FROM submissions WHERE id = ?1",
            params![id],
            |r| r.get(0),
        )
        .optional()?
    else {
        return Ok(());
    };
    let mut review: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
    if let Some(flags) = review["review"]["flags"].as_array_mut() {
        if !flags.iter().any(|f| f == flag) {
            flags.push(flag.into());
        }
    }
    conn.execute(
        "UPDATE submissions SET review = ?1, verified_secs = 0 WHERE id = ?2",
        params![review.to_string(), id],
    )?;
    Ok(())
}

/// Where this account's sync of `head` came in the order claims were made
/// (across all accounts), so two syncs in the same second still have an order.
pub fn sync_claim_order(conn: &Connection, user: i64, head: &str) -> rusqlite::Result<Option<i64>> {
    conn.query_row(
        "SELECT MIN(rowid) FROM chain_claims WHERE user_id = ?1 AND hash = ?2 AND source = ''",
        params![user, head],
        |r| r.get(0),
    )
}
