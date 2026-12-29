//! `ember setup all` through the real binary: only tools that are installed
//! get set up, and nothing is written without --write.

use std::process::Command;

fn ember(home: &std::path::Path, args: &[&str]) -> (Option<i32>, String) {
    ember_with(home, args, &[])
}

/// `moved`: folders that the person's own settings put somewhere else.
fn ember_with(
    home: &std::path::Path,
    args: &[&str],
    moved: &[(&str, std::path::PathBuf)],
) -> (Option<i32>, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_ember"))
        .args(args)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("EMBER_DIR", home.join("data"))
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("COPILOT_HOME")
        .env_remove("JUNIE_HOME")
        .env_remove("XDG_CONFIG_HOME")
        .envs(moved.iter().map(|(k, v)| (k, v)))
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

/// Claude Code reads `$CLAUDE_CONFIG_DIR` and nothing in `~/.claude`; opencode
/// and Kilo read `$XDG_CONFIG_HOME` and nothing in `~/.config`. A hook put in
/// the usual folder never runs there.
#[test]
fn follows_settings_folders_that_were_moved() {
    let home = std::env::temp_dir().join(format!("ember-setup-moved-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let claude = home.join("work-claude");
    let config = home.join("config");
    std::fs::create_dir_all(&claude).unwrap();
    std::fs::create_dir_all(config.join("opencode")).unwrap();
    std::fs::create_dir_all(config.join("kilo")).unwrap();
    let moved = [
        ("CLAUDE_CONFIG_DIR", claude.clone()),
        ("XDG_CONFIG_HOME", config.clone()),
    ];
    let files = [
        claude.join("settings.json"),
        config.join("opencode/plugins/ember.js"),
        config.join("kilo/plugins/ember.js"),
    ];

    let (code, out) = ember_with(&home, &["setup", "all", "--write"], &moved);
    assert_eq!(code, Some(0), "{out}");
    assert!(out.contains("Found: claude-code, opencode, kilo."), "{out}");
    for file in &files {
        assert!(file.is_file(), "{} is missing\n{out}", file.display());
    }
    assert!(!home.join(".claude").exists());
    assert!(!home.join(".config").exists());

    let (_, out) = ember_with(&home, &["doctor"], &moved);
    for tool in ["Claude Code", "opencode", "Kilo Code CLI"] {
        assert!(out.contains(&format!("{tool} hook: installed")), "{out}");
    }

    let (code, out) = ember_with(&home, &["setup", "all", "--remove", "--write"], &moved);
    assert_eq!(code, Some(0), "{out}");
    let left = std::fs::read_to_string(&files[0]).unwrap_or_default();
    assert!(!left.contains("hook claude-code"), "{left}");
    assert!(!files[1].exists() && !files[2].exists());

    std::fs::remove_dir_all(&home).unwrap();
}
