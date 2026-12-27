// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! An append-only, hash-chained log of events.
//!
//! Each line is one JSON entry holding the event, the previous entry's hash and its
//! own hash. Editing, removing or reordering any line breaks the chain from that
//! point on, which `verify` reports.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::event::Event;

/// The hash the first entry points back to.
pub const GENESIS: &str = "0000000000000000000000000000000000000000000000000000000000000000";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub seq: u64,
    pub prev: String,
    pub hash: String,
    pub event: Event,
}

impl Entry {
    /// Make the entry that follows `prev` (or the first entry when `prev` is `None`).
    pub fn next(prev: Option<&Entry>, event: Event) -> Entry {
        Entry::after(prev.map(|p| (p.seq, p.hash.as_str())), event)
    }

    /// Like [`Entry::next`], when only the previous entry's `(seq, hash)` is known.
    pub fn after(prev: Option<(u64, &str)>, event: Event) -> Entry {
        let (seq, prev_hash) = match prev {
            Some((seq, hash)) => (seq + 1, hash.to_string()),
            None => (0, GENESIS.to_string()),
        };
        let hash = entry_hash(seq, &prev_hash, &event);
        Entry {
            seq,
            prev: prev_hash,
            hash,
            event,
        }
    }
}

/// SHA-256 of an event's JSON. Entries hash this digest rather than the event
/// itself, so a receipt can leave out another project's event (keeping only its
/// digest) and the chain still checks out.
pub fn event_digest(event: &Event) -> String {
    digest_into(&mut Vec::new(), event)
}

/// [`event_digest`] writing the JSON into `buf`, so a long log reuses one.
fn digest_into(buf: &mut Vec<u8>, event: &Event) -> String {
    buf.clear();
    serde_json::to_writer(&mut *buf, event).expect("events always serialize");
    hex(&Sha256::digest(&buf))
}

fn entry_hash(seq: u64, prev: &str, event: &Event) -> String {
    link_hash(seq, prev, &event_digest(event))
}

fn link_hash(seq: u64, prev: &str, digest: &str) -> String {
    let mut h = Sha256::new();
    h.update(seq.to_le_bytes());
    h.update(prev.as_bytes());
    h.update(digest.as_bytes());
    hex(&h.finalize())
}

// Every entry read is hashed twice, so no `format!` per byte here.
fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(char::from(DIGITS[usize::from(b >> 4)]));
        out.push(char::from(DIGITS[usize::from(b & 15)]));
    }
    out
}

#[derive(Debug, PartialEq, Eq)]
pub enum VerifyError {
    /// A line could not be read as an entry.
    Unreadable { line: usize },
    /// The entry's sequence number, link or hash is wrong.
    Broken { line: usize, seq: u64 },
}

impl std::fmt::Display for VerifyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VerifyError::Unreadable { line } => write!(f, "line {line} is not a valid entry"),
            VerifyError::Broken { line, seq } => {
                write!(f, "chain broken at line {line} (entry {seq}): it was changed, removed or reordered")
            }
        }
    }
}

/// Checks a chain one line at a time, so a big log can be read as a stream
/// instead of being held in memory as text first.
#[derive(Default)]
pub struct Verifier {
    entries: Vec<Entry>,
    /// The `(seq, hash)` the first line must follow, when not the log's start.
    after: Option<(u64, String)>,
    line: usize,
    buf: Vec<u8>,
}

impl Verifier {
    pub fn new() -> Verifier {
        Verifier::default()
    }

    /// Check lines that follow an entry checked before, such as the ones added
    /// to a log since it was last read. [`Verifier::finish`] returns only those.
    pub fn after(seq: u64, hash: String) -> Verifier {
        Verifier {
            after: Some((seq, hash)),
            ..Verifier::default()
        }
    }

    /// Check the next line. Blank lines are skipped.
    pub fn push(&mut self, raw: &str) -> Result<(), VerifyError> {
        self.line += 1;
        let line = self.line;
        if raw.trim().is_empty() {
            return Ok(());
        }
        let entry: Entry =
            serde_json::from_str(raw).map_err(|_| VerifyError::Unreadable { line })?;
        let before = self.entries.last().map(|p| (p.seq, p.hash.as_str()));
        let before = before.or_else(|| self.after.as_ref().map(|(s, h)| (*s, h.as_str())));
        let (seq, prev) = before.map_or((0, GENESIS), |(seq, hash)| (seq + 1, hash));
        if entry.seq != seq
            || entry.prev != prev
            || entry.hash != link_hash(seq, prev, &digest_into(&mut self.buf, &entry.event))
        {
            return Err(VerifyError::Broken {
                line,
                seq: entry.seq,
            });
        }
        self.entries.push(entry);
        Ok(())
    }

    /// The entries checked so far.
    pub fn finish(self) -> Vec<Entry> {
        self.entries
    }
}

