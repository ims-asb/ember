//! `ember goal` through the real binary: set, show and clear.

use std::process::Command;

fn ember(dir: &std::path::Path, args: &[&str]) -> (Option<i32>, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_ember"))
        .args(args)
        .env("EMBER_DIR", dir)
        .env("EMBER_AUTO_SYNC", "0")
        .output()
        .unwrap();
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn goals_can_be_set_shown_and_cleared() {
    let dir = std::env::temp_dir().join(format!("ember-goal-cli-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);

    let (code, out, _) = ember(&dir, &["goal"]);
    assert_eq!(code, Some(0));
    assert!(out.contains("No goals yet"), "{out}");

    let (code, out, err) = ember(&dir, &["goal", "set", "2"]);
    assert_eq!(code, Some(0), "{err}");
    assert!(out.contains("2h 00m daily for all projects"), "{out}");
    let (code, _, err) = ember(
        &dir,
        &["goal", "set", "10", "--weekly", "--project", "game"],
    );
    assert_eq!(code, Some(0), "{err}");

    let (code, out, _) = ember(&dir, &["goal"]);
    assert_eq!(code, Some(0));
    assert!(
        out.contains("daily") && out.contains("all projects"),
        "{out}"
    );
    assert!(out.contains("weekly") && out.contains("game"), "{out}");
    assert!(out.contains("0m of 2h 00m (0%)"), "{out}");

    let (code, out, _) = ember(&dir, &["goal", "clear", "--weekly"]);
    assert_eq!(code, Some(0));
    assert!(out.contains("Cleared 1 goal."), "{out}");
    let (_, out, _) = ember(&dir, &["goal"]);
    assert!(!out.contains("weekly"), "{out}");
    let (_, out, _) = ember(&dir, &["goal", "clear"]);
    assert!(out.contains("Cleared 1 goal."), "{out}");
}

#[test]
fn bad_goal_input_is_an_error_and_saves_nothing() {
    let dir = std::env::temp_dir().join(format!("ember-goal-bad-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for args in [
        &["goal", "set"][..],
        &["goal", "set", "0"],
        &["goal", "set", "25"],
        &["goal", "set", "abc"],
        &["goal", "set", "2", "--daily", "--weekly"],
        &["goal", "bogus"],
    ] {
        let (code, _, err) = ember(&dir, args);
        assert_eq!(code, Some(1), "{args:?}: {err}");
        assert!(err.contains("ember:"), "{args:?}: {err}");
    }
    let (_, out, _) = ember(&dir, &["goal"]);
    assert!(out.contains("No goals yet"), "{out}");
}
