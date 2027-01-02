// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Storage: one SQLite file. Small on purpose; the server only ever sees
//! per-project, per-day totals.

use std::collections::HashSet;
use std::sync::{Mutex, MutexGuard};

use rusqlite::config::DbConfig;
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
    // Plans never depend on bound values. Without this SQLite plans a cached
    // statement again each time its values change, which costs more than
    // running it.
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_QPSG, true)?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA foreign_keys = ON;
         CREATE TABLE IF NOT EXISTS users (
             id          INTEGER PRIMARY KEY AUTOINCREMENT,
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
         -- Log hashes from receipts a program approved, kept when their account
         -- is deleted so signing up again can't get the same hours approved
         -- twice. No account id, name, project or time.
         CREATE TABLE IF NOT EXISTS paid_entries (hash TEXT PRIMARY KEY) WITHOUT ROWID;
         -- Each computer an account syncs from, by the random id its CLI made.
         -- Ids are shown only to the account's owner, never on public pages.
         CREATE TABLE IF NOT EXISTS devices (
             user_id    INTEGER NOT NULL REFERENCES users(id),
             device     TEXT NOT NULL,
             first_seen INTEGER NOT NULL,
             last_seen  INTEGER NOT NULL,
             PRIMARY KEY (user_id, device)
         );
         -- What each device's last sync said for a project and date. `days`
         -- holds the sum over devices, so every page reads one number.
         CREATE TABLE IF NOT EXISTS device_days (
             user_id          INTEGER NOT NULL REFERENCES users(id),
             device           TEXT NOT NULL,
             project          TEXT NOT NULL,
             date             TEXT NOT NULL,
             credited_secs    INTEGER NOT NULL,
             inferred_secs    INTEGER NOT NULL,
             agent_alone_secs INTEGER NOT NULL,
             prompts          INTEGER NOT NULL,
             generic_prompts  INTEGER NOT NULL,
             PRIMARY KEY (user_id, device, project, date)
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
         );
         -- Totals another tracker reports about itself (Hackatime). Kept apart
         -- from every Ember total: nothing here is checked by the server.
         CREATE TABLE IF NOT EXISTS external_days (
             user_id  INTEGER NOT NULL REFERENCES users(id),
             source   TEXT    NOT NULL,
             date     TEXT    NOT NULL,
             project  TEXT    NOT NULL,
             secs     INTEGER NOT NULL,
             received INTEGER NOT NULL,
             PRIMARY KEY (user_id, source, date, project)
         );
         CREATE TABLE IF NOT EXISTS external_accounts (
             user_id  INTEGER NOT NULL REFERENCES users(id),
             source   TEXT    NOT NULL,
             account  TEXT    NOT NULL,
             PRIMARY KEY (user_id, source)
         );",
    )?;
    conn.execute_batch(crate::leaderboard::SCHEMA)?;
    conn.execute_batch(crate::program_board::SCHEMA)?;
    conn.execute_batch(crate::hackatime::SCHEMA)?;
    conn.execute_batch(crate::hackatime_send::SCHEMA)?;
    let has_names: bool = conn
        .prepare("SELECT 1 FROM pragma_table_info('hackatime_links') WHERE name = 'names'")?
        .exists([])?;
    if !has_names {
        // Everyone from before this was told the names would show.
        conn.execute_batch(
            "ALTER TABLE hackatime_links ADD COLUMN names INTEGER NOT NULL DEFAULT 1;",
        )?;
    }
    // Every sync reads this user's highest entry count; without the index that
    // is a full scan, and a month of syncs at scale slows the server ~100x.
    conn.execute(
        "CREATE INDEX IF NOT EXISTS syncs_user ON syncs(user_id, ledger_entries)",
        [],
    )?;
    // Every profile page adds up its account's receipts.
    conn.execute(
        "CREATE INDEX IF NOT EXISTS submissions_user ON submissions(user_id)",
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
    // Per-device sync. Everything stored before it came from the one device
    // that has no id, called "default".
    let has_device: bool = conn
        .prepare("SELECT 1 FROM pragma_table_info('syncs') WHERE name = 'device'")?
        .exists([])?;
    if !has_device {
        conn.execute_batch("ALTER TABLE syncs ADD COLUMN device TEXT NOT NULL DEFAULT 'default';")?;
    }
    let blocks_have_device: bool = conn
        .prepare("SELECT 1 FROM pragma_table_info('blocks') WHERE name = 'device'")?
        .exists([])?;
    if !blocks_have_device {
        // Each computer replaces only its own blocks.
        conn.execute_batch(
            "ALTER TABLE blocks ADD COLUMN device TEXT NOT NULL DEFAULT 'default';",
        )?;
    }
    let devices_retire: bool = conn
        .prepare("SELECT 1 FROM pragma_table_info('devices') WHERE name = 'retired'")?
        .exists([])?;
    if !devices_retire {
        // A retired computer leaves the active list (and stops counting toward
        // the cap). Its rows stay, so time it already counted still counts.
        conn.execute_batch("ALTER TABLE devices ADD COLUMN retired INTEGER NOT NULL DEFAULT 0;")?;
    }
    let has_old_cut: bool = conn
        .prepare("SELECT 1 FROM pragma_table_info('devices') WHERE name = 'old_cut'")?
        .exists([])?;
    if !has_old_cut {
        // 1 while a computer's days were cut at an offset the account has left,
        // until its next sync sends them again.
        conn.execute_batch("ALTER TABLE devices ADD COLUMN old_cut INTEGER NOT NULL DEFAULT 0;")?;
    }
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS syncs_device ON syncs(user_id, device, ledger_entries);
         -- The hourly clean-ups find old rows by time. Without these they read
         -- the whole table while every other request waits.
         CREATE INDEX IF NOT EXISTS syncs_at ON syncs(at);
         CREATE INDEX IF NOT EXISTS heartbeats_time ON heartbeats(time_ms);
         INSERT INTO device_days
           SELECT user_id, 'default', project, date, credited_secs, inferred_secs,
                  agent_alone_secs, prompts, generic_prompts FROM days
           WHERE NOT EXISTS (SELECT 1 FROM device_days);
         INSERT INTO devices (user_id, device, first_seen, last_seen)
           SELECT user_id, 'default', MIN(at), MAX(at) FROM syncs
           WHERE device = 'default' GROUP BY user_id
           ON CONFLICT DO NOTHING;
         -- Older versions added that computer to every account that had synced.
         DELETE FROM devices WHERE device = 'default'
           AND NOT EXISTS (SELECT 1 FROM syncs s
                           WHERE s.user_id = devices.user_id AND s.device = 'default')
           AND NOT EXISTS (SELECT 1 FROM device_days d
                           WHERE d.user_id = devices.user_id AND d.device = 'default');",
    )?;
    let has_intervals: bool = conn
        .prepare("SELECT 1 FROM pragma_table_info('submissions') WHERE name = 'intervals'")?
        .exists([])?;
    if !has_intervals {
        // The wall-clock time each receipt's credit covers, as JSON `[[start,end],...]`,
        // so the same real time is counted once across receipts and projects.
        // `verified_intervals` is the part that counts as verified. It is NULL for
        // receipts submitted before this existed.
        conn.execute_batch(
            "ALTER TABLE submissions ADD COLUMN intervals TEXT;
             ALTER TABLE submissions ADD COLUMN verified_intervals TEXT;",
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
    users_ids_never_reused(&conn)?;
    crate::blue::init(&conn)?;
    crate::release::init(&conn)?;
    crate::review_queue::init(&conn)?;
    crate::timelapse::init(&conn)?;
    crate::program_requests::init(&conn)?;
    Ok(conn)
}

/// Databases made before `users.id` was `AUTOINCREMENT` hand a deleted
/// account's id to the next sign-up, and with it the approvals and hand-entered
/// hours that deletion keeps. Rebuild such a table once with `AUTOINCREMENT`,
/// and start new ids above every id any table still names.
fn users_ids_never_reused(conn: &Connection) -> rusqlite::Result<()> {
    let sql: String = conn.query_row(
        "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'users'",
        [],
        |r| r.get(0),
    )?;
    if sql.to_ascii_uppercase().contains("AUTOINCREMENT") {
        return Ok(());
    }
    let Some(open) = sql
        .find('(')
        .filter(|_| sql.contains("INTEGER PRIMARY KEY"))
    else {
        return Err(rusqlite::Error::InvalidQuery);
    };
    let columns = sql[open..].replacen(
        "INTEGER PRIMARY KEY",
        "INTEGER PRIMARY KEY AUTOINCREMENT",
        1,
    );
    // Every id still named anywhere, so none of them is handed out again.
    let tables: Vec<String> = conn
        .prepare(
            "SELECT m.name FROM sqlite_master m WHERE m.type = 'table'
             AND EXISTS (SELECT 1 FROM pragma_table_info(m.name) WHERE name = 'user_id')",
        )?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let mut floor: i64 =
        conn.query_row("SELECT COALESCE(MAX(id), 0) FROM users", [], |r| r.get(0))?;
    for t in &tables {
        let top: i64 = conn.query_row(
            &format!("SELECT COALESCE(MAX(user_id), 0) FROM \"{t}\""),
            [],
            |r| r.get(0),
        )?;
        floor = floor.max(top);
    }
    // Foreign keys can only be switched off outside a transaction.
    conn.execute_batch("PRAGMA foreign_keys = OFF;")?;
    let rebuilt = conn.execute_batch(&format!(
        "BEGIN;
         CREATE TABLE users_new {columns};
         INSERT INTO users_new SELECT * FROM users;
         DROP TABLE users;
         ALTER TABLE users_new RENAME TO users;
         CREATE UNIQUE INDEX IF NOT EXISTS users_hc_id ON users(hc_id);
         CREATE INDEX IF NOT EXISTS users_slack_id ON users(slack_id);
         DELETE FROM sqlite_sequence WHERE name = 'users';
         INSERT INTO sqlite_sequence (name, seq) VALUES ('users', {floor});
         COMMIT;"
    ));
    if rebuilt.is_err() {
        let _ = conn.execute_batch("ROLLBACK;");
    }
    conn.execute_batch("PRAGMA foreign_keys = ON;")?;
    rebuilt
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

/// The most entries any earlier sync from this device reported. A log only
/// ever grows, so a smaller count later means it was cut or replaced. Each
/// computer has its own log, so each is checked on its own.
pub fn last_ledger_entries(conn: &Connection, user: i64, device: &str) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT COALESCE(MAX(ledger_entries), 0) FROM syncs WHERE user_id = ?1 AND device = ?2",
        params![user, device],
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

/// Dates from this one on are about to be replaced by a sync, because the
/// user's offset changes with it or changed since this device's last one (see
/// `save_sync`). `None` when neither is so.
pub fn reset_from(
    conn: &Connection,
    user: i64,
    device: &str,
    zone: Option<&Zone>,
) -> rusqlite::Result<Option<String>> {
    let Some(z) = zone else { return Ok(None) };
    let old_cut: bool = conn
        .prepare("SELECT 1 FROM devices WHERE user_id = ?1 AND device = ?2 AND old_cut != 0")?
        .exists(params![user, device])?;
    if !old_cut && user_offset(conn, user)? == z.offset_minutes {
        return Ok(None);
    }
    // `window_from` is the client's local midnight as a UTC instant; the day
    // it starts is that instant moved into the client's offset. Taking its
    // UTC date instead lands one day early east of UTC.
    Ok(z.window_from
        .map(|w| ember_core::utc_date(w + i64::from(z.offset_minutes) * 60)))
}

// One transaction saves everything a sync carries, so it takes it all.
/// Save one device's sync. Its rows replace what that device sent before for
/// the same project and date; `days` is then the sum over devices, so a second
/// computer adds to the day instead of overwriting the first.
#[allow(clippy::too_many_arguments)]
pub fn save_sync(
    conn: &mut Connection,
    user: i64,
    device: &str,
    rows: &[DayRow],
    entries: i64,
    head: &str,
    now: i64,
    zone: Option<&Zone>,
    blocks: Option<(i64, &[crate::blocks::Checked])>,
) -> rusqlite::Result<()> {
    // Days are cut at the user's midnight, so a new offset moves the day lines.
    // This device's rows from the sync's window were cut the old way and would
    // count the same time again, so they go; the sync carries the whole window.
    // The account's other computers still have rows cut the old way: they are
    // marked, and the next sync of each does the same for its own.
    let reset = reset_from(conn, user, device, zone)?;
    let moved = match zone {
        Some(z) => user_offset(conn, user)? != z.offset_minutes,
        None => false,
    };
    let tx = conn.transaction()?;
    let mut touched: std::collections::BTreeSet<(String, String)> = Default::default();
    if let Some(z) = zone {
        if let Some(from) = &reset {
            let mut stmt = tx.prepare(
                "SELECT project, date FROM device_days
                 WHERE user_id = ?1 AND device = ?2 AND date >= ?3",
            )?;
            let old = stmt
                .query_map(params![user, device, from], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<Vec<(String, String)>>>()?;
            drop(stmt);
            touched.extend(old);
            tx.execute(
                "DELETE FROM device_days WHERE user_id = ?1 AND device = ?2 AND date >= ?3",
                params![user, device, from],
            )?;
            tx.execute(
                "UPDATE devices SET old_cut = 0 WHERE user_id = ?1 AND device = ?2",
                params![user, device],
            )?;
        }
        if moved {
            tx.execute(
                "UPDATE devices SET old_cut = 1 WHERE user_id = ?1 AND device != ?2",
                params![user, device],
            )?;
        }
        tx.execute(
            "UPDATE users SET utc_offset_minutes = ?1 WHERE id = ?2",
            params![z.offset_minutes, user],
        )?;
    }
    for r in rows {
        tx.execute(
            "INSERT INTO device_days (user_id, device, project, date, credited_secs,
                                      inferred_secs, agent_alone_secs, prompts, generic_prompts)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT (user_id, device, project, date) DO UPDATE SET
               credited_secs = excluded.credited_secs,
               inferred_secs = excluded.inferred_secs,
               agent_alone_secs = excluded.agent_alone_secs,
               prompts = excluded.prompts,
               generic_prompts = excluded.generic_prompts",
            params![
                user,
                device,
                r.project,
                r.date,
                r.credited_secs,
                r.inferred_secs,
                r.agent_alone_secs,
                r.prompts,
                r.generic_prompts
            ],
        )?;
        touched.insert((r.project.clone(), r.date.clone()));
    }
    for (project, date) in &touched {
        tx.execute(
            "DELETE FROM days WHERE user_id = ?1 AND project = ?2 AND date = ?3",
            params![user, project, date],
        )?;
        tx.execute(
            "INSERT INTO days (user_id, project, date, credited_secs, inferred_secs,
                               agent_alone_secs, prompts, generic_prompts)
             SELECT user_id, project, date, SUM(credited_secs), SUM(inferred_secs),
                    SUM(agent_alone_secs), SUM(prompts), SUM(generic_prompts)
             FROM device_days WHERE user_id = ?1 AND project = ?2 AND date = ?3
             GROUP BY user_id, project, date
             -- A row of zeros says the day was emptied (its time was moved to
             -- another project), so the project isn't listed for it.
             HAVING SUM(credited_secs) + SUM(agent_alone_secs) + SUM(prompts) > 0",
            params![user, project, date],
        )?;
    }
    tx.execute(
        "INSERT INTO devices (user_id, device, first_seen, last_seen) VALUES (?1, ?2, ?3, ?3)
         ON CONFLICT (user_id, device) DO UPDATE SET last_seen = excluded.last_seen, retired = 0",
        params![user, device, now],
    )?;
    // Only store a row when the head changed since this device's last row, so
    // the table doesn't grow every 5 minutes. The first row for a head keeps
    // its time: receipt anchoring (anchor_flags) checks entries against `at`.
    let last_head: Option<String> = tx
        .query_row(
            "SELECT ledger_head FROM syncs WHERE user_id = ?1 AND device = ?2
             ORDER BY rowid DESC LIMIT 1",
            params![user, device],
            |r| r.get(0),
        )
        .optional()?;
    if last_head.as_deref() != Some(head) {
        tx.execute(
            "INSERT INTO syncs (user_id, device, at, ledger_entries, ledger_head)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![user, device, now, entries, head],
        )?;
    }
    tx.execute(
        "UPDATE users SET last_sync_at = ?1 WHERE id = ?2",
        params![now, user],
    )?;
    // Same transaction as the days: both are saved, or neither.
    if let Some((from, list)) = blocks {
        crate::blocks::replace_in(&tx, user, device, from, list)?;
    }
    tx.commit()
}

/// How many of these rows are for a project and day this computer hasn't sent
/// before. The others replace what is stored.
pub fn new_day_rows(
    conn: &Connection,
    user: i64,
    device: &str,
    rows: &[DayRow],
) -> rusqlite::Result<usize> {
    let mut known = conn.prepare_cached(
        "SELECT 1 FROM device_days
         WHERE user_id = ?1 AND device = ?2 AND project = ?3 AND date = ?4",
    )?;
    let mut new = 0;
    for r in rows {
        if !known.exists(params![user, device, r.project, r.date])? {
            new += 1;
        }
    }
    Ok(new)
}

/// One computer an account has synced from.
#[derive(Debug, serde::Serialize, PartialEq)]
pub struct Device {
    pub device: String,
    pub first_seen: i64,
    pub last_seen: i64,
    /// Entries in that computer's log at its last sync.
    pub entries: i64,
}

/// How many computers are active (not retired) on the account.
pub fn active_devices(conn: &Connection, user: i64) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT COUNT(*) FROM devices WHERE user_id = ?1 AND retired = 0",
        params![user],
        |r| r.get(0),
    )
}

