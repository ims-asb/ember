//! `ember journal` must credit a project the way `ember report` does: rule 11,
//! time is never counted twice when you switch projects.

use std::process::Command;

use ember_core::{Event, EventKind};

const EMBER: &str = env!("CARGO_BIN_EXE_ember");

#[test]
fn the_devlog_does_not_count_time_spent_in_another_project() {
    let dir = std::env::temp_dir().join(format!("ember-journal-r11-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("frontend")).unwrap();
    let data = dir.join("data");
    std::env::set_var("EMBER_DIR", &data);
    // Alternate hand edits, 30 s apart: frontend, backend, frontend, ...
    let t0 = ember::store::now() - 3_600;
    for i in 0..9 {
        let project = if i % 2 == 0 { "frontend" } else { "backend" };
        ember::store::append(Event {
            ts: t0 + i * 30,
            project: project.into(),
            tool: "cli".into(),
            kind: EventKind::HumanEdit,
            diff: None,
            session: None,
        })
        .unwrap();
    }
    // What the whole log credits the frontend: 4 gaps of 30 s.
    let events: Vec<Event> = ember::store::load()
        .unwrap()
        .into_iter()
        .map(|e| e.event)
        .collect();
    let whole = ember_core::credit(&events, ember_core::Rules::default());
    assert_eq!(whole["frontend"].credited, 120);

    let out = Command::new(EMBER)
        .args(["journal", "--print", "--project", "frontend"])
        .current_dir(dir.join("frontend"))
        .env("EMBER_DIR", &data)
        .env("HOME", &dir)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(text.contains("**Time:** 2 min of my own work"), "{text}");
}
