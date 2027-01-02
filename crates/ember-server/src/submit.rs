// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Taking in a receipt: the server checks its log against what it saw arrive,
//! runs the credit rules again, and decides what counts as verified.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use serde_json::json;

use crate::api::{
    bearer, device_name, err, internal, now, random_hex, writer, ApiResult, AppState, SLACK,
};
use crate::db;
use crate::seal;
use ember_core::intervals;
use ember_core::ledger::SegmentEntry;
use ember_core::receipt::{self, Receipt, Seal};

pub fn routes() -> Router<AppState> {
    // Receipts carry log entries, so they can be bigger than other bodies.
    let limit = DefaultBodyLimit::max(16 * 1024 * 1024);
    Router::new().route("/api/submissions", post(submit).layer(limit))
}

/// For the account that came second: its log was already synced elsewhere first.
const COPIED_CHAIN_FLAG: &str = "Another account synced this same log first (it shares entries with this one): this looks copied. Held out of verified time.";
/// When neither account's syncs ever covered the shared entries (say, two
/// forged receipts), there is no owner to prefer.
const SHARED_CHAIN_FLAG: &str = "Another account presented the same log and neither account's syncs covered it: one of them is a copy. Held out of verified time.";

/// When the server first saw this receipt's log from `heads`: the earliest
/// sync whose last entry is one of the receipt's entries, with a matching
/// hash. Syncs of some other log don't count.
/// Two syncs in the same second are ordered by when they were recorded.
fn first_cover(
    conn: &rusqlite::Connection,
    user: i64,
    heads: &[db::SyncHead],
    entries: &[SegmentEntry],
) -> Option<(i64, i64)> {
    let by_seq: HashMap<i64, &SegmentEntry> = entries.iter().map(|e| (e.seq() as i64, e)).collect();
    heads
        .iter()
        .filter(|h| {
            by_seq
                .get(&(h.entries - 1))
                .is_some_and(|e| e.hash() == h.head)
        })
        .map(|h| {
            let order = db::sync_claim_order(conn, user, &h.head).ok().flatten();
            (h.at, order.unwrap_or(i64::MAX))
        })
        .min()
}

#[derive(Debug, PartialEq)]
enum Owner {
    Me,
    Them,
    Neither,
}

/// Whose log this is, by who synced it first. A tie counts as neither.
fn owner(mine: Option<(i64, i64)>, theirs: Option<(i64, i64)>) -> Owner {
    match (mine, theirs) {
        (Some(a), Some(b)) if a < b => Owner::Me,
        (Some(a), Some(b)) if b < a => Owner::Them,
        (Some(_), None) => Owner::Me,
        (None, Some(_)) => Owner::Them,
        _ => Owner::Neither,
    }
}
/// An entry only counts as witnessed if the server first saw it within this
/// long after its timestamp.
const WITNESS_WINDOW: i64 = 6 * 3_600;
/// 2020-01-01 UTC. No honest event is older than this.
const EARLIEST_TS: i64 = 1_577_836_800;
/// More seals than this in one receipt is not a real log.
const MAX_SEALS: usize = 1_000;
/// The most log entries one receipt may carry. The 16 MB body limit already
/// caps full entries at roughly this many; redacted entries are smaller, so
/// this bounds them too. Far more than any real window of work produces.
const MAX_RECEIPT_ENTRIES: usize = 100_000;

/// When the server first saw each part of a log, from a set of syncs and seals.
struct Witnesses {
    /// Entry counts, ascending.
    counts: Vec<i64>,
    /// `earliest[i]` is the earliest time among points `i..`, so the first
    /// sighting of an entry is one binary search away.
    earliest: Vec<i64>,
}

impl Witnesses {
    fn new(points: &[&db::SyncHead]) -> Self {
        let mut points: Vec<(i64, i64)> = points.iter().map(|p| (p.entries, p.at)).collect();
        points.sort();
        let mut earliest = vec![0; points.len()];
        let mut min = i64::MAX;
        for (i, (_, at)) in points.iter().enumerate().rev() {
            min = min.min(*at);
            earliest[i] = min;
        }
        Witnesses {
            counts: points.iter().map(|p| p.0).collect(),
            earliest,
        }
    }

