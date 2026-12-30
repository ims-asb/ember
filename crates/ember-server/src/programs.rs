//! Programs (like a YSWS) running inside Ember: rosters of crews and teams,
//! reviewer approval of submitted hours, manual hardware hours, and weekly
//! totals.
//!
//! Everything here is for the program only. It needs a program key made for
//! that program (`ember-server programs key <slug>`); nothing about crews or
//! approvals shows on public pages. Weeks run Monday 00:00 to Sunday 23:59 UTC.
//!
//! Three kinds of hours are always kept apart:
//! - credited: what Ember counted by its rules,
//! - verified: credited time backed by a clean receipt,
//! - approved: what a reviewer signed off on. Manual (hardware) hours count
//!   toward the approved total but are labelled "manual (hardware)" and never
//!   mixed into credited or verified time.

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::api::{bearer, now, AppState};
use crate::db;
use crate::release::{self, Releases};

type Reply = Result<Response, (StatusCode, Json<Value>)>;

const MANUAL_LABEL: &str = "manual (hardware)";

fn fail(code: StatusCode, msg: impl Into<String>) -> (StatusCode, Json<Value>) {
    (code, Json(json!({ "error": msg.into() })))
}

fn internal(e: impl std::fmt::Display) -> (StatusCode, Json<Value>) {
    fail(
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("server error: {e}"),
    )
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/programs/{slug}/crews",
            post(create_crew).get(list_crews),
        )
        .route(
            "/api/programs/{slug}/crews/{crew}/members/{username}",
            put(put_member).delete(remove_member),
        )
        .route("/api/programs/{slug}/members", get(list_members))
        .route("/api/programs/{slug}/submissions", get(list_submissions))
        .route(
            "/api/programs/{slug}/submissions/{id}/review",
            post(review_submission),
        )
        .route(
            "/api/programs/{slug}/submissions/{id}/release",
            post(release_submission),
        )
        .route(
            "/api/programs/{slug}/submissions/{id}/release/undo",
            post(undo_release),
        )
        .route(
            "/api/programs/{slug}/manual-hours",
            post(add_manual).get(list_manual),
        )
        .route(
            "/api/programs/{slug}/manual-hours/{id}",
            delete(void_manual),
        )
        .route("/api/programs/{slug}/totals", get(totals))
}

// ---- weeks -----------------------------------------------------------------

/// The Monday (as a day number since 1970-01-01) of the week holding `day`.
/// Day 0 was a Thursday.
fn monday_of(day: i64) -> i64 {
    day - (day + 3).rem_euclid(7)
}

fn date_of(day: i64) -> String {
    ember_core::utc_date(day * 86_400)
}

/// A week, from any `YYYY-MM-DD` date inside it (default: this week).
pub(crate) struct Week {
    monday: i64,
}

impl Week {
    pub(crate) fn parse(raw: Option<&str>) -> Result<Week, (StatusCode, Json<Value>)> {
        let day = match raw.filter(|r| !r.is_empty()) {
            None => now().div_euclid(86_400),
            Some(r) => {
                if r.len() != 10 {
                    return Err(fail(StatusCode::BAD_REQUEST, "week must be YYYY-MM-DD"));
                }
                ember_core::parse_rfc3339(&format!("{r}T00:00:00Z"))
                    .map(|t| t.div_euclid(86_400))
                    .ok_or(fail(StatusCode::BAD_REQUEST, "week must be YYYY-MM-DD"))?
            }
        };
        Ok(Week {
            monday: monday_of(day),
        })
    }
    pub(crate) fn start_date(&self) -> String {
        date_of(self.monday)
    }
    pub(crate) fn end_date(&self) -> String {
        date_of(self.monday + 6)
    }
    /// The Monday's date of the week `weeks` away from this one.
    pub(crate) fn shifted(&self, weeks: i64) -> String {
        date_of(self.monday + 7 * weeks)
    }
    fn start_ts(&self) -> i64 {
        self.monday * 86_400
    }
    fn end_ts(&self) -> i64 {
        (self.monday + 7) * 86_400 - 1
    }
    /// The week a time falls in, as its Monday's date.
    fn of_ts(ts: i64) -> String {
        date_of(monday_of(ts.div_euclid(86_400)))
    }
}

// ---- who is asking -----------------------------------------------------------

pub(crate) struct Program {
    pub(crate) weekly_cap_secs: Option<i64>,
}

/// The program named in the path, if the request's key belongs to it.
fn authorize(
    conn: &Connection,
    headers: &HeaderMap,
    slug: &str,
) -> Result<Program, (StatusCode, Json<Value>)> {
    let key = bearer(headers).ok_or(fail(
        StatusCode::UNAUTHORIZED,
        "this route needs a program key: Authorization: Bearer <key>",
    ))?;
    authorize_key(conn, key, slug)
}

/// The same check for a key given some other way (the review pages' sign-in).
pub(crate) fn authorize_key(
    conn: &Connection,
    key: &str,
    slug: &str,
) -> Result<Program, (StatusCode, Json<Value>)> {
    let key_slug = key_program(conn, key)
        .map_err(internal)?
        .ok_or(fail(StatusCode::UNAUTHORIZED, "unknown or revoked key"))?;
    let Some(key_slug) = key_slug else {
        return Err(fail(
            StatusCode::FORBIDDEN,
            "this key is not tied to a program (make one with `ember-server programs key <slug>`)",
        ));
    };
    if key_slug != slug {
        return Err(fail(
            StatusCode::FORBIDDEN,
            "this key belongs to another program",
        ));
    }
    program(conn, slug)
        .map_err(internal)?
        .ok_or(fail(StatusCode::NOT_FOUND, "no such program"))
}

/// A status and a JSON error, as every route here answers when it refuses.
type Refusal = (StatusCode, Json<Value>);

/// `Some(Some(slug))`: a live key tied to a program. `Some(None)`: a live key
/// tied to none. `None`: no such live key.
fn key_program(conn: &Connection, key: &str) -> rusqlite::Result<Option<Option<String>>> {
    conn.query_row(
        "SELECT program_slug FROM program_keys WHERE key_hash = ?1 AND revoked = 0",
        params![db::hash_token(key)],
        |r| r.get::<_, Option<String>>(0),
    )
    .optional()
}

pub(crate) fn program_settings(conn: &Connection, slug: &str) -> rusqlite::Result<Option<Program>> {
    program(conn, slug)
}

/// Usernames on a program's roster (for the hardware-hours form).
pub(crate) fn roster_usernames(conn: &Connection, slug: &str) -> rusqlite::Result<Vec<String>> {
    Ok(members(conn, slug)?
        .into_iter()
        .map(|m| m.username)
        .collect())
}

fn program(conn: &Connection, slug: &str) -> rusqlite::Result<Option<Program>> {
    conn.query_row(
        "SELECT weekly_cap_secs FROM programs WHERE slug = ?1",
        params![slug],
        |r| {
            Ok(Program {
                weekly_cap_secs: r.get(0)?,
            })
        },
    )
    .optional()
}

// ---- roster ------------------------------------------------------------------

struct Member {
    crew_id: i64,
    crew: String,
    team: String,
    user: i64,
    username: String,
    project: Option<String>,
    suspended: bool,
}

fn members(conn: &Connection, slug: &str) -> rusqlite::Result<Vec<Member>> {
    let mut stmt = conn.prepare(
        "SELECT c.id, c.name, c.team, u.id, u.username, m.project, u.suspended_at IS NOT NULL
         FROM crew_members m
         JOIN crews c ON c.id = m.crew_id
         JOIN users u ON u.id = m.user_id
         WHERE c.program = ?1
         ORDER BY c.team, c.name, u.username",
    )?;
    let rows = stmt.query_map(params![slug], |r| {
        Ok(Member {
            crew_id: r.get(0)?,
            crew: r.get(1)?,
            team: r.get(2)?,
            user: r.get(3)?,
            username: r.get(4)?,
            project: r.get(5)?,
            suspended: r.get(6)?,
        })
    })?;
    rows.collect()
}

fn crew_belongs(conn: &Connection, slug: &str, crew: i64) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM crews WHERE id = ?1 AND program = ?2)",
        params![crew, slug],
        |r| r.get(0),
    )
}

#[derive(Deserialize)]
struct CrewBody {
    name: String,
    team: String,
}

async fn create_crew(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Json(body): Json<CrewBody>,
) -> Reply {
    let conn = db::lock(&s.conn);
    authorize(&conn, &headers, &slug)?;
    let id = make_crew(&conn, &slug, &body.name, &body.team)?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "id": id, "name": body.name.trim(), "team": body.team.trim() })),
    )
        .into_response())
}

/// Make a crew and return its id.
pub(crate) fn make_crew(
    conn: &Connection,
    slug: &str,
    name: &str,
    team: &str,
) -> Result<i64, (StatusCode, Json<Value>)> {
    let (name, team) = (name.trim(), team.trim());
    if name.is_empty() || name.chars().count() > 60 {
        return Err(fail(StatusCode::BAD_REQUEST, "crew name: 1-60 characters"));
    }
    if team.is_empty() || team.chars().count() > 30 {
        return Err(fail(
            StatusCode::BAD_REQUEST,
            "team: 1-30 characters, for example Sun or Moon",
        ));
    }
    let made = conn.execute(
        "INSERT INTO crews (program, name, team, created_at) VALUES (?1, ?2, ?3, ?4)",
        params![slug, name, team, now()],
    );
    match made {
        Ok(_) => Ok(conn.last_insert_rowid()),
        Err(rusqlite::Error::SqliteFailure(f, _))
            if f.code == rusqlite::ErrorCode::ConstraintViolation =>
        {
            Err(fail(StatusCode::CONFLICT, "a crew with that name exists"))
        }
        Err(e) => Err(internal(e)),
    }
}

