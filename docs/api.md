# Server and API

`ember-server` is one Rust program (axum, SQLite in a single file). It handles
accounts, syncing daily totals, public profiles and receipt pages.

> **Hackatime-compatible API:** the Hackatime-shaped read API (`/api/v1/users/{name}/stats`
> and friends, program keys) and WakaTime heartbeat intake are documented in
> [events.md](events.md), under "For YSWS programs: reading hours" and
> "Editor time (WakaTime plugins)".

## Run it

```sh
EMBER_OPEN_SIGNUP=1 cargo run --profile server -p ember-server   # http://127.0.0.1:8787
```

| Variable | Meaning |
| --- | --- |
| `EMBER_DB` | SQLite file (default `ember.db`) |
| `EMBER_ADDR` | listen address (default `127.0.0.1:8787`) |
| `EMBER_PUBLIC_URL` | the server's public address |
| `EMBER_HC_CLIENT_ID`, `EMBER_HC_CLIENT_SECRET` | a Hack Club Auth app |
| `EMBER_HACKATIME` | `off` stops reading Hackatime and takes its time out of every total at once (nothing is deleted). Unset: people can add their Hackatime time (`ember auto on hackatime`) |
| `EMBER_HACKATIME_SEND` | `on` lets people send the hours Ember credits them to their own Hackatime (`ember auto on hackatime-send --project NAME`). Unset: off for everyone. Ask Hackatime's Fraud Squad before you turn it on ([why](known-limits.md#sending-hours-to-hackatime)) |
| `EMBER_TRUSTED_PROXY` | reverse proxies to trust, as IP addresses or CIDR ranges separated by commas, e.g. `10.0.0.1,fd00::/8`. Unset: no forwarded header is trusted |
| `EMBER_MIN_FREE_MB` | uploads are refused when less free disk than this is left (default 500) |
| `EMBER_TIMELAPSE_MB` | disk space for shared timelapses, all of them together. Unset or `0`: links are off, and existing ones stop working |
| `EMBER_PROGRAM_APPROVERS` | Slack member ids, separated by commas, of who may approve a program asked for at `/programs` ([how it works](programs.md#getting-a-program-key)). Unset: no requests are taken |
| `EMBER_OPEN_SIGNUP` | `1` allows `POST /api/signup`. Local testing only. Never in production |

With the three Hack Club variables set, people sign in at `/auth/login`. Register the
app at auth.hackclub.com/developer/apps with redirect URI
`<EMBER_PUBLIC_URL>/auth/callback`. Only the `name` and `slack_id` scopes are
requested.

Ember can run on Hack Club Nest or on Fly.io. For Nest, `deploy/nest/` has a systemd
unit, a settings example and backups every 6 hours: see [hosting.md](hosting.md). For Fly.io,
a `Dockerfile` and `fly.toml` are included: one machine and a 10 GB volume. Run one
machine only, since the data is one SQLite file.

## Auth

Routes that write use `Authorization: Bearer <token>`. Tokens come from signing in
(shown once, then only a hash is kept) or from `/api/signup` when open signup is on.
Signing in again retires the old token.

`POST /api/token/rotate` (bearer) returns `{"token": "..."}`, a new token, and the
one used for the request stops working at once. `DELETE /api/token` (bearer) turns
the token off with nothing to replace it. Hack Club sign-in makes a new one, but an
account made with plain sign-up can't sign back in, so for those accounts the server
answers `409` with an explanation unless the request has `?force=1`. Either way only hashes are
stored, and a bad or old token gets `401`. The CLI wraps these as
`ember token rotate` and `ember logout`.

## Routes

| Method | Path | Auth | What |
| --- | --- | --- | --- |
| GET | `/healthz` | no | `ok`, or 503 when the database doesn't answer |
| GET | `/healthz/full` | no | `{ok, database, disk, backup}`; 503 when one of them needs the operator |
| POST | `/api/signup` | no, and off by default | `{"username": "luke"}` returns `{username, token}` |
| GET | `/auth/login`, `/auth/callback` | no | Hack Club sign-in |
| POST | `/api/sync` | token | send daily totals |
| PUT, DELETE | `/api/external/hackatime` | token | PUT: this computer reports its Hackatime daily totals, `{account, from, to, days: [{date, project, secs}]}`, replacing that window. DELETE: remove them and forget the account. Not checked by the server |
| GET, PUT, DELETE | `/api/hackatime` | token | whether this account's Hackatime time is added to its total: see it, turn it on, or turn it off and delete what was read. PUT answers 409 without a Slack id; `{"names": false}` hides project names only Hackatime has. PUT `/api/hackatime/pauses` says when Ember was paused. See [events.md](events.md#one-total-with-hackatime) |
| GET, PUT, DELETE | `/api/hackatime/send` | token | the projects whose hours go to the person's own Hackatime, and what may be sent now. PUT `{"project": NAME}` adds one, DELETE stops one, or all with no body. POST `/api/hackatime/send/claim` and `/done` are for the computer that sends. 404 unless `EMBER_HACKATIME_SEND=on`. See [events.md](events.md#sending-hours-to-hackatime) |
| POST | `/api/missing` | token | report missing time: `{kind, day, from, to, note, facts}`, `kind` one of `missing`, `too_much`, `project`, `other`. 10 a day. Never changes time |
| GET | `/api/missing` | token | your own last 20 reports with any `answer` |
| GET | `/api/devices` | token | this account's active computers: `{"devices": [{device, first_seen, last_seen, entries}]}`. Never public |
| DELETE | `/api/devices/{prefix}` | token | retire the one active computer whose id starts with `prefix` (4+ characters, or `default`); its counted time stays. 404 no match, 409 more than one |
| POST | `/api/token/rotate` | token | new token; the old one stops working |
| DELETE | `/api/token` | token | revoke the token |
| GET | `/api/me` | token | `{"username": ...}`; checks the token works |
| GET | `/api/me/export` | token | everything held about the account, as one JSON file |
| DELETE | `/api/me` | token | delete the account and all its data; body `{"confirm": "<username>"}` |
| GET | `/api/users/{username}?days=N` | no | profile data as JSON |
| GET | `/u/{username}` | no | public profile page |
| GET | `/u/{username}/{project}/card.png` | no | a project's share card (1200x630). 404 for a private or unknown project |
| GET | `/recap/{username}?date=YYYY-MM-DD` | no | public page for one week (Monday to Sunday, the user's own dates). `date` is any day in the week, today or up to 400 days back. Without it: last week, or this week when last week is empty |
| GET | `/api/leaderboard?period=day\|week&date=YYYY-MM-DD&limit=N` | no | daily or weekly board (UTC; weeks run Monday to Sunday) as JSON: `{period, from, to, people, entries: [{rank, username, credited_secs}]}` |
| GET | `/leaderboard?period=day\|week` | no | the board as a page |
| GET | `/api/leaderboard/programs/{slug}?date=YYYY-MM-DD` | no | a program's weekly board: `{program, name, from, to, day_min_secs, entries: [{rank, username, days}]}`. 404 until someone has joined it |
| GET | `/leaderboard/{slug}?date=YYYY-MM-DD` | no | that board as a page |
| GET | `/api/leaderboard/programs/{slug}/me` | token | whether you joined it |
| PUT | `/api/leaderboard/programs/{slug}` | token | `{"joined": true}` joins (you must be on the program's roster), `false` leaves |
| GET | `/.well-known/trackertracker.json` | no | three totals for all public (opted-in) accounts together, for the tracker race board: `{trackertracker: 1, hours_total, hours_week, users, updated_at}`. See below |
| GET, PUT | `/api/leaderboard/me` | token | `{"joined": true}` joins, `false` leaves. Nobody is on a board until they join |
| POST | `/api/submissions` | token | submit a receipt, returns `{id, url, review}` |
| GET | `/api/submitted` | token | the windows this account has receipts for: `{"submitted": [{project, from, to, created_at, device}]}`. Never public |
| GET | `/api/submissions/{id}` | no | receipt and its review as JSON, with `held`, `verified_secs`, `witnessed_secs` and the reviewer `card` |
| GET | `/s/{id}` | no | receipt page for reviewers |

### Timelapse links

Off unless `EMBER_TIMELAPSE_MB` is set. See `ember kindle share`.

| Method | Path | Auth | What |
| --- | --- | --- | --- |
| GET | `/api/timelapses` | token | `{enabled, username, max_bytes, max_links, default_days, max_days, links: [{id, bytes, secs, sha256, created_at, expires_at}]}`. Never the links' addresses: the server only has their hashes |
| POST | `/api/timelapses?days=N&sha256=HEX` | token | the MP4 as the body, with `Content-Type: video/mp4` and a `Content-Length`. 201 `{id, url: "/t/...", expires_at}`, the only time the address is given. 403 off or suspended, 409 too many links, 413 too big, 422 not a plain H.264 MP4 without sound, 429 over 20 a day, 507 no room |
| DELETE | `/api/timelapses/{id}` | token | delete your own, by id or by the link's last part. Works while links are off or the account is suspended |
| GET | `/t/{link}` | no | the page with the video |
| GET | `/t/{link}/video` | no | the video; `Range` works |

A link that expired, was deleted, belongs to a suspended account or never existed
gets the same 404.

### GET /.well-known/trackertracker.json

Only accounts that chose to go public (asked at `ember login`, the same opt-in
as `ember leaderboard join`) count. `hours_total` is tracked time for those
accounts, with each person's day capped
at 14 hours. Hours are as synced from each user's computer, not reviewed. It is
not approved hours and not progress toward any bounty, and Ember's own docs and
site never call it that. `hours_week` counts the 7 most recent dates (each user's
local date), from UTC today minus 6 days; it is not exactly the last 168 hours.
`users` counts accounts with any credited time, and Ember cannot tell when one
person has two. Suspended accounts, editor time and hardware hours are left out.
Hours have one decimal. The numbers are worked out at most every 10 minutes, and
`updated_at` says when. It sends `access-control-allow-origin: *`.

### POST /api/sync

```json
{
  "ledger_entries": 1042,
  "ledger_head": "<sha256 hex of the newest log entry>",
  "device": "<random id from ~/.ember/device; optional>",
  "days": [
    {"date": "2026-12-04", "project": "my-game", "credited_secs": 1740,
     "inferred_secs": 1080, "agent_alone_secs": 2880, "prompts": 12,
     "generic_prompts": 2}
  ]
}
```

`ember export` prints the same shape. The server rejects:

- negative numbers, `inferred_secs` above `credited_secs`, more generic prompts than prompts
- the same project twice on one date in one sync, or more than 86,400 prompts on a project-day
- dates in the future, or over a month back, or from before the account existed
- more than 24 credited hours on one day, counted across all projects and across syncs
- a sync from an 11th active computer (409; the cap is `EMBER_MAX_DEVICES`, default 10)
- a log with fewer entries than an earlier sync from the same device ("logs only grow"); another computer's log may be shorter

Rows replace the same project and day from the same device. Without `device`
the sync is from the device `"default"`. See "Several computers" in
[events.md](events.md). Returns `{"saved": N}`.

### Profile JSON

`GET /api/users/{username}` returns `total_credited_secs`, `today_credited_secs`,
`last_sync_at`, `verified_secs` (from clean receipts), per-project totals and a
`daily` list. `external.hackatime` (`secs`, `projects`, `last_received_at`) holds totals the person's
computer reported from Hackatime: `reported_by` is the user's computer and `checked` is false. They are
never part of any other number. `combined` (null when off) is Ember's total plus the
Hackatime time Ember didn't see: `total_secs`, `ember_secs`, `hackatime_secs`.

### POST /api/submissions

Body is the receipt `ember receipt --out FILE` writes. The server checks the chain,
recomputes the hours, compares with earlier sync heads and returns the review.
The review has `flags` (holds) and `notes`, and `held` is true when the time is held.
See [reviewing-receipts.md](reviewing-receipts.md).

`GET /api/submissions/{id}` also has `justification`: the receipt page's text for the
"Override Hours Spent Justification" field, or `null` when the receipt is held.

`GET /api/submissions/{id}` also has `tools: [{tool, secs, known}]`: credited seconds
per tool, most first. `verified_secs` is the receipt's verified time now (it drops to
0 if the receipt is held later), and `card` holds the reviewer card's counts:
`human_events`, `prompts`, `hand_edits`, `test_runs`, `test_runs_with_evidence`,
`commit_events`, `days`, `headless_prompts`, `rhythm_checked`, `rhythm_found`,
`active_secs` and `active_unbacked_secs` (credited only because the keyboard or mouse was in use, and
the part of it with no edit, test or commit near it), `own_program_secs` (credited time in the project's own
program, by the client's word; 0 from an older client), `commit_sizes` (left out for a private project, or when no commit reports a size)
and `commit_check` (`hold` or `no_hold`, left out when it could not run). `card` is
`null` for receipts stored before it existed. `known` is false for a tool name the server doesn't recognise.

## Limits

Per minute, per client address (and per token where noted):

| Routes | Address | Token |
| --- | --- | --- |
| signup, account export, token rotate and revoke, reviewer sign-in | 10 | |
| Hack Club sign-in, `/api/me` | 600 | |
| `/api/device/start` | 200 | |
| `/api/device/poll` | 6000 | |
| `/api/sync` | 300 | 30 |
| `/api/submissions` | 120 | 10 |
| `/api/external/*` | 300 | 10 |
| `/api/timelapses` | 60 | 20 |
| `/t/*` | 120 | |
| everything else | 240 | |

Bodies are capped at 256 KB, receipts at 16 MB, timelapses at 50 MB. IPv6 visitors are counted by /64. One
account can store about 100 MB a day in receipts, heartbeats and new synced
rows (then 429). When the
server's disk is nearly full, uploads get 507 until there is room. Behind Fly, the client address
comes from `Fly-Client-IP`. Behind any other proxy, set `EMBER_TRUSTED_PROXY`: when a
request arrives from one of those addresses, the client address is the first entry
from the right in `X-Forwarded-For` that is not itself a trusted proxy, and from any
other address the header is ignored.

## Moderation (for whoever runs the server)

Run these on the server's machine, like `keys`. They open the database, do one
thing and exit. Nothing is ever deleted, except by `timelapses remove`.

```
ember-server users list [--recent N]     # name, Hack Club yes/no, created, last sync, credited time
ember-server users suspend <name> [--reason TEXT]
ember-server users unsuspend <name>
ember-server users rename <old> <new> [--reason TEXT]   # for a name squatter
ember-server users log [--recent N]      # what operators did (newest first, default 50)
```

**Suspended accounts**

- Their token gets `403` on every write (sync, heartbeats, receipts, project settings)
  with the message "This account is suspended". A wrong token is still `401`.
- Their profile, project pages, receipt pages and the JSON behind them say "This
  account is suspended" and show no numbers, project names or receipts. That
  includes `/api/users/{name}/blocks` and `/api/users/{name}/stats`, whoever asks
  (their own token and program keys too). `/api/users/{name}/live` sends that one
  notice as its `stats` event and then ends, and a stream that was already open
  does the same the next time it wakes.
- Public Hackatime-style routes (`/api/v1/users/{name}/...`, `/api/summary`) answer
  `404`, as if the account did not exist.
- Program-key routes still know the account: `GET /api/v1/stats?username=NAME` gives
  `0`, and `GET /api/v1/programs/users/stats` lists it with zero time, no projects and
  `"suspended": true` (other users get `"suspended": false`). The all-users total
  leaves suspended accounts out.
- Timelapses they shared stop opening. They can still list and delete them.
- Their data stays in the database. `unsuspend` brings everything back, token included.

`rename` checks the same rules as sign-up (2-32 characters: a-z, 0-9, `-`, `_`), refuses
reserved names (`admin`, `staff`, anything starting `hc-` or `hackclub`, and so on) and
names already taken. The account keeps its token and all its data; only the name changes,
so old profile links stop working.

Every action is written to the `admin_log` table with its time, action
(`suspend`, `unsuspend`, `rename`), target and reason. A refused command is not logged.

**Reports of missing time**

```
ember-server reports list [--all]          # open ones, oldest first
ember-server reports answer <id> "TEXT"    # the person sees it in `ember missing` and the app
ember-server reports close <id>            # without an answer
```

People send these with `ember missing --send`. They never change anyone's time.

**Shared timelapses**

```
ember-server timelapses list                          # id, account, size, when it is deleted
ember-server timelapses remove <id or link> [--reason TEXT]
ember-server timelapses remove --all [--reason TEXT]
```

`remove` deletes the video from the disk for good and is written to `admin_log`. Someone
who reports a video has its link, so that is enough to remove it. To switch links
off, unset `EMBER_TIMELAPSE_MB` and restart.

## README badge

`GET /badge/<name>.svg` is a small badge ("ember | 12h 30m verified") for a README.
`GET /badge/<name>/<project>.svg` is the same for one project (a private project
answers 404). The number is time backed by receipts the server checked, never the
claimed total. Markdown: `[![ember](https://SERVER/badge/NAME.svg)](https://SERVER/u/NAME)`.
A suspended account has no badge.

## Day strip and fingerprint card

Two pictures made of bars, drawn on the server as SVG. Neither runs script.

- **Day strip.** Profile pages (`/u/<name>`) show the last seven days, one strip each,
  today last. Receipt pages (`/s/<id>`) show the day the receipt's window
  ends, for that project only. Each bar is a credited stretch, coloured by tool
  (claude-code orange, codex red, cursor blue, git yellow, anything else slate). The
  axis is the account's own clock (the UTC offset its last sync sent). The strip is
  inline SVG, so the page's content security policy is unchanged.
- **Fingerprint card.** `GET /u/<name>/fingerprint.svg` is a 1200x630 card: seven day
  strips stacked, the ember wordmark, one big number, the current streak (from 2 days)
  and the tagline. The number is the server-verified time for those seven days; if there
  is none, all server-verified time; if there is none of that either, the count of days
  with time logged. Unverified hours are never on a card. After a week with no bars it
  draws the last week that had some, with its dates. `GET /u/<name>/fingerprint.png` is the same card as a PNG
  (link previews in Slack, Discord and X don't draw SVG), drawn with `resvg` and the
  bundled Figtree Bold and ExtraBold fonts (SIL Open Font License, `crates/ember-server/assets/`). Profile
  pages point `og:image` (the PNG) and `twitter:card=summary_large_image` at it. See
  `docs/fingerprint-sample.svg` and `docs/fingerprint-sample.png`.
- **Project card.** `GET /u/<name>/<project>/card.png` (PNG only) has the project's name,
  its linked repo, its verified time (or its days, as above) and a bar of logged time for
  each of up to 60 days, ending on the last active one. Project pages point `og:image` at
  it. A name with characters outside printable ASCII is left off, because the bundled font
  can't draw it. Privacy and suspension are checked on every request, before the cache.

Profile and project pages have a **Share** button that opens the card with a copy-link
button, an image download and the README badge's Markdown.

Where the bars come from: the same session blocks as `GET /api/users/<name>/blocks`
(credited stretches only; the agent's own time is never drawn). These are what the
account's CLI *reported*. The server checks they are possible (no overlaps, none in the
future) but does not verify them against receipts, so the bars are not verified time.
Only the total on the card is: it is the server-verified time from receipts. They are shown the way
the public blocks route shows them to a stranger: **rounded out to 15 minutes**. A
private project is drawn as a grey bar with no name, no tool and no label. A suspended
or unknown account gets 404 for the card and no strip. Tools the server doesn't know
are drawn as "other", so a made-up tool name never reaches the picture. The card is
kept in memory for 5 minutes per account (at most 128 cards) and served with its own strict policy (`default-src 'none'`).

Colouring by tool on public pages is one switch, `PUBLIC_TOOL_COLOURS` in
`crates/ember-server/src/graphics.rs`. The blocks route itself hides the tool from
strangers; set the switch to `false` to match that and draw every bar in Ember orange.
