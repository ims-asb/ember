//! The organizer's pages: who is in the program, their hours over the whole
//! program, and adding, changing or removing someone. Same sign-in, forms and
//! rules as the other review pages in `program_ui.rs`, and the same code as the
//! JSON API in `programs.rs`.

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, Router};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::Value;

use crate::api::{escape, hours, AppState};
use crate::db;
use crate::program_ui::{
    csrf_refused, error_text, guard, nav, notice_html, page, same, wide_page, Session,
};
use crate::programs;
use crate::review_queue::{code_spans, dates, plural, receipt_path, secs, text};

/// The crew for a program that doesn't use crews.
const EVERYONE: &str = "Everyone";
/// How many people one form can add.
const MAX_LINES: usize = 200;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/p/{slug}/members", get(list_page).post(add_post))
        .route(
            "/p/{slug}/members/{username}",
            get(member_page).post(change_post),
        )
        .route("/p/{slug}/members/{username}/remove", post(remove_post))
}

fn members_path(slug: &str) -> String {
    format!("/p/{}/members", ember_core::encode(slug))
}

fn member_path(slug: &str, username: &str) -> String {
    format!("{}/{}", members_path(slug), ember_core::encode(username))
}

fn failed(what: &str) -> Response {
    page(
        "Members",
        StatusCode::INTERNAL_SERVER_ERROR,
        &format!("<p class=err role=alert>{what}</p>"),
    )
}

// ---- everyone ------------------------------------------------------------------

#[derive(Deserialize, Default)]
#[serde(default)]
struct AddForm {
    csrf: String,
    people: String,
    crew: String,
    team: String,
}

fn waiting_cell(m: &Value) -> String {
    match m["waiting_receipts"].as_u64().unwrap_or(0) as usize {
        0 => String::new(),
        n => format!(
            "{} <span class=muted>({})</span>",
            hours(secs(m, "waiting_secs")),
            plural(n, "receipt", "receipts")
        ),
    }
}

fn table(slug: &str, list: &[Value]) -> String {
    let rows: String = list
        .iter()
        .map(|m| {
            let name = text(m, "username");
            let who = format!(
                "<a href='{}'><b>{}</b></a>",
                escape(&member_path(slug, name)),
                escape(name)
            );
            if m["suspended"] == true {
                return format!(
                    "<tr><td>{who}</td><td>{}</td><td>{}</td><td colspan=5>Suspended account, left out</td></tr>",
                    escape(text(m, "crew")),
                    escape(text(m, "project")),
                );
            }
            let project = match text(m, "project") {
                "" => "<span class=muted>none</span>".to_string(),
                p => escape(p),
            };
            let mark = if m["warning"].is_string() {
                " <span class=heldmark>nothing to show yet</span>"
            } else {
                ""
            };
            format!(
                "<tr><td>{who}</td><td>{}</td><td>{project}{mark}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                escape(text(m, "crew")),
                hours(secs(m, "credited_secs")),
                waiting_cell(m),
                hours(secs(m, "approved_secs")),
                hours(secs(m, "manual_secs")),
                hours(secs(m, "approved_total_secs")),
            )
        })
        .collect();
    format!(
        "<p class=muted>Hours are for the whole program, not one week. Counted: what Ember \
         counted for the linked project, with or without a receipt. Waiting: verified time on \
         receipts nobody has decided. Total: approved plus hardware.</p>\
         <div class=scroll><table class=roster><tr><th>Member</th><th>Crew</th><th>Linked project</th>\
         <th>Counted</th><th>Waiting</th><th>Approved</th><th>Hardware</th><th>Total</th></tr>\
         {rows}</table></div>"
    )
}

