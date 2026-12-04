# Ember

Passive, privacy-friendly time tracking for building with AI. Ember counts the time
**you** spend steering, reading, testing and fixing, not the time an AI agent runs
on its own.

Built for Hack Club's AI time tracking bounty. Licensed under AGPL-3.0.

> Status: early development. The local agent, Claude Code, Cursor and git hooks work;
> the server, dashboard and more plugins are next.

## Try it

```sh
cargo build --release
./target/release/ember setup claude-code --write   # adds Ember's hooks to ~/.claude/settings.json
./target/release/ember setup cursor --write        # adds them to ~/.cursor/hooks.json
cd my-project && ember setup git --write           # your commits count as your own work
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

## Privacy

- Prompt text is counted (characters, words, whether it is a low-effort "continue")
  and then dropped. It is never written to disk.
- No code, file contents, window titles or screenshots.
- Everything stays on your computer for now.

## How time is counted

See [docs/events.md](docs/events.md). In short: your actions earn the time between
them, reading the agent's answer counts for up to 5 minutes, and time the agent
runs alone never counts.

## Layout

```
crates/ember-core   events, credit rules, hash-chained ledger (no I/O)
crates/ember        the `ember` command and local agent
docs/               event format and rules
```

## License

[AGPL-3.0](LICENSE)
