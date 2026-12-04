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

## Deleting

Delete `~/.ember` to remove everything local. Deleting server data is a server
operator task for now.
