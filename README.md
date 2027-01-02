# ember

**Show you did it.**

Ember tracks the time *you* spend building with AI: steering, reading, testing and
fixing. Time an AI agent runs on its own is shown but never counted. Hours can be
backed by a receipt that a reviewer can check.

Built for Hack Club's AI time tracking bounty. 100% goes to helping treat my dad's shoulder tear. AGPL-3.0.

| Works with | How |
| --- | --- |
| Claude Code | hooks (`ember setup claude-code`) |
| Cursor | hooks (`ember setup cursor`) |
| Codex | reads `~/.codex/sessions`, no setup |
| Pi | reads `~/.pi/agent/sessions` (or `$PI_CODING_AGENT_DIR`), no setup |
| Hermes Agent | reads `state.db` in `~/.hermes` (or `$HERMES_HOME`), no setup |
| Freebuff / Codebuff | reads `~/.config/manicode` chats, no setup |
| Cline, Roo Code, Kilo Code | reads their task files, no setup (run `ember import` or wait for `report`/`sync`) |
| Cline CLI | reads `~/.cline/data/sessions`, no setup; one-off scripted runs are not counted |
| Kilo Code CLI | plugin (`ember setup kilo`) |
| T3 Code | nothing extra: it runs Claude Code and Codex, which Ember already covers |
| GitHub Copilot (VS Code, CLI) | hooks (`ember setup copilot`) |
| Gemini CLI | hooks (`ember setup gemini`) |
| opencode | plugin (`ember setup opencode`) |
| Qwen Code | hooks (`ember setup qwen`) |
| Amp | plugin (`ember setup amp`) |
| Antigravity | hooks (`ember setup antigravity`) |
| Factory Droid | hooks (`ember setup droid`) |
| Windsurf | hooks (`ember setup windsurf`) |
| JetBrains Junie CLI (not the IDE plugin) | hooks (`ember setup junie`) |
| git | post-commit hook (`ember setup git`) |
| Any of these on a server over SSH | `ember remote add HOST` ([docs/remote-servers.md](docs/remote-servers.md)) |
| Any of these inside WSL, with Ember on Windows | `ember wsl add` ([docs/wsl.md](docs/wsl.md)) |
| WakaTime / Hackatime editor plugins | `ember wakatime on` ([docs/events.md](docs/events.md#editor-time-wakatime-plugins)) |

More tools are next. Adding one is small: see [docs/contributing.md](docs/contributing.md).

## Install

macOS and Linux:

```sh
curl -fsSL https://raw.githubusercontent.com/ims-asb/ember/main/scripts/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://raw.githubusercontent.com/ims-asb/ember/main/scripts/install.ps1 | iex
```

Or build it: `cargo install --git https://github.com/ims-asb/ember ember`.
Details and status: [docs/install.md](docs/install.md). Update later with `ember update`
(`ember update --check` just looks). The command-line `ember` also updates itself
about once a day; `ember update --auto off` stops that.

From v0.2.0, the install script goes straight on to `ember setup`:
it lists the AI tools and editors it found, asks before changing them, adds
Ember's editor plugins and offers to sign you in. Set `EMBER_NO_SETUP=1` to only
install.

On macOS and Linux, if the next command says `ember: command not found`, open a
new terminal.

## Use

```sh
ember setup                          # tools, editor plugins and sign-in, asking first
ember setup all --write              # the same tools and plugins, without questions or sign-in
ember setup claude-code --write      # or one tool; shows the change first without --write
ember setup cursor --write
cd my-project && ember setup git --write
ember report --days 7
```

Signing in is optional. It gives you a public profile and receipts. If you will submit
hours to a program, sign in before you start: a receipt can't verify work from more than
6 hours before you signed in.

```sh
ember login --server https://ember.luke1i.hackclub.app --browser
ember receipt --submit    # inside a project
```

That is the public server. A program with its own server gives you its address. If
"Continue with Hack Club" does nothing on the page that opens, sign in at
<https://ember.luke1i.hackclub.app/auth/login> and run the command it shows you.

```
Ember report (last 7 days)

project                        you  inferred    AI alone  prompts
my-game                     1h 12m       24m      2h 03m       41
```

`you` is credited time. `inferred` is the part of it that came from reading and
deciding after the agent stopped. `AI alone` is not credited. `ember explain --web`
shows each stretch of time, whether it counted, and why.

Each project gets a public page at `/u/<name>/<project>` with its time, a chart,
its receipts and its repo. Profile and project pages update every 30 seconds.

Other commands:

| Command | What it does |
| --- | --- |
| `ember move --from OLD --to NEW` | puts time logged under the wrong project under the right one; `--date YYYY-MM-DD` with `--start HH:MM` and `--end HH:MM` moves part of it, `ember move list` shows moves, `ember move undo` takes one back. The log is never edited, and time on a submitted receipt stays put |
| `ember missing [--date YYYY-MM-DD] [--start HH:MM] [--end HH:MM]` | says why time isn't there: you were paused, a tool isn't connected, a rule held it back. `--send` reports it to whoever runs your Ember server, and the answer shows up here ([what is sent](docs/privacy.md)). It never adds time |
| `ember map [FILE]` | guesses which files your hours went into, and how much of that you changed again later. `--web` draws it as a page. Only for you: it never adds time and nothing is sent ([how](docs/how-time-is-counted.md#which-files-your-hours-went-into)) |
| `ember verify` | checks your local log was not edited |
| `ember auto [on\|off activity\|hackatime\|hand-coding\|hand-edits]` | lists the automatic things and turns each on or off. `activity` counts reading and coding by hand while you use the keyboard or mouse in a coding app ([how](docs/how-time-is-counted.md#reading-and-coding-by-hand), [what it sees](docs/privacy.md#keyboard-and-mouse-use-on-by-default)). It is on by default, once Ember has told you about it. `hand-coding` (code you write with no AI tool in use) and `hand-edits` (code you write between prompts) are on by default too, after the same notice ([how](docs/how-time-is-counted.md#coding-by-hand-between-prompts)). `hackatime` starts a day after Ember told you about it, or at once with `ember auto on hackatime`, and adds the Hackatime time Ember didn't see to one total, with no minute counted twice ([how](docs/how-time-is-counted.md#one-total-with-hackatime)). It is labelled and never counts as verified. Projects only Hackatime has show as "Private project" on your profile until you run `on` yourself. `off` deletes it from the server |
| `ember auto on\|off hackatime-send --project NAME` | sends the hours Ember credits you for a project to your own Hackatime, for programs that read only Hackatime. Off by default, and only on servers that allow it ([how](docs/how-time-is-counted.md#sending-hours-to-hackatime)) |
| `ember wakatime on\|off\|status` | sends the time from editor WakaTime/Hackatime plugins to your Ember server and on to Hackatime, or wherever it went before (edits your WakaTime config; `off` puts the old settings back; `status` also shows today's Hackatime total, read on your computer and not sent to Ember) |
| `ember devices [remove ID_PREFIX]` | lists the computers you sync from (a short label and last-sync time each; ids are random and kept in `~/.ember/device`; only you can see them), or retires one (up to 10 are active at a time; retiring keeps its counted time) |
| `ember remote add HOST`, `ember remote` | counts the AI agents you run on a server over SSH, on one timeline with this computer so nothing counts twice ([docs/remote-servers.md](docs/remote-servers.md)) |
| `ember wsl add`, `ember wsl` | on Windows: counts the AI tools you run inside WSL, on one timeline with Windows, without starting WSL or keeping it awake ([docs/wsl.md](docs/wsl.md)) |
| `ember leaderboard join\|leave\|status` | show up on the public daily and weekly boards and count in the public totals (you are off them until you join) |
| `ember leaderboard join\|leave\|status PROGRAM` | the same for one program's weekly board, which ranks days worked, not hours |
| `ember doctor` | checks that tracking works and says how to fix what doesn't |
| `ember pause`, `ember resume` | stop recording your time, then start again. `--for 1h` or `--for tomorrow` resumes on its own |
| `ember status` | shows whether Ember is recording and what it has seen today |
| `ember apps [add\|remove APP] [--project NAME]` | (newer than v0.1.2) count the time you work in art apps you choose: Blender, Krita, Aseprite, GIMP and more ([how](docs/how-time-is-counted.md#art-apps)). Also makes Ember start with your computer while any is chosen |
| `ember exclude [FOLDER]`, `ember exclude --list`, `ember include [FOLDER]` | keep a folder out of your time, list the excluded folders, or put one back |
| `ember lookback` | shows the hours you worked with Claude Code before you had Ember, from the files it keeps. Never verified, and never in a report, sync or receipt ([how](docs/how-time-is-counted.md#before-you-had-ember)) |
| `ember tokens on\|off`, `ember tokens [--days N]` | show local token counts per model with an estimated cost (never uploaded), or turn that off |
| `ember import` | reads new Codex, Cline, Roo Code, Kilo Code, Pi, Hermes and Freebuff sessions now |
| `ember account export`, `ember account delete` | save everything the server holds about you as JSON, or delete your server account (your local log stays) |
| `ember journal` | drafts a devlog from your work, saved locally |
| `ember export` | prints exactly what a sync would send |
| `ember login`, `ember sync` | connect to a server (`ember login --server URL --browser` signs in with Hack Club in your browser, no token to copy) and send daily totals, plus session blocks (start and end times, so pages can show when in the day you worked) |
| `ember recap` | last week (or this one so far) day by day and by project; `--date` picks another week. The same view is at `/recap/<name>` on your server |
| `ember goal` | shows progress; `ember goal set 2` sets 2 hours a day, `--weekly` and `--project NAME` change that, `ember goal clear` removes goals (kept on this computer) |
| `ember private on\|off` | hide a project's name on your public profile |
| `ember link [GITHUB_URL]` | link a project to its GitHub repo, so receipt pages link the commits |
| `ember receipt` | builds proof for submitted hours (`--submit` shows what will be public and asks first) |
| `ember token rotate` | get a new token; the old one stops working |
| `ember logout [--revoke]` | forget your token here; `--revoke` also turns it off on the server |

The server shows when you worked at `GET /api/users/{user}/blocks?from=YYYY-MM-DD&to=YYYY-MM-DD`
(public, but times are rounded to 15 minutes and `tool` is left out; your own token or a program key gets exact times; private projects show as "Private project"). See `docs/events.md`.

## Troubleshooting

Run `ember doctor`. It prints one line per check (`✓` works, `✗` broken, `–` not
set up), with a fix under anything that fails: login and token, each tool's hook
and whether it still points at this `ember`, Codex sessions, the log's chain, the
last sync, a stuck lock file, free disk space, and (on Mac and Linux) that
`~/.ember` is private. It exits 1 when an essential check fails.

## Docs

- [Performance](docs/performance.md)
- [Install](docs/install.md)
- [First run, start to finish](docs/first-run.md)
- [How time is counted](docs/how-time-is-counted.md)
- [Privacy: what is and isn't stored](docs/privacy.md)
- [Reviewer guide: auditing receipts](docs/reviewing-receipts.md)
- [Server and API](docs/api.md)
- [Hosting on Hack Club Nest](docs/hosting.md)
- [Adding Ember to a program that reads Hackatime](docs/add-to-your-program.md)
- [Running a program (rosters, approvals, totals)](docs/programs.md)
- [Contributing and tool plugins](docs/contributing.md)
- [Event format](docs/events.md)
- [What's honest about Ember: known limits](docs/known-limits.md)

## Layout

```
crates/ember-core    events, credit rules, hash-chained ledger, receipts (no I/O)
crates/ember         the `ember` command and local agent
crates/ember-server  accounts, sync, profiles, receipt pages (axum + SQLite)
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

The desktop app reminds you once, in the evening (17:00 to 21:00 on your clock), if a
streak of two days or more would end at midnight. It is worked out from this computer's
log alone, stays quiet while tracking is paused, and has an off switch on the setup screen.
