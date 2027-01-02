# First run, start to finish

This is a real run of a brand-new hacker on a clean machine, kept so a
newcomer can see what to expect and so we notice when a message gets
confusing. Everything below is the program's own output, with the home folder
shown as `~` and the paths shortened. Lines that start with `$` are what was
typed; `[exit N]` is the exit code when it is not 0.

**This run is from before v0.1.0, so some messages have changed since.** The
installer now adds its folder to your `PATH` itself, `ember receipt` prints a short
summary (`--out FILE` saves the whole receipt), and v0.1.2 needs the server's address
the first time you sign in: `ember login --server https://ember.luke1i.hackclub.app --browser`.

What the run used:

- a release build of `ember` from this branch, served from a local folder
  through the install script (`EMBER_DOWNLOAD_BASE`), so the script ran as it
  would for a user;
- a local `ember-server` with open sign-up (the only way to make a test
  account without Hack Club sign-in);
- an empty home folder with `.claude`, `.cursor` and `.codex` folders in it,
  as if those three tools were installed;
- a fake Claude Code session sent through the real hook, and a fake Codex
  session file.

Not covered here: Windows and macOS (the scripts were read, not run), the
browser sign-in (the local server has Hack Club sign-in off, so it shows the
error you get then), and a live `ember update` (the test machine cannot reach
GitHub, so it shows the network error).

## 1. Install

```
$ curl -fsSL https://raw.githubusercontent.com/ims-asb/ember/main/scripts/install.sh | sh
Downloading ember-linux-x86_64...
Installed ~/.local/bin/ember
Add ~/.local/bin to your PATH to run `ember` from anywhere, for example:
  export PATH="~/.local/bin:$PATH"   (put that line in ~/.zshrc or ~/.bashrc)

Next step: connect your AI tools. This shows what it would change:
  ember setup all
and this applies it (Codex needs no setup):
  ember setup all --write
Then check that tracking works:
  ember doctor

Later, inside each project:  ember setup git --write
To sign in (optional):       ember login --browser
```

## 2. The whole walkthrough

Commands appear as `$ ember ...`. Lines starting with `#` mark the phases.

