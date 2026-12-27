//! Session blocks: the credited time as stretches with a start and an end.
//!
//! `credit` adds up seconds. This turns the same stretches into blocks, so a
//! page can draw *when* in the day the work happened. Blocks hold times,
//! the project name and the tool, nothing else.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::credit::{credit_spans, Rules};
use crate::moves::Filing;

/// Two blocks of the same kind and project this close together become one.
pub const MERGE_GAP: i64 = 120;

/// The longest block, in seconds. The server refuses anything longer.
pub const MAX_BLOCK_SECS: i64 = 86_400;

/// What a block of time was.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockKind {
    /// You were working: a short gap between your own actions.
    Human,
    /// You were reading, testing or deciding after the AI stopped.
    Inferred,
    /// The AI ran on its own. Shown, never credited.
    Agent,
}

impl BlockKind {
    pub fn as_str(self) -> &'static str {
        match self {
            BlockKind::Human => "human",
            BlockKind::Inferred => "inferred",
            BlockKind::Agent => "agent",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "human" => Some(BlockKind::Human),
            "inferred" => Some(BlockKind::Inferred),
            "agent" => Some(BlockKind::Agent),
            _ => None,
        }
    }

    /// Whether this kind counts towards credited time.
    pub fn is_credited(self) -> bool {
        self != BlockKind::Agent
    }
}

/// One stretch of time. `end` is after `start`, both unix seconds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Block {
    pub start: i64,
    pub end: i64,
    pub project: String,
    pub tool: String,
    pub kind: BlockKind,
}

/// A stretch before overlaps are sorted out.
pub(crate) type Span = Block;

/// Blocks for a set of events. They do not need to be sorted.
///
/// Blocks never overlap each other. Your own time wins: where the AI ran in
/// one project while you worked in another, the agent block is cut short.
/// Neighbours of the same kind and project, at most [`MERGE_GAP`] seconds
/// apart, are joined; the joined block keeps the tool of its longest piece.
/// No block is longer than [`MAX_BLOCK_SECS`]: an agent turn counts at most
/// its last day, and a join that would pass the limit starts a new block.
pub fn blocks<E: Filing>(events: &[E], rules: Rules) -> Vec<Block> {
    let mut spans = Vec::new();
    credit_spans(events, rules, &mut spans, None);
    let placed = remove_overlaps(spans);
    merge(placed)
}

/// Every stretch the AI ran on its own, as the rules saw it: not joined and not
/// cut where you worked elsewhere, so the lengths add up to
/// `ProjectTotals::agent_alone`.
pub fn agent_alone<E: Filing>(events: &[E], rules: Rules) -> Vec<Block> {
    let mut spans = Vec::new();
    credit_spans(events, rules, &mut spans, None);
    spans.retain(|s| s.kind == BlockKind::Agent);
    spans
}

/// The same stretches as [`blocks`], not joined. Joining fills gaps of up to
/// [`MERGE_GAP`] seconds that no rule credited, so sum these, not blocks,
/// when a total has to match the credited (and agent-alone) seconds.
pub fn pieces<E: Filing>(events: &[E], rules: Rules) -> Vec<Block> {
    let mut spans = Vec::new();
    credit_spans(events, rules, &mut spans, None);
    remove_overlaps(spans)
}

/// Credited stretches go first, then the agent's fills what is left.
fn remove_overlaps(mut spans: Vec<Span>) -> Vec<Span> {
    spans.sort_by_key(|s| (!s.kind.is_credited(), s.start, s.end));
    let mut placed: Vec<Span> = Vec::new();
    // The same stretches in time order. They don't overlap, so their ends are
    // in order too, and only a span's neighbours have to be looked at. The app
    // does this every few seconds for a week of work.
    let mut taken: BTreeSet<(i64, i64)> = BTreeSet::new();
    let mut under = Vec::new();
    for span in spans {
        under.clear();
        under.extend(
            taken
                .range(..(span.end, i64::MIN))
                .rev()
                .take_while(|(_, end)| *end > span.start),
        );
        let mut from = span.start;
        let mut keep = |start: i64, end: i64| {
            taken.insert((start, end));
            placed.push(Span {
                start,
                end,
                ..span.clone()
            });
        };
        for &(start, end) in under.iter().rev() {
            if start > from {
                keep(from, start);
            }
            from = from.max(end);
        }
        // An empty span stays unless it is inside a stretch.
        if from < span.end || under.is_empty() {
            keep(from, span.end);
        }
    }
    placed.sort_by_key(|s| (s.start, s.end));
    placed
}

