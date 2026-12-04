//! `ember setup all` through the real binary: only tools that are installed
//! get set up, and nothing is written without --write.

use std::process::Command;

fn ember(home: &std::path::Path, args: &[&str]) -> (Option<i32>, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_ember"))
        .args(args)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("EMBER_DIR", home.join("data"))
        .env_remove("COPILOT_HOME")
        .output()
        .unwrap();
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

#[test]
fn sets_up_only_the_tools_that_are_there() {
    let home = std::env::temp_dir().join(format!("ember-setup-all-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    std::fs::create_dir_all(home.join(".gemini")).unwrap();

    let (code, out) = ember(&home, &["setup", "all"]);
    assert_eq!(code, Some(0), "{out}");
    assert!(out.contains("Found: claude-code, gemini."), "{out}");
    assert!(
        !home.join(".claude/settings.json").exists(),
        "dry run wrote a file"
    );

    let (code, out) = ember(&home, &["setup", "all", "--write"]);
    assert_eq!(code, Some(0), "{out}");
    assert!(home.join(".claude/settings.json").exists());
    assert!(home.join(".gemini/settings.json").exists());
    assert!(!home.join(".cursor").exists());

    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn says_so_when_nothing_is_installed() {
    let home = std::env::temp_dir().join(format!("ember-setup-none-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let (code, out) = ember(&home, &["setup", "all", "--write"]);
    assert_eq!(code, Some(0));
    assert!(out.contains("No supported tools found"), "{out}");
    let _ = std::fs::remove_dir_all(&home);
}
