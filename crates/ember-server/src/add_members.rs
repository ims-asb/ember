//! Adding a program's whole roster in one call, `POST /api/programs/{slug}/members`.
//!
//! The calls in `programs.rs` take one person each, and a program key gets 120
//! calls a minute, so a big program used to wait minutes to get started. This
//! only ever adds: someone who is in the program already is left as they are,
//! so sending a list twice, or an old list, undoes nothing. Being on a roster
//! gives nobody any time.

use std::collections::{HashMap, HashSet};

use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use rusqlite::{params, Connection, Transaction, TransactionBehavior};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::api::{now, AppState};
use crate::db;
use crate::programs::{authorize, fail, internal, linked_project, make_crew, members, Reply};

/// The most people in one call. The database is held while they are added, so
/// this keeps everyone else's wait short.
const MAX_PEOPLE: usize = 5_000;
/// Room for that many people with long names in every field.
const BODY_LIMIT: usize = 2 * 1024 * 1024;
/// The crew and team for a program that doesn't use crews.
const EVERYONE: &str = "Everyone";

type Refusal = (StatusCode, Json<Value>);

pub fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/programs/{slug}/members",
        post(add).layer(DefaultBodyLimit::max(BODY_LIMIT)),
    )
}

// A misspelled field is refused, not ignored: people would end up in the
// program without the project or crew the list gave them.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AddBody {
    members: Vec<Person>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Person {
    /// An Ember username or a Slack id.
    who: String,
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    crew: Option<String>,
    /// Only needed for a crew that doesn't exist yet.
    #[serde(default)]
    team: Option<String>,
}

async fn add(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Json(body): Json<AddBody>,
) -> Reply {
    let conn = db::lock(&s.conn);
    authorize(&conn, &headers, &slug)?;
    if body.members.is_empty() {
        return Err(fail(StatusCode::BAD_REQUEST, "`members` is empty"));
    }
    if body.members.len() > MAX_PEOPLE {
        return Err(fail(
            StatusCode::BAD_REQUEST,
            format!(
                "at most {MAX_PEOPLE} people in one call, and this has {}; nobody was added",
                body.members.len()
            ),
        ));
    }
    Ok(Json(add_people(&conn, &slug, &body.members)?).into_response())
}

