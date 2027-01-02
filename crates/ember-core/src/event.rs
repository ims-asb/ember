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
    /// Which of the tool's sessions this belongs to, so two agents in one
    /// project can be told apart: a salted hash of the session's id. The salt
    /// never leaves the computer. Events without one share one session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<u32>,
}

/// The size of a change, with no content: how many lines were added and
/// removed, and how many bytes changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DiffStat {
    pub added: u32,
    pub removed: u32,
    pub bytes: u64,
    /// How many files changed, when the source could count them. For a
    /// `test_run` this (or `secs`) is the evidence that someone really ran
    /// something.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub files: u32,
    /// How long the thing ran, in seconds (a test run's duration). 0 when
    /// unknown.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub secs: u32,
}

fn is_zero_u32(n: &u32) -> bool {
    *n == 0
}

impl DiffStat {
    /// Lines added plus lines removed.
    pub fn lines(&self) -> u64 {
        u64::from(self.added) + u64::from(self.removed)
    }
}

/// The tool name on [`EventKind::Active`] events.
pub const ACTIVITY_TOOL: &str = "activity";

/// The same, while you were trying the project's own program (a game or app run from
/// its folder). It counts like the rest, and reviewers see how much there was.
pub const OWN_PROGRAM_TOOL: &str = "own-program";

/// The tool names Ember itself writes. Anything else came from a client the
/// server can't vouch for.
pub const KNOWN_TOOLS: &[&str] = &[
    ACTIVITY_TOOL,
    OWN_PROGRAM_TOOL,
    "browser",
    "chatgpt-web",
    "claude-code",
    "claude-web",
    "cline",
    "codex",
    "copilot",
    "cursor",
    "gemini",
    "git",
    "hand-edits",
    "kilo-code",
    "opencode",
    "roo-code",
    "qwen",
    "amp",
    "antigravity",
    "droid",
    "windsurf",
    "junie",
    "jetbrains",
    "pi",
    "hermes",
    "freebuff",
    "vscode",
    "godot",
    "cli",
];

/// Art and design apps a person can choose to have counted (`ember apps`).
/// Each is the tool name on its events. There are no prompts, edits or commits
/// behind them, so reviewers see them by name.
pub const ART_TOOLS: &[&str] = &[
    "blender",
    "krita",
    "aseprite",
    "figma",
    "blockbench",
    "gimp",
    "inkscape",
    "photoshop",
    "illustrator",
    "clip-studio",
    "affinity",
    "pixelorama",
    "libresprite",
    "medibang",
    "firealpaca",
    "paint.net",
    "magicavoxel",
    "kicad",
    "freecad",
];

/// Whether `tool` is one of [`ART_TOOLS`].
pub fn is_art_tool(tool: &str) -> bool {
    ART_TOOLS.contains(&tool)
}

/// AI chat sites the browser extension can count time on.
pub const CHAT_TOOLS: &[&str] = &["chatgpt-web", "claude-web"];

/// Whether `tool` is one of [`CHAT_TOOLS`], here, in WSL or on a server over SSH.
pub fn is_chat_tool(tool: &str) -> bool {
    CHAT_TOOLS.contains(&base_tool(tool))
}

/// Tools whose events are read from the tool's own logs after the fact, not
/// logged live by a hook. Their entries can land in the ledger out of time
/// order, so the "clock went backwards" hold skips them. The cost: a forger can
/// label events with one of these names (or a suffix below) to skip that check. Late entries are
/// still left out of verified time by the server's witness rule.
pub const IMPORTED_TOOLS: &[&str] = &[
    "codex",
    "pi",
    "hermes",
    "freebuff",
    "cline",
    "roo-code",
    "kilo-code",
];

/// Added to a tool's name when its event was read from a server over SSH
/// (`ember remote`), like `claude-code@ssh`. No host name is kept.
pub const SSH_SUFFIX: &str = "@ssh";

/// Added to a tool's name when its event was logged inside WSL and read by
/// Ember on Windows (`ember wsl`), like `codex@wsl`. No distro name is kept.
pub const WSL_SUFFIX: &str = "@wsl";

