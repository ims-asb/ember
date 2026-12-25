// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! The reviewer card: the facts a receipt already holds, as labels and
//! numbers, plus text a reviewer can paste. It says what was checked and who
//! reported what. It never decides anything.
//!
//! The card is shown at the top of the receipt page (`/s/<id>`) and, folded,
//! on the program reviewer page. Both use these functions, so they match.

use rusqlite::Connection;
use serde_json::Value;

use crate::api::{escape, holds_and_notes_html, hours, review_list, PRIVATE_NAME};
use crate::db;

/// The server's own source, written once (see `api::SOURCE_FOOTER`).
#[macro_export]
macro_rules! source_url {
    () => {
        "https://github.com/ims-asb/ember"
    };
}

/// The Airtable field the paste text is for, as a program's own YSWS base
/// names it, where reviewers work. Hack Club's sync jobs copy it into the
/// Unified YSWS DB as "Override Hours Spent Justification" (checked in
/// hackclub/stardance, summer-of-making, flavortown and forge on 2026-12-09).
pub const JUSTIFICATION_FIELD: &str = "Optional - Override Hours Spent Justification";

/// The field the hours go in, as a decimal.
pub const HOURS_FIELD: &str = "Optional - Override Hours Spent";

/// How many actions the rhythm check needs (it looks at 20 gaps).
const RHYTHM_NEEDS: usize = 21;

/// Everything the card is made from.
pub struct Input<'a> {
    pub id: &'a str,
    /// The project's real name. Shown only when not private.
    pub project: &'a str,
    pub private: bool,
    pub from: i64,
    pub to: i64,
    /// The whole stored review: `review`, `held`, `anchored_heads`, `sealed`,
    /// `witnessed_secs` and (for new submissions) `card`.
    pub stored: &'a Value,
    /// The column, not the stored review: `db::flag_submission` zeroes it later.
    pub verified_secs: i64,
    /// The linked repository, if any. Never shown for a private project.
    pub repo: Option<&'a str>,
    /// This server's address, or empty when it is not set.
    pub public_url: &'a str,
}

/// Load what the card needs for one submission.
pub fn load(conn: &Connection, id: &str) -> rusqlite::Result<Option<Loaded>> {
    let Some(sub) = db::submission(conn, id)? else {
        return Ok(None);
    };
    let private = db::is_private(conn, sub.user, &sub.project)?;
    let repo = if private {
        None
    } else {
        db::repo_for(conn, sub.user, &sub.project)?
    };
    let stored = serde_json::from_str(&sub.review).unwrap_or_default();
    Ok(Some(Loaded {
        id: id.to_string(),
        sub,
        private,
        repo,
        stored,
    }))
}

/// A submission loaded for its card.
pub struct Loaded {
    pub id: String,
    pub sub: db::Submission,
    pub private: bool,
    pub repo: Option<String>,
    pub stored: Value,
}

impl Loaded {
    pub fn input<'a>(&'a self, public_url: &'a str) -> Input<'a> {
        Input {
            id: &self.id,
            project: &self.sub.project,
            private: self.private,
            from: self.sub.win_from,
            to: self.sub.win_to,
            stored: &self.stored,
            verified_secs: self.sub.verified_secs,
            repo: self.repo.as_deref(),
            public_url,
        }
    }
}

/// The stored card facts as they may be shown: a private project's commit
/// sizes are left out. `Null` for a review stored before cards existed.
pub fn public_card(stored: &Value, private: bool) -> Value {
    let mut card = stored["card"].clone();
    if private {
        if let Some(c) = card.as_object_mut() {
            c.remove("commit_sizes");
        }
    }
    card
}

/// Hours and minutes, then hours with two decimals: `6h 40m (6.67 h)`.
pub fn both(secs: i64) -> String {
    format!("{} ({:.2} h)", hours(secs), secs as f64 / 3_600.0)
}

fn dec(secs: i64) -> String {
    format!("{:.2} h", secs as f64 / 3_600.0)
}