async fn list_crews(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
) -> Reply {
    let conn = db::lock(&s.conn);
    authorize(&conn, &headers, &slug)?;
    let mut stmt = conn
        .prepare("SELECT id, name, team FROM crews WHERE program = ?1 ORDER BY team, name")
        .map_err(internal)?;
    let crews: Vec<(i64, String, String)> = stmt
        .query_map(params![slug], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .map_err(internal)?
        .collect::<Result<_, _>>()
        .map_err(internal)?;
    let all = members(&conn, &slug).map_err(internal)?;
    let list: Vec<Value> = crews
        .iter()
        .map(|(id, name, team)| {
            let people: Vec<Value> = all
                .iter()
                .filter(|m| m.crew_id == *id)
                .map(|m| {
                    json!({
                        "username": m.username,
                        "project": m.project,
                        "suspended": m.suspended,
                    })
                })
                .collect();
            json!({ "id": id, "name": name, "team": team, "members": people })
        })
        .collect();
    Ok(Json(json!({ "program": slug, "crews": list })).into_response())
}

#[derive(Deserialize)]
struct MemberBody {
    #[serde(default)]
    project: Option<String>,
}

/// Does this look like a Slack id (`U0123ABCDEF`)? Usernames are lowercase, so
/// the two can't be mixed up.
fn slack_shaped(who: &str) -> bool {
    who.len() >= 9
        && who.starts_with(['U', 'W'])
        && who.bytes().any(|b| b.is_ascii_digit())
        && who
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

/// The account an organizer means: an Ember username, or a Slack id. Something
/// that looks like a Slack id is never tried as a username, because anyone can
/// pick a username that spells someone else's id.
fn find_account(conn: &Connection, who: &str) -> Result<(i64, String), (StatusCode, Json<Value>)> {
    let who = who.trim();
    if slack_shaped(who) {
        return db::user_for_slack(conn, who).map_err(internal)?.ok_or(fail(
            StatusCode::NOT_FOUND,
            "no Ember account has that Slack id (they may have signed up without Hack Club sign-in)",
        ));
    }
    let name = who.to_lowercase();
    let user = db::user_id(conn, &name)
        .map_err(internal)?
        .ok_or(fail(StatusCode::NOT_FOUND, "no such Ember username"))?;
    Ok((user, name))
}

/// Add a member, or change their linked project if they are in the crew already.
async fn put_member(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path((slug, crew, who)): Path<(String, i64, String)>,
    Json(body): Json<MemberBody>,
) -> Reply {
    let conn = db::lock(&s.conn);
    authorize(&conn, &headers, &slug)?;
    if !crew_belongs(&conn, &slug, crew).map_err(internal)? {
        return Err(fail(StatusCode::NOT_FOUND, "no such crew"));
    }
    let v = set_member(
        &conn,
        &slug,
        crew,
        &who,
        body.project.as_deref().unwrap_or(""),
    )?;
    Ok(Json(v).into_response())
}

/// Put someone in a crew of this program with a linked project (empty for
/// none), or change the project if they are in that crew already. The caller
/// has checked that the crew belongs to the program.
pub(crate) fn set_member(
    conn: &Connection,
    slug: &str,
    crew: i64,
    who: &str,
    project: &str,
) -> Result<Value, (StatusCode, Json<Value>)> {
    let (user, username) = find_account(conn, who)?;
    let project = Some(project.trim()).filter(|p| !p.is_empty());
    if project.is_some_and(|p| p.len() > 100) {
        return Err(fail(
            StatusCode::BAD_REQUEST,
            "project names must be 1-100 bytes",
        ));
    }
    // One crew per person per program.
    let other: Option<String> = conn
        .query_row(
            "SELECT c.name FROM crew_members m JOIN crews c ON c.id = m.crew_id
             WHERE c.program = ?1 AND m.user_id = ?2 AND c.id != ?3",
            params![slug, user, crew],
            |r| r.get(0),
        )
        .optional()
        .map_err(internal)?;
    if let Some(other) = other {
        return Err(fail(
            StatusCode::CONFLICT,
            format!("that person is already in the crew `{other}`"),
        ));
    }
    conn.execute(
        "INSERT INTO crew_members (crew_id, user_id, project, added_at) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (crew_id, user_id) DO UPDATE SET project = excluded.project",
        params![crew, user, project, now()],
    )
    .map_err(internal)?;
    let mut v = json!({ "crew": crew, "username": username, "project": project });
    if let Some(why) = nothing_to_show(conn, user, project).map_err(internal)? {
        v["warning"] = json!(why);
    }
    Ok(v)
}

/// The username `who` stands for and the crew they are in, if they are on the
/// program's roster.
pub(crate) fn on_roster(
    conn: &Connection,
    slug: &str,
    who: &str,
) -> Result<Option<(String, i64)>, Refusal> {
    let (user, username) = find_account(conn, who)?;
    let crew = members(conn, slug)
        .map_err(internal)?
        .into_iter()
        .find(|m| m.user == user)
        .map(|m| m.crew_id);
    Ok(crew.map(|c| (username, c)))
}

/// Why none of a member's work can show up in the program yet, if so: they have
/// no linked project, or Ember has no time from them under that exact name.
/// Names their other projects, but never a private one.
fn nothing_to_show(
    conn: &Connection,
    user: i64,
    project: Option<&str>,
) -> rusqlite::Result<Option<String>> {
    let Some(project) = project else {
        return Ok(Some(
            "no linked project, so none of their receipts show here".into(),
        ));
    };
    let mut names = db::project_names(conn, user)?;
    let sent: bool = conn
        .prepare_cached("SELECT 1 FROM submissions WHERE user_id = ?1 AND project = ?2")?
        .exists(params![user, project])?;
    if sent || names.iter().any(|n| n == project) {
        return Ok(None);
    }
    let private = db::private_projects(conn, user)?;
    names.retain(|n| !private.contains(n));
    let mut why = format!(
        "Ember has no time from them for a project named exactly `{project}` yet, so nothing shows here"
    );
    if !names.is_empty() {
        let more = names.len().saturating_sub(5);
        let list: Vec<String> = names.iter().take(5).map(|n| format!("`{n}`")).collect();
        why += &format!("; their projects: {}", list.join(", "));
        if more > 0 {
            why += &format!(" and {more} more");
        }
    }
    Ok(Some(why))
}

/// Everyone on the roster whose work can't show up yet, as (username, why).
/// Suspended accounts are left out: they are out of the program anyway.
pub(crate) fn members_with_nothing(
    conn: &Connection,
    slug: &str,
) -> rusqlite::Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    for m in members(conn, slug)?.into_iter().filter(|m| !m.suspended) {
        if let Some(why) = nothing_to_show(conn, m.user, m.project.as_deref())? {
            out.push((m.username, why));
        }
    }
    Ok(out)
}

async fn remove_member(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path((slug, crew, username)): Path<(String, i64, String)>,
) -> Reply {
    let conn = db::lock(&s.conn);
    authorize(&conn, &headers, &slug)?;
    if !crew_belongs(&conn, &slug, crew).map_err(internal)? {
        return Err(fail(StatusCode::NOT_FOUND, "no such crew"));
    }
    take_out(&conn, crew, &username)?;
    Ok(Json(json!({ "removed": username.to_lowercase() })).into_response())
}

/// Take someone out of a crew. Decisions on their receipts stay in the table,
/// so putting them back brings their approved hours back too.
pub(crate) fn take_out(
    conn: &Connection,
    crew: i64,
    username: &str,
) -> Result<(), (StatusCode, Json<Value>)> {
    let removed = conn
        .execute(
            "DELETE FROM crew_members WHERE crew_id = ?1
             AND user_id = (SELECT id FROM users WHERE username = ?2)",
            params![crew, username.to_lowercase()],
        )
        .map_err(internal)?;
    if removed == 0 {
        return Err(fail(
            StatusCode::NOT_FOUND,
            "that person is not in the crew",
        ));
    }
    Ok(())
}

// ---- numbers for one person and week -------------------------------------------

#[derive(Default, Clone, Copy)]
struct Nums {
    credited: i64,
    verified: i64,
    approved: i64,
    manual: i64,
}

impl Nums {
    fn add(&mut self, o: &Nums) {
        self.credited += o.credited;
        self.verified += o.verified;
        self.approved += o.approved;
        self.manual += o.manual;
    }
    fn approved_total(&self) -> i64 {
        self.approved + self.manual
    }
    fn json(&self) -> Value {
        json!({
            "credited_secs": self.credited,
            "verified_secs": self.verified,
            "approved_secs": self.approved,
            "manual_secs": self.manual,
            "approved_total_secs": self.approved_total(),
        })
    }
    /// Averages over `n` (crews or members), to one decimal place.
    fn average(&self, n: usize) -> Value {
        let n = n.max(1) as f64;
        let avg = |v: i64| (v as f64 / n * 10.0).round() / 10.0;
        json!({
            "credited_secs": avg(self.credited),
            "verified_secs": avg(self.verified),
            "approved_secs": avg(self.approved),
            "manual_secs": avg(self.manual),
            "approved_total_secs": avg(self.approved_total()),
        })
    }
}

fn credited_in_week(
    conn: &Connection,
    user: i64,
    project: &str,
    week: &Week,
) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT COALESCE(SUM(credited_secs), 0) FROM days
         WHERE user_id = ?1 AND project = ?2 AND date >= ?3 AND date <= ?4",
        params![user, project, week.start_date(), week.end_date()],
        |r| r.get(0),
    )
}

/// Receipt-backed time of submissions that end in the week. Receipts whose
/// windows overlap count once, like everywhere else.
fn verified_in_week(
    conn: &Connection,
    user: i64,
    project: &str,
    week: &Week,
) -> rusqlite::Result<i64> {
    let mut stmt = conn.prepare(
        "SELECT win_from, win_to, verified_secs, verified_intervals FROM submissions
         WHERE user_id = ?1 AND project = ?2 AND verified_secs > 0
           AND win_to >= ?3 AND win_to <= ?4 ORDER BY created_at, id",
    )?;
    let rows = stmt.query_map(
        params![user, project, week.start_ts(), week.end_ts()],
        |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, Option<String>>(3)?,
            ))
        },
    )?;
    // New receipts store only the stretches no earlier receipt has, so they
    // are added as they are; only old ones (no stretches) are skipped on overlap.
    let mut stretches: Vec<(i64, i64)> = Vec::new();
    let mut counted: Vec<(i64, i64)> = Vec::new();
    let mut total = 0;
    for row in rows {
        let (from, to, secs, text) = row?;
        match text.and_then(|t| serde_json::from_str::<Vec<(i64, i64)>>(&t).ok()) {
            Some(v) => stretches.extend(v),
            None => {
                if !counted.iter().any(|(f, t)| from <= *t && *f <= to) {
                    total += secs;
                    counted.push((from, to));
                }
            }
        }
    }
    let union = ember_core::intervals::merge(stretches);
    Ok(total + ember_core::intervals::total(&union))
}

/// Approved seconds for a person and week: the latest decision on each
/// submission, if it is an approval.
fn approved_in_week(
    conn: &Connection,
    slug: &str,
    user: i64,
    week_start: &str,
    except_submission: Option<&str>,
) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT COALESCE(SUM(a.approved_secs), 0) FROM approvals a
         WHERE a.program = ?1 AND a.user_id = ?2 AND a.week = ?3 AND a.decision = 'approved'
           AND a.submission_id != ?4
           AND a.id = (SELECT MAX(b.id) FROM approvals b
                       WHERE b.program = a.program AND b.submission_id = a.submission_id)",
        params![slug, user, week_start, except_submission.unwrap_or("")],
        |r| r.get(0),
    )
}

fn manual_in_week(
    conn: &Connection,
    slug: &str,
    user: i64,
    week_start: &str,
) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT COALESCE(SUM(secs), 0) FROM manual_hours
         WHERE program = ?1 AND user_id = ?2 AND week = ?3 AND voided_at IS NULL",
        params![slug, user, week_start],
        |r| r.get(0),
    )
}

fn member_nums(conn: &Connection, slug: &str, m: &Member, week: &Week) -> rusqlite::Result<Nums> {
    let start = week.start_date();
    let (credited, verified) = match &m.project {
        Some(p) => (
            credited_in_week(conn, m.user, p, week)?,
            // Holds this program released count here and nowhere else.
            verified_in_week(conn, m.user, p, week)?
                + Releases::load(conn, slug, m.user)?.added(
                    conn,
                    m.user,
                    p,
                    week.start_ts(),
                    week.end_ts(),
                )?,
        ),
        None => (0, 0),
    };
    Ok(Nums {
        credited,
        verified,
        approved: approved_in_week(conn, slug, m.user, &start, None)?,
        manual: manual_in_week(conn, slug, m.user, &start)?,
    })
}

/// Everyone on the roster with their hours over the whole program, not one
/// week. Suspended accounts are listed with no numbers. `only`: one username.
pub(crate) fn roster(
    conn: &Connection,
    slug: &str,
    only: Option<&str>,
) -> rusqlite::Result<Vec<Value>> {
    let _read = match conn.is_autocommit() {
        true => Some(conn.unchecked_transaction()?),
        false => None,
    };
    let mut out = Vec::new();
    for m in members(conn, slug)? {
        if only.is_some_and(|o| o != m.username) {
            continue;
        }
        let mut v = json!({
            "username": m.username,
            "crew_id": m.crew_id,
            "crew": m.crew,
            "team": m.team,
            "project": m.project,
            "suspended": m.suspended,
        });
        if !m.suspended {
            let waiting = receipts_of(conn, slug, &m, Span::Waiting)?;
            let ready: i64 = waiting
                .iter()
                .map(|s| s["verified_secs"].as_i64().unwrap_or(0))
                .sum();
            let credited: i64 = conn.query_row(
                "SELECT COALESCE(SUM(credited_secs), 0) FROM days
                 WHERE user_id = ?1 AND project = ?2",
                params![m.user, m.project],
                |r| r.get(0),
            )?;
            let approved: i64 = conn.query_row(
                "SELECT COALESCE(SUM(a.approved_secs), 0) FROM approvals a
                 WHERE a.program = ?1 AND a.user_id = ?2 AND a.decision = 'approved'
                   AND a.id = (SELECT MAX(b.id) FROM approvals b
                               WHERE b.program = a.program AND b.submission_id = a.submission_id)",
                params![slug, m.user],
                |r| r.get(0),
            )?;
            let manual: i64 = conn.query_row(
                "SELECT COALESCE(SUM(secs), 0) FROM manual_hours
                 WHERE program = ?1 AND user_id = ?2 AND voided_at IS NULL",
                params![slug, m.user],
                |r| r.get(0),
            )?;
            v["credited_secs"] = json!(credited);
            v["waiting_receipts"] = json!(waiting.len());
            v["waiting_secs"] = json!(ready);
            v["approved_secs"] = json!(approved);
            v["manual_secs"] = json!(manual);
            v["approved_total_secs"] = json!(approved + manual);
            if let Some(why) = nothing_to_show(conn, m.user, m.project.as_deref())? {
                v["warning"] = json!(why);
            }
        }
        out.push(v);
    }
    Ok(out)
}

