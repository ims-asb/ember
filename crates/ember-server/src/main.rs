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

mod add_members;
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
mod fault;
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
mod profile;
mod program;
mod program_board;
mod program_requests;
mod program_ui;
mod programs;
mod project_card;
mod proxy;
mod recap;
mod receipt_page;
mod release;
mod review_queue;
mod seal;
mod share;
mod sign_in;
mod storage;
mod submit;
mod timelapse;
mod trackertracker;
mod users;

use std::future::Future;
use std::process::ExitCode;
use std::time::Duration;

use api::AppState;

/// `ember-server keys ...` and `users ...` are admin commands: run one and
/// exit, no server.
type AdminCommand = fn(&rusqlite::Connection, &[String], i64) -> Result<String, String>;

fn run_admin_command(path: &str, run: AdminCommand, args: &[String]) -> Result<String, String> {
    let conn = open_db(path)?;
    run(&conn, args, api::now())
}

fn open_db(path: &str) -> Result<rusqlite::Connection, String> {
    db::open(path).map_err(|e| format!("cannot open {path}: {e}"))
}

/// Print what an admin command had to say, and exit.
fn finish(result: Result<String, String>) -> ExitCode {
    match result {
        Ok(text) => {
            println!("{text}");
            ExitCode::SUCCESS
        }
        Err(msg) => {
            eprintln!("{msg}");
            // A command line that isn't understood is exit 2, like `ember`.
            ExitCode::from(if msg.starts_with("usage") { 2 } else { 1 })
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

/// An environment variable, where an empty one counts as not set.
fn setting(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

/// A whole number from the environment. One that can't be read is left out with
/// a warning: a typo in a limit shouldn't keep the server down.
fn number<T: std::str::FromStr>(name: &str) -> Option<T> {
    let text = setting(name)?;
    let n = text.parse().ok();
    if n.is_none() {
        eprintln!("WARNING: {name}={text} is not a whole number, so the default is used");
    }
    n
}

fn main() -> ExitCode {
    let path = std::env::var("EMBER_DB").unwrap_or_else(|_| "ember.db".into());
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(msg) = check_args(&args) {
        eprintln!("{msg}");
        return ExitCode::from(2);
    }
    if let Some((command, rest)) = args.split_first() {
        return finish(match command.as_str() {
            "keys" => run_admin_command(&path, keys::run, rest),
            "users" => run_admin_command(&path, users::run, rest),
            "programs" => run_admin_command(&path, programs::run, rest),
            "reports" => run_admin_command(&path, missing::run, rest),
            "timelapses" => run_admin_command(&path, timelapse::run, rest),
            "backup" => backup::run(&path, rest),
            "restore" => backup::restore(&path, rest),
            // `check_args` lets nothing else through.
            other => Err(format!("unexpected argument `{other}`")),
        });
    }
    match run(serve(&path)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("ember-server: {msg}");
            ExitCode::FAILURE
        }
    }
}

/// Everything the server needs to answer requests, from the `EMBER_*` settings.
fn configure(path: &str) -> Result<AppState, String> {
    let open_signup = std::env::var("EMBER_OPEN_SIGNUP").as_deref() == Ok("1");
    let conn = open_db(path)?;
    if open_signup {
        println!(
            "WARNING: open sign-up is on. Anyone can make accounts. Never use this in production."
        );
    }
    // Fly sets FLY_APP_NAME; behind its proxy the client address is in a header.
    let on_fly = std::env::var_os("FLY_APP_NAME").is_some();
    let client_addr =
        proxy::ClientAddr::from_settings(on_fly, setting("EMBER_TRUSTED_PROXY").as_deref())
            .map_err(|e| format!("EMBER_TRUSTED_PROXY: {e}"))?;
    println!("{}", client_addr.describe());
    let seal_key = seal::load_key(&conn, setting("EMBER_SEAL_KEY"))
        .map_err(|e| format!("cannot load the seal key: {e}"))?;
    let max_devices = number("EMBER_MAX_DEVICES").unwrap_or(api::DEFAULT_MAX_DEVICES);
    let min_free = number::<u64>("EMBER_MIN_FREE_MB")
        .map_or(storage::MIN_FREE, |mb| mb.saturating_mul(1 << 20));
    let timelapse_room = match setting("EMBER_TIMELAPSE_MB") {
        None => 0,
        Some(v) => v
            .parse::<u64>()
            .map_err(|_| "EMBER_TIMELAPSE_MB must be a whole number of MB")?
            .saturating_mul(1 << 20),
    };
    if timelapse_room > 0 {
        println!(
            "Timelapse links on, {} MB for all of them",
            timelapse_room >> 20
        );
    }
    if hackatime_send::configure(&conn, setting("EMBER_HACKATIME_SEND").as_deref())? {
        println!("People can send their Ember hours to Hackatime");
    }
    let approvers =
        program_requests::parse_approvers(setting("EMBER_PROGRAM_APPROVERS").as_deref())?;
    if !approvers.is_empty() {
        println!("Organizers can ask for a program at /programs");
    }
    let state = AppState::new(conn, open_signup)
        .with_client_addr(client_addr)
        .with_max_devices(max_devices)
        .with_min_free(min_free)
        .with_timelapse_room(timelapse_room)
        .with_seal_key(seal_key)
        .with_reviewer_token(setting("EMBER_REVIEWER_TOKEN"))
        .with_program_approvers(approvers);
    Ok(with_sign_in(state))
}

/// Turn Hack Club sign-in on when all of its settings are there.
fn with_sign_in(state: AppState) -> AppState {
    let (Some(url), Some(client_id), Some(client_secret)) = (
        setting("EMBER_PUBLIC_URL"),
        setting("EMBER_HC_CLIENT_ID"),
        setting("EMBER_HC_CLIENT_SECRET"),
    ) else {
        println!("Hack Club sign-in off (set EMBER_PUBLIC_URL, EMBER_HC_CLIENT_ID, EMBER_HC_CLIENT_SECRET)");
        return state;
    };
    let redirect_uri = format!("{}/auth/callback", url.trim_end_matches('/'));
    println!("Hack Club sign-in on; redirect URI {redirect_uri}");
    let hc = auth::HackClub {
        client_id,
        client_secret,
        redirect_uri,
        base_url: setting("EMBER_HC_BASE_URL").unwrap_or_else(|| auth::BASE_URL.into()),
    };
    state.with_hackclub(std::sync::Arc::new(hc), &url)
}

/// How long requests that are already running get to finish when the server is
/// told to stop.
const LAST_REQUESTS: Duration = Duration::from_secs(10);

/// How long work off the request threads may go on after that, such as a slow
/// answer from Hackatime. What it hasn't saved by then is read again later.
const LAST_BACKGROUND_WORK: Duration = Duration::from_secs(1);

/// Run `work`, and then end without waiting for what it left running.
/// `#[tokio::main]` would wait for that for as long as it takes.
fn run<T>(work: impl Future<Output = Result<T, String>>) -> Result<T, String> {
    let runtime = tokio::runtime::Runtime::new().map_err(|e| format!("cannot start: {e}"))?;
    let result = runtime.block_on(work);
    runtime.shutdown_timeout(LAST_BACKGROUND_WORK);
    result
}

/// Returns when the server is told to stop: Ctrl+C, or what `systemctl restart`
/// and `docker stop` send.
async fn told_to_stop() {
    let interrupted = async {
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    let terminated = async {
        use tokio::signal::unix::{signal, SignalKind};
        match signal(SignalKind::terminate()) {
            Ok(mut s) => s.recv().await,
            Err(_) => std::future::pending().await,
        };
    };
    #[cfg(not(unix))]
    let terminated = std::future::pending::<()>();
    tokio::select! {
        () = interrupted => {}
        () = terminated => {}
    }
}

async fn serve(path: &str) -> Result<(), String> {
    if cfg!(panic = "abort") {
        println!(
            "WARNING: this build stops the whole server when one request crashes. \
             Build it with `cargo build --profile server -p ember-server`."
        );
    }
    let addr = std::env::var("EMBER_ADDR").unwrap_or_else(|_| "127.0.0.1:8787".into());
    let state = configure(path)?;
    let hackatime = {
        let conn = db::lock(&state.conn);
        hackatime::configure(&conn, setting("EMBER_HACKATIME").as_deref())?
    };
    if let Some(source) = hackatime {
        hackatime::start(state.clone(), source);
    }
    timelapse::start(state.clone());
    let hub = std::sync::Arc::clone(&state.hub);
    let app = api::router(state);
    let listener = tokio::net::TcpListener::bind(&addr).await.map_err(|e| {
        format!(
            "cannot listen on {addr}: {e}\n\
             Is another copy already running? Pick a different address with EMBER_ADDR."
        )
    })?;
    println!("ember-server listening on http://{addr} (db: {path})");

    let (stop, stopping) = tokio::sync::oneshot::channel::<()>();
    let server = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        told_to_stop().await;
        hub.close();
        println!("Stopping: no new requests, finishing the ones that are running");
        // Nobody waits for this once the server has returned.
        let _ = stop.send(());
    });
    // A visitor on a very slow line must not hold up a restart.
    let out_of_time = async {
        if stopping.await.is_err() {
            std::future::pending::<()>().await;
        }
        tokio::time::sleep(LAST_REQUESTS).await;
    };
    tokio::select! {
        ended = server => ended.map_err(|e| format!("the server stopped: {e}")),
        () = out_of_time => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stop_does_not_wait_for_slow_background_work() {
        let started = std::time::Instant::now();
        let ended = run(async {
            tokio::task::spawn_blocking(|| std::thread::sleep(Duration::from_secs(30)));
            Ok(())
        });
        assert_eq!(ended, Ok(()));
        assert!(started.elapsed() < Duration::from_secs(10));
    }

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
