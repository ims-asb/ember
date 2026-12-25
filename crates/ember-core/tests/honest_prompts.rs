// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Honest sessions must not be held as "reworded". Every flag holds the
//! receipt's time, and the MinHash a prompt carries depends on a per-user
//! salt, so a false positive that only some salts hit is still a real person
//! losing hours. Each style below is run under 2000 different salts.

use ember_core::event::PromptStats;
use ember_core::receipt::{self, Commit};
use ember_core::{Entry, Event, EventKind};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }
    fn range(&mut self, lo: u64, hi: u64) -> u64 {
        lo + self.next() % (hi - lo + 1)
    }
}

const PARSER_DEBUGGING: &[&str] = &[
    "the parser panics on an empty file, can you find out why",
    "add a test for the empty file case in the parser",
    "now the parser accepts trailing commas, is that on purpose",
    "why does the tokenizer allocate a new string for every identifier",
    "make the parser error messages include the line number",
    "the unicode escape handling in the lexer looks wrong, check it",
    "run the tests again please",
    "the failing test is about nested comments, look at it",
    "can you simplify the parse_expression function",
    "that broke the benchmark, revert the last change to the parser",
    "please continue",
    "explain how the precedence climbing works here",
    "add a fuzz target for the parser",
    "the error recovery skips too many tokens, why",
    "rename Token::Ident to Token::Name everywhere",
    "the parser still fails on the sample input, here is the trace",
    "great, now handle the string escapes the same way",
    "is there a faster way to scan whitespace in the lexer",
    "write docs for the parser module",
    "the tests pass but clippy complains about a needless clone in the parser",
    "does the parser handle crlf line endings",
    "split the parser into two files, one for expressions",
    "this test is flaky on windows, can you make the parser test deterministic",
    "what does the error on line 40 of the parser mean",
];

const POLITE_CONTINUERS: &[&str] = &[
    "please continue",
    "please run the tests",
    "thanks, please continue with the next one",
    "can you please run the tests again",
    "please make that change",
    "yes please go ahead",
    "please fix the failing test",
    "looks good, please commit this",
    "please continue with the remaining files",
    "now please run the linter",
    "please check the build",
    "okay please proceed",
    "please try that again",
    "that works, please keep going",
    "please run the tests once more and tell me the result",
    "please make sure the tests still pass",
];

const TERSE: &[&str] = &[
    "continue",
    "fix it",
    "ok",
    "run tests",
    "try again",
    "yes",
    "do it",
    "next",
    "why",
    "undo that",
    "commit",
    "more",
    "ok now the docs",
    "shorter",
    "keep going",
    "make it faster",
    "run it again",
    "looks wrong",
];

const FEATURE_WORK: &[&str] = &[
    "add a dark mode toggle to the settings page",
    "the cart total ignores the discount code",
    "write a migration that backfills the owner column",
    "why is the build slow on CI",
    "add a --json flag to the export command",
    "rename load_game to open_save and update the callers",
    "the retry logic around the payment webhook double charges",
    "explain this stack trace from the scheduler",
    "make the avatar upload accept webp",
    "add pagination to the invoice list",
    "the login form lets you submit an empty password",
    "set up a staging deploy that runs on every pull request",
    "translate the onboarding screens to spanish",
    "the tooltip flickers when the mouse moves fast",
    "add an audit log for permission changes",
    "cache the search results for five minutes",
    "the calendar shows the wrong week start in germany",
    "add keyboard shortcuts for the sidebar",
];

fn session(style: &[&str], salt: &[u8], rng: &mut Rng) -> Vec<String> {
    let _ = salt;
    // Without replacement, in a random order.
    let mut pool: Vec<&str> = style.to_vec();
    let mut out = Vec::new();
    while !pool.is_empty() {
        let i = rng.next() as usize % pool.len();
        out.push(pool.swap_remove(i).to_string());
    }
    out
}

fn ledger_for(texts: &[String], salt: &[u8], rng: &mut Rng) -> Vec<Entry> {
    let mut t = 0;
    let mut ledger: Vec<Entry> = Vec::new();
    for text in texts {
        let event = Event {
            ts: t,
            project: "p".into(),
            tool: "claude-code".into(),
            kind: EventKind::Prompt(PromptStats::from_text_salted(text, salt)),
            diff: None,
            session: None,
        };
        ledger.push(Entry::next(ledger.last(), event));
        t += rng.range(30, 600) as i64;
    }
    ledger
}

fn flags_for(texts: &[String], salt: &[u8], rng: &mut Rng) -> Vec<String> {
    let ledger = ledger_for(texts, salt, rng);
    let end = ledger.last().map_or(0, |e| e.event.ts);
    let commits: Vec<Commit> = Vec::new();
    receipt::review(&receipt::build(&ledger, "p", 0, end, commits)).flags
}

#[test]
fn honest_styles_are_not_flagged_as_reworded_under_2000_salts() {
    let styles: [(&str, &[&str]); 4] = [
        ("parser debugging", PARSER_DEBUGGING),
        ("polite continuer", POLITE_CONTINUERS),
        ("terse", TERSE),
        ("feature work", FEATURE_WORK),
    ];
    let mut rng = Rng(7);
    let mut hits = Vec::new();
    for (name, style) in styles {
        for s in 0..2000u32 {
            let salt = format!("salt-{name}-{s}");
            let texts = session(style, salt.as_bytes(), &mut rng);
            let flags = flags_for(&texts, salt.as_bytes(), &mut rng);
            if flags.iter().any(|f| f.contains("reworded")) {
                hits.push(name);
            }
        }
    }
    assert!(
        hits.is_empty(),
        "{} of 8000 honest sessions flagged as reworded, e.g. {:?}",
        hits.len(),
        &hits[..hits.len().min(5)]
    );
}

/// The same sessions sent four prompts at a time: judging each short receipt
/// with the ones before it must not hold honest work either.
#[test]
fn honest_styles_in_short_receipts_are_rarely_held() {
    let everything = [PARSER_DEBUGGING, POLITE_CONTINUERS, TERSE, FEATURE_WORK].concat();
    let styles: [&[&str]; 5] = [
        PARSER_DEBUGGING,
        POLITE_CONTINUERS,
        TERSE,
        FEATURE_WORK,
        &everything,
    ];
    let mut rng = Rng(11);
    let (mut receipts, mut held) = (0, Vec::new());
    for style in styles {
        for s in 0..60u32 {
            let salt = format!("salt-{s}");
            let texts = session(style, salt.as_bytes(), &mut rng);
            let ledger = ledger_for(&texts, salt.as_bytes(), &mut rng);
            let mut nearby = receipt::Nearby::default();
            for part in ledger.chunks(4) {
                let (from, to) = (part[0].event.ts, part[part.len() - 1].event.ts);
                let r = receipt::build(&ledger, "p", from, to, Vec::new());
                receipts += 1;
                held.extend(receipt::nearby_holds(&r, &nearby));
                let sent = receipt::counted_events(&r);
                nearby.events.extend(sent.into_iter().map(|(_, e)| e));
            }
        }
    }
    assert!(
        held.len() * 200 < receipts,
        "{} of {receipts} held, e.g. {:?}",
        held.len(),
        &held[..held.len().min(3)]
    );
}
