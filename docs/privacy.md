# Privacy

Ember counts how long you build, not what you build. This page says what it
keeps, what leaves your computer, who can see it, and how to get rid of it. The
full table is in [data-map.md](data-map.md).

This is a plain-language summary written by the people who build Ember. It is
not legal advice. Items marked **TBD** are open questions we list in the
[data map](data-map.md#open-items); don't treat them as promises yet.

Words used here: a *hook* is a small script an AI tool runs when you send a
prompt; a *hash* is a short fingerprint of some data that can't be turned back
into the data; a *receipt* is the file you send to prove your hours.

## What Ember never collects

Prompt text, AI replies, code, file contents, file names or paths, window
titles, which keys you press. Ember does look at *when* you last used the keyboard or
mouse (see [below](#keyboard-and-mouse-use-on-by-default)). Hooks read a prompt once to count its
characters and words, then drop it. A test in the repo checks that text from a
hook does not end up in the log.

The one exception is `ember kindle`, which you start yourself. It takes
screenshots and keeps them on your own computer (see [Kindle](#kindle-opt-in)).
Ember never uploads one by itself. The only way a picture leaves is
`ember kindle share`, after you have seen the exact video and typed `share`.

## On your computer

Everything starts in `~/.ember/` (or `$EMBER_DIR`):

- `ledger.jsonl`: one line per event. Each line has a timestamp, the project
  name, the tool (`claude-code`, `cursor`, `codex`, `git`, ...), the kind (prompt,
  agent stop, commit, ...), for AI tools a salted hash that tells their sessions apart, for prompts only, character count, word count,
  whether it was generic (4 words or fewer, naming nothing specific) and a salted
  SimHash and MinHash of its words (the salt stays on your computer, so it holds no text and can't
  be reversed into words; within your own account they do show which prompts share words), and for edits and commits the
  number of lines added, lines removed, bytes changed and files changed (no file names or code),
  for test runs how long they took, and for prompts a yes/no for whether the run was non-interactive
  (like `claude -p`). Receipts carry the same counts per commit (lines added and removed, files changed). Lines are hash-chained, so edits
  show up in `ember verify`.
- `config.json`: the server address and your token (file mode is private).
- `seals.jsonl`: signed notes the server sends back after a sync.
- `tokens_off`: a marker made by `ember tokens off` (see below).
- `remotes.json`: servers you added with `ember remote add` (the host name and how
  far each was read), and `remote_pauses.json`: when you paused Ember, so a server's
  events from then are left out. Never uploaded. On such a server,
  `remote_reader.json` holds a hash standing for the computer that reads it.
- `ssh_hosts.json`: servers Ember noticed you using over SSH, so it can offer to count AI tools
  there, ones you said no to, and ones it put its program on. It reads the words your running `ssh`
  programs were started with, never what you type in them. Never uploaded. Turn it off with `ember auto off servers`.
- `wsl.json` and `wsl/`: WSL distros you added with `ember wsl add` ([wsl.md](wsl.md)). Never uploaded.
- `codex.json`, `last_auto_sync`, `ledger.lock`, `token_revoked`: bookkeeping.
- `explain.html`: the page `ember explain --web` (or the app's "why did this count?") writes: times,
  project names, tools and the rule behind each stretch. Private file mode, never uploaded, and it
  loads nothing from the web. It is written again each time you ask.
- `map.html`: the page `ember map --web` writes: the names of files in that project, the time
  on each and your commit messages, but no code. Private file mode, never uploaded, and it loads
  nothing from the web. `ember map` reads git and, in the sessions Claude Code keeps in
  `~/.claude/projects`, which file it changed when. The log still has no file names in it.
- `journal/`: devlog drafts from `ember journal`, built from your own git commit
  messages. Never uploaded.

The **project name** is the name of the git repository's folder, or the current
folder's name if there is no repository. That is a name you chose, so check it
doesn't contain anything you wouldn't want on a public page.

Ember also edits the hook files of the tools you ask it to set up (for example
`~/.claude/settings.json`) and keeps a `.ember-backup` copy of the old file.

## Art apps (only the ones you choose)

For an app added with `ember apps add`, Ember checks every 2 seconds how long ago you
last used the keyboard or mouse and whether that app is in front. It logs stretches of
time with the app's name and your project for it. It never reads keys, window titles,
file names or what is on screen, and it logs nothing while another app is in front.
The app's name is part of a receipt you submit, like any tool's name. `ember apps
remove` stops it.

## What leaves your computer

Nothing leaves until you run `ember login`. After that:

**Hackatime status.** `ember wakatime status` sends the Hackatime key found in your WakaTime config to Hackatime, and only there, to read today's total. Nothing goes to the Ember server. The number is shown as Hackatime counts it and is never added to an Ember total.

**Sync.** Hooks start a background sync at most every 5 minutes. Set
`EMBER_AUTO_SYNC=0` to turn that off and run `ember sync` yourself. A sync sends
what `ember export` prints. That is one row per project per UTC day:

```json
{"date": "2026-12-04", "project": "my-game", "credited_secs": 1740,
 "inferred_secs": 1080, "agent_alone_secs": 2880, "prompts": 12, "generic_prompts": 2}
```

and one work block for each stretch of time, with its **start and end**, project,
tool, and whether it was you, inferred, or the AI alone:

```json
{"start": 1798159408, "end": 1798159479, "project": "my-game",
 "tool": "claude-code", "kind": "human"}
```

plus the log's entry count and latest hash, a random device id and your time zone's
offset. Run `ember export` to see exactly what would go. No prompts, code, file names,
commit messages or other text. Before anyone but you sees the blocks, their times are
rounded to 15 minutes, the tool is dropped and private project names are hidden (see
"Who can see what").

**Receipt.** Only when you run `ember receipt --submit`. It contains:

- the chosen project's events (timestamps, kinds, prompt counts, edit sizes as line and byte counts),
- that project's git commits in the window: hash, time and commit subject line,
- every other entry in the same stretch of log reduced to hash links, so your
  other projects stay private and the chain still verifies (time you moved here
  with `ember move` is the exception: it is sent with its old project's name, and
  the preview says so before you submit),
- server seals from your earlier syncs.

`ember receipt --submit` asks you to confirm before it sends (`--yes` skips
the question). Use `--out FILE` to save it and read it first. Commit subject lines are text you
wrote, so read them before you submit.

**Link a repo.** `ember link` sends the GitHub URL you give it.

**Editor time (optional).** After `ember wakatime on`, your WakaTime-style editor
plugin sends to a small Ember program on your computer. That sends file paths, line
numbers and branches to the Ember server, which reads them and throws them away. It
keeps only time, project, category and whether it was a write.

The program also sends everything the plugin says, unchanged, to the place it went to
before, such as Hackatime. That place gets what it got without Ember. Your key for it
stays on your computer: it goes to that place only, never to the Ember server.

`ember pause` and `ember exclude` cover this too: the Ember server gets no editor time
from while you were paused, or from a folder you excluded. The other place still gets
it, as it would without Ember.

**Reports of missing time.** Only when you run `ember missing --send` or press send in the app, and
`ember missing --send` shows all of it first: the day and times, what you wrote, your Ember version, system
and connected tools, how many minutes counted, and fixed words for what was found (such as `paused`).
No project, folder or file names, unless you write them. Whoever runs the server reads it, with your username.

**Hand edits.** The time, the project and how many lines and bytes you changed, like any other edit. No
file name or code (see [below](#hand-edits-on-by-default)).

**One total with Hackatime (on by default, a day after you were told).** Once you are signed in, `ember report`, `ember status`, `ember login` or the desktop app tells you about it. If you don't say no (`ember auto off hackatime`, or "turn it off" in the app), it starts with a sync a day or more later. Never told means never on. It lets the Ember server ask Hackatime for your public time, by the Slack id you signed in with. Hackatime learns that this Ember server asked about you. Your Hackatime key isn't used. The server keeps the start, end and project of each stretch from the last year, and shows your hours and the sum on your profile and to programs that ask for both. **Project names that only Hackatime has stay hidden**: they show as "Private project" to everyone but you, until you choose to show them with `ember auto on hackatime`. A project Ember already shows keeps its name. Exact times go only to you and to programs with a key; everyone else gets them rounded to 15 minutes. `ember private on NAME` hides a project's name here too. While Ember is paused, Hackatime time isn't added either: your computer sends the server the start and end of each pause for that, and nothing else about it. The list of excluded folders never leaves your computer, so the server can't leave one folder out. Instead, the total doesn't start by itself while a folder is excluded, and stops and is deleted if you exclude one later. If you turned it on yourself, it stays on and still adds that folder's Hackatime time. `ember auto off hackatime` deletes all of it. So does turning off public stats on Hackatime, the next time Ember asks (within 6 hours).

**Sending hours to Hackatime (off by default).** Only if the server allows it and you run `ember auto on hackatime-send --project NAME`. About once an hour your computer reads your own Hackatime heartbeats around the times to send, then sends Hackatime the times Ember credited you, the name `ember - NAME`, and a link to that project's Ember page. No file names, prompts or code. Your Hackatime key goes to Hackatime and nowhere else. The Ember server learns which of those minutes Hackatime already had, and nothing else about them. It keeps a list of what was sent, so nothing is sent twice. Private projects are never sent. `ember auto off hackatime-send` stops it; what Hackatime already has stays there.

**Hackatime totals read by your computer (only with an older server).** If you turn on reading Hackatime, your computer sends each day's seconds per project and your Hackatime user number. They show on your profile as "From Hackatime", marked as reported by your computer and not checked by Ember, and are never added to an Ember total. Turning it off (`ember auto off hackatime`) deletes them from the server. The key stays on your computer and goes only to Hackatime. The first time, your past days back to 2020-01-01 are sent too, a window at a time over several syncs. After that, at most every 10 minutes, a background sync asks Hackatime for the last two days, and once a day checks whether your Hackatime public stats are off (and if so deletes and sends nothing).

## Who can see what

Public, no sign-in needed, whether or not you join the leaderboards: your username,
hours per project and per day, when in the day you worked (rounded to 15 minutes),
your time zone, your current streak, your last sync time, verified hours, your Hackatime hours unless you turned that off (their project names only if you chose to show them), receipt pages, and the repo URL you linked.
Profiles live at `/u/<name>`, receipts at `/s/<id>`, and the same data is
available as JSON.

- Your username comes from the first name on your Hack Club account, plus a
  random suffix if it's taken. **TBD:** a first name is personal; users should
  be told before it becomes public.
- `ember private on` replaces a project's name with "Private project" on profile
  pages and in the Hackatime-style API. The hours still count toward your
  totals. **It does not fully hide the name yet:** a receipt's JSON still
  shows the project name (see the data map).
- Leaderboards are opt-in. Until you join (`PUT /api/leaderboard/me`), you
  are on no board. A board shows your username, rank and credited time, at most
  14 hours per day. It never shows project names. You can leave any time.
- A program's weekly board is a separate choice (`ember leaderboard join
  PROGRAM`). Only then does it show, to anyone, your username and the number of
  days that week you worked on your program project. It shows that you are in
  the program. It shows no hours or project names. You can leave any time.
- Three numbers for all public accounts together (hours, hours this week,
  number of accounts) are public at `/.well-known/trackertracker.json`. Your time
  is part of the sum only if you chose to go public (asked at `ember login`, or
  `ember leaderboard join`). Nothing in it names you.
- A reviewer opening a receipt sees the project name, claimed and recomputed
  hours, prompt counts, commit subjects, and holds and notes. The reviewer card
  at the top of a receipt also shows counts of hand edits, test runs, commit
  events, days with activity and non-interactive prompts, for private projects
  too. A private project's commit sizes and repo stay hidden. A YSWS program with a key
  can read per-user totals, the exact times you worked and project names (private ones hidden).
  Whoever runs the server decides which programs get one.
- Someone with the link to a timelapse you shared sees the video and your username.
- Nobody can read prompts, code or files, because the server never gets them. (A
  timelapse you share shows whatever was on your screen.)

## On the server

For each account: username, a hash of your token (the token itself is not
kept), the date it was created, and a Hack Club id if you signed in with Hack
Club. The server asks Hack Club for the `name` and `slack_id` scopes. It uses
the name to pick a username and does not store your name. Your Slack id is
stored with your account (it lets programs that use Slack ids look you up).

Also kept: daily totals, work blocks, one row per sync (time, entry count, head hash),
private-project and linked-repo settings, editor-time rows, and any receipts
you submit in full.

The app does not write IP addresses to its database. The rate limiter keeps them
in memory. The host (Nest, in Helsinki, Finland, or Fly.io) may keep ordinary request logs;
**TBD:** confirm and state how long.

## What the server keeps, and for how long

| Data | Kept | Notes |
| --- | --- | --- |
| Account (username, token hash, Hack Club id, created and last-sync times) | until you delete the account | the token itself is never stored |
| Daily totals (`days`) and editor time (`editor_days`) | until you delete the account | numbers only |
| Work blocks (`blocks`: start, end, project, tool) | until you delete the account | other people get the times rounded to 15 minutes |
| Syncs (time, entry count, head hash) | 400 days, then pruned | the earliest row and the highest-entry row per account always stay (see below) |
| Heartbeats (time, project, category, is_write) | 45 days | `editor_days` keeps the totals |
| Hackatime time the server read, and your pauses (`hackatime_links`, `hackatime_spans`, `hackatime_pauses`) | until you turn it off, turn off Hackatime's public stats or delete the account | about the last year is read |
| Projects you send to Hackatime (`hackatime_send`), and which times were sent (`hackatime_sent`) | the projects until you turn it off, the times until you delete the account | the times stay after you turn it off, so they are never sent twice |
| Hackatime totals you reported (`external_days`, `external_accounts`) | until you turn it off or delete the account | not on the 45-day prune |
| Receipts | until you delete the account | they are public to anyone with the link |
| Timelapses you shared as a link | the 1 to 30 days you chose (14 if you didn't), or until you delete it or the account | the video is a file on the server's disk, never in its backups |
| Reports of missing time you sent, and the answers (`missing_reports`) | until you delete the account | only you and whoever runs the server can see them |
| Private-project flags, linked repo URLs | until you delete the account | |
| A program you asked for at `/programs` (`program_requests`: what you wrote, your Hack Club and Slack ids, the decision) | until you delete the account, unless it was approved | an approved program stays, since its reviewers and members still use it |
| Hold releases and undos (`hold_releases`: program, reviewer, reason, time) | until you delete the account | your export has them without the written reason, which only the program and whoever runs the server can see. The server's audit log keeps the receipt id, the program and the reviewer's name after that |
| Program reviewer decisions and reviewer-entered hours (`approvals`, `manual_hours`) | kept after you delete the account | a program's payout record; holds your user id, not your name, so the same hours can't be paid twice by signing up again |
| Hashes of the log entries a program approved time for (`paid_entries`; not your other projects' entries) | kept after you delete the account | only the hashes, with no account id, name, project or time, for the same reason |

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

(`GET /api/me/export`, bearer.) One JSON file with your account (including your
Hack Club and Slack ids), days, syncs, receipts, heartbeats, editor time,
private projects and repo links. Token hashes are left out. The file is created
readable only by you.

## Deleting

**On your computer:** delete `~/.ember` to remove everything local.

**On the server:**

```sh
ember account delete
```

It asks you to type your username (or pass `--yes-delete-<username>`). The server
then deletes the account and every row tied to it, receipts and shared timelapses included, in one
transaction (program payout records stay, see the table above), and the command removes your saved login. Your local log is kept, so
you can still run `ember report`. `DELETE /api/me` with `{"confirm": "<username>"}`
does the same over the API. A deleted username can be signed up for again.

The server's backups still hold the account until they are deleted, at most 14 days
later. If one has to be restored in that time, accounts deleted since are deleted
again, unless the database that knew about it was lost too.

You can turn your token off without deleting data: `ember logout` forgets it on
this computer, `ember logout --revoke` turns it off on the server, and
`ember token rotate` swaps it for a new one. Taking a project private does not
delete anything.

## Age

Many people who use Ember are teenagers. Ember is meant for Hack Club, whose
members are 18 and under. **TBD:** a Hack Club adult or lawyer should review how
a minor's data, a public profile, and consent are handled.

## Updates (on by default)

At most once a day, `ember report` (only in a terminal) and the desktop app ask
`api.github.com` for Ember's latest release, to say when a newer version is out.
Nothing about you or your work is in the request; GitHub sees your IP address.
The command-line `ember` also updates itself about once a day, downloading the
release from GitHub the same way. `ember update --auto off` stops that.

Turn both off with `ember update --notices off` or `EMBER_NO_UPDATE_CHECK=1`.

## Keyboard and mouse use (on by default)

This is how reading and coding by hand count, with or without an AI tool in use. While your
computer is on, a process on it asks the system these things every 2 seconds:

- **How many seconds ago the keyboard or mouse was last used.** Not which key.
- **Which app is in front, and which one the mouse is over.** The second is how a video beside your
  terminal is told from work. To find it, Ember looks up where the mouse is and drops that at once. Each name is
  compared with lists of terminals, editors, AI coding apps and web browsers built into Ember, then dropped.
  Not which page a browser shows. It is never written down, and neither is a window title.
- **Where the program in front is stored** and, for Python, Node and the like, which file it was told
  to run, read from its command line. This is how trying your own game or app counts. Both are
  compared with the folders of your projects, then dropped. On Windows only where the program is
  stored is read, and on Wayland nothing.
- **On Wayland** each desktop says it its own way. Sway, Hyprland and similar send every
  window's app and title to any program that asks for the list; Ember throws the titles
  away unread. On KDE it loads a small script into KWin while it watches, and on GNOME
  `ember auto on activity` adds a small extension (removed by `ember auto off activity`).
  The script and the extension hand over the app's class only. Like any program in your
  session, others can ask the GNOME extension too. Wayland tells no program where
  the mouse is, so that isn't looked up there.

Your log gets stretches like this: "active for 60 seconds, project my-game". Not which app it was,
with two exceptions: art apps you [choose yourself](#art-apps-only-the-ones-you-choose) are named, and time in
your project's own program is labelled `own-program` (not its name or where it is). A receipt you send
shows how long that was, so a reviewer can tell testing from coding.
They go where your other events go: into your daily totals when you sync, and into a receipt you
submit. A receipt shows when you were at the keyboard in that project, like its prompts already do.

With no AI tool used in the last 30 minutes, time is logged only within 10 minutes after a change
you saved or a commit, in a git repository Ember knows ([hand edits](#hand-edits-on-by-default)).
For this, Ember starts with your computer: one entry for your user (a LaunchAgent, an `autostart`
file or a `Run` value), also used for art apps. It also keeps the time you last used a coding app
in one small file (`activity_at_work`), which is never sent.

- **You are told first.** Nothing is looked at before `ember setup`, `ember report`,
  `ember status` or the desktop app has shown you a notice about it, also after an update. Browsers, the
  app under the mouse, hand edits and coding with no AI around came later: if you saw an older notice, they
  don't start until you saw the new one. If you had turned activity off, they don't start at all.
- **Off switches:** `ember auto off hand-coding` goes back to looking only while you use an AI tool, and for
  30 minutes after, and takes the startup entry away unless art apps or `ember wakatime on` need it. `ember auto off activity` stops all of this. The box under
  setup in the desktop app turns off this and hand edits together. `ember pause` stops it too.
- macOS asks for no permission, because this doesn't read keys or the screen.

## Hand edits (on by default)

A process on your computer reads the text files of your git repositories every 20 to 50 seconds,
to see which lines changed. It keeps only hashes of lines, in memory. The log gets the time, the
project and how many lines and bytes changed. No file name or code is written down or sent.

- **Which repositories:** those you used an AI tool in during the last 30 minutes. With coding
  without AI on, also those where in the last 30 days you used an AI tool, made a commit with Ember's git
  hook, saved a change Ember counted, or ran `ember auto on hand-coding`. Those are read only while you are
  using a coding app. Ember never searches your disk for others, and never reads a folder you excluded.
- **What it remembers:** the folder, project name and time of last use of each, in `hand-edits/`. Never
  sent. Deleted after 30 days (30 minutes with coding without AI off), or when you turn hand edits off.
- **You are told first,** in the same notice as [keyboard and mouse use](#keyboard-and-mouse-use-on-by-default).
- **Off switch:** `ember auto off hand-edits`. This also stops counting coding with no AI around.

## Before Ember (local only)

`ember lookback` reads the sessions Claude Code keeps in `~/.claude/projects` to work
out your hours from before you had Ember, and git for when you made commits in those
folders. So does `ember setup`, until Ember has logged something itself, to tell you if
there is anything to see. It counts the words of each prompt and drops the text, like
the hooks do. It stores nothing, never uploads anything, and leaves out folders you excluded.

## Token stats (local only)

Nothing is read until you run `ember tokens`, and `ember tokens off` stops that. It reads the token counts that
Claude Code and Codex already write in their own session logs and add them up
per model. It reads only the model name, the time and the counts, stores
nothing, and never uploads or syncs them.

The cost beside each model is an estimate, worked out on your computer from API
list prices built into Ember, with the date they were read. It is what the same
tokens would cost through the API, not your subscription bill. It leaves out
extras such as web search fees, regional surcharges and, for Codex, cache write
surcharges. A model Ember has no price for shows as unknown.

## Browser extension (opt-in, local only)

The extension in `extension/` counts time on `localhost` pages and, if you turn
them on, on `chatgpt.com` and `claude.ai`. It does nothing until you run
`ember setup browser --write`, load it, and tick a box in its popup. Each chat
site has its own box, and ticking it is when the browser asks you to let the
extension see that site. Unticking it gives the permission back.

Every 30 seconds, if the focused tab is a counted page and you were active in the
last minute, it sends one tick to your local `ember` program (through native
messaging). Ember logs it as a `test_run` event from the tool `browser`,
`chatgpt-web` or `claude-web`, at most once every 25 seconds. A chat tick is only
logged under a project you picked.

The tick holds the site's name (ChatGPT or Claude), your project name, and
nothing else: no URL, page title, chat text or port. No script runs on any page,
so the extension cannot read a chat. The extension never contacts a server. The
popup asks your local `ember` for your recent project names to suggest them.

The tool name is part of the event, so it goes wherever your events go (a
receipt you submit shows you used that chat site).

## Read check (VS Code)

In a git project where you used an AI tool in the last 7 days, Ember's VS Code
extension marks new lines you didn't type until they were on your screen long
enough to read. To do that it reads your changed files and `git diff` inside VS
Code. Excluded folders and paused time are left out.

- `~/.ember/read-check.json` keeps, for each project and day, two numbers: how many
  such lines you committed, and how many had been on your screen. No code, file
  names or commit hashes. Days older than 91 days are deleted.
- VS Code's own storage for the folder keeps a scrambled code for each new line, so
  it knows them again after a restart. The line itself is not kept.
- **Nothing is sent unless you ask.** Sync leaves it out. `ember receipt
  --read-check` adds the two numbers, added up over the receipt's days, to that
  receipt. With `--submit`, the preview lists them before you say yes, and they are
  shown on the public receipt page.
- It is not time, and changes none. To turn it off, set `ember.readCheck` to false
  in VS Code. Deleting `read-check.json` removes the numbers.

## Terminal tries (opt-in)

Off until you run `ember setup terminal --write`. That adds one line to your
`~/.zshrc` or `~/.bashrc` (`~/.bash_profile` on a Mac), which reads
`~/.ember/terminal.sh`. When a command you typed ends, the script looks at whether
it was your program, its tests, a build or a board flash.

- `~/.ember/tries.jsonl` gets one line for each: when it started, the project name,
  which of the four it was, how many seconds it took, and whether it failed. Lines
  older than 91 days are deleted.
- **The command is never kept**, and doesn't leave your shell. Neither do its output,
  arguments, file names or folder.
- It stays off in the terminals of VS Code, Cursor, Zed and JetBrains editors, and in
  AI tools that say so, because an AI's commands look like yours there. Nothing is
  noted while Ember is paused or in an excluded folder.
- **Nothing is sent unless you ask.** Sync leaves it out. `ember receipt --tries` adds
  counts to that receipt: how many runs, how many failed, how many of those worked
  later, and the one that failed most often (tests, program or board, how many times,
  over how many minutes). With `--submit`, the preview lists them before you say yes,
  and they are shown on the public receipt page.
- It is not time, and changes none. `ember setup terminal --remove --write` takes the
  line and the script out. Deleting `tries.jsonl` removes the notes.

## Kindle (opt-in)

`ember kindle` is a screen timelapse. It does nothing until you run
`ember kindle record`, press "start recording" under "timelapse" in the
desktop app, or say yes to [timelapses that start on their
own](#timelapses-that-start-on-their-own). In the app, a red bar, the window's title and the tray icon say
that it is recording, and quitting the app ends it. Then it takes a screenshot every few seconds with a tool
your system already has (`screencapture`, PowerShell, `grim`, `scrot` and
similar) and chains each frame to the one before with a hash. `ember kindle
stitch` builds a video from the frames with `ffmpeg` on your computer.

- Frames, the chain and the video stay in `~/.ember/kindle/<name>/`. **Nothing
  from Kindle is sent to the Ember server unless you ask.** Sync sends nothing
  from it, and `ember kindle receipt` only prints a summary on your own screen.
- If you run `ember receipt --kindle NAME`, the receipt also carries a summary of
  that session: the first and last picture's time, how many pictures (and camera
  pictures), active time, pauses, repeated pictures, whether it looked frozen,
  and the last hash of the chain. No pictures, video, session name or app list.
  With `--submit`, the preview lists it before you say yes, and it is shown on
  the public receipt page.
- A screenshot shows everything on your screen, including other windows and
  private files. Close anything private before you record, and stop recording
  (or delete the folder) if something private showed up. Deleting
  `~/.ember/kindle/` removes every frame.
- To record less, use `--app blender,kicad`. Kindle then pictures only the window
  of an app you named, only while it is in front, and matches the app by its
  window class or program name, never by window title. Depending on your desktop,
  something on top of that window (a pop-up, a notification) can show in the
  picture or appear as a black patch. Where one window can't be
  pictured (some Wayland desktops), `--app` refuses to run instead of picturing
  the whole screen. On GNOME with Wayland it works only for the apps `ember apps`
  lists, through Ember's GNOME extension: any program on your computer can ask
  that extension, so it pictures nothing else. A session started with `--app` stays limited to those apps.
  `--app` limits the screen pictures only: `--camera` still sees the room.
- If a program asks for a timelapse as proof, you can send it the video yourself,
  or make a link to it with `ember kindle share` (below). Nothing shares it for you.
- `ember kindle verify` detects a frame that was changed, removed from the middle
  or reordered.
  It cannot tell real frames from made-up ones (see [known limits](known-limits.md)).

### Timelapses that start on their own

Off until you say yes, in the desktop app (it asks once) or with `ember kindle
auto on`. `ember kindle auto off` turns it off, and stops one that is running.

- It works only while the desktop app is open (the tray is enough). The command
  line on its own never starts a timelapse.
- While it is on, the app checks every 5 seconds which app is in front and how
  long ago you used the keyboard or mouse.
- A timelapse starts when a creative app, one that [`ember apps`](../README.md)
  lists, has been in front for about 10 seconds, whether or not you chose it
  there. Every 15 seconds it takes a picture of that app's window, and keeps it only
  if that app, or another of them, was in front and you were there both before
  and after. Nothing is pictured while you are in another app.
- The rest of the screen is not in the picture. On Linux, something on top of the
  window (a pop-up, a notification) can be. Up to v0.2 these pictures showed the
  whole screen.
- Ember can't tell which file is open, so files from folders you excluded are
  pictured too. Pause Ember first.
- No picture is taken while Ember is paused, while your last prompt, edit or
  commit was in an excluded folder (for 30 minutes), or of an app whose project
  you excluded. No camera is used.
- The red bar, the window's title and the tray icon say that it is recording,
  and a notification says when one starts. "Stop" ends it, and none starts again
  until you have been out of creative apps for 10 minutes. After 10 minutes
  away it ends by itself.
- Pictures stay on your computer like any other timelapse. Sharing one and
  adding one to a receipt stay your own steps. When these automatic ones take 5
  GB, no more are made until you delete some.

### Sharing a timelapse as a link

`ember kindle share` puts one timelapse on your Ember server behind a link. It is
off unless whoever runs the server turned it on.

- It makes the video first, opens it for you, and says who could see it. **Nothing
  is uploaded until you type `share`** in a terminal. There is no flag to skip that.
- What goes up: that one video (at most 50 MB, no sound), its hash, and the number
  of days to keep it. Not the pictures themselves, the camera pictures, the log, the
  session's name or the app list.
- **Anyone with the link can watch it**, without signing in, and can save a copy or
  pass it on. The link can't be guessed. The page shows your username. It asks
  search engines not to list it.
- The server deletes the video after 14 days, or the 1 to 30 days you chose with
  `--days`, even if nobody visits. You can have 5 at once.
- `ember kindle unshare` deletes it sooner, and the link stops working at once.
  Copies that someone saved are out of reach. `ember kindle links` lists what you
  have shared.
- Videos are never in the server's backups. Whoever runs the server can watch and
  delete them, like everything else on it.
- The addresses are kept in `~/.ember/kindle/links.json`, on your computer only.
  The server stores just a hash of each one.