impl Input<'_> {
    fn held(&self) -> bool {
        db::review_held(self.stored)
    }

    fn released_at(&self) -> Option<i64> {
        crate::release::released_at(self.stored)
    }

    /// Its holds, when a reviewer of the program looking at it released them.
    fn released_holds(&self) -> Vec<&str> {
        match self.released_at() {
            Some(_) => review_list(self.review(), "flags"),
            None => Vec::new(),
        }
    }

    fn review(&self) -> &Value {
        &self.stored["review"]
    }

    fn n(&self, key: &str) -> i64 {
        self.review()[key].as_i64().unwrap_or(0)
    }

    fn top(&self, key: &str) -> i64 {
        self.stored[key].as_i64().unwrap_or(0)
    }

    fn card(&self) -> Option<&Value> {
        Some(&self.stored["card"]).filter(|c| c.is_object())
    }

    fn label(&self) -> &str {
        if self.private {
            PRIVATE_NAME
        } else {
            self.project
        }
    }

    fn chain(&self) -> &'static str {
        if self.review()["chain_ok"].as_bool() == Some(true) {
            "intact"
        } else {
            "broken"
        }
    }

    fn matches(&self) -> String {
        match self.top("anchored_heads") {
            0 => "none".into(),
            n => n.to_string(),
        }
    }
}

/// The card's rows, as (label, value). Labels and facts only.
pub fn rows(i: &Input) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut row = |k: &str, v: String| out.push((k.to_string(), v));
    let held = i.held();
    let released = i.released_at().is_some();
    let hold_word = if released { "hold released" } else { "held" };
    let recomputed = i.n("recomputed_secs");
    let commits = i.n("commits");
    let card = i.card();
    let c = |k: &str| card.and_then(|c| c[k].as_u64()).unwrap_or(0);

    row("Claimed", both(i.n("claimed_secs")));
    row(
        "Verified",
        if held || released {
            format!("{}, {hold_word}", both(i.verified_secs))
        } else {
            both(i.verified_secs)
        },
    );
    row("Log supports", both(recomputed));
    row(
        "AI ran alone",
        format!("{} (not counted)", both(i.n("agent_alone_secs"))),
    );
    row("Log chain", i.chain().into());
    row("Matches earlier syncs (same computer)", i.matches());
    row("Sealed checkpoints", i.top("sealed").to_string());
    row(
        "Seen by the server within 6 h",
        both(i.top("witnessed_secs")),
    );
    if let Some(card) = card {
        let actions = c("human_events") as usize;
        let rhythm = if card["rhythm_found"].as_bool() == Some(true) {
            format!("found ({hold_word})")
        } else if card["rhythm_checked"].as_bool() == Some(true) {
            format!("none found ({actions} actions)")
        } else {
            format!("not checked ({actions} actions, needs {RHYTHM_NEEDS})")
        };
        row("Scripted rhythm", rhythm);
        row(
            "Non-interactive prompts (marked by the submitter's computer)",
            format!("{} of {}", c("headless_prompts"), c("prompts")),
        );
    }
    row(
        "Prompts",
        format!("{} ({} generic)", i.n("prompts"), i.n("generic_prompts")),
    );
    if card.is_some() {
        row("Days with activity (UTC)", c("days").to_string());
        row(
            "Actions logged",
            format!(
                "{} ({} prompts, {} hand edits, {} test runs, {} commit events)",
                c("human_events"),
                c("prompts"),
                c("hand_edits"),
                c("test_runs"),
                c("commit_events")
            ),
        );
        if c("active_secs") > 0 {
            row(
                "Counted only because the keyboard or mouse was in use",
                format!(
                    "{}, {} of it with no edit, test or commit within 30 minutes",
                    hours(c("active_secs") as i64),
                    hours(c("active_unbacked_secs") as i64)
                ),
            );
        }
        if c("art_secs") > 0 {
            row(
                "In art apps, counted from keyboard and mouse use alone",
                hours(c("art_secs") as i64),
            );
        }
        if c("phone_prompts") > 0 {
            row(
                "From phone, through Claude Code's Remote Control (marked by the submitter's computer)",
                format!(
                    "{}, {} prompts",
                    hours(c("phone_secs") as i64),
                    c("phone_prompts")
                ),
            );
        }
        row(
            "Test runs with a duration or changed files (from the submitter's computer)",
            format!("{} of {}", c("test_runs_with_evidence"), c("test_runs")),
        );
    }
    row(
        "Commits (reported by the submitter, not checked)",
        commits.to_string(),
    );
    if commits > 0 {
        row("Log-supported time per commit", hours(recomputed / commits));
    }
    if let Some(card) = card {
        if !i.private {
            let sizes = &card["commit_sizes"];
            row(
                "Commit sizes (from the submitter's git)",
                if sizes.is_object() {
                    let s = |k: &str| sizes[k].as_u64().unwrap_or(0);
                    format!(
                        "{} of {commits} commits, +{} / -{} lines, {} files",
                        s("commits"),
                        s("added"),
                        s("removed"),
                        s("files")
                    )
                } else {
                    "none reported".into()
                },
            );
        }
        row(
            "Edit vs commit size check",
            match card["commit_check"].as_str() {
                Some("hold") => hold_word.into(),
                Some("note") => "note: many hours, few committed lines".into(),
                Some(_) => "no hold".into(),
                None => "not checked (no commit sizes)".into(),
            },
        );
    }
    if let (Some(repo), false) = (i.repo, i.private) {
        row("Repo", repo.into());
    }
    if held {
        row("Paste text", "none (held)".into());
    } else if card.is_some() && i.public_url.is_empty() {
        row("Server address", "not set".into());
    }
    out
}