async fn list_members(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
) -> Reply {
    let conn = db::lock(&s.conn);
    authorize(&conn, &headers, &slug)?;
    let list = roster(&conn, &slug, None).map_err(internal)?;
    Ok(Json(json!({ "program": slug, "members": list })).into_response())
}

// ---- submissions to review -------------------------------------------------------

#[derive(Deserialize)]
struct WeekQuery {
    week: Option<String>,
    crew: Option<i64>,
    /// `pending`, `approved` or `rejected`.
    status: Option<String>,
}

struct Sub {
    id: String,
    created_at: i64,
    claimed: i64,
    win_from: i64,
    win_to: i64,
    review: String,
    project: String,
}

/// Which submissions to list: those whose window ends in a week, every one,
/// or every one the program hasn't decided yet.
#[derive(Clone, Copy)]
pub(crate) enum Span<'a> {
    Week(&'a Week),
    All,
    Waiting,
}

const SUB_COLUMNS: &str = "id, created_at, claimed_secs, win_from, win_to, review, project";

fn sub_row(r: &rusqlite::Row) -> rusqlite::Result<Sub> {
    Ok(Sub {
        id: r.get(0)?,
        created_at: r.get(1)?,
        claimed: r.get(2)?,
        win_from: r.get(3)?,
        win_to: r.get(4)?,
        review: r.get(5)?,
        project: r.get(6)?,
    })
}

/// A person's receipts for their linked project. Unless only the waiting ones
/// are asked for, the list also has the ones this
/// program already decided for a project they were linked to before, so linking
/// someone's next project never drops hours that were approved.
fn submissions_for(
    conn: &Connection,
    slug: &str,
    user: i64,
    project: Option<&str>,
    span: Span,
) -> rusqlite::Result<Vec<Sub>> {
    let (from, to) = match span {
        Span::Week(week) => (week.start_ts(), week.end_ts()),
        Span::All | Span::Waiting => (i64::MIN, i64::MAX),
    };
    match span {
        Span::Week(_) | Span::All => conn
            .prepare_cached(&format!(
                "SELECT {SUB_COLUMNS} FROM submissions s
                 WHERE user_id = ?1 AND win_to >= ?3 AND win_to <= ?4
                   AND (project = ?2 OR EXISTS (
                     SELECT 1 FROM approvals WHERE program = ?5 AND submission_id = s.id))
                 ORDER BY created_at, id"
            ))?
            .query_map(params![user, project, from, to, slug], sub_row)?
            .collect(),
        Span::Waiting => conn
            .prepare_cached(&format!(
                "SELECT {SUB_COLUMNS} FROM submissions s
                 WHERE user_id = ?1 AND project = ?2 AND NOT EXISTS (
                     SELECT 1 FROM approvals WHERE program = ?3 AND submission_id = s.id)
                 ORDER BY created_at, id"
            ))?
            .query_map(params![user, project, slug], sub_row)?
            .collect(),
    }
}

/// The latest decision on a submission, if any.
fn decision(conn: &Connection, slug: &str, id: &str) -> rusqlite::Result<Option<Value>> {
    conn.prepare_cached(
        "SELECT decision, approved_secs, note, reviewer, override_reason, at FROM approvals
         WHERE program = ?1 AND submission_id = ?2 ORDER BY id DESC LIMIT 1",
    )?
    .query_row(params![slug, id], |r| {
        Ok(json!({
            "decision": r.get::<_, String>(0)?,
            "approved_secs": r.get::<_, i64>(1)?,
            "note": r.get::<_, String>(2)?,
            "reviewer": r.get::<_, String>(3)?,
            "override_reason": r.get::<_, Option<String>>(4)?,
            "at": r.get::<_, i64>(5)?,
        }))
    })
    .optional()
}

async fn list_submissions(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Query(q): Query<WeekQuery>,
) -> Reply {
    let week = Week::parse(q.week.as_deref())?;
    let conn = db::lock(&s.conn);
    authorize(&conn, &headers, &slug)?;
    let mut subs = queue(&conn, &slug, Span::Week(&week), q.crew, q.status.as_deref())?;
    for sub in &mut subs {
        let id = sub["id"].as_str().unwrap_or_default().to_string();
        let text =
            justification(&conn, &slug, &id, &s.public_url, &sub["decision"]).map_err(internal)?;
        sub["justification"] = json!(text);
    }
    Ok(Json(json!({
        "justification_field": crate::card::JUSTIFICATION_FIELD,
        "hours_field": crate::card::HOURS_FIELD,
        "program": slug,
        "week_start": week.start_date(),
        "week_end": week.end_date(),
        "submissions": subs,
    }))
    .into_response())
}

/// Submissions from roster members for their linked projects, and in a week
/// also those decided before a member's link was changed.
pub(crate) fn queue(
    conn: &Connection,
    slug: &str,
    span: Span,
    crew: Option<i64>,
    status: Option<&str>,
) -> Result<Vec<Value>, (StatusCode, Json<Value>)> {
    if let Some(st) = status {
        if !["pending", "approved", "rejected"].contains(&st) {
            return Err(fail(
                StatusCode::BAD_REQUEST,
                "status: pending, approved or rejected",
            ));
        }
    }
    // One read transaction for the whole list, not one for each small query.
    let _read = match conn.is_autocommit() {
        true => Some(conn.unchecked_transaction().map_err(internal)?),
        false => None,
    };
    let mut out = Vec::new();
    for m in members(conn, slug).map_err(internal)? {
        if m.suspended {
            continue;
        }
        if crew.is_some_and(|c| c != m.crew_id) {
            continue;
        }
        let subs = receipts_of(conn, slug, &m, span).map_err(internal)?;
        out.extend(
            subs.into_iter()
                .filter(|v| status.is_none_or(|st| v["state"] == st)),
        );
    }
    Ok(out)
}

fn receipts_of(
    conn: &Connection,
    slug: &str,
    m: &Member,
    span: Span,
) -> rusqlite::Result<Vec<Value>> {
    let subs = submissions_for(conn, slug, m.user, m.project.as_deref(), span)?;
    if subs.is_empty() {
        return Ok(Vec::new());
    }
    let releases = Releases::load(conn, slug, m.user)?;
    subs.iter()
        .map(|sub| sub_json(conn, slug, m, &releases, sub))
        .collect()
}

/// Every receipt one member has in the program, waiting and decided, newest first.
pub(crate) fn member_receipts(
    conn: &Connection,
    slug: &str,
    username: &str,
) -> rusqlite::Result<Vec<Value>> {
    let Some(m) = members(conn, slug)?
        .into_iter()
        .find(|m| m.username == username && !m.suspended)
    else {
        return Ok(Vec::new());
    };
    let mut list = receipts_of(conn, slug, &m, Span::All)?;
    list.sort_by_key(|s| std::cmp::Reverse(s["window_to"].as_i64().unwrap_or(0)));
    Ok(list)
}

/// A receipt loaded for its card as one program sees it: with that program's
/// releases applied and its verified time.
pub(crate) fn loaded_for(
    conn: &Connection,
    slug: &str,
    id: &str,
) -> rusqlite::Result<Option<crate::card::Loaded>> {
    let Some(mut l) = crate::card::load(conn, id)? else {
        return Ok(None);
    };
    let releases = Releases::load(conn, slug, l.sub.user)?;
    releases.apply(id, &mut l.stored);
    l.sub.verified_secs = releases.verified(conn, id)?;
    Ok(Some(l))
}

/// The text for the "Override Hours Spent Justification" field, as
/// `card::program_text` gives it.
fn justification(
    conn: &Connection,
    slug: &str,
    id: &str,
    public_url: &str,
    decision: &Value,
) -> rusqlite::Result<Option<String>> {
    Ok(loaded_for(conn, slug, id)?
        .and_then(|l| crate::card::program_text(&l.input(public_url), decision)))
}

/// One submission as the review list and pages show it.
fn sub_json(
    conn: &Connection,
    slug: &str,
    m: &Member,
    releases: &Releases,
    sub: &Sub,
) -> rusqlite::Result<Value> {
    let project = sub.project.as_str();
    let dec = decision(conn, slug, &sub.id)?;
    let state = match dec.as_ref().and_then(|d| d["decision"].as_str()) {
        Some("approved") => "approved",
        Some(_) => "rejected",
        None => "pending",
    };
    let mut review: Value = serde_json::from_str(&sub.review).unwrap_or_default();
    releases.apply(&sub.id, &mut review);
    let verified = releases.verified(conn, &sub.id)?;
    Ok(json!({
                "id": sub.id,
                "url": format!("/s/{}", sub.id),
                "username": m.username,
                "crew": m.crew,
                "team": m.team,
                "project": project,
                "created_at": sub.created_at,
                "window_from": sub.win_from,
                "window_to": sub.win_to,
                "claimed_secs": sub.claimed,
                "supported_secs": review["review"]["recomputed_secs"].as_i64().unwrap_or(0),
                "verified_secs": verified,
                "flags": review["review"]["flags"],
                "notes": review["review"]
                    .get("notes")
                    .filter(|n| n.is_array())
                    .cloned()
                    .unwrap_or_else(|| json!([])),
                "held": crate::db::review_held(&review),
                "can_release": release::can_release(&review),
                "released_at": release::released_at(&review),
                // This program's last release or undo. Another program's never shows.
                "release": release::latest(conn, slug, &sub.id)?,
                "card": crate::card::public_card(
                    &review,
                    crate::db::is_private(conn, m.user, project)?,
                ),
                "state": state,
                "decision": dec,
    }))
}

/// One submission of a roster member, as in `queue`.
pub(crate) fn queue_item(
    conn: &Connection,
    slug: &str,
    id: &str,
) -> Result<Value, (StatusCode, Json<Value>)> {
    let (member, _, _) = roster_submission(conn, slug, id)?;
    let sub = conn
        .query_row(
            &format!("SELECT {SUB_COLUMNS} FROM submissions WHERE id = ?1"),
            params![id],
            sub_row,
        )
        .map_err(internal)?;
    let releases = Releases::load(conn, slug, member.user).map_err(internal)?;
    sub_json(conn, slug, &member, &releases, &sub).map_err(internal)
}

/// The id of the latest decision on a submission here, or 0. A review form
/// carries it, so a decision made since the form was opened is noticed.
pub(crate) fn last_decision(conn: &Connection, slug: &str, id: &str) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT COALESCE(MAX(id), 0) FROM approvals WHERE program = ?1 AND submission_id = ?2",
        params![slug, id],
        |r| r.get(0),
    )
}

/// Seconds already approved for a receipt's owner in the receipt's week, not
/// counting the receipt itself, and that week.
pub(crate) fn approved_beside(
    conn: &Connection,
    slug: &str,
    id: &str,
) -> Result<(i64, Week), (StatusCode, Json<Value>)> {
    let (member, win_to, _) = roster_submission(conn, slug, id)?;
    let start = Week::of_ts(win_to);
    let secs = approved_in_week(conn, slug, member.user, &start, Some(id)).map_err(internal)?
        + manual_in_week(conn, slug, member.user, &start).map_err(internal)?;
    Ok((secs, Week::parse(Some(&start))?))
}