    /// The first time the server saw a log long enough to hold entry `seq`.
    fn first_seen(&self, seq: u64) -> Option<i64> {
        let seq = i64::try_from(seq).ok()?;
        let i = self.counts.partition_point(|n| *n <= seq);
        self.earliest.get(i).copied()
    }
}

/// What the anchor checks found.
#[derive(Default)]
struct Anchors {
    /// Synced heads that matched an entry in the receipt.
    matched: usize,
    /// Problems: a verified total can't rest on a receipt with these.
    flags: Vec<String>,
    /// Things for a reviewer to judge. They don't cancel the receipt, but the
    /// entries they count (`unwitnessed`) are left out of the verified total.
    notes: Vec<String>,
    unwitnessed: HashSet<u64>,
    /// Entries that count, first seen [`LATE_SYNC`] or more after their time.
    late: HashSet<u64>,
}

/// Compare a log's hash at one entry with what the server recorded.
fn match_points(
    by_seq: &HashMap<i64, &SegmentEntry>,
    points: &[db::SyncHead],
    flags: &mut Vec<String>,
) -> usize {
    let mut matched = 0;
    for h in points {
        let seq = h.entries - 1;
        let Some(e) = by_seq.get(&seq) else { continue };
        if e.hash() == h.head {
            matched += 1;
        } else {
            flags.push(format!(
                "Entry {seq} differs from the one this account synced earlier: the log was rewritten."
            ));
        }
    }
    matched
}

/// Check a receipt against what the server recorded for this account, using
/// the server's own clock and hashes:
/// - a synced (or sealed) head pins the hash of one entry; a different hash
///   there means the log was rebuilt after the fact;
/// - an entry the server had already counted at sync time can't carry a
///   timestamp later than that sync, or the clock was faked;
/// - an entry counts as witnessed only if the first sync that covered it came
///   within 6 hours of its timestamp. Only a sync whose last entry is in the
///   receipt, with the same hash, covers anything: an entry count alone doesn't
///   say which log was synced. Late ones (and ones no sync covered yet)
///   are listed as unwitnessed. Codex events get their own softer wording,
///   because Ember reads Codex's logs after the fact.
fn anchor_flags(
    entries: &[SegmentEntry],
    heads: &[db::SyncHead],
    sealed: &[db::SyncHead],
    now: i64,
) -> Anchors {
    let by_seq: HashMap<i64, &SegmentEntry> = entries.iter().map(|e| (e.seq() as i64, e)).collect();
    let mut a = Anchors::default();
    a.matched = match_points(&by_seq, heads, &mut a.flags);
    match_points(&by_seq, sealed, &mut a.flags);

    let points = || heads.iter().chain(sealed);
    // Every sync tells how long the log was by then; only one that matches
    // this log vouches for its entries.
    let counted = Witnesses::new(&points().collect::<Vec<_>>());
    let matching = |h: &&db::SyncHead| {
        by_seq
            .get(&(h.entries - 1))
            .is_some_and(|e| e.hash() == h.head)
    };
    let vouched = Witnesses::new(&points().filter(matching).collect::<Vec<_>>());
    let (mut late, mut codex_late, mut unsynced) = (0, 0, 0);
    for e in entries {
        let Some(ev) = e.event() else { continue };
        if ev.ts > now.saturating_add(SLACK) {
            a.flags
                .push("Some entries are timestamped in the future.".into());
        }
        if ev.ts < EARLIEST_TS {
            a.flags
                .push("Some entries are timestamped before 2020.".into());
        }
        if counted
            .first_seen(e.seq())
            .is_some_and(|at| ev.ts > at.saturating_add(SLACK))
        {
            a.flags.push(
                "Some entries are timestamped after the server had already received them: the clock was changed."
                    .into(),
            );
        }
        let Some(at) = vouched.first_seen(e.seq()) else {
            unsynced += 1;
            a.unwitnessed.insert(e.seq());
            continue;
        };
        if at.saturating_sub(ev.ts) > WITNESS_WINDOW {
            a.unwitnessed.insert(e.seq());
            if ember_core::base_tool(&ev.tool) == "codex" {
                codex_late += 1;
            } else {
                late += 1;
            }
        } else if at.saturating_sub(ev.ts) >= LATE_SYNC {
            a.late.insert(e.seq());
        }
    }
    if late > 0 {
        a.notes.push(format!(
            "{late} entries were first seen by the server more than 6 hours after their timestamps: they are unwitnessed and not counted as verified time."
        ));
    }
    if codex_late > 0 {
        a.notes.push(format!(
            "{codex_late} Codex events were imported more than 6 hours after they happened: they are unwitnessed and not counted as verified time. Codex logs are read after the fact, so a reviewer can judge whether this is normal."
        ));
    }
    if unsynced > 0 {
        a.notes.push(format!(
            "{unsynced} entries had not been synced to the server when this receipt was submitted, or no sync in the receipt covers them: they are unwitnessed and not counted as verified time."
        ));
    }
    a.flags.sort();
    a.flags.dedup();
    a
}