/// Whether a sync from `device` would add to the active list: it is new, or
/// it was retired and is coming back.
pub fn would_add_device(conn: &Connection, user: i64, device: &str) -> rusqlite::Result<bool> {
    let retired: Option<i64> = conn
        .query_row(
            "SELECT retired FROM devices WHERE user_id = ?1 AND device = ?2",
            params![user, device],
            |r| r.get(0),
        )
        .optional()?;
    Ok(retired.is_none_or(|r| r != 0))
}

/// What retiring a computer did.
#[derive(Debug, PartialEq)]
pub enum Retired {
    /// The full id of the computer now retired.
    Done(String),
    NoMatch,
    /// More than one active computer starts with the prefix.
    Ambiguous(usize),
}

/// Retire the one active computer whose id starts with `prefix`. Its day rows,
/// blocks and syncs stay, so what it already counted still counts.
pub fn retire_device(conn: &Connection, user: i64, prefix: &str) -> rusqlite::Result<Retired> {
    let mut stmt = conn
        .prepare("SELECT device FROM devices WHERE user_id = ?1 AND retired = 0 ORDER BY device")?;
    let all: Vec<String> = stmt
        .query_map(params![user], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    if let Some(exact) = all.iter().find(|d| d.as_str() == prefix) {
        conn.execute(
            "UPDATE devices SET retired = 1 WHERE user_id = ?1 AND device = ?2",
            params![user, exact],
        )?;
        return Ok(Retired::Done(exact.clone()));
    }
    let hits: Vec<&String> = all.iter().filter(|d| d.starts_with(prefix)).collect();
    match hits.as_slice() {
        [] => Ok(Retired::NoMatch),
        [one] => {
            conn.execute(
                "UPDATE devices SET retired = 1 WHERE user_id = ?1 AND device = ?2",
                params![user, one],
            )?;
            Ok(Retired::Done((*one).clone()))
        }
        many => Ok(Retired::Ambiguous(many.len())),
    }
}

/// This account's active computers, most recently synced first. Only for the owner.
pub fn list_devices(conn: &Connection, user: i64) -> rusqlite::Result<Vec<Device>> {
    let mut stmt = conn.prepare(
        "SELECT d.device, d.first_seen, d.last_seen,
                COALESCE((SELECT MAX(ledger_entries) FROM syncs s
                          WHERE s.user_id = d.user_id AND s.device = d.device), 0)
         FROM devices d WHERE d.user_id = ?1 AND d.retired = 0
         ORDER BY d.last_seen DESC, d.device",
    )?;
    let rows = stmt.query_map(params![user], |r| {
        Ok(Device {
            device: r.get(0)?,
            first_seen: r.get(1)?,
            last_seen: r.get(2)?,
            entries: r.get(3)?,
        })
    })?;
    rows.collect()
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

/// Every sync this user has made, from any device.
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

/// The syncs one device made. A receipt is checked against its own computer's
/// syncs: another computer's log is a different chain.
pub fn sync_heads_for(
    conn: &Connection,
    user: i64,
    device: &str,
) -> rusqlite::Result<Vec<SyncHead>> {
    let mut stmt = conn.prepare(
        "SELECT ledger_entries, ledger_head, at FROM syncs WHERE user_id = ?1 AND device = ?2",
    )?;
    let rows = stmt.query_map(params![user, device], |r| {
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
    /// Verified seconds as stored now: `flag_submission` can zero it later.
    pub verified_secs: i64,
    pub win_from: i64,
    pub win_to: i64,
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
    /// The stretches of the clock the receipt's credit covers, and the part of
    /// them that counts as verified (after leaving out time an earlier receipt
    /// already has).
    /// `None` stores nothing: a receipt in the old style (only used by tests).
    pub intervals: Option<&'a [(i64, i64)]>,
    pub verified_intervals: Option<&'a [(i64, i64)]>,
}

fn intervals_json(v: &[(i64, i64)]) -> String {
    serde_json::to_string(v).expect("pairs of numbers serialize")
}

fn parse_intervals(text: Option<String>) -> Option<Vec<(i64, i64)>> {
    serde_json::from_str(&text?).ok()
}

/// An earlier submission's project and its verified stretches of the clock.
pub type EarlierVerified = (String, Vec<(i64, i64)>);

/// The verified stretches of every earlier submission from this user, with
/// each one's project, oldest first. Receipts from before intervals were kept
/// are not included.
pub fn verified_intervals(conn: &Connection, user: i64) -> rusqlite::Result<Vec<EarlierVerified>> {
    let mut stmt = conn.prepare(
        "SELECT project, verified_intervals FROM submissions
         WHERE user_id = ?1 AND verified_intervals IS NOT NULL ORDER BY created_at, id",
    )?;
    let rows = stmt.query_map(params![user], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (project, text) = row?;
        out.push((project, parse_intervals(text).unwrap_or_default()));
    }
    Ok(out)
}

/// A submitted receipt, for `ember move`: whose time it holds, and when.
#[derive(Debug, serde::Serialize, PartialEq)]
pub struct SubmittedWindow {
    pub project: String,
    pub from: i64,
    pub to: i64,
    pub created_at: i64,
    /// The computer whose log it came from.
    pub device: String,
}

/// The window of every receipt this account submitted. Only for the owner.
pub fn submitted_windows(conn: &Connection, user: i64) -> rusqlite::Result<Vec<SubmittedWindow>> {
    let mut stmt = conn.prepare(
        "SELECT project, win_from, win_to, created_at,
                COALESCE(json_extract(receipt, '$.device'), '')
         FROM submissions WHERE user_id = ?1 ORDER BY created_at, id",
    )?;
    let rows = stmt.query_map(params![user], |r| {
        Ok(SubmittedWindow {
            project: r.get(0)?,
            from: r.get(1)?,
            to: r.get(2)?,
            created_at: r.get(3)?,
            device: r.get(4)?,
        })
    })?;
    rows.collect()
}

/// The clock time claimed on any of this user's receipts between two times,
/// held or not. Receipts from before stretches were kept give their whole span.
pub fn receipt_intervals(
    conn: &Connection,
    user: i64,
    from: i64,
    to: i64,
) -> rusqlite::Result<Vec<(i64, i64)>> {
    let mut stmt = conn.prepare(
        "SELECT intervals, first_ts, last_ts FROM submissions
         WHERE user_id = ?1 AND win_from < ?3 AND win_to > ?2",
    )?;
    let rows = stmt.query_map(params![user, from, to], |r| {
        Ok((r.get(0)?, (r.get::<_, i64>(1)?, r.get::<_, i64>(2)?)))
    })?;
    let mut all = Vec::new();
    for row in rows {
        let (text, span) = row?;
        all.extend(parse_intervals(text).unwrap_or_else(|| vec![span]));
    }
    Ok(all)
}

/// The clock time of this user's receipts that are held right now, between two
/// times. A review that can't be read counts as held.
pub fn held_intervals(
    conn: &Connection,
    user: i64,
    from: i64,
    to: i64,
) -> rusqlite::Result<Vec<(i64, i64)>> {
    let mut stmt = conn.prepare(
        "SELECT review, intervals, first_ts, last_ts FROM submissions
         WHERE user_id = ?1 AND win_from < ?3 AND win_to > ?2",
    )?;
    let rows = stmt.query_map(params![user, from, to], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get(1)?,
            (r.get::<_, i64>(2)?, r.get::<_, i64>(3)?),
        ))
    })?;
    let mut all = Vec::new();
    for row in rows {
        let (review, text, span) = row?;
        let review: serde_json::Value = serde_json::from_str(&review).unwrap_or_default();
        if review.is_null() || review_held(&review) {
            all.extend(parse_intervals(text).unwrap_or_else(|| vec![span]));
        }
    }
    Ok(all)
}

/// The clock time credited on this user's earlier receipts for projects other
/// than `project`, held or not, merged. Receipts from before stretches were
/// kept give their whole span, if they are for one of `sources`.
pub fn submitted_elsewhere(
    conn: &Connection,
    user: i64,
    project: &str,
    sources: &[String],
) -> rusqlite::Result<Vec<(i64, i64)>> {
    let mut stmt = conn.prepare(
        "SELECT project, intervals, first_ts, last_ts FROM submissions
         WHERE user_id = ?1 AND project <> ?2",
    )?;
    let rows = stmt.query_map(params![user, project], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, Option<String>>(1)?,
            (r.get::<_, i64>(2)?, r.get::<_, i64>(3)?),
        ))
    })?;
    let mut all = Vec::new();
    for row in rows {
        let (from, text, span) = row?;
        match parse_intervals(text) {
            Some(v) => all.extend(v),
            None if sources.contains(&from) => all.push(span),
            None => {}
        }
    }
    Ok(ember_core::intervals::merge(all))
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
                                  win_from, win_to, verified_secs, first_ts, last_ts,
                                  intervals, verified_intervals)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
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
            s.last_ts,
            s.intervals.map(intervals_json),
            s.verified_intervals.map(intervals_json)
        ],
    )?;
    Ok(())
}