/// A tool's name without [`SSH_SUFFIX`] or [`WSL_SUFFIX`].
pub fn base_tool(tool: &str) -> &str {
    tool.strip_suffix(SSH_SUFFIX)
        .or_else(|| tool.strip_suffix(WSL_SUFFIX))
        .unwrap_or(tool)
}

/// Whether `tool`'s events are read after the fact: one of [`IMPORTED_TOOLS`],
/// or any tool in WSL or on a server read over SSH.
pub fn is_imported_tool(tool: &str) -> bool {
    base_tool(tool) != tool || IMPORTED_TOOLS.contains(&tool)
}

/// Whether `tool` is one of [`KNOWN_TOOLS`], here, in WSL or on a server over SSH.
pub fn is_known_tool(tool: &str) -> bool {
    // Art apps are watched on this computer only, never read from another place.
    KNOWN_TOOLS.contains(&base_tool(tool)) || is_art_tool(tool)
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
    /// The person used the keyboard or mouse with a terminal, editor or AI app
    /// in front, from `secs` seconds before `ts` until `ts`. No key, app name or
    /// window is recorded. It is weaker proof than the events above: it adds
    /// time under limits of its own and is never a sign of work by itself.
    Active { secs: u32 },
    /// Time logged under this project was moved to another one (see `moves`).
    /// The entries themselves stay as they were. The new project isn't named.
    MovedOut {
        /// The same number on both halves of a move and on its undo.
        id: u64,
        /// Events from `start` to `end` (unix seconds, both included).
        start: i64,
        end: i64,
        /// Credited seconds that moved.
        secs: i64,
    },
    /// The other half: time logged under `from` was moved to this project.
    MovedIn {
        id: u64,
        from: String,
        start: i64,
        end: i64,
        secs: i64,
    },
    /// Move `id` was undone.
    MoveUndone { id: u64 },
}

impl EventKind {
    /// Whether this event shows a human was present and doing something.
    pub fn is_human(&self) -> bool {
        matches!(
            self,
            EventKind::Prompt(_) | EventKind::HumanEdit | EventKind::TestRun | EventKind::Commit
        )
    }

    /// Whether this event shows an AI tool in use.
    pub fn is_ai(&self) -> bool {
        matches!(
            self,
            EventKind::Prompt(_) | EventKind::AgentTool | EventKind::AgentStop
        )
    }

    /// The move this belongs to, if it is half of one or half of an undo.
    pub fn move_id(&self) -> Option<u64> {
        match self {
            EventKind::MovedOut { id, .. }
            | EventKind::MovedIn { id, .. }
            | EventKind::MoveUndone { id } => Some(*id),
            _ => None,
        }
    }

    /// Whether this only records that time changed project. Nothing happened
    /// then, so it earns nothing and is no sign of presence.
    pub fn is_move(&self) -> bool {
        self.move_id().is_some()
    }
}

/// Counts derived from a prompt. The text itself is dropped before this is built.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PromptStats {
    pub chars: u32,
    pub words: u32,
    /// True for short prompts with nothing specific in them, like "continue"
    /// or "make it better" (see [`is_generic`]).
    pub generic: bool,
    /// A salted SimHash of the prompt's words, so a reviewer can see repeats
    /// and near-duplicates without any text. The salt never leaves the
    /// machine, so these only compare within one ledger. Older events and
    /// events from tools that can't make one have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sim: Option<u64>,
    /// A salted MinHash of the prompt's content words, which still matches
    /// when the prompt is reworded around the same subject (see [`bag`]). Same
    /// salt, same rules as `sim`: hashes only, no text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bag: Option<[u16; BAG_SLOTS]>,
    /// The prompt came from a non-interactive run (`claude -p`, `codex exec`
    /// and the like: no person at a keyboard). Only a yes/no; false is not
    /// stored.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub headless: bool,
}

impl PromptStats {
    /// Build stats from prompt text, without a SimHash. The caller should drop
    /// the text afterwards.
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
            generic: is_generic(trimmed, words),
            sim: None,
            bag: None,
            headless: false,
        }
    }

    /// The same, with a SimHash made using the ledger's local `salt`.
    pub fn from_text_salted(text: &str, salt: &[u8]) -> Self {
        PromptStats {
            sim: simhash(text, salt),
            bag: bag(text, salt),
            ..Self::from_text(text)
        }
    }
}