```
# Setup: every tool, preview first
$ ember setup claude-code
Ember would write ~/.claude/settings.json:

{
  ... (33 lines) ...
}

Run again with --write to install it (the old file is backed up).

$ ember setup claude-code --write
Installed Ember into ~/.claude/settings.json. Restart Claude Code (or run /hooks) to pick it up.

Next step: use your AI tool as usual, then run `ember report`. Tracking works without signing in;
to get a profile and receipts, run `ember login --browser` later.

$ ember setup cursor --write
Installed Ember into ~/.cursor/hooks.json. Restart Cursor to pick it up.

Next step: use your AI tool as usual, then run `ember report`. Tracking works without signing in;
to get a profile and receipts, run `ember login --browser` later.

$ ember setup all
Found: claude-code, cursor.

== claude-code ==
Ember would write ~/.claude/settings.json:

{
  ... (33 lines) ...
}

Run again with --write to install it (the old file is backed up).

== cursor ==
Ember would write ~/.cursor/hooks.json:

{
  ... (18 lines) ...
}

Run again with --write to install it (the old file is backed up).

Codex needs no setup, and `ember setup git --write` adds the git hook for one repository.

Next step: run `ember setup all --write` to install these.

$ ember setup all --write
Found: claude-code, cursor.

== claude-code ==
Ember is already installed in ~/.claude/settings.json.

== cursor ==
Ember is already installed in ~/.cursor/hooks.json.

Codex needs no setup, and `ember setup git --write` adds the git hook for one repository.

Next step: use your AI tool as usual, then run `ember report`. Tracking works without signing in;
to get a profile and receipts, run `ember login --browser` later.

$ ember setup nonsense
ember: unknown setup target `nonsense`. Pick one of: all, claude-code, cursor, copilot, gemini, opencode, qwen, amp, antigravity, droid, windsurf, junie, git, browser
[exit 1]

$ ember setup claude-code --remove
Ember would remove its hooks from ~/.claude/settings.json.
Run again with --write to do it (a backup copy is kept).

$ ember setup all --remove --write
== claude-code ==
Removed Ember from ~/.claude/settings.json. Restart the tool to be sure.
== cursor ==
Removed Ember from ~/.cursor/hooks.json. Restart the tool to be sure.
For git, run `ember setup git --remove --write` inside each project.

$ ember setup all --write
Found: claude-code, cursor.

== claude-code ==
Installed Ember into ~/.claude/settings.json. Restart Claude Code (or run /hooks) to pick it up.

== cursor ==
Installed Ember into ~/.cursor/hooks.json. Restart Cursor to pick it up.

Codex needs no setup, and `ember setup git --write` adds the git hook for one repository.

Next step: use your AI tool as usual, then run `ember report`. Tracking works without signing in;
to get a profile and receipts, run `ember login --browser` later.

# Before signing in
$ ember report
No tracked time yet.

$ ember doctor
– Login: not signed in (tracking still works on this computer; signing in adds your profile and receipts)
    Fix: run `ember login --browser` (add `--server URL` if your program has its own server)
✓ Tracking: at least one tool is being tracked
✓ Claude Code hook: installed
✓ Cursor hook: installed
– Git commit hook: you're not inside a git repository
– Other tools: not set up: Copilot, Gemini CLI, opencode, Qwen Code, Amp, Antigravity (fine if you don't use them)
    Fix: to track them, run `ember setup all --write`
✓ Codex: 0 of 0 session files read
– Log: empty so far (nothing has been logged yet)
– Last sync: none yet
    Fix: run `ember sync`
– Auto-sync: hasn't run yet; it starts after your next prompt or commit
✓ Locks: none stuck
✓ Disk space: 9044 MB free
✓ Folder privacy: only you can open it

All the essentials work.

$ ember status
Recording: on
Excluded folders: none
Signed in: no (local only; `ember login` to sync)
Events logged: 0

# Fake Claude Code session
$ ember report
Ember report (all time)

project                        you  inferred    AI alone  prompts
proj                            1m        1m          1m        2

Total credited: 1m

$ ember import
Read 0 new events from Codex (~/.codex/sessions).
No Cline, Roo Code or Kilo Code tasks found.
Read 0 new events from Pi.
Read 0 new events from Hermes Agent.
Read 0 new events from Freebuff.

# Sign in against the local server
$ EMBER_TOKEN=... ember login --server http://localhost:8787
Signed in as newhacker on http://localhost:8787.
Next step: `ember sync` (it also runs on its own every few minutes while you work).

$ ember login --browser --server http://localhost:8787
ember: http://localhost:8787 said 404 Not Found: Hack Club sign-in isn't set up on this server
[exit 1]

$ ember sync
Synced 1 project-day to http://localhost:8787.

$ ember sync
Synced 1 project-day to http://localhost:8787.

$ ember leaderboard
not on the boards. `ember leaderboard join` to show up.

$ ember leaderboard join
You are on the public daily and weekly boards at http://localhost:8787/leaderboard.

$ ember leaderboard status
on the boards (http://localhost:8787/leaderboard). `ember leaderboard leave` to go off.

$ ember leaderboard leave
You are off the boards.

$ ember receipt
{
  ... (87 lines) ...
}

$ ember receipt --submit --yes
This will be sent to your server and shown on a public page:

  Project:  proj
  Window:   2026-12-03 23:11 UTC to 2026-12-04 23:11 UTC
  Claimed:  1m
  Commits:  none in this window

Your other projects are hidden. Prompt text, code and window titles are never sent.

Submitted 1m for `proj`: http://localhost:8787/s/903845640f9d0e63ba66eedf84274aa7

$ ember doctor
✓ Login: saved for http://localhost:8787
✓ Server: reachable, and your token works (you are newhacker)
✓ Tracking: at least one tool is being tracked
✓ Claude Code hook: installed
✓ Cursor hook: installed
– Git commit hook: you're not inside a git repository
– Other tools: not set up: Copilot, Gemini CLI, opencode, Qwen Code, Amp, Antigravity (fine if you don't use them)
    Fix: to track them, run `ember setup all --write`
✓ Codex: 1 of 1 session files read
✓ Log: 5 entries, chain intact
✓ Last sync: just now
– Auto-sync: hasn't run yet; it starts after your next prompt or commit
✓ Locks: none stuck
✓ Disk space: 9064 MB free
✓ Folder privacy: only you can open it

All the essentials work.

$ ember update --check
ember: could not reach https://api.github.com/repos/ims-asb/ember/releases/latest: io: invalid peer certificate: UnknownIssuer (check your internet connection; nothing was changed)
[exit 1]

# Taking it out again
$ ember setup all --remove
== claude-code ==
Ember would remove its hooks from ~/.claude/settings.json.
Run again with --write to do it (a backup copy is kept).
== cursor ==
Ember would remove its hooks from ~/.cursor/hooks.json.
Run again with --write to do it (a backup copy is kept).

Next step: run `ember setup all --remove --write` to remove these.
For git, run `ember setup git --remove --write` inside each project.

$ ember setup all --remove --write
== claude-code ==
Removed Ember from ~/.claude/settings.json. Restart the tool to be sure.
== cursor ==
Removed Ember from ~/.cursor/hooks.json. Restart the tool to be sure.
For git, run `ember setup git --remove --write` inside each project.

$ ember doctor
✓ Login: saved for http://localhost:8787
✓ Server: reachable, and your token works (you are newhacker)
✓ Tracking: at least one tool is being tracked
– Git commit hook: you're not inside a git repository
– Other tools: not set up: Claude Code, Cursor, Copilot, Gemini CLI, opencode, Qwen Code, Amp, Antigravity (fine if you don't use them)
    Fix: to track them, run `ember setup all --write`
✓ Codex: 1 of 1 session files read
✓ Log: 5 entries, chain intact
✓ Last sync: just now
– Auto-sync: hasn't run yet; it starts after your next prompt or commit
✓ Locks: none stuck
✓ Disk space: 9064 MB free
✓ Folder privacy: only you can open it

All the essentials work.

$ ember logout
Logged out here. Your token still works on the server (anyone who has it can use it).
To turn it off, run `ember logout --revoke` while you are logged in, or sign in again for a new one.

$ ember verify
ok: 5 entries, chain intact, head a6d78e74023d9fda
```

