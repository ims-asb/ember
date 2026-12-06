# First run, start to finish

This is a real run of a brand-new hacker on a clean machine, kept so a
newcomer can see what to expect and so we notice when a message gets
confusing. Everything below is the program's own output, with the home folder
shown as `~` and the paths shortened. Lines that start with `$` are what was
typed; `[exit N]` is the exit code when it is not 0.

What the run used:

- a release build of `stoke` from this branch, served from a local folder
  through the install script (`STOKE_DOWNLOAD_BASE`), so the script ran as it
  would for a user;
- a local `stoke-server` with open sign-up (the only way to make a test
  account without Hack Club sign-in);
- an empty home folder with `.claude`, `.cursor` and `.codex` folders in it,
  as if those three tools were installed;
- a fake Claude Code session sent through the real hook, and a fake Codex
  session file.

Not covered here: Windows and macOS (the scripts were read, not run), the
browser sign-in (the local server has Hack Club sign-in off, so it shows the
error you get then), and a live `stoke update` (the test machine cannot reach
GitHub, so it shows the network error).

## 1. Install

```
$ curl -fsSL https://raw.githubusercontent.com/ims-asb/stoke/main/scripts/install.sh | sh
Downloading stoke-linux-x86_64...
Installed ~/.local/bin/stoke
Add ~/.local/bin to your PATH to run `stoke` from anywhere, for example:
  export PATH="~/.local/bin:$PATH"   (put that line in ~/.zshrc or ~/.bashrc)

Next step: connect your AI tools. This shows what it would change:
  stoke setup all
and this applies it (Codex needs no setup):
  stoke setup all --write
Then check that tracking works:
  stoke doctor

Later, inside each project:  stoke setup git --write
To sign in (optional):       stoke login --server URL --browser
```

## 2. The whole walkthrough

Commands appear as `$ stoke ...`. Lines starting with `#` mark the phases.