fn list_view(
    conn: &Connection,
    slug: &str,
    sess: &Session,
    f: &AddForm,
    notice: &str,
    status: StatusCode,
) -> Response {
    let Ok(list) = programs::roster(conn, slug, None) else {
        return failed("Could not read the members.");
    };
    let crews: String = programs::crew_names(conn, slug)
        .unwrap_or_default()
        .iter()
        .map(|(_, name)| format!("<option value='{}'>", escape(name)))
        .collect();
    let mut body = nav(slug, sess, "members", "Members");
    body += notice;
    body += &if list.is_empty() {
        "<p>Nobody is in this program yet.</p>".to_string()
    } else {
        table(slug, &list)
    };
    body += &format!(
        "<h2>Add people</h2><form method=post action='{action}' class=many>\
         <input type=hidden name=csrf value='{csrf}'>\
         <label for=mp>One person per line: Ember username or Slack ID, a comma, then their project</label>\
         <textarea id=mp name=people rows=5 placeholder='ada, tui-todo' required>{people}</textarea>\
         <p class=muted>Spell the project the way Ember does. That's usually the name of its folder.</p>\
         <details{open}><summary>Crew and team</summary>\
         <p class=muted>Leave these empty if your program doesn't use crews.</p>\
         <label for=mc>Crew</label><input id=mc name=crew type=text maxlength=60 list=crews value='{crew}'>\
         <datalist id=crews>{crews}</datalist>\
         <label for=mt>Team, for a new crew</label>\
         <input id=mt name=team type=text maxlength=30 value='{team}'></details>\
         <p><button type=submit>Add people</button></p></form>",
        action = escape(&members_path(slug)),
        csrf = escape(&sess.csrf),
        people = escape(&f.people),
        open = if f.crew.is_empty() && f.team.is_empty() { "" } else { " open" },
        crew = escape(&f.crew),
        team = escape(&f.team),
    );
    wide_page("Members", status, &body)
}

async fn list_page(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
) -> Response {
    let conn = db::lock(&s.conn);
    let sess = match guard(&conn, &headers, &slug) {
        Ok(x) => x,
        Err(r) => return r,
    };
    list_view(&conn, &slug, &sess, &AddForm::default(), "", StatusCode::OK)
}

/// The crew named in the form, made if it's new.
fn crew_for(conn: &Connection, slug: &str, f: &AddForm) -> Result<i64, String> {
    let or_everyone = |s: &str| match s.trim() {
        "" => EVERYONE.to_string(),
        s => s.to_string(),
    };
    let name = or_everyone(&f.crew);
    let crews = programs::crew_names(conn, slug).map_err(|_| "Could not read the crews.")?;
    if let Some((id, _)) = crews.iter().find(|(_, n)| *n == name) {
        return Ok(*id);
    }
    programs::make_crew(conn, slug, &name, &or_everyone(&f.team)).map_err(|e| error_text(&e))
}

