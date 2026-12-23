// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember explain --web` through the real binary.

use std::path::Path;
use std::process::{Command, Output};

fn ember(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ember"))
        .args(args)
        .env("EMBER_DIR", dir.join("data"))
        // No AI tool sessions to import from the real home folder.
        .env("HOME", dir)
        .env("USERPROFILE", dir)
        .env_remove("CODEX_HOME")
        .current_dir(dir)
        .output()
        .unwrap()
}

#[test]
fn web_writes_a_private_page_and_checks_its_flags() {
    let dir = std::env::temp_dir().join(format!("ember-explain-web-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let logged = ember(&dir, &["event", "test_run", "--project", "my-game"]);
    assert!(logged.status.success(), "{logged:?}");
    let page = dir.join("why.html");
    let out = page.to_str().unwrap();
    let made = ember(&dir, &["explain", "--web", "--days", "3", "--out", out]);
    assert!(made.status.success(), "{made:?}");
    let html = std::fs::read_to_string(&page).unwrap();
    assert!(html.contains("my-game"));
    assert_eq!(html.matches("<section").count(), 3);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&page).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    // Moved time shows under its new project only, and the move is no action.
    let stretches = html.matches("<li ").count();
    let moved = ember(&dir, &["move", "--from", "my-game", "--to", "site"]);
    assert!(moved.status.success(), "{moved:?}");
    ember(&dir, &["explain", "--web", "--days", "3", "--out", out]);
    let html = std::fs::read_to_string(&page).unwrap();
    assert!(html.contains("site &middot;") && !html.contains("my-game"));
    assert_eq!(html.matches("<li ").count(), stretches);

    for bad in [
        &["explain", "--out", out][..],
        &["explain", "--days", "3"],
        &["explain", "--web", "--days", "0", "--out", out],
        &["explain", "--web", "--days", "32", "--out", out],
    ] {
        assert!(!ember(&dir, bad).status.success(), "{bad:?}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