/// Check each seal: only this server can make a valid one, and only for the
/// account it was issued to. Returns the valid ones (as points in time the
/// server saw the log) and a flag if any failed.
fn check_seals(key: &[u8], user: i64, seals: &[Seal]) -> (Vec<db::SyncHead>, Vec<String>) {
    let mut seen = HashSet::new();
    let mut valid = Vec::new();
    let mut bad = 0;
    for s in seals {
        if !seen.insert(s.mac.as_str()) {
            continue;
        }
        if seal::verify(key, user, s) {
            valid.push(db::SyncHead {
                entries: s.entries,
                head: s.head.clone(),
                at: s.time,
            });
        } else {
            bad += 1;
        }
    }
    let mut flags = Vec::new();
    if bad > 0 {
        flags.push(format!(
            "{bad} seals did not verify: they were not issued by this server for this account."
        ));
    }
    (valid, flags)
}

/// Re-submitting a project whose window overlaps an earlier receipt is only a
/// note: overlapping time counts once (see `check_receipt`).
fn overlap_notes(project: &str, earlier: &[(String, i64, i64)]) -> Vec<String> {
    if earlier.iter().any(|(p, _, _)| p == project) {
        vec!["Overlaps an earlier submission for this project; the overlap counts once.".into()]
    } else {
        Vec::new()
    }
}

/// The note about time that an earlier receipt for another project already
/// has. That time counts once, for the earlier receipt.
fn other_project_note(overlap_secs: i64) -> Option<String> {
    (overlap_secs > 0).then(|| {
        format!(
            "{} min overlap an earlier receipt for another project: that time is already counted there, so it is not counted again here.",
            (overlap_secs + 59) / 60
        )
    })
}

/// Everything the server works out about a receipt.
struct Checked {
    review: receipt::Review,
    anchored: usize,
    sealed: usize,
    witnessed_secs: i64,
    verified_secs: i64,
    /// True when the time is held (any hold in `review.flags`).
    held: bool,
    /// Counts for the reviewer card.
    card: receipt::CardFacts,
    /// The stretches of the clock this receipt's credit covers.
    intervals: Vec<(i64, i64)>,
    /// The part of them that counts as verified, after leaving out time an
    /// earlier receipt (any project) already has.
    verified_intervals: Vec<(i64, i64)>,
    /// What a held receipt would count without its holds, before leaving out
    /// other receipts' time. Empty when it is not held.
    held_intervals: Vec<(i64, i64)>,
}

