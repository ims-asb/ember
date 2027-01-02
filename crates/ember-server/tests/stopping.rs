// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! What `systemctl restart ember` does to the people using the server.
#![cfg(unix)]

mod common;

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::process::Command;
use std::time::{Duration, Instant};

use common::{send, Server};

/// Open a connection and send `text` on it.
fn connect(s: &Server, text: &str) -> BufReader<TcpStream> {
    let address = s.base.trim_start_matches("http://");
    let mut line = TcpStream::connect(address).unwrap();
    line.set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    line.write_all(text.as_bytes()).unwrap();
    BufReader::new(line)
}

#[test]
fn a_restart_finishes_running_requests_and_ends_live_pages() {
    let mut s = Server::start("stopping", false);
    let agent = common::agent();
    let signup = format!("{}/api/signup", s.base);
    let (code, body) = send(
        &agent,
        "POST",
        &signup,
        None,
        None,
        Some(serde_json::json!({ "username": "luke" })),
    );
    assert_eq!(code, 201, "{body}");

    // Someone has the live dashboard open.
    let mut live = connect(&s, "GET /api/users/luke/live HTTP/1.1\r\nHost: x\r\n\r\n");
    let mut line = String::new();
    while !line.starts_with("event: stats") {
        line.clear();
        assert!(live.read_line(&mut line).unwrap() > 0, "no first event");
    }
    // And an upload is half way.
    let half = "POST /api/signup HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\n\
                Content-Length: 19\r\n\r\n{\"username\"";
    let mut upload = connect(&s, half);
    std::thread::sleep(Duration::from_millis(300));

    let started = Instant::now();
    let pid = s.child.id().to_string();
    assert!(Command::new("kill")
        .args(["-TERM", &pid])
        .status()
        .unwrap()
        .success());
    std::thread::sleep(Duration::from_millis(500));
    upload.get_mut().write_all(b":\"emma\"}").unwrap();
    line.clear();
    upload.read_line(&mut line).unwrap();
    assert!(
        line.starts_with("HTTP/1.1 201"),
        "the upload was cut off: {line:?}"
    );

    let ended = s.child.wait().unwrap();
    assert!(ended.success(), "{ended}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "an open live page held the restart up for {:?}",
        started.elapsed()
    );
}