pub fn submission(conn: &Connection, id: &str) -> rusqlite::Result<Option<Submission>> {
    conn.query_row(
        "SELECT s.user_id, u.username, s.project, s.created_at, s.receipt, s.review,
                s.verified_secs, s.win_from, s.win_to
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
                verified_secs: r.get(6)?,
                win_from: r.get(7)?,
                win_to: r.get(8)?,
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
    // Slack and Hack Club ids first: they match only as written, and a username
    // is lowercase, so an account named like someone's Slack id can't stand in
    // for them.
    for column in ["slack_id", "hc_id"] {
        let sql = format!("SELECT id, username FROM users WHERE {column} = ?1");
        if let Some(found) = one(&sql, ident)? {
            return Ok(Some(found));
        }
    }
    if let Some(found) = one(
        "SELECT id, username FROM users WHERE username = ?1",
        &ident.to_lowercase(),
    )? {
        return Ok(Some(found));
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
        "SELECT username, created_at, last_sync_at, hc_id, slack_id FROM users WHERE id = ?1",
        params![user],
        |r| {
            let hc: Option<String> = r.get(3)?;
            let slack: Option<String> = r.get(4)?;
            Ok(json!({
                "username": r.get::<_, String>(0)?,
                "created_at": r.get::<_, i64>(1)?,
                "last_sync_at": r.get::<_, Option<i64>>(2)?,
                "hack_club_id": hc,
                "slack_id": slack,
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
        "SELECT at, ledger_entries, ledger_head, device FROM syncs
         WHERE user_id = ?1 ORDER BY rowid",
        user,
        |r| {
            Ok(json!({
                "at": r.get::<_, i64>(0)?,
                "ledger_entries": r.get::<_, i64>(1)?,
                "ledger_head": r.get::<_, String>(2)?,
                "device": r.get::<_, String>(3)?,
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
            // The reviewer-side analysis is derived data, not something the
            // person gave us, and showing it would let them tune against it.
            let mut review = parse(r.get(10)?);
            if let Some(map) = review.as_object_mut() {
                map.remove("analysis");
            }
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
                "review": review,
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
    let external_days = rows(
        conn,
        "SELECT source, date, project, secs, received FROM external_days
         WHERE user_id = ?1 ORDER BY source, date, project",
        user,
        |r| {
            Ok(json!({
                "source": r.get::<_, String>(0)?,
                "date": r.get::<_, String>(1)?,
                "project": r.get::<_, String>(2)?,
                "secs": r.get::<_, i64>(3)?,
                "received": r.get::<_, i64>(4)?,
            }))
        },
    )?;
    let external_accounts = rows(
        conn,
        "SELECT source, account FROM external_accounts WHERE user_id = ?1 ORDER BY source",
        user,
        |r| {
            Ok(json!({
                "source": r.get::<_, String>(0)?,
                "account": r.get::<_, String>(1)?,
            }))
        },
    )?;
    // Without the reviewer's written reason, which can say what they looked at.
    let hold_releases = rows(
        conn,
        "SELECT program, submission_id, verified_secs, reviewer, at, action FROM hold_releases
         WHERE user_id = ?1 ORDER BY id",
        user,
        |r| {
            Ok(json!({
                "program": r.get::<_, String>(0)?,
                "submission_id": r.get::<_, String>(1)?,
                "verified_secs": r.get::<_, i64>(2)?,
                "reviewer": r.get::<_, String>(3)?,
                "at": r.get::<_, i64>(4)?,
                "action": r.get::<_, String>(5)?,
            }))
        },
    )?;
    let program_requests = match account["hack_club_id"].as_str() {
        Some(hc_id) => crate::program_requests::export(conn, hc_id)?,
        None => Vec::new(),
    };
    let mut out = json!({
        "account": account,
        "days": days,
        "syncs": syncs,
        "submissions": submissions,
        "heartbeats": heartbeats,
        "editor_days": editor_days,
        "external_days": external_days,
        "external_accounts": external_accounts,
        "private_projects": private_projects,
        "project_repos": project_repos,
        "hold_releases": hold_releases,
        "program_requests": program_requests,
        // The server stores no seals; it signs them on the fly and keeps nothing.
        "seals": [],
    });
    // Every other table with a `user_id` column goes in whole (minus that
    // column), so a table added later can't be left out of the export.
    for table in user_tables(conn)? {
        if out.get(&table).is_some() {
            continue;
        }
        let mut stmt = conn.prepare(&format!("SELECT * FROM \"{table}\" WHERE user_id = ?1"))?;
        let cols: Vec<String> = stmt.column_names().map(String::from).collect();
        let found = stmt.query_map(params![user], |r| {
            let mut row = serde_json::Map::new();
            for (i, c) in cols.iter().enumerate() {
                if c == "user_id" {
                    continue;
                }
                let v = match r.get_ref(i)? {
                    rusqlite::types::ValueRef::Null => Value::Null,
                    rusqlite::types::ValueRef::Integer(n) => json!(n),
                    rusqlite::types::ValueRef::Real(f) => json!(f),
                    rusqlite::types::ValueRef::Text(t) => {
                        Value::String(String::from_utf8_lossy(t).into_owned())
                    }
                    rusqlite::types::ValueRef::Blob(_) => Value::String("[binary]".into()),
                };
                row.insert(c.clone(), v);
            }
            Ok(Value::Object(row))
        })?;
        out[table.as_str()] = Value::Array(found.collect::<rusqlite::Result<_>>()?);
    }
    Ok(out)
}

/// Every table with a `user_id` column.
fn user_tables(conn: &Connection) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT m.name FROM sqlite_master m
         WHERE m.type = 'table' AND m.name NOT LIKE 'sqlite_%'
           AND EXISTS (SELECT 1 FROM pragma_table_info(m.name) WHERE name = 'user_id')
         ORDER BY m.name",
    )?;
    let names = stmt.query_map([], |r| r.get(0))?;
    names.collect()
}

/// Reviewer decisions and reviewer-entered hours are a program's payout
/// record, not the account's own data. They hold no username, and they stay
/// when an account is deleted so the same hours can't be approved and paid
/// twice by deleting and signing up again.
const KEPT_ON_DELETE: &[&str] = &["approvals", "manual_hours"];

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

/// Note the entries of every receipt that some program's latest decision
/// approves time for. Only the entries that counted for it: a receipt also
/// carries the hashes of other projects' entries, which nobody approved.
fn keep_paid_entries(conn: &Connection, user: i64) -> rusqlite::Result<()> {
    let mut paid = conn.prepare(
        "SELECT s.receipt FROM submissions s
         WHERE s.user_id = ?1 AND EXISTS (
             SELECT 1 FROM approvals a
             WHERE a.submission_id = s.id AND a.decision = 'approved' AND a.approved_secs > 0
               AND a.id = (SELECT MAX(b.id) FROM approvals b
                           WHERE b.program = a.program AND b.submission_id = a.submission_id))",
    )?;
    let mut keep = conn.prepare("INSERT OR IGNORE INTO paid_entries (hash) VALUES (?1)")?;
    let mut rows = paid.query(params![user])?;
    while let Some(row) = rows.next()? {
        let text: String = row.get(0)?;
        let Ok(receipt) = serde_json::from_str::<ember_core::receipt::Receipt>(&text) else {
            continue;
        };
        for (hash, _) in ember_core::receipt::counted_events(&receipt) {
            keep.execute(params![hash])?;
        }
    }
    Ok(())
}

/// Delete an account and every row tied to it, in one transaction. Tables are
/// found by their `user_id` column, so a table added later is covered too
/// (except `KEPT_ON_DELETE`). Hashes of approved log entries move to
/// `paid_entries`, which says nothing about whose they were.
/// Returns how many rows went (the user row included).
pub fn delete_account(conn: &mut Connection, user: i64) -> rusqlite::Result<usize> {
    let tx = conn.transaction()?;
    let tables = user_tables(&tx)?;
    let hc_id: Option<String> = tx.query_row(
        "SELECT hc_id FROM users WHERE id = ?1",
        params![user],
        |r| r.get(0),
    )?;
    scrub_admin_log(&tx, user)?;
    keep_paid_entries(&tx, user)?;
    let mut gone = 0;
    for table in tables {
        if KEPT_ON_DELETE.contains(&table.as_str()) {
            continue;
        }
        gone += tx.execute(
            &format!("DELETE FROM \"{table}\" WHERE user_id = ?1"),
            params![user],
        )?;
    }
    if let Some(hc_id) = hc_id {
        gone += crate::program_requests::forget(&tx, &hc_id)?;
    }
    gone += tx.execute("DELETE FROM users WHERE id = ?1", params![user])?;
    tx.commit()?;
    Ok(gone)
}

/// Raw `syncs` rows older than this are pruned (see `prune_syncs`).
const SYNC_KEEP_SECS: i64 = 400 * 86_400;

/// Old rows that are not an anchor: an earlier row and a higher one exist for
/// the same user and device. Each old row is checked on its own through an
/// index, so the cost follows the old rows, not the size of the log.
const PRUNE_SYNCS_SQL: &str = "
    DELETE FROM syncs
    WHERE at < ?1
      AND EXISTS (SELECT 1 FROM syncs e
                  WHERE e.user_id = syncs.user_id AND e.device = syncs.device
                    AND e.rowid < syncs.rowid)
      AND EXISTS (SELECT 1 FROM syncs h
                  WHERE h.user_id = syncs.user_id AND h.device = syncs.device
                    AND (h.ledger_entries, h.rowid) > (syncs.ledger_entries, syncs.rowid))";

/// Delete `syncs` rows older than 400 days, at most once an hour. Two rows
/// per user and device always stay: the earliest, and the one with the highest entry
/// count (the "logs only grow" check and receipt anchoring rely on it).
/// Receipts cover at most 90 days, so older rows can no longer witness one.
pub fn prune_syncs(conn: &mut Connection, now: i64) -> rusqlite::Result<usize> {
    let tx = conn.transaction()?;
    let last = setting(&tx, "syncs_pruned_at")?.and_then(|v| v.parse::<i64>().ok());
    if last.is_some_and(|t| now - t < PRUNE_EVERY_SECS) {
        return Ok(0);
    }
    let gone = tx.execute(PRUNE_SYNCS_SQL, params![now - SYNC_KEEP_SECS])?;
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

/// Credited seconds stored for `date` by every device, leaving out what
/// `device` itself sent for the `except` projects (the rows its sync is about
/// to replace). With `whole_device`, none of `device`'s rows count: its sync
/// replaces them all (an offset change), but other devices' rows stay.
pub fn credited_on(
    conn: &Connection,
    user: i64,
    date: &str,
    except: &[&str],
    device: &str,
    whole_device: bool,
) -> rusqlite::Result<i64> {
    let mut stmt = conn.prepare(
        "SELECT device, project, credited_secs FROM device_days WHERE user_id = ?1 AND date = ?2",
    )?;
    let rows = stmt.query_map(params![user, date], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
        ))
    })?;
    let mut total: i64 = 0;
    for row in rows {
        let (dev, project, secs) = row?;
        if !(dev == device && (whole_device || except.contains(&project.as_str()))) {
            total = total.saturating_add(secs);
        }
    }
    Ok(total)
}

/// Time backed by clean receipts: the size of the union of the verified
/// stretches of the clock across all of this user's receipts and projects, so
/// the same real hour counts once however many receipts or project names it
/// was claimed under.
pub fn verified_secs(conn: &Connection, user: i64) -> rusqlite::Result<i64> {
    verified_secs_in(conn, user, &[], 0, i64::MAX)
}

/// The same, for one project.
pub fn project_verified_secs(conn: &Connection, user: i64, project: &str) -> rusqlite::Result<i64> {
    verified_secs_in(conn, user, &[project.to_string()], 0, i64::MAX)
}

/// Like `verified_secs`, but only receipts whose whole window lies inside
/// `from..=to` (unix seconds) and, when `projects` isn't empty, only those projects.
///
/// Receipts from before intervals were kept have no clock stretches. They are
/// added by their stored seconds, and a later one for the same project whose
/// window overlaps one already counted is skipped.
pub fn verified_secs_in(
    conn: &Connection,
    user: i64,
    projects: &[String],
    from: i64,
    to: i64,
) -> rusqlite::Result<i64> {
    let mut stmt = conn.prepare(
        "SELECT project, win_from, win_to, verified_secs, verified_intervals FROM submissions
         WHERE user_id = ?1 AND verified_secs > 0 AND win_from >= ?2 AND win_to <= ?3
         ORDER BY created_at, id",
    )?;
    let rows = stmt.query_map(params![user, from, to], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, Option<String>>(4)?,
        ))
    })?;
    let mut stretches: Vec<(i64, i64)> = Vec::new();
    let mut counted: Vec<(String, i64, i64)> = Vec::new();
    let mut legacy_total = 0;
    for row in rows {
        let (project, win_from, win_to, secs, text) = row?;
        if win_from < from || win_to > to {
            continue;
        }
        if !projects.is_empty() && !projects.contains(&project) {
            continue;
        }
        match parse_intervals(text) {
            Some(v) => stretches.extend(v),
            None => {
                let overlaps = counted
                    .iter()
                    .any(|(p, f, t)| *p == project && win_from <= *t && *f <= win_to);
                if !overlaps {
                    legacy_total += secs;
                    counted.push((project, win_from, win_to));
                }
            }
        }
    }
    let union = ember_core::intervals::merge(stretches);
    Ok(legacy_total + ember_core::intervals::total(&union))
}

/// Whether this user hid the project's name on public pages. Other routes
/// that show a project name publicly should call this.
pub fn is_private(conn: &Connection, user: i64, project: &str) -> rusqlite::Result<bool> {
    conn.prepare_cached("SELECT 1 FROM private_projects WHERE user_id = ?1 AND project = ?2")?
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

/// All of a user's project names to hide, for pages that list many projects:
/// the private ones, and, until the person chooses to show them, those that
/// only Hackatime has.
pub fn private_projects(conn: &Connection, user: i64) -> rusqlite::Result<HashSet<String>> {
    let mut stmt = conn.prepare(
        "SELECT project FROM private_projects WHERE user_id = ?1
         UNION
         SELECT project FROM hackatime_spans WHERE user_id = ?1
           AND EXISTS (SELECT 1 FROM hackatime_links WHERE user_id = ?1 AND names = 0)
           AND project NOT IN (SELECT project FROM days WHERE user_id = ?1)
           AND project NOT IN (SELECT project FROM editor_days WHERE user_id = ?1)
           AND project NOT IN (SELECT project FROM submissions WHERE user_id = ?1)",
    )?;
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

/// All public accounts together, for the public totals file: credited seconds
/// over all dates, the same from `week_from` on, and how many accounts have any.
/// Only accounts that chose to go public (the leaderboard opt-in) count. Each
/// user's day is capped at `day_cap`. Suspended accounts, editor time and
/// hardware hours are left out.
pub fn public_totals(
    conn: &Connection,
    week_from: &str,
    day_cap: i64,
) -> rusqlite::Result<(i64, i64, i64)> {
    conn.query_row(
        "SELECT
           COALESCE(SUM(MIN(d.secs, ?2)), 0),
           COALESCE(SUM(CASE WHEN d.date >= ?1 THEN MIN(d.secs, ?2) ELSE 0 END), 0),
           COUNT(DISTINCT CASE WHEN d.secs > 0 THEN d.user_id END)
         FROM (SELECT user_id, date, SUM(credited_secs) AS secs
               FROM days GROUP BY user_id, date) d
         JOIN users u ON u.id = d.user_id
         JOIN leaderboard_optin o ON o.user_id = d.user_id
         WHERE u.suspended_at IS NULL",
        params![week_from, day_cap],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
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
    // A day that starts before the last prune's cutoff may have lost rows
    // already, so its stored total is final: rebuilding it from what's left
    // would shrink it. Only the beat before a new one can be that old, since
    // new beats are at most about a month old (see `take_heartbeats`).
    let cut = setting(&tx, "heartbeats_pruned_at")?
        .and_then(|v| v.parse::<i64>().ok())
        .map(|t| (t - HEARTBEAT_KEEP_SECS) * 1000);
    for day in days {
        if cut.is_some_and(|cut| day * DAY_MS < cut) {
            continue;
        }
        rollup_editor_day(&tx, user, day)?;
    }
    tx.commit()?;
    Ok(added)
}

/// Heartbeat rows are only needed to work out editor time, so ones older than
/// this are deleted. `editor_days` keeps the totals.
const HEARTBEAT_KEEP_SECS: i64 = 45 * 86_400;
const PRUNE_EVERY_SECS: i64 = 3_600;
const PRUNE_HEARTBEATS_SQL: &str = "DELETE FROM heartbeats WHERE time_ms < ?1";

/// Delete heartbeat rows older than 45 days, at most once an hour (the time of
/// the last run is kept in `settings`). Returns how many rows went.
pub fn prune_heartbeats(conn: &mut Connection, now: i64) -> rusqlite::Result<usize> {
    let tx = conn.transaction()?;
    let last = setting(&tx, "heartbeats_pruned_at")?.and_then(|v| v.parse::<i64>().ok());
    if last.is_some_and(|t| now - t < PRUNE_EVERY_SECS) {
        return Ok(0);
    }
    let gone = tx.execute(
        PRUNE_HEARTBEATS_SQL,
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

/// Why `put_external` said no.
#[derive(Debug, PartialEq)]
pub enum ExternalError {
    /// This account already reads a different outside account.
    OtherAccount,
    Db(String),
}

impl From<rusqlite::Error> for ExternalError {
    fn from(e: rusqlite::Error) -> Self {
        ExternalError::Db(e.to_string())
    }
}

/// Replace one user's totals from `source` for the days `from..=to` with
/// `rows` (date, project, secs). One transaction, so a project renamed or
/// deleted at the source leaves no old rows behind.
pub fn put_external(
    conn: &mut Connection,
    user: i64,
    source: &str,
    account: &str,
    (from, to): (&str, &str),
    rows: &[(String, String, i64)],
    received: i64,
) -> Result<(), ExternalError> {
    let tx = conn.transaction()?;
    let known: Option<String> = tx
        .query_row(
            "SELECT account FROM external_accounts WHERE user_id = ?1 AND source = ?2",
            params![user, source],
            |r| r.get(0),
        )
        .optional()?;
    match known {
        Some(a) if a != account => return Err(ExternalError::OtherAccount),
        Some(_) => {}
        None => {
            tx.execute(
                "INSERT INTO external_accounts (user_id, source, account) VALUES (?1, ?2, ?3)",
                params![user, source, account],
            )?;
        }
    }
    tx.execute(
        "DELETE FROM external_days WHERE user_id = ?1 AND source = ?2 AND date >= ?3 AND date <= ?4",
        params![user, source, from, to],
    )?;
    for (date, project, secs) in rows {
        tx.execute(
            "INSERT INTO external_days (user_id, source, date, project, secs, received)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![user, source, date, project, secs, received],
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// Remove everything from `source` for a user. Returns the rows removed.
pub fn delete_external(conn: &mut Connection, user: i64, source: &str) -> rusqlite::Result<usize> {
    let tx = conn.transaction()?;
    let n = tx.execute(
        "DELETE FROM external_days WHERE user_id = ?1 AND source = ?2",
        params![user, source],
    )?;
    tx.execute(
        "DELETE FROM external_accounts WHERE user_id = ?1 AND source = ?2",
        params![user, source],
    )?;
    tx.commit()?;
    Ok(n)
}

/// Projects with their reported seconds, and when the server last received any.
pub type ExternalTotals = (Vec<(String, i64)>, Option<i64>);

/// Reported seconds per project since a `YYYY-MM-DD` date, most time first,
/// and when the server last received any.
pub fn external_projects(
    conn: &Connection,
    user: i64,
    source: &str,
    since: &str,
) -> rusqlite::Result<ExternalTotals> {
    let mut stmt = conn.prepare(
        "SELECT project, SUM(secs), MAX(received) FROM external_days
         WHERE user_id = ?1 AND source = ?2 AND date >= ?3
         GROUP BY project ORDER BY SUM(secs) DESC, project",
    )?;
    let mut last: Option<i64> = None;
    let rows = stmt
        .query_map(params![user, source, since], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let out = rows
        .into_iter()
        .map(|(p, s, rec)| {
            last = Some(last.map_or(rec, |l| l.max(rec)));
            (p, s)
        })
        .collect();
    Ok((out, last))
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

/// Everything an account ever logged. Not verified.
pub fn logged_secs(conn: &Connection, user: i64) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT COALESCE(SUM(credited_secs), 0) FROM days WHERE user_id = ?1",
        params![user],
        |r| r.get(0),
    )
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

    fn count(conn: &Connection, sql: &str) -> i64 {
        conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    /// Two accounts, each with a row in every table that has a user_id.
    fn two_accounts() -> Connection {
        let mut conn = open(":memory:").unwrap();
        conn.execute_batch(
            "INSERT INTO programs (slug, name, created_at) VALUES ('prog', 'Prog', 1);
             INSERT INTO crews (id, program, name, team, created_at) VALUES (1, 'prog', 'c', 't', 1);",
        )
        .unwrap();
        for (id, name) in [(1, "luke"), (2, "sam")] {
            conn.execute(
                "INSERT INTO users (id, username, token_hash, created_at, hc_id)
                 VALUES (?1, ?2, ?3, 100, ?4)",
                params![id, name, format!("hash-{name}"), format!("ident!{name}")],
            )
            .unwrap();
            conn.execute_batch(&format!(
                "INSERT INTO days VALUES ({id}, 'p', '2026-12-01', 60, 0, 0, 1, 0);
                 INSERT INTO syncs (user_id, at, ledger_entries, ledger_head) VALUES ({id}, 200, 5, 'head{id}');
                 INSERT INTO devices (user_id, device, first_seen, last_seen) VALUES ({id}, 'dev{id}', 100, 200);
                 INSERT INTO device_days VALUES ({id}, 'dev{id}', 'p', '2026-12-01', 60, 0, 0, 1, 0);
                 INSERT INTO private_projects VALUES ({id}, 'secret');
                 INSERT INTO submissions (id, user_id, project, created_at, claimed_secs, receipt, review)
                   VALUES ('sub{id}', {id}, 'p', 300, 60, '{{\"a\":1}}', '{{\"flags\":[],\"analysis\":{{\"score\":9}}}}');
                 INSERT INTO project_repos VALUES ({id}, 'p', 'https://github.com/x/y');
                 INSERT INTO heartbeats VALUES ({id}, 1000, 'p', 'coding', 1);
                 INSERT INTO editor_days VALUES ({id}, 'p', '2026-12-01', 30);
                 INSERT INTO external_days VALUES ({id}, 'hackatime', '2026-12-01', 'p', 45, 500);
                 INSERT INTO external_accounts VALUES ({id}, 'hackatime', '77{id}');
                 INSERT INTO hackatime_links (user_id, since) VALUES ({id}, 1);
                 INSERT INTO hackatime_spans VALUES ({id}, 'p', 10, 20);
                 INSERT INTO hackatime_pauses VALUES ({id}, 12, 14);
                 INSERT INTO hackatime_send VALUES ({id}, 'p', 1);
                 INSERT INTO hackatime_sent VALUES ({id}, 10, 200, 'p', 'sent', 0);
                 INSERT INTO timelapses VALUES ('t{id}', 'h{id}', {id}, 9, 1, 16, 16, 's', 1, 2);
                 INSERT INTO chain_claims VALUES ('c{id}', {id}, 'ledger');
                 INSERT INTO crew_members (crew_id, user_id, added_at) VALUES (1, {id}, 1);
                 INSERT INTO leaderboard_optin (user_id, since) VALUES ({id}, 1);
                 INSERT INTO program_board_optin (user_id, program, since) VALUES ({id}, 'prog', 1);
                 INSERT INTO blocks (user_id, project, start_ts, end_ts, kind, tool) VALUES ({id}, 'p', 10, 20, 'agent', 'claude');
                 INSERT INTO approvals (program, submission_id, user_id, week, decision,
                     approved_secs, verified_secs, note, reviewer, at)
                   VALUES ('prog', 'sub{id}', {id}, '2026-W49', 'approved', 60, 60, '', 'rev', 1);
                 INSERT INTO hold_releases (program, submission_id, user_id, verified_secs,
                     reason, reviewer, at)
                   VALUES ('prog', 'sub{id}', {id}, 60, 'why', 'rev', 1);
                 INSERT INTO manual_hours (program, user_id, week, secs, evidence_url, note, reviewer, at)
                   VALUES ('prog', {id}, '2026-W49', 600, 'https://x', '', 'rev', 1);"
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
        assert!(v["submissions"][0]["review"].get("analysis").is_none());
        assert!(v["submissions"][0]["review"]["flags"].is_array());
        assert_eq!(v["heartbeats"][0]["time_ms"], 1000);
        assert_eq!(v["editor_days"][0]["secs"], 30);
        assert_eq!(v["external_days"][0]["secs"], 45);
        assert_eq!(v["external_accounts"][0]["account"], "771");
        assert_eq!(v["hackatime_spans"][0]["end_ts"], 20);
        assert_eq!(v["hackatime_links"][0]["since"], 1);
        assert_eq!(v["hackatime_pauses"][0]["end_ts"], 14);
        assert_eq!(v["hackatime_send"][0]["project"], "p");
        assert_eq!(v["hackatime_sent"][0]["end_ts"], 200);
        assert_eq!(v["private_projects"][0], "secret");
        assert_eq!(v["project_repos"][0]["repo_url"], "https://github.com/x/y");
        // Tables without their own section still come out, minus user_id.
        assert_eq!(v["blocks"][0]["tool"], "claude");
        assert_eq!(v["approvals"][0]["decision"], "approved");
        assert!(v["blocks"][0].get("user_id").is_none());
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
        assert_eq!(gone, 24);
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
        assert!(tables.len() >= 11, "{tables:?}");
        for t in &tables {
            let kept = KEPT_ON_DELETE.contains(&t.as_str());
            let mine = count(
                &conn,
                &format!("SELECT COUNT(*) FROM {t} WHERE user_id = 1"),
            );
            let theirs = count(
                &conn,
                &format!("SELECT COUNT(*) FROM {t} WHERE user_id = 2"),
            );
            let want = if kept { 1 } else { 0 };
            assert_eq!((mine, theirs), (want, 1), "{t}");
        }
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM users WHERE id = 1"), 0);
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM users WHERE id = 2"), 1);
    }

    #[test]
    fn a_deleted_account_id_is_never_handed_out_again() {
        let mut conn = two_accounts();
        delete_account(&mut conn, 2).unwrap();
        create_user(&conn, "newcomer", "tok-new", 5).unwrap();
        let id: i64 = conn
            .query_row(
                "SELECT id FROM users WHERE username = 'newcomer'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(id, 3, "not the deleted account's id");
    }

    #[test]
    fn a_restart_adds_no_computer_nobody_synced_from() {
        let dir = std::env::temp_dir().join(format!("ember-db-restart-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ember.db");
        let path = path.to_str().unwrap();
        let names = |conn: &Connection, user| -> Vec<String> {
            let list = list_devices(conn, user).unwrap();
            list.into_iter().map(|d| d.device).collect()
        };
        {
            let mut conn = open(path).unwrap();
            create_user(&conn, "luke", "tok-luke", 1).unwrap();
            create_user(&conn, "sam", "tok-sam", 1).unwrap();
            save_sync(&mut conn, 1, "laptop", &[], 5, "h1", 10, None, None).unwrap();
            // Sam's old client sends no computer id, so his is "default".
            save_sync(&mut conn, 2, "default", &[], 5, "h2", 10, None, None).unwrap();
        }
        {
            let conn = open(path).unwrap();
            assert_eq!(names(&conn, 1), ["laptop"], "a restart adds nothing");
            assert_eq!(names(&conn, 2), ["default"]);
            // What restarts of an older version left behind.
            conn.execute(
                "INSERT INTO devices (user_id, device, first_seen, last_seen)
                 VALUES (1, 'default', 10, 10)",
                [],
            )
            .unwrap();
        }
        let conn = open(path).unwrap();
        assert_eq!(names(&conn, 1), ["laptop"], "and the extra one goes");
        assert_eq!(names(&conn, 2), ["default"], "a real one stays");
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_old_users_table_is_rebuilt_so_ids_are_not_reused() {
        let dir = std::env::temp_dir().join(format!("ember-db-old-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("old.db");
        let path = path.to_str().unwrap();
        {
            // Make the database, then turn its users table into the old shape,
            // as a server from before AUTOINCREMENT left it.
            let conn = open(path).unwrap();
            create_user(&conn, "luke", "tok-luke", 1).unwrap();
            create_user(&conn, "sam", "tok-sam", 2).unwrap();
            conn.execute(
                "UPDATE users SET hc_id = 'hc-luke' WHERE username = 'luke'",
                [],
            )
            .unwrap();
            let sql: String = conn
                .query_row(
                    "SELECT sql FROM sqlite_master WHERE name = 'users'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            let old = sql.replace(" AUTOINCREMENT", "");
            assert_ne!(old, sql);
            conn.execute_batch(&format!(
                "PRAGMA foreign_keys = OFF;
                 PRAGMA writable_schema = ON;
                 UPDATE sqlite_master SET sql = '{}' WHERE name = 'users';
                 PRAGMA writable_schema = OFF;",
                old.replace('\'', "''")
            ))
            .unwrap();
        }
        {
            // Sam (the newest) is deleted, but his hand-entered hours stay.
            let mut conn = Connection::open(path).unwrap();
            let sql: String = conn
                .query_row(
                    "SELECT sql FROM sqlite_master WHERE name = 'users'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(!sql.contains("AUTOINCREMENT"), "{sql}");
            conn.execute_batch(
                "INSERT INTO programs (slug, name, created_at) VALUES ('prog', 'Prog', 1);
                 INSERT INTO manual_hours (program, user_id, week, secs, evidence_url, note, reviewer, at)
                   VALUES ('prog', 2, '2026-W49', 600, 'https://x', '', 'rev', 1);",
            )
            .unwrap();
            delete_account(&mut conn, 2).unwrap();
        }
        let conn = open(path).unwrap();
        let sql: String = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE name = 'users'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(sql.contains("AUTOINCREMENT"), "{sql}");
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM users"), 1);
        let hc: String = conn
            .query_row("SELECT hc_id FROM users WHERE id = 1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(hc, "hc-luke", "rows and columns survive");
        create_user(&conn, "newcomer", "tok-new", 5).unwrap();
        let id: i64 = conn
            .query_row(
                "SELECT id FROM users WHERE username = 'newcomer'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(id, 3, "not sam's id, which his kept hours still name");
        let dup = conn.execute(
            "UPDATE users SET hc_id = 'hc-luke' WHERE username = 'newcomer'",
            [],
        );
        assert!(dup.is_err(), "the hc_id index came back");
        // Opening again leaves it alone.
        drop(conn);
        open(path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn delete_scrubs_the_admin_log_down_to_the_user_id() {
        let mut conn = two_accounts();
        // Older databases may not have the table yet: no table, no problem.
        conn.execute_batch("DROP TABLE admin_log").unwrap();
        delete_account(&mut conn, 2).unwrap();

        let mut conn = two_accounts();
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS admin_log (id INTEGER PRIMARY KEY, at INTEGER NOT NULL,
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
                "INSERT INTO syncs (user_id, at, ledger_entries, ledger_head) VALUES (1, ?1, ?2, 'h')",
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
        assert_eq!(last_ledger_entries(&conn, 1, "default").unwrap(), 9);
        // Not again within the hour.
        conn.execute(
            "INSERT INTO syncs (user_id, at, ledger_entries, ledger_head) VALUES (1, ?1, 1, 'h')",
            params![old],
        )
        .unwrap();
        assert_eq!(prune_syncs(&mut conn, now + 60).unwrap(), 0);
        assert_eq!(prune_syncs(&mut conn, now + 3_600).unwrap(), 1);
    }

    #[test]
    fn each_user_and_device_keeps_its_own_anchors() {
        let mut conn = open(":memory:").unwrap();
        conn.execute_batch(
            "INSERT INTO users (id, username, token_hash, created_at)
               VALUES (1, 'a', 'h1', 0), (2, 'b', 'h2', 0);
             -- All old. The two 7s tie: the later one is the anchor.
             INSERT INTO syncs (user_id, device, at, ledger_entries, ledger_head) VALUES
               (1, 'laptop', 1, 5, 'first'), (1, 'laptop', 2, 7, 'tie'),
               (1, 'laptop', 3, 7, 'highest'), (1, 'laptop', 4, 6, 'gone'),
               (1, 'desktop', 5, 2, 'only'),
               (2, 'laptop', 6, 1, 'first'), (2, 'laptop', 7, 3, 'highest');",
        )
        .unwrap();
        assert_eq!(prune_syncs(&mut conn, 1_000 * 86_400).unwrap(), 2);
        let left: Vec<i64> = conn
            .prepare("SELECT at FROM syncs ORDER BY at")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(left, vec![1, 3, 5, 6, 7]);
    }

    /// Both clean-ups run inside a request while it holds the database, so
    /// neither may read a whole table.
    #[test]
    fn the_hourly_clean_ups_do_not_scan_whole_tables() {
        let conn = open(":memory:").unwrap();
        for sql in [PRUNE_SYNCS_SQL, PRUNE_HEARTBEATS_SQL] {
            let plan: Vec<String> = conn
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap()
                .query_map([0], |r| r.get(3))
                .unwrap()
                .map(Result::unwrap)
                .collect();
            assert!(
                !plan.iter().any(|step| step.starts_with("SCAN")),
                "{plan:?}"
            );
        }
    }
}

/// Note that `user` presented these log hashes.
pub fn record_claims(
    conn: &Connection,
    user: i64,
    source: &str,
    hashes: &[String],
) -> rusqlite::Result<()> {
    // One transaction, not one per hash. A receipt can carry tens of thousands
    // of entries; committing each insert on its own fsyncs the WAL that many
    // times, and the whole server shares one connection, so a single large
    // receipt would hold the lock for seconds and stall every other request.
    let tx = conn.unchecked_transaction()?;
    {
        let mut stmt = tx.prepare_cached(
            "INSERT OR IGNORE INTO chain_claims (hash, user_id, source) VALUES (?1, ?2, ?3)",
        )?;
        for h in hashes {
            stmt.execute(params![h, user, source])?;
        }
    }
    tx.commit()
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

/// Which of these entries (by number) were in a receipt approved under an
/// account that was deleted since.
pub fn paid_entries(
    conn: &Connection,
    entries: &[ember_core::SegmentEntry],
) -> rusqlite::Result<std::collections::HashSet<u64>> {
    let mut stmt = conn.prepare_cached("SELECT 1 FROM paid_entries WHERE hash = ?1")?;
    let mut found = std::collections::HashSet::new();
    for e in entries.iter().filter(|e| e.event().is_some()) {
        if stmt.exists(params![e.hash()])? {
            found.insert(e.seq());
        }
    }
    Ok(found)
}

/// This account's stored receipts with activity between `from` and `to`,
/// newest first, up to `max` of them and `max_bytes` in all, each with whether
/// its time is held. The flag says whether some were left out.
pub fn receipts_between(
    conn: &Connection,
    user: i64,
    from: i64,
    to: i64,
    max: usize,
    max_bytes: usize,
) -> rusqlite::Result<(Vec<(String, bool)>, bool)> {
    let mut stmt = conn.prepare(
        "SELECT receipt, review FROM submissions
         WHERE user_id = ?1 AND last_ts > 0 AND first_ts <= ?3 AND ?2 <= last_ts
         ORDER BY created_at DESC, id",
    )?;
    let mut rows = stmt.query(params![user, from, to])?;
    let (mut out, mut bytes) = (Vec::new(), 0);
    while let Some(row) = rows.next()? {
        let text: String = row.get(0)?;
        bytes += text.len();
        if out.len() == max || bytes > max_bytes {
            return Ok((out, true));
        }
        let review: serde_json::Value =
            serde_json::from_str(&row.get::<_, String>(1)?).unwrap_or_default();
        // A review that can't be read vouches for nothing.
        out.push((text, review.is_null() || review_held(&review)));
    }
    Ok((out, false))
}

/// Whether a stored review's time is held: its `held` value, or for a review
/// stored before `held` existed, whether it has any hold in `flags`.
pub fn review_held(review: &serde_json::Value) -> bool {
    review["held"].as_bool().unwrap_or_else(|| {
        review["review"]["flags"]
            .as_array()
            .is_some_and(|f| !f.is_empty())
    })
}

/// Add a hold to an earlier submission's review and take its hours out of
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
    if review.is_object() {
        review["held"] = true.into();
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

#[cfg(test)]
mod heartbeat_prune_tests {
    use super::*;

    fn editor_secs(conn: &Connection, date: &str) -> i64 {
        conn.query_row(
            "SELECT COALESCE(SUM(secs), 0) FROM editor_days WHERE date = ?1",
            params![date],
            |r| r.get(0),
        )
        .unwrap()
    }

    #[test]
    fn coming_back_after_45_days_keeps_a_half_pruned_day() {
        let mut conn = open(":memory:").unwrap();
        create_user(&conn, "luke", "tok", 0).unwrap();
        let day = 1000 * 86_400; // a UTC midnight
                                 // Ten hours of editor work, a heartbeat every minute.
        let beats: Vec<Beat> = (0..=600)
            .map(|m| Beat {
                time_ms: (day + m * 60) * 1000,
                project: "game".into(),
                category: "coding".into(),
                is_write: false,
            })
            .collect();
        save_heartbeats(&mut conn, 1, &beats).unwrap();
        let date = ember_core::utc_date(day);
        let before = editor_secs(&conn, &date);
        assert_eq!(before, 600 * 60);

        // 45 days and 5 hours later the hourly prune runs (any request does it)
        // and the first five hours of that day are deleted.
        let now = day + 45 * 86_400 + 5 * 3_600;
        prune_heartbeats(&mut conn, now).unwrap();
        // The editor total for that day is kept, as designed...
        assert_eq!(editor_secs(&conn, &date), before);

        // ...until the next heartbeat arrives.
        save_heartbeats(
            &mut conn,
            1,
            &[Beat {
                time_ms: now * 1000,
                project: "game".into(),
                category: "coding".into(),
                is_write: false,
            }],
        )
        .unwrap();
        let after = editor_secs(&conn, &date);
        assert!(
            after >= before,
            "that day's editor time dropped from {before} s to {after} s"
        );
    }
}