async fn add_post(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Form(f): Form<AddForm>,
) -> Response {
    let conn = db::lock(&s.conn);
    let sess = match guard(&conn, &headers, &slug) {
        Ok(x) => x,
        Err(r) => return r,
    };
    if !same(&f.csrf, &sess.csrf) {
        return csrf_refused(&slug);
    }
    let refuse = |msg: String| {
        let notice = notice_html(&Some((false, msg)));
        list_view(&conn, &slug, &sess, &f, &notice, StatusCode::BAD_REQUEST)
    };
    let lines: Vec<&str> = f
        .people
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.is_empty() {
        return refuse("Type at least one person.".into());
    }
    if lines.len() > MAX_LINES {
        return refuse(format!("At most {MAX_LINES} people at a time."));
    }
    // One transaction, so a new crew isn't left behind when nobody could be added.
    let Ok(tx) = conn.unchecked_transaction() else {
        return failed("Could not save.");
    };
    let mut added: Vec<(String, Option<String>)> = Vec::new();
    let mut refused: Vec<(&str, String)> = Vec::new();
    let crew = match crew_for(&conn, &slug, &f) {
        Ok(c) => c,
        Err(msg) => {
            drop(tx);
            return refuse(msg);
        }
    };
    for line in lines {
        let (who, project) = line.split_once(',').unwrap_or((line, ""));
        // Someone already here is left alone: a second paste of the same list
        // must not undo a project that was changed since.
        let done = match programs::on_roster(&conn, &slug, who) {
            Ok(Some((name, _))) => Err(format!(
                "{name} is in the program already. Open their page to change something"
            )),
            Ok(None) => {
                programs::set_member(&conn, &slug, crew, who, project).map_err(|e| error_text(&e))
            }
            Err(e) => Err(error_text(&e)),
        };
        match done {
            Ok(v) => added.push((
                text(&v, "username").to_string(),
                v["warning"].as_str().map(String::from),
            )),
            Err(why) => refused.push((line, why)),
        }
    }
    if added.is_empty() {
        drop(tx);
    } else if tx.commit().is_err() {
        return failed("Could not save.");
    }
    let mut notice = String::new();
    if !added.is_empty() {
        notice += &notice_html(&Some((
            true,
            format!("Added {}.", plural(added.len(), "person", "people")),
        )));
        let warned: String = added
            .iter()
            .filter_map(|(name, why)| Some((name, why.as_ref()?)))
            .map(|(name, why)| format!("<li><b>{}</b>: {}.</li>", escape(name), code_spans(why)))
            .collect();
        if !warned.is_empty() {
            notice += &format!("<p>Check these:</p><ul>{warned}</ul>");
        }
    }
    if !refused.is_empty() {
        let rows: String = refused
            .iter()
            .map(|(line, why)| format!("<li>{}: {}.</li>", escape(line), code_spans(why)))
            .collect();
        notice += &format!("<p class=err role=alert>Not added:</p><ul>{rows}</ul>");
    }
    // Only what still needs fixing stays in the form.
    let left = AddForm {
        people: refused
            .iter()
            .map(|(line, _)| *line)
            .collect::<Vec<_>>()
            .join("\n"),
        crew: f.crew.clone(),
        team: f.team.clone(),
        ..AddForm::default()
    };
    let status = if added.is_empty() {
        StatusCode::BAD_REQUEST
    } else {
        StatusCode::OK
    };
    list_view(&conn, &slug, &sess, &left, &notice, status)
}

// ---- one person ----------------------------------------------------------------

fn receipts_html(slug: &str, list: &[Value]) -> String {
    if list.is_empty() {
        return "<h2>Receipts</h2><p>None for the linked project yet.</p>".into();
    }
    let rows: String = list
        .iter()
        .map(|s| {
            let d = &s["decision"];
            let (word, time) = match text(d, "decision") {
                "" if s["held"] == true => ("Waiting, held", String::new()),
                "" => ("Waiting", String::new()),
                "approved" => ("Approved", hours(secs(d, "approved_secs"))),
                _ => ("Rejected", String::new()),
            };
            format!(
                "<tr><td><a href='{}'>{}</a></td><td>{}</td><td>{}</td><td>{word}</td><td>{time}</td><td>{}</td></tr>",
                escape(&receipt_path(slug, text(s, "id"))),
                escape(&dates(secs(s, "window_from"), secs(s, "window_to"))),
                escape(text(s, "project")),
                hours(secs(s, "verified_secs")),
                escape(text(d, "reviewer")),
            )
        })
        .collect();
    format!(
        "<h2>Receipts</h2><div class=scroll><table><tr><th>Dates</th><th>Project</th>\
         <th>Verified</th><th>Decision</th><th>Approved</th><th>By</th></tr>{rows}</table></div>"
    )
}

