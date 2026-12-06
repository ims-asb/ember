# Contributing

Thanks for helping. Stoke is AGPL-3.0, so contributions are too.

## Build and test

```sh
cargo test --workspace      # same as CI (Linux, macOS, Windows)
cargo run -p stoke -- --help
```

## Ground rules

- **Never store prompt text, code or file contents.** Count it and drop it. A test
  in `crates/stoke/src/hooks.rs` checks this for hooks. Add the same kind of test
  for anything new.
- **A hook must never break the user's tool.** Errors are printed, never fatal.
- **Agent activity never earns credit.** Only human events do.
- Credit rules live in one place, `crates/stoke-core/src/credit.rs`. Change a rule
  with a test, and update [how-time-is-counted.md](how-time-is-counted.md).

## Adding a tool integration

A plugin turns "something happened" into an event ([events.md](events.md)). Pick
the way that fits the tool:

### 1. Call the CLI (no Rust needed)

For editor extensions, shell scripts, anything that can run a command:

```sh
stoke event human_edit --project my-game --tool vscode
stoke event test_run   --project my-game --tool vscode
stoke event commit     --project my-game --tool git
```

Human events only. Debounce your own calls (once every few seconds is plenty).

### 2. Hook payloads on stdin

For AI tools that run commands on their own events. The tool sends JSON on stdin
and `stoke hook <tool>` turns it into an event.

1. Add a mapper in `crates/stoke/src/hooks.rs`, like `from_claude_code`:
   - prompt: `EventKind::Prompt(PromptStats::from_text(text))`, which keeps only counts
   - finished turn: `EventKind::AgentStop`
   - agent tool use: `EventKind::AgentTool`
   - project: `project_name(cwd)`
2. Register the tool name in `run_hook` in `crates/stoke/src/main.rs`.
3. Add an installer in `crates/stoke/src/setup.rs` that merges into the tool's config,
   backs up the old file, and is safe to run twice. Wire it to `stoke setup <tool>`.
4. Add tests: counts not text, stop and tool events map, unknown hooks are ignored,
   bad input is an error and not a panic.
5. Add the tool to the table in the README.

If the tool does not run hooks but keeps session logs on disk, read them instead,
as `crates/stoke/src/codex.rs` does: take counts only, remember how far you read,
and skip runs a script started.

### 3. A new kind of event

Rare. Add a variant in `crates/stoke-core/src/event.rs`, decide whether it is
human, and cover it in `credit.rs` tests.

## Pull requests

- Keep them small and say what changed and why.
- Run `cargo test --workspace` first.
- Docs for anything user-visible go in the same PR.

## Reporting a problem

Open an issue. If it involves a receipt, share the receipt page link, not your log.