impl Checked {
    /// Hold all of the time, for a reason found in other accounts or projects.
    fn hold(&mut self, flag: String) {
        if !self.review.flags.contains(&flag) {
            self.review.flags.push(flag);
        }
        self.held = true;
        self.verified_secs = 0;
        // Time that is held verifies nothing, so it takes none from others.
        self.verified_intervals.clear();
    }
}

/// The most other receipts (and bytes of them) read to judge a new one. Nobody
/// honest sends this many in a day or two.
const MAX_NEARBY: usize = 200;
const MAX_NEARBY_BYTES: usize = 32 * 1024 * 1024;

/// What else is on file that bears on a new receipt.
#[derive(Default)]
struct Around {
    /// The account's other receipts from around the same time, as stored, and
    /// whether each is held.
    receipts: Vec<(String, bool)>,
    /// There were more than the server reads.
    too_many: bool,
    /// Entries (by number) approved under an account that was deleted.
    paid: HashSet<u64>,
}

impl Around {
    fn load(
        conn: &rusqlite::Connection,
        user: i64,
        r: &Receipt,
        span: Option<(i64, i64)>,
    ) -> rusqlite::Result<Around> {
        let (receipts, too_many) = match span {
            Some((first, last)) => db::receipts_between(
                conn,
                user,
                first.saturating_sub(receipt::NEARBY_SECS),
                last.saturating_add(receipt::NEARBY_SECS),
                MAX_NEARBY,
                MAX_NEARBY_BYTES,
            )?,
            None => (Vec::new(), false),
        };
        Ok(Around {
            receipts,
            too_many,
            paid: db::paid_entries(conn, &r.entries)?,
        })
    }

    /// What the account's other receipts say about `r`. `heads` are the syncs
    /// of the computer `r` came from.
    fn nearby(
        &self,
        r: &Receipt,
        user: i64,
        key: &[u8],
        heads: &[db::SyncHead],
        earlier_verified: &[db::EarlierVerified],
        now: i64,
    ) -> (receipt::Nearby, usize) {
        // Only what counts here. Another project's entries are in this receipt
        // too, as bare links, and must still be judged with it.
        let mut seen: HashSet<String> = receipt::counted_events(r)
            .into_iter()
            .map(|(hash, _)| hash)
            .collect();
        let mut nearby = receipt::Nearby {
            events: Vec::new(),
            verified: intervals::merge(
                earlier_verified
                    .iter()
                    .flat_map(|(_, v)| v.iter().copied())
                    .collect(),
            ),
            typing: Vec::new(),
            active: Vec::new(),
            ai: Vec::new(),
            art: Vec::new(),
            held_elsewhere: Vec::new(),
        };
        let others: Vec<(Receipt, bool)> = self
            .receipts
            .iter()
            .filter_map(|(text, held)| Some((serde_json::from_str(text).ok()?, *held)))
            .collect();
        for (other, held) in &others {
            // Ember looks at the keyboard and mouse of the computer the AI ran on.
            if !held && other.device == r.device {
                nearby.ai.extend(witnessed_ai(other, user, key, heads, now));
            }
        }
        for (other, held) in &others {
            if *held && receipt::other_log(r, other) {
                nearby
                    .held_elsewhere
                    .extend(receipt::credited_intervals(other));
            }
            // Which AI use excuses another computer's time isn't known here.
            let ai: &[i64] = if other.device == r.device {
                &nearby.ai
            } else {
                &[]
            };
            nearby.active.extend(receipt::doubted(other, ai));
            nearby.typing.extend(receipt::typing_only(other));
            nearby.art.extend(receipt::art_time(other));
            for (hash, event) in receipt::counted_events(other) {
                if seen.insert(hash) {
                    nearby.events.push(event);
                }
            }
        }
        let hidden = hidden_own(r, &others);
        (nearby, hidden)
    }
}