fn member_view(
    conn: &Connection,
    slug: &str,
    sess: &Session,
    username: &str,
    notice: Option<(bool, String)>,
    status: StatusCode,
) -> Response {
    let Ok(found) = programs::roster(conn, slug, Some(username)) else {
        return failed("Could not read the members.");
    };
    let Some(m) = found.first() else {
        let body = format!(
            "{}<p>They aren't in this program. <a href='{}'>All members</a></p>",
            nav(slug, sess, "", "No such member"),
            escape(&members_path(slug))
        );
        return page("Members", StatusCode::NOT_FOUND, &body);
    };
    let Ok(receipts) = programs::member_receipts(conn, slug, username) else {
        return failed("Could not read their receipts.");
    };
    let project = text(m, "project");
    let mut body = nav(slug, sess, "", username);
    body += &format!(
        "<p><a href='{}'>&larr; All members</a></p>",
        escape(&members_path(slug))
    );
    body += &notice_html(&notice);
    if m["suspended"] == true {
        body += "<p>This account is suspended, so its hours and receipts are left out.</p>";
    } else {
        if let Some(why) = m["warning"].as_str() {
            body += &format!("<p>Nothing to show yet: {}.</p>", code_spans(why));
        }
        body += &table(slug, std::slice::from_ref(m));
        body += &receipts_html(slug, &receipts);
    }
    let crews: String = programs::crew_names(conn, slug)
        .unwrap_or_default()
        .iter()
        .map(|(id, name)| {
            let now = if m["crew_id"] == *id { " selected" } else { "" };
            format!("<option value={id}{now}>{}</option>", escape(name))
        })
        .collect();
    let waiting = m["waiting_receipts"].as_u64().unwrap_or(0) as usize;
    let first = if waiting > 0 {
        format!(
            "<p>Decide {} first. A receipt nobody has decided leaves the list when the project changes.</p>",
            plural(waiting, "waiting receipt", "waiting receipts")
        )
    } else {
        String::new()
    };
    body += &format!(
        "<h2>Change</h2>{first}<form method=post action='{at}' class=many>\
         <input type=hidden name=csrf value='{csrf}'>\
         <label for=cp>Linked project, spelled the way Ember does</label>\
         <input id=cp name=project type=text maxlength=100 value='{project}'>\
         <label for=cc>Crew</label><select id=cc name=crew>{crews}</select>\
         <p><button type=submit>Save</button></p></form>\
         <details><summary>Remove from the program</summary>\
         <p>Their hours and receipts leave these pages and the totals. Decisions are kept, so \
         adding them again brings the approved hours back.</p>\
         <form method=post action='{at}/remove'><input type=hidden name=csrf value='{csrf}'>\
         <button type=submit class=quiet>Remove {name}</button></form></details>",
        at = escape(&member_path(slug, username)),
        csrf = escape(&sess.csrf),
        project = escape(project),
        name = escape(username),
    );
    wide_page(username, status, &body)
}

async fn member_page(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path((slug, username)): Path<(String, String)>,
) -> Response {
    let conn = db::lock(&s.conn);
    let sess = match guard(&conn, &headers, &slug) {
        Ok(x) => x,
        Err(r) => return r,
    };
    member_view(&conn, &slug, &sess, &username, None, StatusCode::OK)
}

#[derive(Deserialize)]
struct ChangeForm {
    #[serde(default)]
    csrf: String,
    #[serde(default)]
    project: String,
    crew: i64,
}

async fn change_post(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path((slug, username)): Path<(String, String)>,
    Form(f): Form<ChangeForm>,
) -> Response {
    let conn = db::lock(&s.conn);
    let sess = match guard(&conn, &headers, &slug) {
        Ok(x) => x,
        Err(r) => return r,
    };
    if !same(&f.csrf, &sess.csrf) {
        return csrf_refused(&slug);
    }
    let (notice, status) = match change(&conn, &slug, &username, &f) {
        Ok(()) => ((true, "Saved.".to_string()), StatusCode::OK),
        Err((status, msg)) => ((false, msg), status),
    };
    member_view(&conn, &slug, &sess, &username, Some(notice), status)
}

