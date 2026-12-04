# Event format

Every plugin (a Claude Code hook, an editor extension, a browser extension) turns
"something happened" into one small event and hands it to the local `ember` agent.
Events hold counts and timestamps only. Prompt text, code and file contents are
never part of an event.

```json
{"ts": 1796360508, "project": "my-game", "tool": "claude-code", "kind": "prompt",
 "chars": 17, "words": 4, "generic": false}
```

| Field | Meaning |
| --- | --- |
| `ts` | Unix time in seconds |
| `project` | Project name, usually the git repository's folder name |
| `tool` | Which plugin reported it (`claude-code`, `cursor`, `vscode`, `cli`, ...) |
| `kind` | What happened (below) |

| Kind | Who | Extra fields | Earns credit? |
| --- | --- | --- | --- |
| `prompt` | You sent a prompt | `chars`, `words`, `generic` | Yes |
| `agent_stop` | The agent finished its turn | | No |
| `agent_tool` | The agent used a tool | | No |
| `human_edit` | You edited code yourself | | Yes |
| `test_run` | You ran tests or the app | | Yes |
| `commit` | You made a git commit | | Yes |

`generic` is true for low-effort prompts such as "continue" or "fix it".

## How time is credited

The rules live in `crates/ember-core/src/credit.rs` and are covered by tests.

1. Only the gap before a human event can earn credit. A lone event earns nothing.
2. Two human events in the same project at most 2 minutes apart: the gap counts.
3. After the agent finishes, acting again within 5 minutes counts as reading,
   testing and deciding. This time is marked *inferred*. If the next thing you
   do is only another prompt (no edit, test or commit), the reading time counted
   scales with that prompt: 1 minute plus 3 seconds per word, up to the full 5
   minutes. A quick "ok now do X" earns about a minute; a long, considered reply
   earns more.
4. Time the agent runs with no sign of you is shown as "AI alone" and never counts.
5. A generic prompt can claim at most 1 minute.
6. Time is never counted twice across projects.

## The local log

Events are appended to `~/.ember/ledger.jsonl` (or `$EMBER_DIR/ledger.jsonl`).
Each line links to the previous line's SHA-256 hash, so editing, removing or
reordering a line is caught by `ember verify`.

## Writing a plugin

Call the agent with a JSON payload on stdin (`ember hook <tool>`), or log a human
event directly:

```sh
ember event commit --project my-game --tool git
```

## What a sync will send

`ember export` prints exactly what a future sync to the server sends for logged
hours: one row per project per UTC day with credited, inferred and AI-alone
seconds and prompt counts, plus the ledger's entry count and head hash. No event
details, no prompt text, no file names.

```json
{"date": "2026-12-04", "project": "my-game", "credited_secs": 1740,
 "inferred_secs": 1080, "agent_alone_secs": 2880, "prompts": 12, "generic_prompts": 2}
```

## Receipts: proof for submitted hours

`ember receipt [--project NAME] [--hours N]` builds a receipt for one project:
the unbroken run of ledger entries in the window, plus the git commits made in
it. Entries for that project are included whole. Every other entry is cut down
to its `seq`, `prev`, `hash` and `event_sha256`, so the chain still verifies but
your other projects stay private. (This is why an entry's hash covers the
event's SHA-256 rather than the event itself.)

`--out FILE` saves it; `--submit` sends it to your server, which:

1. checks the chain,
2. re-runs the credit rules itself and compares with the claim,
3. checks the entries against every ledger head you synced earlier (a log
   rebuilt after the fact won't match), and
4. lists anything a human reviewer should look at: generic-prompt spam, long
   stretches with no commits, the AI running alone far longer than you worked,
   no hand edits at all.

The result is a page at `/s/<id>` a reviewer can open. Flags are prompts for a
person, never automatic rejections.

## Signing in

On a public server, people sign in with Hack Club at `/auth/login`. The server
asks Hack Club only for the `name` and `slack_id` scopes, creates an account
the first time (username from the first name), and shows a token to paste into
`ember login`. Signing in again issues a new token and retires the old one.
Self-hosters set `EMBER_PUBLIC_URL`, `EMBER_HC_CLIENT_ID` and
`EMBER_HC_CLIENT_SECRET`, with the app's redirect URI set to
`<EMBER_PUBLIC_URL>/auth/callback`.

## Codex

Codex keeps a log of every session in `~/.codex/sessions` (or `$CODEX_HOME/sessions`),
so it needs no hook. `ember report`, `sync`, `export` and `receipt` first read the
new part of those logs (`ember import` does it on demand) and take only:

- each prompt you sent, as word and character counts (the text is dropped);
- each finished turn, as an `agent_stop` (an interrupted turn logs nothing);
- the session's folder, for the project name.

Text Codex adds on its own (environment context, AGENTS.md instructions) is not
counted as a prompt, and `codex exec` runs are skipped because a script, not you,
started them. Where each file was read up to is kept in `~/.ember/codex.json`, so
nothing is logged twice.

Because imported events can be older than events already in the log, a receipt
shows a project's events in full only when they fall inside its time window.

## Copilot, Gemini CLI and opencode

`ember setup copilot|gemini|opencode --write` installs each tool's hooks. They
send the same three things as the Claude Code hooks: a prompt (as counts only),
a finished turn (`agent_stop`) and a tool use (`agent_tool`). Agent events never
earn credit.

| Tool | Where it installs | Prompt | Turn finished | Tool use |
| --- | --- | --- | --- | --- |
| GitHub Copilot (VS Code, CLI) | `~/.copilot/hooks/ember.json` (or `$COPILOT_HOME`) | `UserPromptSubmit` | `Stop` | `PostToolUse` |
| Gemini CLI | `~/.gemini/settings.json` | `BeforeAgent` | `AfterAgent` | `AfterTool` |
| opencode | `~/.config/opencode/plugins/ember.js` | `chat.message` | `session.idle` | `tool.execute.after` |

Existing settings are kept, a backup is saved, and installing twice changes
nothing. Gemini and Copilot hooks answer `{}` on stdout, which both read as
"no opinion", so a hook can never block a prompt. The opencode plugin is a
small JavaScript file you can read; it runs `ember hook opencode` and ignores
any error. It will not overwrite an `ember.js` plugin that is not Ember's.