/// Join neighbours. `blocks` must be sorted and not overlapping.
fn merge(blocks: Vec<Span>) -> Vec<Block> {
    let mut out: Vec<Block> = Vec::new();
    // The length of the longest piece in the block being built.
    let mut longest = 0;
    for b in blocks {
        let len = b.end.saturating_sub(b.start);
        if let Some(last) = out.last_mut() {
            if last.kind == b.kind
                && last.project == b.project
                && b.start.saturating_sub(last.end) <= MERGE_GAP
                && b.end.saturating_sub(last.start) <= MAX_BLOCK_SECS
            {
                last.end = b.end;
                if len > longest {
                    longest = len;
                    last.tool = b.tool;
                }
                continue;
            }
        }
        longest = len;
        out.push(b);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Event, EventKind, PromptStats};

    fn ev(ts: i64, project: &str, tool: &str, kind: EventKind) -> Event {
        Event {
            ts,
            project: project.into(),
            tool: tool.into(),
            kind,
            diff: None,
            session: None,
        }
    }
    fn edit(ts: i64, project: &str) -> Event {
        ev(ts, project, "vscode", EventKind::HumanEdit)
    }
    fn prompt(ts: i64, project: &str) -> Event {
        let stats = PromptStats {
            chars: 40,
            words: 8,
            generic: false,
            sim: None,
            bag: None,
            headless: false,
        };
        ev(ts, project, "claude-code", EventKind::Prompt(stats))
    }
    fn stop(ts: i64, project: &str) -> Event {
        ev(ts, project, "claude-code", EventKind::AgentStop)
    }
    fn secs(blocks: &[Block], kind: BlockKind) -> i64 {
        blocks
            .iter()
            .filter(|b| b.kind == kind)
            .map(|b| b.end - b.start)
            .sum()
    }
    fn span(start: i64, end: i64, project: &str, tool: &str, kind: BlockKind) -> Span {
        Span {
            start,
            end,
            project: project.into(),
            tool: tool.into(),
            kind,
        }
    }

    /// What `remove_overlaps` did before it only looked at neighbours: every
    /// span cut by every stretch placed before it.
    fn cut_by_all(mut spans: Vec<Span>) -> Vec<Span> {
        spans.sort_by_key(|s| (!s.kind.is_credited(), s.start, s.end));
        let mut placed: Vec<Span> = Vec::new();
        for span in spans {
            let mut pieces = vec![(span.start, span.end)];
            for p in &placed {
                pieces = pieces
                    .into_iter()
                    .flat_map(|(a, b)| {
                        if p.end <= a || p.start >= b {
                            return vec![(a, b)];
                        }
                        let mut left = Vec::new();
                        if p.start > a {
                            left.push((a, p.start));
                        }
                        if p.end < b {
                            left.push((p.end, b));
                        }
                        left
                    })
                    .collect();
            }
            for (start, end) in pieces {
                placed.push(Span {
                    start,
                    end,
                    ..span.clone()
                });
            }
        }
        placed.sort_by_key(|s| (s.start, s.end));
        placed
    }

    #[test]
    fn overlaps_are_removed_as_before() {
        let mut seed = 1u64;
        let mut below = |n: u64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 33) % n
        };
        for round in 0..20_000 {
            let spans: Vec<Span> = (0..below(12))
                .map(|i| {
                    let start = below(30) as i64;
                    Span {
                        project: "p".into(),
                        start,
                        // Empty ones too.
                        end: start + below(8) as i64,
                        tool: format!("t{i}"),
                        kind: if below(2) == 0 {
                            BlockKind::Agent
                        } else {
                            BlockKind::Human
                        },
                    }
                })
                .collect();
            assert_eq!(
                remove_overlaps(spans.clone()),
                cut_by_all(spans.clone()),
                "round {round}: {spans:?}"
            );
        }
    }

    #[test]
    fn a_turn_left_waiting_overnight_keeps_only_its_last_day() {
        let evs = [prompt(0, "a"), stop(26 * 3_600, "a")];
        let b = blocks(&evs, Rules::default());
        assert_eq!(b.len(), 1);
        assert_eq!((b[0].start, b[0].end), (2 * 3_600, 26 * 3_600));
        let t = crate::credit::credit(&evs, Rules::default());
        assert_eq!((t["a"].agent_alone, t["a"].credited), (MAX_BLOCK_SECS, 0));
    }

    #[test]
    fn joining_never_makes_a_block_longer_than_a_day() {
        let day = MAX_BLOCK_SECS;
        let joined = merge(vec![
            span(0, day - 100, "a", "t", BlockKind::Agent),
            span(day - 50, day + 500, "a", "t", BlockKind::Agent),
        ]);
        assert_eq!(joined.len(), 2);
        assert!(joined.iter().all(|b| b.end - b.start <= day));
        let short = merge(vec![
            span(0, 100, "a", "t", BlockKind::Agent),
            span(150, 300, "a", "t", BlockKind::Agent),
        ]);
        assert_eq!(short.len(), 1);
    }

    #[test]
    fn nothing_in_nothing_out() {
        assert!(blocks::<Event>(&[], Rules::default()).is_empty());
        assert!(blocks(&[edit(10, "a")], Rules::default()).is_empty());
    }

    #[test]
    fn close_edits_make_one_human_block() {
        let b = blocks(
            &[edit(1000, "a"), edit(1060, "a"), edit(1150, "a")],
            Rules::default(),
        );
        assert_eq!(b, vec![span(1000, 1150, "a", "vscode", BlockKind::Human)]);
    }

    #[test]
    fn a_gap_over_two_minutes_splits_blocks() {
        // The 130s gap earns nothing and is wider than MERGE_GAP.
        let b = blocks(
            &[edit(0, "a"), edit(100, "a"), edit(230, "a"), edit(330, "a")],
            Rules::default(),
        );
        assert_eq!(b.len(), 2);
        assert_eq!((b[0].start, b[0].end), (0, 100));
        assert_eq!((b[1].start, b[1].end), (230, 330));
    }

    #[test]
    fn small_gaps_between_blocks_are_joined() {
        let mut spans = vec![
            span(0, 60, "a", "x", BlockKind::Human),
            span(170, 400, "a", "y", BlockKind::Human),
        ];
        let b = merge(spans.clone());
        assert_eq!(b.len(), 1);
        assert_eq!((b[0].start, b[0].end), (0, 400));
        assert_eq!(b[0].tool, "y", "the longest piece names the tool");
        spans[1].start = 181; // 121s apart: too far
        assert_eq!(merge(spans).len(), 2);
    }

    #[test]
    fn different_kind_or_project_is_not_joined() {
        let b = merge(vec![
            span(0, 10, "a", "t", BlockKind::Human),
            span(10, 20, "a", "t", BlockKind::Inferred),
            span(20, 30, "b", "t", BlockKind::Inferred),
        ]);
        assert_eq!(b.len(), 3);
    }

    #[test]
    fn reading_after_the_agent_stops_is_inferred() {
        let events = [
            edit(0, "a"),
            prompt(30, "a"),
            stop(130, "a"),
            edit(190, "a"),
        ];
        let b = blocks(&events, Rules::default());
        let kinds: Vec<_> = b.iter().map(|b| (b.start, b.end, b.kind)).collect();
        assert!(
            kinds.contains(&(130, 190, BlockKind::Inferred)),
            "{kinds:?}"
        );
        assert!(kinds.contains(&(30, 130, BlockKind::Agent)), "{kinds:?}");
    }

    #[test]
    fn credited_blocks_cover_the_credit_rules() {
        let events = [
            edit(0, "a"),
            edit(60, "a"),
            prompt(100, "a"),
            stop(400, "a"),
            edit(450, "a"),
            edit(500, "b"),
            edit(560, "b"),
        ];
        let rules = Rules::default();
        let (totals, _) = crate::credit::credit_with_tools(&events, rules);
        let credited: i64 = totals.values().map(|t| t.credited).sum();
        let inferred: i64 = totals.values().map(|t| t.inferred).sum();
        let b = blocks(&events, rules);
        // Joining across small gaps can only add time, never lose it.
        let human = secs(&b, BlockKind::Human) + secs(&b, BlockKind::Inferred);
        assert!(human >= credited, "{human} < {credited}");
        assert!(secs(&b, BlockKind::Inferred) >= inferred);
    }

    #[test]
    fn blocks_never_overlap() {
        // The agent runs in `a` while you work in `b`, and another in `c`.
        let mut events = vec![prompt(0, "a"), prompt(5, "c")];
        for t in (60..600).step_by(60) {
            events.push(edit(t, "b"));
        }
        events.push(stop(600, "a"));
        events.push(stop(620, "c"));
        let b = blocks(&events, Rules::default());
        assert!(b.iter().any(|x| x.kind == BlockKind::Agent));
        for pair in b.windows(2) {
            assert!(pair[0].end <= pair[1].start, "{pair:?}");
        }
        assert!(b.iter().all(|x| x.start < x.end));
    }

    #[test]
    fn your_time_wins_over_agent_time() {
        let placed = remove_overlaps(vec![
            span(0, 100, "a", "t", BlockKind::Agent),
            span(40, 60, "b", "t", BlockKind::Human),
        ]);
        let agent: Vec<_> = placed
            .iter()
            .filter(|s| s.kind == BlockKind::Agent)
            .map(|s| (s.start, s.end))
            .collect();
        assert_eq!(agent, vec![(0, 40), (60, 100)]);
    }

    #[test]
    fn extreme_times_do_not_panic() {
        let _ = blocks(
            &[edit(i64::MIN, "a"), edit(i64::MAX, "a"), prompt(0, "a")],
            Rules::default(),
        );
    }

    #[test]
    fn kinds_round_trip() {
        for k in [BlockKind::Human, BlockKind::Inferred, BlockKind::Agent] {
            assert_eq!(BlockKind::parse(k.as_str()), Some(k));
        }
        assert_eq!(BlockKind::parse("robot"), None);
        assert_eq!(
            serde_json::to_string(&BlockKind::Inferred).unwrap(),
            "\"inferred\""
        );
    }
}
