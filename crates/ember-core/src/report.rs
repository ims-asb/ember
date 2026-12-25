//! The reviewer report: what the analyzer found, in plain language.
//!
//! Written for a program reviewer who has a few minutes per submission and no
//! wish to read JSON. It leads with a verdict, explains each flag in a sentence,
//! shows hour by hour where the odd activity is, and says what to check next.
//!
//! Privacy: the report is built only from a receipt (already cut down to one
//! project) and the analysis. Other projects appear only as a count of hidden
//! entries. Earlier submissions are named by id, never by project or user.

use crate::analyze::{Analysis, Finding, Severity, Verdict};
use crate::day::utc_date;
use crate::receipt::{Receipt, Review};

fn hm(secs: i64) -> String {
    let (h, m) = (secs / 3600, (secs % 3600) / 60);
    if h > 0 {
        format!("{h} h {m:02} min")
    } else {
        format!("{m} min")
    }
}

fn clock(ts: i64) -> String {
    let day = ts.rem_euclid(86_400);
    format!("{} {:02}:00 UTC", utc_date(ts), day / 3600)
}

fn headline(v: Verdict) -> &'static str {
    match v {
        Verdict::Clean => "Nothing stood out",
        Verdict::LookCloser => "Look closer before accepting",
        Verdict::Suspicious => "Hold these hours until a person has checked",
    }
}

fn mark(s: Severity) -> &'static str {
    match s {
        Severity::Note => "note",
        Severity::Warn => "WARN",
        Severity::High => "HIGH",
    }
}

fn what_next(code: &str) -> Option<&'static str> {
    Some(match code {
        "regular_timing" | "burst" | "rapid_prompts" | "repeated_prompts" => {
            "Ask for a screen recording of one of these hours, or compare with the person's other days."
        }
        "impossible_day" | "no_sleep" => "Ask what the person was doing that day. Hold the whole day.",
        "claim_exceeds_window" => "The claim is bigger than the window it covers. Reject the extra time.",
        "replayed_hour" | "copied_hour" | "copied_entries" => {
            "Compare with the other submission named above. Copied activity should never be paid."
        }
        "double_booked" => "Open both submissions and check the overlapping hours; only one can be paid.",
        "mostly_inferred" | "no_breaks" | "very_long_day" | "commit_cadence" => {
            "Ask for a screen recording of one of these hours."
        }
        "overlaps_own_submission" => "Check the earlier submission so the same hours are not paid twice.",
        "commit_events_without_commits" | "commits_without_activity" | "commit_batch"
        | "repeated_commit_subject" | "no_commit_nearby" => {
            "Open the repository and look at the commits in this window."
        }
        "backdated_entries" | "future_entries" => {
            "Ask whether the computer's clock was changed or old history was imported."
        }
        _ => return None,
    })
}

/// Render the report as Markdown. Safe to show as plain text too.
pub fn render(r: &Receipt, review: &Review, a: &Analysis) -> String {
    let mut o = String::new();
    o.push_str(&format!("# Review report: {}\n\n", r.project));
    o.push_str(&format!(
        "**{}.** Suspicion score {} out of 100.\n\n",
        headline(a.verdict),
        a.score
    ));
    o.push_str(&format!(
        "Claimed {}. The credit rules support {}. Log chain: {}.\n\n",
        hm(r.claimed_secs),
        hm(review.recomputed_secs),
        if review.chain_ok { "intact" } else { "BROKEN" }
    ));
    if a.hidden_entries > 0 {
        o.push_str(&format!(
            "{} log entries from the person's other work are hidden. They are \
             counted so the chain checks out, but nothing about them is shown.\n\n",
            a.hidden_entries
        ));
    }

    let mut all: Vec<&Finding> = a.receipt_findings.iter().collect();
    all.extend(a.hours.iter().flat_map(|h| h.findings.iter()));
    if all.is_empty() && review.flags.is_empty() {
        o.push_str("No flags. The timing, the commits and the days all look like normal work.\n");
        return o;
    }

    if !review.flags.is_empty() {
        o.push_str("## Flags from the credit check\n\n");
        for f in &review.flags {
            o.push_str(&format!("- {f}\n"));
        }
        o.push('\n');
    }

    if !a.receipt_findings.is_empty() {
        o.push_str("## Whole receipt\n\n");
        let mut fs: Vec<&Finding> = a.receipt_findings.iter().collect();
        fs.sort_by_key(|x| std::cmp::Reverse(x.severity));
        for f in fs {
            o.push_str(&format!("- [{}] {}\n", mark(f.severity), f.message));
        }
        o.push('\n');
    }

    let odd: Vec<_> = a.hours.iter().filter(|h| !h.findings.is_empty()).collect();
    if !odd.is_empty() {
        o.push_str("## Hour by hour\n\nOnly hours with something to explain are listed.\n\n");
        let mut odd = odd;
        odd.sort_by(|x, y| y.score.cmp(&x.score).then(x.hour_start.cmp(&y.hour_start)));
        for h in odd {
            o.push_str(&format!(
                "### {} (score {}, {} credited)\n\n",
                clock(h.hour_start),
                h.score,
                hm(h.credited_secs)
            ));
            for f in &h.findings {
                o.push_str(&format!("- [{}] {}\n", mark(f.severity), f.message));
            }
            o.push('\n');
        }
    }

    let clean_hours = a.hours.iter().filter(|h| h.findings.is_empty()).count();
    if clean_hours > 0 {
        o.push_str(&format!(
            "{clean_hours} other hour{} looked normal.\n\n",
            if clean_hours == 1 { "" } else { "s" }
        ));
    }

    let mut steps: Vec<&str> = all.iter().filter_map(|f| what_next(&f.code)).collect();
    steps.sort_unstable();
    steps.dedup();
    if !steps.is_empty() {
        o.push_str("## What to check next\n\n");
        for s in steps {
            o.push_str(&format!("- {s}\n"));
        }
        o.push('\n');
    }
    o.push_str(
        "_Scores are hints, not verdicts. Ember never rejects hours on its own: a \
         person decides._\n",
    );
    o
}

