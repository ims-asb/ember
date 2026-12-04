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
        let (seq, prev_hash) = match prev {
            Some(p) => (p.seq + 1, p.hash.clone()),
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

fn entry_hash(seq: u64, prev: &str, event: &Event) -> String {
    let body = serde_json::to_string(event).expect("events always serialize");
    let mut h = Sha256::new();
    h.update(seq.to_le_bytes());
    h.update(prev.as_bytes());
    h.update(body.as_bytes());
    hex(&h.finalize())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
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

/// Parse ledger text (one entry per line) and check the whole chain.
/// Returns the entries when the chain is intact.
pub fn verify(text: &str) -> Result<Vec<Entry>, VerifyError> {
    let mut entries: Vec<Entry> = Vec::new();
    for (i, raw) in text.lines().enumerate() {
        let line = i + 1;
        if raw.trim().is_empty() {
            continue;
        }
        let entry: Entry =
            serde_json::from_str(raw).map_err(|_| VerifyError::Unreadable { line })?;
        let expected = Entry::next(entries.last(), entry.event.clone());
        if entry != expected {
            return Err(VerifyError::Broken {
                line,
                seq: entry.seq,
            });
        }
        entries.push(entry);
    }
    Ok(entries)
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
    fn garbage_is_caught() {
        let text = format!("{}not json\n", build(2));
        assert_eq!(verify(&text), Err(VerifyError::Unreadable { line: 3 }));
    }
}
