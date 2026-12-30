// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! The readers for Cline, Roo Code, Kilo Code, Pi, Hermes Agent, Freebuff, Qwen
//! Code, Amp and Antigravity were written from each tool's documentation and
//! checked with a few clean samples. These tests run them against the files in
//! `tests/fixtures/readers`: empty and truncated files, junk, odd timestamps,
//! unicode, duplicated events and very large sessions. (`tests/fixtures/readers/README.md`
//! says what each file is for.)
//!
//! The fixtures use fixed 2026 times, so every test passes its own "now" to the
//! reader (two hours after `T0`) instead of reading the clock.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, UNIX_EPOCH};

use ember_core::{credit, Event, EventKind, PromptStats, Rules};
use rusqlite::Connection;

use crate::{freebuff, hermes, hooks, logread, pi, taskui};

/// 2026-11-19 10:00:00 UTC.
const T0: i64 = 1_795_082_400;
const NOW: i64 = T0 + 7_200;

fn fixture(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/readers")
        .join(rel)
}

fn fixture_bytes(rel: &str) -> Vec<u8> {
    std::fs::read(fixture(rel)).unwrap_or_else(|e| panic!("fixture {rel}: {e}"))
}

fn fixture_text(rel: &str) -> String {
    String::from_utf8(fixture_bytes(rel)).unwrap()
}

/// A scratch folder that is removed when the test ends.
struct Tmp(PathBuf);

impl Tmp {
    fn new(tag: &str) -> Tmp {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "ember-fixtures-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Tmp(dir)
    }

    /// Write a file as it was "last written" at `NOW`, so the readers' check
    /// on a file's age doesn't depend on when the tests happen to run.
    fn put(&self, rel: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        touch(&path);
        path
    }

    fn copy(&self, fixture_rel: &str, rel: &str) -> PathBuf {
        self.put(rel, &fixture_bytes(fixture_rel))
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn touch(path: &Path) {
    let f = std::fs::OpenOptions::new().write(true).open(path).unwrap();
    f.set_modified(UNIX_EPOCH + Duration::from_secs(NOW as u64))
        .unwrap();
}

/// `P120` is a prompt 120 seconds after `T0`, `S60` a finished turn, `T5` a tool.
fn tags(events: &[Event]) -> Vec<String> {
    events
        .iter()
        .map(|e| {
            let c = match e.kind {
                EventKind::Prompt(_) => 'P',
                EventKind::AgentStop => 'S',
                EventKind::AgentTool => 'T',
                _ => '?',
            };
            format!("{c}{}", e.ts - T0)
        })
        .collect()
}

fn prompts(events: &[Event]) -> Vec<(i64, PromptStats)> {
    events
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::Prompt(s) => Some((e.ts - T0, *s)),
            _ => None,
        })
        .collect()
}

/// What the counts of `text` must be.
fn counts(text: &str) -> (u32, u32) {
    let s = PromptStats::from_text(text);
    (s.chars, s.words)
}

fn of(s: &PromptStats) -> (u32, u32) {
    (s.chars, s.words)
}

/// Prompt text must never reach an event, only its counts.
fn assert_no_text(events: &[Event], needles: &[&str]) {
    let dump = format!("{events:?}");
    for n in needles {
        assert!(!dump.contains(n), "{n:?} leaked into {dump}");
    }
}

// ------------------------------------------------------------------ Cline, Roo Code, Kilo Code

fn cline_read(path: &Path, fp: &mut taskui::FileProgress) -> Vec<Event> {
    let file = taskui::TaskFile {
        tool: "cline",
        path: path.to_path_buf(),
    };
    taskui::read_new_at(NOW, &file, fp, &hooks::project_name).unwrap()
}

fn cline(rel: &str) -> Vec<Event> {
    let tmp = Tmp::new("cline");
    let path = tmp.copy(rel, "t1/ui_messages.json");
    let mut fp = taskui::FileProgress::default();
    let events = cline_read(&path, &mut fp);
    // Whatever the file held, reading it again finds nothing new.
    assert!(cline_read(&path, &mut fp).is_empty(), "{rel} read twice");
    events
}

#[test]
fn cline_empty_and_misshapen_files_give_nothing() {
    for rel in ["empty-file", "empty-array", "not-an-array"] {
        assert!(cline(&format!("cline/{rel}.json")).is_empty(), "{rel}");
    }
}

#[test]
fn cline_junk_entries_are_skipped_without_hiding_real_ones() {
    let events = cline("cline/junk-entries.json");
    assert_eq!(tags(&events), ["P120", "S180"]);
}

