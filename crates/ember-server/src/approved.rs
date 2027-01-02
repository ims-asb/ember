// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember-server programs approved`: every project a program approved hours
//! for, as CSV, so anyone who counts Ember's projects can check each line
//! against its receipts and the public copy of the Unified YSWS DB.
//!
//! It is a command on the server, never a web page: approvals show on no public
//! page, so the person who runs the server decides who sees this list. Private
//! projects and suspended accounts are left out of it.
//!
//! A code link found in the DB only shows that the project is there. The
//! receipts beside it are what show Ember tracked it, so the two are always in
//! the same row. Verified hours are Ember's own: Hackatime and hardware hours
//! are never in them.

use std::collections::BTreeMap;

use ember_core::intervals;
use rusqlite::Connection;
use serde_json::Value;

use crate::db;
use crate::release::Releases;
use crate::review_queue::cell;

/// One approved project in one program.
#[derive(Default)]
struct Project {
    username: String,
    project: String,
    approved_secs: i64,
    /// The time its approved receipts count, so an hour in two is counted once.
    counted: Vec<(i64, i64)>,
    receipts: Vec<String>,
    /// How many of them were clean, released, or approved while held.
    clean: usize,
    released: usize,
    held: usize,
    code: Option<String>,
}

/// A project in the Unified DB copy.
struct DbRow {
    key: String,
    program: String,
    hours: String,
    approved: String,
}

pub struct List {
    pub csv: String,
    pub summary: String,
}

/// The list. `db_json` is a downloaded copy of the Unified DB's public
/// projects; without it, the DB columns say "not checked".
pub fn list(conn: &Connection, public_url: &str, db_json: Option<&str>) -> Result<List, String> {
    let sql = |e: rusqlite::Error| format!("database error: {e}");
    let db_rows = db_json.map(db_rows).transpose()?;
    let _read = conn.unchecked_transaction().map_err(sql)?;
    // The latest decision on each receipt, where it approves.
    let mut stmt = conn
        .prepare(
            "SELECT a.program, a.approved_secs, a.submission_id, s.user_id, s.project,
                    s.review, u.username, u.suspended_at IS NOT NULL
             FROM approvals a
             LEFT JOIN submissions s ON s.id = a.submission_id
             LEFT JOIN users u ON u.id = s.user_id
             WHERE a.decision = 'approved' AND a.id IN (
                 SELECT MAX(id) FROM approvals GROUP BY program, submission_id)
             ORDER BY a.program, u.username, s.project, s.created_at, s.id",
        )
        .map_err(sql)?;
    let mut rows = stmt.query([]).map_err(sql)?;
    let mut projects: BTreeMap<(String, String, String), Project> = BTreeMap::new();
    let mut private = std::collections::BTreeSet::new();
    let (mut deleted, mut suspended) = (0usize, 0usize);
    while let Some(r) = rows.next().map_err(sql)? {
        let program: String = r.get(0).map_err(sql)?;
        let approved: i64 = r.get(1).map_err(sql)?;
        let id: String = r.get(2).map_err(sql)?;
        // A deleted account keeps its approvals but has no receipt to show.
        let Some(user) = r.get::<_, Option<i64>>(3).map_err(sql)? else {
            deleted += 1;
            continue;
        };
        let project: String = r.get(4).map_err(sql)?;
        let review: String = r.get(5).map_err(sql)?;
        let username: String = r.get(6).map_err(sql)?;
        if r.get::<_, bool>(7).map_err(sql)? {
            suspended += 1;
            continue;
        }
        if db::is_private(conn, user, &project).map_err(sql)? {
            private.insert((program, user, project));
            continue;
        }
        let releases = Releases::load(conn, &program, user).map_err(sql)?;
        let mut stored: Value = serde_json::from_str(&review).unwrap_or_default();
        releases.apply(&id, &mut stored);
        let code = db::repo_for(conn, user, &project).map_err(sql)?;
        let p = projects
            .entry((program, username.clone(), project.clone()))
            .or_default();
        p.username = username;
        p.project = project;
        p.code = code;
        p.approved_secs = p.approved_secs.saturating_add(approved);
        p.counted.extend(releases.counted(conn, &id).map_err(sql)?);
        if crate::release::released_at(&stored).is_some() {
            p.released += 1;
        } else if db::review_held(&stored) {
            p.held += 1;
        } else {
            p.clean += 1;
        }
        p.receipts.push(format!("{public_url}/s/{id}"));
    }

    let mut csv = [
        "Program",
        "Username",
        "Project",
        "Ember verified hours",
        "Approved hours",
        "Receipt checks",
        "Receipts",
        "Code link",
        "Code link in Unified DB",
        "DB program",
        "DB hours",
        "DB approved",
    ]
    .map(cell)
    .join(",");
    csv += "\r\n";
    let dec = |s: i64| format!("{:.2}", s as f64 / 3_600.0);
    let (mut total, mut found) = (0i64, 0usize);
    for ((program, ..), p) in &projects {
        total = total.saturating_add(p.approved_secs);
        let checks = [
            (p.clean, "clean"),
            (p.released, "hold released by the program"),
            (p.held, "held, approved with a reason"),
        ]
        .iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| format!("{n} {what}"))
        .collect::<Vec<_>>()
        .join("; ");
        let key = p.code.as_deref().and_then(code_key);
        let matches: Vec<&DbRow> = db_rows
            .iter()
            .flatten()
            .filter(|d| Some(&d.key) == key.as_ref())
            .collect();
        let status = match (&db_rows, &key) {
            (None, _) => "not checked",
            (_, None) => "no code link",
            _ if matches.is_empty() => "no",
            _ => "yes",
        };
        found += usize::from(status == "yes");
        let join =
            |f: fn(&DbRow) -> &str| matches.iter().map(|d| f(d)).collect::<Vec<_>>().join("; ");
        csv += &[
            program.as_str(),
            &p.username,
            &p.project,
            &dec(intervals::total(&intervals::merge(p.counted.clone()))),
            &dec(p.approved_secs),
            &checks,
            &p.receipts.join(" "),
            p.code.as_deref().unwrap_or(""),
            status,
            &join(|d| &d.program),
            &join(|d| &d.hours),
            &join(|d| &d.approved),
        ]
        .map(cell)
        .join(",");
        csv += "\r\n";
    }
    let mut summary = format!(
        "{} approved projects, {} approved hours.",
        projects.len(),
        dec(total)
    );
    if db_rows.is_some() {
        summary += &format!(" {found} have their code link in the Unified DB copy.");
    }
    summary += &format!(
        "\nLeft out: {} private projects, {suspended} approvals of suspended accounts, \
         {deleted} of deleted accounts.",
        private.len()
    );
    Ok(List { csv, summary })
}