/// A prompt is generic when it has 4 words or fewer and nothing in it names a
/// specific thing: no path, `snake_case`, `camelCase`, dotted name, digit or
/// backtick. "continue", "fix it" and "make it better" are generic;
/// "rename load_game" and "bump to v2" are not. `words` is the (padding-proof)
/// word count. Repeating a word, or adding one-letter filler, doesn't make a
/// prompt longer: only distinct words of two letters or more count.
fn is_generic(text: &str, words: u32) -> bool {
    let lower = text.to_lowercase();
    let distinct: std::collections::BTreeSet<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 2)
        .collect();
    let words = words.min(distinct.len() as u32);
    words <= 4 && !text.split_whitespace().any(identifier_like)
}

fn identifier_like(token: &str) -> bool {
    if token.contains(['/', '\\', '`', '_']) || token.chars().any(|c| c.is_ascii_digit()) {
        return true;
    }
    // A dot with a letter or digit on both sides ("main.rs"), not a full stop.
    let chars: Vec<char> = token.chars().collect();
    let dotted = chars
        .windows(3)
        .any(|w| w[1] == '.' && w[0].is_alphanumeric() && w[2].is_alphanumeric());
    // A capital after a lowercase letter ("loadGame").
    let camel = chars
        .windows(2)
        .any(|w| w[0].is_lowercase() && w[1].is_uppercase());
    dotted || camel
}

/// 64-bit SimHash of a prompt's words, mixed with `salt`. Each distinct word
/// votes for the bits of its salted hash; the result keeps the winning bits.
/// Prompts that share most of their words differ in few bits. `None` when the
/// text has no words.
pub fn simhash(text: &str, salt: &[u8]) -> Option<u64> {
    use sha2::{Digest, Sha256};
    let lower = text.to_lowercase();
    let words: std::collections::BTreeSet<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    if words.is_empty() {
        return None;
    }
    let mut votes = [0i32; 64];
    for w in &words {
        let mut h = Sha256::new();
        h.update(salt);
        h.update(w.as_bytes());
        let d = h.finalize();
        let bits = u64::from_le_bytes(d[..8].try_into().expect("8 bytes"));
        for (i, v) in votes.iter_mut().enumerate() {
            *v += if bits >> i & 1 == 1 { 1 } else { -1 };
        }
    }
    Some(
        votes
            .iter()
            .enumerate()
            .fold(0u64, |acc, (i, v)| if *v > 0 { acc | 1 << i } else { acc }),
    )
}

/// How many MinHash slots a prompt's `bag` has.
pub const BAG_SLOTS: usize = 16;

/// The `bag` of a prompt with too few content words to compare: every slot at
/// its maximum. It says "a prompt was here, nothing to match", which keeps a
/// short "please continue" from ever grouping with another one.
pub const EMPTY_BAG: [u16; BAG_SLOTS] = [u16::MAX; BAG_SLOTS];

/// A prompt needs at least this many distinct content words (after dropping
/// short and common ones) for its bag to be compared with others.
pub const MIN_CONTENT_WORDS: usize = 3;