#[test]
fn cline_odd_timestamps_are_dropped_at_exactly_the_limits() {
    let events = cline("cline/odd-timestamps.json");
    // Kept: exactly 30 days old, 299 seconds ahead, and the ordinary one.
    assert_eq!(tags(&events), ["P-2584800", "P7499", "P600"]);
}

#[test]
fn cline_unicode_prompts_are_counted_not_kept() {
    let events = cline("cline/unicode.json");
    assert_eq!(events[0].project, "игра");
    let got: Vec<_> = prompts(&events).iter().map(|(_, s)| of(s)).collect();
    let want = [
        "добавь двойной прыжок 🎮 в игру",
        "プレイヤーに二段ジャンプを追加して",
        "أضف قفزة مزدوجة للاعب",
        "e\u{301}\u{200b}\u{200d}\u{2028} \u{1f469}\u{200d}\u{1f4bb} tabs\tand\r\nline breaks\u{0}nul",
    ]
    .map(counts);
    assert_eq!(got, want);
    assert_eq!(tags(&events).last().unwrap(), "S240");
    assert_no_text(&events, &["прыжок", "ジャンプ", "قفزة", "Готово"]);
}

#[test]
fn cline_a_lone_surrogate_in_one_message_does_not_hide_the_task() {
    // JavaScript writes half an emoji as \ud83d. serde_json refuses it, and
    // the whole task file used to be treated as "still being written".
    assert_eq!(
        tags(&cline("cline/lone-surrogate.json")),
        ["P0", "S60"],
        "a task whose output got cut mid-emoji was ignored for good"
    );
}

#[test]
fn cline_byte_order_mark_is_ignored() {
    assert_eq!(tags(&cline("cline/bom.json")), ["P0", "S60"]);
}

#[test]
fn cline_says_and_then_asks_for_completion_without_inflating_credit() {
    let events = cline("cline/completion-pair.json");
    assert_eq!(tags(&events), ["P0", "S60", "S60", "P300", "S330", "S330"]);
    // The second stop of each pair adds nothing to the credited time.
    let single: Vec<Event> = events
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != 2 && *i != 5)
        .map(|(_, e)| e.clone())
        .collect();
    let rules = Rules::default();
    assert_eq!(credit(&events, rules), credit(&single, rules));
}

#[test]
fn cline_finds_the_project_folder_however_it_is_named() {
    assert_eq!(cline("cline/no-workspace.json")[0].project, "unknown");
    assert_eq!(cline("cline/roo-workspace.json")[0].project, "roo-proj");
    // The folder's own name has brackets in its path.
    assert_eq!(
        cline("cline/odd-workspace-names.json")[0].project,
        "jeu-vidéo"
    );
}

#[test]
fn cline_rewriting_a_task_in_another_layout_logs_nothing_twice() {
    let tmp = Tmp::new("cline-rewrite");
    let path = tmp.copy("cline/completion-pair.json", "t1/ui_messages.json");
    let mut fp = taskui::FileProgress::default();
    assert_eq!(cline_read(&path, &mut fp).len(), 6);
    let value: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    std::fs::write(&path, serde_json::to_string_pretty(&value).unwrap()).unwrap();
    assert!(cline_read(&path, &mut fp).is_empty());
}

#[test]
fn cline_a_task_cut_off_mid_write_is_read_whole_later() {
    let full = fixture_text("cline/completion-pair.json");
    let tmp = Tmp::new("cline-cut");
    let path = tmp.put("t1/ui_messages.json", &full.as_bytes()[..full.len() / 2]);
    let mut fp = taskui::FileProgress::default();
    assert!(cline_read(&path, &mut fp).is_empty());
    assert_eq!(fp.next, 0, "no progress is remembered for a broken file");
    std::fs::write(&path, &full).unwrap();
    assert_eq!(cline_read(&path, &mut fp).len(), 6);
}

#[test]
fn cline_a_huge_task_is_read_once() {
    // 3000 turns and one 8 MB tool output.
    let mut s = format!(
        r#"[{{"ts":{},"type":"say","say":"text","text":"start the big refactor of the player"}}"#,
        T0 * 1000
    );
    for i in 0..3000 {
        let t = (T0 + 2 * i) * 1000;
        if i > 0 {
            s += &format!(
                r#",{{"ts":{t},"type":"say","say":"user_feedback","text":"keep going with step {i}"}}"#
            );
        }
        s += &format!(
            r#",{{"ts":{},"type":"say","say":"text","text":"working on step {i} {}"}},{{"ts":{},"type":"say","say":"completion_result","text":"ok"}}"#,
            t + 500,
            "x".repeat(200),
            t + 1000
        );
    }
    s += &format!(
        r#",{{"ts":{},"type":"say","say":"command_output","text":"{}"}}]"#,
        (T0 + 6500) * 1000,
        "y".repeat(8 << 20)
    );
    let tmp = Tmp::new("cline-huge");
    let path = tmp.put("t1/ui_messages.json", s.as_bytes());
    let mut fp = taskui::FileProgress::default();
    let events = cline_read(&path, &mut fp);
    assert_eq!(events.len(), 6000);
    assert_eq!(
        events.iter().filter(|e| e.project == "unknown").count(),
        6000
    );
    assert!(cline_read(&path, &mut fp).is_empty());
}

