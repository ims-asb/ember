//! `stoke-server users ...`: tools for the person who runs the server, to deal
//! with cheaters and abuse. Nothing is ever deleted; every action is written to
//! the `admin_log` table (`users log` prints it).

use rusqlite::Connection;

use crate::{api, auth, db};

const USAGE: &str = "usage:
  stoke-server users list [--recent N]       accounts, newest first
  stoke-server users suspend <name> [--reason TEXT]
  stoke-server users unsuspend <name>
  stoke-server users rename <old> <new> [--reason TEXT]
  stoke-server users log [--recent N]        what operators have done (default 50)";

fn flag<'a>(args: &[&'a str], name: &str) -> Result<Option<&'a str>, String> {
    match args.iter().position(|a| *a == name) {
        Some(i) => args
            .get(i + 1)
            .copied()
            .map(Some)
            .ok_or(format!("{name} needs a value")),
        None => Ok(None),
    }
}

fn recent(args: &[&str]) -> Result<Option<i64>, String> {
    match flag(args, "--recent")? {
        Some(n) => n
            .parse::<i64>()
            .ok()
            .filter(|n| *n > 0)
            .map(Some)
            .ok_or(format!("--recent needs a positive number, got `{n}`")),
        None => Ok(None),
    }
}

/// The reason, with the flag and its value taken out of `args`'s positional part.
fn positional<'a>(args: &[&'a str]) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a.starts_with("--") {
            it.next();
        } else {
            out.push(*a);
        }
    }
    out
}

/// A name an operator can give an account: the sign-up rules, and not one that
/// could look like staff (`admin`, `hc-...`).
fn check_new_name(name: &str) -> Result<(), String> {
    if !api::valid_username(name) {
        return Err("username must be 2-32 characters: a-z, 0-9, - or _".into());
    }
    if auth::is_reserved(name) {
        return Err(format!("`{name}` is a reserved name"));
    }
    Ok(())
}

fn when(ts: i64) -> String {
    stoke_core::utc_minute(ts)
}