/// Words that say nothing about the subject: politeness, glue words and the
/// verbs and nouns every coding session is full of ("please", "this", "make",
/// "test", "code", "continue"). They would make honest prompts look alike.
/// Only words of four letters or more can be in the bag at all, so shorter
/// ones are not listed.
const STOPWORDS: &[&str] = &[
    "about",
    "above",
    "actually",
    "after",
    "again",
    "also",
    "always",
    "another",
    "anything",
    "around",
    "away",
    "back",
    "because",
    "been",
    "before",
    "being",
    "below",
    "best",
    "better",
    "both",
    "build",
    "call",
    "calls",
    "can't",
    "change",
    "changes",
    "check",
    "clean",
    "code",
    "come",
    "complete",
    "continue",
    "could",
    "currently",
    "didn",
    "does",
    "doing",
    "done",
    "don't",
    "down",
    "each",
    "else",
    "enough",
    "error",
    "errors",
    "even",
    "ever",
    "every",
    "everything",
    "explain",
    "fail",
    "file",
    "files",
    "find",
    "finish",
    "first",
    "fine",
    "following",
    "from",
    "function",
    "functions",
    "give",
    "going",
    "gone",
    "good",
    "great",
    "have",
    "here",
    "implement",
    "into",
    "issue",
    "issues",
    "just",
    "keep",
    "kind",
    "know",
    "last",
    "later",
    "least",
    "less",
    "let's",
    "like",
    "line",
    "lines",
    "list",
    "little",
    "long",
    "look",
    "looks",
    "lint",
    "linter",
    "make",
    "makes",
    "many",
    "maybe",
    "might",
    "more",
    "most",
    "much",
    "must",
    "need",
    "needs",
    "never",
    "next",
    "nice",
    "nothing",
    "now",
    "okay",
    "once",
    "only",
    "other",
    "over",
    "part",
    "pass",
    "passes",
    "please",
    "problem",
    "proceed",
    "really",
    "remaining",
    "rest",
    "right",
    "same",
    "should",
    "show",
    "simple",
    "since",
    "some",
    "something",
    "still",
    "stuff",
    "sure",
    "take",
    "tell",
    "test",
    "tests",
    "testing",
    "thanks",
    "that",
    "their",
    "them",
    "then",
    "there",
    "these",
    "they",
    "thing",
    "things",
    "think",
    "this",
    "those",
    "through",
    "time",
    "today",
    "try",
    "trying",
    "update",
    "updates",
    "used",
    "using",
    "very",
    "want",
    "wants",
    "well",
    "were",
    "what",
    "when",
    "where",
    "which",
    "while",
    "will",
    "with",
    "without",
    "work",
    "works",
    "would",
    "write",
    "yeah",
    "your",
];

/// Whether `word` is on the stop list.
fn is_stopword(word: &str) -> bool {
    STOPWORDS.contains(&word)
}

/// Salted MinHash of a prompt's content words. A SimHash only matches prompts
/// that share nearly every word; a loop that rewords its request each time
/// still reuses the subject words. Only words of 4 letters or more count, a
/// trailing `s`, `ed` or `ing` is trimmed so "parsers" and "parser" agree,
/// and common words ([`STOPWORDS`]) are dropped. A prompt with fewer than
/// [`MIN_CONTENT_WORDS`] distinct words left gets [`EMPTY_BAG`]. Each
/// remaining word is hashed once with `salt` and the digest feeds all 16
/// slots; a slot keeps the smallest value any word gave it. The share of equal
/// slots between two prompts estimates how many words they have in common.
/// `None` when the text has no words at all.
pub fn bag(text: &str, salt: &[u8]) -> Option<[u16; BAG_SLOTS]> {
    use sha2::{Digest, Sha256};
    use std::collections::BTreeSet;
    let lower = text.to_lowercase();
    let mut any = false;
    let mut stems: BTreeSet<&str> = BTreeSet::new();
    for w in lower
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|w| !w.is_empty())
    {
        any = true;
        if w.chars().count() < 4 || is_stopword(w) {
            continue;
        }
        let st = stem(w);
        if !is_stopword(st) {
            stems.insert(st);
        }
    }
    if !any {
        return None;
    }
    if stems.len() < MIN_CONTENT_WORDS {
        return Some(EMPTY_BAG);
    }
    let mut slots = [u16::MAX; BAG_SLOTS];
    for w in stems {
        let mut h = Sha256::new();
        h.update(b"bag");
        h.update(salt);
        h.update(w.as_bytes());
        let d = h.finalize();
        for (i, slot) in slots.iter_mut().enumerate() {
            let v = u16::from_le_bytes([d[2 * i], d[2 * i + 1]]);
            *slot = (*slot).min(v);
        }
    }
    Some(slots)
}

/// A rough stem: drop a trailing "ing", "ed" or "s" from a long enough word.
fn stem(w: &str) -> &str {
    let n = w.chars().count();
    for suffix in ["ing", "ed", "s"] {
        if n >= suffix.len() + 4 {
            if let Some(stem) = w.strip_suffix(suffix) {
                return stem;
            }
        }
    }
    w
}