#[test]
fn cline_a_file_over_the_size_limit_is_skipped_unread() {
    let tmp = Tmp::new("cline-big");
    let path = tmp.put("t1/ui_messages.json", b"[]");
    let f = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    f.set_len(65 << 20).unwrap(); // sparse: costs no disk
    let mut fp = taskui::FileProgress::default();
    assert!(cline_read(&path, &mut fp).is_empty());
}

// ------------------------------------------------------------------ Pi

fn pi_read(path: &Path, st: &mut pi::FileState) -> Vec<Event> {
    pi::read_new_at(NOW, path, st).unwrap()
}

fn pi_fixture(rel: &str) -> Vec<Event> {
    let tmp = Tmp::new("pi");
    let path = tmp.copy(rel, "--w-game--/s.jsonl");
    let mut st = pi::FileState::default();
    let events = pi_read(&path, &mut st);
    assert!(pi_read(&path, &mut st).is_empty(), "{rel} read twice");
    events
}

#[test]
fn pi_empty_file_gives_nothing() {
    assert!(pi_fixture("pi/empty.jsonl").is_empty());
}

#[test]
fn pi_windows_line_endings_and_blank_lines() {
    let events = pi_fixture("pi/crlf-and-blank-lines.jsonl");
    assert_eq!(tags(&events), ["P1", "S61"]);
    assert_eq!(events[0].project, "game");
}

#[test]
fn pi_junk_lines_are_skipped_and_bad_utf8_is_repaired() {
    let events = pi_fixture("pi/garbage-lines.jsonl");
    assert_eq!(tags(&events), ["P2", "S61"]);
    // "fix the <two bad bytes> jump height" still counts its five words.
    assert_eq!(prompts(&events)[0].1.words, 5);
}

#[test]
fn pi_a_half_written_last_line_waits_for_the_rest() {
    let tmp = Tmp::new("pi-tail");
    let path = tmp.copy("pi/truncated-tail.jsonl", "s.jsonl");
    let mut st = pi::FileState::default();
    assert_eq!(tags(&pi_read(&path, &mut st)), ["P1", "S61"]);
    let offset = st.offset;
    assert!(pi_read(&path, &mut st).is_empty());
    assert_eq!(st.offset, offset, "the partial line was not consumed");
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap();
    f.write_all(b"tent\":\"one more thing to try\"}}\n")
        .unwrap();
    assert_eq!(tags(&pi_read(&path, &mut st)), ["P540"]);
}

#[test]
fn pi_reads_the_time_formats_it_can_and_skips_the_rest() {
    let events = pi_fixture("pi/timestamps.jsonl");
    let at: Vec<i64> = prompts(&events).iter().map(|(t, _)| *t).collect();
    // Offsets east and west, nanoseconds, lower case, a space for the T, and a
    // zone-less time that falls back to the numeric one. Garbage, impossible
    // dates, "+0200", year 0 and year 9999 are skipped, and the year 9999 one
    // must not make Pi's later entries look like copies of old ones.
    assert_eq!(at, [0, 30, 60, 90, 120, 150, 240]);
}

#[test]
fn pi_an_entry_from_the_future_does_not_hide_later_ones() {
    let events = pi_fixture("pi/future-entry.jsonl");
    assert_eq!(tags(&events), ["P1", "S61", "P300", "S360"]);
}

#[test]
fn pi_unicode_prompts_are_counted_not_kept() {
    let events = pi_fixture("pi/unicode.jsonl");
    let got: Vec<_> = prompts(&events).iter().map(|(_, s)| of(s)).collect();
    let want = [
        "добавь двойной прыжок 🎮 в игру",
        "プレイヤーに二段ジャンプを追加して",
        // a skill is counted as the command you typed, whatever its name's script
        "/skill:レビュー 差分を見て",
        "cut mid-emoji \u{fffd} here",
        "e\u{301}\u{200b} \u{1f469}\u{200d}\u{1f4bb}",
    ]
    .map(counts);
    assert_eq!(got, want, "{events:?}");
    assert_no_text(&events, &["прыжок", "ジャンプ", "レビュー", "説明"]);
}

