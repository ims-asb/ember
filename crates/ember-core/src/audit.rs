//! Audit log: a tamper-evident record of what the reviewer side did.
//!
//! Every submission received, every analysis run, every flag raised and every
//! reviewer decision becomes one entry. Entries are hash-chained like the event
//! ledger, so deleting or editing one (to hide that a flagged receipt was
//! accepted, say) breaks the chain from there on.
//!
//! Entries hold submission ids, scores and codes only. Never project names,
//! other projects or event contents.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::ledger::GENESIS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    /// A receipt arrived.
    Received,
    /// The analyzer ran. `detail` holds the score and finding codes.
    Analyzed,
    /// A reviewer opened the report.
    Viewed,
    /// A reviewer accepted the hours.
    Accepted,
    /// A reviewer rejected the hours.
    Rejected,
    /// Hours were put on hold pending a human check.
    Held,
    /// A reviewer released a hold. `detail` holds a hash of the written reason.
    Released,
    /// A reviewer undid a release: the hold is back.
    ReleaseUndone,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEntry {
    pub seq: u64,
    /// Unix seconds.
    pub at: i64,
    /// Who did it: `system`, or a reviewer's name or program key label.
    pub actor: String,
    pub action: Action,
    /// The submission id this is about.
    pub subject: String,
    /// Short free text with no private data, for example `score=72 codes=burst`.
    pub detail: String,
    pub prev: String,
    pub hash: String,
}

fn hash_of(
    seq: u64,
    at: i64,
    actor: &str,
    action: Action,
    subject: &str,
    detail: &str,
    prev: &str,
) -> String {
    let body = serde_json::json!([seq, at, actor, action, subject, detail, prev]).to_string();
    format!("{:x}", Sha256::digest(body.as_bytes()))
}

impl AuditEntry {
    /// Make the entry that follows `prev` (or the first one).
    pub fn next(
        prev: Option<&AuditEntry>,
        at: i64,
        actor: &str,
        action: Action,
        subject: &str,
        detail: &str,
    ) -> AuditEntry {
        let (seq, prev_hash) = match prev {
            Some(p) => (p.seq + 1, p.hash.clone()),
            None => (0, GENESIS.to_string()),
        };
        // Newlines would let one entry pose as two in a line-based export.
        let clean = |s: &str| s.replace(['\n', '\r'], " ");
        let (actor, subject, detail) = (clean(actor), clean(subject), clean(detail));
        let hash = hash_of(seq, at, &actor, action, &subject, &detail, &prev_hash);
        AuditEntry {
            seq,
            at,
            actor,
            action,
            subject,
            detail,
            prev: prev_hash,
            hash,
        }
    }
}

/// Check the whole chain. Returns the position of the first bad entry.
pub fn verify(entries: &[AuditEntry]) -> Result<(), usize> {
    let mut prev: Option<&AuditEntry> = None;
    for (i, e) in entries.iter().enumerate() {
        let (want_seq, want_prev) = match prev {
            Some(p) => (p.seq + 1, p.hash.as_str()),
            None => (0, GENESIS),
        };
        if e.seq != want_seq
            || e.prev != want_prev
            || e.hash
                != hash_of(
                    e.seq, e.at, &e.actor, e.action, &e.subject, &e.detail, &e.prev,
                )
        {
            return Err(i);
        }
        prev = Some(e);
    }
    Ok(())
}

/// Everything that happened to one submission, oldest first.
pub fn history<'a>(entries: &'a [AuditEntry], subject: &str) -> Vec<&'a AuditEntry> {
    entries.iter().filter(|e| e.subject == subject).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn log() -> Vec<AuditEntry> {
        let mut v: Vec<AuditEntry> = Vec::new();
        for (at, actor, action, subject, detail) in [
            (10, "system", Action::Received, "s1", ""),
            (11, "system", Action::Analyzed, "s1", "score=72 codes=burst"),
            (12, "system", Action::Held, "s1", "suspicious"),
            (20, "mx-reviewer", Action::Viewed, "s1", ""),
            (30, "system", Action::Received, "s2", ""),
        ] {
            let e = AuditEntry::next(v.last(), at, actor, action, subject, detail);
            v.push(e);
        }
        v
    }

    #[test]
    fn a_fresh_log_verifies() {
        assert_eq!(verify(&log()), Ok(()));
        assert_eq!(verify(&[]), Ok(()));
    }

    #[test]
    fn editing_an_entry_breaks_the_chain() {
        let mut l = log();
        l[2].action = Action::Accepted;
        assert_eq!(verify(&l), Err(2));
    }

    #[test]
    fn deleting_or_reordering_breaks_the_chain() {
        let mut l = log();
        l.remove(2);
        assert_eq!(verify(&l), Err(2));
        let mut l = log();
        l.swap(1, 2);
        assert!(verify(&l).is_err());
        // Dropping the first entry is caught too.
        let mut l = log();
        l.remove(0);
        assert_eq!(verify(&l), Err(0));
    }

    #[test]
    fn truncating_the_tail_is_not_detected_by_the_chain_alone() {
        // Documented limit: callers should record the head hash elsewhere.
        let mut l = log();
        l.pop();
        assert_eq!(verify(&l), Ok(()));
    }

    #[test]
    fn newlines_cannot_forge_a_second_entry() {
        let e = AuditEntry::next(None, 1, "x\nsystem", Action::Viewed, "s1", "a\r\nb");
        assert!(!e.actor.contains('\n'));
        assert!(!e.detail.contains('\n'));
        assert_eq!(verify(&[e]), Ok(()));
    }

    #[test]
    fn history_filters_by_submission() {
        let l = log();
        assert_eq!(history(&l, "s1").len(), 4);
        assert_eq!(history(&l, "s2").len(), 1);
    }
}
