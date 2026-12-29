//! Session blocks: when in the day the credited time happened.
//!
//! The CLI sends blocks (start, end, project, tool, kind) next to its daily
//! totals. They hold times and names only. A sync replaces the blocks of the
//! window it covers, so syncing again never makes duplicates.

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::json;

use crate::api::{bearer, now, AppState};
use crate::db;
use ember_core::BlockKind;

/// The most blocks one sync may carry, and one read may return.
pub const MAX_BLOCKS: usize = 5000;

/// The longest range `GET .../blocks` answers for, in days.
const MAX_RANGE_DAYS: i64 = 31;

/// What public pages show instead of a private project's name.
pub(crate) const PRIVATE_NAME: &str = "Private project";

/// A block as it arrives in a sync request.
#[derive(Debug, Clone, Deserialize)]
pub struct BlockIn {
    pub start: i64,
    pub end: i64,
    pub project: String,
    pub tool: String,
    pub kind: String,
}

/// A block that passed [`check`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    pub start: i64,
    pub end: i64,
    pub project: String,
    pub tool: String,
    pub kind: BlockKind,
}

/// Reject blocks that can't be real.
///
/// - `from` is the start of the window this sync covers; every block starts at
///   or after it. The window itself may reach back before `earliest` (a new
///   account syncs a week), but no block may: `earliest` is the same 31-day
///   and account-age limit the daily totals have.
/// - A block is at most a day long and does not end in the future (`now`).
/// - Blocks don't overlap. That also keeps the credited time in any one day
///   under 24 hours, so the daily limit holds without a second check.
pub fn check(
    blocks: &[BlockIn],
    from: Option<i64>,
    now: i64,
    earliest: i64,
) -> Result<Vec<Checked>, String> {
    if blocks.len() > MAX_BLOCKS {
        return Err(format!("too many blocks: at most {MAX_BLOCKS} per sync"));
    }
    let from = from.ok_or("blocks_from is needed when blocks are sent")?;
    let mut out = Vec::with_capacity(blocks.len());
    for b in blocks {
        let kind = BlockKind::parse(&b.kind).ok_or(format!("unknown block kind `{}`", b.kind))?;
        if b.project.is_empty() || b.project.len() > 100 {
            return Err("project names must be 1-100 bytes".into());
        }
        if b.tool.is_empty() || b.tool.len() > 40 {
            return Err("tool names must be 1-40 bytes".into());
        }
        if b.start < from {
            return Err("a block starts before blocks_from".into());
        }
        if b.start < earliest {
            return Err(format!(
                "a block is too far back: this server takes blocks from {} on",
                ember_core::utc_minute(earliest)
            ));
        }
        if b.end <= b.start {
            return Err("a block must end after it starts".into());
        }
        if b.end - b.start > 86_400 {
            return Err("a block is longer than 24 hours".into());
        }
        // An hour of slack for a clock that runs a little fast.
        if b.end > now + 3_600 {
            return Err("a block ends in the future".into());
        }
        // Clients only name tools Ember knows; anything else is "other".
        let tool = if ember_core::is_known_tool(&b.tool) {
            b.tool.clone()
        } else {
            "other".to_string()
        };
        out.push(Checked {
            start: b.start,
            end: b.end,
            project: b.project.clone(),
            tool,
            kind,
        });
    }
    out.sort_by_key(|b| (b.start, b.end));
    if out.windows(2).any(|w| w[0].end > w[1].start) {
        return Err("blocks overlap each other".into());
    }
    Ok(out)
}

/// Swap this device's blocks from `from` on for `blocks`. A block that was
/// still running at `from` goes too, so the new ones can't overlap it.
/// Runs inside the caller's transaction, so it is saved with the daily totals.
pub fn replace_in(
    tx: &Connection,
    user: i64,
    device: &str,
    from: i64,
    blocks: &[Checked],
) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM blocks WHERE user_id = ?1 AND device = ?2 AND end_ts > ?3",
        params![user, device, from],
    )?;
    let mut insert = tx.prepare(
        "INSERT INTO blocks (user_id, device, project, start_ts, end_ts, kind, tool)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?;
    for b in blocks {
        insert.execute(params![
            user,
            device,
            b.project,
            b.start,
            b.end,
            b.kind.as_str(),
            b.tool
        ])?;
    }
    Ok(())
}

