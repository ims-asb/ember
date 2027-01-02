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
//!   EMBER_REVIEWER_TOKEN
//!                      secret that opens `GET /api/audit` for a reviewer. Unset: closed.
//!   EMBER_PROGRAM_APPROVERS
//!                      Slack ids, separated by commas, of who may approve a program
//!                      asked for at `/programs`. Unset: no requests are taken.
//!   EMBER_HACKATIME    `off` to never read Hackatime. Unset: people can add their
//!                      Hackatime time to their total (see `hackatime.rs`).
//!   EMBER_HACKATIME_SEND
//!                      `on` to let people send their Ember hours to their own
//!                      Hackatime (see `hackatime_send.rs`). Unset: off.
//!   EMBER_TRUSTED_PROXY
//!                      comma-separated IP addresses or CIDR ranges of reverse
//!                      proxies. From these, `X-Forwarded-For` gives the visitor's
//!                      address for rate limits. Unset: no header is trusted.
//!   EMBER_MIN_FREE_MB  below this much free disk, uploads are refused (default 500)
//!   EMBER_TIMELAPSE_MB how much disk shared timelapses may take together, in MB.
//!                      Unset or 0: `ember kindle share` is off (see `timelapse.rs`).

mod api;
mod approved;
mod auth;
mod backup;
mod badge;
mod badges;
mod blocks;
mod blue;
mod brand;
mod card;
mod db;
mod device;
mod graphics;
mod hackatime;
mod hackatime_send;
mod heartbeats;
mod heatmap;
mod keys;
mod leaderboard;
mod limit;
mod live;
mod missing;
mod mp4;
mod program;
mod program_board;
mod program_requests;
mod program_ui;
mod programs;
mod project_card;
mod proxy;
mod recap;
mod release;
mod review_queue;
mod seal;
mod share;
mod storage;
mod timelapse;
mod trackertracker;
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
    finish(run(&conn, args, now))
}

/// Print what an admin command had to say, and exit.
fn finish(result: Result<String, String>) -> ! {
    match result {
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
  ember-server timelapses <list|remove> ...   shared timelapse videos (run `ember-server timelapses`)
  ember-server reports <list|answer|close> ...   reports of missing time (run `ember-server reports`)
  ember-server backup <file>        write a consistent copy of the database (safe while the server runs)
  ember-server backup --into <dir>  the same, named by time, then tidy old backups in <dir>
  ember-server restore <file>       put a backup in place of the database (stop the server first;
                                    see `ember-server restore`)";

/// The server takes no flags: anything but an admin command is a mistake.
fn check_args(args: &[String]) -> Result<(), String> {
    match args.first().map(String::as_str) {
        None
        | Some("keys" | "users" | "programs" | "timelapses" | "reports" | "backup" | "restore") => {
            Ok(())
        }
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
        Some("reports") => run_admin_command(&path, missing::run, &args[1..]),
        Some("timelapses") => run_admin_command(&path, timelapse::run, &args[1..]),
        Some("backup") => finish(backup::run(&path, &args[1..])),
        Some("restore") => finish(backup::restore(&path, &args[1..])),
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
    let client_addr =
        proxy::ClientAddr::from_settings(on_fly, env("EMBER_TRUSTED_PROXY").as_deref())
            .unwrap_or_else(|e| panic!("EMBER_TRUSTED_PROXY: {e}"));
    println!("{}", client_addr.describe());
    let seal_key = seal::load_key(&conn, env("EMBER_SEAL_KEY"))
        .unwrap_or_else(|e| panic!("cannot load the seal key: {e}"));
    let max_devices = env("EMBER_MAX_DEVICES")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(api::DEFAULT_MAX_DEVICES);
    let min_free = env("EMBER_MIN_FREE_MB")
        .and_then(|v| v.parse::<u64>().ok())
        .map_or(storage::MIN_FREE, |mb| mb.saturating_mul(1 << 20));
    let timelapse_room = match env("EMBER_TIMELAPSE_MB") {
        None => 0,
        Some(v) => v
            .parse::<u64>()
            .unwrap_or_else(|_| panic!("EMBER_TIMELAPSE_MB must be a whole number of MB"))
            .saturating_mul(1 << 20),
    };
    let hackatime = hackatime::configure(&conn, env("EMBER_HACKATIME").as_deref())
        .unwrap_or_else(|e| panic!("{e}"));
    let sends = hackatime_send::configure(&conn, env("EMBER_HACKATIME_SEND").as_deref())
        .unwrap_or_else(|e| panic!("{e}"));
    if sends {
        println!("People can send their Ember hours to Hackatime");
    }
    let mut state = api::AppState::new(conn, open_signup)
        .with_client_addr(client_addr)
        .with_max_devices(max_devices)
        .with_min_free(min_free)
        .with_timelapse_room(timelapse_room)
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
    state = state.with_reviewer_token(env("EMBER_REVIEWER_TOKEN"));
    let approvers = program_requests::parse_approvers(env("EMBER_PROGRAM_APPROVERS").as_deref())
        .unwrap_or_else(|e| panic!("{e}"));
    if !approvers.is_empty() {
        println!("Organizers can ask for a program at /programs");
    }
    state = state.with_program_approvers(approvers);
    if let Some(source) = hackatime {
        hackatime::start(state.clone(), source);
    }
    if timelapse_room > 0 {
        println!(
            "Timelapse links on, {} MB for all of them",
            timelapse_room >> 20
        );
    }
    timelapse::start(state.clone());
    let app = api::router(state);
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .unwrap_or_else(|e| {
            eprintln!(
                "ember-server: cannot listen on {addr}: {e}\n\
                 Is another copy already running? Pick a different address with EMBER_ADDR."
            );
            std::process::exit(1);
        });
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
        assert!(check_args(&args(&["backup", "x.db"])).is_ok());
        assert!(check_args(&args(&["restore", "x.db"])).is_ok());
        let err = check_args(&args(&["--port", "9000"])).unwrap_err();
        assert!(
            err.contains("unexpected argument `--port`") && err.contains("usage"),
            "{err}"
        );
        assert!(check_args(&args(&["serve"])).is_err());
    }
}