```
# Setup: every tool, preview first
$ stoke setup claude-code
Stoke would write ~/.claude/settings.json:

{
  ... (33 lines) ...
}

Run again with --write to install it (the old file is backed up).

$ stoke setup claude-code --write
Installed Stoke into ~/.claude/settings.json. Restart Claude Code (or run /hooks) to pick it up.

Next step: use your AI tool as usual, then run `stoke report`. Tracking works without signing in;
to get a profile and receipts, run `stoke login --server URL --browser` later.

$ stoke setup cursor --write
Installed Stoke into ~/.cursor/hooks.json. Restart Cursor to pick it up.

Next step: use your AI tool as usual, then run `stoke report`. Tracking works without signing in;
to get a profile and receipts, run `stoke login --server URL --browser` later.

$ stoke setup all
Found: claude-code, cursor.

== claude-code ==
Stoke would write ~/.claude/settings.json:

{
  ... (33 lines) ...
}

Run again with --write to install it (the old file is backed up).

== cursor ==
Stoke would write ~/.cursor/hooks.json:

{
  ... (18 lines) ...
}

Run again with --write to install it (the old file is backed up).

Codex needs no setup, and `stoke setup git --write` adds the git hook for one repository.

Next step: run `stoke setup all --write` to install these.

$ stoke setup all --write
Found: claude-code, cursor.

== claude-code ==
Stoke is already installed in ~/.claude/settings.json.

== cursor ==
Stoke is already installed in ~/.cursor/hooks.json.

Codex needs no setup, and `stoke setup git --write` adds the git hook for one repository.

Next step: use your AI tool as usual, then run `stoke report`. Tracking works without signing in;
to get a profile and receipts, run `stoke login --server URL --browser` later.

$ stoke setup nonsense
stoke: unknown setup target `nonsense`. Pick one of: all, claude-code, cursor, copilot, gemini, opencode, qwen, amp, antigravity, git, browser
[exit 1]

$ stoke setup claude-code --remove
Stoke would remove its hooks from ~/.claude/settings.json.
Run again with --write to do it (a backup copy is kept).

$ stoke setup all --remove --write
== claude-code ==
Removed Stoke from ~/.claude/settings.json. Restart the tool to be sure.
== cursor ==
Removed Stoke from ~/.cursor/hooks.json. Restart the tool to be sure.
For git, run `stoke setup git --remove --write` inside each project.

$ stoke setup all --write
Found: claude-code, cursor.

== claude-code ==
Installed Stoke into ~/.claude/settings.json. Restart Claude Code (or run /hooks) to pick it up.

== cursor ==
Installed Stoke into ~/.cursor/hooks.json. Restart Cursor to pick it up.

Codex needs no setup, and `stoke setup git --write` adds the git hook for one repository.

Next step: use your AI tool as usual, then run `stoke report`. Tracking works without signing in;
to get a profile and receipts, run `stoke login --server URL --browser` later.

# Before signing in
$ stoke report
No tracked time yet.

$ stoke doctor
– Login: not signed in (tracking still works on this computer; signing in adds your profile and receipts)
    Fix: run `stoke login --server URL --browser` (the Stoke site shows the server address)
✓ Tracking: at least one tool is being tracked
✓ Claude Code hook: installed
✓ Cursor hook: installed
– Git commit hook: you're not inside a git repository
– Other tools: not set up: Copilot, Gemini CLI, opencode, Qwen Code, Amp, Antigravity (fine if you don't use them)
    Fix: to track them, run `stoke setup all --write`
✓ Codex: 0 of 0 session files read
– Log: empty so far (nothing has been logged yet)
– Last sync: none yet
    Fix: run `stoke sync`
– Auto-sync: hasn't run yet; it starts after your next prompt or commit
✓ Locks: none stuck
✓ Disk space: 9044 MB free
✓ Folder privacy: only you can open it

All the essentials work.

$ stoke status
Recording: on
Excluded folders: none
Signed in: no (local only; `stoke login` to sync)
Events logged: 0

# Fake Claude Code session
$ stoke report
Stoke report (all time)

project                        you  inferred    AI alone  prompts
proj                            1m        1m          1m        2

Total credited: 1m

$ stoke import
Read 0 new events from Codex (~/.codex/sessions).
No Cline, Roo Code or Kilo Code tasks found.
Read 0 new events from Pi.
Read 0 new events from Hermes Agent.
Read 0 new events from Freebuff.

# Sign in against the local server
$ STOKE_TOKEN=... stoke login --server http://localhost:8787
Signed in as newhacker on http://localhost:8787.
Next step: `stoke sync` (it also runs on its own every few minutes while you work).

$ stoke login --browser --server http://localhost:8787
stoke: http://localhost:8787 said 404 Not Found: Hack Club sign-in isn't set up on this server
[exit 1]

$ stoke sync
Synced 1 project-day to http://localhost:8787.

$ stoke sync
Synced 1 project-day to http://localhost:8787.

$ stoke leaderboard
not on the boards. `stoke leaderboard join` to show up.

$ stoke leaderboard join
You are on the public daily and weekly boards at http://localhost:8787/leaderboard.

$ stoke leaderboard status
on the boards (http://localhost:8787/leaderboard). `stoke leaderboard leave` to go off.

$ stoke leaderboard leave
You are off the boards.

$ stoke receipt
{
  ... (87 lines) ...
}

$ stoke receipt --submit --yes
This will be sent to your server and shown on a public page:

  Project:  proj
  Window:   2026-12-03 23:11 UTC to 2026-12-04 23:11 UTC
  Claimed:  1m
  Commits:  none in this window

Your other projects are hidden. Prompt text, code and window titles are never sent.

Submitted 1m for `proj`: http://localhost:8787/s/903845640f9d0e63ba66eedf84274aa7

$ stoke doctor
✓ Login: saved for http://localhost:8787
✓ Server: reachable, and your token works (you are newhacker)
✓ Tracking: at least one tool is being tracked
✓ Claude Code hook: installed
✓ Cursor hook: installed
– Git commit hook: you're not inside a git repository
– Other tools: not set up: Copilot, Gemini CLI, opencode, Qwen Code, Amp, Antigravity (fine if you don't use them)
    Fix: to track them, run `stoke setup all --write`
✓ Codex: 1 of 1 session files read
✓ Log: 5 entries, chain intact
✓ Last sync: just now
– Auto-sync: hasn't run yet; it starts after your next prompt or commit
✓ Locks: none stuck
✓ Disk space: 9064 MB free
✓ Folder privacy: only you can open it

All the essentials work.

$ stoke update --check
stoke: could not reach https://api.github.com/repos/ims-asb/stoke/releases/latest: io: invalid peer certificate: UnknownIssuer (check your internet connection; nothing was changed)
[exit 1]

# Taking it out again
$ stoke setup all --remove
== claude-code ==
Stoke would remove its hooks from ~/.claude/settings.json.
Run again with --write to do it (a backup copy is kept).
== cursor ==
Stoke would remove its hooks from ~/.cursor/hooks.json.
Run again with --write to do it (a backup copy is kept).

Next step: run `stoke setup all --remove --write` to remove these.
For git, run `stoke setup git --remove --write` inside each project.

$ stoke setup all --remove --write
== claude-code ==
Removed Stoke from ~/.claude/settings.json. Restart the tool to be sure.
== cursor ==
Removed Stoke from ~/.cursor/hooks.json. Restart the tool to be sure.
For git, run `stoke setup git --remove --write` inside each project.

$ stoke doctor
✓ Login: saved for http://localhost:8787
✓ Server: reachable, and your token works (you are newhacker)
✓ Tracking: at least one tool is being tracked
– Git commit hook: you're not inside a git repository
– Other tools: not set up: Claude Code, Cursor, Copilot, Gemini CLI, opencode, Qwen Code, Amp, Antigravity (fine if you don't use them)
    Fix: to track them, run `stoke setup all --write`
✓ Codex: 1 of 1 session files read
✓ Log: 5 entries, chain intact
✓ Last sync: just now
– Auto-sync: hasn't run yet; it starts after your next prompt or commit
✓ Locks: none stuck
✓ Disk space: 9064 MB free
✓ Folder privacy: only you can open it

All the essentials work.

$ stoke logout
Logged out here. Your token still works on the server (anyone who has it can use it).
To turn it off, run `stoke logout --revoke` while you are logged in, or sign in again for a new one.

$ stoke verify
ok: 5 entries, chain intact, head a6d78e74023d9fda
```

