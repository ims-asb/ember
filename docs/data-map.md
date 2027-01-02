# Data map

Every piece of data Ember touches, where it lives, and who can see it. Written
from the code on the `deploy` branch. Plain-language summary: [privacy.md](privacy.md).
Not legal advice.

## Local (your computer)

| Data | Where | Notes |
|---|---|---|
| Event: time, project, tool, kind | `~/.ember/ledger.jsonl` | Hash-chained. Events of an AI tool can carry a session number: a salted hash of the session's id, to tell two sessions apart. Prompts add chars, words, generic flag and a salted SimHash and a salted MinHash of its content words (no text). |
| Server address and token | `~/.ember/config.json` | Private file mode. |
| Server seals | `~/.ember/seals.jsonl` | Signed by the server on each sync. |
| Device id | `~/.ember/device` | Random, private file mode. Sent with every sync so the server can tell your computers apart. Never shown publicly. |
| Submitted receipts | `~/.ember/submitted.jsonl` | Project, window, time and device id of each receipt sent from here, so `ember move` leaves that time alone. |
| Move waiting to sync | `~/.ember/resend_from` | How far back the next sync has to reach. |
| SimHash salt | `~/.ember/simhash_salt` | Random, private file mode. Never sent anywhere. |
| Update notice | `update_check.json`, `update_tried`, `update_notice_off`, `auto_update_off`, `auto_update_tried`, `auto_updated`, `auto_update_told` | The latest version seen, when it was last looked up or installed, what you were told, and the off switches. |
| Hours from before Ember | Nowhere: shown by `ember lookback` | Worked out from Claude Code's own session files and your git commits each time you ask. Not stored, not uploaded. |
| Token stats switch | `tokens_off` | Marker that you turned them off. Counts are read from the AI tools' own logs on demand and never stored or uploaded. |
| Browser tick timer | `browser_last`, `native-host.sh` (Windows: `native-host-chrome.json`, `native-host-firefox.json`) | Time of the last browser tick, and what the browser needs to start `ember`: a one-line launcher, or on Windows a manifest that registry keys under `HKEY_CURRENT_USER` point to. |
| Hackatime switch and state | `control.json` (`hackatime`, `hackatime_told`), `hackatime.json` | Whether it is on, when you were told it would be, whether the server does the reading, whether it came by itself or you turned it on, and which pauses the server was told about. With an older server also Hackatime's user number, when it was last read, the last error text (never the key), and how far back history has been sent, and a mark if the server still has to delete your totals. The Hackatime key stays in your WakaTime config. |
| Sending hours to Hackatime | `hackatime-send.json` | Only if you ran `ember auto on hackatime-send`. Whether this computer sends, when it last tried and how it went. Never your key. |
| Editor time passed on | `wakatime-relay.json`, `wakatime-relay.lock`, `wakatime-queue/`, `wakatime-backup.json`, one startup entry for your user | Only if you ran `ember wakatime on`. Your WakaTime settings from before, with the key for Hackatime or whichever place you used, a key that only works on this computer, and requests that place or Ember hasn't answered yet, as the plugin wrote them (file paths and branches included). Private file mode. A request is deleted once it is taken. The key is sent to its own place only. |
| Art apps you chose | `control.json` (`apps`), `activity-watch.lock`, one startup entry for your user | Only if you added one. The app's id and the project you gave it. The entry runs `ember apps start`. Never sent. |
| Hand edits switch and notes | `control.json` (`hand_edits`, `hand_coding`, `hand_told`), `hand-edits/`, `hand-watch.lock` | The two switches and whether you were told. For each git repository you used lately: its folder, project name, when an AI tool was last used and when you last did something there, and hashed ids of agent sessions still working. Deleted after 30 days (30 minutes with `hand-coding` off) or when you turn hand edits off. Never sent. |
| Activity switch | `control.json` (`activity`, `activity_told`, `activity_more`), `activity_excluded`, `activity_at_work`, `activity-watch.lock`, one startup entry for your user | Whether reading and hand coding count, whether you were told, and a lock while the process runs. The entry (`ember apps start`) is there while coding with no AI around counts. `activity_at_work` is the time you last used a coding app: a time only, never sent. When you were active goes into the log as seconds, labelled `own-program` when it was the project's own program. The app in front and the one under the mouse are never stored. `activity_excluded` is the time you last did something in an excluded folder, so that work isn't counted for another project: a time only, not which folder. |
| Servers over SSH | `remotes.json`, `remote_pauses.json`, `ssh_hosts.json`; on the server `remote_reader.json` | Host names (also of servers you were seen using, for 30 days, or said no to), how far each log was read, the last error, and when Ember was paused. Private file mode, never sent. The server keeps only a hash of your computer's random device id. |
| WSL distros | on Windows `wsl.json`, `wsl/` and `remote_pauses.json`; in the distro `wsl_link.json`, `wsl_mirror.json` and `remote_reader.json` | The distro's name and user, how far each was read, the last error. `wsl/` holds the events a distro logged that Windows has yet to read: the same lines as in the log. In the distro: where that folder is, your Windows home folder, and the clock difference. Private file mode, never sent. |
| Progress and timers | `codex.json`, `junie_project.json` (the last Junie project name and when), `last_auto_sync`, `token_revoked`, `ledger.lock` | Bookkeeping only. |
| Claude Code session notes | `claude-sessions/` | One small file a session, so Ember can tell your prompts from ones Claude Code sends itself: the project name, whether Claude is working, when it last asked you something or asked for permission, and salted hashes of scheduled prompts. Never the text. Deleted after 7 days without use. Never sent. |
| AI sessions running now | `running/` | One small file while a session works: its process id, project, tool, when it began and where its transcript is (only the time that file was last written is read). Deleted when it stops. Never sent. |
| Copilot, Gemini and Qwen session notes | `tool-sessions/` | One small file a session: when you last prompted it, and when it last asked you something or asked for permission. Never any text. Deleted after 7 days without use. Never sent. |
| Why did this count? page | `~/.ember/explain.html` | Made from the local log when you run `ember explain --web`. Private file mode. Never uploaded. |
| Time map page | `~/.ember/map.html` | File names, time and commit messages of one project, made from git, the local log and Claude Code's session files when you run `ember map --web`. Private file mode. Never uploaded. |
| Devlog drafts | `~/.ember/journal/<project>/` | From local credit and git commit subjects. Never uploaded. |
| Timelapses | `~/.ember/kindle/` | Only if you ran `ember kindle record`. Pictures, log and videos stay here. `links.json` has the addresses of timelapses you shared, in private file mode, never sent. `share.mp4` is there only while `ember kindle share` asks you. |
| Read check | `~/.ember/read-check.json` | Per project and day: how many AI lines you committed and how many had been on your screen in VS Code. Kept 91 days. Sent only with `ember receipt --read-check`. |
| Read check marks | VS Code's own storage for the folder | Scrambled codes of new lines, not the lines. Never sent, and `ember` doesn't get them. |
| Terminal tries | `~/.ember/tries.jsonl` | Only after `ember setup terminal --write`. When you ran your program, tests, a build or a board flash, in which project, how long it took and whether it failed. Never the command. Kept 91 days. Only counts are sent, with `ember receipt --tries`. |
| Terminal hook | `~/.ember/terminal.sh`, and one line in `~/.zshrc`, `~/.bashrc` or `~/.bash_profile` | Made by `ember setup terminal --write`. |
| Where the program is | `~/.ember/program` | Written when `ember setup` adds an editor plugin, so the plugin can find `ember` or the desktop app. Never sent. |
| Hook backups | `<file>.ember-backup` next to each tool's settings | Made by `ember setup --write`. |

