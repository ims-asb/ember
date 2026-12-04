// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! The event format every plugin sends to the local agent.
//!
//! Events carry counts and timestamps only. Prompt text, code and file
//! contents never become part of an event. See `docs/events.md`.

use serde::{Deserialize, Serialize};

/// One thing that happened while building.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    /// Unix time in seconds.
    pub ts: i64,
    /// Project name, usually the git repository's folder name.
    pub project: String,
    /// Which tool reported it, e.g. `claude-code`, `cursor`, `vscode`.
    pub tool: String,
    /// What happened.
    #[serde(flatten)]
    pub kind: EventKind,
    /// How much an edit or commit changed, when its source could tell. Old
    /// ledgers have none, and an event without one serializes exactly as before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<DiffStat>,
}

/// The size of a change, with no content: how many lines were added and
/// removed, and how many bytes changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DiffStat {
    pub added: u32,
    pub removed: u32,
    pub bytes: u64,
}

impl DiffStat {
    /// Lines added plus lines removed.
    pub fn lines(&self) -> u64 {
        u64::from(self.added) + u64::from(self.removed)
    }
}

/// The tool names Ember itself writes. Anything else came from a client the
/// server can't vouch for.
pub const KNOWN_TOOLS: &[&str] = &[
    "browser",
    "claude-code",
    "cline",
    "codex",
    "copilot",
    "cursor",
    "gemini",
    "git",
    "kilo-code",
    "opencode",
    "roo-code",
    "qwen",
    "amp",
    "antigravity",
    "pi",
    "hermes",
    "freebuff",
    "vscode",
    "cli",
];

/// Whether `tool` is one of [`KNOWN_TOOLS`].
pub fn is_known_tool(tool: &str) -> bool {
    KNOWN_TOOLS.contains(&tool)
}

/// What happened. Human events earn credit; agent events never do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EventKind {
    /// The person sent a prompt. The agent starts working right after.
    Prompt(PromptStats),
    /// The agent finished its turn and is waiting for the person.
    AgentStop,
    /// The agent used a tool (edited a file, ran a command). Never credited.
    AgentTool,
    /// The person edited code themselves.
    HumanEdit,
    /// The person ran tests or the app.
    TestRun,
    /// The person made a git commit.
    Commit,
}

impl EventKind {
    /// Whether this event shows a human was present and doing something.
    pub fn is_human(&self) -> bool {
        matches!(
            self,
            EventKind::Prompt(_) | EventKind::HumanEdit | EventKind::TestRun | EventKind::Commit
        )
    }
}

/// Counts derived from a prompt. The text itself is dropped before this is built.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PromptStats {
    pub chars: u32,
    pub words: u32,
    /// True for low-effort prompts like "continue" or "fix it".
    pub generic: bool,
}

impl PromptStats {
    /// Build stats from prompt text. The caller should drop the text afterwards.
    pub fn from_text(text: &str) -> Self {
        let trimmed = text.trim();
        let mut words = trimmed.split_whitespace().count() as u32;
        let chars = trimmed.chars().count() as u32;
        // Padding like "a a a a" has far too few characters per word. Count it as
        // ordinary text of the same length (about 5 characters a word).
        if chars < words * 2 {
            words = chars / 5;
        }
        PromptStats {
            chars,
            words,
            generic: is_generic(trimmed),
        }
    }
}

const GENERIC_PROMPTS: &[&str] = &[
    "continue",
    "go on",
    "keep going",
    "go",
    "next",
    "yes",
    "y",
    "ok",
    "okay",
    "do it",
    "fix it",
    "fix",
    "try again",
    "again",
    "retry",
    "it doesnt work",
    "it doesn't work",
    "still broken",
    "same error",
    "proceed",
    "k",
];

fn is_generic(text: &str) -> bool {
    let normalized: String = text
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace() || *c == '\'')
        .collect();
    let normalized = normalized.split_whitespace().collect::<Vec<_>>().join(" ");
    normalized.chars().count() < 4 || GENERIC_PROMPTS.contains(&normalized.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generic_prompts_are_flagged() {
        assert!(PromptStats::from_text("continue").generic);
        assert!(PromptStats::from_text("  Fix it!! ").generic);
        assert!(PromptStats::from_text("ok").generic);
        assert!(!PromptStats::from_text("the jump feels floaty, lower gravity to 18").generic);
    }

    #[test]
    fn counts_words_and_chars() {
        let s = PromptStats::from_text("make the button blue");
        assert_eq!(s.words, 4);
        assert_eq!(s.chars, 20);
    }

    #[test]
    fn padding_does_not_inflate_the_word_count() {
        let padded = vec!["a"; 60].join(" ");
        let s = PromptStats::from_text(&padded);
        assert_eq!(s.chars, 119);
        assert_eq!(s.words, 23);
        // Normal text is untouched.
        assert_eq!(PromptStats::from_text("it is ok to go on now").words, 7);
    }

    #[test]
    fn only_tools_ember_writes_are_known() {
        let all = [
            "browser",
            "claude-code",
            "cline",
            "codex",
            "copilot",
            "cursor",
            "gemini",
            "git",
            "kilo-code",
            "opencode",
            "roo-code",
            "qwen",
            "amp",
            "antigravity",
            "pi",
            "hermes",
            "freebuff",
            "vscode",
            "cli",
        ];
        assert_eq!(all.len(), KNOWN_TOOLS.len());
        for t in all {
            assert!(is_known_tool(t), "{t}");
        }
        assert!(!is_known_tool("Claude-Code"));
        assert!(!is_known_tool("<script>"));
        assert!(!is_known_tool(""));
    }

    #[test]
    fn event_json_round_trips() {
        let e = Event {
            ts: 100,
            project: "game".into(),
            tool: "claude-code".into(),
            kind: EventKind::Prompt(PromptStats {
                chars: 10,
                words: 2,
                generic: false,
            }),
            diff: None,
        };
        let json = serde_json::to_string(&e).unwrap();
        assert!(json.contains("\"kind\":\"prompt\""));
        let back: Event = serde_json::from_str(&json).unwrap();
        assert_eq!(back, e);
    }

    #[test]
    fn old_events_without_a_diffstat_still_load_and_serialize_the_same() {
        let old = r#"{"ts":5,"project":"game","tool":"cli","kind":"human_edit"}"#;
        let e: Event = serde_json::from_str(old).unwrap();
        assert_eq!(e.diff, None);
        assert_eq!(e.kind, EventKind::HumanEdit);
        assert_eq!(serde_json::to_string(&e).unwrap(), old, "hashes stay valid");
    }

    #[test]
    fn a_diffstat_round_trips_and_holds_only_counts() {
        let e = Event {
            ts: 5,
            project: "game".into(),
            tool: "cli".into(),
            kind: EventKind::HumanEdit,
            diff: Some(DiffStat {
                added: 3,
                removed: 1,
                bytes: 120,
            }),
        };
        let json = serde_json::to_string(&e).unwrap();
        assert_eq!(
            json,
            r#"{"ts":5,"project":"game","tool":"cli","kind":"human_edit","diff":{"added":3,"removed":1,"bytes":120}}"#
        );
        assert_eq!(serde_json::from_str::<Event>(&json).unwrap(), e);
        assert_eq!(e.diff.unwrap().lines(), 4);
    }
}