/// Does this look like a Slack id (`U0123ABCDEF`)? Usernames are lowercase.
fn slack_shaped(who: &str) -> bool {
    who.len() >= 9
        && who.starts_with(['U', 'W'])
        && who.bytes().any(|b| b.is_ascii_digit())
        && who
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

/// The account an organizer means. Something that looks like a Slack id is
/// never tried as a username, because anyone can pick a username that spells
/// someone else's id.
fn find_account(conn: &Connection, who: &str) -> Result<(i64, String), Refusal> {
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

/// A field as it was typed, or `None` if it was left empty.
fn given(field: &Option<String>) -> Option<&str> {
    field.as_deref().map(str::trim).filter(|f| !f.is_empty())
}

/// The program's crews while a list is being added.
struct Crews {
    /// Name to (id, team).
    known: HashMap<String, (i64, String)>,
    made: Vec<Value>,
}

impl Crews {
    fn load(conn: &Connection, slug: &str) -> rusqlite::Result<Crews> {
        let known = conn
            .prepare("SELECT name, id, team FROM crews WHERE program = ?1")?
            .query_map(params![slug], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?
            .collect::<Result<_, _>>()?;
        Ok(Crews {
            known,
            made: Vec::new(),
        })
    }

    /// The crew a person goes in, made if it's new: (id, name).
    fn place(
        &mut self,
        conn: &Connection,
        slug: &str,
        p: &Person,
    ) -> Result<(i64, String), Refusal> {
        let (name, team) = match (given(&p.crew), given(&p.team)) {
            (Some(name), team) => (name, team),
            (None, None) => (EVERYONE, None),
            (None, Some(_)) => {
                return Err(fail(StatusCode::BAD_REQUEST, "a team, but no crew"));
            }
        };
        if let Some((id, its_team)) = self.known.get(name) {
            if let Some(team) = team.filter(|t| t != its_team) {
                return Err(fail(
                    StatusCode::CONFLICT,
                    format!("the crew `{name}` is in the team `{its_team}`, not `{team}`"),
                ));
            }
            return Ok((*id, name.to_string()));
        }
        let team = match team {
            Some(t) => t,
            None if name == EVERYONE => EVERYONE,
            None => {
                return Err(fail(
                    StatusCode::NOT_FOUND,
                    format!("no crew is named `{name}`; give a `team` too to make it"),
                ));
            }
        };
        let id = make_crew(conn, slug, name, team)?;
        self.known.insert(name.to_string(), (id, team.to_string()));
        self.made
            .push(json!({ "id": id, "name": name, "team": team }));
        Ok((id, name.to_string()))
    }
}

/// What to say when someone who is in the program already is listed with
/// another crew or project.
fn kept(p: &Person, crew: &str, project: Option<&str>) -> Option<String> {
    let mut other = Vec::new();
    if let Some(c) = given(&p.crew).filter(|c| *c != crew) {
        other.push(format!("crew `{c}`"));
    }
    if let Some(pr) = given(&p.project).filter(|pr| Some(*pr) != project) {
        other.push(format!("project `{pr}`"));
    }
    (!other.is_empty()).then(|| format!("your list says {}; not changed", other.join(" and ")))
}

/// Add everyone who can be added and say what happened to each person. All the
/// changes are saved together, or none of them if the database fails.
fn add_people(conn: &Connection, slug: &str, people: &[Person]) -> Result<Value, Refusal> {
    // Dropped without a commit, on any `?` below, it undoes everything.
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate).map_err(internal)?;
    let here: HashMap<i64, (String, Option<String>)> = members(conn, slug)
        .map_err(internal)?
        .into_iter()
        .map(|m| (m.user, (m.crew, m.project)))
        .collect();
    let mut crews = Crews::load(conn, slug).map_err(internal)?;
    let mut seen = HashSet::new();
    let (mut added, mut already, mut not_added) = (Vec::new(), Vec::new(), Vec::new());
    for p in people {
        let placed = (|| {
            let (user, username) = find_account(conn, &p.who)?;
            if seen.contains(&user) {
                return Err(fail(
                    StatusCode::CONFLICT,
                    format!(
                        "`{username}` is in this list more than once; the earlier one was used"
                    ),
                ));
            }
            if let Some((crew, project)) = here.get(&user) {
                seen.insert(user);
                let mut v = json!({
                    "who": p.who, "username": username, "crew": crew, "project": project,
                });
                if let Some(note) = kept(p, crew, project.as_deref()) {
                    v["note"] = json!(note);
                }
                already.push(v);
                return Ok(());
            }
            let project = linked_project(p.project.as_deref())?;
            let (crew_id, crew) = crews.place(conn, slug, p)?;
            conn.prepare_cached(
                "INSERT INTO crew_members (crew_id, user_id, project, added_at)
                 VALUES (?1, ?2, ?3, ?4)",
            )
            .and_then(|mut q| q.execute(params![crew_id, user, project, now()]))
            .map_err(internal)?;
            seen.insert(user);
            added.push(json!({
                "who": p.who, "username": username, "crew": crew, "project": project,
            }));
            Ok(())
        })();
        match placed {
            Ok(()) => {}
            // The server's trouble, not this person's.
            Err(e) if e.0.is_server_error() => return Err(e),
            Err((_, why)) => not_added.push(json!({ "who": p.who, "error": why["error"] })),
        }
    }
    tx.commit().map_err(internal)?;
    Ok(json!({
        "program": slug,
        "counts": {
            "added": added.len(),
            "already_in": already.len(),
            "not_added": not_added.len(),
        },
        "crews_made": crews.made,
        "added": added,
        "already_in": already,
        "not_added": not_added,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::programs::tests::{call, rig, Rig};

    const URI: &str = "/api/programs/afterglow/members";

    async fn add(r: &Rig, people: Value) -> Value {
        let (code, v) = r.go("POST", URI, json!({ "members": people })).await;
        assert_eq!(code, StatusCode::OK, "{v}");
        v
    }

    /// Who is where: `username crew/team project`.
    fn roster(r: &Rig) -> Vec<String> {
        let c = db::lock(&r.conn);
        let mut q = c
            .prepare(
                "SELECT u.username || ' ' || c.name || '/' || c.team || ' ' || COALESCE(m.project, '-')
                 FROM crew_members m JOIN crews c ON c.id = m.crew_id
                 JOIN users u ON u.id = m.user_id ORDER BY u.username",
            )
            .unwrap();
        let rows = q.query_map([], |x| x.get(0)).unwrap();
        rows.map(Result::unwrap).collect()
    }

    fn crew_count(r: &Rig) -> i64 {
        db::lock(&r.conn)
            .query_row("SELECT COUNT(*) FROM crews", [], |x| x.get(0))
            .unwrap()
    }

    fn whos(list: &Value) -> Vec<&str> {
        let list = list.as_array().unwrap();
        list.iter().map(|v| v["who"].as_str().unwrap()).collect()
    }

    #[tokio::test]
    async fn a_list_that_is_part_good_adds_the_good_part_and_says_why_not_the_rest() {
        let r = rig();
        for name in ["ada", "grace", "linus", "mary"] {
            r.user(name);
        }
        let owls = r.crew("Owls", "Moon").await;
        r.join(owls, "ada", "robot").await;
        let long = "p".repeat(101);
        let v = add(
            &r,
            json!([
                {"who": "Grace ", "project": " site ", "crew": "Owls"},
                {"who": "nobody", "project": "x", "crew": "Ghosts", "team": "Sun"},
                {"who": "ada", "project": "robot", "crew": "Owls"},
                {"who": "linus", "crew": "Larks", "team": "Sun"},
                {"who": "GRACE", "project": "other"},
                {"who": "mary", "project": long},
                {"who": "mary", "crew": "Finches"},
                {"who": "mary", "crew": "Owls", "team": "Sun"},
                {"who": "mary", "team": "Sun"},
                {"who": "mary", "crew": "c".repeat(61), "team": "Sun"},
                {"who": ""},
            ]),
        )
        .await;
        assert_eq!(
            v["counts"],
            json!({"added": 2, "already_in": 1, "not_added": 8})
        );
        assert_eq!(whos(&v["added"]), ["Grace ", "linus"]);
        assert_eq!(v["added"][0]["username"], "grace");
        assert_eq!(whos(&v["already_in"]), ["ada"]);
        assert!(v["already_in"][0].get("note").is_none(), "{v}");
        let why: Vec<&str> = v["not_added"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x["error"].as_str().unwrap())
            .collect();
        for (i, want) in [
            "no such Ember username",
            "`grace` is in this list more than once",
            "project names must be 1-100 bytes",
            "no crew is named `Finches`; give a `team` too",
            "the crew `Owls` is in the team `Moon`, not `Sun`",
            "a team, but no crew",
            "crew name: 1-60 characters",
            "no such Ember username",
        ]
        .iter()
        .enumerate()
        {
            assert!(why[i].starts_with(want), "{i}: {}", why[i]);
        }
        assert_eq!(
            roster(&r),
            [
                "ada Owls/Moon robot",
                "grace Owls/Moon site",
                "linus Larks/Sun -"
            ]
        );
        // A crew is only made for someone who goes in it.
        assert_eq!(v["crews_made"].as_array().unwrap().len(), 1);
        assert_eq!(v["crews_made"][0]["name"], "Larks");
        assert_eq!(crew_count(&r), 2);
    }

    #[tokio::test]
    async fn sending_the_list_again_changes_nothing() {
        let r = rig();
        r.user("ada");
        r.user("grace");
        let list = json!([
            {"who": "ada", "project": "robot", "crew": "Owls", "team": "Moon"},
            {"who": "grace", "project": "site"},
        ]);
        assert_eq!(add(&r, list.clone()).await["counts"]["added"], 2);
        // Ada's project was changed since, by hand.
        r.join(1, "ada", "next").await;
        let before = roster(&r);
        assert_eq!(
            before,
            ["ada Owls/Moon next", "grace Everyone/Everyone site"]
        );
        let v = add(&r, list).await;
        assert_eq!(
            v["counts"],
            json!({"added": 0, "already_in": 2, "not_added": 0})
        );
        assert_eq!(v["already_in"][0]["project"], "next");
        assert_eq!(
            v["already_in"][0]["note"],
            "your list says project `robot`; not changed"
        );
        assert!(v["already_in"][1].get("note").is_none(), "{v}");
        let v = add(&r, json!([{"who": "ada", "crew": "Larks", "team": "Sun"}])).await;
        assert_eq!(
            v["already_in"][0]["note"],
            "your list says crew `Larks`; not changed"
        );
        assert_eq!(roster(&r), before);
        assert_eq!(crew_count(&r), 2);
    }

    #[tokio::test]
    async fn slack_ids_work_and_are_never_taken_for_usernames() {
        let r = rig();
        let ada = r.user("ada");
        db::set_slack_id(&db::lock(&r.conn), ada, Some("U0ADA12345")).unwrap();
        // Someone picked a username that spells another person's id.
        r.user("u0grace777");
        let v = add(
            &r,
            json!([
                {"who": "U0ADA12345", "project": "robot"},
                {"who": "ada", "project": "robot"},
                {"who": "U0GRACE777"},
            ]),
        )
        .await;
        assert_eq!(v["added"][0]["username"], "ada");
        assert_eq!(v["counts"]["added"], 1);
        let why = v["not_added"][1]["error"].as_str().unwrap();
        assert!(why.contains("no Ember account has that Slack id"), "{why}");
        assert_eq!(roster(&r), ["ada Everyone/Everyone robot"]);
    }

    #[tokio::test]
    async fn a_crew_in_another_program_is_not_touched() {
        let r = rig();
        r.user("ada");
        db::lock(&r.conn)
            .execute_batch(
                "INSERT INTO programs (slug, name, created_at) VALUES ('other', 'Other', 0);
                 INSERT INTO crews (id, program, name, team, created_at) VALUES (9, 'other', 'Owls', 'Sun', 0);
                 INSERT INTO crew_members (crew_id, user_id, project, added_at) VALUES (9, 1, 'theirs', 0);",
            )
            .unwrap();
        // Being in another program is no obstacle, and its crews aren't ours.
        let v = add(&r, json!([{"who": "ada", "crew": "Owls"}])).await;
        assert_eq!(v["counts"]["not_added"], 1);
        let v = add(
            &r,
            json!([{"who": "ada", "crew": "Owls", "team": "Moon", "project": "ours"}]),
        )
        .await;
        assert_eq!(v["counts"]["added"], 1);
        assert_eq!(roster(&r), ["ada Owls/Sun theirs", "ada Owls/Moon ours"]);
    }

    #[tokio::test]
    async fn a_bad_call_adds_nobody() {
        let r = rig();
        r.user("ada");
        let good = json!({"members": [{"who": "ada"}]});
        for key in [None, Some("ember_pk_wrong"), Some("token-ada")] {
            let (code, _) = call(&r.app, "POST", URI, key, good.clone()).await;
            assert_eq!(code, StatusCode::UNAUTHORIZED);
        }
        let (code, _) = r
            .go("POST", "/api/programs/other/members", good.clone())
            .await;
        assert_eq!(code, StatusCode::FORBIDDEN);
        let many: Vec<Value> = (0..=MAX_PEOPLE).map(|_| json!({"who": "ada"})).collect();
        for (body, want) in [
            (json!({"members": []}), StatusCode::BAD_REQUEST),
            (json!({ "members": many }), StatusCode::BAD_REQUEST),
            (json!({}), StatusCode::UNPROCESSABLE_ENTITY),
            (
                json!({"members": [{"who": "ada"}, {"who": "ada", "projct": "x"}]}),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
        ] {
            let (code, v) = r.go("POST", URI, body).await;
            assert_eq!(code, want, "{v}");
        }
        assert!(roster(&r).is_empty());
        assert_eq!(crew_count(&r), 0);
    }

    #[tokio::test]
    async fn a_database_error_part_way_undoes_the_whole_list() {
        let r = rig();
        r.user("ada");
        r.user("grace");
        db::lock(&r.conn)
            .execute_batch(
                "CREATE TRIGGER broken BEFORE INSERT ON crew_members WHEN NEW.user_id = 2
                 BEGIN SELECT RAISE(ABORT, 'disk trouble'); END;",
            )
            .unwrap();
        let body = json!({"members": [{"who": "ada"}, {"who": "grace"}]});
        let (code, _) = r.go("POST", URI, body).await;
        assert_eq!(code, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(roster(&r).is_empty());
        assert_eq!(crew_count(&r), 0);
        // And the server carries on.
        let v = add(&r, json!([{"who": "ada"}])).await;
        assert_eq!(v["counts"]["added"], 1);
    }

    #[tokio::test]
    async fn the_biggest_list_goes_in_with_one_call() {
        let r = rig();
        {
            let c = db::lock(&r.conn);
            c.execute_batch("BEGIN").unwrap();
            for i in 0..MAX_PEOPLE {
                db::create_user(&c, &format!("person-{i}"), &format!("token-{i}"), 0).unwrap();
            }
            c.execute_batch("COMMIT").unwrap();
        }
        // Every field as long as it can be, to show the body fits too.
        let people: Vec<Value> = (0..MAX_PEOPLE)
            .map(|i| {
                json!({
                    "who": format!("person-{i}"),
                    "project": format!("{i:0>100}"),
                    "crew": format!("{:0>60}", i / 5),
                    "team": format!("{:0>30}", "Sun"),
                })
            })
            .collect();
        let v = add(&r, json!(people)).await;
        assert_eq!(v["counts"]["added"], MAX_PEOPLE, "{}", v["not_added"][0]);
        assert_eq!(v["crews_made"].as_array().unwrap().len(), MAX_PEOPLE / 5);
        assert_eq!(roster(&r).len(), MAX_PEOPLE);
    }
}