Read but not kept: the prompt text in hook payloads (counted, dropped), Codex
session files (`~/.codex/sessions`: prompt counts, finished turns and folder
name only), commit message trailers (checked for an AI co-author, not stored).

## Sent on sync (`ember login` first, then automatic every 5 min or `ember sync`)

| Field | Example |
|---|---|
| date (UTC), project | `2026-12-04`, `my-game` |
| credited, inferred and AI-alone seconds | numbers |
| prompt count, generic prompt count | numbers |
| work blocks: start, end, project, tool, and you / inferred / AI alone | `1798159408`, `1798159479`, `my-game`, `claude-code`, `human` |
| time zone offset from UTC | minutes |
| log entry count, latest log hash | number, hash |
| device id | random 32 hex characters, the same every time from this computer |

Unless you turned it off (`ember auto off hackatime`), starting a day after Ember told you: the server reads your public Hackatime time from Hackatime itself, by your Slack id, and your computer sends only the start and end of each time you paused Ember. With an older server your computer does it instead: all your past Hackatime days back to 2020-01-01 are sent once (a window at a time, at most 400 rows per upload), then each sync sends your Hackatime daily totals for the last two days, to a separate route (`/api/external/hackatime`): date, project name, seconds, and your Hackatime user number. Never the Hackatime key.

