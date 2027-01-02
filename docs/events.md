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
| `session` | Optional. A number that tells two sessions of the tool apart: a salted hash of the session's id. The salt stays on your computer |
| `kind` | What happened (below) |

| Kind | Who | Extra fields | Earns credit? |
| --- | --- | --- | --- |
| `prompt` | You sent a prompt | `chars`, `words`, `generic`, `sim` | Yes |
| `agent_stop` | The agent finished its turn | | No |
| `agent_tool` | The agent used a tool | `diff` (edits only) | No |
| `human_edit` | You edited code yourself | `diff` (when known) | Yes |
| `test_run` | You ran tests or the app | | Yes |
| `commit` | You made a git commit | `diff` (from the git hook) | Yes |
| `active` | You used the keyboard or mouse with a coding app in front (or a browser, for a moment), for the `secs` seconds before `ts`. Tool `activity`, or `own-program` when it was the project's own program (a game or app run from its folder) | `secs` | Only seconds no other rule counted (rule 13) |

`generic` is true for low-effort prompts: 4 words or fewer, with no path,
`snake_case`, `camelCase`, dotted name, digit or backtick ("continue", "make it
better"). `sim` is an optional salted SimHash of the prompt's words (see below).
If a prompt has fewer than 2 characters per word (padding like "a a a a"), its
`words` is counted as `chars / 5`.

**Diffstat.** Edits and commits can carry `"diff": {"added": 3, "removed": 1,
"bytes": 120}`: lines added, lines removed and bytes changed, and nothing else
(no file name, no code). It is optional. Old ledgers and tools that can't
measure a change leave it out, and an event without it is written exactly as
before, so old logs still verify. Each source gives what it cheaply can:

| Source | What it measures |
| --- | --- |
| Claude Code `PostToolUse` for `Edit`, `MultiEdit`, `Write` | lines in the old and new text, and the larger of the two sizes in bytes |
| Cursor `afterFileEdit` | the same, from its `edits` list |
| the git commit hook | `git diff-tree --numstat` against the first parent, and the size of the patch in bytes |
| `ember event human_edit` | how the working tree changed since the last `human_edit` (`git diff HEAD` and untracked file sizes). The first time, outside a git repository, or if git fails, the size is unknown |

For `ember event human_edit` the last-seen state is kept in
`~/.ember/worktree.json`: line counts, sizes and a hash. It stays on your
computer and is never synced. If the tree is exactly as it was, the diffstat is
zero lines. If something changed but the counts didn't (one line edited in
place), it counts as one line.

A commit made by a git hook is not logged when it is empty (no change from its
parent). If its message has a `Co-Authored-By` trailer naming an AI (Claude,
Copilot, Cursor, Codex, Devin, Gemini and similar), it is logged as `agent_tool`.

**Test-run evidence.** A `test_run` can carry `"diff": {"files": 3, "secs": 42}`:
how many files differ from HEAD and how long the run took (`ember event test_run
--secs 42`). Counts only. A `test_run` with neither does not start the prompt
streak again (rule 8), so a script can't reset the streak by logging bare test
runs. The git hook's commit diffstat also carries the number of files changed,
and a commit that reports nothing changed doesn't reset the streak either.

**Commit sizes.** Each commit in a receipt carries `"stat": {"added": 12,
"removed": 3, "files": 2}` from `git log --numstat`: counts only, no file names or
content, so private projects reveal nothing. When the receipt's measured edits
claim at least 400 lines and more than 8 times as many as its commits show, it
is held. When it credits 3 hours or more while its commits show over 10 minutes
of credit per changed line, it gets a note that starts "Many hours, few committed
lines:", shown first and in bold to the reviewer, but the time is not held (a game
with images, a long debug that ends in a small fix, or work committed on another
branch can do this honestly). (Only commits that report a
size count; a receipt with none never gets either, so a session with
few commits is not held for that alone. The numbers are the client's word, but
each commit has its hash, so a reviewer can check one against the repository.)
The limits are `commit_ratio`, `commit_min_edit_lines`, `commit_min_secs` and
`commit_secs_per_line` in `Rules`.

**Non-interactive runs.** A prompt carries `"headless": true` when the hook that
logged it was started by a non-interactive run: an ancestor process that is
`claude -p`, `claude --print`, `codex exec`, `opencode run`, `gemini --prompt`
and the like, or `CI` set in the environment (a person driving Claude Code through
an IDE extension with `--input-format stream-json` is not counted). A prompt that a
hook reports gets the same mark in two more cases:

- No AI tool is behind it: something else ran the hook, and no session file of the
  tool is being written. A hook of yours that passes the tool's input on is fine,
  since the tool still writes its session.
- Nobody was at the computer: it is at least the fourth prompt in a row to one tool
  with the keyboard and mouse untouched. This isn't looked at where you may be typing
  on another device or Ember can't see the keyboard, or with `ember auto off activity`.

Anything that can't be read counts as fine. One prompt that starts hours of agent work
is never marked for the length of the run. Only a yes
or no is kept, never the command line. If more than half of a receipt's prompts
(at least 10) are headless, the receipt is held. `codex exec` runs
read from Codex's own session logs are still skipped entirely, as before.

