//! `ember setup git --write` through the real binary, on post-commit hooks it
//! must not touch: a hook in another language, and a hook that is a link.

use std::path::{Path, PathBuf};
use std::process::Command;

fn ember(dir: &Path, home: &Path, args: &[&str]) -> (Option<i32>, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_ember"))
        .args(args)
        .current_dir(dir)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("EMBER_DIR", home.join("data"))
        .env("EMBER_AUTO_SYNC", "0")
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.code(), text)
}

/// A fresh git repository; `None` when git isn't installed.
fn repo(name: &str) -> Option<(PathBuf, PathBuf)> {
    let root = std::env::temp_dir().join(format!("ember-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let repo = root.join("repo");
    let home = root.join("home");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let ok = Command::new("git")
        .args(["init", "-q"])
        .current_dir(&repo)
        .status()
        .is_ok_and(|s| s.success());
    ok.then_some((repo, home))
}

#[test]
fn a_hook_in_another_language_is_left_alone() {
    let Some((repo, home)) = repo("hook-python") else {
        return;
    };
    let hook = repo.join(".git/hooks/post-commit");
    let python = "#!/usr/bin/env python3\nprint(\"my hook\")\n";
    std::fs::write(&hook, python).unwrap();

    let (code, out) = ember(&repo, &home, &["setup", "git", "--write"]);
    assert_ne!(code, Some(0), "{out}");
    assert!(out.contains("isn't a shell script"), "{out}");
    assert!(
        out.contains("event commit"),
        "the line to add by hand: {out}"
    );
    assert_eq!(std::fs::read_to_string(&hook).unwrap(), python);

    // A hook an older Ember already broke this way: doctor says so.
    let line = out
        .lines()
        .find(|l| l.contains("event commit"))
        .unwrap()
        .trim();
    std::fs::write(&hook, format!("#!/usr/bin/env python3\n{line}\nprint(1)\n")).unwrap();
    let (_, out) = ember(&repo, &home, &["doctor"]);
    assert!(out.contains("isn't a shell script"), "{out}");
    let _ = std::fs::remove_dir_all(repo.parent().unwrap());
}

#[cfg(unix)]
#[test]
fn a_linked_hook_is_left_alone() {
    let Some((repo, home)) = repo("hook-link") else {
        return;
    };
    let hooks = repo.join(".git/hooks");
    // Overcommit's layout: every hook name links to one shared script.
    let shared = "#!/bin/sh\necho shared\n";
    std::fs::write(hooks.join("shared-hook"), shared).unwrap();
    std::os::unix::fs::symlink("shared-hook", hooks.join("post-commit")).unwrap();

    let (code, out) = ember(&repo, &home, &["setup", "git", "--write"]);
    assert_ne!(code, Some(0), "{out}");
    assert!(out.contains("is a link to another file"), "{out}");
    assert_eq!(
        std::fs::read_to_string(hooks.join("shared-hook")).unwrap(),
        shared
    );
    assert!(!hooks.join("shared-hook.ember-backup").exists());
    let _ = std::fs::remove_dir_all(repo.parent().unwrap());
}