/// A program's approval of more than the verified time, with its reason. The
/// reason was written for the program, so it never goes on a public page.
struct Override<'a> {
    approved_secs: i64,
    reason: &'a str,
    at: i64,
}

/// The text a reviewer can paste into the Unified YSWS DB. None when the time
/// is held, or for a review stored before cards existed.
pub fn paste_text(i: &Input) -> Option<String> {
    text(i, None)
}

/// The paste text for one program, given its latest decision on the receipt
/// (`Null` for none). None for a rejected receipt. A held receipt the program
/// approved anyway, with a reason, gets a text that says both.
pub fn program_text(i: &Input, decision: &Value) -> Option<String> {
    if decision["decision"] == "rejected" {
        return None;
    }
    let over = decision["override_reason"]
        .as_str()
        .filter(|_| decision["decision"] == "approved")
        .map(|reason| Override {
            approved_secs: decision["approved_secs"].as_i64().unwrap_or(0),
            reason,
            at: decision["at"].as_i64().unwrap_or(0),
        });
    text(i, over)
}

fn text(i: &Input, over: Option<Override>) -> Option<String> {
    if i.card().is_none() || (i.held() && over.is_none()) {
        return None;
    }
    let repo = source_url!().trim_start_matches("https://");
    let notes = review_list(i.review(), "notes");
    // Each released hold is spelled out, so the reader can judge it too.
    let mut checks = match (i.released_at(), i.released_holds()) {
        (Some(at), holds) if !holds.is_empty() => {
            let word = if holds.len() == 1 { "hold" } else { "holds" };
            let mut s = format!(
                "{} {word}, released by a reviewer of this program on {} (UTC):",
                holds.len(),
                ember_core::utc_date(at)
            );
            for h in holds {
                s.push_str("\n- ");
                s.push_str(h);
            }
            s.push('\n');
            s
        }
        _ if i.held() => {
            let holds = review_list(i.review(), "flags");
            let word = if holds.len() == 1 { "hold" } else { "holds" };
            let mut s = format!("held by Ember, {} {word} not released:", holds.len());
            for h in holds {
                s.push_str("\n- ");
                s.push_str(h);
            }
            s.push('\n');
            s
        }
        _ => "no holds; ".to_string(),
    };
    if notes.is_empty() {
        checks.push_str("no notes.");
    } else {
        let word = if notes.len() == 1 { "note" } else { "notes" };
        checks.push_str(&format!("{} {word}:", notes.len()));
        for n in &notes {
            checks.push_str("\n- ");
            checks.push_str(n);
        }
    }
    if let Some(o) = over {
        let how = if i.held() {
            "although Ember held it"
        } else {
            "more than the verified time"
        };
        checks.push_str(&format!(
            "\nApproved by a reviewer of this program on {} (UTC): {}, {how}.\nReason: {}",
            ember_core::utc_date(o.at),
            dec(o.approved_secs),
            o.reason
        ));
    }
    let link = if i.public_url.is_empty() {
        format!("Receipt id: {}", i.id)
    } else {
        format!("Receipt: {}/s/{}", i.public_url, i.id)
    };
    Some(format!(
        "Alternate tracking method: Ember, an open-source tracker ({repo}).\n\
         Project: {}. Window (UTC): {} to {}.\n\
         Verified: {}. Log supports: {}. AI alone (not counted): {}.\n\
         Prompts: {} ({} generic). Commits reported by the submitter: {}.\n\
         Server checks: log chain {}; matches earlier syncs (same computer): {}; {checks}\n\
         {link}",
        i.label(),
        ember_core::utc_date(i.from),
        ember_core::utc_date(i.to),
        dec(i.verified_secs),
        dec(i.n("recomputed_secs")),
        dec(i.n("agent_alone_secs")),
        i.n("prompts"),
        i.n("generic_prompts"),
        i.n("commits"),
        i.chain(),
        i.matches(),
    ))
}

