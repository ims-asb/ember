// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Ember core: the event format, the credit rules and the hash-chained ledger.
//!
//! This crate has no I/O so the same rules can run in the local agent and,
//! later, on the server to re-check submitted hours.

pub mod analyze;
pub mod audit;
pub mod blocks;
pub mod credit;
pub mod day;
pub mod event;
pub mod holds;
pub mod intervals;
pub mod lapse;
pub mod ledger;
pub mod link;
pub mod moves;
pub mod pushed;
pub mod receipt;
pub mod report;

pub use blocks::{blocks, pieces, Block, BlockKind};
pub use credit::{credit, credit_with_tools, explain, ProjectTotals, Reason, Rules, Why};
pub use day::{
    agent_alone_by_day_at, credit_by_day, credit_by_day_at, parse_rfc3339, utc_date, utc_minute,
    utc_rfc3339,
};
pub use event::{
    base_tool, is_art_tool, is_chat_tool, is_known_tool, DiffStat, Event, EventKind, PromptStats,
    ACTIVITY_TOOL, KNOWN_TOOLS, OWN_PROGRAM_TOOL, SSH_SUFFIX, WSL_SUFFIX,
};
pub use ledger::{verify, verify_segment, Entry, SegmentEntry, Verifier, VerifyError};
pub use link::{encode, github_https, valid_repo_url};
pub use moves::{Filed, Filing};