/// How many more blocks this device has after [`replace_in`] with `count` blocks.
pub fn added(
    conn: &Connection,
    user: i64,
    device: &str,
    from: i64,
    count: usize,
) -> rusqlite::Result<usize> {
    let replaced: i64 = conn.query_row(
        "SELECT COUNT(*) FROM blocks WHERE user_id = ?1 AND device = ?2 AND end_ts > ?3",
        params![user, device, from],
        |r| r.get(0),
    )?;
    Ok(count.saturating_sub(replaced as usize))
}

/// [`replace_in`] in its own transaction.
#[cfg(test)]
pub fn replace(
    conn: &mut Connection,
    user: i64,
    from: i64,
    blocks: &[Checked],
) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    replace_in(&tx, user, "default", from, blocks)?;
    tx.commit()
}

/// Public pages show times to this many seconds only.
const PUBLIC_STEP: i64 = 15 * 60;

/// Blur blocks for the public: starts go down and ends go up to a quarter
/// hour, and blocks of the same kind and project that then touch or overlap
/// become one. Exact times would show when someone is at their computer.
pub(crate) fn blur(rows: Vec<BlockRow>) -> Vec<BlockRow> {
    let mut out: Vec<BlockRow> = Vec::new();
    for (start, end, project, tool, kind) in rows {
        let start = start.div_euclid(PUBLIC_STEP) * PUBLIC_STEP;
        let end = (end + PUBLIC_STEP - 1).div_euclid(PUBLIC_STEP) * PUBLIC_STEP;
        // A kind and project can come back as several rows in a row only
        // if nothing else sits between, so look back a little.
        let same = out
            .iter_mut()
            .rev()
            .find(|b| b.2 == project && b.4 == kind && start <= b.1);
        match same {
            Some(b) => b.1 = b.1.max(end),
            None => out.push((start, end, project, tool, kind)),
        }
    }
    out.sort_by_key(|b| (b.0, b.1));
    out
}

/// start, end, project, tool, kind
pub(crate) type BlockRow = (i64, i64, String, String, String);

/// The start of the newest credited stretch before `before`, if any.
pub fn last_credited(conn: &Connection, user: i64, before: i64) -> rusqlite::Result<Option<i64>> {
    conn.query_row(
        "SELECT start_ts FROM blocks WHERE user_id = ?1 AND start_ts < ?2 AND kind <> 'agent'
         ORDER BY start_ts DESC LIMIT 1",
        params![user, before],
        |r| r.get(0),
    )
    .optional()
}

/// Blocks that touch `from..to` (unix seconds, `to` not included), oldest
/// first, at most `limit`.
pub(crate) fn between(
    conn: &Connection,
    user: i64,
    from: i64,
    to: i64,
    limit: usize,
) -> rusqlite::Result<Vec<BlockRow>> {
    let mut stmt = conn.prepare(
        "SELECT start_ts, end_ts, project, tool, kind FROM blocks
         WHERE user_id = ?1 AND end_ts > ?2 AND start_ts < ?3
         ORDER BY start_ts LIMIT ?4",
    )?;
    let rows = stmt.query_map(params![user, from, to, limit as i64], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
    })?;
    rows.collect()
}

/// Whether the request is from the account itself or from a program key.
pub(crate) fn sees_exact_times(
    conn: &Connection,
    headers: &HeaderMap,
    user: i64,
) -> rusqlite::Result<bool> {
    let Some(token) = bearer(headers) else {
        return Ok(false);
    };
    if db::user_for_token(conn, token)?.is_some_and(|(id, _)| id == user) {
        return Ok(true);
    }
    Ok(db::program_for_key(conn, token)?.is_some())
}

