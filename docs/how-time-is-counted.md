# How time is counted

Ember counts time you were present, not time an agent was running. The rules are in
[`crates/ember-core/src/credit.rs`](../crates/ember-core/src/credit.rs) with tests,
and a server re-runs the same code on receipts.

## What earns time

Only actions by you start a stretch of credit:

| Event | Source |
| --- | --- |
| prompt | Claude Code, Cursor, Codex |
| hand edit | `ember event human_edit` |
| test or app run | `ember event test_run` |
| commit | git post-commit hook |

Agent events (`agent_stop`, `agent_tool`) never earn credit. Full list:
[events.md](events.md).

## Rules

1. Only the gap before one of your events can earn credit. A lone event earns nothing.
2. Two of your events in the same project at most **2 minutes** apart: the whole gap counts.
3. After the agent finishes, acting again within **5 minutes** counts as reading,
   testing and deciding. This is reported as *inferred*.
4. Time the agent runs with no sign of you is **AI alone**. It is shown and never counted.
5. A generic prompt ("continue", "fix it") can claim at most **1 minute**.
6. Time is never counted twice. When you switch projects, the new stretch starts
   from your last action anywhere.

## Examples

| What happened | Credited |
| --- | --- |
| Prompt, agent runs 20 min, you prompt again 2 min after it stops | 2 min (inferred). 20 min is AI alone |
| Prompt, agent stops, you come back after 30 min | 0 |
| Prompt, you edit by hand at 1:00 and 2:00, agent stops at 10:00 | 2 min. 8 min is AI alone |
| Edit in project A, edit in B 60 s later, back to A | the switch itself is not credited to either |
| Agent stops, you send "continue" 4 min later | 1 min (generic cap) |

## Missing stop events

If you send a new prompt and the previous run never reported a stop (you
interrupted it, for example), Ember adds no AI alone time for that run. It does not
guess.

## Pending change

[PR #7](https://github.com/ims-asb/ember/pull/7) changes rule 3 for the case where
the next thing you do is only a prompt: reading credit becomes 60 s plus 3 s per
word of that prompt, up to the 5 minute window. An edit, test or commit still
earns the full window. This page describes the rules as merged today.

## Why it is built this way

- A tool that counts whenever an agent is running rewards leaving it alone. Ember
  does not.
- Reading and deciding is real work, so it counts, but only for a short window and
  it is always labeled inferred.
- Every number can be recomputed from the log by anyone with the log:
  [reviewing-receipts.md](reviewing-receipts.md).