/// The rows as a `<dl>`.
pub fn rows_html(rows: &[(String, String)]) -> String {
    let items: String = rows
        .iter()
        .map(|(k, v)| format!("<dt>{}</dt><dd>{}</dd>", escape(k), escape(v)))
        .collect();
    format!("<dl>{items}</dl>")
}

/// The paste text in a read-only box, or nothing.
pub fn paste_html(i: &Input) -> String {
    box_html(i, paste_text(i))
}

fn box_html(i: &Input, text: Option<String>) -> String {
    match text {
        Some(text) => {
            let eid = escape(i.id);
            format!(
                "<p><label for=paste-{eid}>{}</label></p>\
                 <textarea id=paste-{eid} readonly rows=8>{}</textarea>",
                escape(JUSTIFICATION_FIELD),
                escape(&text)
            )
        }
        None => String::new(),
    }
}

/// The whole card for the receipt page: holds and notes, the facts, the paste
/// text, and what a receipt cannot prove.
pub fn card_html(i: &Input) -> String {
    format!(
        "<h2>For the reviewer</h2>{}{}{}\
         <h3>What a receipt cannot prove</h3>\
         <p>It proves the log was not changed after the fact and that the hours \
         follow the rules. It cannot prove the person was at the keyboard or that \
         they wrote the prompts themselves.</p>",
        holds_and_notes_html(i.review()),
        rows_html(&rows(i)),
        paste_html(i),
    )
}

