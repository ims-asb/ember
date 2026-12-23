# Blue team: reviewer-side defenses

These checks never change credit. They tell a reviewer where to look.
Code: `crates/ember-core/src/{analyze,report,audit}.rs`. Server: `GET /s/{id}/report`,
`GET /api/submissions/{id}/analysis`, `GET /api/audit` (needs `EMBER_REVIEWER_TOKEN`).

| Check (code) | Catches | Red-team ID |
|---|---|---|
| `regular_timing`, `repeated_prompts` | cron faker, prompt every 4m50s | RT-01, RT-02, RT-08 |
| `mostly_inferred` | prompt loop (credit is nearly all "reading") | RT-02 |
| `burst`, `rapid_prompts` | inhuman speed | |
| `impossible_day`, `very_long_day`, `no_sleep`, `no_breaks` | 24 h days, no breaks | RT-06, RT-08, RT-09 |
| `claim_exceeds_window` | claim bigger than its window | |
| `copied_entries`, `copied_hour` | same log in two accounts | RT-12 |
| `replayed_hour`, `overlaps_own_submission` | pasted or double-submitted hours | |
| `double_booked` | same wall time in two projects | RT-07, RT-13 |
| `commit_cadence`, `commit_batch`, `commit_events_without_commits`, `commits_without_activity`, `repeated_commit_subject`, `no_commit_nearby` | timer or empty commits, fake commit events | RT-05 |
| `backdated_entries`, `future_entries` | clock tricks | RT-14 |

Limits: a forged chain with realistic noise passes every statistical check. Only
server seals (core thread) stop that. Empty commits are only caught when the commit reports a size
(`Commit.stat`); commits without one pass. Audit log: truncating the tail is not detected by the chain
alone; the head hash is returned by `/api/audit` so a reviewer can record it elsewhere.

Releases: when a program reviewer releases a hold or undoes that, the log gets a `released` or
`release_undone` entry with the
reviewer's name, the program and a SHA-256 of the written reason. The reason itself is in
`hold_releases`, so a changed reason no longer matches. The analysis is not shown to them.

Access: analyses, `/s/{id}/report` and `/api/audit` need `EMBER_REVIEWER_TOKEN`
(404 when unset). Submitters are not shown the analysis, so it cannot be tuned against.

Cost: copy detection compares a new receipt with the 50 newest stored ones of at most
64 KB. Larger receipts are not compared with. A stored per-submission fingerprint
would remove the re-parsing; that is a follow-up.