## 3. Uninstall

Run after the hooks were already removed with `stoke setup all --remove --write`
(the script does that itself first when hooks are still there).

```
$ sh uninstall.sh
Stoke isn't set up in any AI tool in your home folder.
For git, run `stoke setup git --remove --write` inside each project.
Removed ~/.local/bin/stoke

If any hooks are left (the step above covers Claude Code, Cursor, Copilot, Gemini,
Qwen, Antigravity, opencode and Amp), open these files and delete the entries
whose command mentions stoke (a hook whose program is missing is harmless, but
your AI tool may print a warning):
  ~/.claude/settings.json
  ~/.cursor/hooks.json
  ~/.gemini/settings.json
  ~/.qwen/settings.json
  ~/.gemini/config/hooks.json   (Antigravity: delete the "stoke" entry)
  <your project>/.git/hooks/post-commit   (run `stoke setup git --remove --write` there before uninstalling, or delete the lines "Added by Stoke")
A copy of each file from before Stoke changed it is next to it, named *.stoke-backup.
Your local log is kept in ~/.stoke. Run again with --purge to delete it.
```

## What this run fixed

- `stoke` and `stoke help` now print a short overview that ends with one next
  step; `stoke help --all` has the full list.
- `stoke setup all` now lists what it found, prints one next step at the end,
  and `--remove` takes Stoke's hooks back out.
- Not being signed in is a note in `stoke doctor`, not a failure, and every
  message about it says the same fix.
- `stoke login` without a server explains what to type.
- `stoke receipt --submit` prints a link you can open, not just a path.
- A busy port no longer ends `stoke-server` with a stack trace.
- Both uninstallers take the hooks out before deleting the program.
