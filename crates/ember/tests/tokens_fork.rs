//! `ember tokens` over the transcripts `claude --resume ID --fork-session`
//! leaves: the new one starts with a copy of every reply so far, same id and
//! time.

use std::process::Command;

#[test]
fn a_forked_session_counts_its_old_replies_once() {
    let home = std::env::temp_dir().join(format!("ember-tokens-fork-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let sessions = home.join(".claude/projects/-w-game");
    std::fs::create_dir_all(&sessions).unwrap();
    let reply = |id: &str, ago: i64| {
        let time = ember_core::utc_rfc3339(ember::store::now() - ago);
        format!(
            r#"{{"timestamp":"{time}","message":{{"id":"{id}","model":"claude-sonnet-5-5","usage":{{"input_tokens":100,"output_tokens":50}}}}}}"#
        ) + "\n"
    };
    let first = reply("m1", 600);
    std::fs::write(sessions.join("a.jsonl"), &first).unwrap();
    std::fs::write(sessions.join("b.jsonl"), first + &reply("m2", 300)).unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_ember"))
        .arg("tokens")
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("EMBER_DIR", home.join("data"))
        .env("CODEX_HOME", home.join("codex"))
        .env_remove("CLAUDE_CONFIG_DIR")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    let total: Vec<&str> = text
        .lines()
        .find(|l| l.starts_with("total"))
        .expect("a total line")
        .split_whitespace()
        .collect();
    assert_eq!(total[1..4], ["200", "0", "100"], "{text}");
    std::fs::remove_dir_all(&home).unwrap();
}