/// A receipt's owner's other receipts for the same project, newest first, with
/// this program's decision on each.
pub(crate) fn other_receipts(
    conn: &Connection,
    slug: &str,
    id: &str,
    limit: i64,
) -> rusqlite::Result<Vec<Value>> {
    let mut stmt = conn.prepare(
        "SELECT o.id, o.win_from, o.win_to FROM submissions s
         JOIN submissions o ON o.user_id = s.user_id AND o.project = s.project AND o.id != s.id
         WHERE s.id = ?1 ORDER BY o.created_at DESC, o.id LIMIT ?2",
    )?;
    let rows: Vec<(String, i64, i64)> = stmt
        .query_map(params![id, limit], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?
        .collect::<Result<_, _>>()?;
    rows.into_iter()
        .map(|(id, from, to)| {
            Ok(json!({
                "window_from": from,
                "window_to": to,
                "decision": decision(conn, slug, &id)?,
                "id": id,
            }))
        })
        .collect()
}

/// The part of a receipt's own time that counts on other receipts for the same
/// project instead of on it: (id, seconds), oldest first. Each minute counts on
/// one receipt only, whatever was decided about that one.
pub(crate) fn counted_elsewhere(
    conn: &Connection,
    slug: &str,
    id: &str,
) -> rusqlite::Result<Vec<(String, i64)>> {
    let Some((user, project, own)) = conn
        .query_row(
            "SELECT user_id, project, intervals FROM submissions WHERE id = ?1",
            params![id],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            },
        )
        .optional()?
    else {
        return Ok(Vec::new());
    };
    let own: Vec<(i64, i64)> = own
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    if own.is_empty() {
        return Ok(Vec::new());
    }
    let releases = Releases::load(conn, slug, user)?;
    let others: Vec<String> = conn
        .prepare(
            "SELECT o.id FROM submissions o, submissions s
             WHERE s.id = ?1 AND o.id != s.id AND o.user_id = ?2 AND o.project = ?3
               AND o.win_from <= s.win_to AND o.win_to >= s.win_from
             ORDER BY o.created_at, o.id",
        )?
        .query_map(params![id, user, project], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let mut out = Vec::new();
    for other in others {
        let secs = ember_core::intervals::overlap(&own, &releases.counted(conn, &other)?);
        if secs > 0 {
            out.push((other, secs));
        }
    }
    Ok(out)
}

/// The repository linked to a receipt's project, unless the project is private.
pub(crate) fn public_repo(conn: &Connection, id: &str) -> rusqlite::Result<Option<String>> {
    conn.prepare_cached(
        "SELECT r.repo_url FROM submissions s
         JOIN project_repos r ON r.user_id = s.user_id AND r.project = s.project
         WHERE s.id = ?1 AND NOT EXISTS (
             SELECT 1 FROM private_projects p
             WHERE p.user_id = s.user_id AND p.project = s.project)",
    )?
    .query_row(params![id], |r| r.get(0))
    .optional()
}

/// A program's crews, as (id, name).
pub(crate) fn crew_names(conn: &Connection, slug: &str) -> rusqlite::Result<Vec<(i64, String)>> {
    conn.prepare("SELECT id, name FROM crews WHERE program = ?1 ORDER BY team, name")?
        .query_map(params![slug], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect()
}

/// The notes a reviewer wrote last with their decisions, newest first.
pub(crate) fn recent_notes(
    conn: &Connection,
    slug: &str,
    reviewer: &str,
) -> rusqlite::Result<Vec<String>> {
    conn.prepare(
        "SELECT note FROM approvals WHERE program = ?1 AND reviewer = ?2
         GROUP BY note ORDER BY MAX(id) DESC LIMIT 8",
    )?
    .query_map(params![slug, reviewer], |r| r.get(0))?
    .collect()
}

// ---- approving ---------------------------------------------------------------------

#[derive(Deserialize)]
pub(crate) struct ReviewBody {
    /// `approve` or `reject`.
    pub(crate) decision: String,
    /// Defaults to the submission's verified time.
    pub(crate) approved_secs: Option<i64>,
    pub(crate) note: String,
    pub(crate) reviewer: String,
    /// Needed to approve more than `verified_secs`.
    pub(crate) override_reason: Option<String>,
}

/// A short piece of free text: trimmed, not empty, at most `max` characters.
fn text(raw: &str, max: usize, what: &str) -> Result<String, (StatusCode, Json<Value>)> {
    let t = raw.trim();
    if t.is_empty() || t.chars().count() > max {
        return Err(fail(
            StatusCode::BAD_REQUEST,
            format!("{what}: 1-{max} characters"),
        ));
    }
    Ok(t.to_string())
}

/// Reject a change that would take someone past the program's weekly cap.
fn check_cap(cap: Option<i64>, already: i64, adding: i64) -> Result<(), (StatusCode, Json<Value>)> {
    let Some(cap) = cap else { return Ok(()) };
    // A sum that overflows is over any cap.
    if already.checked_add(adding).is_none_or(|sum| sum > cap) {
        let left = (cap - already).max(0);
        return Err(fail(
            StatusCode::CONFLICT,
            format!(
                "this program caps approved time at {} s ({:.1} h) per person per week; {left} s ({:.1} h) is left this week",
                cap,
                cap as f64 / 3600.0,
                left as f64 / 3600.0
            ),
        ));
    }
    Ok(())
}

async fn review_submission(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path((slug, id)): Path<(String, String)>,
    Json(body): Json<ReviewBody>,
) -> Reply {
    let conn = db::lock(&s.conn);
    let prog = authorize(&conn, &headers, &slug)?;
    let mut v = decide(&conn, &slug, &prog, &id, &body)?;
    let text = justification(&conn, &slug, &id, &s.public_url, &v).map_err(internal)?;
    v["justification"] = json!(text);
    Ok((StatusCode::CREATED, Json(v)).into_response())
}

/// Record a decision on a submission. The JSON API and the review pages both
/// come through here, so they follow the same rules.
pub(crate) fn decide(
    conn: &Connection,
    slug: &str,
    prog: &Program,
    id: &str,
    body: &ReviewBody,
) -> Result<Value, (StatusCode, Json<Value>)> {
    let note = text(&body.note, 1_000, "note")?;
    let reviewer = text(&body.reviewer, 60, "reviewer")?;
    let approve = match body.decision.as_str() {
        "approve" => true,
        "reject" => false,
        _ => {
            return Err(fail(
                StatusCode::BAD_REQUEST,
                "decision must be approve or reject",
            ))
        }
    };
    let (member, win_to, verified) = roster_submission(conn, slug, id)?;
    let user = member.user;
    let week = Week::of_ts(win_to);

    let (approved_secs, override_reason) = if approve {
        let secs = body.approved_secs.unwrap_or(verified);
        if secs <= 0 {
            return Err(fail(
                StatusCode::BAD_REQUEST,
                "approved_secs must be more than 0 (use reject to approve nothing)",
            ));
        }
        let reason = body
            .override_reason
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty());
        if secs > verified {
            let Some(reason) = reason else {
                return Err(fail(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "approved_secs is more than verified_secs ({verified}); give an override_reason to approve more"
                    ),
                ));
            };
            if reason.chars().count() > 500 {
                return Err(fail(
                    StatusCode::BAD_REQUEST,
                    "override_reason: at most 500 characters",
                ));
            }
        }
        let already = approved_in_week(conn, slug, user, &week, Some(id)).map_err(internal)?
            + manual_in_week(conn, slug, user, &week).map_err(internal)?;
        check_cap(prog.weekly_cap_secs, already, secs)?;
        (secs, reason.filter(|_| secs > verified).map(str::to_string))
    } else {
        (0, None)
    };
    let at = now();
    conn.execute(
        "INSERT INTO approvals (program, submission_id, user_id, week, decision, approved_secs,
                                verified_secs, override_reason, note, reviewer, at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            slug,
            id,
            user,
            week,
            if approve { "approved" } else { "rejected" },
            approved_secs,
            verified,
            override_reason,
            note,
            reviewer,
            at
        ],
    )
    .map_err(internal)?;
    Ok(json!({
            "submission": id,
            "username": member.username,
            "week_start": week,
            "decision": if approve { "approved" } else { "rejected" },
            "approved_secs": approved_secs,
            "verified_secs": verified,
            "override_reason": override_reason,
            "note": note,
            "reviewer": reviewer,
            "at": at,
    }))
}

/// A submission this program may act on: one from a roster member whose account
/// is not suspended, for their linked project or already decided here. Returns the member, the end
/// of the receipt's window and its verified seconds in this program.
fn roster_submission(
    conn: &Connection,
    slug: &str,
    id: &str,
) -> Result<(Member, i64, i64), (StatusCode, Json<Value>)> {
    let sub = conn
        .query_row(
            "SELECT user_id, project, win_to FROM submissions WHERE id = ?1",
            params![id],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            },
        )
        .optional()
        .map_err(internal)?
        .ok_or(fail(StatusCode::NOT_FOUND, "no such submission"))?;
    let (user, project, win_to) = sub;
    let decided = last_decision(conn, slug, id).map_err(internal)? > 0;
    let member = members(conn, slug)
        .map_err(internal)?
        .into_iter()
        .find(|m| m.user == user)
        .filter(|m| m.project.as_deref() == Some(project.as_str()) || decided)
        .ok_or(fail(
            StatusCode::NOT_FOUND,
            "that submission is not for a roster member's linked project",
        ))?;
    if member.suspended {
        return Err(fail(StatusCode::CONFLICT, "that account is suspended"));
    }
    let verified = Releases::load(conn, slug, user)
        .and_then(|r| r.verified(conn, id))
        .map_err(internal)?;
    Ok((member, win_to, verified))
}

// ---- releasing a hold --------------------------------------------------------------

#[derive(Deserialize)]
pub(crate) struct ReleaseBody {
    pub(crate) reason: String,
    pub(crate) reviewer: String,
}

async fn release_submission(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path((slug, id)): Path<(String, String)>,
    Json(body): Json<ReleaseBody>,
) -> Reply {
    let conn = db::lock(&s.conn);
    authorize(&conn, &headers, &slug)?;
    let v = release_hold(&conn, &slug, &id, &body, false)?;
    Ok((StatusCode::CREATED, Json(v)).into_response())
}

async fn undo_release(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path((slug, id)): Path<(String, String)>,
    Json(body): Json<ReleaseBody>,
) -> Reply {
    let conn = db::lock(&s.conn);
    authorize(&conn, &headers, &slug)?;
    let v = release_hold(&conn, &slug, &id, &body, true)?;
    Ok((StatusCode::CREATED, Json(v)).into_response())
}

/// Release a held receipt for this program, or undo that. The JSON API and the
/// review pages both come through here.
pub(crate) fn release_hold(
    conn: &Connection,
    slug: &str,
    id: &str,
    body: &ReleaseBody,
    undo: bool,
) -> Result<Value, (StatusCode, Json<Value>)> {
    let reason = text(&body.reason, 1_000, "reason")?;
    let reviewer = text(&body.reviewer, 60, "reviewer")?;
    let (member, _, _) = roster_submission(conn, slug, id)?;
    // A program key says which program is asking, not who: the name is typed in.
    // This stops the owner signing as themselves; the log shows the rest.
    if reviewer
        .trim_start_matches('@')
        .trim()
        .eq_ignore_ascii_case(&member.username)
    {
        return Err(fail(
            StatusCode::FORBIDDEN,
            "you can't release a hold on your own receipt, or undo it: ask another reviewer",
        ));
    }
    let act = release::Act {
        slug,
        id,
        user: member.user,
        reason: &reason,
        reviewer: &reviewer,
        at: now(),
    };
    let done = if undo {
        release::undo(conn, &act)
    } else {
        release::release(conn, &act).map(|_| ())
    };
    done.map_err(|(code, msg)| fail(code, msg))?;
    let (_, _, verified) = roster_submission(conn, slug, id)?;
    // Undoing a release doesn't change a decision: only a reviewer does that.
    let approved = decision(conn, slug, id)
        .map_err(internal)?
        .map_or(0, |d| d["approved_secs"].as_i64().unwrap_or(0));
    Ok(json!({
        "submission": id,
        "username": member.username,
        "action": if undo { "undo" } else { "release" },
        "verified_secs": verified,
        "approved_secs": approved,
        "reason": reason,
        "reviewer": reviewer,
        "at": act.at,
    }))
}

// ---- manual (hardware) hours -----------------------------------------------------------

#[derive(Deserialize)]
pub(crate) struct ManualBody {
    pub(crate) username: String,
    /// Any date in the week, `YYYY-MM-DD`.
    pub(crate) week: String,
    pub(crate) hours: f64,
    pub(crate) evidence_url: String,
    pub(crate) note: String,
    pub(crate) reviewer: String,
}

/// An https link with a host and no spaces or control characters.
fn valid_evidence_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    url.len() <= 500
        && !host.is_empty()
        && host.contains('.')
        && !url.chars().any(|c| c.is_whitespace() || c.is_control())
}

async fn add_manual(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Json(body): Json<ManualBody>,
) -> Reply {
    let conn = db::lock(&s.conn);
    let prog = authorize(&conn, &headers, &slug)?;
    let v = add_hours(&conn, &slug, &prog, &body)?;
    Ok((StatusCode::CREATED, Json(v)).into_response())
}