/// A code link reduced to what names the repository, so two ways of writing
/// one link match. None for text that names no repository or page.
fn code_key(url: &str) -> Option<String> {
    let url = url.trim().to_ascii_lowercase();
    let rest = url.split_once("://").map_or(url.as_str(), |(_, r)| r);
    let rest = rest.strip_prefix("www.").unwrap_or(rest);
    let rest = rest.split(['?', '#']).next()?.trim_end_matches('/');
    let (host, path) = rest.split_once('/')?;
    let forge = ["github.com", "gitlab.com", "codeberg.org", "bitbucket.org"].contains(&host);
    let mut path = path;
    if forge {
        for page in ["/-/", "/tree/", "/blob/", "/commit/", "/pull/", "/releases"] {
            path = path.split(page).next()?;
        }
        // A person's page is not a repository.
        if !path.contains('/') {
            return None;
        }
    }
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    (host.contains('.') && !path.is_empty()).then(|| format!("{host}/{path}"))
}

/// Read a downloaded list of projects: an array of objects, an object that
/// holds one, or one object on each line (the export of ships.hackclub.com).
/// Field names differ between the public copies (and Airtable puts them under
/// `fields`), so they are matched by letters and digits alone.
fn db_rows(text: &str) -> Result<Vec<DbRow>, String> {
    let lines: Result<Vec<Value>, _> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(serde_json::from_str)
        .collect();
    let items = match lines {
        // Two lines or more that are each JSON are not one JSON document.
        Ok(lines) if lines.len() > 1 => lines,
        _ => {
            let json: Value =
                serde_json::from_str(text).map_err(|e| format!("--db: not JSON: {e}"))?;
            match json {
                Value::Array(items) => items,
                Value::Object(map) if map.values().any(|v| v.is_array()) => map
                    .into_iter()
                    .find_map(|(_, v)| match v {
                        Value::Array(a) if !a.is_empty() => Some(a),
                        _ => None,
                    })
                    .ok_or("--db: no list of projects in that file")?,
                // An export with a single line.
                one @ Value::Object(_) => vec![one],
                _ => return Err("--db: no list of projects in that file".into()),
            }
        }
    };
    let mut out = Vec::new();
    for item in &items {
        let fields = item.get("fields").unwrap_or(item);
        let Some(fields) = fields.as_object() else {
            continue;
        };
        let get = |names: &[&str]| -> Option<&Value> {
            names.iter().find_map(|name| {
                let (_, v) = fields.iter().find(|(k, _)| {
                    let k: String = k
                        .chars()
                        .filter(char::is_ascii_alphanumeric)
                        .map(|c| c.to_ascii_lowercase())
                        .collect();
                    k == *name
                })?;
                // Airtable lookups arrive as lists.
                let v = v.as_array().and_then(|a| a.first()).unwrap_or(v);
                Some(v).filter(|v| !v.is_null())
            })
        };
        let show = |v: Option<&Value>| match v {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Number(n)) => n.to_string(),
            // ships.hackclub.com gives the program as {"id": .., "name": ..}.
            Some(Value::Object(o)) => o
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            _ => String::new(),
        };
        let Some(key) = get(&["codeurl", "codelink", "code"])
            .and_then(Value::as_str)
            .and_then(code_key)
        else {
            continue;
        };
        let approved = get(&["approvedat", "dateapproved", "approveddate"]);
        out.push(DbRow {
            key,
            program: show(get(&["ysws", "yswsname", "program"])),
            hours: show(get(&["hours", "overridehoursspent", "hoursspent"])),
            // A number is a Unix time.
            approved: match approved.and_then(Value::as_i64) {
                Some(at) => ember_core::utc_date(at),
                None => show(approved),
            },
        });
    }
    // An unknown file must not read as "nothing matches".
    if out.is_empty() {
        return Err("--db: no project with a code link in that file (field code_url)".into());
    }
    Ok(out)
}