/// How many entries `r` hides as another project's that the account's other
/// receipts show to be its own. Ember never leaves those out, so the receipt was
/// changed by hand, for example to take out what a check would have caught.
fn hidden_own(r: &Receipt, others: &[(Receipt, bool)]) -> usize {
    let own: HashSet<&str> = others
        .iter()
        .filter(|(other, _)| other.project == r.project)
        .flat_map(|(other, _)| receipt::shown_own(other))
        .filter(|(_, e)| (r.from..=r.to).contains(&e.ts))
        .map(|(hash, _)| hash)
        .collect();
    r.entries
        .iter()
        .filter(|e| e.event().is_none() && own.contains(e.hash()))
        .count()
}

/// The note when more than this much credit, and over half of it, reached the
/// server [`LATE_SYNC`] or more after it happened.
const LATE_NOTE_SECS: i64 = 30 * 60;
/// Ember syncs every few minutes while you work.
const LATE_SYNC: i64 = 3_600;

/// A log first seen hours after the work can be honest or made up in one go, and
/// only the person can say which.
fn late_note(witnessed: &Receipt, late: &HashSet<u64>, secs: i64) -> Option<String> {
    let mut on_time = witnessed.clone();
    hide(&mut on_time, late);
    let came_late = secs - receipt::recompute(&on_time).credited;
    (came_late > LATE_NOTE_SECS && came_late > secs / 2).then(|| {
        format!(
            "{} min of {} reached the server over an hour after they happened, so it did not see that work as it went on. That happens offline, before signing in, and with tools whose logs Ember reads later. Reviewers can ask which.",
            came_late / 60,
            secs / 60
        )
    })
}

/// Take entries out of a receipt, keeping their links. A move carries no time of
/// its own: the entries it moves are checked one by one. Dropping it would give
/// their time back to the project it left.
fn hide(r: &mut Receipt, seqs: &HashSet<u64>) {
    for e in &mut r.entries {
        if let SegmentEntry::Full(full) = e {
            if seqs.contains(&full.seq) && !full.event.kind.is_move() {
                *e = SegmentEntry::redact_bare(full);
            }
        }
    }
}