/// How many of two prompts' MinHash slots agree (out of [`BAG_SLOTS`]).
/// A bag with too few words to compare matches nothing.
pub fn bag_matches(a: &[u16; BAG_SLOTS], b: &[u16; BAG_SLOTS]) -> usize {
    if *a == EMPTY_BAG || *b == EMPTY_BAG {
        return 0;
    }
    a.iter().zip(b).filter(|(x, y)| x == y).count()
}

/// Bits that differ between two SimHashes.
pub fn hamming(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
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
    fn paraphrases_of_continue_are_generic_too() {
        // The old exact phrase list missed all of these (RT-03).
        for p in [
            "please carry on",
            "keep at it now",
            "make it better",
            "do the next one",
            "go ahead and finish",
            "Looks good, proceed!",
            "",
            "   ",
        ] {
            assert!(PromptStats::from_text(p).generic, "{p:?}");
        }
    }

    #[test]
    fn five_words_or_naming_something_is_not_generic() {
        assert!(!PromptStats::from_text("make the button a lot bluer").generic);
        for p in [
            "rename load_game",
            "fix loadGame",
            "open src/main",
            "edit C:\\game",
            "fix main.rs",
            "bump to v2",
            "run `make`",
            "line 40",
        ] {
            assert!(!PromptStats::from_text(p).generic, "{p:?}");
        }
        // A full stop at the end of a sentence is not a dotted name.
        assert!(PromptStats::from_text("fix it.").generic);
        assert!(!PromptStats::from_text("ok.thanks").generic);
    }

    #[test]
    fn padding_cannot_hide_a_generic_prompt() {
        let padded = vec!["a"; 20].join(" ");
        assert!(PromptStats::from_text(&padded).generic);
        // One-letter filler and repeated words don't add length.
        assert!(PromptStats::from_text("continue a b c d e f").generic);
        assert!(PromptStats::from_text(&["continue"; 12].join(" ")).generic);
        // Five different real words are not generic.
        assert!(!PromptStats::from_text("please make the footer sticky").generic);
    }

    #[test]
    fn simhash_is_salted_and_ignores_case_and_punctuation() {
        let text = "Please add a jump animation to the player sprite, and make it smooth.";
        let a = simhash(text, b"salt-one").unwrap();
        let b = simhash(
            "please ADD a jump animation to the player sprite and make it smooth",
            b"salt-one",
        )
        .unwrap();
        assert_eq!(a, b);
        let other_salt = simhash(text, b"salt-two").unwrap();
        assert!(
            hamming(a, other_salt) > 3,
            "a different salt gives unrelated hashes"
        );
        assert_eq!(simhash("  ... ", b"s"), None);
    }

    #[test]
    fn reworded_prompts_share_bag_slots_and_unrelated_ones_do_not() {
        let salt = b"salt";
        let a = bag("repair the unicode escape handling in the lexer", salt).unwrap();
        let b = bag("the lexer unicode escapes need repair", salt).unwrap();
        let c = bag("unicode escape handling, lexer, repair", salt).unwrap();
        let other = bag("add a dark theme toggle to the settings page", salt).unwrap();
        assert!(bag_matches(&a, &b) >= 8, "{}", bag_matches(&a, &b));
        assert!(bag_matches(&a, &c) >= 12, "{}", bag_matches(&a, &c));
        assert!(bag_matches(&a, &other) < 4, "{}", bag_matches(&a, &other));
        // The salt keeps hashes from comparing across ledgers, and case and
        // punctuation don't matter.
        let text = "repair the unicode escape handling in the lexer";
        assert_ne!(a, bag(text, b"other").unwrap());
        assert_eq!(
            bag("REPAIR the Unicode, escape handling in the lexer!", salt).unwrap(),
            a
        );
        assert_eq!(bag(" ... ", salt), None);
    }

    #[test]
    fn prompts_with_few_content_words_never_match_anything() {
        let salt = b"salt";
        for text in [
            "please continue",
            "please run the tests again",
            "ok now make it work",
            "fix it",
            "yes please go ahead with that",
        ] {
            assert_eq!(bag(text, salt), Some(EMPTY_BAG), "{text}");
        }
        let real = bag("rename the config loader module", salt).unwrap();
        assert_eq!(bag_matches(&EMPTY_BAG, &real), 0);
        assert_eq!(bag_matches(&EMPTY_BAG, &EMPTY_BAG), 0);
    }

    #[test]
    fn a_short_prompt_still_gets_a_bag_and_an_old_event_has_none() {
        assert!(bag("ok go", b"s").is_some());
        assert_eq!(bag("ok go", b"s"), Some(EMPTY_BAG));
        let salted = PromptStats::from_text_salted("rename the config loader", b"s");
        assert!(salted.bag.is_some());
        assert_eq!(PromptStats::from_text("rename the config loader").bag, None);
        let old: PromptStats =
            serde_json::from_str(r#"{"chars":5,"words":1,"generic":true}"#).unwrap();
        assert_eq!(old.bag, None);
        let json = serde_json::to_string(&salted).unwrap();
        assert!(!json.contains("rename"), "{json}");
    }

    #[test]
    fn near_duplicates_are_close_and_different_prompts_are_not() {
        let salt = b"s";
        let base = "add a jump animation to the player sprite using the existing sprite sheet, \
                    keep the frame rate at twelve, make the landing feel heavy, and update the \
                    tests for the player controller so they cover the new animation states";
        let tweaked = base.replace("twelve", "ten");
        let a = simhash(base, salt).unwrap();
        let b = simhash(&tweaked, salt).unwrap();
        assert!(hamming(a, b) <= 3, "one word changed: {}", hamming(a, b));
        let different = simhash("the database migration fails on the second run because the column already exists and the transaction is never rolled back", salt).unwrap();
        assert!(hamming(a, different) > 3);
    }

    #[test]
    fn the_simhash_is_in_the_event_only_when_there_is_one() {
        let plain = PromptStats::from_text("add a jump animation please now");
        assert_eq!(plain.sim, None);
        let json = serde_json::to_string(&plain).unwrap();
        assert!(
            !json.contains("sim"),
            "old events keep their exact bytes: {json}"
        );
        let salted = PromptStats::from_text_salted("add a jump animation please now", b"x");
        assert!(salted.sim.is_some());
        assert_eq!(salted.words, plain.words);
        let back: PromptStats =
            serde_json::from_str(&serde_json::to_string(&salted).unwrap()).unwrap();
        assert_eq!(back, salted);
        // An event written before this field existed still reads.
        let old: PromptStats =
            serde_json::from_str(r#"{"chars":9,"words":2,"generic":true}"#).unwrap();
        assert_eq!(old.sim, None);
        // No prompt text is in the stats.
        assert!(!serde_json::to_string(&salted).unwrap().contains("jump"));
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
            "chatgpt-web",
            "claude-code",
            "claude-web",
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
            "droid",
            "windsurf",
            "junie",
            "jetbrains",
            "pi",
            "hermes",
            "freebuff",
            "vscode",
            "godot",
            "cli",
            "hand-edits",
            "activity",
            "own-program",
        ];
        assert_eq!(all.len(), KNOWN_TOOLS.len());
        for t in all {
            assert!(is_known_tool(t), "{t}");
        }
        for t in ART_TOOLS {
            assert!(is_known_tool(t) && !KNOWN_TOOLS.contains(t), "{t}");
        }
        assert!(!is_known_tool("blender@ssh"));
        assert!(!is_known_tool("Claude-Code"));
        assert!(!is_known_tool("<script>"));
        assert!(!is_known_tool(""));
        assert!(is_known_tool("claude-code@ssh"));
        assert!(!is_known_tool("@ssh") && !is_known_tool("evil@ssh"));
        assert!(!is_known_tool("codex@ssh@ssh"), "one suffix only");
        assert!(is_known_tool("codex@wsl") && !is_known_tool("codex@wsl@ssh"));
        assert!(!is_known_tool("blender@wsl") && !is_known_tool("evil@wsl"));
        assert!(is_imported_tool("claude-code@wsl") && !is_imported_tool("claude-code"));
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
                sim: Some(u64::MAX),
                bag: None,
                headless: false,
            }),
            diff: None,
            session: None,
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
            session: None,
            ts: 5,
            project: "game".into(),
            tool: "cli".into(),
            kind: EventKind::HumanEdit,
            diff: Some(DiffStat {
                added: 3,
                removed: 1,
                bytes: 120,
                ..Default::default()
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