#[test]
fn pi_byte_order_mark_does_not_lose_the_folder() {
    assert_eq!(pi_fixture("pi/bom.jsonl")[0].project, "game");
}

#[test]
fn pi_a_session_with_no_folder_is_unknown() {
    let events = pi_fixture("pi/no-cwd.jsonl");
    assert_eq!(tags(&events), ["P1", "S61"]);
    assert_eq!(events[0].project, "unknown");
}

#[test]
fn pi_a_replaced_file_starts_over_and_is_then_read_only_once() {
    let tmp = Tmp::new("pi-replaced");
    let path = tmp.copy("pi/crlf-and-blank-lines.jsonl", "s.jsonl");
    let mut st = pi::FileState::default();
    assert_eq!(tags(&pi_read(&path, &mut st)), ["P1", "S61"]);
    // A shorter file in its place: one prompt that is still unanswered.
    let head = r#"{"type":"session","version":3,"id":"s2","timestamp":"2026-11-19T10:04:00Z","cwd":"/w/other"}"#;
    let ask = r#"{"type":"message","id":"x","timestamp":"2026-11-19T10:05:00Z","message":{"role":"user","content":"start over"}}"#;
    std::fs::write(&path, format!("{head}\n{ask}\n")).unwrap();
    touch(&path);
    let events = pi_read(&path, &mut st);
    assert_eq!(tags(&events), ["P300"]);
    assert_eq!(events[0].project, "other");
    assert_eq!(st.offset, std::fs::metadata(&path).unwrap().len());
    assert!(
        pi_read(&path, &mut st).is_empty(),
        "the new file was read twice"
    );
}

