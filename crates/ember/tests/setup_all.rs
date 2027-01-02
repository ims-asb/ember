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

/// Every file a tool's hooks can live in, under a home folder.
const HOOK_FILES: &[(&str, &str)] = &[
    ("claude-code", ".claude/settings.json"),
    ("cursor", ".cursor/hooks.json"),
    ("gemini", ".gemini/settings.json"),
    ("qwen", ".qwen/settings.json"),
    ("droid", ".factory/settings.json"),
    ("windsurf", ".codeium/windsurf/hooks.json"),
    ("antigravity", ".gemini/config/hooks.json"),
    ("opencode", ".config/opencode/plugins/ember.js"),
];

#[test]
fn settings_in_another_encoding_are_never_written_over() {
    let home = std::env::temp_dir().join(format!("ember-setup-enc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    // "Rene" with an accent as Windows' Western encoding saves it, and UTF-16
    // as PowerShell's `>` saves it.
    let latin1 = b"{\n  \"name\": \"Ren\xe9\"\n}\n".to_vec();
    let utf16: Vec<u8> = "\u{feff}{\"name\": \"x\"}"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    for theirs in [latin1, utf16] {
        for (tool, file) in HOOK_FILES {
            let path = home.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, &theirs).unwrap();
            let (code, out) = ember(&home, &["setup", tool, "--write"]);
            assert_eq!(std::fs::read(&path).unwrap(), theirs, "{tool}: {out}");
            assert_eq!(code, Some(1), "{tool}: {out}");
        }
    }
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn a_byte_order_mark_does_not_stop_setup() {
    let home = std::env::temp_dir().join(format!("ember-setup-bom-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".gemini")).unwrap();
    let path = home.join(".gemini/settings.json");
    std::fs::write(&path, "\u{feff}{\"theme\": \"dark\"}").unwrap();
    let (code, out) = ember(&home, &["setup", "gemini", "--write"]);
    assert_eq!(code, Some(0), "{out}");
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.contains("\"theme\"") && text.contains("hook gemini"),
        "{text}"
    );
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn removing_from_a_file_ember_cannot_read_says_so() {
    let home = std::env::temp_dir().join(format!("ember-setup-rm-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".gemini")).unwrap();
    let path = home.join(".gemini/settings.json");
    let (code, out) = ember(&home, &["setup", "gemini", "--write"]);
    assert_eq!(code, Some(0), "{out}");
    // Someone's own edit leaves a comma too many.
    let broken = std::fs::read_to_string(&path).unwrap() + ",";
    std::fs::write(&path, &broken).unwrap();
    let (code, out) = ember(&home, &["setup", "all", "--remove", "--write"]);
    assert_eq!(code, Some(1), "{out}");
    assert!(!out.contains("isn't set up in any"), "{out}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
    let _ = std::fs::remove_dir_all(&home);
}

/// Run `ember` where no file can grow past `kb` KB, as on a disk that is
/// nearly full: a longer write is cut off half way.
#[cfg(target_os = "linux")]
fn ember_on_a_full_disk(home: &std::path::Path, kb: u32, args: &str) -> Option<i32> {
    let ember = env!("CARGO_BIN_EXE_ember");
    // `ulimit -f` counts blocks of 512 bytes in a plain sh.
    let run = format!("trap '' XFSZ; ulimit -f {}; '{ember}' {args}", kb * 2);
    Command::new("sh")
        .args(["-c", &run])
        .env("HOME", home)
        .env("EMBER_DIR", home.join("data"))
        .output()
        .unwrap()
        .status
        .code()
}

#[cfg(target_os = "linux")]
#[test]
fn a_full_disk_does_not_cut_settings_in_half() {
    let home = std::env::temp_dir().join(format!("ember-setup-full-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".gemini")).unwrap();
    let path = home.join(".gemini/settings.json");
    // Fits in 4 KB, but not with Ember's hooks added.
    let theirs = format!("{{\"note\": \"{}\"}}", "x".repeat(4000));
    std::fs::write(&path, &theirs).unwrap();
    let code = ember_on_a_full_disk(&home, 4, "setup gemini --write");
    assert_eq!(code, Some(1));
    assert!(std::fs::read_to_string(&path).unwrap() == theirs);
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