#[derive(Deserialize)]
pub struct RangeQuery {
    from: Option<String>,
    to: Option<String>,
}

fn fail(code: StatusCode, msg: impl Into<String>) -> (StatusCode, String) {
    (code, msg.into())
}

fn internal(e: impl std::fmt::Display) -> (StatusCode, String) {
    fail(
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("server error: {e}"),
    )
}

/// Midnight (UTC) at the start of a `YYYY-MM-DD` day.
fn day_start(d: &str) -> Option<i64> {
    let t = ember_core::parse_rfc3339(&format!("{d}T00:00:00Z"))?;
    (ember_core::utc_date(t) == d).then_some(t)
}

/// The range a request asks for, as unix seconds `[from, to)`. Days are
/// `YYYY-MM-DD` on the user's own clock (`offset` minutes east of UTC) and
/// `to` is included. With neither: the last 7 days.
fn range(q: &RangeQuery, now: i64, offset: i32) -> Result<(i64, i64), (StatusCode, String)> {
    let off = i64::from(offset) * 60;
    let today = (now + off).div_euclid(86_400) * 86_400;
    let bad = |what: &str, v: &str| fail(StatusCode::BAD_REQUEST, format!("bad {what} date `{v}`"));
    let to_day = match &q.to {
        Some(t) => day_start(t).ok_or_else(|| bad("to", t))?,
        None => today,
    };
    let from_day = match &q.from {
        Some(f) => day_start(f).ok_or_else(|| bad("from", f))?,
        None => to_day - 6 * 86_400,
    };
    if from_day > to_day {
        return Err(fail(StatusCode::BAD_REQUEST, "from is after to"));
    }
    if (to_day - from_day) / 86_400 >= MAX_RANGE_DAYS {
        return Err(fail(
            StatusCode::BAD_REQUEST,
            format!("ask for at most {MAX_RANGE_DAYS} days at a time"),
        ));
    }
    // The days above are local midnights counted as if they were UTC.
    Ok((from_day - off, to_day + 86_400 - off))
}