fn change(
    conn: &Connection,
    slug: &str,
    username: &str,
    f: &ChangeForm,
) -> Result<(), (StatusCode, String)> {
    let sql = |_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not save.".to_string(),
        )
    };
    let refuse = |e: (StatusCode, axum::Json<Value>)| (e.0, error_text(&e));
    // Changing crew is out of one and into the other, both or neither.
    let tx = conn.unchecked_transaction().map_err(sql)?;
    let Some((_, now)) = programs::on_roster(conn, slug, username).map_err(refuse)? else {
        return Err((
            StatusCode::NOT_FOUND,
            "They aren't in this program.".to_string(),
        ));
    };
    let crews = programs::crew_names(conn, slug).map_err(sql)?;
    if !crews.iter().any(|(id, _)| *id == f.crew) {
        return Err((StatusCode::BAD_REQUEST, "No such crew.".to_string()));
    }
    if now != f.crew {
        programs::take_out(conn, now, username).map_err(refuse)?;
    }
    programs::set_member(conn, slug, f.crew, username, &f.project).map_err(refuse)?;
    tx.commit().map_err(sql)
}

#[derive(Deserialize)]
struct RemoveForm {
    #[serde(default)]
    csrf: String,
}

async fn remove_post(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path((slug, username)): Path<(String, String)>,
    Form(f): Form<RemoveForm>,
) -> Response {
    let conn = db::lock(&s.conn);
    let sess = match guard(&conn, &headers, &slug) {
        Ok(x) => x,
        Err(r) => return r,
    };
    if !same(&f.csrf, &sess.csrf) {
        return csrf_refused(&slug);
    }
    let crew = match programs::on_roster(&conn, &slug, &username) {
        Ok(Some((_, crew))) => crew,
        // Removed already, from another tab.
        _ => return Redirect::to(&members_path(&slug)).into_response(),
    };
    match programs::take_out(&conn, crew, &username) {
        Ok(()) => {
            let notice = notice_html(&Some((true, format!("Removed {username}."))));
            let blank = AddForm::default();
            list_view(&conn, &slug, &sess, &blank, &notice, StatusCode::OK)
        }
        Err(e) => {
            let notice = Some((false, error_text(&e)));
            member_view(&conn, &slug, &sess, &username, notice, e.0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::program_ui::tests::{args, csrf_in, enc, rig, Rig, WED};
    use rusqlite::params;

    const URI: &str = "/p/afterglow/members";

    async fn get(r: &Rig, sid: &str, uri: &str) -> String {
        let (code, _, html) = r.send("GET", uri, Some(sid), None).await;
        assert_eq!(code, StatusCode::OK, "{uri}: {html}");
        html
    }

    /// Post `fields` to `uri` with a good token.
    async fn send(r: &Rig, sid: &str, uri: &str, fields: &str) -> (StatusCode, String) {
        let token = csrf_in(&get(r, sid, URI).await);
        let form = format!("csrf={token}&{fields}");
        let (code, _, html) = r.send("POST", uri, Some(sid), Some(&form)).await;
        (code, html)
    }

    fn sql(r: &Rig, q: &str) {
        db::lock(&r.conn).execute_batch(q).unwrap();
    }

    /// Who is where: `(username, crew, project)`.
    fn members(r: &Rig) -> Vec<(String, String, Option<String>)> {
        let c = db::lock(&r.conn);
        let mut q = c
            .prepare(
                "SELECT u.username, c.name, m.project FROM crew_members m
                 JOIN crews c ON c.id = m.crew_id JOIN users u ON u.id = m.user_id
                 ORDER BY u.username",
            )
            .unwrap();
        let rows = q
            .query_map([], |x| Ok((x.get(0)?, x.get(1)?, x.get(2)?)))
            .unwrap();
        rows.map(Result::unwrap).collect()
    }

    fn crews(r: &Rig) -> i64 {
        db::lock(&r.conn)
            .query_row("SELECT COUNT(*) FROM crews", [], |x| x.get(0))
            .unwrap()
    }

    /// A program that has no crews and nobody in it, plus `linus` (Slack id
    /// U0LINUS777) and someone whose username spells a Slack id.
    fn empty_program() -> Rig {
        let r = rig();
        sql(&r, "DELETE FROM crew_members; DELETE FROM crews;");
        let c = db::lock(&r.conn);
        for (name, slack) in [("linus", Some("U0LINUS777")), ("u0linus778", None)] {
            db::create_user(&c, name, &format!("token-{name}"), 0).unwrap();
            let id = db::user_id(&c, name).unwrap().unwrap();
            db::set_slack_id(&c, id, slack).unwrap();
        }
        drop(c);
        r
    }

    #[tokio::test]
    async fn the_pages_need_a_session_and_a_token() {
        let r = rig();
        let ada = format!("{URI}/ada");
        let remove = format!("{ada}/remove");
        for uri in [URI, ada.as_str()] {
            let (code, _, _) = r.send("GET", uri, None, None).await;
            assert_eq!(code, StatusCode::SEE_OTHER, "{uri}");
        }
        let sid = r.login("Mara").await;
        for (uri, fields) in [
            (URI, "people=grace"),
            (ada.as_str(), "project=other&crew=1"),
            (remove.as_str(), ""),
        ] {
            let (code, _, _) = r.send("POST", uri, None, Some(fields)).await;
            assert_eq!(code, StatusCode::SEE_OTHER, "{uri}");
            for token in ["", "csrf=wrong&"] {
                let form = format!("{token}{fields}");
                let (code, _, _) = r.send("POST", uri, Some(&sid), Some(&form)).await;
                assert_eq!(code, StatusCode::FORBIDDEN, "{uri} {token}");
            }
        }
        assert_eq!(members(&r).len(), 2);
        assert_eq!(members(&r)[0].2.as_deref(), Some("robot"));
    }

    #[tokio::test]
    async fn people_are_added_by_username_or_slack_id_without_a_crew() {
        let r = empty_program();
        let sid = r.login("Mara").await;
        assert!(get(&r, &sid, URI)
            .await
            .contains("Nobody is in this program yet."));
        // Ada has a receipt for robot; linus has never sent anything.
        let people = enc("Ada, robot\n\nU0LINUS777 , tui, todo\n");
        let (code, html) = send(&r, &sid, URI, &format!("people={people}")).await;
        assert_eq!(code, StatusCode::OK);
        assert!(html.contains("Added 2 people."), "{html}");
        assert!(!html.contains("Not added"), "{html}");
        // Only the one with nothing to show is pointed out.
        assert!(
            html.contains("<li><b>linus</b>: Ember has no time"),
            "{html}"
        );
        assert!(!html.contains("<li><b>ada</b>"), "{html}");
        let all = |n: &str, p: &str| (n.to_string(), "Everyone".to_string(), Some(p.to_string()));
        assert_eq!(
            members(&r),
            [all("ada", "robot"), all("linus", "tui, todo")]
        );
    }

    #[tokio::test]
    async fn an_unknown_slack_id_is_never_taken_for_a_username() {
        let r = empty_program();
        let sid = r.login("Mara").await;
        // Someone picked a username that spells this id.
        let (code, html) = send(&r, &sid, URI, "people=U0LINUS778,robot").await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
        assert!(
            html.contains("no Ember account has that Slack id"),
            "{html}"
        );
        assert!(members(&r).is_empty());
        // Typed as a username, it is one.
        let (code, _) = send(&r, &sid, URI, "people=u0linus778,robot").await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(members(&r)[0].0, "u0linus778");
    }

    #[tokio::test]
    async fn lines_that_fail_say_why_and_stay_in_the_form() {
        let r = rig();
        let sid = r.login("Mara").await;
        db::create_user(&db::lock(&r.conn), "linus", "token-linus", 0).unwrap();
        let people = enc("linus, robot\nada, other\n<b>x</b>, y");
        let (code, html) = send(&r, &sid, URI, &format!("people={people}&crew=New&team=Sun")).await;
        assert_eq!(code, StatusCode::OK);
        assert!(html.contains("Added 1 person."), "{html}");
        assert!(html.contains("ada is in the program already"), "{html}");
        assert!(!html.contains("<b>x</b>"), "{html}");
        assert!(
            html.contains("ada, other\n&lt;b&gt;x&lt;/b&gt;, y</textarea>"),
            "{html}"
        );
        // Ada's project is as it was.
        assert_eq!(members(&r)[0].2.as_deref(), Some("robot"));
        assert_eq!(members(&r)[2].1, "New");
        // A crew nobody could be put in isn't left behind.
        let before = crews(&r);
        let (code, _) = send(&r, &sid, URI, "people=nobody&crew=Ghosts&team=Sun").await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
        assert_eq!(crews(&r), before);
        // Neither an empty form nor a huge one does anything.
        let many = enc(&"a,b\n".repeat(MAX_LINES + 1));
        for people in ["", many.as_str()] {
            let (code, _) = send(&r, &sid, URI, &format!("people={people}")).await;
            assert_eq!(code, StatusCode::BAD_REQUEST);
        }
    }

    #[tokio::test]
    async fn hours_are_for_the_whole_program() {
        let r = rig();
        let week = 7 * 86_400;
        // Two more receipts weeks apart, one of them decided twice, and days
        // of counted time in different weeks and for another project.
        r.submission("a2", "ada", 1_800, 1_800);
        r.submission("a3", "ada", 600, 600);
        sql(
            &r,
            &format!(
                "UPDATE submissions SET win_from = win_from - {week}, win_to = win_to - {week} WHERE id = 'a2';
                 INSERT INTO approvals (program, submission_id, user_id, week, decision, approved_secs, verified_secs, note, reviewer, at) VALUES
                   ('afterglow', 'a1', 1, '2026-11-30', 'approved', 3600, 0, 'x', 'Mara', {WED}),
                   ('afterglow', 'a2', 1, '2026-11-23', 'rejected', 0, 0, 'x', 'Mara', {WED}),
                   ('afterglow', 'a2', 1, '2026-11-23', 'approved', 1200, 0, 'x', 'Mara', {WED}),
                   ('other', 'a3', 1, '2026-11-30', 'approved', 600, 0, 'x', 'Zed', {WED});"
            ),
        );
        for (date, project, secs) in [
            ("2026-11-24", "robot", 3_000),
            ("2026-12-02", "robot", 4_000),
            ("2026-12-02", "side", 9_999),
        ] {
            db::lock(&r.conn)
                .execute(
                    "INSERT INTO days (user_id, date, project, credited_secs, inferred_secs,
                                       agent_alone_secs, prompts, generic_prompts)
                     VALUES (1, ?1, ?2, ?3, 0, 0, 0, 0)",
                    params![date, project, secs],
                )
                .unwrap();
        }
        let ada = programs::roster(&db::lock(&r.conn), "afterglow", Some("ada")).unwrap();
        assert_eq!(ada.len(), 1);
        for (key, want) in [
            ("credited_secs", 7_000),
            ("waiting_receipts", 1),
            ("waiting_secs", 600),
            ("approved_secs", 4_800),
            ("manual_secs", 0),
            ("approved_total_secs", 4_800),
        ] {
            assert_eq!(ada[0][key], want, "{key}");
        }
        let sid = r.login("Mara").await;
        let html = get(&r, &sid, URI).await;
        for want in [hours(7_000), hours(4_800)] {
            assert!(html.contains(&format!("<td>{want}</td>")), "{want}: {html}");
        }
        assert!(html.contains("&lt;b&gt;Owls&lt;/b&gt; &amp; co"), "{html}");
        assert!(!html.contains("<b>Owls"), "{html}");
        // Their own page has every receipt, whatever the week.
        let html = get(&r, &sid, &format!("{URI}/ada")).await;
        for id in ["a1", "a2", "a3"] {
            assert!(
                html.contains(&format!("/p/afterglow/review/{id}")),
                "{id}: {html}"
            );
        }
        assert!(!html.contains("review/g1"), "{html}");
        assert!(html.contains("Decide 1 waiting receipt first"), "{html}");
    }

    #[tokio::test]
    async fn a_suspended_member_has_no_numbers_or_receipts() {
        let r = rig();
        sql(
            &r,
            "UPDATE users SET suspended_at = 1 WHERE username = 'ada'",
        );
        let sid = r.login("Mara").await;
        let list = programs::roster(&db::lock(&r.conn), "afterglow", Some("ada")).unwrap();
        assert!(list[0]["credited_secs"].is_null());
        assert!(get(&r, &sid, URI).await.contains("Suspended account"));
        let html = get(&r, &sid, &format!("{URI}/ada")).await;
        assert!(!html.contains("review/a1"), "{html}");
    }

    #[tokio::test]
    async fn a_member_can_change_project_and_crew() {
        let r = rig();
        sql(
            &r,
            "INSERT INTO crews (id, program, name, team, created_at) VALUES (2, 'afterglow', 'Larks', 'Sun', 0);
             INSERT INTO programs (slug, name, created_at) VALUES ('other', 'Other', 0);
             INSERT INTO crews (id, program, name, team, created_at) VALUES (3, 'other', 'Theirs', 'Sun', 0);",
        );
        let sid = r.login("Mara").await;
        let uri = format!("{URI}/ada");
        let (code, html) = send(&r, &sid, &uri, "project=next&crew=2").await;
        assert_eq!(code, StatusCode::OK);
        assert!(html.contains("Saved."), "{html}");
        let ada = |crew: &str| {
            (
                "ada".to_string(),
                crew.to_string(),
                Some("next".to_string()),
            )
        };
        assert_eq!(members(&r)[0], ada("Larks"));
        // Another program's crew, or a project name that's too long, changes nothing.
        let long = "x".repeat(101);
        for (fields, status) in [
            ("project=z&crew=3".to_string(), StatusCode::BAD_REQUEST),
            (format!("project={long}&crew=1"), StatusCode::BAD_REQUEST),
        ] {
            let (code, _) = send(&r, &sid, &uri, &fields).await;
            assert_eq!(code, status, "{fields}");
            assert_eq!(members(&r)[0], ada("Larks"), "{fields}");
        }
        // Someone outside the program can't be changed from here.
        db::create_user(&db::lock(&r.conn), "linus", "token-linus", 0).unwrap();
        let (code, _) = send(&r, &sid, &format!("{URI}/linus"), "project=z&crew=1").await;
        assert_eq!(code, StatusCode::NOT_FOUND);
        assert_eq!(members(&r).len(), 2);
    }

    #[tokio::test]
    async fn removing_someone_keeps_what_was_decided() {
        let r = rig();
        let sid = r.login("Mara").await;
        let token = csrf_in(&get(&r, &sid, "/p/afterglow/review/a1").await);
        let form = format!("csrf={token}&decision=approve&hours=1&note=ok&seen=0");
        r.send("POST", "/p/afterglow/review/a1", Some(&sid), Some(&form))
            .await;
        let approved = || {
            let c = db::lock(&r.conn);
            let list = programs::roster(&c, "afterglow", Some("ada")).unwrap();
            list.first().map(|m| m["approved_secs"].clone())
        };
        assert_eq!(approved(), Some(3_600.into()));
        let (code, html) = send(&r, &sid, &format!("{URI}/ada/remove"), "").await;
        assert_eq!(code, StatusCode::OK);
        assert!(html.contains("Removed ada."), "{html}");
        assert_eq!(approved(), None);
        let (code, _, _) = r.send("GET", &format!("{URI}/ada"), Some(&sid), None).await;
        assert_eq!(code, StatusCode::NOT_FOUND);
        send(&r, &sid, URI, "people=ada,robot&crew=Back").await;
        assert_eq!(approved(), Some(3_600.into()));
    }

    #[tokio::test]
    async fn the_key_says_where_to_sign_in() {
        let r = rig();
        let out = programs::run(&db::lock(&r.conn), &args(&["key", "afterglow"]), 3).unwrap();
        assert!(out.contains("/p/afterglow/login"), "{out}");
        assert!(out.contains("/p/afterglow/members"), "{out}");
    }
}