## 3. Uninstall

Run after the hooks were already removed with `ember setup all --remove --write`
(the script does that itself first when hooks are still there).

```
$ sh uninstall.sh
Ember isn't set up in any AI tool in your home folder.
For git, run `ember setup git --remove --write` inside each project.
Removed ~/.local/bin/ember

If any hooks are left (the step above covers Claude Code, Cursor, Copilot, Gemini,
Qwen, Antigravity, opencode and Amp), open these files and delete the entries
whose command mentions ember (a hook whose program is missing is harmless, but
your AI tool may print a warning):
  ~/.claude/settings.json
  ~/.cursor/hooks.json
  ~/.copilot/hooks/ember.json   (Copilot, or $COPILOT_HOME)
  ~/.gemini/settings.json
  ~/.qwen/settings.json
  ~/.gemini/config/hooks.json   (Antigravity: delete the "ember" entry)
  ~/.factory/settings.json      (Droid)
  ~/.codeium/windsurf/hooks.json   (Windsurf)
  ~/.junie/config.json             (Junie, or $JUNIE_HOME)
  <your project>/.git/hooks/post-commit, or the core.hooksPath folder (Husky)   (run `ember setup git --remove --write` there before uninstalling, or delete the lines "Added by Ember")
Next to each file is a copy from just before Ember's last change to it, named
*.ember-backup. Taking the hooks out was that change, so the copy still has them.
Your local log is kept in ~/.ember. Run again with --purge to delete it.
```

## What this run fixed

- `ember` and `ember help` now print a short overview that ends with one next
  step; `ember help --all` has the full list.
- `ember setup all` now lists what it found, prints one next step at the end,
  and `--remove` takes Ember's hooks back out.
- Not being signed in is a note in `ember doctor`, not a failure, and every
  message about it says the same fix.
- `ember login` without a server explains what to type.
- `ember receipt --submit` prints a link you can open, not just a path.
- A busy port no longer ends `ember-server` with a stack trace.
- Both uninstallers take the hooks out before deleting the program.