#[test]
fn pi_a_huge_session_is_read_once() {
    // 5000 turns of four lines, then one 12 MB tool result.
    let ms = |t: i64| t * 1000;
    let mut s = String::from(r#"{"type":"session","version":3,"id":"s1","cwd":"/w/game"}"#);
    s.push('\n');
    for i in 0..5000 {
        let t = T0 + i;
        s += &format!(
            r#"{{"type":"message","message":{{"role":"user","content":"keep going with step {i}","timestamp":{}}}}}"#,
            ms(t)
        );
        s += &format!(
            "\n{{\"type\":\"message\",\"message\":{{\"role\":\"assistant\",\"content\":[{{\"type\":\"toolCall\",\"id\":\"c\"}}],\"stopReason\":\"toolUse\",\"timestamp\":{}}}}}\n",
            ms(t)
        );
        s += &format!(
            "{{\"type\":\"message\",\"message\":{{\"role\":\"toolResult\",\"content\":[],\"timestamp\":{}}}}}\n",
            ms(t)
        );
        s += &format!(
            "{{\"type\":\"message\",\"message\":{{\"role\":\"assistant\",\"content\":[],\"stopReason\":\"stop\",\"timestamp\":{}}}}}\n",
            ms(t)
        );
    }
    s += &format!(
        "{{\"type\":\"message\",\"message\":{{\"role\":\"toolResult\",\"content\":[{{\"type\":\"text\",\"text\":\"{}\"}}],\"timestamp\":{}}}}}\n",
        "z".repeat(12 << 20),
        ms(T0 + 5000)
    );
    let tmp = Tmp::new("pi-huge");
    let path = tmp.put("s.jsonl", s.as_bytes());
    let mut st = pi::FileState::default();
    let events = pi_read(&path, &mut st);
    // Each round is a prompt, a tool result and an answer.
    assert_eq!(events.len(), 15_000);
    assert!(events.iter().all(|e| e.project == "game"));
    assert_eq!(st.offset, s.len() as u64);
    assert!(pi_read(&path, &mut st).is_empty());
}

#[test]
fn json_with_javascripts_quirks_is_still_read() {
    let ok = |s: &str| logread::parse_json(s).unwrap();
    assert_eq!(ok(r#"{"a":"x\ud83d"}"#)["a"], "x\u{fffd}");
    assert_eq!(ok(r#"{"a":"\ude00x"}"#)["a"], "\u{fffd}x");
    // A real pair, an escaped backslash that only looks like an escape, and
    // a high surrogate followed by something that isn't its other half.
    assert_eq!(ok(r#"["\ud83c\udfae"]"#)[0], "🎮");
    assert_eq!(ok(r#"["\\ud83d"]"#)[0], "\\ud83d");
    assert_eq!(ok(r#"["\ud83d\u0041"]"#)[0], "\u{fffd}A");
    assert_eq!(ok("\u{feff}[1]"), serde_json::json!([1]));
    for bad in ["", "[", r#"{"a":"\ud83"#, "\u{feff}", r#"["\ud83d"#] {
        assert!(logread::parse_json(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn log_files_are_read_in_bounded_pieces() {
    // A cap of 64 bytes, lines of every length around it, one line far over it.
    let lines: Vec<String> = [3usize, 10, 61, 62, 63, 64, 65, 120, 5, 200, 7]
        .iter()
        .enumerate()
        .map(|(i, n)| format!("{i}:{}", "q".repeat(*n)))
        .collect();
    let tmp = Tmp::new("pieces");
    let path = tmp.put("s.jsonl", (lines.join("\n") + "\n").as_bytes());
    let mut offset = 0;
    let mut got = Vec::new();
    loop {
        let before = offset;
        let (more, _, _) = logread::new_lines_capped(&path, &mut offset, 64).unwrap();
        got.extend(more);
        if offset == before {
            break;
        }
    }
    // A line longer than a whole piece can never be read: it is skipped, and
    // everything after it is still read.
    // (The ends of the skipped lines turn up as lines of their own, with no
    // `n:` in front: JSON parsing drops them.)
    let short: Vec<String> = lines.iter().filter(|l| l.len() < 64).cloned().collect();
    let whole: Vec<String> = got.iter().filter(|l| l.contains(':')).cloned().collect();
    assert_eq!(whole, short, "{got:?}");
    assert_eq!(offset, std::fs::metadata(&path).unwrap().len());
}

// ------------------------------------------------------------------ Hermes Agent

/// A Hermes store made from `schema.sql` and the scenarios named.
fn hermes_db(tag: &str, scenarios: &[&str]) -> (Tmp, PathBuf) {
    let tmp = Tmp::new(tag);
    let path = tmp.0.join("state.db");
    let c = Connection::open(&path).unwrap();
    c.execute_batch(&fixture_text("hermes/schema.sql")).unwrap();
    for s in scenarios {
        c.execute_batch(&fixture_text(&format!("hermes/{s}.sql")))
            .unwrap();
    }
    drop(c);
    touch(&path);
    (tmp, path)
}

fn hermes_read(path: &Path, st: &mut hermes::DbState) -> Vec<Event> {
    hermes::read_new_at(NOW, path, st).unwrap()
}

#[test]
fn hermes_a_store_with_no_tables_gives_nothing() {
    let tmp = Tmp::new("hermes-empty");
    let path = tmp.put("state.db", b"");
    assert!(hermes_read(&path, &mut hermes::DbState::default()).is_empty());
    // A file that is not a database at all.
    let path = tmp.put(
        "other/state.db",
        b"this is not a sqlite database, just text\n",
    );
    let mut st = hermes::DbState::default();
    match hermes::read_new_at(NOW, &path, &mut st) {
        Ok(events) => assert!(events.is_empty()),
        Err(e) => assert!(!e.is_empty()),
    }
}

#[test]
fn hermes_odd_rows_do_not_stop_the_good_ones_after_them() {
    let (_tmp, path) = hermes_db("hermes-odd", &["odd-columns"]);
    let mut st = hermes::DbState::default();
    let events = hermes::read_new_at(NOW, &path, &mut st)
        .unwrap_or_else(|e| panic!("one odd row made the whole store unreadable: {e}"));
    assert_eq!(tags(&events), ["P60", "S90", "P120", "S150"]);
    assert!(hermes_read(&path, &mut st).is_empty());
}

#[test]
fn hermes_unicode_prompts_are_counted_not_kept() {
    let (_tmp, path) = hermes_db("hermes-unicode", &["unicode"]);
    let events = hermes_read(&path, &mut hermes::DbState::default());
    let got: Vec<_> = prompts(&events).iter().map(|(t, s)| (*t, of(s))).collect();
    let want = [
        (1, "добавь двойной прыжок 🎮 в игру"),
        (60, "プレイヤーに二段ジャンプを追加して"),
        (90, "embedded\u{0}nul and\ttab"),
        (120, "multimodal prompt with 🎮 text"),
        (150, "half an emoji \u{fffd} inside a json part"),
    ]
    .map(|(t, s)| (t, counts(s)));
    assert_eq!(got, want, "{events:?}");
    assert_no_text(&events, &["прыжок", "ジャンプ", "multimodal"]);
}

#[test]
fn hermes_compacted_conversations_are_not_counted_twice() {
    let (_tmp, path) = hermes_db("hermes-copies", &["compaction-copies"]);
    let mut st = hermes::DbState::default();
    let events = hermes_read(&path, &mut st);
    assert_eq!(tags(&events), ["P0", "S60", "P300", "S330"]);
    assert!(hermes_read(&path, &mut st).is_empty());
}

#[test]
fn hermes_batches_never_split_a_turn_or_repeat_one() {
    let (_tmp, path) = hermes_db("hermes-batches", &[]);
    let c = Connection::open(&path).unwrap();
    // 1500 turns of three rows: the 2000-row batch ends in the middle of one.
    let insert = |from: i64, to: i64| {
        let tx = c.unchecked_transaction().unwrap();
        for i in from..to {
            let t = T0 + i;
            for (role, content, calls) in [
                ("user", format!("keep going with step {i}"), None),
                ("assistant", String::new(), Some(r#"[{"id":"c1"}]"#)),
                ("assistant", "done".to_string(), None),
            ] {
                tx.execute(
                    "INSERT INTO messages (session_id, role, content, tool_calls, timestamp) VALUES ('s1', ?1, ?2, ?3, ?4)",
                    rusqlite::params![role, content, calls, t as f64],
                )
                .unwrap();
            }
        }
        tx.commit().unwrap();
    };
    insert(0, 1500);
    let mut st = hermes::DbState::default();
    assert_eq!(hermes_read(&path, &mut st).len(), 3000);
    assert!(hermes_read(&path, &mut st).is_empty());
    insert(1500, 1600);
    assert_eq!(hermes_read(&path, &mut st).len(), 200);
    assert!(st.open.is_empty(), "every turn finished: {:?}", st.open);
}

#[test]
fn hermes_a_huge_prompt_is_counted() {
    let (_tmp, path) = hermes_db("hermes-huge", &[]);
    let c = Connection::open(&path).unwrap();
    let big = "word ".repeat(1_000_000);
    c.execute(
        "INSERT INTO messages (session_id, role, content, timestamp) VALUES ('s1', 'user', ?1, ?2)",
        rusqlite::params![big, T0 as f64],
    )
    .unwrap();
    drop(c);
    let events = hermes_read(&path, &mut hermes::DbState::default());
    assert_eq!(prompts(&events).len(), 1);
    assert_eq!(prompts(&events)[0].1.words, 1_000_000);
}

// ------------------------------------------------------------------ Freebuff

fn freebuff_read(dir: &Path, st: &mut freebuff::ChatState) -> Vec<Event> {
    freebuff::read_chat_at(NOW, dir, st)
}

fn freebuff_fixture(name: &str) -> Vec<Event> {
    let tmp = Tmp::new("freebuff");
    let dir = tmp.0.join("chat");
    for file in ["chat-messages.json", "run-state.json"] {
        let rel = format!("freebuff/{name}/{file}");
        if fixture(&rel).exists() {
            tmp.copy(&rel, &format!("chat/{file}"));
        }
    }
    let mut st = freebuff::ChatState::default();
    let mut events = freebuff_read(&dir, &mut st);
    // Prompts come out before stops; the importer sorts everything by time.
    events.sort_by_key(|e| e.ts);
    assert!(freebuff_read(&dir, &mut st).is_empty(), "{name} read twice");
    events
}

#[test]
fn freebuff_chats_missing_what_they_need_give_nothing() {
    for name in [
        "empty-messages",
        "empty-array",
        "not-an-array",
        "no-run-state",
        "run-state-without-folder",
        "run-state-broken",
    ] {
        assert!(freebuff_fixture(name).is_empty(), "{name}");
    }
}

#[test]
fn freebuff_malformed_ids_are_ignored() {
    // The chat file was last written at NOW, which is when the last turn ended.
    assert_eq!(tags(&freebuff_fixture("malformed-ids")), ["P120", "S7200"]);
}

#[test]
fn freebuff_a_message_from_a_wrong_clock_does_not_hide_later_ones() {
    // Ids dated 2286 and 2001 come first; the ordinary turn after them is
    // still read (and, being the last, ends when the file was last written).
    assert_eq!(
        tags(&freebuff_fixture("future-and-old")),
        ["P0", "S7200"],
        "a bubble with a time far in the future made the chat unreadable for good"
    );
}

#[test]
fn freebuff_line_breaks_and_unicode_prompts_are_counted() {
    let events = freebuff_fixture("crlf-and-unicode");
    assert_eq!(tags(&events), ["P0", "S30", "P60", "S7200"]);
    let got: Vec<_> = prompts(&events).iter().map(|(_, s)| of(s)).collect();
    let want = [
        "добавь двойной прыжок 🎮\nв игру\nи тесты",
        "プレイヤーに二段ジャンプを追加して",
    ]
    .map(counts);
    assert_eq!(got, want);
    assert_no_text(&events, &["прыжок", "ジャンプ"]);
}

#[test]
fn freebuff_repeated_messages_are_logged_once() {
    assert_eq!(tags(&freebuff_fixture("duplicate-messages")), ["P0", "S30"]);
}

#[test]
fn freebuff_a_huge_chat_is_read_once() {
    let tmp = Tmp::new("freebuff-huge");
    let ms = |t: i64| t * 1000;
    let mut msgs = Vec::new();
    for i in 0..3000 {
        let t = T0 + 2 * i;
        msgs.push(format!(
            r#"{{"id":"user-{}","variant":"user","content":"keep going with step {i}"}}"#,
            ms(t)
        ));
        msgs.push(format!(
            r#"{{"id":"ai-{}-abc123","variant":"ai","isComplete":true,"blocks":[{{"type":"text","content":"{}"}}]}}"#,
            ms(t) + 500,
            "x".repeat(300)
        ));
    }
    let dir = tmp.0.join("chat");
    tmp.put(
        "chat/chat-messages.json",
        format!("[{}]", msgs.join(",")).as_bytes(),
    );
    tmp.put(
        "chat/run-state.json",
        br#"{"sessionState":{"fileContext":{"projectRoot":"/w/game"}}}"#,
    );
    let mut st = freebuff::ChatState::default();
    let events = freebuff_read(&dir, &mut st);
    assert_eq!(events.len(), 6000);
    assert!(freebuff_read(&dir, &mut st).is_empty());
}

// ------------------------------------------------------------------ hooks: Qwen Code, Amp, Antigravity

type Hook = fn(&str, i64) -> Result<Option<Event>, String>;

fn hook_input(tool: &str, name: &str) -> String {
    fixture_text(&format!("hooks/{tool}/{name}.json"))
}

fn run_hook(f: Hook, tool: &str, name: &str) -> Result<Option<Event>, String> {
    f(&hook_input(tool, name), T0)
}

fn some(f: Hook, tool: &str, name: &str) -> Event {
    run_hook(f, tool, name)
        .unwrap_or_else(|e| panic!("{tool}/{name}: {e}"))
        .unwrap_or_else(|| panic!("{tool}/{name} was ignored"))
}

const HOOKS: [(&str, Hook); 3] = [
    ("qwen", hooks::from_qwen),
    ("antigravity", hooks::from_antigravity),
    ("amp", hooks::from_amp),
];

#[test]
fn hooks_input_that_is_not_a_payload_never_panics_or_logs() {
    for (tool, f) in HOOKS {
        for name in [
            "not-a-payload-empty",
            "not-a-payload-blank",
            "not-a-payload-truncated",
        ] {
            assert!(run_hook(f, tool, name).is_err(), "{tool}/{name}");
        }
        for name in [
            "not-a-payload-null",
            "not-a-payload-list",
            "not-a-payload-string",
            "ignored-empty-object",
        ] {
            assert!(run_hook(f, tool, name).unwrap().is_none(), "{tool}/{name}");
        }
    }
}

#[test]
fn hooks_prompts_in_any_script_are_counted_not_kept() {
    let want_ru = counts("добавь двойной прыжок 🎮 в игру\r\nи тесты");
    let e = some(hooks::from_qwen, "qwen", "prompt-unicode");
    assert_eq!(e.project, "игра");
    assert_eq!(prompts(std::slice::from_ref(&e))[0].1.chars, want_ru.0);
    assert_no_text(&[e], &["прыжок"]);

    let e = some(hooks::from_amp, "amp", "prompt-unicode");
    assert_eq!(e.project, "игра");
    assert_eq!(of(&prompts(&[e])[0].1), counts("добавь двойной прыжок 🎮"));

    let e = some(hooks::from_antigravity, "antigravity", "first-call-unicode");
    assert_eq!(e.project, "игра");
    assert_eq!(
        of(&prompts(&[e])[0].1),
        counts("プレイヤーに二段ジャンプを追加して 🎮")
    );
}

#[test]
fn hooks_a_prompt_that_is_missing_or_not_text_counts_as_empty() {
    for (tool, f, name) in [
        ("qwen", hooks::from_qwen as Hook, "prompt-missing"),
        ("qwen", hooks::from_qwen, "prompt-not-a-string"),
        ("amp", hooks::from_amp, "prompt-missing"),
        ("amp", hooks::from_amp, "prompt-not-a-string"),
    ] {
        let e = some(f, tool, name);
        assert_eq!(of(&prompts(&[e])[0].1), (0, 0), "{tool}/{name}");
    }
}

#[test]
fn hooks_a_lone_surrogate_in_a_prompt_does_not_lose_the_event() {
    let e = some(hooks::from_qwen, "qwen", "prompt-lone-surrogate");
    assert_eq!(
        of(&prompts(&[e])[0].1),
        counts("cut mid-emoji \u{fffd} here")
    );
}

#[test]
fn hooks_project_names_from_odd_folders() {
    for (name, project) in [
        ("cwd-null", "unknown"),
        ("cwd-number", "unknown"),
        ("cwd-empty", "unknown"),
        ("cwd-root", "unknown"),
        ("cwd-relative", "path"),
        ("cwd-trailing-slash", "game"),
        ("cwd-dotdot", "other"),
    ] {
        assert_eq!(
            some(hooks::from_qwen, "qwen", name).project,
            project,
            "{name}"
        );
    }
}

#[test]
fn hooks_event_names_must_match_exactly() {
    for (tool, f, name) in [
        ("qwen", hooks::from_qwen as Hook, "event-wrong-case"),
        ("qwen", hooks::from_qwen, "event-not-a-string"),
        ("amp", hooks::from_amp, "event-wrong-case"),
        ("amp", hooks::from_amp, "event-not-a-string"),
    ] {
        assert!(run_hook(f, tool, name).unwrap().is_none(), "{tool}/{name}");
    }
}

#[test]
fn hooks_only_the_counts_of_a_stop_or_tool_event_are_kept() {
    let e = some(hooks::from_qwen, "qwen", "stop-with-text");
    assert_eq!(e.kind, EventKind::AgentStop);
    assert_no_text(&[e], &["SECRET"]);
    assert_eq!(
        some(hooks::from_amp, "amp", "tool").kind,
        EventKind::AgentTool
    );
    assert_eq!(
        some(hooks::from_amp, "amp", "stop").kind,
        EventKind::AgentStop
    );
}

#[test]
fn antigravity_only_the_first_call_of_a_turn_is_a_prompt() {
    let kind = |n| some(hooks::from_antigravity, "antigravity", n).kind;
    assert!(matches!(kind("first-call-is-a-prompt"), EventKind::Prompt(s) if s.words == 4));
    assert!(matches!(
        kind("first-call-number-zero"),
        EventKind::Prompt(_)
    ));
    // When the call number can't be understood, it is the agent working: Ember
    // never credits a human prompt on a guess.
    for n in [
        "later-call-is-work",
        "invocation-as-string",
        "invocation-as-float",
        "invocation-negative",
        "invocation-overflow",
        "first-call-no-input",
    ] {
        assert_eq!(kind(n), EventKind::AgentTool, "{n}");
    }
    assert!(matches!(kind("event-not-a-string"), EventKind::Prompt(_)));
    assert!(matches!(
        kind("first-call-empty-input"),
        EventKind::Prompt(_)
    ));
}

#[test]
fn antigravity_finds_the_folder_in_workspace_paths() {
    let project = |n| some(hooks::from_antigravity, "antigravity", n).project;
    assert_eq!(project("workspace-paths-empty"), "unknown");
    assert_eq!(project("workspace-paths-junk"), "unknown");
    assert_eq!(project("workspace-paths-second"), "game");
}

#[test]
fn antigravity_a_null_field_is_not_a_signal() {
    let kind = |n| some(hooks::from_antigravity, "antigravity", n).kind;
    let reply = |n| hooks::antigravity_reply(&hook_input("antigravity", n));
    // A model call that lists `"terminationReason": null` is not a stop, and
    // must not be answered as one: that reply tells Antigravity to end the run.
    assert!(matches!(
        kind("null-fields-with-name"),
        EventKind::Prompt(_)
    ));
    assert_eq!(reply("null-fields-with-name"), "{}");
    assert_eq!(kind("null-fields-no-name"), EventKind::AgentTool);
    assert_eq!(reply("null-fields-no-name"), "{}");
    for n in ["stop-by-name", "stop-by-reason"] {
        assert_eq!(kind(n), EventKind::AgentStop, "{n}");
        assert_eq!(reply(n), r#"{"decision":"stop"}"#, "{n}");
    }
}

#[test]
fn hooks_a_two_megabyte_prompt_is_handled_quickly() {
    let payload = format!(
        r#"{{"hook_event_name":"UserPromptSubmit","cwd":"/w/game","prompt":"{}"}}"#,
        "lorem ipsum dolor ".repeat(120_000)
    );
    let start = std::time::Instant::now();
    let e = hooks::from_qwen(&payload, T0).unwrap().unwrap();
    assert_eq!(prompts(&[e])[0].1.words, 360_000);
    assert!(
        start.elapsed() < Duration::from_secs(10),
        "{:?}",
        start.elapsed()
    );
}
