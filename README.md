# Ember

Passive, privacy-friendly time tracking for building with AI. Ember counts the time
**you** spend steering, reading, testing and fixing, not the time an AI agent runs
on its own.

Built for Hack Club's AI time tracking bounty. Licensed under AGPL-3.0.

> Status: early development. The local agent and Claude Code hook work; the server,
> dashboard and other plugins are next.

## Try it

```sh
cargo build --release
./target/release/ember setup claude-code   # prints hooks to add to ~/.claude/settings.json
# ...use Claude Code for a while...
./target/release/ember report --days 7
./target/release/ember verify
```

```
Ember report (last 7 days)

project                        you  inferred    AI alone  prompts
my-game                     1h 12m       24m      2h 03m       41
```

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
