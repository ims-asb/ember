# stoke

**Show you did it.**

Stoke tracks the time *you* spend building with AI: steering, reading, testing and
fixing. Time an AI agent runs on its own is shown but never counted. Hours can be
backed by a receipt that a reviewer can check.

Built for Hack Club's AI time tracking bounty. 100% goes to helping treat my dad's arm pain. AGPL-3.0.

| Works with | How |
| --- | --- |
| Claude Code | hooks (`stoke setup claude-code`) |
| Cursor | hooks (`stoke setup cursor`) |
| Codex | reads `~/.codex/sessions`, no setup |
| Pi | reads `~/.pi/agent/sessions` (or `$PI_CODING_AGENT_DIR`), no setup |
| Hermes Agent | reads `state.db` in `~/.hermes` (or `$HERMES_HOME`), no setup |
| Freebuff / Codebuff | reads `~/.config/manicode` chats, no setup |
| Cline, Roo Code, Kilo Code | reads their task files, no setup (run `stoke import` or wait for `report`/`sync`) |
| T3 Code | nothing extra: it runs Claude Code and Codex, which Stoke already covers |
| GitHub Copilot (VS Code, CLI) | hooks (`stoke setup copilot`) |
| Gemini CLI | hooks (`stoke setup gemini`) |
| opencode | plugin (`stoke setup opencode`) |
| Qwen Code | hooks (`stoke setup qwen`) |
| Amp | plugin (`stoke setup amp`) |
| Antigravity | hooks (`stoke setup antigravity`) |
| git | post-commit hook (`stoke setup git`) |
| WakaTime / Hackatime editor plugins | point `api_url` at an Stoke server ([docs/events.md](docs/events.md#editor-time-wakatime-plugins)) |

More tools are next. Adding one is small: see [docs/contributing.md](docs/contributing.md).

## Install

macOS and Linux:

```sh
curl -fsSL https://raw.githubusercontent.com/ims-asb/stoke/main/scripts/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://raw.githubusercontent.com/ims-asb/stoke/main/scripts/install.ps1 | iex
```

Or build it: `cargo install --git https://github.com/ims-asb/stoke stoke`.
Details and status: [docs/install.md](docs/install.md). Update later with `stoke update`
(`stoke update --check` just looks).

## Use

```sh
stoke setup all --write              # every supported tool found in your home folder
stoke setup claude-code --write      # or one tool; shows the change first without --write
stoke setup cursor --write
cd my-project && stoke setup git --write
stoke report --days 7
```

```
Stoke report (last 7 days)

project                        you  inferred    AI alone  prompts
my-game                     1h 12m       24m      2h 03m       41
```

`you` is credited time. `inferred` is the part of it that came from reading and
deciding after the agent stopped. `AI alone` is not credited.

Each project gets a public page at `/u/<name>/<project>` with its time, a chart,
its receipts and its repo. Profile and project pages update every 30 seconds.

Other commands:

| Command | What it does |
| --- | --- |
| `stoke verify` | checks your local log was not edited |
| `stoke wakatime on\|off\|status` | points editor WakaTime/Hackatime plugins at your Stoke server (edits `~/.wakatime.cfg`; `off` puts the old settings back) |
| `stoke devices [remove ID_PREFIX]` | lists the computers you sync from (a short label and last-sync time each; ids are random and kept in `~/.stoke/device`; only you can see them), or retires one (up to 10 are active at a time; retiring keeps its counted time) |
| `stoke leaderboard join\|leave\|status` | show up on the public daily and weekly boards (you are off them until you join) |
| `stoke doctor` | checks that tracking works and says how to fix what doesn't |
| `stoke pause`, `stoke resume` | stop recording your time, then start again |
| `stoke status` | shows whether Stoke is recording and what it has seen today |
| `stoke exclude [FOLDER]`, `stoke exclude --list`, `stoke include [FOLDER]` | keep a folder out of your time, list the excluded folders, or put one back |
| `stoke tokens on\|off`, `stoke tokens [--days N]` | opt in to local token counts per model (never uploaded), then show them |
| `stoke import` | reads new Codex, Cline, Roo Code, Kilo Code, Pi, Hermes and Freebuff sessions now |
| `stoke account export`, `stoke account delete` | save everything the server holds about you as JSON, or delete your server account (your local log stays) |
| `stoke journal` | drafts a devlog from your work, saved locally |
| `stoke export` | prints exactly what a sync would send |
| `stoke login`, `stoke sync` | connect to a server (`stoke login --server URL --browser` signs in with Hack Club in your browser, no token to copy) and send daily totals, plus session blocks (start and end times, so pages can show when in the day you worked) |
| `stoke goal` | shows progress; `stoke goal set 2` sets 2 hours a day, `--weekly` and `--project NAME` change that, `stoke goal clear` removes goals (kept on this computer) |
| `stoke private on\|off` | hide a project's name on your public profile |
| `stoke link [GITHUB_URL]` | link a project to its GitHub repo, so receipt pages link the commits |
| `stoke receipt` | builds proof for submitted hours (`--submit` shows what will be public and asks first) |
| `stoke token rotate` | get a new token; the old one stops working |
| `stoke logout [--revoke]` | forget your token here; `--revoke` also turns it off on the server |

The server shows when you worked at `GET /api/users/{user}/blocks?from=YYYY-MM-DD&to=YYYY-MM-DD`
(public, but times are rounded to 15 minutes and `tool` is left out; your own token or a program key gets exact times; private projects show as "Private project"). See `docs/events.md`.

## Troubleshooting

Run `stoke doctor`. It prints one line per check (`✓` works, `✗` broken, `–` not
set up), with a fix under anything that fails: login and token, each tool's hook
and whether it still points at this `stoke`, Codex sessions, the log's chain, the
last sync, a stuck lock file, free disk space, and (on Mac and Linux) that
`~/.stoke` is private. It exits 1 when an essential check fails.

## Docs

- [Performance](docs/performance.md)
- [Install](docs/install.md)
- [First run, start to finish](docs/first-run.md)
- [How time is counted](docs/how-time-is-counted.md)
- [Privacy: what is and isn't stored](docs/privacy.md)
- [Reviewer guide: auditing receipts](docs/reviewing-receipts.md)
- [Server and API](docs/api.md)
- [Hosting on Hack Club Nest](docs/hosting.md)
- [Running a program (rosters, approvals, totals)](docs/programs.md)
- [Contributing and tool plugins](docs/contributing.md)
- [Event format](docs/events.md)
- [What's honest about Stoke: known limits](docs/known-limits.md)

## Layout

```
crates/stoke-core    events, credit rules, hash-chained ledger, receipts (no I/O)
crates/stoke         the `stoke` command and local agent
crates/stoke-server  accounts, sync, profiles, receipt pages (axum + SQLite)
docs/                documentation
```

## License

[AGPL-3.0](LICENSE)

## Live dashboard, streaks and goals

`/u/{user}` updates the moment that account syncs (server-sent events, no polling).
It shows a streak (days with 10 minutes or more of your own time, in your own time zone),
optional daily and weekly goals, and a Monday to Sunday week of 24-hour strips.

- `GET /api/users/{user}/live` event stream, one `stats` event per update
- `GET /api/users/{user}/stats` the same numbers as JSON
- `PUT /api/goals` with a token: `{"daily_secs": 7200, "weekly_secs": 36000}`; 0 turns a goal off