The log is trusted by the machine's owner: `ember event ...` is a plain command,
so these checks make cheating harder, not impossible. The server-side checks on
receipts are what reviewers should rely on.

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
6. A prompt sent while the agent is still running, straight after another prompt,
   can claim the time it takes to type: 10 seconds plus its characters at your
   typing pace, at least 15 seconds and at most 1 minute. The pace is learned from
   the character counts and gaps of this project's earlier prompts, never from keys
   (see [how time is counted](how-time-is-counted.md#typing-while-the-agent-runs)).
   It earns that even when your last action was up to 30 minutes ago. What this adds
   comes out of 10 minutes per project, filled up again by an edit, test or commit
   (once an hour at most) or by a 4 hour break. A prompt after an agent stop, an edit
   or a test run keeps full credit.
7. At most one commit per project per 5 minutes earns credit. Later ones earn 0.
8. After 3 prompts in a row with no edit, test or commit between them, each
   further prompt can claim at most 15 seconds, or its typing time if the agent
   was running (rule 6). People steering an AI still do
   hand work now and then; a script that only sends prompts does not. Any edit,
   test or commit starts the count again.
9. A hand edit whose diffstat says **0 lines changed** earns nothing, and is
   ignored completely: it does not count as being there, so it can't bridge a
   gap for the next event. A cron job that logs an edit every 2 minutes earns 0.
10. A hand edit with **no diffstat** is capped at 15 seconds once it follows more
    than 10 other edits with no diffstat, with no other human event between them
    (a prompt, test run, commit, or an edit with a diffstat starts the count
    again). A cron job on a machine where the size can't be measured earns the
    first ten gaps and 15 seconds a time after that. Both limits are fields of
    `Rules` (`blind_edit_limit`, `blind_edit_cap`).
11. Time is never counted twice across projects.
12. Time moved with `ember move` is worked out under the project it was logged in (see below).
13. `active` time counts where the rules above give less. One event speaks for at most
    3 minutes (`active_span`), up to 30 minutes after your last action or the agent's last stop
    in the project (`active_reach`), and for 2 hours in a project before a real edit,
    a test, a commit or a 4 hour break is needed again (`active_allowance`). It starts no
    gap for other rules, and doesn't restart the prompt streak.

## The local log

Events are appended to `~/.ember/ledger.jsonl` (or `$EMBER_DIR/ledger.jsonl`).
Each line links to the previous line's SHA-256 hash, so editing, removing or
reordering a line is caught by `ember verify`.

## Moving time to another project

`ember move --from OLD --to NEW [--date YYYY-MM-DD [--start HH:MM] [--end HH:MM]]`
puts time logged under the wrong project under the right one. Without `--date` it
takes everything logged under `OLD` so far. The logged entries are never touched. A
move adds two entries at the end of the log, and an undo adds two more:

| Kind | Project | Extra fields |
| --- | --- | --- |
| `moved_out` | the old one | `id`, `start`, `end`, `secs` |
| `moved_in` | the new one | `id`, `from`, `start`, `end`, `secs` |
| `move_undone` | each of the two | `id` |

- **No new time.** The credit rules run on the project each event was logged under.
  Only what an event earned is then filed under the new project, so moving can't
  close a gap or restart a cap.
- **What it takes:** events logged before the move, under `OLD`, from `start` to `end`,
  that no other move holds. Time that was moved into a project can't be moved on:
  undo that move first.
- **On a receipt** the new project shows the moved entries under their old name,
  plus `moved_in`, and gets a note. The old project shows them plus `moved_out`,
  which doesn't say where they went. Everything moved in from
  one project runs through the rules as one stretch and can earn at most its moves'
  `secs` added up; its first action earns nothing if what came before it isn't on
  the receipt. An undone move is left off. Such a
  receipt is version 4, which older servers refuse.
- **Submitted time stays put.** `ember move` and `ember move undo` refuse time that is
  inside the window of a receipt already submitted for the project it would leave.
  They check `~/.ember/submitted.jsonl` and, when signed in, the server (`GET
  /api/submitted`); if the server can't be asked, nothing is moved. The server holds
  a receipt whose moved-in time was already submitted for another project.
- **Syncing:** the next sync reaches back to the moved days (31 at most) and sends a
  row of zeros for a project left with nothing on a day. Older days on your profile
  stay as they were.
- **Going back:** an Ember older than this feature can't read a log with moves in it.

## Writing a plugin

Call the agent with a JSON payload on stdin (`ember hook <tool>`), or log a human
event directly:

```sh
ember event commit --project my-game --tool git
```

## What a sync will send

(Session blocks, which a sync also sends, have their own section below.)

`ember export` prints exactly what a future sync to the server sends for logged
hours: one row per project per day (your own day, see "Time zones" below) with
credited, inferred and AI-alone seconds and prompt counts, plus the ledger's
entry count and head hash, your UTC offset and where the window of days begins.
No event details, no prompt text, no file names.

```json
{"date": "2026-12-04", "project": "my-game", "credited_secs": 1740,
 "inferred_secs": 1080, "agent_alone_secs": 2880, "prompts": 12, "generic_prompts": 2}
```

## Session blocks

Daily totals can't say *when* in the day you worked. So a sync also carries
session blocks: the same credited time, as stretches with a start and an end.

```json
{"start": 1796360100, "end": 1796361300, "project": "my-game",
 "tool": "claude-code", "kind": "human"}
```

- **Times** are unix seconds. A block holds a time, a project name, a tool name
  and a kind, nothing else.
- **Kind** is `human` (you were working), `inferred` (you were reading or
  testing after the AI stopped) or `agent` (the AI ran on its own: shown, never
  credited).
- **Joining:** neighbours of the same kind and project that are at most 2
  minutes apart become one block. The joined block names the tool of its longest
  piece.
- **No overlaps:** blocks never overlap. If the AI ran in one project while you
  worked in another, your time wins and the agent block is cut short.
- **Where they go:** the sync request gets two optional fields, `blocks` and
  `blocks_from` (the unix time the window starts, your own midnight). Old
  clients leave them out and everything still works. `ember export` prints them
  too.
- **The server** keeps them in a `blocks` table and replaces everything from
  `blocks_from` on, so syncing the same window again never makes duplicates. A
  block that was still running at `blocks_from` is replaced too. Blocks from
  before `blocks_from` stay.
- **Limits:** at most 5000 blocks per sync (the CLI drops the oldest and moves
  `blocks_from` forward when there are more). A block is 1 second to 24 hours
  long, ends no later than an hour from now, starts at or after `blocks_from`,
  and does not start before the account existed (or more than 31 days ago), the
  same limit the daily totals have. Blocks can't overlap, which also keeps any
  day under 24 hours. A sync that breaks a rule is refused with a 400 and
  nothing from it is stored.
- **Reading:** `GET /api/users/{user}/blocks?from=YYYY-MM-DD&to=YYYY-MM-DD`.
  Days are the user's own days (their stored UTC offset), `to` is included, the
  default is the last 7 days and the most is 31. It returns at most 5000 blocks,
  oldest first, with `"truncated": true` if there were more. A block that
  crosses midnight is returned whole. Private projects show as "Private
  project".
- **Who sees exact times:** exact start and end times show when someone is at
  their computer, so the public gets a blurred version. Without a token (or with
  someone else's), each start is rounded down and each end up to a 15-minute
  boundary, blocks of the same kind and project that then touch or overlap are
  merged, and `tool` is left out (`"precision": "15min"`). Blocks of different
  kinds or projects may overlap after rounding. A request with the account's own
  token, or with a program key, gets the exact times and `tool`
  (`"precision": "exact"`).
- **Saved together:** the blocks and the daily totals of one sync are written in
  one database transaction, so a failure leaves neither or both.

## Time zones

"Today" means the person's own day. The CLI asks the computer for its UTC offset
(`date +%z` on macOS and Linux, PowerShell on Windows; set
`EMBER_UTC_OFFSET_MINUTES` to override it) and sends it with every sync as
`utc_offset_minutes`, from -720 to +840 (UTC-12 to UTC+14). Only the offset is
sent, never a place name, and it is asked for fresh each time, so summer time
follows on its own. The server keeps the last one on the account.

- **Logged time:** the CLI cuts its rows at the person's midnight, so a row's
  `date` is a local date. The window it sends starts at the person's midnight
  too (`window_from`). Your time is counted for each day on its own. AI alone time is
  cut at midnight, so an AI that works all night shows on both days.
- **Pages and JSON:** "today", the chart's last bar and the status bar use the
  stored offset. The profile JSON shows it as `utc_offset_minutes`, and the
  pages say which zone "today" is in, like "today (UTC+14)".
- **No offset sent** (an older CLI, or nothing synced yet): UTC.
- **Editor time:** the per-day totals in `editor_days` stay on UTC days, and the
  project list and totals use them. "Editor time today" (the profile's
  `editor_today_secs` and the status bar) is worked out from the heartbeats
  themselves, so it follows the person's midnight, as far back as heartbeats are
  kept.
- **When the offset changes** (a move, or the first sync from a newer CLI), days
  are cut at a different midnight. The sync that brings the new offset replaces
  every stored day from its window on, so the same time isn't counted under two
  dates. Days older than the window keep the dates they had.
- **Summer time:** one offset is used for the whole window, so an event from the
  other side of a clock change can land up to an hour off its day edge.

## Several computers (device ids)

Each computer keeps its own log, so each is a "device". The first time Ember
syncs it makes a random 128-bit id and saves it in `~/.ember/device` (mode
0600). The id says nothing about the machine (no host name, no user name). It
goes with every sync as `device` and in each receipt as `device`.

- **Per device:** "a log only grows", the head check and the seal a receipt is
  compared with are all kept per (account, device). A second computer whose log
  is shorter than the first one's is accepted. Its own log still can't shrink.
- **Day rows:** each device's rows replace only that device's earlier rows. The
  `days` table holds the sum over devices, so every page and total reads as it
  did, and the per-date cap (elapsed time since local midnight, doubled for the
  total) still applies to the sum.
- **Blocks:** each device replaces only its own blocks.
- **The same time on two computers** counts once where it is checked against
  wall-clock time: receipts. Two receipts that cover the same half hour (one
  from each computer) give 30 verified minutes, not 60. Daily totals are sums,
  so they can't be deduplicated by the clock: they are bounded by the per-date
  caps instead.
- **A server you reach over SSH** is not a device: your computer reads its log into
  its own ([remote-servers.md](remote-servers.md)), so there both the daily totals
  and receipts count the same time once.
- **Old clients** send no `device`; the server files them under the device
  `"default"`, which also holds everything synced before this change.
- **Privacy:** an id is never on a public page, API or board. `GET /api/devices`
  (account token only) lists `{device, first_seen, last_seen, entries}`, and
  `ember devices` prints it. `GET /api/me/export` includes the ids (a `devices`
  list and `device` on each sync).
- **Format:** 1 to 64 characters of letters, digits, `-` and `_`. Anything else
  is refused with 400.
- **Device ids are self-asserted.** The server can't check that an id belongs
  to a real computer: the client picks it, and anyone can send any id. An id
  separates logs for honest users; it is not proof of a machine, and it is not
  a security boundary. What stops invented ids from multiplying time is the
  rest of the checks (the per-date caps, which apply to the sum over devices,
  and receipts counting the same wall-clock time once), plus the cap below.
- **Cap:** an account may have 10 active computers (`EMBER_MAX_DEVICES` on the
  server changes it). A sync from an 11th is refused with 409 and a message
  that says so and how to free a slot. Computers already on the list keep
  syncing.
- **Retiring:** `ember devices remove <id-prefix>` (any 4 or more leading
  characters of the id, or `default`; `DELETE /api/devices/{prefix}`) takes a
  computer off the active list and frees its slot. Its day rows, blocks and
  syncs stay, so time it already counted still counts, and it still shows in
  the account export. If a retired computer syncs again it is added back, if
  there is a free slot. To give a computer a new id, retire it and delete
  `~/.ember/device` on it.
- **Listing:** `ember devices` shows a short label (the first 8 characters of
  the id), its entry count and when it last synced, and marks this computer.

## What the server will not believe

Day rows come from your computer, so the server limits what they can say:

- **A date can't hold more time than has passed.** A row's date is your own day
  (see "Time zones"). The seconds credited on a date, across all projects, can't
  pass the time between that day's midnight and now. Today holds only the time
  so far, and tomorrow holds nothing. Five minutes of slack covers a clock that
  runs a little ahead.
- **Nothing from before the account existed**, less one day, and nothing over a
  month back. A new account can therefore claim at most about a day in total, in
  one request or many. It can't store 72 hours.
- **A date in the future** (past your own today, by your offset) is refused.
- **A receipt's window can't start before the account existed** (less one day),
  the same rule as for sync.
- **Two computers.** One project can't hold more than the time that has passed
  on a date, but all projects together can hold twice that, so a person using two
  computers with their own logs isn't refused when the two overlap a little. A
  new account still can't store more than about two days in one request.
- **One log, one account.** The server remembers the hashes it has seen with
  each account: synced heads and the entries of submitted receipts. If a receipt
  carries a hash another account already presented, one of them is a copy. The
  account whose sync covered the log first (with a matching hash, in the order
  the server recorded them) owns it. Only the other account's submission gets the
  "looks copied" hold and 0 verified time; the owner keeps its time. Copying
  someone's public receipt therefore can't hurt them. When no account's sync ever
  covered the shared entries (two forged receipts), both are held. Two
  separate logs share no hashes, so they never collide.

## Receipts: proof for submitted hours

`ember receipt [--project NAME] [--hours N]` builds a receipt for one project:
the unbroken run of ledger entries in the window, plus the git commits made in
it. Entries for that project are included whole. Every other entry is cut down
to its `seq`, `prev` and `hash`, so the chain still links up but your other
projects stay private. (Receipt version 2 no longer includes a digest of the
hidden event, because a digest of a small, guessable event can be tested
against guesses.) Receipt version 3 adds two more things to each hidden
entry: its time (`ts`) and `human: true/false` (whether a person was acting).
No project name, tool, kind or prompt detail. This lets the credit rules see
that you were busy in another project, so the same minutes are not credited
twice inside one receipt. Receipts are made as version 3; the server still
accepts version 2 (which has no such hints). Events outside the receipt's time
window are shown but never counted.

`--out FILE` saves it; `--submit` sends it to your server. Before it sends
anything, `--submit` prints what will become public: the project, the window,
the claimed time and every commit subject, then asks `Submit? [y/N]` on stdin.
Only `y` or `yes` goes ahead. `--yes` skips the question. With no terminal and
no `--yes`, it refuses instead of guessing. The server:

1. checks the chain,
2. re-runs the credit rules itself and compares with the claim,
3. checks the entries against every ledger head you synced earlier (a log
   rebuilt after the fact won't match),
4. counts only entries it saw in time (below), and
5. lists holds and notes. Holds stop verified time: the same prompt sent over
   and over (below), scripted rhythm, and the others in
   [reviewing-receipts.md](reviewing-receipts.md). Notes never stop time:
   generic-prompt spam, long stretches with no commits, the AI running alone far
   longer than you worked, and no hand edits logged.

The result is a page at `/s/<id>` a reviewer can open. Neither holds nor notes
are automatic rejections.

The page also has a small table of credited time per tool (`claude-code`,
`activity`, `own-program`, `codex`, `copilot`, `cursor`, `gemini`, `git`, `hand-edits`, `opencode`, `qwen`, `amp`, `antigravity`, `droid`, `windsurf`, `junie`, `vscode`, `cli`). Each credited gap goes to the tool
of the event that ended it, so the rows add up to the credited total. The tool
name is whatever the client wrote in the event, so any name the server doesn't
know is shown as "unknown tool, reported by the client". Names are escaped and
cut to 40 characters, at most 20 rows. `GET /api/submissions/<id>` has the same
numbers as `tools: [{tool, secs, known}]`.

Four holds help spot scripts. Like other holds, they keep the receipt's time
out of verified time (an honest marathon can trip one; nothing is rejected
automatically):

- "Activity is unusually regular": over at least 20 gaps in a row between your
  actions, the gaps are almost the same length (spread under 3 seconds, or more
  than 80% within 2 seconds of one value). People are not that steady. Gaps
  under 10 seconds are ignored, since quick bursts of edits are normal.
  "Activity repeats the same pattern": the same test on the time across 2, 3
  or 4 actions, for a loop such as "prompt, edit, prompt" that comes round
  every 330 seconds even though single gaps differ. Cycles under a minute
  don't count.
- One UTC day claiming more than 16 hours of credit.
- More than 6 hours of credited time with no break of 20 minutes or more.
- More than 30 minutes of typing time (rule 6) on one UTC date from the account's
  receipts that show no edit, test or commit.

One note is shown to the reviewer but does not stop the hours counting as
verified:

- "Credited for N changed lines": the project has at least an hour of credit, at
  least one edit or commit carried a diffstat, and the credit is more than 10
  minutes per changed line. The lines are the larger of the total from hand edits
  and the total from commits (they overlap, so they are not added). Nothing is
  said when no diffstat was logged at all.

An entry counts toward verified time only if it was **witnessed**: the first
sync (or seal) that covered it arrived within 6 hours of the entry's own
timestamp. A sync covers a receipt's entries only if its own last entry is in the
receipt, with the same hash. Later ones, and entries no sync had covered yet, are listed as
unwitnessed and left out of the verified total (`ember receipt --submit` syncs
first so your newest entries are covered). Codex events get their own softer
wording ("N Codex events were imported more than 6 hours after they
happened"), because Ember reads Codex's logs after the fact; they are still
unwitnessed if they were over 6 hours late.

Other checks: timestamps that go backwards by more than 2 minutes as entries go
up (Codex and the other tools read after the fact, and `@ssh` and `@wsl` events, excepted), before 2020 or in the future. Receipts older than
version 2, or newer than the server knows, are refused.

### The same time is counted once

The server keeps, for every receipt, the stretches of the clock its credit
covers (`[start, end]` pairs worked out from the recomputed receipt: each
credited gap ends at the event that earned it). Verified time is the size of
the **union** of those stretches across all of an account's receipts and all
its projects. So the same real hour claimed under five project names (or from
two devices, or on two receipts) counts once.

When a new receipt overlaps verified time an earlier receipt already has, the
earliest receipt keeps those seconds and the new one gets only the remainder.
Its page says "N min overlap an earlier receipt for another project", and an
overlap with the same project says "the overlap counts once". Both are notes,
since the account's totals are already right. A receipt that verified
nothing (no sync yet, or held) holds no time, so the same hours can be
submitted again later. The profile, project page and Hackatime-style
`verified_secs` all use this union. Receipts from before this existed are
counted by their stored seconds, with the old per-project overlap rule.

### Prompts that look the same

A prompt is *generic* when it has 4 words or fewer and nothing in it names a
specific thing: no path, `snake_case`, `camelCase`, dotted name (`main.rs`),
digit or backtick. Repeating a word or adding one-letter filler doesn't make a
prompt longer. A generic prompt can claim at most 1 minute. This replaces an
exact phrase list that a paraphrase ("please carry on") slipped past.

Each prompt event also carries `sim`: a 64-bit SimHash of its words, mixed
with a random salt kept in `~/.ember/simhash_salt` (mode 0600). The salt never
leaves your computer and is not in the config, so the hash can only be compared
with others from the same ledger, and it holds no text. A receipt is held when
more than 30% of its prompts (at least 6 with a hash) have a near-duplicate:
another prompt whose SimHash differs in 3 bits or fewer. Events from before
this existed have no `sim` and are skipped.

The SimHash only matches prompts that share nearly every word, so a loop that
rewords its request each time slips past it. Each prompt therefore also carries
`bag`: 16 numbers, a salted MinHash of its content words (words of four letters
or more, with a trailing "s", "ed" or "ing" trimmed, and common words like
"please", "this", "make", "test" or "continue" left out). A prompt with fewer than
3 content words gets an all-maximum bag that matches nothing, so "please
continue" never groups with anything. It is made with the same salt and holds no
text; the salt stays on your machine, so the numbers can't be turned back into
words by anyone who only has the receipt. They do reveal one thing, as the SimHash
does: that two prompts in the same account share words (or are the same prompt).
Two prompts about the same subject agree in many slots even when reworded. These
checks are holds, and a held receipt's time is kept out of verified time. A
reviewer can release one for their own program only:

- Over half of a receipt's prompts (at least 10 with a `bag`) agree with one
  prompt in 8 or more of 16 slots (about half their content words): one request,
  reworded. Only agreement with the same prompt counts, so a session that drifts
  from one subject to the next doesn't chain into one group.
- A prompt logged after 2026-12-18 that has a `sim` but no `bag`: a client too old
  to send it, or one that stripped it. Update the client.
- 15 or more prompts whose lengths are all within 20% (standard deviation over
  the mean) of each other: people don't write that evenly, and swapping every
  word for a synonym doesn't change the length.
- Over 40% of at least 12 measured edits report exactly the same added lines,
  removed lines and bytes.

The prompt streak (rule 8 in `how-time-is-counted.md`) is no longer reset by an
edit with no diffstat, an edit of a single line, or an edit whose diffstat is
exactly the previous edit's. A `+1/-1` tweak (two lines) still resets it.

Roll-out order: ship the server before the clients. A server from before `bag`
existed drops the field when it stores a synced event, which changes the event's
hash and breaks the chain check for that receipt.

## Server seals

Each time the server accepts a sync it returns a seal: an HMAC-SHA256 over
`user id | ledger_entries | ledger_head | server_time`, keyed by a secret that
only the server knows (`EMBER_SEAL_KEY`; if unset, a random key is made on first
start and kept in the database). `ember sync` appends each seal to
`seals.jsonl` in the data folder, and `ember receipt` includes the seals that
fall inside the receipt's run of entries. The server checks each seal's HMAC
and shows the number of sealed checkpoints on `/s/<id>`; a seal that fails
is a hold.

A seal proves the server saw this exact log state at this time, so a log can't
be rebuilt or backdated around it. It can't stop someone from faking activity
live on their own machine: a fake event written now looks the same as a real
one. Old receipts without seals still work.

## For YSWS programs: reading hours

Programs that read hours from [Hackatime](https://github.com/hackclub/hackatime)
can read Ember hours with the same field names. Ember's numbers are **human-credited
time** (`credited_secs`). The AI's time alone is never counted as work.
`verified_secs` is an extra field: time backed by clean receipts, counting only
receipts whose whole window falls inside the date range.

Ember keeps time per day (a person's own day, UTC if they never sent an offset).
`start_date` and `end_date` take `YYYY-MM-DD` or a full RFC 3339 time, both ends
included. Dates, and times at the edge of a UTC day (`00:00:00` to `23:59:59`),
are whole days. Any other time of day cuts the window exactly there: a day it
cuts counts the share that its session blocks show was inside, so two windows
that meet never count the same time twice. Without a program key or the account's
own token, those times are rounded to the nearest quarter hour. With no start the
range reaches back 10 years; with no end it stops today.

**These hours are Ember's own.** For people who
[turned on one total](how-time-is-counted.md#one-total-with-hackatime), add `hackatime=true`
to any of these routes to also get the Hackatime time Ember didn't see. It is then in
`total_seconds`, project rows, daily summaries and spans, and an `ember` field next to the
total says what came from where:

```json
{"total_seconds": 7200, "ember": {"ember_seconds": 5400, "hackatime_seconds": 1800,
  "hackatime": "on", "hackatime_partial": false, "hackatime_checked_at": 1766546000}}
```

**Don't use it if you also read Hackatime**, or those hours count twice. Hackatime counted that
part, not Ember: `verified_secs` and `streak` never include it, and neither does the text a
reviewer copies from a receipt. Rows and days have `hackatime_seconds`, and a span from Hackatime
has `"source": "hackatime"`. With a program key, `hackatime` in the `ember` field is the
[exact status](#one-total-with-hackatime), such as `ok` or `banned`. `/api/v1/stats` as a bare number has no room for the
split, so use `format=json` there.

**Public, no key** (public profiles are already public; Hackatime's stats
lookups are public too). Without a key these routes take a **username only**
(case-insensitive). A Slack id, Hack Club id or number never finds an account,
so knowing someone's Slack id can't unmask their Ember account, and these routes
never show those ids. **With a program key** they also take a Slack id or Hack
Club id, as Hackatime does (never a number: Ember's ids are its own), and a
revoked or mistyped `ember_pk_` key is answered with 401. Errors are
`{"error": "..."}`.

| Route | Like Hackatime's |
|---|---|
| `GET /api/v1/users/{user}/stats` | `Api::V1::StatsController#user_stats` |
| `GET /api/v1/users/{user}/trust_factor` | `#trust_factor` |
| `GET /api/v1/users/{user}/projects` | `#user_projects` |
| `GET /api/v1/users/{user}/projects/details?projects=a,b` | `#user_projects_details` |
| `GET /api/v1/users/{user}/project/{name}` | `#user_project` |
| `GET /api/summary?user=NAME&interval=last_7_days` | `Api::SummaryController#index` (WakaTime style) |
| `GET /api/hackatime/v1/users/{user}/summaries?start=&end=` | `WakatimeService#generate_daily_summaries` (WakaTime daily summaries, up to 366 days; `current` needs the user's own token) |

The stats route takes `start_date`, `end_date`, `features=projects,languages`
(default `languages`, as in Hackatime), `filter_by_project=a,b`, `limit`,
`total_seconds=true` and `filter_by_category=a,b`. Everything Ember counts is the
person's own `coding`, so a category filter without `coding` (Hackatime's
`ai coding`, for one) answers zero:

```
GET /api/v1/users/luke/stats?features=projects&filter_by_project=my-game&start_date=2026-12-01
```
```json
{"data": {"username": "luke", "user_id": "1", "is_coding_activity_visible": true,
  "is_other_usage_visible": true, "status": "ok",
  "start": "2026-12-01T00:00:00Z", "end": "2026-12-04T23:59:59Z",
  "range": "custom", "human_readable_range": "Custom",
  "total_seconds": 5400, "daily_average": 1350.0,
  "human_readable_total": "1h 30m", "human_readable_daily_average": "22m 30s",
  "streak": 2, "verified_secs": 3000, "unique_total_seconds": 5400,
  "projects": [{"name": "my-game", "total_seconds": 5400, "text": "1h 30m",
                "hours": 1, "minutes": 30, "percent": 100.0, "digital": "01:30:00",
                "id": 2468222420549400, "repo_url": "https://github.com/luke/my-game"}]},
 "trust_factor": {"trust_level": "green", "trust_value": 2}}
```

The `text`, `digital`, `human_readable_*` and `duration` fields use the same
rules as Hackatime's helpers (`short_time_simple`, `short_time_detailed`,
`digital_time`, `duration_text`), so `digital` is `HH:MM:SS` and a total of
zero has an empty `human_readable_total`. `daily_average` divides by
`(end - start) / 86400` with the end at 23:59:59, as Hackatime does.

**Projects.** Every public project has a stable `id` (a hash of the account and
the project name, so it does not change when the project is hidden or shown
again) and a `repo_url` (the linked GitHub repo, or `null`). They appear in
`stats` project rows, `projects/details`, `project/{name}`, the summary's
`projects` rows and, as `project_list`, next to the plain name list that
`projects` keeps for Hackatime clients. A **private** project keeps its hours
but shows as "Private project" with no `id` and no `repo_url`, on every route.

**Trust factor.** Hackatime's `trust_factor` is `{trust_level, trust_value}` with
blue 0 (unscored), red 1 (convicted) and green 2 (trusted). Ember has no human
convictions, so it derives the level from a user's receipts:

| Level | When |
|---|---|
| green 2 | a receipt with no holds that the server's own seals back (it has `verified_secs` above zero and at least one valid seal) |
| red 1 | any receipt whose log chain is broken (the log was edited or has gaps) |
| blue 0 | everything else: no receipts yet, held receipts, or receipts with no holds that nothing sealed |

Red wins over green. It is a read of the receipts, not a verdict, and any program
should still look at the receipt page.

**Needs a program key** (`Authorization: Bearer <key>`; a user's own token does
not work here). These read many users at once and are the only routes that show
identity fields: `user_id`, `hca_id` (the Hack Club identity id) and `slack_uid`,
both `null` for an account that never signed in with Hack Club. Ember stores the
Slack id Hack Club reports at sign-in (accounts made earlier get it the next
time their owner signs in).

| Route | What it does |
|---|---|
| `GET /api/v1/stats?start_date=&end_date=&username=` | Like Hackatime's `#show`: seconds as plain text, for one user, or for everyone with no `username`. `username` may also be a Slack id, Hack Club id or numeric id. Add `format=json` for `{total_seconds, username, user_id, hca_id, slack_uid}` |
| `GET /api/v1/users/lookup_email/{email}` | Exists so programs get a clear answer: always 404 `{error, email}`, because Ember keeps no email addresses |
| `GET /api/v1/users/lookup_slack_uid/{slack_uid}` | Like Hackatime's `users#lookup_slack_uid`: `{user_id, slack_uid}` plus `username` and `hca_id`; 404 is `{"error": "User not found", "slack_uid": "..."}` |
| `GET /api/v1/programs/users/stats?usernames=a,b,c` | Ember only: up to 200 users per call (each a username, Slack id, Hack Club id or numeric id). Each has identity fields, `total_seconds`, `verified_secs`, `trust_factor` and project rows. Takes `start_date`, `end_date`, `filter_by_project`. Unknown names come back, as given, in `not_found` |

```
GET /api/v1/programs/users/stats?usernames=luke,U0ADA,ghost&start_date=2026-12-01
Authorization: Bearer ember_pk_...
```
```json
{"start": "2026-12-01T00:00:00Z", "end": "2026-12-04T23:59:59Z",
 "users": [{"user_id": 1, "username": "luke", "hca_id": "ident!abc", "slack_uid": "U0LUKE",
            "total_seconds": 6000, "verified_secs": 3000,
            "trust_factor": {"trust_level": "green", "trust_value": 2},
            "projects": [{"name": "my-game", "total_seconds": 5400, "text": "1h 30m",
                          "hours": 1, "minutes": 30, "percent": 90.0, "digital": "01:30:00",
                          "id": 2468222420549400, "repo_url": null},
                         {"name": "Private project", "total_seconds": 600, "text": "10m",
                          "hours": 0, "minutes": 10, "percent": 10.0, "digital": "00:10:00"}]},
           {"user_id": 2, "username": "ada", "hca_id": null, "slack_uid": "U0ADA",
            "total_seconds": 900, "verified_secs": 0,
            "trust_factor": {"trust_level": "blue", "trust_value": 0},
            "projects": []}],
 "not_found": ["ghost"]}
```

Whoever runs the server makes keys on the server's machine:

```
ember-server keys create <program-name>   # prints the key once; only its sha256 is stored
ember-server keys list
ember-server keys revoke <program-name>   # the key stops working at once
```

To deal with cheaters or abuse (suspend, rename, a log of what you did), see
[Moderation in api.md](api.md#moderation-for-whoever-runs-the-server).

Limits: 240 requests a minute per address, and 120 a minute per program key.
Over that, you get `429` with a `Retry-After` header.

**The spec.** `GET /openapi.yaml` serves [openapi.yaml](openapi.yaml), a
hand-written OpenAPI 3.1 description of every route above and of the WakaTime
heartbeat routes (`/api/hackatime/v1/users/{id}/heartbeats` and `.bulk`).

**Switching Hackatime-reading code.** Change the host to your Ember server and
send your program key; calls that name people by Slack id work as they are.
`data.total_seconds`, `data.projects[]`, `trust_factor`, `GET /api/summary`,
daily summaries and `lookup_slack_uid` keep their names. If you check a whole
cohort, call the bulk route instead of one request per person.
[Adding Ember to a program](add-to-your-program.md) is the short version. What
Ember leaves empty because it can't know it:

- `languages`, `editors`, `operating_systems`, `machines`, `categories`,
  `branches`, `entities`, `labels` (and the matching lists in daily
  summaries): Ember never sees these, so they are `[]` or `{}`.
- `user_email` (answered with 400) and `lookup_email` (needs a program key, always 404): Ember stores no email.
- `ai_input_tokens` and other AI fields in daily summaries: Ember never
  counts the AI's work as time.
- Times inside a day in the daily summaries, which are whole days.

Not supported, on purpose: Hackatime OAuth (`/api/v1/authenticated/*`, `users/my`),
`GET /api/v1/users/{u}/heartbeats/spans`, and the other WakaTime plugin reads
(`/users/:id`, `stats/last_7_days`; `statusbar/today` is supported, see
"Editor time").

Field names, formats and routes were copied from Hackatime's
`config/routes.rb`, `app/controllers/api/v1/stats_controller.rb`,
`app/controllers/api/v1/users_controller.rb`,
`app/controllers/api/summary_controller.rb`, `lib/wakatime_service.rb` and
`app/helpers/application_helper.rb` (the time helpers), and the trust levels
from `app/models/user.rb`. Hackatime's `ProjectStatsQuery` could not be found, so
the `projects/details` shape is Ember's own.

## Signing in

On a public server, people sign in with Hack Club at `/auth/login`. The server
asks Hack Club only for the `name` and `slack_id` scopes, creates an account
the first time (username from the first name), and shows a token to paste into
`ember login`. Signing in again issues a new token and retires the old one.
Self-hosters set `EMBER_PUBLIC_URL`, `EMBER_HC_CLIENT_ID` and
`EMBER_HC_CLIENT_SECRET`, with the app's redirect URI set to
`<EMBER_PUBLIC_URL>/auth/callback`.

## Rotating and revoking your token

Tokens are stored on the server only as SHA-256 hashes.

- `POST /api/token/rotate` (bearer token) returns `{"token": "..."}`, a new
  token. The one used for the request stops working at once.
- `DELETE /api/token` (bearer token) turns the token off with nothing to
  replace it. Hack Club sign-in makes a new one; accounts made with plain
  sign-up can't sign back in, so they get `409` and a clear message unless the
  request has `?force=1`.

Both count against the sign-in rate limit (10 a minute per address), and a bad
or old token gets `401`. `ember token rotate` saves the new token to the config;
`ember logout` only removes the token from this computer (it says the token
still works on the server). `ember logout --revoke` also revokes it on the
server; for an account with no Hack Club sign-in it warns that this locks you
out for good and needs a typed `yes` (or `--yes`). If the server can't be
reached, `--revoke` still removes the token locally and says so. Anything using the old token sees the usual "Your token
was replaced or revoked" hint.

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

## Copilot, Gemini CLI, opencode, Qwen Code, Amp, Antigravity, Droid and Windsurf

`ember setup copilot|gemini|opencode|qwen|amp|antigravity|droid|windsurf --write` installs each tool's hooks. They
send the same three things as the Claude Code hooks: a prompt (as counts only),
a finished turn (`agent_stop`) and a tool use (`agent_tool`). Agent events never
earn credit.

| Tool | Where it installs | Prompt | Turn finished | Tool use |
| --- | --- | --- | --- | --- |
| GitHub Copilot (VS Code, CLI) | `~/.copilot/hooks/ember.json` (or `$COPILOT_HOME`) | `UserPromptSubmit` | `Stop` | `PostToolUse` |
| Gemini CLI | `~/.gemini/settings.json` | `BeforeAgent` | `AfterAgent` | `AfterTool` |
| opencode | `~/.config/opencode/plugins/ember.js` (or `$XDG_CONFIG_HOME/opencode/plugins`) | `chat.message` | `session.idle` | `tool.execute.after` |
| Qwen Code | `~/.qwen/settings.json` | `UserPromptSubmit` | `Stop` | `PostToolUse` |
| Amp | `~/.config/amp/plugins/ember.js` (or `$XDG_CONFIG_HOME/amp/plugins`) | `agent.start` | `agent.end` | `tool.result` |
| Antigravity | `~/.gemini/config/hooks.json` | `PreInvocation` (first model call of a turn) | `Stop` | `PostToolUse` |
| Factory Droid | `~/.factory/settings.json` | `UserPromptSubmit` | `Stop` | `PostToolUse` |
| Windsurf | `~/.codeium/windsurf/hooks.json` | `pre_user_prompt` | `post_cascade_response` | `post_write_code`, `post_run_command` |

Antigravity has no "prompt submitted" hook, so Ember reads the latest user
prompt (`lastUserInput`) on the first model call of a turn. To count it once, it keeps
a salted hash of that prompt, never the text, in `~/.ember/editor-sessions/`. Its hooks live under
one entry named `ember`; your other hooks are untouched.

Existing settings are kept, a backup is saved, and installing twice changes
nothing. Gemini and Copilot hooks answer `{}` on stdout, which both read as
"no opinion", so a hook can never block a prompt. The opencode plugin is a
small JavaScript file you can read; it runs `ember hook opencode` and ignores
any error. It will not overwrite an `ember.js` plugin that is not Ember's.

## JetBrains Junie CLI

`ember setup junie --write` adds hooks to `~/.junie/config.json` (or
`$JUNIE_HOME/config.json`) for `SessionStart`, `UserPromptSubmit`, `Stop` and
`PostToolUse`. The hooks print nothing, because Junie adds hook output to the
model's context.

Only `SessionStart` and `UserPromptSubmit` name the project (`project_path`), so
Ember keeps that project name in `junie_project.json` in its data folder and
uses it for the turn's `Stop` and tool events, for up to 12 hours.

What this does not cover:

- With two Junie sessions open in different projects, turn and tool events go to
  the project of whichever session was prompted or started last.
- Junie sends `UserPromptSubmit` from its terminal UI only, so headless runs and
  ACP clients log no prompts.
- The Junie plugin inside JetBrains IDEs is not tracked.

## Editor time (WakaTime plugins)

Work you type by hand in an editor leaves no trace in an agent's hooks. If your
editor has a WakaTime or Hackatime plugin, `ember wakatime on` sends its time to
your Ember server too. **Hackatime keeps getting it**, or WakaTime, or whichever
server the plugin sent to before.

`on` starts a small program on your computer and points the plugin at it: `api_url`
and `api_key` in `~/.wakatime.cfg` change (also found at
`$WAKATIME_HOME/.wakatime.cfg` or `~/.config/wakatime/wakatime.cfg`; on Windows,
`%USERPROFILE%\.wakatime.cfg`). `off` puts the file back exactly as it was. If you
changed the file yourself in between, only those two lines go back.

- **Passed on as it came.** The old place gets the plugin's requests unchanged,
  bulk ones included, with your own key for it. Ember gets the same body with your
  Ember token. Neither gets the other's key.
- **When a place doesn't answer,** its requests wait in `~/.ember/wakatime-queue/`,
  in order, and are tried again after 5 seconds, then less and less often, up to
  every 10 minutes. They survive a restart. Each place has its own queue.
- **The cap** is 20,000 requests or 32 MB for each place. When the queue for the old
  place is full, the plugin is told to try later and keeps new time in its own file
  until there is room. When the queue for Ember is full, the oldest goes first.
  `ember wakatime status` says how much waits, why, and what was dropped.
- **Refused requests** (`400`, `413` or `422`) are dropped and counted there, as the
  plugin itself would do. After a wrong key (`401`) the time waits until the key works.
- **While Ember is paused** (`ember pause`), Ember gets nothing, also not later: a
  heartbeat the plugin kept and sends after `ember resume` is judged by its own time.
  What was waiting for Ember before the pause is sent after it. The old place gets
  everything.
- **Excluded folders** (`ember exclude`) are left out for Ember in the same way, by the
  file's path or the project's name, and also out of what was still waiting.
- **After `off`,** what is still waiting is tried for up to 30 days.
- `on` stops and changes nothing if the config has `import_cfg` or `proxy` in it. If
  the key comes from `api_key_vault_cmd` or `WAKATIME_API_KEY`, Ember can't pass time
  on to the old place, says so, and asks for `--yes`.

**If you ran `ember wakatime on` with Ember 0.1.3 or older,** neither place got your
editor time: WakaTime's own tool refuses keys that look like Ember's. It kept the
time on your computer. Run `ember wakatime on` again. Your old address and key come
from Ember's backup, and the kept time goes to both. `ember status` tells you if this
is you.

### The routes

Something that isn't a WakaTime plugin can send heartbeats to an Ember server itself.
The key is the token `ember login` uses, as `Authorization: Basic base64(token)` or
`Bearer <token>`. These paths are accepted, with `/users/current/heartbeats` for one
heartbeat and `/users/current/heartbeats.bulk` for a batch:

- `/api/hackatime/v1/users/current/heartbeats[.bulk]`
- `/api/v1/users/current/heartbeats[.bulk]`

The answers follow Hackatime, which follows WakaTime: `202` for one heartbeat,
`201` with a `[body, status]` pair for each heartbeat in a bulk request, `400`
for bad data (the plugin drops it instead of retrying) and `401` for a wrong key.

### What is stored

Only four things per heartbeat: the time, the project name, the category and
whether it was a save (`is_write`). The file path or URL (`entity`), the line
number and the branch are read from the request and thrown away. They are never
written to the database, a log or a response. Editor name, machine name, language
and AI fields are not stored either.

### How it turns into time

- A heartbeat is worth the time until your next one, but at most 2 minutes
  (the same timeout Hackatime uses). After a longer break, the last heartbeat
  before it is worth 2 minutes. The newest heartbeat is worth nothing until the
  next one arrives, so a total can grow a little after it was first shown.
- The time goes to the heartbeat's project and to its UTC day (see "Time zones"). A day never counts
  more than 24 hours.
- The same time and project sent twice (plugins resend after errors) is stored
  once.
- Heartbeats in the category `ai coding`, anything else starting with `ai `, any
  with an `ai_*` field, and browser heartbeats (`browsing`, or type `url` or
  `domain`) are acknowledged but not stored: they are not hand work.
- A heartbeat's time must be between one day before the account was made (and
  no more than 31 days back, like sync) and 5 minutes from now. Others are
  answered `400`. A bulk request holds at most 1000 heartbeats.
- Each account may send 120 heartbeat requests a minute. Each address, 600.

On the profile, editor time shows as its own line, "Editor time from WakaTime
plugins", with its projects. It is never added to the logged time above it: you
may have been typing while an agent ran, so the two overlap and are kept apart.
It is also not backed by receipts, so it counts as logged, not verified.

### Status bar

WakaTime plugins ask the server for the text in the editor's status bar. With
`ember wakatime on`, the place you used before answers, and Ember only if you had none
or it can't be reached. Ember
answers `GET /api/hackatime/v1/users/current/statusbar/today` (and the same under
`/api/v1/`) with the same key as heartbeats, in WakaTime's shape:

```json
{"data": {"grand_total": {"text": "1h 20m AI-assisted · 45m editor", "total_seconds": 4800}}}
```

`text` shows today's logged time and editor time side by side. "Today" is the
user's own day (UTC until they have synced an offset). A part that
is zero is left out, and `0m` shows when both are. They overlap, so
`total_seconds` is the larger of the two, never their sum. Each account may ask 60
times a minute, each address 600.

### Clean-up

Heartbeat rows are only needed to work out editor time, so rows older than 45
days are deleted, at most once an hour, when a heartbeat request comes in. The
per-day editor time that was already worked out stays.

## One total with Hackatime

`PUT /api/hackatime` with the account's token turns it on, `DELETE` turns it off and
deletes everything read, `GET` answers `{"on", "names", "status", "partial", "checked_at",
"read_back_to"}`. A PUT with `{"names": false}` keeps project names that only Hackatime has
off public pages and routes (they show as "Private project"). A later PUT without it, or with
`true`, shows them, and `false` never hides them again. `PUT /api/hackatime/pauses` takes
`{"pauses": [[start, end], ...]}` in unix seconds, with a null end for a pause still going on,
and leaves that time out. It never turns the total on. It needs a Slack id from Hack Club sign-in (409 without one).
A 404 to PUT means this server has it off (`EMBER_HACKATIME=off`) or is too old. The rules are in
[how-time-is-counted.md](how-time-is-counted.md#one-total-with-hackatime).

The server calls Hackatime's public routes with no key: `trust_factor`, `projects`,
`heartbeats/spans` and `stats`. It reads one account at a time, asks about the last
three days each time, walks back one year in 30-day steps the first time, and walks it
again each week. It keeps start, end and project of each stretch (`hackatime_spans`).
What is added is worked out on every read from those and what Ember has at that
moment, so a late sync or a move can't leave a minute counted twice.

Only `GET /api/hackatime` (the person) and program-key routes give the exact `status`.
Public pages and routes always say `on`, so nobody else learns that an account is banned
or that someone has a second one.

| `status` | Meaning | Time read before |
|---|---|---|
| `ok` | included | kept |
| `waiting` | turned on, not read yet | kept |
| `unreachable` | Hackatime didn't answer; tried again in 30 minutes | kept |
| `private` | the person's Hackatime public stats are off | deleted |
| `not_found` | no Hackatime account has the Slack id | deleted |
| `banned` | Hackatime's trust level is red | deleted |
| `shared` | two Ember accounts have the same Slack id | deleted |
| `no_slack_id` | the Ember account has none | deleted |

`total_credited_secs`, `verified_secs` and everything else on the profile stay Ember's own. The
profile's `combined` holds `{total_secs, ember_secs, hackatime_secs, projects, status,
partial, checked_at}`, or null when it is off. A project's JSON and a receipt's JSON have
`hackatime_secs`. When two receipts for a project cover the same time, only the first
one shows it.

## Sending hours to Hackatime

For programs that read only Hackatime. Off unless the server has
`EMBER_HACKATIME_SEND=on` **and** the person ran
`ember auto on hackatime-send --project NAME`. The server says what may be sent; the
person's computer sends it, with the Hackatime key in its WakaTime config. The key never
reaches the Ember server.

About once an hour the computer:

1. reads `GET /api/hackatime/send`:
   `{"available": true, "projects": [{"project", "private", "sent_secs"}], "stretches": [{"project", "start", "end"}]}`
   (Unix seconds);
2. reads the person's own heartbeats around those times from Hackatime, and leaves out
   the minutes it already has;
3. tells `POST /api/hackatime/send/claim` which parts it will send. The server writes them
   down **before** anything is sent, and answers with the parts to send;
4. sends them to Hackatime as heartbeats, then tells `POST /api/hackatime/send/done`.

If the connection drops in between, the same heartbeats are sent again. Hackatime drops
exact repeats, so they count once.

| Heartbeat field | Value |
| --- | --- |
| `project` | `ember - NAME` |
| `category` | `ai coding`, for all of it |
| `type`, `entity` | `app`, the project's Ember page |
| `time` | the first is 120 seconds into the stretch, then every 120 seconds, and one at the end |
| `user_agent`, `machine` | `ember/1`, `ember` |

Hackatime counts up to 120 seconds *before* each heartbeat, which is why the first one is
not at the start. Which time is sent is in
[how time is counted](how-time-is-counted.md#sending-hours-to-hackatime). If you read both
Ember and Hackatime, skip projects that start with `ember - `, or you count those hours twice.

## Hackatime totals reported by your computer

`PUT /api/external/hackatime` takes `{"account": "12345", "from": "2026-12-05",
"to": "2026-12-06", "days": [{"date": "2026-12-06", "project": "game", "secs": 4800}]}`
with the account's token. The rows replace that user's earlier Hackatime rows
for every day from `from` to `to`, so a project renamed or deleted on Hackatime
leaves nothing behind. Days are UTC days. At most 366 days and 400 rows, nothing
before 2020-01-01, nothing more than a day ahead, at most 86,400 seconds a day.
The first `account` sticks: a different one gets 409 until `DELETE
/api/external/hackatime`, which removes every row and forgets the account.

These numbers are reported by the person's computer and the server cannot
check them, because the Hackatime key never leaves that computer. They show on
the profile under `external.hackatime` (`reported_by`, `checked: false`), are
never added to credited, verified or editor time, and no leaderboard, program
total, share card, status bar or Hackatime-shaped route reads them. Turning on one
total (above) deletes them, and then they are no longer shown.

### Reading Hackatime at each sync

This is only for servers without `/api/hackatime`.

`ember auto on hackatime` asks first (`Turn on? [y/N]`, or `--yes`). It needs a
Hackatime key in your WakaTime config (or in Ember's backup when `ember
wakatime on` is active), a successful `users/current` call, and Hackatime public
stats on. After that, each background sync (at most every 10 minutes) asks
Hackatime for yesterday and today, UTC days, and sends them with
`PUT /api/external/hackatime`. Once a day it checks public stats with no key; if
they are off it deletes the totals and sends nothing until they are on again.
A Hackatime failure never fails the sync: it is written to `hackatime.json` for
`ember auto` and `ember status` to show. `ember auto off hackatime` deletes the
totals from the server; if the server is down it keeps a mark and every sync
retries.