/// Run one `users` command (`args` is what follows the word `users`) and
/// return the text to print.
pub fn run(conn: &Connection, args: &[String], now: i64) -> Result<String, String> {
    let sql = |e: rusqlite::Error| format!("database error: {e}");
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let Some((&command, rest)) = args.split_first() else {
        return Err(USAGE.into());
    };
    let reason = flag(rest, "--reason")?.unwrap_or("").trim();
    let names = positional(rest);
    let find = |name: &str| -> Result<i64, String> {
        db::user_id(conn, &name.to_lowercase())
            .map_err(sql)?
            .ok_or(format!("no account named `{name}`"))
    };
    match (command, names.as_slice()) {
        ("list", []) => {
            let users = db::list_users(conn, recent(rest)?).map_err(sql)?;
            if users.is_empty() {
                return Ok("no accounts yet".into());
            }
            let mut lines = vec![format!(
                "{:<20} {:<3} {:<10} {:<20} {:>9}  status",
                "username", "hc", "created", "last sync", "credited"
            )];
            for u in users {
                let status = match (u.suspended, &u.suspend_reason) {
                    (true, Some(r)) if !r.is_empty() => format!("SUSPENDED: {r}"),
                    (true, _) => "SUSPENDED".to_string(),
                    _ => String::new(),
                };
                lines.push(format!(
                    "{:<20} {:<3} {:<10} {:<20} {:>9}  {status}",
                    u.username,
                    if u.has_hc { "yes" } else { "no" },
                    stoke_core::utc_date(u.created_at),
                    u.last_sync_at.map(when).unwrap_or_else(|| "never".into()),
                    format!(
                        "{}h {:02}m",
                        u.credited_secs / 3600,
                        u.credited_secs % 3600 / 60
                    ),
                ));
            }
            Ok(lines.join("\n"))
        }
        ("suspend", [name]) => {
            let user = find(name)?;
            if db::is_suspended(conn, user).map_err(sql)? {
                return Err(format!("`{name}` is already suspended"));
            }
            db::set_suspended(conn, user, Some((now, reason))).map_err(sql)?;
            db::log_admin(conn, now, "suspend", &name.to_lowercase(), reason).map_err(sql)?;
            Ok(format!(
                "suspended {name}: their token can't write and their pages are hidden. Nothing was deleted."
            ))
        }
        ("unsuspend", [name]) => {
            let user = find(name)?;
            if !db::is_suspended(conn, user).map_err(sql)? {
                return Err(format!("`{name}` is not suspended"));
            }
            db::set_suspended(conn, user, None).map_err(sql)?;
            db::log_admin(conn, now, "unsuspend", &name.to_lowercase(), reason).map_err(sql)?;
            Ok(format!("unsuspended {name}"))
        }
        ("rename", [old, new]) => {
            let user = find(old)?;
            check_new_name(new)?;
            if db::user_id(conn, new).map_err(sql)?.is_some() {
                return Err(format!("`{new}` is taken"));
            }
            db::rename_user(conn, user, new).map_err(sql)?;
            let target = format!("{} -> {new}", old.to_lowercase());
            db::log_admin(conn, now, "rename", &target, reason).map_err(sql)?;
            Ok(format!("renamed {old} to {new}"))
        }
        ("log", []) => {
            let rows = db::admin_log(conn, recent(rest)?.unwrap_or(50)).map_err(sql)?;
            if rows.is_empty() {
                return Ok("nothing logged yet".into());
            }
            let lines: Vec<String> = rows
                .iter()
                .map(|r| {
                    let why = if r.reason.is_empty() {
                        String::new()
                    } else {
                        format!("  reason: {}", r.reason)
                    };
                    format!("{}  {:<9} {}{why}", when(r.at), r.action, r.target)
                })
                .collect();
            Ok(lines.join("\n"))
        }
        _ => Err(USAGE.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> Connection {
        let conn = db::open(":memory:").unwrap();
        db::create_user(&conn, "luke", "t1", 1_700_000_000).unwrap();
        db::create_hc_user(&conn, "ada", "hc-1", None, "t2", 1_700_100_000).unwrap();
        conn
    }

    fn run_ok(conn: &Connection, args: &[&str], now: i64) -> String {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        run(conn, &args, now).unwrap()
    }

    fn run_err(conn: &Connection, args: &[&str]) -> String {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        run(conn, &args, 5).unwrap_err()
    }

    #[test]
    fn list_shows_who_what_and_when() {
        let conn = conn();
        conn.execute(
            "INSERT INTO days VALUES (1, 'game', '2026-12-01', 5400, 0, 0, 1, 0)",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE users SET last_sync_at = 1796360508 WHERE id = 1",
            [],
        )
        .unwrap();
        let text = run_ok(&conn, &["list"], 9);
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines[0].contains("username") && lines[0].contains("last sync"));
        // Newest first: ada (hack club) before luke.
        assert!(
            lines[1].starts_with("ada") && lines[1].contains("yes"),
            "{text}"
        );
        assert!(lines[1].contains("never") && lines[1].contains("0h 00m"));
        assert!(lines[2].starts_with("luke") && lines[2].contains("no"));
        assert!(lines[2].contains("2023-11-14"), "created date: {text}");
        assert!(
            lines[2].contains("2026-12-04 05:01 UTC"),
            "last sync: {text}"
        );
        assert!(lines[2].contains("1h 30m"), "credited: {text}");
    }

    #[test]
    fn list_can_show_only_the_most_recent() {
        let conn = conn();
        let text = run_ok(&conn, &["list", "--recent", "1"], 9);
        assert_eq!(text.lines().count(), 2, "header and one user: {text}");
        assert!(text.contains("ada") && !text.contains("luke"));
        assert!(run_err(&conn, &["list", "--recent", "0"]).contains("positive"));
        assert!(run_err(&conn, &["list", "--recent", "x"]).contains("positive"));
        assert!(run_err(&conn, &["list", "--recent"]).contains("needs a value"));
    }

    #[test]
    fn suspend_and_unsuspend_flip_the_flag_and_are_logged() {
        let conn = conn();
        let id = db::user_id(&conn, "luke").unwrap().unwrap();
        run_ok(&conn, &["suspend", "Luke", "--reason", "fake hours"], 100);
        assert!(db::is_suspended(&conn, id).unwrap());
        assert!(run_ok(&conn, &["list"], 101).contains("SUSPENDED: fake hours"));
        assert!(run_err(&conn, &["suspend", "luke"]).contains("already suspended"));

        run_ok(&conn, &["unsuspend", "luke", "--reason", "appeal ok"], 200);
        assert!(!db::is_suspended(&conn, id).unwrap());
        assert!(run_err(&conn, &["unsuspend", "luke"]).contains("not suspended"));
        assert!(run_err(&conn, &["suspend", "ghost"]).contains("no account named"));

        let log = run_ok(&conn, &["log"], 300);
        let lines: Vec<&str> = log.lines().collect();
        assert_eq!(lines.len(), 2, "failed commands are not logged: {log}");
        assert!(
            lines[0].contains("unsuspend")
                && lines[0].contains("luke")
                && lines[0].contains("appeal ok")
        );
        assert!(lines[1].contains("1970-01-01 00:01 UTC") && lines[1].contains("suspend"));
        assert!(lines[1].contains("reason: fake hours"));
    }

    #[test]
    fn rename_follows_the_sign_up_and_reserved_rules() {
        let conn = conn();
        assert!(run_err(&conn, &["rename", "luke", "A"]).contains("2-32"));
        assert!(run_err(&conn, &["rename", "luke", "Has Space"]).contains("2-32"));
        assert!(run_err(&conn, &["rename", "luke", "admin"]).contains("reserved"));
        assert!(run_err(&conn, &["rename", "luke", "hc-staff"]).contains("reserved"));
        assert!(run_err(&conn, &["rename", "luke", "hackclub-team"]).contains("reserved"));
        assert!(run_err(&conn, &["rename", "luke", "ada"]).contains("taken"));
        assert!(run_err(&conn, &["rename", "ghost", "fine"]).contains("no account named"));
        assert!(
            db::admin_log(&conn, 10).unwrap().is_empty(),
            "refusals are not logged"
        );

        run_ok(&conn, &["rename", "luke", "luke-2"], 50);
        assert!(db::user_id(&conn, "luke").unwrap().is_none());
        let id = db::user_id(&conn, "luke-2").unwrap().unwrap();
        // The same account: its token still finds it.
        assert_eq!(db::user_for_token(&conn, "t1").unwrap().unwrap().0, id);
        let log = run_ok(&conn, &["log"], 60);
        assert!(
            log.contains("rename") && log.contains("luke -> luke-2"),
            "{log}"
        );
    }

    #[test]
    fn log_can_be_limited_and_starts_empty() {
        let conn = conn();
        assert_eq!(run_ok(&conn, &["log"], 1), "nothing logged yet");
        run_ok(&conn, &["suspend", "luke"], 10);
        run_ok(&conn, &["unsuspend", "luke"], 20);
        run_ok(&conn, &["suspend", "ada"], 30);
        let log = run_ok(&conn, &["log", "--recent", "2"], 40);
        assert_eq!(log.lines().count(), 2);
        assert!(log.lines().next().unwrap().contains("ada"), "newest first");
    }

    #[test]
    fn an_old_database_gains_the_new_columns() {
        let path = std::env::temp_dir().join(format!("stoke-old-db-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        {
            let old = Connection::open(&path).unwrap();
            old.execute_batch(
                "CREATE TABLE users (id INTEGER PRIMARY KEY, username TEXT NOT NULL UNIQUE,
                 token_hash TEXT NOT NULL UNIQUE, created_at INTEGER NOT NULL);
                 INSERT INTO users VALUES (1, 'luke', 'h', 5);",
            )
            .unwrap();
        }
        let conn = db::open(path.to_str().unwrap()).unwrap();
        run_ok(&conn, &["suspend", "luke"], 9);
        assert!(run_ok(&conn, &["list"], 9).contains("SUSPENDED"));
        drop(conn);
        // Opening again changes nothing.
        db::open(path.to_str().unwrap()).unwrap();
        for ext in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{ext}", path.display()));
        }
    }

    #[test]
    fn bad_commands_print_the_usage() {
        let conn = conn();
        for args in [
            vec![],
            vec!["nope"],
            vec!["suspend"],
            vec!["rename", "luke"],
            vec!["list", "extra"],
        ] {
            assert!(run_err(&conn, &args).starts_with("usage:"), "{args:?}");
        }
    }
}