/// `GET /api/users/{username}/blocks?from=YYYY-MM-DD&to=YYYY-MM-DD`
///
/// Public, like the profile, but blurred: times are rounded to 15 minutes and
/// `tool` is left out. The account's own token, or a program key, gets exact
/// times and the tool. Private projects show as "Private project" either way.
/// A suspended account gets the same stand-in as its profile, with no blocks.
pub async fn list(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(username): Path<String>,
    Query(q): Query<RangeQuery>,
) -> Result<Response, (StatusCode, String)> {
    let username = username.to_lowercase();
    let conn = db::lock(&s.conn);
    let user = db::user_id(&conn, &username)
        .map_err(internal)?
        .ok_or(fail(StatusCode::NOT_FOUND, "no such user"))?;
    // A suspended account shows no times or project names, to anyone.
    if db::is_suspended(&conn, user).map_err(internal)? {
        return Ok(Json(crate::api::suspended_json(&username)).into_response());
    }
    let offset = db::user_offset(&conn, user).map_err(internal)?;
    let (from, to) = range(&q, now(), offset)?;
    // One extra row tells us whether the answer was cut short.
    let mut rows = between(&conn, user, from, to, MAX_BLOCKS + 1).map_err(internal)?;
    let truncated = rows.len() > MAX_BLOCKS;
    rows.truncate(MAX_BLOCKS);
    let exact = sees_exact_times(&conn, &headers, user).map_err(internal)?;
    if !exact {
        rows = blur(rows);
    }
    let off = i64::from(offset) * 60;
    let private = db::private_projects(&conn, user).map_err(internal)?;
    let blocks: Vec<_> = rows
        .into_iter()
        .map(|(start, end, project, tool, kind)| {
            let project = if private.contains(&project) {
                PRIVATE_NAME.to_string()
            } else {
                project
            };
            if exact {
                json!({"start": start, "end": end, "project": project, "tool": tool, "kind": kind})
            } else {
                json!({"start": start, "end": end, "project": project, "kind": kind})
            }
        })
        .collect();
    Ok(Json(json!({
        "username": username,
        "from": ember_core::utc_date(from + off),
        "to": ember_core::utc_date(to - 1 + off),
        "utc_offset_minutes": offset,
        "precision": if exact { "exact" } else { "15min" },
        "truncated": truncated,
        "blocks": blocks,
    }))
    .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_796_360_508; // 2026-12-04 05:01 UTC

    fn b(start: i64, end: i64) -> BlockIn {
        BlockIn {
            start,
            end,
            project: "p".into(),
            tool: "vscode".into(),
            kind: "human".into(),
        }
    }

    fn check_ok(blocks: &[BlockIn]) -> Result<Vec<Checked>, String> {
        check(blocks, Some(NOW - 86_400), NOW, NOW - 7 * 86_400)
    }

    #[test]
    fn good_blocks_pass_and_come_back_sorted() {
        let ok = check_ok(&[b(NOW - 100, NOW - 50), b(NOW - 500, NOW - 400)]).unwrap();
        assert_eq!(ok.len(), 2);
        assert!(ok[0].start < ok[1].start);
        assert!(check_ok(&[]).unwrap().is_empty());
    }

    #[test]
    fn touching_blocks_are_fine_overlapping_ones_are_not() {
        assert!(check_ok(&[b(NOW - 200, NOW - 100), b(NOW - 100, NOW - 50)]).is_ok());
        let e = check_ok(&[b(NOW - 200, NOW - 99), b(NOW - 100, NOW - 50)]).unwrap_err();
        assert!(e.contains("overlap"), "{e}");
    }

    #[test]
    fn impossible_blocks_are_refused() {
        assert!(check_ok(&[b(NOW - 50, NOW - 50)]).is_err(), "empty");
        assert!(check_ok(&[b(NOW - 50, NOW - 80)]).is_err(), "backwards");
        assert!(check_ok(&[b(NOW - 86_000, NOW + 4_000)]).is_err(), "future");
        let e = check_ok(&[b(NOW - 86_400, NOW - 3)]).unwrap();
        assert_eq!(e.len(), 1, "a full day is the most");
        let mut long = b(NOW - 86_400, NOW - 86_400 + 86_401);
        long.end = long.start + 86_401;
        assert!(check_ok(&[long]).is_err(), "over 24 hours");
        let mut early = b(NOW - 90_000, NOW - 89_000);
        early.start = NOW - 90_000;
        assert!(check_ok(&[early]).is_err(), "before blocks_from");
    }

    #[test]
    fn names_and_kinds_are_checked() {
        let mut x = b(NOW - 100, NOW - 50);
        x.kind = "robot".into();
        assert!(check_ok(&[x]).is_err());
        let mut x = b(NOW - 100, NOW - 50);
        x.project = String::new();
        assert!(check_ok(&[x]).is_err());
        let mut x = b(NOW - 100, NOW - 50);
        x.project = "p".repeat(101);
        assert!(check_ok(&[x]).is_err());
        let mut x = b(NOW - 100, NOW - 50);
        x.tool = "t".repeat(41);
        assert!(check_ok(&[x]).is_err());
    }

    #[test]
    fn unknown_tools_become_other() {
        let mut x = b(NOW - 100, NOW - 50);
        x.tool = "my-secret-thing".into();
        assert_eq!(check_ok(&[x]).unwrap()[0].tool, "other");
        assert_eq!(
            check_ok(&[b(NOW - 100, NOW - 50)]).unwrap()[0].tool,
            "vscode"
        );
    }

    #[test]
    fn the_window_obeys_the_account_age_and_31_day_limit() {
        let one = [b(NOW - 100, NOW - 50)];
        // The window may start early; a block may not.
        assert!(check(&one, Some(NOW - 8 * 86_400), NOW, NOW - 7 * 86_400).is_ok());
        let old = [b(NOW - 8 * 86_400, NOW - 8 * 86_400 + 60)];
        let e = check(&old, Some(NOW - 9 * 86_400), NOW, NOW - 7 * 86_400).unwrap_err();
        assert!(e.contains("too far back"), "{e}");
        assert!(check(&one, None, NOW, 0).is_err(), "blocks_from is needed");
    }

    #[test]
    fn the_row_cap_holds() {
        let many: Vec<_> = (0..=MAX_BLOCKS as i64)
            .map(|i| b(NOW - 80_000 + i * 10, NOW - 80_000 + i * 10 + 5))
            .collect();
        assert!(check_ok(&many).is_err());
        assert!(check_ok(&many[..MAX_BLOCKS]).is_ok());
    }

    fn row(start: i64, end: i64, project: &str, kind: &str) -> BlockRow {
        (start, end, project.into(), "vscode".into(), kind.into())
    }

    #[test]
    fn blurred_blocks_round_outwards_to_a_quarter_hour() {
        let out = blur(vec![row(1_000, 1_100, "a", "human")]);
        assert_eq!((out[0].0, out[0].1), (900, 1_800));
        // Already on a boundary: unchanged.
        let out = blur(vec![row(900, 1_800, "a", "human")]);
        assert_eq!((out[0].0, out[0].1), (900, 1_800));
    }

    #[test]
    fn blurred_blocks_that_touch_are_merged() {
        let out = blur(vec![
            row(1_000, 1_100, "a", "human"),
            row(1_700, 1_900, "a", "human"),
            row(5_000, 5_100, "a", "human"),
            row(1_200, 1_300, "b", "human"),
        ]);
        let spans: Vec<_> = out.iter().map(|b| (b.0, b.1, b.2.as_str())).collect();
        assert_eq!(
            spans,
            vec![(900, 1_800, "b"), (900, 2_700, "a"), (4_500, 5_400, "a")]
        );
        // Another kind in the same quarter hour stays its own block.
        let out = blur(vec![
            row(1_000, 1_100, "a", "human"),
            row(1_200, 1_300, "a", "agent"),
        ]);
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn ranges_default_to_a_week_and_refuse_nonsense() {
        let q = |from: Option<&str>, to: Option<&str>| RangeQuery {
            from: from.map(String::from),
            to: to.map(String::from),
        };
        let (from, to) = range(&q(None, None), NOW, 0).unwrap();
        assert_eq!(ember_core::utc_date(from), "2026-11-28");
        assert_eq!(ember_core::utc_date(to - 1), "2026-12-04");
        let (from, to) = range(&q(Some("2026-12-01"), Some("2026-12-01")), NOW, 0).unwrap();
        assert_eq!(to - from, 86_400);
        assert!(range(&q(Some("2026-12-02"), Some("2026-12-01")), NOW, 0).is_err());
        assert!(range(&q(Some("2026-02-31"), None), NOW, 0).is_err());
        assert!(range(&q(Some("nope"), None), NOW, 0).is_err());
        assert!(range(&q(Some("2026-10-01"), Some("2026-12-01")), NOW, 0).is_err());
        assert!(range(&q(Some("2026-11-01"), Some("2026-12-01")), NOW, 0).is_ok());
    }

    #[test]
    fn days_are_cut_at_the_users_midnight() {
        let q = RangeQuery {
            from: Some("2026-12-01".into()),
            to: Some("2026-12-01".into()),
        };
        let (from, to) = range(&q, NOW, 600).unwrap(); // UTC+10
        assert_eq!(ember_core::utc_minute(from), "2026-11-30 14:00 UTC");
        assert_eq!(to - from, 86_400);
        // At 05:01 UTC it is 17:01 on the 3rd at UTC-12, so "today" ends
        // at that clock's midnight: 12:00 UTC on the 4th.
        let none = RangeQuery {
            from: None,
            to: None,
        };
        let (_, to) = range(&none, NOW, -720).unwrap();
        assert_eq!(ember_core::utc_minute(to), "2026-12-04 12:00 UTC");
    }
}