/// The card folded, for the program reviewer page (held and notes are shown
/// above it there). `decision` is that program's latest, or `Null`.
pub fn details_html(i: &Input, decision: &Value) -> String {
    let text = program_text(i, decision);
    let mut rows = rows(i);
    if text.is_some() {
        rows.retain(|(k, v)| !(k == "Paste text" && v == "none (held)"));
    }
    format!(
        "<details><summary>Reviewer card</summary>{}{}</details>",
        rows_html(&rows),
        box_html(i, text)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ID: &str = "0123456789abcdef0123456789abcdef";
    const FROM: i64 = 1_796_342_400; // 2026-12-04
    const TO: i64 = FROM + 3 * 86_400; // 2026-12-07

    fn stored(held: bool, flags: &[&str], notes: &[&str]) -> Value {
        json!({
            "review": {
                "chain_ok": true, "recomputed_secs": 24_000, "claimed_secs": 24_100,
                "inferred_secs": 0, "agent_alone_secs": 39_900, "prompts": 131,
                "generic_prompts": 9, "commits": 14, "events": 600,
                "flags": flags, "notes": notes,
            },
            "held": held,
            "anchored_heads": 12,
            "sealed": 3,
            "witnessed_secs": 22_800,
            "card": {
                "human_events": 412, "prompts": 131, "hand_edits": 210, "test_runs": 40,
                "test_runs_with_evidence": 30, "commit_events": 31, "days": 5,
                "headless_prompts": 3, "rhythm_checked": true, "rhythm_found": false,
                "commit_sizes": {"commits": 12, "added": 812, "removed": 120, "files": 23},
                "commit_check": "no_hold",
            },
        })
    }

    fn input<'a>(stored: &'a Value, verified: i64, url: &'a str) -> Input<'a> {
        Input {
            id: ID,
            project: "my-game",
            private: false,
            from: FROM,
            to: TO,
            stored,
            verified_secs: verified,
            repo: Some("https://github.com/ada/my-game"),
            public_url: url,
        }
    }

    fn get<'a>(rows: &'a [(String, String)], k: &str) -> Option<&'a str> {
        rows.iter().find(|(a, _)| a == k).map(|(_, v)| v.as_str())
    }

    fn assert_no_verdicts(text: &str) {
        let lower = text.to_lowercase();
        for w in [
            "not fraud",
            "approved",
            "safe",
            "clean",
            "trusted",
            "verified human",
        ] {
            assert!(!lower.contains(w), "{w} in {text}");
        }
    }

    #[test]
    fn rows_equal_their_sources() {
        let s = stored(false, &[], &[]);
        let i = input(&s, 23_400, "https://ember.example");
        let rows = rows(&i);
        assert_eq!(get(&rows, "Claimed"), Some("6h 41m (6.69 h)"));
        assert_eq!(get(&rows, "Verified"), Some("6h 30m (6.50 h)"));
        assert_eq!(get(&rows, "Log supports"), Some("6h 40m (6.67 h)"));
        assert_eq!(
            get(&rows, "AI ran alone"),
            Some("11h 05m (11.08 h) (not counted)")
        );
        assert_eq!(get(&rows, "Log chain"), Some("intact"));
        assert_eq!(
            get(&rows, "Matches earlier syncs (same computer)"),
            Some("12")
        );
        assert_eq!(get(&rows, "Sealed checkpoints"), Some("3"));
        assert_eq!(
            get(&rows, "Seen by the server within 6 h"),
            Some("6h 20m (6.33 h)")
        );
        assert_eq!(
            get(&rows, "Scripted rhythm"),
            Some("none found (412 actions)")
        );
        assert_eq!(
            get(
                &rows,
                "Non-interactive prompts (marked by the submitter's computer)"
            ),
            Some("3 of 131")
        );
        assert_eq!(get(&rows, "Prompts"), Some("131 (9 generic)"));
        assert_eq!(get(&rows, "Days with activity (UTC)"), Some("5"));
        assert_eq!(
            get(&rows, "Actions logged"),
            Some("412 (131 prompts, 210 hand edits, 40 test runs, 31 commit events)")
        );
        assert_eq!(
            get(
                &rows,
                "Test runs with a duration or changed files (from the submitter's computer)"
            ),
            Some("30 of 40")
        );
        assert_eq!(
            get(&rows, "Commits (reported by the submitter, not checked)"),
            Some("14")
        );
        assert_eq!(get(&rows, "Log-supported time per commit"), Some("28m"));
        assert_eq!(
            get(&rows, "Commit sizes (from the submitter's git)"),
            Some("12 of 14 commits, +812 / -120 lines, 23 files")
        );
        assert_eq!(get(&rows, "Edit vs commit size check"), Some("no hold"));
        assert_eq!(get(&rows, "Repo"), Some("https://github.com/ada/my-game"));
        assert_eq!(get(&rows, "Paste text"), None);
        assert_eq!(get(&rows, "Server address"), None);
        let paste = paste_text(&i).unwrap();
        assert_eq!(
            paste,
            "Alternate tracking method: Ember, an open-source tracker (github.com/ims-asb/ember).\n\
             Project: my-game. Window (UTC): 2026-12-04 to 2026-12-07.\n\
             Verified: 6.50 h. Log supports: 6.67 h. AI alone (not counted): 11.08 h.\n\
             Prompts: 131 (9 generic). Commits reported by the submitter: 14.\n\
             Server checks: log chain intact; matches earlier syncs (same computer): 12; no holds; no notes.\n\
             Receipt: https://ember.example/s/0123456789abcdef0123456789abcdef"
        );
        let html = card_html(&i);
        assert!(html.contains("<p class=ok>No holds. No notes.</p>"));
        assert!(html.contains("<textarea"));
        assert!(html.contains("Optional - Override Hours Spent Justification"));
        assert!(html.contains("What a receipt cannot prove"));
        assert_no_verdicts(&html);
        assert_no_verdicts(&paste);
        assert_no_verdicts(&public_card(&s, false).to_string());
    }

    #[test]
    fn a_held_receipt_has_no_paste_text() {
        let s = stored(
            true,
            &["Activity is unusually regular. Held out of verified time."],
            &[],
        );
        let i = input(&s, 0, "https://ember.example");
        let rows = rows(&i);
        assert_eq!(get(&rows, "Verified"), Some("0m (0.00 h), held"));
        assert_eq!(get(&rows, "Paste text"), Some("none (held)"));
        assert!(paste_text(&i).is_none());
        let html = card_html(&i);
        assert!(!html.contains("<textarea"));
        let held = html.find("<strong>Held</strong>").unwrap();
        assert!(held < html.find("<dl>").unwrap(), "holds come first");
        assert_no_verdicts(&html);
    }

    #[test]
    fn notes_go_into_the_paste_text_in_full() {
        let note = "Overlaps an earlier submission for this project; the overlap counts once.";
        let s = stored(false, &[], &[note]);
        let i = input(&s, 100, "https://ember.example");
        let paste = paste_text(&i).unwrap();
        assert!(
            paste.contains(&format!("no holds; 1 note:\n- {note}\nReceipt:")),
            "{paste}"
        );
        let two = stored(false, &[], &[note, "No hand edits logged."]);
        let paste = paste_text(&input(&two, 100, "")).unwrap();
        assert!(paste.contains("no holds; 2 notes:\n- "), "{paste}");
    }

    #[test]
    fn with_no_server_address_the_paste_text_has_the_id() {
        let s = stored(false, &[], &[]);
        let i = input(&s, 100, "");
        let paste = paste_text(&i).unwrap();
        assert!(paste.ends_with(&format!("Receipt id: {ID}")), "{paste}");
        assert!(paste.contains("(UTC)") && paste.contains("2026-12-04"));
        assert_eq!(get(&rows(&i), "Server address"), Some("not set"));
    }

    #[test]
    fn checks_that_did_not_run_say_not_checked() {
        let mut s = stored(false, &[], &[]);
        s["card"]["human_events"] = json!(14);
        s["card"]["rhythm_checked"] = json!(false);
        s["card"].as_object_mut().unwrap().remove("commit_sizes");
        s["card"].as_object_mut().unwrap().remove("commit_check");
        let rows = rows(&input(&s, 100, ""));
        assert_eq!(
            get(&rows, "Scripted rhythm"),
            Some("not checked (14 actions, needs 21)")
        );
        assert_eq!(
            get(&rows, "Commit sizes (from the submitter's git)"),
            Some("none reported")
        );
        assert_eq!(
            get(&rows, "Edit vs commit size check"),
            Some("not checked (no commit sizes)")
        );
        assert!(!rows.iter().any(|(_, v)| v.contains("none found")));
    }

    #[test]
    fn a_private_receipt_shows_counts_only() {
        let s = stored(false, &[], &[]);
        let mut i = input(&s, 100, "https://ember.example");
        i.private = true;
        let rows = rows(&i);
        assert_eq!(get(&rows, "Repo"), None);
        assert_eq!(get(&rows, "Commit sizes (from the submitter's git)"), None);
        let html = card_html(&i);
        assert!(!html.contains("my-game") && !html.contains("812"), "{html}");
        assert!(paste_text(&i)
            .unwrap()
            .contains("Project: Private project."));
        assert!(public_card(&s, true).get("commit_sizes").is_none());
        assert!(public_card(&s, false).get("commit_sizes").is_some());
    }

    #[test]
    fn markup_is_escaped_in_rows_and_the_paste_box() {
        let s = stored(false, &[], &["<b>note</b>"]);
        let mut i = input(&s, 100, "");
        i.project = "<b>game</b>";
        i.repo = Some("https://x/<b>");
        let html = card_html(&i);
        assert!(!html.contains("<b>"), "{html}");
        assert!(html.contains("Project: &lt;b&gt;game&lt;/b&gt;."));
        assert!(html.contains("&lt;b&gt;note&lt;/b&gt;"));
    }

    #[test]
    fn a_review_with_no_card_still_renders_without_paste_text() {
        let s = json!({"review": {"recomputed_secs": 60, "flags": [], "notes": ["n"]}});
        let i = input(&s, 60, "");
        let html = card_html(&i);
        assert!(html.contains("<p class=ok>No holds.</p>"));
        assert!(!html.contains("<textarea"));
        assert!(paste_text(&i).is_none());
        assert_eq!(get(&rows(&i), "Scripted rhythm"), None);
        assert_eq!(public_card(&s, false), Value::Null);
    }

    #[test]
    fn a_receipt_held_later_shows_as_held() {
        let conn = db::open(":memory:").unwrap();
        conn.execute(
            "INSERT INTO users (username, token_hash, created_at) VALUES ('ada', 'h', 0)",
            [],
        )
        .unwrap();
        let user = conn.last_insert_rowid();
        let review = stored(false, &[], &[]).to_string();
        db::save_submission(
            &conn,
            &db::NewSubmission {
                id: ID,
                user,
                project: "my-game",
                claimed_secs: 24_100,
                receipt: "{}",
                review: &review,
                from: FROM,
                to: TO,
                verified_secs: 23_400,
                first_ts: FROM,
                last_ts: TO,
                intervals: None,
                verified_intervals: None,
            },
            FROM,
        )
        .unwrap();
        let loaded = load(&conn, ID).unwrap().unwrap();
        assert!(paste_text(&loaded.input("")).is_some());
        db::flag_submission(&conn, ID, "Another account synced this same log first.").unwrap();
        let loaded = load(&conn, ID).unwrap().unwrap();
        let i = loaded.input("");
        assert!(paste_text(&i).is_none());
        let rows = rows(&i);
        assert_eq!(get(&rows, "Verified"), Some("0m (0.00 h), held"));
        assert_eq!(get(&rows, "Paste text"), Some("none (held)"));
    }
}
