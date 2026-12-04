# Privacy

## On your computer

Ember keeps one log, `~/.ember/ledger.jsonl`. Each line is an event with:

- a timestamp
- the project name (the git repository's folder name)
- the tool (`claude-code`, `cursor`, `codex`, `git`, `cli`)
- the kind (prompt, agent stop, commit, ...)
- for prompts only: character count, word count, and whether it was a generic
  prompt like "continue"

**Never stored, anywhere:** prompt text, AI replies, code, file contents, file
names, window titles, screenshots, keystrokes. Prompt text is read once to count
it and then dropped. A test in the repo checks that it does not reach the log.

From Codex logs Ember takes prompt counts, finished turns and the session's folder
name. Text Codex adds itself, and `codex exec` runs, are not counted.

Each line also links to the hash of the one before, so edits are detectable
(`ember verify`). The hash covers the event's SHA-256, not the event itself.

`ember journal` writes devlog drafts to `~/.ember/journal/`. It uses your credited
time, prompt counts and commit messages from your own git repository. Nothing is
uploaded.

## Sent to a server

Only if you run `ember login`. A sync sends what `ember export` prints:

```json
{"date": "2026-12-04", "project": "my-game", "credited_secs": 1740,
 "inferred_secs": 1080, "agent_alone_secs": 2880, "prompts": 12, "generic_prompts": 2}
```

one row per project per UTC day, plus the log's entry count and latest hash. No
events, no timestamps within the day, no text.

Run `ember export` first to see exactly what will go.

## Receipts

A receipt is only sent when you run `ember receipt --submit`. It contains:

- the chosen project's events (timestamps, kinds, counts)
- the project's git commits in that window: hash, time and commit subject
- every other entry in the same stretch of log cut down to hash links only, so
  your other projects stay private but the chain still verifies

Use `--out FILE` to save it and read it before submitting.

## On the server

A server keeps: your username, a hash of your token (the token itself is not
stored), your daily totals, one row per sync (time, entry count, head hash), and
any receipts you submit. If you sign in with Hack Club, the server asks for the
`name` and `slack_id` scopes only.

Profiles at `/u/<name>` and receipt pages at `/s/<id>` are public. Anyone with a
receipt link can open it.

## What the server keeps, and for how long

| Data | Kept | Notes |
| --- | --- | --- |
| Account (username, token hash, Hack Club id, created and last-sync times) | until you delete the account | the token itself is never stored |
| Daily totals (`days`) and editor time (`editor_days`) | until you delete the account | numbers only |
| Syncs (time, entry count, head hash) | 400 days, then pruned | the earliest row and the highest-entry row per account always stay (see below) |
| Heartbeats (time, project, category, is_write) | 45 days | `editor_days` keeps the totals |
| Receipts | until you delete the account | they are public to anyone with the link |
| Private-project flags, linked repo URLs | until you delete the account | |

Syncs are pruned at most once an hour when someone syncs. Receipts cover at most
90 days of log, so sync rows older than 400 days can no longer vouch for one. The
earliest row and the one with the highest entry count per account are kept, so
"logs only grow" and the anchor checks keep working. The server keeps no seal
rows (it signs a seal when you sync and stores nothing). If the operator tools'
`admin_log` table exists, deleting your account rewrites the rows that name you so
only your user id remains (the name is replaced by `user <id>` and the free-text
reason is dropped).

## Getting a copy of your server data

```sh
ember account export --out my-ember-data.json
```

(`GET /api/me/export`, bearer.) One JSON file with your account, days, syncs,
receipts, heartbeats, editor time, private projects and repo links. Token hashes
are left out. The file is created readable only by you.

## Deleting

**On your computer:** delete `~/.ember` to remove everything local.

**On the server:**

```sh
ember account delete
```

It asks you to type your username (or pass `--yes-delete-<username>`). The server
then deletes the account and every row tied to it, receipts included, in one
transaction, and the command removes your saved login. Your local log is kept, so
you can still run `ember report`. `DELETE /api/me` with `{"confirm": "<username>"}`
does the same over the API. A deleted username can be signed up for again.
