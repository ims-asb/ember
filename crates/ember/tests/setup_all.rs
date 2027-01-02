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

/// Uninstalling the desktop app runs this: the command, or another copy, that is
/// set up on the same computer must go on counting.
#[test]
fn removing_this_copy_leaves_another_one_set_up() {
    let root = std::env::temp_dir().join(format!("ember-setup-two-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let exe = env!("CARGO_BIN_EXE_ember");
    let second = root
        .join("second copy")
        .join(std::path::Path::new(exe).file_name().unwrap());
    std::fs::create_dir_all(second.parent().unwrap()).unwrap();
    std::fs::copy(exe, &second).unwrap();
    let run = |exe: &std::path::Path, home: &std::path::Path, args: &[&str]| {
        let out = Command::new(exe)
            .args(args)
            .env("HOME", home)
            .env("USERPROFILE", home)
            .env("EMBER_DIR", home.join("data"))
            .env("SHELL", "/bin/bash")
            .env_remove("ZDOTDIR")
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("XDG_CONFIG_HOME")
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    };
    let this_copy = ["setup", "all", "--remove", "--write", "--this-copy"];
    let files = [
        ".claude/settings.json",
        ".cursor/hooks.json",
        ".config/opencode/plugins/ember.js",
    ];
    let set_up = |name: &str, with: &std::path::Path| {
        let home = root.join(name);
        for dir in [".claude", ".cursor", ".config/opencode"] {
            std::fs::create_dir_all(home.join(dir)).unwrap();
        }
        // An art app this person chose, which both copies read. Not on Windows,
        // where its startup entry is the registry's and not in this folder.
        std::fs::create_dir_all(home.join("data")).unwrap();
        if !cfg!(windows) {
            std::fs::write(home.join("data/control.json"), r#"{"apps":{"krita":""}}"#).unwrap();
        }
        run(with, &home, &["setup", "all", "--write"]);
        home
    };
    let read = |home: &std::path::Path, f: &str| std::fs::read_to_string(home.join(f));

    // The hooks run the second copy: nothing changes.
    let home = set_up("kept", &second);
    let before: Vec<String> = files.iter().map(|f| read(&home, f).unwrap()).collect();
    // Only the startup entry runs this copy, and has to run the other one instead.
    let entry = ".config/autostart/ember-apps.desktop";
    if cfg!(target_os = "linux") {
        std::fs::create_dir_all(home.join(".config/autostart")).unwrap();
        std::fs::write(
            home.join(entry),
            format!("[Desktop Entry]\nExec=\"{exe}\" apps start\n"),
        )
        .unwrap();
    }
    // So does the terminal's script.
    let script = "data/terminal.sh";
    if !cfg!(windows) {
        run(exe.as_ref(), &home, &["setup", "terminal", "--write"]);
        assert!(read(&home, script).unwrap().contains(exe));
    }
    run(exe.as_ref(), &home, &this_copy);
    if !cfg!(windows) {
        let text = read(&home, script).unwrap();
        assert!(text.contains(second.to_str().unwrap()), "{text}");
        assert!(!text.contains(exe), "{text}");
    }
    if cfg!(target_os = "linux") {
        let text = read(&home, entry).unwrap();
        assert!(text.contains(second.to_str().unwrap()), "{text}");
    }
    let after: Vec<String> = files.iter().map(|f| read(&home, f).unwrap()).collect();
    assert_eq!(before, after);
    let apps = |home| read(home, "data/control.json").is_ok_and(|c| c.contains("krita"));
    assert!(apps(&home) || cfg!(windows));

    // Only Claude Code runs the second copy: the others go.
    run(exe.as_ref(), &home, &["setup", "cursor", "--write"]);
    run(exe.as_ref(), &home, &["setup", "opencode", "--write"]);
    run(exe.as_ref(), &home, &this_copy);
    assert_eq!(read(&home, files[0]).unwrap(), before[0]);
    assert!(!read(&home, files[1]).unwrap().contains("hook cursor"));
    assert!(read(&home, files[2]).is_err());

    // Only the terminal tells the second copy.
    if !cfg!(windows) {
        let home = root.join("terminal");
        std::fs::create_dir_all(&home).unwrap();
        run(&second, &home, &["setup", "terminal", "--write"]);
        let before = read(&home, script).unwrap();
        run(exe.as_ref(), &home, &this_copy);
        assert_eq!(read(&home, script).unwrap(), before);
    }

    // The hooks run this copy, or one that is gone: they all go.
    let home = set_up("own", exe.as_ref());
    run(exe.as_ref(), &home, &this_copy);
    assert!(!read(&home, files[0]).unwrap().contains("hook claude-code"));
    assert!(!apps(&home));
    let home = set_up("gone", &second);
    std::fs::remove_file(&second).unwrap();
    run(exe.as_ref(), &home, &this_copy);
    for f in &files[..2] {
        assert!(!read(&home, f).unwrap().contains("\" hook "), "{f}");
    }
    assert!(read(&home, files[2]).is_err());

    let _ = std::fs::remove_dir_all(&root);
}

/// Without `--this-copy` it still means every copy's hooks.
#[test]
fn removing_all_takes_every_copy_out() {
    let home = std::env::temp_dir().join(format!("ember-setup-every-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    let settings = home.join(".claude/settings.json");
    let other = std::env::current_exe().unwrap();
    let command = format!(
        "\"{}\" hook claude-code",
        other.to_string_lossy().replace('\\', "/")
    );
    let text = serde_json::json!({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": command}]}]}});
    std::fs::write(&settings, text.to_string()).unwrap();
    let (code, out) = ember(&home, &["setup", "all", "--remove", "--write"]);
    assert_eq!(code, Some(0), "{out}");
    assert!(!std::fs::read_to_string(&settings)
        .unwrap()
        .contains("hook claude-code"));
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
