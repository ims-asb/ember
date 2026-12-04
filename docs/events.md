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
   testing and deciding. This time is marked *inferred*.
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
to its `seq`, `prev` and `hash`, so the chain still links up but your other
projects stay private. (Receipt version 2 no longer includes a digest of the
hidden event, because a digest of a small, guessable event can be tested
against guesses.) Events outside the receipt's time window are shown but never
counted.

`--out FILE` saves it; `--submit` sends it to your server, which:

1. checks the chain,
2. re-runs the credit rules itself and compares with the claim,
3. checks the entries against every ledger head you synced earlier (a log
   rebuilt after the fact won't match),
4. counts only entries it saw in time (below), and
5. lists anything a human reviewer should look at: generic-prompt spam, long
   stretches with no commits, the AI running alone far longer than you worked,
   no hand edits at all.

The result is a page at `/s/<id>` a reviewer can open. Flags are prompts for a
person, never automatic rejections.

An entry counts toward verified time only if it was **witnessed**: the first
sync (or seal) that covered it arrived within 6 hours of the entry's own
timestamp. Later ones, and entries no sync had covered yet, are listed as
unwitnessed and left out of the verified total (`ember receipt --submit` syncs
first so your newest entries are covered). Codex events get their own softer
wording ("N Codex events were imported more than 6 hours after they
happened"), because Ember reads Codex's logs after the fact; they are still
unwitnessed if they were over 6 hours late.

Other checks: timestamps that go backwards by more than 2 minutes as entries go
up (Codex excepted), before 2020 or in the future; and a receipt whose hours
overlap an earlier submission for a different project from the same account.
Receipts older than version 2 are refused.

## Server seals

Each time the server accepts a sync it returns a seal: an HMAC-SHA256 over
`user id | ledger_entries | ledger_head | server_time`, keyed by a secret that
only the server knows (`EMBER_SEAL_KEY`; if unset, a random key is made on first
start and kept in the database). `ember sync` appends each seal to
`seals.jsonl` in the data folder, and `ember receipt` includes the seals that
fall inside the receipt's run of entries. The server checks each seal's HMAC
and shows the number of sealed checkpoints on `/s/<id>`; a seal that fails
raises a flag.

A seal proves the server saw this exact log state at this time, so a log can't
be rebuilt or backdated around it. It can't stop someone from faking activity
live on their own machine: a fake event written now looks the same as a real
one. Old receipts without seals still work.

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

Imported lines are ignored if their time is more than 5 minutes in the future or
more than 30 days old, and symlinks in the sessions folder are not followed.

Because imported events can be older than events already in the log, a receipt
shows a project's events in full only when they fall inside its time window.