The server rejects days from before the account existed or over a month back.
Source: `crates/ember/src/sync.rs`, `crates/ember-server/src/api.rs` (`sync`).

## Sent on receipt submit (`ember receipt --submit` only)

- Chosen project: every event with timestamp, kind, prompt counts and, for edits and commits, lines added, lines removed and bytes changed.
- For events of an AI tool, a session number: a 32-bit hash of the tool's session id, salted with a random value that never leaves the computer. It shows which events came from the same AI session, not which session that was. It is public with the rest of the receipt, unless the project is private.
- When you used the keyboard or mouse in a coding app, as stretches of seconds in the chosen project, unless you turned that off. Not which app, except that time in the project's own program is labelled `own-program`.
- The same for art apps you chose yourself, each with the app's name.
- Same project, git commits in the window: hash, time, subject line.
- Other projects in that stretch: hash links only (no names, kinds or counts). The exception is time you moved here with `ember move`: those events are sent like the project's own, with the name of the project they were logged under. If that project is private, the public JSON leaves the events out.
- Events you moved away from the chosen project, without the new project's name.
- Seals from earlier syncs.
- With `--read-check`: two numbers, AI lines committed and how many had been on your screen in VS Code.
- With `--tries`: how many runs your terminal noted, how many failed, how many of those worked later, and for the one that failed most often: tests, program or board, how many times, over how many minutes, and whether it worked.

Stored whole as JSON and shown at `/s/<id>`. Source: `ember-core/src/receipt.rs`.

## Sent by `ember missing --send` only

The day, start and end time, your note, and short fixed facts: Ember version, system, connected
tools, minutes counted, and the kinds of reason found. No project or folder names.
Source: `ember/src/missing.rs`.

## Sent by `ember kindle share` only

One timelapse video you were just shown, after you type `share`: no sound, no camera
pictures, no session name or app list. With it go its SHA-256 and the days to keep it.
Source: `crates/ember/src/kindle_share.rs`, `crates/ember-server/src/timelapse.rs`.

## Server tables

| Table | Holds |
|---|---|
| `users` | username, token hash, created time, last sync time, Hack Club id |
| `days` | per project per day totals from sync |
| `blocks` | start, end, project, tool and kind of each work block, per computer |
| `syncs` | time, device, entry count, head hash of each sync |
| `devices` | per computer: its random id, first and last sync time, whether it was retired (owner only) |
| `device_days` | each computer's own day rows (`days` is their sum) |
| `private_projects` | project names you marked private |
| `project_repos` | repo URL you linked |
| `submissions` | the full receipt and the server's review of it |
| `heartbeats` | editor plugin only: time, project, category, is_write |
| `editor_days` | rolled-up editor seconds |
| `external_days`, `external_accounts` | Hackatime daily totals your computer reported, and your Hackatime user number. Never added to a total |
| `hackatime_links`, `hackatime_spans`, `hackatime_pauses` | only with one total on: whether project names only Hackatime has may show, when you paused Ember, when Hackatime was last read and how it went; start, end and project of each stretch of time Hackatime has for you, AI coding left out. How it went is shown only to you and to programs with a key |
| `hackatime_send`, `hackatime_sent` | only if you send hours to Hackatime: the projects you chose and since when; start, end, day and project of each stretch sent, or left out for good (Hackatime had it, or an earlier day had too much there). Kept until the account is deleted. Never public |
| `timelapses` | only for timelapses shared as a link: a hash of the link, owner, size, length, the file's SHA-256, when it was shared and when it is deleted. The videos are files in `timelapses/` next to the database, named by the link's hash, and never in a backup |
| `missing_reports` | only reports you sent with `ember missing --send`: what is listed above, when, and the answer |
| `program_keys` | name and key hash for YSWS programs (operators, not users) |
| `program_requests` | only if you asked for a program at `/programs`: its name, short name, link and what you wrote, your Hack Club id and Slack id, what was decided, when, and the Slack id of who decided |
| `organizer_sessions` | only while you are signed in at `/programs` (an hour at most): a hash of the cookie, your Hack Club id and Slack id |
| `settings` | server settings, including the seal key |

