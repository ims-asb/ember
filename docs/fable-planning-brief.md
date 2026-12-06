# Ember planning brief (planning only)

Date: 2026-12-05. Job: write a PLAN, not code. Keep it readable for a teenager. Nothing here approves merging, releasing or posting anything public.

## What Ember is
Open-source (AGPLv3) AI time tracker for Hack Club's $10k bounty: the first tool used to track 1,000 weighted projects in the Unified YSWS DB wins. Repo: github.com/ims-asb/ember (Rust workspace: crates/ember-core and crates/ember). Tagline: "Show you did it". Main rival: hackclub/kairos (live, official, AI-assisted, reads Claude, Cursor, Codex, Copilot).

## Edge to protect
Receipts that redact other projects, credit rules that separate human time from AI time, anti-cheat, and the auto-journal. Any new feature must only count verified hours.

## Decisions so far (Luke, 2026-12-05)
- Keep the Ember brand: HC orange lead, red, ink, cream, bars as the core shape, 6px radius, Figtree/Phantom Sans. No full rebrand. The office/cubicle idea is scrapped.
- Engagement feature chosen first: **streaks**. Daily streak counted only on verified hours, one freeze day, shown on the dashboard.
- Kept as candidates: **duels** (1v1 week, most verified hours wins; show wins only, never a loss count) and a **co-working room** (flat 2D view of who is building now, shared timer, a "Join the huddle" button that opens a Hack Club Slack channel; Slack apps probably cannot start huddles, so verify).
- Dropped: pledges, ship races, collectible cards, 3D, 3D prototype.
- Slack channel #ember is taken; candidates #emberlog, #ember-tracker, #ember-hq (check before use).

## Repo facts
- Base every PR on `main`; merge commits, no squash. Run `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked` before merge.
- `crates/ember/src/args.rs` must list every CLI command and flag.
- `Event` has a `diff` field; new test initializers need `diff: None`.
- Open PRs #70 to #75 await review. #72 (reword-guard false holds) is the main blocker on main.

## Constraints
- Luke has limited build time and compute right now. Keep each piece small.
- Luke-only steps: GitHub billing, Fly and Hack Club Auth setup, Cloudflare variables, any release, anything public.
- Do not use or ask for anyone's private credentials.

## Please produce
Write a system design doc and everything else that is not code.
1. A short plan for streaks (data needed, edge cases such as timezones and the freeze day, anti-cheat interaction, dashboard spot).
2. A short plan for duels and the co-working room, in build order.
3. Goals and non-goals, data model changes, rules, API and CLI changes (every new command listed in args.rs), tests, rollout and risks.
4. Framework: web stack for the dashboard and room, how it talks to the Rust server, file layout, and how new features get added the same way each time.
5. UX/UI: user flow (sign up, install, first session, streak shown), a wireframe for each screen as simple images or HTML, and the states (empty, loading, error, frozen streak). Follow the Ember look (orange, red, ink, cream, bars, 6px corners, labels and facts only, no long explanatory text).
6. A list of questions for Luke, and a rough size for each piece (small, medium, large).