/// The command: CSV on stdout, the counts on stderr.
pub fn run(conn: &Connection, args: &[&str]) -> Result<String, String> {
    let db_json = match args {
        [] => None,
        ["--db", file] => Some(
            std::fs::read_to_string(file).map_err(|e| format!("--db: cannot read {file}: {e}"))?,
        ),
        _ => return Err("usage: ember-server programs approved [--db <projects.json>]".into()),
    };
    let public_url = std::env::var("EMBER_PUBLIC_URL").unwrap_or_default();
    if public_url.is_empty() {
        eprintln!("EMBER_PUBLIC_URL is not set, so receipt links have no server address.");
    }
    let list = list(conn, public_url.trim_end_matches('/'), db_json.as_deref())?;
    eprintln!("{}", list.summary);
    Ok(list.csv.trim_end().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_repository_written_two_ways_has_one_key() {
        let key = code_key("https://github.com/Ada/Robot-Arm").unwrap();
        for same in [
            "http://www.github.com/ada/robot-arm/",
            "github.com/ada/robot-arm.git",
            "https://github.com/ada/robot-arm/tree/main/src",
            " https://github.com/ada/robot-arm?tab=readme#top ",
        ] {
            assert_eq!(code_key(same).as_deref(), Some(key.as_str()), "{same}");
        }
        for other in [
            "https://github.com/ada/robot-arm-2",
            "https://gitlab.com/ada/robot-arm",
        ] {
            assert_ne!(code_key(other).as_deref(), Some(key.as_str()), "{other}");
        }
        for none in ["", "n/a", "https://github.com/ada", "https://github.com/"] {
            assert_eq!(code_key(none), None, "{none:?}");
        }
    }

    #[test]
    fn a_db_copy_is_read_in_either_shape_and_an_unknown_one_is_refused() {
        let flat = r#"[{"code_url":"https://github.com/a/b","hours":4.5,"ysws":"Terra",
                       "approved_at":1796342400}]"#;
        let airtable = r#"{"records":[{"fields":{"Code URL":"https://github.com/a/b",
                       "Override Hours Spent":4.5,"YSWS–Name":["Terra"],
                       "Approved At":"2026-12-04"}}]}"#;
        for text in [flat, airtable] {
            let rows = db_rows(text).unwrap();
            assert_eq!(rows[0].key, "github.com/a/b");
            assert_eq!(
                (rows[0].program.as_str(), rows[0].hours.as_str()),
                ("Terra", "4.5")
            );
            assert_eq!(rows[0].approved, "2026-12-04");
        }
        // The export of ships.hackclub.com, unzipped.
        let line = r#"{"id":"rec1","program":{"id":"p1","name":"Terra"},"code_url":"https://github.com/a/b","hours":4.5,"approved_at":"2026-12-04T10:00:00.000Z"}"#;
        let other = r#"{"id":"rec2","program":null,"code_url":null,"hours":null}"#;
        for text in [format!("{line}\n{other}\n"), line.to_string()] {
            let rows = db_rows(&text).unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].program, "Terra");
            assert_eq!(rows[0].approved, "2026-12-04T10:00:00.000Z");
        }
        for bad in ["{}", "[]", "not json", r#"[{"name":"x"}]"#] {
            assert!(db_rows(bad).is_err(), "{bad}");
        }
    }
}