/// Record manual (hardware) hours. Shared by the JSON API and the review pages.
pub(crate) fn add_hours(
    conn: &Connection,
    slug: &str,
    prog: &Program,
    body: &ManualBody,
) -> Result<Value, (StatusCode, Json<Value>)> {
    let note = text(&body.note, 1_000, "note")?;
    let reviewer = text(&body.reviewer, 60, "reviewer")?;
    let week = Week::parse(Some(&body.week))?;
    if !valid_evidence_url(body.evidence_url.trim()) {
        return Err(fail(
            StatusCode::BAD_REQUEST,
            "evidence_url must be an https link (a Lapse timelapse link, for example)",
        ));
    }
    if !(body.hours.is_finite() && body.hours > 0.0 && body.hours <= 80.0) {
        return Err(fail(
            StatusCode::BAD_REQUEST,
            "hours must be more than 0 and at most 80",
        ));
    }
    let secs = (body.hours * 3600.0).round() as i64;
    let username = body.username.trim().to_lowercase();
    let member = members(conn, slug)
        .map_err(internal)?
        .into_iter()
        .find(|m| m.username == username)
        .ok_or(fail(
            StatusCode::NOT_FOUND,
            "that person is not on the roster",
        ))?;
    if member.suspended {
        return Err(fail(StatusCode::CONFLICT, "that account is suspended"));
    }
    let start = week.start_date();
    let already = approved_in_week(conn, slug, member.user, &start, None).map_err(internal)?
        + manual_in_week(conn, slug, member.user, &start).map_err(internal)?;
    check_cap(prog.weekly_cap_secs, already, secs)?;
    let at = now();
    conn.execute(
        "INSERT INTO manual_hours (program, user_id, week, secs, evidence_url, note, reviewer, at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            slug,
            member.user,
            start,
            secs,
            body.evidence_url.trim(),
            note,
            reviewer,
            at
        ],
    )
    .map_err(internal)?;
    Ok(json!({
            "id": conn.last_insert_rowid(),
            "label": MANUAL_LABEL,
            "username": username,
            "week_start": start,
            "manual_secs": secs,
            "evidence_url": body.evidence_url.trim(),
            "note": note,
            "reviewer": reviewer,
            "at": at,
    }))
}

async fn list_manual(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Query(q): Query<WeekQuery>,
) -> Reply {
    let week = Week::parse(q.week.as_deref())?;
    let conn = db::lock(&s.conn);
    authorize(&conn, &headers, &slug)?;
    let mut stmt = conn
        .prepare(
            "SELECT h.id, u.username, h.secs, h.evidence_url, h.note, h.reviewer, h.at, h.voided_at
             FROM manual_hours h JOIN users u ON u.id = h.user_id
             WHERE h.program = ?1 AND h.week = ?2 ORDER BY h.id",
        )
        .map_err(internal)?;
    let rows: Vec<Value> = stmt
        .query_map(params![slug, week.start_date()], |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "label": MANUAL_LABEL,
                "username": r.get::<_, String>(1)?,
                "manual_secs": r.get::<_, i64>(2)?,
                "evidence_url": r.get::<_, String>(3)?,
                "note": r.get::<_, String>(4)?,
                "reviewer": r.get::<_, String>(5)?,
                "at": r.get::<_, i64>(6)?,
                "voided_at": r.get::<_, Option<i64>>(7)?,
            }))
        })
        .map_err(internal)?
        .collect::<Result<_, _>>()
        .map_err(internal)?;
    Ok(Json(json!({
        "program": slug,
        "week_start": week.start_date(),
        "manual_hours": rows,
    }))
    .into_response())
}

/// Take a manual entry out of the totals. The row stays, marked with the time.
async fn void_manual(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path((slug, id)): Path<(String, i64)>,
) -> Reply {
    let conn = db::lock(&s.conn);
    authorize(&conn, &headers, &slug)?;
    let n = conn
        .execute(
            "UPDATE manual_hours SET voided_at = ?1
             WHERE id = ?2 AND program = ?3 AND voided_at IS NULL",
            params![now(), id, slug],
        )
        .map_err(internal)?;
    if n == 0 {
        return Err(fail(
            StatusCode::NOT_FOUND,
            "no such open manual entry for this program",
        ));
    }
    Ok(Json(json!({ "voided": id })).into_response())
}

// ---- totals ---------------------------------------------------------------------------------

async fn totals(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Query(q): Query<WeekQuery>,
) -> Reply {
    let week = Week::parse(q.week.as_deref())?;
    let conn = db::lock(&s.conn);
    let prog = authorize(&conn, &headers, &slug)?;
    Ok(Json(week_totals(&conn, &slug, &prog, &week)?).into_response())
}