/// Parse ledger text (one entry per line) and check the whole chain.
/// Returns the entries when the chain is intact.
pub fn verify(text: &str) -> Result<Vec<Entry>, VerifyError> {
    let mut v = Verifier::new();
    for raw in text.lines() {
        v.push(raw)?;
    }
    Ok(v.finish())
}

/// One entry in a receipt: either the whole entry, or (for events you keep
/// private, like another project's) just its links. The event's digest is left
/// out on purpose: for a small, guessable event it would let anyone test a guess.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SegmentEntry {
    Full(Entry),
    Redacted {
        seq: u64,
        prev: String,
        hash: String,
        /// When it happened, and whether a person was acting, so the credit
        /// rules can still see your other projects' activity (time is never
        /// counted twice). Nothing else about the event. These two are not
        /// covered by the hash: a receipt that lies about them only makes
        /// itself look busier, and the server counts real time once across
        /// receipts anyway. Receipts before version 3 don't have them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ts: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        human: Option<bool>,
    },
}

/// Whether an event shows a person acting. A hand edit that changed no lines
/// does not (rule 9 ignores it completely), so a receipt must not say it does.
fn shows_presence(e: &crate::event::Event) -> bool {
    e.kind.is_human()
        && !(matches!(e.kind, crate::event::EventKind::HumanEdit)
            && e.diff.is_some_and(|d| d.lines() == 0))
}

impl SegmentEntry {
    fn links(&self) -> (u64, &str, &str) {
        match self {
            SegmentEntry::Full(e) => (e.seq, &e.prev, &e.hash),
            SegmentEntry::Redacted {
                seq, prev, hash, ..
            } => (*seq, prev, hash),
        }
    }

    /// Keep the links, plus the time and whether a person was acting.
    pub fn redact(entry: &Entry) -> SegmentEntry {
        SegmentEntry::Redacted {
            seq: entry.seq,
            prev: entry.prev.clone(),
            hash: entry.hash.clone(),
            ts: Some(entry.event.ts),
            human: Some(shows_presence(&entry.event)),
        }
    }

    /// Keep only the links.
    pub fn redact_bare(entry: &Entry) -> SegmentEntry {
        SegmentEntry::Redacted {
            seq: entry.seq,
            prev: entry.prev.clone(),
            hash: entry.hash.clone(),
            ts: None,
            human: None,
        }
    }

    /// For a redacted entry that says so: when a person acted, in some other
    /// project.
    pub fn human_time(&self) -> Option<i64> {
        match self {
            SegmentEntry::Redacted {
                ts: Some(ts),
                human: Some(true),
                ..
            } => Some(*ts),
            _ => None,
        }
    }

    pub fn event(&self) -> Option<&Event> {
        match self {
            SegmentEntry::Full(e) => Some(&e.event),
            SegmentEntry::Redacted { .. } => None,
        }
    }

    pub fn hash(&self) -> &str {
        match self {
            SegmentEntry::Full(e) => &e.hash,
            SegmentEntry::Redacted { hash, .. } => hash,
        }
    }

    pub fn seq(&self) -> u64 {
        match self {
            SegmentEntry::Full(e) => e.seq,
            SegmentEntry::Redacted { seq, .. } => *seq,
        }
    }
}

