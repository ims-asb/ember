//! `ember-server`: accounts, sync, and public profiles.
//!
//! Environment:
//!   EMBER_DB           SQLite file (default `ember.db`)
//!   EMBER_ADDR         listen address (default `127.0.0.1:8787`)
//!   EMBER_OPEN_SIGNUP  set to `1` to allow `POST /api/signup` (for testing until
//!                      Hack Club sign-in is added)

mod api;
mod db;

#[tokio::main]
async fn main() {
    let path = std::env::var("EMBER_DB").unwrap_or_else(|_| "ember.db".into());
    let addr = std::env::var("EMBER_ADDR").unwrap_or_else(|_| "127.0.0.1:8787".into());
    let open_signup = std::env::var("EMBER_OPEN_SIGNUP").as_deref() == Ok("1");

    let conn = db::open(&path).unwrap_or_else(|e| panic!("cannot open {path}: {e}"));
    let app = api::router(api::AppState::new(conn, open_signup));
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .unwrap_or_else(|e| panic!("cannot listen on {addr}: {e}"));
    println!("ember-server listening on http://{addr} (db: {path})");
    axum::serve(listener, app).await.expect("server error");
}
