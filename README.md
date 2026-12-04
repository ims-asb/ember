# Ember

Passive, privacy-friendly time tracking for building with AI. Ember counts the time
**you** spend steering, reading, testing and fixing, not the time an AI agent runs
on its own.

Built for Hack Club's AI time tracking bounty. Licensed under AGPL-3.0.

> Status: early development. Claude Code, Cursor, Codex, GitHub Copilot, Gemini CLI, opencode and git work.

## Try it

```sh
cargo build --release
./target/release/ember setup claude-code --write   # adds Ember's hooks to ~/.claude/settings.json
./target/release/ember setup cursor --write        # adds them to ~/.cursor/hooks.json
./target/release/ember setup copilot --write       # VS Code Copilot and Copilot CLI: ~/.copilot/hooks/ember.json
./target/release/ember setup gemini --write        # adds them to ~/.gemini/settings.json
./target/release/ember setup opencode --write      # installs ~/.config/opencode/plugins/ember.js
cd my-project && ember setup git --write           # your commits count as your own work
# Codex needs no setup: Ember reads ~/.codex/sessions on its own.
# ...build something for a while...
./target/release/ember report --days 7
ember journal                                      # drafts today's devlog from your work
./target/release/ember verify
```

```
Ember report (last 7 days)

project                        you  inferred    AI alone  prompts
my-game                     1h 12m       24m      2h 03m       41
```

Without `--write`, `setup` only shows what it would change. With it, Ember merges into
your existing settings, keeps a `.ember-backup` copy, and is safe to run twice.

## Auto-journal

`ember journal` drafts a devlog entry for the project you're in: your credited time,
how long the AI ran on its own, your prompt count, and today's commit messages, plus
a few questions to fill in (what broke, what you tried, what's next). It's saved to
`~/.ember/journal/<project>/` for you to edit. Nothing is uploaded.

## Server

`crates/ember-server` is the central server: accounts, sync and public profiles.

```sh
EMBER_OPEN_SIGNUP=1 cargo run --release -p ember-server   # http://127.0.0.1:8787
curl -X POST localhost:8787/api/signup -H 'content-type: application/json' -d '{"username":"luke"}'
EMBER_TOKEN=<token from signup> ember login --server http://127.0.0.1:8787   # or leave it out and paste when asked
                                                           # (--token works too, but lands in shell history)
ember sync                                                 # sends the last 7 days of totals
open http://127.0.0.1:8787/u/luke                          # public profile
```

The server only ever receives what `ember export` prints. It rejects impossible
numbers (over 24 hours a day, future dates) and logs that shrink between syncs.

Each project has its own page at `/u/<name>/<project>` (JSON at
`/api/users/<name>/projects/<project>`): time, a chart, the receipts and the repo.
Link a project to its GitHub repo so receipt pages link the commits:

```sh
ember link                      # uses this folder's `origin` remote if it is on GitHub
ember link https://github.com/owner/name --project my-game
```

Profile and project pages update on their own every 30 seconds (without JavaScript
they reload every minute).

## Privacy

- Prompt text is counted (characters, words, whether it is a low-effort "continue")
  and then dropped. It is never written to disk.
- No code, file contents, window titles or screenshots.
- Everything stays on your computer for now.

## How time is counted

See [docs/events.md](docs/events.md). In short: your actions earn the time between
them, reading the agent's answer counts for up to 5 minutes (less if you only send a short prompt next), and time the agent
runs alone never counts.

## Troubleshooting

Run `ember doctor`. It prints one line per check, with a fix under anything that
fails:

- `✓` works, `✗` broken, `–` not applicable or not set up (fine if you don't use that tool).
- It checks your login and token (asks the server, gives up after 5 seconds),
  each tool's hook and whether it still points at this `ember`, Codex sessions,
  that your log's chain is intact, the last sync, a stuck lock file, free disk
  space, and (on Mac and Linux) that `~/.ember` is private.
- It exits 0 when the essentials pass (logged in, token accepted, log intact,
  at least one tool tracked, no stale hook paths) and 1 otherwise.

Common fixes: "doesn't accept your token" means sign in again and run
`ember login`; "points at an old ember location" means run the `ember setup ...
--write` line it shows.

## Layout

```
crates/ember-core   events, credit rules, hash-chained ledger (no I/O)
crates/ember        the `ember` command and local agent
crates/ember-server accounts, sync and public profiles (axum + SQLite)
docs/               event format and rules
```

## License

[AGPL-3.0](LICENSE)

## Install

macOS and Linux:

```sh
curl -fsSL https://raw.githubusercontent.com/ims-asb/ember/main/scripts/install.sh | sh
```

Windows (PowerShell, no admin needed):

```powershell
irm https://raw.githubusercontent.com/ims-asb/ember/main/scripts/install.ps1 | iex
```

Both download a single small binary (about 2 MB) from the latest release, check
its SHA-256, and print the `ember setup` commands for your AI tools. Linux builds
are static, so they run on old distros too.