/// Escape text for HTML so a project name or commit subject cannot inject markup.
pub fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// The report as a small HTML fragment (a `<section>`), for the receipt page.
pub fn render_html(r: &Receipt, review: &Review, a: &Analysis) -> String {
    format!(
        "<section class=\"report\"><pre style=\"white-space:pre-wrap\">{}</pre></section>",
        escape_html(&render(r, review, a))
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analyze::{analyze, Context, Prior};
    use crate::event::{Event, EventKind, PromptStats};
    use crate::ledger::Entry;
    use crate::receipt::{build, review};

    const T0: i64 = 1_796_342_400;

    fn ledger(events: Vec<Event>) -> Vec<Entry> {
        let mut out: Vec<Entry> = Vec::new();
        for e in events {
            let n = Entry::next(out.last(), e);
            out.push(n);
        }
        out
    }

    fn cheat_events(project: &str) -> Vec<Event> {
        (0..30)
            .map(|i| Event {
                session: None,
                diff: None,
                ts: T0 + i * 290,
                project: project.into(),
                tool: "t".into(),
                kind: EventKind::Prompt(PromptStats {
                    chars: 60,
                    words: 12,
                    generic: false,
                    ..Default::default()
                }),
            })
            .collect()
    }

    #[test]
    fn report_explains_flags_in_plain_words_and_hides_other_projects() {
        let mut events = cheat_events("game");
        events.insert(
            2,
            Event {
                session: None,
                diff: None,
                ts: T0 + 400,
                project: "secret-project".into(),
                tool: "t".into(),
                kind: EventKind::HumanEdit,
            },
        );
        let r = build(&ledger(events), "game", T0, T0 + 10_000, vec![]);
        let a = analyze(&r, &Context::default());
        let text = render(&r, &review(&r), &a);
        assert!(text.contains("Hold these hours") || text.contains("Look closer"));
        assert!(text.contains("script on a timer"));
        assert!(text.contains("What to check next"));
        assert!(text.contains("1 log entries from the person's other work are hidden"));
        assert!(!text.contains("secret-project"));
    }

    #[test]
    fn clean_receipt_says_so() {
        let events: Vec<Event> = [0, 37, 95, 140, 233]
            .iter()
            .map(|d| Event {
                session: None,
                diff: None,
                ts: T0 + 36_000 + d,
                project: "game".into(),
                tool: "t".into(),
                kind: EventKind::HumanEdit,
            })
            .collect();
        let r = build(&ledger(events), "game", T0, T0 + 86_400, vec![]);
        let a = analyze(&r, &Context::default());
        let text = render(&r, &review(&r), &a);
        assert!(text.contains("Nothing stood out"), "{text}");
        assert!(text.contains("No flags"));
    }

    #[test]
    fn copied_receipts_name_the_other_submission_only_by_id() {
        let events = cheat_events("game");
        let theirs = build(&ledger(events), "private-name", T0, T0 + 10_000, vec![]);
        let _ = theirs;
        let r = build(
            &ledger(cheat_events("game")),
            "game",
            T0,
            T0 + 10_000,
            vec![],
        );
        let ctx = Context {
            now: None,
            prior: vec![Prior::from_receipt("zz9", false, &r)],
        };
        let a = analyze(&r, &ctx);
        let text = render(&r, &review(&r), &a);
        assert!(text.contains("zz9"));
        assert!(!text.contains("private-name"));
    }

    #[test]
    fn html_output_escapes_markup() {
        let events = cheat_events("<script>x</script>");
        let r = build(
            &ledger(events),
            "<script>x</script>",
            T0,
            T0 + 10_000,
            vec![],
        );
        let a = analyze(&r, &Context::default());
        let html = render_html(&r, &review(&r), &a);
        assert!(!html.contains("<script>"));
        assert!(html.contains("&lt;script&gt;"));
    }
}
