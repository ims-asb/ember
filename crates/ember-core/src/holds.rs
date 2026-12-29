//! Which holds a program reviewer may release.
//!
//! Some holds are about how the work looks (an even rhythm, a very long day):
//! an honest person can trip one, and a person can judge it. The others say the
//! log or a clock failed a check, or that two accounts share one log. No
//! reviewer can see past those, so they stay.

/// Words only a hold that a person can judge has. A list of what may be
/// released, not of what may not: a new kind of hold stays put until someone
/// adds it here.
const JUDGEMENT: &[&str] = &[
    "fall outside the submitted time window",
    "min but the log supports",
    "prompts are near-duplicates of another prompt",
    "prompts have a SimHash but no MinHash",
    "The edits claim over 8 times as many",
    "as non-interactive runs",
    "prompts reuse about half of one prompt's subject words",
    "prompts are all of similar length",
    "edits report the same diffstat",
    "this looks scripted",
    "hours of credit in one day (over 16)",
    "with no break of 20 minutes or more",
    "sent too many receipts from around that time",
    "come from receipts with prompts but no edit, test or commit",
    "count only because the keyboard or mouse was in use",
    "are art app time, with only keyboard and mouse use behind it",
    "is already on a held receipt made from another log",
];

/// Whether a reviewer may release this hold (a text from `Review::flags`).
pub fn releasable(hold: &str) -> bool {
    JUDGEMENT.iter().any(|words| hold.contains(words))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_releasable_wording_is_one_the_review_still_uses() {
        // If a hold is reworded in receipt.rs, it must be reworded here too.
        let src = include_str!("receipt.rs");
        for words in JUDGEMENT {
            assert!(src.contains(words), "no hold says: {words}");
        }
    }

    #[test]
    fn holds_about_the_log_itself_are_not_releasable() {
        for hold in [
            "Log chain is broken at entry 3: it was edited or has gaps.",
            "2 entries are timestamped earlier than entries before them: the clock went backwards or the log was assembled out of order.",
            "Entry 4 differs from the one this account synced earlier: the log was rewritten.",
            "Some entries are timestamped in the future.",
            "Some entries are timestamped before 2020.",
            "Some entries are timestamped after the server had already received them: the clock was changed.",
            "1 seals did not verify: they were not issued by this server for this account.",
            "Another account synced this same log first (it shares entries with this one): this looks copied. Held out of verified time.",
            "Another account presented the same log and neither account's syncs covered it: one of them is a copy. Held out of verified time.",
            "Some hold added later.",
        ] {
            assert!(!releasable(hold), "{hold}");
        }
        assert!(releasable("7 hours of credited time with no break of 20 minutes or more. Held out of verified time."));
    }
}