Never stored from heartbeats: file path or URL, line number, branch.
Hack Club sign-in: scopes `name slack_id`. The Hack Club id, the Slack id (`users.slack_id`) and
a username made from the first name are kept; the name is not.

## Who can see what

| Who | Sees |
|---|---|
| Anyone on the internet | Profile (and Hackatime hours, labelled, unless the person turned that off; names of projects only Hackatime has show as "Private project" until the person chooses to show them), per-project daily hours, when in the day they worked (rounded to 15 minutes), verified hours, last sync, linked repo, receipt list and pages (including hours per tool name), JSON versions; three totals for all public (opted-in) accounts together (hours, hours this week, number of accounts) at `/.well-known/trackertracker.json` |
| Anyone with a timelapse's link | That video, your username, and when it was shared and will be deleted |
| A receipt reviewer | Project name, commit subjects, claimed vs recomputed hours, prompt counts, holds and notes |
| A program with a key | For anyone on the server: per-user stats, the exact start and end of work blocks, project names (private ones show "Private project"). Keys are made by the server operator, or by an organizer the operator approved |
| The server operator | The database above, and shared timelapses while they exist |
| Nobody | Prompt text, code, files (never sent; a timelapse you share shows what was on your screen) |

## Retention and deletion

- Local: until you delete `~/.ember`.
- Server: raw `heartbeats` rows are pruned after 45 days (`editor_days` keeps
  the totals). `external_days` and `hackatime_spans` are not pruned by age: they stay until the person turns Hackatime reading off or deletes the account. Shared timelapses are deleted after 1 to 30 days (14 unless you say), checked every 10 minutes. Nothing else expires: no code deletes `days`, `syncs` or
  `submissions`.
- Token controls exist (`ember logout --revoke`, `ember token rotate`, which
  call `/api/token` and `/api/token/rotate`). They don't delete data.
- Account deletion (`ember account delete`) and export (`ember account export`) are built. Backups keep a deleted account for up to 14 more days.

## Open items

Things the code does that the docs and landing page should not claim yet, plus
questions for a Hack Club adult or lawyer.

1. **Private projects leak on the JSON receipt.** `GET /api/submissions/<id>`
   returns `project` and every commit subject even when the project is private.
   Only the HTML page hides it. Fix before saying "private" without a caveat.
2. **Hours stay public for private projects.** Only the name is hidden; the
   hours and daily chart still count. A very small number of projects can be
   guessed from context.
3. **Receipts are listed on public project pages**, so they are not "only if
   you have the link". (They are for private projects.)
4. **No retention limit** for accounts nobody uses any more. (People can export
   and delete their own account.)
5. **Username comes from the user's first name** and the profile is public by
   default. Minors: needs a notice at sign-in and possibly a different default.
6. **Project name is the folder name**, or the home folder name outside a git
   repo (can be someone's real name or username). It is uploaded and public.
7. **Commit subjects and the repo URL are public** once submitted or linked.
8. **Landing page loaded Google Fonts**, which tells Google a visitor's IP.
   Fixed in the site PR (font is served from the site).
9. **Request logs** at the host (Nest or Fly.io) are not documented here.
10. **The old landing copy listed "tool names" and "commit times" as sent on
    sync.** Neither is in the sync payload; both only go out in a receipt.
    Fixed in the site PR.
11. **Auto-sync is on by default after login.** Say so at login.
12. **Minors and consent:** COPPA (under 13) and GDPR (under 16 in some
    countries) may apply, and Hack Club's own rules on youth data should be
    checked. Someone at Hack Club should confirm who is the data controller and
    who handles deletion requests.
13. **Licence/AGPL and hosting:** if other hosts run Ember servers, each one
    keeps its own copy of this data and needs its own policy.