/// Check a run of consecutive entries cut from a ledger (for example, the part
/// you submit for review). A full entry's hash must match its contents, and
/// every entry must link to the one before it. Returns the first bad entry's
/// position.
///
/// A redacted entry has no event to re-hash, so it is checked only through its
/// links: its `prev` must equal the previous entry's hash, and the next entry's
/// `prev` must equal its hash. That is still sound for everything that counts.
/// A full entry's hash covers its own `prev`, so the hash of a redacted entry
/// next to a full one is pinned: changing it breaks the full entry's hash.
/// A redacted entry at the very edge of a run is pinned by nothing, but its
/// contents are never used for credit, and the server compares hashes at the
/// synced heads separately.
pub fn verify_segment(entries: &[SegmentEntry]) -> Result<(), usize> {
    let mut before: Option<(u64, &str)> = None;
    for (i, e) in entries.iter().enumerate() {
        let (seq, prev, hash) = e.links();
        if let SegmentEntry::Full(full) = e {
            if link_hash(seq, prev, &event_digest(&full.event)) != hash {
                return Err(i);
            }
        }
        if let Some((b_seq, b_hash)) = before {
            if prev != b_hash || seq != b_seq + 1 {
                return Err(i);
            }
        }
        before = Some((seq, hash));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::EventKind;

    fn ev(ts: i64) -> Event {
        Event {
            ts,
            project: "p".into(),
            tool: "t".into(),
            kind: EventKind::HumanEdit,
            diff: None,
            session: None,
        }
    }

    fn build(n: i64) -> String {
        let mut out = String::new();
        let mut last: Option<Entry> = None;
        for ts in 0..n {
            let e = Entry::next(last.as_ref(), ev(ts * 10));
            out.push_str(&serde_json::to_string(&e).unwrap());
            out.push('\n');
            last = Some(e);
        }
        out
    }

    #[test]
    fn intact_chain_verifies() {
        let entries = verify(&build(5)).unwrap();
        assert_eq!(entries.len(), 5);
        assert_eq!(entries[0].prev, GENESIS);
    }

    /// Logs on disk and synced to a server must keep verifying.
    #[test]
    fn hashes_are_what_they_always_were() {
        let entry = Entry::next(None, ev(10));
        assert_eq!(
            entry.hash,
            "ec65dcc91807e36ec4c1151e524d052857fe139a5ea5c17c8bdcaae72cfa2102"
        );
    }

    #[test]
    fn the_rest_of_a_log_verifies_from_where_it_was_left() {
        let text = build(5);
        let lines: Vec<&str> = text.lines().collect();
        let second = verify(&lines[..2].join("\n")).unwrap().remove(1);
        let mut rest = Verifier::after(second.seq, second.hash.clone());
        for line in &lines[2..] {
            rest.push(line).unwrap();
        }
        assert_eq!(rest.finish(), verify(&text).unwrap()[2..]);
        // A line that doesn't follow is caught.
        let mut skipped = Verifier::after(second.seq, second.hash);
        assert!(skipped.push(lines[3]).is_err());
    }

    #[test]
    fn edited_timestamp_is_caught() {
        let text = build(5).replacen("\"ts\":20", "\"ts\":2000", 1);
        assert_eq!(verify(&text), Err(VerifyError::Broken { line: 3, seq: 2 }));
    }

    #[test]
    fn removed_line_is_caught() {
        let full = build(5);
        let lines: Vec<&str> = full.lines().collect();
        let text = [lines[0], lines[1], lines[3], lines[4]].join("\n");
        assert!(matches!(
            verify(&text),
            Err(VerifyError::Broken { line: 3, .. })
        ));
    }

    #[test]
    fn segments_verify_and_catch_tampering() {
        let entries = verify(&build(6)).unwrap();
        let full = |r: &[Entry]| {
            r.iter()
                .cloned()
                .map(SegmentEntry::Full)
                .collect::<Vec<_>>()
        };
        assert_eq!(verify_segment(&full(&entries[2..5])), Ok(()));

        let mut edited = entries[2..5].to_vec();
        edited[1].event.ts += 600;
        assert_eq!(verify_segment(&full(&edited)), Err(1));

        let gap = full(&[entries[1].clone(), entries[3].clone()]);
        assert_eq!(verify_segment(&gap), Err(1));

        // Re-hashing an edited entry doesn't help: the next link breaks.
        let mut rehashed = entries[2..5].to_vec();
        rehashed[0] = Entry::next(Some(&entries[1]), {
            let mut e = rehashed[0].event.clone();
            e.ts += 600;
            e
        });
        assert_eq!(verify_segment(&full(&rehashed)), Err(1));
    }

    #[test]
    fn redacted_entries_still_link() {
        let entries = verify(&build(5)).unwrap();
        let mixed = vec![
            SegmentEntry::Full(entries[1].clone()),
            SegmentEntry::redact(&entries[2]),
            SegmentEntry::Full(entries[3].clone()),
        ];
        assert_eq!(verify_segment(&mixed), Ok(()));
        let json = serde_json::to_string(&mixed).unwrap();
        let back: Vec<SegmentEntry> = serde_json::from_str(&json).unwrap();
        assert_eq!(back, mixed);
        assert!(back[1].event().is_none());
        // A redacted entry with a made-up hash breaks the next link.
        let mut fake = mixed.clone();
        if let SegmentEntry::Redacted { hash, .. } = &mut fake[1] {
            *hash = "0".repeat(64);
        }
        assert_eq!(verify_segment(&fake), Err(2));
        // So does one with a made-up prev, and one that skips a number.
        let mut fake = mixed.clone();
        if let SegmentEntry::Redacted { prev, .. } = &mut fake[1] {
            *prev = "0".repeat(64);
        }
        assert_eq!(verify_segment(&fake), Err(1));
        let gap = vec![mixed[0].clone(), mixed[2].clone()];
        assert_eq!(verify_segment(&gap), Err(1));
    }

    #[test]
    fn redacted_entries_leak_no_digest() {
        let entries = verify(&build(3)).unwrap();
        let json = serde_json::to_string(&SegmentEntry::redact(&entries[1])).unwrap();
        assert!(!json.contains("event_sha256"), "{json}");
        assert!(!json.contains(&event_digest(&entries[1].event)), "{json}");
    }

    #[test]
    fn garbage_is_caught() {
        let text = format!("{}not json\n", build(2));
        assert_eq!(verify(&text), Err(VerifyError::Unreadable { line: 3 }));
    }
}
