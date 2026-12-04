//! Ember core: the event format, the credit rules and the hash-chained ledger.
//!
//! This crate has no I/O so the same rules can run in the local agent and,
//! later, on the server to re-check submitted hours.

pub mod credit;
pub mod day;
pub mod event;
pub mod ledger;
pub mod link;
pub mod receipt;

pub use credit::{credit, ProjectTotals, Rules};
pub use day::{credit_by_day, parse_rfc3339, utc_date, utc_minute};
pub use event::{Event, EventKind, PromptStats};
pub use ledger::{verify, verify_segment, Entry, SegmentEntry, VerifyError};
pub use link::{encode, github_https, valid_repo_url};