/// When `other` shows an AI tool in use, by entries the server saw at the time
/// in a log that checks out. Anything less could be made up afterwards to excuse
/// another receipt.
fn witnessed_ai(
    other: &Receipt,
    user: i64,
    key: &[u8],
    heads: &[db::SyncHead],
    now: i64,
) -> Vec<i64> {
    let (valid, _) = check_seals(key, user, &other.seals);
    let anchors = anchor_flags(&other.entries, heads, &valid, now);
    if !anchors.flags.is_empty() || ember_core::verify_segment(&other.entries).is_err() {
        return Vec::new();
    }
    receipt::ai_times(other)
        .filter(|(seq, _)| !anchors.unwitnessed.contains(seq))
        .map(|(_, ts)| ts)
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn check_receipt(
    r: &Receipt,
    user: i64,
    key: &[u8],
    heads: &[db::SyncHead],
    earlier: &[(String, i64, i64)],
    earlier_verified: &[db::EarlierVerified],
    around: &Around,
    now: i64,
) -> Checked {
    let (nearby, hidden) = around.nearby(r, user, key, heads, earlier_verified, now);
    let mut review = receipt::review_beside(r, &nearby.ai);
    let (valid, mut seal_flags) = check_seals(key, user, &r.seals);
    let mut anchors = anchor_flags(&r.entries, heads, &valid, now);
    let overlap_notes = overlap_notes(&r.project, earlier);

    review.flags.extend(receipt::nearby_holds(r, &nearby));
    if hidden > 0 {
        review.flags.push(format!(
            "{hidden} entries of this project are hidden here, though another receipt shows them: the receipt was changed after it was made."
        ));
    }
    if around.too_many {
        review.flags.push(receipt::TOO_MANY_HOLD.into());
    }
    let paid = around.paid.len();
    if paid > 0 {
        anchors.notes.push(format!(
            "{paid} entries were in a receipt approved under an account that has since been deleted: they are not counted again."
        ));
        anchors.unwitnessed.extend(&around.paid);
    }
    review.flags.extend(anchors.flags);
    review.flags.append(&mut seal_flags);
    // `review.flags` holds the holds and `review.notes` the notes. For a new
    // submission the time is held exactly when `review.flags` is not empty (a
    // broken chain always adds one). Later holds (a copied chain, or
    // `db::flag_submission`) also write to `flags` and zero the time.
    let clean = review.chain_ok && review.flags.is_empty();
    review.notes.extend(anchors.notes);
    review.notes.extend(overlap_notes);

    // Time is counted once across all of an account's receipts and projects.
    // Earlier receipts keep the minutes they already have; this one gets the rest.
    let intervals = receipt::credited_intervals(r);
    let merged = |keep: &dyn Fn(&str) -> bool| {
        let all = earlier_verified
            .iter()
            .filter(|(p, _)| keep(p))
            .flat_map(|(_, v)| v.iter().copied())
            .collect();
        intervals::merge(all)
    };
    let before_all = merged(&|_| true);
    let before_other = merged(&|p| p != r.project);
    review.notes.extend(other_project_note(intervals::overlap(
        &intervals,
        &before_other,
    )));
    if anchors.matched == 0 && valid.is_empty() {
        review
            .notes
            .push("Nothing in this receipt was seen by the server before it was submitted.".into());
    }

    // Verified time comes only from witnessed entries: take the others out of
    // the log (keeping their links) and run the credit rules again.
    let mut witnessed = r.clone();
    hide(&mut witnessed, &anchors.unwitnessed);
    let witnessed_secs = receipt::recompute(&witnessed).credited;
    review
        .notes
        .extend(late_note(&witnessed, &anchors.late, witnessed_secs));
    let seen = receipt::credited_intervals(&witnessed);
    let (verified_intervals, held_intervals) = if clean {
        let fresh = intervals::subtract(&seen, &before_all);
        let cap = r.claimed_secs.min(review.recomputed_secs);
        (intervals::trim_to(&fresh, cap), Vec::new())
    } else {
        (Vec::new(), seen)
    };
    Checked {
        review,
        anchored: anchors.matched,
        sealed: valid.len(),
        witnessed_secs,
        verified_secs: intervals::total(&verified_intervals),
        held: !clean,
        card: receipt::card_facts(r),
        intervals,
        verified_intervals,
        held_intervals,
    }
}

/// Refuse a receipt no client would send, before doing any work on it.
fn refuse_malformed(r: &Receipt) -> Result<(), (StatusCode, String)> {
    let problem = if !(receipt::MIN_VERSION..=receipt::VERSION).contains(&r.version) {
        "unsupported receipt version: update ember and make the receipt again"
    } else if r.project.is_empty() || r.project.len() > 100 || r.from > r.to || r.entries.is_empty()
    {
        "receipt is empty or malformed"
    } else if r.entries.len() > MAX_RECEIPT_ENTRIES {
        // A guard well above any honest receipt: it bounds the work one request can
        // ask for (re-running the credit rules, and the public JSON this receipt is
        // later served as) so a single huge upload can't tie the server up.
        "too many log entries in one receipt: make a receipt for a shorter window"
    } else if r.from < EARLIEST_TS || r.to > now().saturating_add(SLACK) {
        "the receipt's time window must be between 2020 and now"
    } else if r.seals.len() > MAX_SEALS {
        "too many seals"
    } else if r.timelapse.as_ref().is_some_and(|t| !t.is_plausible()) {
        "the receipt's timelapse summary doesn't add up"
    } else if r.read_check.as_ref().is_some_and(|c| !c.is_plausible()) {
        "the receipt's read check doesn't add up"
    } else if r.tries.as_ref().is_some_and(|t| !t.is_plausible()) {
        "the receipt's terminal tries don't add up"
    } else {
        return Ok(());
    };
    Err(err(StatusCode::BAD_REQUEST, problem))
}

/// The account's other receipts that bear on a new one.
struct OnFile {
    /// Receipts whose work overlaps it: project, first and last time.
    earlier: Vec<(String, i64, i64)>,
    /// The time already verified, per receipt.
    verified: Vec<db::EarlierVerified>,
    around: Around,
}

impl OnFile {
    fn load(conn: &rusqlite::Connection, user: i64, r: &Receipt) -> rusqlite::Result<OnFile> {
        let span = r.event_span();
        Ok(OnFile {
            earlier: match span {
                Some((first, last)) => db::overlapping(conn, user, first, last)?,
                None => Vec::new(),
            },
            verified: db::verified_intervals(conn, user)?,
            around: Around::load(conn, user, r, span)?,
        })
    }

    fn check(
        &self,
        r: &Receipt,
        user: i64,
        key: &[u8],
        heads: &[db::SyncHead],
        now: i64,
    ) -> Checked {
        check_receipt(
            r,
            user,
            key,
            heads,
            &self.earlier,
            &self.verified,
            &self.around,
            now,
        )
    }
}

/// One chain, one account. If another account already presented any entry
/// of this chain (in a receipt or as a synced head), one of them is a copy.
/// The account whose sync first covered the log owns it: only the other one
/// is flagged and zeroed. Copying someone's public receipt can't hurt them.
/// With no synced owner (two forgeries), both are flagged.
fn hold_copies(
    conn: &rusqlite::Connection,
    user: i64,
    r: &Receipt,
    heads: &[db::SyncHead],
    hashes: &[String],
    checked: &mut Checked,
) -> rusqlite::Result<()> {
    let clashes = db::claim_conflicts(conn, user, hashes)?;
    let mine = first_cover(conn, user, heads, &r.entries);
    let mut others: Vec<i64> = clashes.iter().map(|c| c.0).collect();
    others.dedup();
    for other in others {
        let heads = db::sync_heads(conn, other)?;
        let who = owner(mine, first_cover(conn, other, &heads, &r.entries));
        let flag = if who == Owner::Neither {
            SHARED_CHAIN_FLAG
        } else {
            COPIED_CHAIN_FLAG
        };
        if who != Owner::Me {
            checked.hold(flag.into());
        }
        if who != Owner::Them {
            for (_, submission) in clashes
                .iter()
                .filter(|(u, sub)| *u == other && !sub.is_empty())
            {
                db::flag_submission(conn, submission, flag)?;
            }
        }
    }
    Ok(())
}

/// Time can't be submitted for one project and then again, moved, for
/// another. `ember move` refuses to; this catches a client that doesn't.
fn hold_moved_twice(
    conn: &rusqlite::Connection,
    user: i64,
    r: &Receipt,
    checked: &mut Checked,
) -> rusqlite::Result<()> {
    let sources: Vec<String> = receipt::moves(r)
        .into_iter()
        .filter_map(|m| m.from)
        .collect();
    if sources.is_empty() {
        return Ok(());
    }
    let before = db::submitted_elsewhere(conn, user, &r.project, &sources)?;
    let again = intervals::overlap(&receipt::moved_in_intervals(r), &before);
    if again > 0 {
        checked.hold(format!(
            "{} min of the time moved here from another project was already submitted on an earlier receipt.",
            (again + 59) / 60
        ));
    }
    Ok(())
}

async fn submit(
    State(s): State<AppState>,
    headers: HeaderMap,
    Json(r): Json<Receipt>,
) -> ApiResult {
    let token = bearer(&headers).ok_or(err(StatusCode::UNAUTHORIZED, "missing token"))?;
    refuse_malformed(&r)?;
    let receipt_text = serde_json::to_string(&r).map_err(internal)?;
    let (user, heads, on_file) = {
        let conn = db::lock(&s.conn);
        let (user, _) = writer(&conn, token)?;
        // Same rule as sync: the server only vouches for time it could have
        // seen arrive, so a window can't start before the account existed
        // (less one day of slack).
        let created = db::user_created_at(&conn, user).map_err(internal)?;
        if r.from < created - 86_400 {
            let most = (now() - created) / 3_600 + 24;
            return Err(err(
                StatusCode::BAD_REQUEST,
                format!("the receipt's window starts more than a day before this account existed. The longest one you can send now is `--hours {most}`"),
            ));
        }
        let device = device_name(Some(&r.device))?;
        s.charge_storage(user, receipt_text.len())?;
        let heads = db::sync_heads_for(&conn, user, &device).map_err(internal)?;
        let on_file = OnFile::load(&conn, user, &r).map_err(internal)?;
        (user, Arc::new(heads), Arc::new(on_file))
    };
    // The server never trusts the client's own review: it re-runs it, without
    // holding the database, so a big receipt can't stall everyone else.
    let r = Arc::new(r);
    // Blue-team analysis: scores each hour and compares against earlier
    // submissions. Hints for a reviewer; it never changes credit.
    let prior_rows = crate::blue::recent_receipts(&s)?;
    let analysis = crate::blue::analyze_blocking(Arc::clone(&r), prior_rows, user, now()).await?;
    let at = now();
    let mut checked = {
        let (r, key) = (Arc::clone(&r), Arc::clone(&s.seal_key));
        let (heads, on_file) = (Arc::clone(&heads), Arc::clone(&on_file));
        tokio::task::spawn_blocking(move || on_file.check(&r, user, &key, &heads, at))
            .await
            .map_err(internal)?
    };
    let id = random_hex(16)?;

    // The lock is held from here to the save, so nothing else can slip in.
    let conn = db::lock(&s.conn);
    // The account may have been deleted, suspended or signed out meanwhile.
    let (user, username) = writer(&conn, token)?;
    // All of it is saved, or none of it.
    let tx = conn.unchecked_transaction().map_err(internal)?;
    // Another receipt from this account may have been saved while this one was
    // checked without the lock. Its verified time would then be counted twice,
    // so check again against what is saved now.
    if db::verified_intervals(&tx, user).map_err(internal)? != on_file.verified {
        let on_file = OnFile::load(&tx, user, &r).map_err(internal)?;
        checked = on_file.check(&r, user, &s.seal_key, &heads, at);
    }
    let hashes: Vec<String> = r.entries.iter().map(|e| e.hash().to_string()).collect();
    hold_copies(&tx, user, &r, &heads, &hashes, &mut checked).map_err(internal)?;
    hold_moved_twice(&tx, user, &r, &mut checked).map_err(internal)?;
    db::record_claims(&tx, user, &id, &hashes).map_err(internal)?;

    let review = json!({
        "review": checked.review,
        "held": checked.held,
        "anchored_heads": checked.anchored,
        "sealed": checked.sealed,
        "witnessed_secs": checked.witnessed_secs,
        "card": checked.card,
        "analysis": analysis,
    });
    let (first_ts, last_ts) = r.event_span().unwrap_or_default();
    let new = db::NewSubmission {
        id: &id,
        user,
        project: &r.project,
        claimed_secs: r.claimed_secs,
        receipt: &receipt_text,
        review: &review.to_string(),
        from: r.from,
        to: r.to,
        verified_secs: checked.verified_secs,
        first_ts,
        last_ts,
        intervals: Some(&checked.intervals),
        verified_intervals: Some(&checked.verified_intervals),
    };
    db::save_submission(&tx, &new, now()).map_err(internal)?;
    if checked.held {
        crate::release::remember(&tx, &id, &checked.held_intervals).map_err(internal)?;
    }
    tx.commit().map_err(internal)?;
    crate::blue::audit_submission(&conn, &id, &analysis, r.claimed_secs, checked.verified_secs);
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "id": id,
            "url": format!("/s/{id}"),
            "username": username,
            "review": checked.review,
            "held": checked.held,
            "anchored_heads": checked.anchored,
            "sealed": checked.sealed,
            "witnessed_secs": checked.witnessed_secs,
            "verified_secs": checked.verified_secs,
        })),
    )
        .into_response())
}

#[cfg(test)]
#[path = "submit_tests.rs"]
mod tests;
