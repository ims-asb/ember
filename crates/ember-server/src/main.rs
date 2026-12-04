// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember-server`: accounts, sync, and public profiles.
//!
//! Environment:
//!   EMBER_DB           SQLite file (default `ember.db`)
//!   EMBER_ADDR         listen address (default `127.0.0.1:8787`)
//!   EMBER_OPEN_SIGNUP  set to `1` to allow `POST /api/signup` (local testing only)
//!   EMBER_PUBLIC_URL   this server's public address, e.g. `https://ember.example`
//!   EMBER_SEAL_KEY     secret for signing sync seals. If unset, a random one is
//!                      made on first start and kept in the database.
//!   EMBER_HC_CLIENT_ID, EMBER_HC_CLIENT_SECRET
//!                      a Hack Club Auth app (auth.hackclub.com/developer/apps)
//!                      whose redirect URI is `$EMBER_PUBLIC_URL/auth/callback`.
//!                      With all three set, people sign in at `/auth/login`.

mod api;
mod auth;
mod blocks;
mod db;
mod dev;
mod device;
mod graphics;
mod heartbeats;
mod keys;
mod leaderboard;
mod limit;
mod live;
mod program;
mod program_ui;
mod programs;
mod seal;
mod users;

/// `ember-server keys ...` and `users ...` are admin commands: run one and
/// exit, no server.
fn run_admin_command(
    path: &str,
    run: fn(&rusqlite::Connection, &[String], i64) -> Result<String, String>,
    args: &[String],
) -> ! {
    let conn = db::open(path).unwrap_or_else(|e| panic!("cannot open {path}: {e}"));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    match run(&conn, args, now) {
        Ok(text) => {
            println!("{text}");
            std::process::exit(0)
        }
        Err(msg) => {
            eprintln!("{msg}");
            // A command line that isn't understood is exit 2, like `ember`.
            std::process::exit(if msg.starts_with("usage") { 2 } else { 1 })
        }
    }
}

const USAGE: &str = "usage:
  ember-server                      run the server (settings come from EMBER_* environment variables)
  ember-server keys <create|list|revoke> ...   manage program keys (run `ember-server keys` for details)
  ember-server users <list|suspend|unsuspend|rename|log> ...   moderation (run `ember-server users`)
  ember-server programs <create|list|key|cap> ...   programs and their keys (run `ember-server programs`)
  ember-server dev seed [--users N] [--days N]   fill a fresh database with fake data (load testing)
  ember-server dev plans                         EXPLAIN QUERY PLAN for the hot queries
  ember-server dev bench [--requests N] [--concurrency N] [--only TEXT]   time the hot routes";

/// The server takes no flags: anything but an admin command is a mistake.
fn check_args(args: &[String]) -> Result<(), String> {
    match args.first().map(String::as_str) {
        None | Some("keys" | "users" | "programs") => Ok(()),
        Some("dev") => dev::check_args(&args[1..]),
        Some(other) => Err(format!(
            "unexpected argument `{other}`: ember-server takes no flags\n{USAGE}"
        )),
    }
}

#[tokio::main]
async fn main() {
    let path = std::env::var("EMBER_DB").unwrap_or_else(|_| "ember.db".into());
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(msg) = check_args(&args) {
        eprintln!("{msg}");
        std::process::exit(2);
    }
    match args.first().map(String::as_str) {
        Some("keys") => run_admin_command(&path, keys::run, &args[1..]),
        Some("users") => run_admin_command(&path, users::run, &args[1..]),
        Some("programs") => run_admin_command(&path, programs::run, &args[1..]),
        Some("dev") => {
            match dev::run(&path, &args[1..]).await {
                Ok(text) => println!("{text}"),
                Err(msg) => {
                    eprintln!("{msg}");
                    std::process::exit(1);
                }
            }
            return;
        }
        _ => {}
    }
    let addr = std::env::var("EMBER_ADDR").unwrap_or_else(|_| "127.0.0.1:8787".into());
    let open_signup = std::env::var("EMBER_OPEN_SIGNUP").as_deref() == Ok("1");

    let conn = db::open(&path).unwrap_or_else(|e| panic!("cannot open {path}: {e}"));
    if open_signup {
        println!(
            "WARNING: open sign-up is on. Anyone can make accounts. Never use this in production."
        );
    }
    // Fly sets FLY_APP_NAME; behind its proxy the client address is in a header.
    let on_fly = std::env::var_os("FLY_APP_NAME").is_some();
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let seal_key = seal::load_key(&conn, env("EMBER_SEAL_KEY"))
        .unwrap_or_else(|e| panic!("cannot load the seal key: {e}"));
    let mut state = api::AppState::new(conn, open_signup)
        .behind_fly(on_fly)
        .with_seal_key(seal_key);
    match (
        env("EMBER_PUBLIC_URL"),
        env("EMBER_HC_CLIENT_ID"),
        env("EMBER_HC_CLIENT_SECRET"),
    ) {
        (Some(url), Some(client_id), Some(client_secret)) => {
            let redirect_uri = format!("{}/auth/callback", url.trim_end_matches('/'));
            println!("Hack Club sign-in on; redirect URI {redirect_uri}");
            let hc = auth::HackClub {
                client_id,
                client_secret,
                redirect_uri,
                base_url: env("EMBER_HC_BASE_URL").unwrap_or_else(|| auth::BASE_URL.into()),
            };
            state = state.with_hackclub(std::sync::Arc::new(hc), &url);
        }
        _ => println!("Hack Club sign-in off (set EMBER_PUBLIC_URL, EMBER_HC_CLIENT_ID, EMBER_HC_CLIENT_SECRET)"),
    }
    let app = api::router(state);
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .unwrap_or_else(|e| panic!("cannot listen on {addr}: {e}"));
    println!("ember-server listening on http://{addr} (db: {path})");
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .await
    .expect("server error");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_server_rejects_flags_and_stray_arguments() {
        assert!(check_args(&args(&[])).is_ok());
        assert!(check_args(&args(&["keys", "list"])).is_ok());
        assert!(check_args(&args(&["users", "log"])).is_ok());
        assert!(check_args(&args(&["programs", "list"])).is_ok());
        let err = check_args(&args(&["--port", "9000"])).unwrap_err();
        assert!(
            err.contains("unexpected argument `--port`") && err.contains("usage"),
            "{err}"
        );
        assert!(check_args(&args(&["serve"])).is_err());
    }
}