/// The week's numbers per member, crew and team.
pub(crate) fn week_totals(
    conn: &Connection,
    slug: &str,
    prog: &Program,
    week: &Week,
) -> Result<Value, (StatusCode, Json<Value>)> {
    let all = members(conn, slug).map_err(internal)?;
    let mut stmt = conn
        .prepare("SELECT id, name, team FROM crews WHERE program = ?1 ORDER BY team, name")
        .map_err(internal)?;
    let crews: Vec<(i64, String, String)> = stmt
        .query_map(params![slug], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .map_err(internal)?
        .collect::<Result<_, _>>()
        .map_err(internal)?;

    let mut crew_json = Vec::new();
    // Per team: summed numbers, crews that have someone active, active people.
    let mut teams: Vec<(String, Nums, usize, usize)> = Vec::new();
    for (id, name, team) in &crews {
        let mut sum = Nums::default();
        let mut people = Vec::new();
        let mut active = 0;
        let mut suspended = 0;
        for m in all.iter().filter(|m| m.crew_id == *id) {
            // Suspended accounts are left out of every number.
            if m.suspended {
                suspended += 1;
                continue;
            }
            let n = member_nums(conn, slug, m, week).map_err(internal)?;
            sum.add(&n);
            active += 1;
            let mut j = n.json();
            j["username"] = json!(m.username);
            j["project"] = json!(m.project);
            people.push(j);
        }
        let mut cj = sum.json();
        cj["id"] = json!(id);
        cj["name"] = json!(name);
        cj["team"] = json!(team);
        cj["members"] = json!(people);
        cj["active_members"] = json!(active);
        cj["excluded_suspended"] = json!(suspended);
        cj["average_per_member"] = sum.average(active);
        crew_json.push(cj);
        match teams.iter_mut().find(|t| t.0 == *team) {
            Some(t) => {
                t.1.add(&sum);
                t.2 += usize::from(active > 0);
                t.3 += active;
            }
            None => teams.push((team.clone(), sum, usize::from(active > 0), active)),
        }
    }
    let team_json: Vec<Value> = teams
        .iter()
        .map(|(team, sum, crews, people)| {
            let mut tj = sum.json();
            tj["team"] = json!(team);
            tj["active_crews"] = json!(crews);
            tj["active_members"] = json!(people);
            tj["average_per_crew"] = sum.average(*crews);
            tj["average_per_member"] = sum.average(*people);
            tj
        })
        .collect();
    Ok(json!({
        "program": slug,
        "week_start": week.start_date(),
        "week_end": week.end_date(),
        "weekly_cap_secs": prog.weekly_cap_secs,
        "labels": {
            "credited_secs": "Ember-credited",
            "verified_secs": "verified by receipt",
            "approved_secs": "approved by a reviewer",
            "manual_secs": MANUAL_LABEL,
            "approved_total_secs": "approved + manual (hardware)",
        },
        "teams": team_json,
        "crews": crew_json,
    }))
}

// ---- `ember-server programs ...` -------------------------------------------------------------

const USAGE: &str = "usage:
  ember-server programs create <slug> <name>     make a program (slug: a-z, 0-9, -)
  ember-server programs list                     programs, their weekly cap and their keys
  ember-server programs key <slug>               make a key for the program (shown once)
  ember-server programs cap <slug> <hours|none>  per-person weekly cap on approved time
  ember-server programs approved [--db <file>]   approved projects as CSV, checked against a Unified DB copy";

fn valid_slug(slug: &str) -> bool {
    (2..=40).contains(&slug.len())
        && slug
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !slug.starts_with('-')
}

/// Run one `programs` command (`args` follows the word `programs`).
pub fn run(conn: &Connection, args: &[String], now: i64) -> Result<String, String> {
    let sql = |e: rusqlite::Error| format!("database error: {e}");
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["create", slug, name] => {
            if !valid_slug(slug) {
                return Err("slug: 2-40 characters, a-z 0-9 and -".into());
            }
            let name = name.trim();
            if name.is_empty() || name.chars().count() > 100 {
                return Err("name: 1-100 characters".into());
            }
            conn.execute(
                "INSERT INTO programs (slug, name, created_at) VALUES (?1, ?2, ?3)",
                params![slug, name, now],
            )
            .map_err(|e| match e {
                rusqlite::Error::SqliteFailure(f, _)
                    if f.code == rusqlite::ErrorCode::ConstraintViolation =>
                {
                    format!("a program with the slug `{slug}` exists")
                }
                other => sql(other),
            })?;
            db::log_admin(conn, now, "program-create", slug, name).map_err(sql)?;
            Ok(format!(
                "Made program {slug}. Next: ember-server programs key {slug}"
            ))
        }
        ["list"] => {
            let mut stmt = conn
                .prepare("SELECT slug, name, weekly_cap_secs FROM programs ORDER BY slug")
                .map_err(sql)?;
            let rows: Vec<(String, String, Option<i64>)> = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .map_err(sql)?
                .collect::<Result<_, _>>()
                .map_err(sql)?;
            if rows.is_empty() {
                return Ok("no programs yet".into());
            }
            let mut lines = Vec::new();
            for (slug, name, cap) in rows {
                let keys: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM program_keys WHERE program_slug = ?1 AND revoked = 0",
                        params![slug],
                        |r| r.get(0),
                    )
                    .map_err(sql)?;
                let cap = cap.map_or("no cap".to_string(), |c| {
                    format!("cap {:.1} h a week", c as f64 / 3600.0)
                });
                lines.push(format!("{slug}  {name}  ({cap}, {keys} active keys)"));
            }
            Ok(lines.join("\n"))
        }
        ["key", slug] => {
            let exists: bool = conn
                .query_row(
                    "SELECT EXISTS (SELECT 1 FROM programs WHERE slug = ?1)",
                    params![slug],
                    |r| r.get(0),
                )
                .map_err(sql)?;
            if !exists {
                return Err(format!(
                    "no program `{slug}` (make it with `programs create`)"
                ));
            }
            let n: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM program_keys WHERE program_slug = ?1",
                    params![slug],
                    |r| r.get(0),
                )
                .map_err(sql)?;
            let name = format!("{slug}-key-{}", n + 1);
            let key = crate::keys::new_key()?;
            db::create_program_key(conn, &name, &key, now).map_err(sql)?;
            conn.execute(
                "UPDATE program_keys SET program_slug = ?1 WHERE name = ?2",
                params![slug, name],
            )
            .map_err(sql)?;
            db::log_admin(conn, now, "program-key", slug, &name).map_err(sql)?;
            Ok(format!(
                "Key for program {slug} (shown once, store it now):\n{key}\n\nSend it as: Authorization: Bearer {key}\nRevoke it with: ember-server keys revoke {name}\n\n\
                 Reviewers and organizers can use it in a browser, on this server's address:\n  \
                 /p/{slug}/login     sign in\n  \
                 /p/{slug}/members   add people and see their hours"
            ))
        }
        ["cap", slug, hours] => {
            let secs: Option<i64> = if hours == "none" {
                None
            } else {
                let h: f64 = hours
                    .parse()
                    .ok()
                    .filter(|h: &f64| h.is_finite() && *h > 0.0 && *h <= 168.0)
                    .ok_or("cap: hours between 0 and 168, or `none`")?;
                Some((h * 3600.0).round() as i64)
            };
            let n = conn
                .execute(
                    "UPDATE programs SET weekly_cap_secs = ?1 WHERE slug = ?2",
                    params![secs, slug],
                )
                .map_err(sql)?;
            if n == 0 {
                return Err(format!("no program `{slug}`"));
            }
            db::log_admin(conn, now, "program-cap", slug, hours).map_err(sql)?;
            Ok(match secs {
                Some(s) => format!(
                    "{slug}: approved time is capped at {:.1} h per person per week",
                    s as f64 / 3600.0
                ),
                None => format!("{slug}: no weekly cap"),
            })
        }
        ["approved", ref rest @ ..] => crate::approved::run(conn, rest),
        _ => Err(USAGE.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    use crate::api::{router, AppState};

    const SUN: &str = "Sun";

    struct Rig {
        app: Router,
        conn: std::sync::Arc<std::sync::Mutex<Connection>>,
        key: String,
    }

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    /// A server with a program `afterglow` and a key for it.
    fn rig() -> Rig {
        let state = AppState::new(db::open(":memory:").unwrap(), false);
        let conn = state.conn.clone();
        run(
            &db::lock(&conn),
            &args(&["create", "afterglow", "Afterglow"]),
            1,
        )
        .unwrap();
        let out = run(&db::lock(&conn), &args(&["key", "afterglow"]), 2).unwrap();
        let key = out
            .lines()
            .find(|l| l.starts_with("ember_pk_"))
            .unwrap()
            .to_string();
        Rig {
            app: router(state),
            conn,
            key,
        }
    }

    async fn call(
        app: &Router,
        method: &str,
        uri: &str,
        key: Option<&str>,
        body: Value,
    ) -> (StatusCode, Value) {
        let mut req = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json");
        if let Some(k) = key {
            req = req.header("authorization", format!("Bearer {k}"));
        }
        let body = if method == "GET" || method == "DELETE" {
            Body::empty()
        } else {
            Body::from(body.to_string())
        };
        let res = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        let text = String::from_utf8_lossy(&bytes).into_owned();
        (
            status,
            serde_json::from_str(&text).unwrap_or(Value::String(text)),
        )
    }

    impl Rig {
        async fn go(&self, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
            call(&self.app, method, uri, Some(&self.key), body).await
        }

        fn user(&self, name: &str) -> i64 {
            let c = db::lock(&self.conn);
            db::create_user(&c, name, &format!("token-{name}"), 0).unwrap();
            db::user_id(&c, name).unwrap().unwrap()
        }

        /// Credited seconds on a date (for a project).
        fn day(&self, user: i64, project: &str, date: &str, secs: i64) {
            db::lock(&self.conn)
                .execute(
                    "INSERT INTO days VALUES (?1, ?2, ?3, ?4, 0, 0, 1, 0)",
                    params![user, project, date, secs],
                )
                .unwrap();
        }

        /// A receipt for `project` ending at `to`.
        fn submission(
            &self,
            id: &str,
            user: i64,
            project: &str,
            to: i64,
            claimed: i64,
            verified: i64,
        ) {
            let review = json!({"review": {"recomputed_secs": claimed, "flags": ["note"]}});
            db::save_submission(
                &db::lock(&self.conn),
                &db::NewSubmission {
                    id,
                    user,
                    project,
                    claimed_secs: claimed,
                    receipt: "{}",
                    review: &review.to_string(),
                    from: to - 3_600,
                    to,
                    verified_secs: verified,
                    first_ts: to - 3_600,
                    last_ts: to,
                    intervals: None,
                    verified_intervals: None,
                },
                to,
            )
            .unwrap();
        }

        async fn crew(&self, name: &str, team: &str) -> i64 {
            let (code, v) = self
                .go(
                    "POST",
                    "/api/programs/afterglow/crews",
                    json!({"name": name, "team": team}),
                )
                .await;
            assert_eq!(code, StatusCode::CREATED, "{v}");
            v["id"].as_i64().unwrap()
        }

        async fn join(&self, crew: i64, user: &str, project: &str) {
            let (code, v) = self
                .go(
                    "PUT",
                    &format!("/api/programs/afterglow/crews/{crew}/members/{user}"),
                    json!({"project": project}),
                )
                .await;
            assert_eq!(code, StatusCode::OK, "{v}");
        }
    }

    /// 2026-12-02 12:00 UTC, a Wednesday. The week is 2026-11-30 to 2026-12-06.
    const WED: i64 = 1_796_212_800;
    const WEEK: &str = "2026-12-02";

    #[test]
    fn weeks_run_monday_to_sunday() {
        let w = Week::parse(Some("2026-12-02")).unwrap();
        assert_eq!(w.start_date(), "2026-11-30");
        assert_eq!(w.end_date(), "2026-12-06");
        assert_eq!(
            Week::parse(Some("2026-11-30")).unwrap().start_date(),
            "2026-11-30"
        );
        assert_eq!(
            Week::parse(Some("2026-12-06")).unwrap().start_date(),
            "2026-11-30"
        );
        assert_eq!(
            Week::parse(Some("2026-12-07")).unwrap().start_date(),
            "2026-12-07"
        );
        assert_eq!(Week::of_ts(WED), "2026-11-30");
        assert!(Week::parse(Some("soon")).is_err());
        assert!(Week::parse(Some("2026-13-40")).is_err());
    }

    #[test]
    fn the_admin_commands_make_programs_keys_and_caps() {
        let c = db::open(":memory:").unwrap();
        assert!(run(&c, &args(&["create", "Bad Slug", "x"]), 0).is_err());
        run(&c, &args(&["create", "afterglow", "Afterglow"]), 0).unwrap();
        assert!(run(&c, &args(&["create", "afterglow", "Again"]), 0)
            .unwrap_err()
            .contains("exists"));
        assert!(run(&c, &args(&["key", "ghost"]), 0).is_err());
        let out = run(&c, &args(&["key", "afterglow"]), 0).unwrap();
        let key = out.lines().find(|l| l.starts_with("ember_pk_")).unwrap();
        assert_eq!(
            key_program(&c, key).unwrap(),
            Some(Some("afterglow".into()))
        );
        // An older key not tied to a program is known, but belongs to none.
        db::create_program_key(&c, "old", "ember_pk_old", 0).unwrap();
        assert_eq!(key_program(&c, "ember_pk_old").unwrap(), Some(None));
        assert_eq!(key_program(&c, "nope").unwrap(), None);

        assert!(run(&c, &args(&["list"]), 0)
            .unwrap()
            .contains("no cap, 1 active"));
        run(&c, &args(&["cap", "afterglow", "10"]), 0).unwrap();
        assert!(run(&c, &args(&["list"]), 0)
            .unwrap()
            .contains("cap 10.0 h a week"));
        run(&c, &args(&["cap", "afterglow", "none"]), 0).unwrap();
        assert!(run(&c, &args(&["cap", "afterglow", "-3"]), 0).is_err());
        assert!(run(&c, &args(&["cap", "ghost", "5"]), 0).is_err());
        assert!(run(&c, &args(&["frob"]), 0)
            .unwrap_err()
            .starts_with("usage"));
        assert!(run(&c, &args(&["create", "a-program", "A", "--x"]), 0)
            .unwrap_err()
            .starts_with("usage"));
    }

    #[tokio::test]
    async fn only_a_key_for_this_program_gets_in() {
        let r = rig();
        let uri = "/api/programs/afterglow/crews";
        let (code, _) = call(&r.app, "GET", uri, None, json!(null)).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);
        let (code, _) = call(&r.app, "GET", uri, Some("ember_pk_wrong"), json!(null)).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);
        // A user's own token is not a program key.
        r.user("ada");
        let (code, _) = call(&r.app, "GET", uri, Some("token-ada"), json!(null)).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);
        // A key for another program, and an older key with no program.
        {
            let c = db::lock(&r.conn);
            run(&c, &args(&["create", "other", "Other"]), 0).unwrap();
            db::create_program_key(&c, "old", "ember_pk_old", 0).unwrap();
        }
        let other = run(&db::lock(&r.conn), &args(&["key", "other"]), 0).unwrap();
        let other = other.lines().find(|l| l.starts_with("ember_pk_")).unwrap();
        let (code, _) = call(&r.app, "GET", uri, Some(other), json!(null)).await;
        assert_eq!(code, StatusCode::FORBIDDEN);
        let (code, _) = call(&r.app, "GET", uri, Some("ember_pk_old"), json!(null)).await;
        assert_eq!(code, StatusCode::FORBIDDEN);
        // A revoked key stops working.
        crate::keys::run(&db::lock(&r.conn), &args(&["revoke", "afterglow-key-1"]), 0).unwrap();
        let (code, _) = r.go("GET", uri, json!(null)).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn crews_members_and_linked_projects() {
        let r = rig();
        r.user("ada");
        r.user("grace");
        r.user("linus");
        let moon = r.crew("Night Owls", "Moon").await;
        let sun = r.crew("Early Birds", SUN).await;
        let (code, _) = r
            .go(
                "POST",
                "/api/programs/afterglow/crews",
                json!({"name": "Night Owls", "team": "Moon"}),
            )
            .await;
        assert_eq!(code, StatusCode::CONFLICT);
        for bad in [
            json!({"name": "", "team": "Sun"}),
            json!({"name": "x", "team": ""}),
        ] {
            let (code, _) = r.go("POST", "/api/programs/afterglow/crews", bad).await;
            assert_eq!(code, StatusCode::BAD_REQUEST);
        }

        r.join(moon, "ada", "robot").await;
        r.join(moon, "Grace", "robot").await;
        r.join(sun, "linus", "site").await;
        // Setting the project again changes it, not duplicates.
        r.join(moon, "ada", "robot-arm").await;
        // One crew per person, unknown people and crews are refused.
        let (code, _) = r
            .go(
                "PUT",
                &format!("/api/programs/afterglow/crews/{sun}/members/ada"),
                json!({"project": "x"}),
            )
            .await;
        assert_eq!(code, StatusCode::CONFLICT);
        let (code, _) = r
            .go(
                "PUT",
                &format!("/api/programs/afterglow/crews/{moon}/members/nobody"),
                json!({}),
            )
            .await;
        assert_eq!(code, StatusCode::NOT_FOUND);
        let (code, _) = r
            .go(
                "PUT",
                "/api/programs/afterglow/crews/999/members/ada",
                json!({}),
            )
            .await;
        assert_eq!(code, StatusCode::NOT_FOUND);

        let (_, v) = r
            .go("GET", "/api/programs/afterglow/crews", json!(null))
            .await;
        let crews = v["crews"].as_array().unwrap();
        assert_eq!(crews.len(), 2);
        // Ordered by team: Moon, Sun.
        assert_eq!(crews[0]["name"], "Night Owls");
        let owls = crews[0]["members"].as_array().unwrap();
        assert_eq!(owls.len(), 2);
        assert_eq!(owls[0]["username"], "ada");
        assert_eq!(owls[0]["project"], "robot-arm");

        let (code, _) = r
            .go(
                "DELETE",
                &format!("/api/programs/afterglow/crews/{moon}/members/grace"),
                json!(null),
            )
            .await;
        assert_eq!(code, StatusCode::OK);
        let (code, _) = r
            .go(
                "DELETE",
                &format!("/api/programs/afterglow/crews/{moon}/members/grace"),
                json!(null),
            )
            .await;
        assert_eq!(code, StatusCode::NOT_FOUND);

        // The roster is for the program only: public pages say nothing of it.
        let (_, page) = call(&r.app, "GET", "/u/ada", None, json!(null)).await;
        let page = page.to_string();
        assert!(!page.contains("Night Owls") && !page.contains("Moon"));
        let (_, api) = call(&r.app, "GET", "/api/users/ada", None, json!(null)).await;
        assert!(!api.to_string().contains("Night Owls"));
    }

    /// Ada (crew Owls, project robot) with two submissions this week and one
    /// last week, plus a side project that must not show.
    async fn reviewing_rig() -> Rig {
        let r = rig();
        let ada = r.user("ada");
        r.user("grace");
        let owls = r.crew("Owls", "Moon").await;
        r.join(owls, "ada", "robot").await;
        r.join(owls, "grace", "robot").await;
        r.submission("a1", ada, "robot", WED, 4_000, 3_600);
        r.submission("a2", ada, "robot", WED + 86_400, 7_200, 7_000);
        r.submission("old", ada, "robot", WED - 7 * 86_400, 3_000, 3_000);
        r.submission("side", ada, "side-quest", WED, 9_000, 9_000);
        r
    }

    #[tokio::test]
    async fn the_review_list_shows_linked_projects_for_one_week() {
        let r = reviewing_rig().await;
        let (code, v) = r
            .go(
                "GET",
                &format!("/api/programs/afterglow/submissions?week={WEEK}"),
                json!(null),
            )
            .await;
        assert_eq!(code, StatusCode::OK, "{v}");
        assert_eq!(v["week_start"], "2026-11-30");
        let ids: Vec<&str> = v["submissions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, vec!["a1", "a2"], "no side project, no other week");
        let first = &v["submissions"][0];
        assert_eq!(first["crew"], "Owls");
        assert_eq!(first["claimed_secs"], 4_000);
        assert_eq!(first["verified_secs"], 3_600);
        assert_eq!(first["state"], "pending");
        assert_eq!(first["url"], "/s/a1");
        assert_eq!(first["flags"], json!(["note"]));
        // A review stored with no notes key still gives a list, and the
        // fallback for `held` reads the flags.
        assert_eq!(first["notes"], json!([]));
        assert_eq!(first["held"], true);

        let (_, v) = r
            .go(
                "GET",
                "/api/programs/afterglow/submissions?week=2026-11-23",
                json!(null),
            )
            .await;
        assert_eq!(v["submissions"][0]["id"], "old");
        let (code, _) = r
            .go(
                "GET",
                "/api/programs/afterglow/submissions?week=x",
                json!(null),
            )
            .await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
        let (code, _) = r
            .go(
                "GET",
                "/api/programs/afterglow/submissions?status=maybe",
                json!(null),
            )
            .await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
    }

    fn review(decision: &str) -> Value {
        json!({"decision": decision, "note": "looks right", "reviewer": "Mara"})
    }

    #[tokio::test]
    async fn approving_defaults_to_verified_and_needs_a_reason_to_exceed_it() {
        let r = reviewing_rig().await;
        let uri = "/api/programs/afterglow/submissions/a1/review";
        let (code, v) = r.go("POST", uri, review("approve")).await;
        assert_eq!(code, StatusCode::CREATED, "{v}");
        assert_eq!(v["approved_secs"], 3_600, "defaults to verified");
        assert_eq!(v["week_start"], "2026-11-30");

        let mut body = review("approve");
        body["approved_secs"] = json!(4_000);
        let (code, v) = r.go("POST", uri, body.clone()).await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
        assert!(v["error"].as_str().unwrap().contains("override_reason"));
        body["override_reason"] = json!("receipt missed an offline hour; checked the commits");
        let (code, v) = r.go("POST", uri, body).await;
        assert_eq!(code, StatusCode::CREATED, "{v}");
        assert_eq!(v["approved_secs"], 4_000);
        assert!(v["override_reason"].as_str().unwrap().contains("offline"));

        // Less than verified is fine, and no reason is stored for it.
        let mut less = review("approve");
        less["approved_secs"] = json!(1_800);
        less["override_reason"] = json!("not needed");
        let (_, v) = r.go("POST", uri, less).await;
        assert_eq!(v["approved_secs"], 1_800);
        assert_eq!(v["override_reason"], Value::Null);

        for bad in [
            json!({"decision": "approve", "note": "", "reviewer": "Mara"}),
            json!({"decision": "approve", "note": "ok", "reviewer": "  "}),
            json!({"decision": "maybe", "note": "ok", "reviewer": "Mara"}),
            json!({"decision": "approve", "approved_secs": 0, "note": "ok", "reviewer": "M"}),
        ] {
            let (code, _) = r.go("POST", uri, bad).await;
            assert_eq!(code, StatusCode::BAD_REQUEST);
        }
        // Not a roster project, or no such submission.
        let (code, _) = r
            .go(
                "POST",
                "/api/programs/afterglow/submissions/side/review",
                review("approve"),
            )
            .await;
        assert_eq!(code, StatusCode::NOT_FOUND);
        let (code, _) = r
            .go(
                "POST",
                "/api/programs/afterglow/submissions/nope/review",
                review("approve"),
            )
            .await;
        assert_eq!(code, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn every_decision_is_kept_and_the_latest_one_counts() {
        let r = reviewing_rig().await;
        let uri = "/api/programs/afterglow/submissions/a1/review";
        r.go("POST", uri, review("approve")).await;
        let (code, v) = r.go("POST", uri, review("reject")).await;
        assert_eq!(code, StatusCode::CREATED);
        assert_eq!(v["approved_secs"], 0);

        let rows: Vec<(String, i64, String, String)> = {
            let c = db::lock(&r.conn);
            let mut stmt = c
                .prepare(
                    "SELECT decision, approved_secs, reviewer, note FROM approvals ORDER BY id",
                )
                .unwrap();
            stmt.query_map([], |x| Ok((x.get(0)?, x.get(1)?, x.get(2)?, x.get(3)?)))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap()
        };
        assert_eq!(rows.len(), 2, "the audit table keeps both");
        assert_eq!(
            rows[0],
            (
                "approved".into(),
                3_600,
                "Mara".into(),
                "looks right".into()
            )
        );
        assert_eq!(rows[1].0, "rejected");
        let at: i64 = db::lock(&r.conn)
            .query_row("SELECT at FROM approvals WHERE id = 1", [], |x| x.get(0))
            .unwrap();
        assert!(at > 0, "when it happened is stored");

        let (_, v) = r
            .go(
                "GET",
                &format!("/api/programs/afterglow/submissions?week={WEEK}&status=rejected"),
                json!(null),
            )
            .await;
        assert_eq!(v["submissions"][0]["id"], "a1");
        assert_eq!(v["submissions"][0]["decision"]["decision"], "rejected");
        let (_, v) = r
            .go(
                "GET",
                &format!("/api/programs/afterglow/submissions?week={WEEK}&status=pending"),
                json!(null),
            )
            .await;
        assert_eq!(v["submissions"].as_array().unwrap().len(), 1);
        let (_, t) = r
            .go(
                "GET",
                &format!("/api/programs/afterglow/totals?week={WEEK}"),
                json!(null),
            )
            .await;
        assert_eq!(t["crews"][0]["approved_secs"], 0);
    }

    #[tokio::test]
    async fn the_weekly_cap_holds_for_approvals_and_manual_hours() {
        let r = reviewing_rig().await;
        // 2 hours a week.
        run(&db::lock(&r.conn), &args(&["cap", "afterglow", "2"]), 0).unwrap();
        let a1 = "/api/programs/afterglow/submissions/a1/review";
        let a2 = "/api/programs/afterglow/submissions/a2/review";
        // a1 verified 3600 s: fits exactly half the cap... then a2 (7000) does not.
        let (code, _) = r.go("POST", a1, review("approve")).await;
        assert_eq!(code, StatusCode::CREATED);
        let (code, v) = r.go("POST", a2, review("approve")).await;
        assert_eq!(code, StatusCode::CONFLICT, "{v}");
        assert!(v["error"].as_str().unwrap().contains("3600 s"), "{v}");
        // Less fits.
        let mut part = review("approve");
        part["approved_secs"] = json!(3_600);
        let (code, _) = r.go("POST", a2, part).await;
        assert_eq!(code, StatusCode::CREATED);
        // Re-deciding a1 doesn't count its old approval against itself.
        let (code, _) = r.go("POST", a1, review("approve")).await;
        assert_eq!(code, StatusCode::CREATED);
        // The cap is full, so manual hours are refused too.
        let manual = json!({"username": "ada", "week": WEEK, "hours": 0.5,
            "evidence_url": "https://lapse.hackclub.com/x", "note": "video", "reviewer": "Mara"});
        let (code, _) = r
            .go(
                "POST",
                "/api/programs/afterglow/manual-hours",
                manual.clone(),
            )
            .await;
        assert_eq!(code, StatusCode::CONFLICT);
        // Another person, or another week, has their own allowance.
        let mut grace = manual.clone();
        grace["username"] = json!("grace");
        let (code, _) = r
            .go("POST", "/api/programs/afterglow/manual-hours", grace)
            .await;
        assert_eq!(code, StatusCode::CREATED);
        let mut next = manual;
        next["week"] = json!("2026-12-08");
        let (code, _) = r
            .go("POST", "/api/programs/afterglow/manual-hours", next)
            .await;
        assert_eq!(code, StatusCode::CREATED);
    }

    #[tokio::test]
    async fn with_no_cap_nothing_is_limited() {
        let r = reviewing_rig().await;
        let mut big = review("approve");
        big["approved_secs"] = json!(100_000);
        big["override_reason"] = json!("long hardware build, receipts attached");
        let (code, _) = r
            .go("POST", "/api/programs/afterglow/submissions/a2/review", big)
            .await;
        assert_eq!(code, StatusCode::CREATED);
    }

    fn manual(user: &str, hours: f64) -> Value {
        json!({"username": user, "week": WEEK, "hours": hours,
               "evidence_url": "https://lapse.hackclub.com/timelapse/abc",
               "note": "soldering, watched the video", "reviewer": "Mara"})
    }

    #[tokio::test]
    async fn manual_hardware_hours_need_https_evidence_and_stay_labelled() {
        let r = reviewing_rig().await;
        let uri = "/api/programs/afterglow/manual-hours";
        let (code, v) = r.go("POST", uri, manual("ada", 2.5)).await;
        assert_eq!(code, StatusCode::CREATED, "{v}");
        assert_eq!(v["label"], "manual (hardware)");
        assert_eq!(v["manual_secs"], 9_000);
        assert_eq!(v["week_start"], "2026-11-30");

        for url in [
            "http://lapse.hackclub.com/x",
            "ftp://x.example/y",
            "lapse.hackclub.com",
            "https://",
            "https://nodot",
            "https://a.b/has space",
            "javascript:alert(1)",
            "",
        ] {
            let mut bad = manual("ada", 1.0);
            bad["evidence_url"] = json!(url);
            let (code, _) = r.go("POST", uri, bad).await;
            assert_eq!(code, StatusCode::BAD_REQUEST, "{url}");
        }
        for (field, value) in [
            ("note", json!("")),
            ("reviewer", json!("")),
            ("hours", json!(0)),
            ("hours", json!(-1)),
            ("hours", json!(500)),
            ("week", json!("tomorrow")),
        ] {
            let mut bad = manual("ada", 1.0);
            bad[field] = value;
            let (code, _) = r.go("POST", uri, bad).await;
            assert_eq!(code, StatusCode::BAD_REQUEST, "{field}");
        }
        let (code, _) = r.go("POST", uri, manual("nobody", 1.0)).await;
        assert_eq!(code, StatusCode::NOT_FOUND);

        let (_, v) = r
            .go("GET", &format!("{uri}?week={WEEK}"), json!(null))
            .await;
        assert_eq!(v["manual_hours"].as_array().unwrap().len(), 1);
        assert_eq!(
            v["manual_hours"][0]["evidence_url"],
            "https://lapse.hackclub.com/timelapse/abc"
        );

        // It counts toward the approved total, apart from everything else.
        let (_, t) = r
            .go(
                "GET",
                &format!("/api/programs/afterglow/totals?week={WEEK}"),
                json!(null),
            )
            .await;
        let ada = &t["crews"][0]["members"][0];
        assert_eq!(ada["username"], "ada");
        assert_eq!(ada["manual_secs"], 9_000);
        assert_eq!(ada["approved_secs"], 0);
        assert_eq!(ada["approved_total_secs"], 9_000);
        assert_eq!(
            ada["verified_secs"],
            3_600 + 7_000,
            "manual hours never become verified"
        );
        assert_eq!(ada["credited_secs"], 0, "or credited");
        assert_eq!(t["labels"]["manual_secs"], "manual (hardware)");

        // Voiding takes it out and keeps the row.
        let id = v["manual_hours"][0]["id"].as_i64().unwrap();
        let (code, _) = r.go("DELETE", &format!("{uri}/{id}"), json!(null)).await;
        assert_eq!(code, StatusCode::OK);
        let (code, _) = r.go("DELETE", &format!("{uri}/{id}"), json!(null)).await;
        assert_eq!(code, StatusCode::NOT_FOUND);
        let (_, t) = r
            .go(
                "GET",
                &format!("/api/programs/afterglow/totals?week={WEEK}"),
                json!(null),
            )
            .await;
        assert_eq!(t["crews"][0]["members"][0]["manual_secs"], 0);
        let (_, v) = r
            .go("GET", &format!("{uri}?week={WEEK}"), json!(null))
            .await;
        assert!(v["manual_hours"][0]["voided_at"].as_i64().unwrap() > 0);
    }

    #[tokio::test]
    async fn totals_per_member_crew_and_team_with_averages() {
        let r = rig();
        let ada = r.user("ada");
        let grace = r.user("grace");
        let linus = r.user("linus");
        let owls = r.crew("Owls", "Moon").await;
        let larks = r.crew("Larks", "Moon").await;
        let birds = r.crew("Birds", SUN).await;
        r.join(owls, "ada", "robot").await;
        r.join(owls, "grace", "robot").await;
        r.join(larks, "linus", "lamp").await;
        // Birds has a crew but nobody yet.
        let _ = birds;

        r.day(ada, "robot", "2026-12-01", 3_600);
        r.day(ada, "robot", "2026-12-06", 1_800); // Sunday: still this week
        r.day(ada, "robot", "2026-12-07", 9_999); // next Monday: not this week
        r.day(ada, "side", "2026-12-01", 5_000); // not the linked project
        r.day(grace, "robot", "2026-12-02", 7_200);
        r.day(linus, "lamp", "2026-12-03", 3_600);
        r.submission("s1", ada, "robot", WED, 5_400, 5_400);
        r.submission("s2", grace, "robot", WED, 7_200, 3_000);
        // Overlapping receipt windows for the same project count once.
        r.submission("s2b", grace, "robot", WED, 7_200, 3_000);
        let ok = r
            .go(
                "POST",
                "/api/programs/afterglow/submissions/s1/review",
                review("approve"),
            )
            .await;
        assert_eq!(ok.0, StatusCode::CREATED);
        let mut half = review("approve");
        half["approved_secs"] = json!(1_000);
        r.go(
            "POST",
            "/api/programs/afterglow/submissions/s2/review",
            half,
        )
        .await;
        r.go(
            "POST",
            "/api/programs/afterglow/manual-hours",
            manual("linus", 1.0),
        )
        .await;

        let (code, t) = r
            .go(
                "GET",
                &format!("/api/programs/afterglow/totals?week={WEEK}"),
                json!(null),
            )
            .await;
        assert_eq!(code, StatusCode::OK, "{t}");
        assert_eq!(t["week_start"], "2026-11-30");
        assert_eq!(t["week_end"], "2026-12-06");
        assert_eq!(t["weekly_cap_secs"], Value::Null);

        let crew = |name: &str| -> &Value {
            t["crews"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["name"] == name)
                .unwrap()
        };
        let owls = crew("Owls");
        assert_eq!(owls["credited_secs"], 3_600 + 1_800 + 7_200);
        assert_eq!(owls["verified_secs"], 5_400 + 3_000, "overlap counted once");
        assert_eq!(owls["approved_secs"], 5_400 + 1_000);
        assert_eq!(owls["manual_secs"], 0);
        assert_eq!(owls["active_members"], 2);
        assert_eq!(owls["average_per_member"]["credited_secs"], 6_300.0);
        let ada = &owls["members"][0];
        assert_eq!(ada["username"], "ada");
        assert_eq!(ada["credited_secs"], 5_400);
        assert_eq!(ada["project"], "robot");

        let larks = crew("Larks");
        assert_eq!(larks["manual_secs"], 3_600);
        assert_eq!(larks["approved_total_secs"], 3_600);
        assert_eq!(crew("Birds")["active_members"], 0);

        let teams = t["teams"].as_array().unwrap();
        let moon = teams.iter().find(|x| x["team"] == "Moon").unwrap();
        assert_eq!(moon["active_crews"], 2);
        assert_eq!(moon["active_members"], 3);
        assert_eq!(moon["credited_secs"], 12_600 + 3_600);
        assert_eq!(moon["approved_total_secs"], 6_400 + 3_600);
        assert_eq!(moon["average_per_crew"]["approved_total_secs"], 5_000.0);
        assert_eq!(moon["average_per_crew"]["credited_secs"], 8_100.0);
        let sun = teams.iter().find(|x| x["team"] == SUN).unwrap();
        assert_eq!(sun["active_crews"], 0);
        assert_eq!(sun["credited_secs"], 0);
        assert_eq!(sun["average_per_crew"]["approved_total_secs"], 0.0);

        // The week before has nothing.
        let (_, before) = r
            .go(
                "GET",
                "/api/programs/afterglow/totals?week=2026-11-23",
                json!(null),
            )
            .await;
        assert_eq!(before["teams"][0]["credited_secs"], 0);
        let (code, _) = r
            .go(
                "GET",
                "/api/programs/afterglow/totals?week=bad",
                json!(null),
            )
            .await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn suspended_people_are_left_out() {
        let r = rig();
        let ada = r.user("ada");
        let grace = r.user("grace");
        let owls = r.crew("Owls", "Moon").await;
        r.join(owls, "ada", "robot").await;
        r.join(owls, "grace", "robot").await;
        r.day(ada, "robot", "2026-12-01", 3_600);
        r.day(grace, "robot", "2026-12-01", 7_200);
        r.submission("g1", grace, "robot", WED, 7_200, 7_200);
        r.submission("a1", ada, "robot", WED, 3_600, 3_600);
        crate::users::run(
            &db::lock(&r.conn),
            &args(&["suspend", "grace", "--reason", "fake hours"]),
            5,
        )
        .unwrap();

        let (_, t) = r
            .go(
                "GET",
                &format!("/api/programs/afterglow/totals?week={WEEK}"),
                json!(null),
            )
            .await;
        let c = &t["crews"][0];
        assert_eq!(c["credited_secs"], 3_600);
        assert_eq!(c["active_members"], 1);
        assert_eq!(c["excluded_suspended"], 1);
        assert_eq!(c["members"].as_array().unwrap().len(), 1);

        let (_, v) = r
            .go(
                "GET",
                &format!("/api/programs/afterglow/submissions?week={WEEK}"),
                json!(null),
            )
            .await;
        let ids: Vec<&str> = v["submissions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, vec!["a1"]);
        let (code, _) = r
            .go(
                "POST",
                "/api/programs/afterglow/submissions/g1/review",
                review("approve"),
            )
            .await;
        assert_eq!(code, StatusCode::CONFLICT);
        let (code, _) = r
            .go(
                "POST",
                "/api/programs/afterglow/manual-hours",
                manual("grace", 1.0),
            )
            .await;
        assert_eq!(code, StatusCode::CONFLICT);
        // The roster still shows them, marked, so the program knows.
        let (_, crews) = r
            .go("GET", "/api/programs/afterglow/crews", json!(null))
            .await;
        assert_eq!(crews["crews"][0]["members"][1]["suspended"], true);
        // Unsuspending brings them back.
        crate::users::run(&db::lock(&r.conn), &args(&["unsuspend", "grace"]), 6).unwrap();
        let (_, t) = r
            .go(
                "GET",
                &format!("/api/programs/afterglow/totals?week={WEEK}"),
                json!(null),
            )
            .await;
        assert_eq!(t["crews"][0]["credited_secs"], 10_800);
    }

    #[test]
    fn evidence_links_must_be_plain_https() {
        assert!(valid_evidence_url(
            "https://lapse.hackclub.com/timelapse/x?t=1#a"
        ));
        assert!(!valid_evidence_url("http://lapse.hackclub.com/x"));
        assert!(!valid_evidence_url("https://lapse"));
        assert!(!valid_evidence_url(&format!(
            "https://a.b/{}",
            "x".repeat(600)
        )));
    }

    #[tokio::test]
    async fn repro_a_huge_approval_wraps_past_the_weekly_cap() {
        let r = reviewing_rig().await;
        run(&db::lock(&r.conn), &args(&["cap", "afterglow", "2"]), 0).unwrap();
        let a1 = "/api/programs/afterglow/submissions/a1/review";
        let a2 = "/api/programs/afterglow/submissions/a2/review";
        let (code, _) = r.go("POST", a1, review("approve")).await;
        assert_eq!(code, StatusCode::CREATED);
        let mut big = review("approve");
        big["approved_secs"] = json!(i64::MAX);
        big["override_reason"] = json!("typo");
        let (code, v) = r.go("POST", a2, big).await;
        eprintln!("huge approval: {code} {v}");
        assert_eq!(code, StatusCode::CONFLICT, "the 2 h cap let {v} through");
    }

    #[tokio::test]
    async fn members_can_be_added_by_slack_id_and_listed_with_their_hours() {
        let r = rig();
        let ada = r.user("ada");
        db::set_slack_id(&db::lock(&r.conn), ada, Some("U0ADA12345")).unwrap();
        r.day(ada, "tui", "2026-11-02", 5_000);
        r.day(ada, "tui", "2026-12-02", 1_000);
        let crew = r.crew("Everyone", SUN).await;
        let uri = format!("/api/programs/afterglow/crews/{crew}/members");
        let (code, v) = r
            .go(
                "PUT",
                &format!("{uri}/U0ADA12345"),
                json!({"project": "tui"}),
            )
            .await;
        assert_eq!((code, &v["username"]), (StatusCode::OK, &json!("ada")));
        let (code, v) = r.go("PUT", &format!("{uri}/U0NOBODY99"), json!({})).await;
        assert_eq!(code, StatusCode::NOT_FOUND);
        assert!(v["error"].as_str().unwrap().contains("Slack id"), "{v}");

        let list = "/api/programs/afterglow/members";
        let (code, v) = r.go("GET", list, Value::Null).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(v["members"].as_array().unwrap().len(), 1);
        assert_eq!(v["members"][0]["username"], "ada");
        assert_eq!(v["members"][0]["credited_secs"], 6_000);
        assert_eq!(v["members"][0]["approved_total_secs"], 0);
        for key in [None, Some("token-ada")] {
            let (code, _) = call(&r.app, "GET", list, key, Value::Null).await;
            assert_eq!(code, StatusCode::UNAUTHORIZED);
        }
    }

    #[tokio::test]
    async fn a_project_ember_does_not_know_gets_a_warning() {
        let r = rig();
        let ada = r.user("ada");
        let crew = r.crew("Owls", SUN).await;
        let uri = format!("/api/programs/afterglow/crews/{crew}/members/ada");
        // Nobody has worked yet: allowed, and it says so.
        let (code, v) = r.go("PUT", &uri, json!({"project": "Tui Todo"})).await;
        assert_eq!(code, StatusCode::OK);
        let why = v["warning"].as_str().unwrap();
        assert!(why.contains("exactly `Tui Todo`") && !why.contains("their projects"));

        r.day(ada, "tui-todo", "2026-12-01", 600);
        r.day(ada, "diary", "2026-12-01", 600);
        db::set_private(&db::lock(&r.conn), ada, "diary", true).unwrap();
        let (_, v) = r.go("PUT", &uri, json!({"project": "Tui Todo"})).await;
        let why = v["warning"].as_str().unwrap();
        assert!(why.ends_with("their projects: `tui-todo`"), "{why}");

        let (_, v) = r.go("PUT", &uri, json!({"project": "tui-todo"})).await;
        assert!(v.get("warning").is_none(), "{v}");
        // A receipt is enough, even with no day synced.
        r.submission("s1", ada, "solo", WED, 600, 600);
        let (_, v) = r.go("PUT", &uri, json!({"project": "solo"})).await;
        assert!(v.get("warning").is_none(), "{v}");
        let (_, v) = r.go("PUT", &uri, json!({})).await;
        assert!(v["warning"].as_str().unwrap().contains("no linked project"));
    }

    #[tokio::test]
    async fn decided_receipts_stay_when_the_linked_project_changes() {
        let r = rig();
        let ada = r.user("ada");
        let crew = r.crew("Owls", SUN).await;
        r.join(crew, "ada", "first").await;
        r.submission("done", ada, "first", WED, 3_600, 3_600);
        r.submission("open", ada, "first", WED, 3_600, 3_600);
        r.submission("next", ada, "second", WED, 600, 600);
        let body = json!({"decision": "approve", "note": "ok", "reviewer": "Mara"});
        let review = |id: &str| format!("/api/programs/afterglow/submissions/{id}/review");
        let (code, _) = r.go("POST", &review("done"), body.clone()).await;
        assert_eq!(code, StatusCode::CREATED);

        for project in [json!("second"), json!(null)] {
            let uri = format!("/api/programs/afterglow/crews/{crew}/members/ada");
            r.go("PUT", &uri, json!({ "project": project })).await;
            let uri = format!("/api/programs/afterglow/submissions?week={WEEK}");
            let (_, v) = r
                .go("GET", &format!("{uri}&status=approved"), json!(null))
                .await;
            let list = v["submissions"].as_array().unwrap();
            assert_eq!(list.len(), 1, "{v}");
            assert_eq!(list[0]["id"], "done");
            // It keeps its own project's name, not the new link's.
            assert_eq!(list[0]["project"], "first");
            let (_, v) = r
                .go("GET", &format!("{uri}&status=pending"), json!(null))
                .await;
            let ids: Vec<&str> = v["submissions"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| s["id"].as_str().unwrap())
                .collect();
            assert_eq!(
                ids,
                if project.is_null() {
                    vec![]
                } else {
                    vec!["next"]
                }
            );
            // A decision can still be changed; a project never linked here is
            // still out of reach.
            let (code, _) = r.go("POST", &review("done"), body.clone()).await;
            assert_eq!(code, StatusCode::CREATED);
            let (code, _) = r.go("POST", &review("open"), body.clone()).await;
            assert_eq!(code, StatusCode::NOT_FOUND);
        }
        // Leaving the roster still takes everything out.
        let uri = format!("/api/programs/afterglow/crews/{crew}/members/ada");
        r.go("DELETE", &uri, json!(null)).await;
        let (code, _) = r.go("POST", &review("done"), body).await;
        assert_eq!(code, StatusCode::NOT_FOUND);
    }
}
