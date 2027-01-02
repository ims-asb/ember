# What's honest about Ember

Ember makes inflating hours harder and leaves a trail. It does not make it
impossible. This page lists what it cannot do, what is not proven yet, and what is
not finished. Last checked on 2026-12-24 against `main` (`948b29e`).

Ember is one thing a reviewer can look at. It should not be the only one: compare
the receipt with the project's repository and with what was actually made.

## What it cannot stop

- **Faking work on your own machine.** The log is hash-chained and the server seals
  it at each sync, so nobody can edit or backdate it afterwards. But a log of
  made-up activity, written live, looks like a log of real activity. Ember takes
  your computer's word for what happened, including that a test ran. A script
  that reports activity as it goes can get verified time with no hold, and the
  reviewer may see only a mild note. No tracker that runs on the person's computer
  can fully fix that.
- **A script that really changes a file each time.** Rule 9 ignores edits that
  change zero lines, so the plain "touch a file every two minutes" cron earns
  nothing. A cron that really edits a file each time (with a bit of random timing)
  looks like a person typing. The regular-rhythm and "no 20-minute break in 6 hours"
  holds catch crude versions. A careful one is only caught by a reviewer looking at
  the receipt and the repository.
- **A script that sends long prompts and also edits.** Typing time for prompts sent
  while the agent runs has a 10 minute allowance that hand work fills up again. Faking
  an edit now and then gets it filled once an hour, so such a script gains up to about
  10 minutes an hour over a plain loop. One that hops between folders shows more time
  on its own computer, and its receipts are held after 30 minutes of it in a day.
- **An AI tool Ember doesn't know or isn't set up for.** Hand edits
  leave out changes made while a known agent works. Small edits by a tool with no
  Ember hook or log reader look like typing. A script that writes new lines of code
  every minute does too, the same as in the point above.
  So does a program that keeps rewriting a text file in the repository (a JSON
  database, test snapshots) while you are away, for up to 30 minutes after the last
  AI event. With no AI around, such changes count only if you used a coding app in the minute before. Put such files in `.gitignore`.
  The watcher never connects to servers you added over SSH, so an agent on a server
  that edits a folder shared with this computer can look like you too.
- **Something that moves the mouse.** Active time (rule 13) can't tell a mouse mover from
  a person. With a coding app in front it gets up to 2 hours in a project without an
  edit, test or commit, and it stops 30 minutes after the last prompt or agent stop. A
  script that prompts, moves the mouse and fakes edits gets more. The receipt says how many minutes have
  nothing else behind them, and holds over 2 hours of it in a day. It also holds over 2 hours of active
  time or test runs with no AI tool used in the half hour before, and tells the reviewer when most of
  a long receipt is active time. A person who only used the AI in another project trips that hold too,
  unless a receipt for the other project was sent first and shows it (`ember receipt` says so). A test
  run straight after a measured edit isn't in it, so a day of editing and testing with no AI isn't held for that.
  Edits with no size, like the JetBrains plugin's, don't count for this.
  Active time between two different measured edits at most 5 minutes apart isn't in it either. Someone who
  codes by hand for hours and saves less often than that is still held for a reviewer (in a simulation, about a
  third of 6 hour days with a save every 2 to 6 minutes, none with one every 1 to 4). A script that writes an edit
  every few minutes isn't, the same as one that writes them every minute.
- **Shorts on the same screen.** Swiping through videos beside your terminal mostly doesn't count, but
  a few quick swipes in a row do, and so does the usual reading time before your next prompt (rule 3): Ember
  doesn't log that you were in another app.
- **Another project's window.** Active time goes to the project you last did something in. Work in an
  editor on something else within those 30 minutes goes there too. `ember move` puts it right.
- **Coding with no AI before the first save.** It counts from your first saved change or commit in a repository
  Ember knows. A new repository isn't known until you use an AI tool there, commit with Ember's git hook
  (`ember setup git --write`) or run `ember auto on hand-coding` in it.
- **Where active time doesn't work.** On some Wayland desktops (older KDE and Sway, COSMIC, GNOME
  without Ember's extension; see [the table](how-time-is-counted.md)), over SSH, and for Codex and other tools without hooks
  unless the desktop app is open. A browser counts only for 2 minutes at a time, right after a coding app, and for 30 seconds
  while the AI works (earned back by working), so a long read of documentation is missed.
- **Inside WSL.** Ember in WSL alone can't see the keyboard. With Ember on Windows too, `ember wsl add`
  fixes that ([wsl.md](wsl.md#what-it-doesnt-do) lists what is left).
- **Scripted Pi and Hermes runs.** `pi -p` and `hermes chat -q` leave the same log as typing,
  so their prompts count. A reviewer gets a note when a receipt has 10 or more prompts from them.
- **Paraphrased prompts.** The generic-prompt cap covers prompts of 4 words or fewer
  that name nothing ("continue"). A five-word paraphrase ("continue with the next
  one") is not generic under that rule. Repeats and reworded loops are caught by
  holds instead (near-duplicate prompts, prompts that keep reusing the same subject
  words, prompts all of one length), which hold the time rather than
  cap it. A script that changes both its words and its length each time gets past
  them. `rt03_...` stays ignored on purpose for the 5-word case.
- **Many project names, one receipt.** The caps run on each project a stretch was
  logged under. Someone who logs under ten made-up names gets each cap ten times, and
  `ember move` can then bring it all onto one receipt with no hold (143 min instead of
  37 in one test). Every move is a note the reviewer sees.
- **A made-up Kindle timelapse.** `ember kindle verify` catches a frame that was
  edited, removed or reordered. But the hashes use no secret key and nothing is
  sent to a server, so someone can build a whole new chain from their own pictures.
  It also cannot tell if the last frames were cut off the end, unless you compare
  the `head_hash` from `ember kindle receipt` with one you shared earlier.
  A Kindle video helps a reviewer look at the work. It is not proof by itself.
- **Splitting work over a server to dodge checks.** Events read over SSH (`@ssh`) or from WSL (`@wsl`) skip
  the "clock went backwards" hold, as Codex's do, and each computer salts its prompt
  hashes differently, so the same prompt sent once here and once on a server is not
  seen as a repeat. Repeats on the same computer still are, and late entries are
  still left out of verified time.
- **Browser ticks from a script.** A tick says someone was on a page and nothing
  about what they made, and a script can write the same event. Runs of up to an
  hour count once in the rhythm check, so a script that pauses every hour is not
  held. Over 30 minutes of ticks that are also over half a receipt's credit get a
  note for the reviewer.
- **A very small or short piece of scripted work.** Several checks need a minimum
  number of prompts, edits or actions before they can judge, so a little can pass.
- **The same hours in two programs.** One program's approval limits only that
  program. Verified time counts in every program the person is in, and a reviewer
  is not told that another program already approved the same receipt.
- **Claude Code older than 2.1.335.** It can't say when it asked you something or
  was stopped, so answering its questions earns nothing and pressing Esc can leave
  your next prompt undercounted.
- **Made-up time on Hackatime.** Someone who fakes heartbeats there can show those hours on their Ember
  profile, up to 24 a day. They are on their own line, marked as not checked by Ember, and never in
  verified time, approvals or leaderboards.
- **Hours that were never at a keyboard.** A receipt proves the log was not changed
  and the hours follow the rules. It cannot prove who typed the prompts.
- **Hours of edits over commits that changed almost nothing.** These are only
  noted (first and in bold for the reviewer), not held, so honest work on images,
  docs or a long debug is not zeroed. `rt22b_...` stays ignored on purpose.
- Art apps (`ember apps`) have nothing but keyboard and mouse use behind them. Something
  that moves the mouse over Blender earns up to 3 hours for each 10 minute pause it
  takes, and a program renamed to look like an art app counts as one. A reviewer is
  told how much of a receipt is art time, and has to ask for the work. Over 3 hours of
  it on one date is held, so faked art time under that still verifies.
- Art apps were tried for real only on Linux (X11), with Blender, Krita, GIMP and
  Inkscape. The names used on a Mac and on Windows, and every other app on the list,
  have not been checked against the real program.

## What holds time, and the cost of it

Scripted-looking rhythm, a day over 16 hours, over 6 hours with no 20-minute break,
reworded or uniform prompts, repeated diffstats, and a log another account synced
first are *holds*, and so are over 3 hours of art app time on one date and over 10 minutes that are already
on a held receipt made from another log (another computer's, say). The receipt's time stays out of
verified time. An honest long day can trip one. That is
the price of not paying out on scripts automatically.

Generic prompts, no commits, the AI running alone, no hand edits and many hours over
few committed lines are notes: they never hold time. A reviewer of
a program the person is in can release a hold about how the work looks, with a written
reason. Holds about the log, the clock, a copied log or a receipt changed after it was made can't be released.

A program key says which program is asking, not which person: the reviewer types their
name. Ember refuses the receipt owner's own username, but someone who holds the key could
type another name. Give the key only to reviewers. A release counts only in the program
that made it, can be undone, and is logged both times.

## Not proven yet

- Nobody has used it on a real program. No program has adopted it.
- [scripts/accuracy](../scripts/accuracy/README.md) compares Ember with made-up sessions
  where the true time is known. The keyboard and mouse use in them is made up too, and
  tidier than real life. Where Ember can't see it (some Wayland desktops, SSH, turned off), your time comes out
  too low, most of all when you read for over 5 minutes, code by hand, or send more
  than 3 prompts in a row without a commit, edit or test (rule 8).
- [scripts/real-lab](../scripts/real-lab/results.md) plays short sittings with ten real tools, real typing on a
  hidden screen and a fake model. The biggest miss left: if you walk away after the AI finishes and come back
  with a prompt, up to about 2 minutes of that break still count as reading, even though Ember saw that nobody
  touched the computer (rule 3). It ran on Linux only.
- The credit rules have never been calibrated against a large group of real people.
  The tests use made-up sessions.
- Claude Code, Codex, Gemini CLI, Qwen Code, opencode, Copilot CLI, Pi, Cline CLI, Kilo CLI,
  Hermes and the git hook are run for real against a fake model
  (`scripts/real-tools/run.py`) on Linux, macOS and Windows test machines. Cursor,
  Amp, Antigravity, Droid, Windsurf, Junie, Freebuff and the VS Code
  extensions need a sign-in or a screen, so they are
  only tested against fixtures.
- `ember lookback` was checked against short sittings in Claude Code 2.1.358 on Linux, where your time
  was within a second of what the hooks logged. Older versions are only tested against made-up files.
- It has not been tried on a real Windows laptop or an old machine.
- A server runs at <https://ember.luke1i.hackclub.app>, run by the author on Hack
  Club's Nest. Hack Club sign-in was switched on there on 2026-12-24 and only the
  author has tried it.
- Speed with many users comes from a load test on a shared cloud machine
  ([stress-tests.md](stress-tests.md)), not from the live server.
- Kindle's `--app` (picture only the apps you name) and timelapses that start on
  their own picture one window. That was tried on virtual screens (Linux with X11,
  GNOME 46 on Wayland, and the macOS and Windows machines GitHub lends), with test
  windows and not real art apps. KDE (through `spectacle`), Sway and Hyprland
  (through `grim`) are written but were never run. Other Wayland desktops refuse.
  The app list is not part of the hash chain, so a reviewer cannot tell from the
  log whether a session was limited to one app.
- Timelapses you start in the desktop app picture the whole screen (on macOS, the main
  display only). The app has no `--app` or `--camera`. On macOS the app needs the
  Screen Recording permission, and may ask again after an update because the
  app is not signed with a developer certificate.
- Kindle has only been tested on Linux. The macOS and Windows screenshot paths come
  from reading the code, not from a run.

## Not finished

- **Kindle and the desktop app need v0.1.1 or newer.** `ember update` gets the
  latest release. The desktop app's installers are not signed, so your system warns
  you, and the app does not update itself.
- **Kindle pictures stay on your computer unless you share a video.** `ember receipt --kindle NAME` adds a
  summary (counts, times and a hash) to a receipt, never pictures or video. The
  server cannot check that summary, and it changes no hours. If a program wants to
  see the timelapse, you send the video, or a link made with `ember kindle share`
  if your server has links turned on. Ember checks that an upload is a plain MP4
  video, not what it shows, and it can't cut a private part out. A server older than this
  feature drops the summary without saying so, and a receipt still needs tracked
  AI or editor time, so a timelapse alone cannot make one.
- **The read check knows what was on screen, not what you read.** It can't see an AI
  tool's own window or another editor, and it takes any new line you didn't type in
  VS Code for an AI line, pastes too. The numbers come from your computer, and the
  server can't check them, so they change no hours and hold nothing. A server older
  than this feature drops them without saying so.
- **Terminal tries are only what your own terminal says.** Anyone can run a command
  that fails or works on purpose, and the server can't check it, so tries change no
  hours and hold nothing. They miss runs in an editor's terminal, in fish or Windows
  shells, in scripts, and commands Ember doesn't know. Only the last command of a line
  is noted. In bash they stay off when something else uses the `DEBUG` trap, like
  bash-preexec. Tests you stop with Ctrl+C are left out, but `make` and `pytest` can end
  like a failure when stopped, and then count as one. In the old bash 3.2 that Macs have,
  `PIPESTATUS` at the prompt shows only the last command while this is on (zsh is fine).
  A server older than this feature drops them without saying so.
- `ember wakatime on` sends a WakaTime editor plugin's time to Ember and still to
  Hackatime. It was tested with WakaTime's own command line tool and stand-in servers,
  not with Hackatime itself. While you have an excluded folder, Ember gets no time for files
  whose path the plugin hides (`hide_file_names`), because it can't tell where they are. It
  never gets compressed requests, which WakaTime's tools don't send. Ember
  can also add the time Hackatime has and Ember doesn't (`ember auto on hackatime`), with
  no minute counted twice ([how](how-time-is-counted.md#one-total-with-hackatime)).
  Ember doesn't check that time. Fake heartbeats that get past Hackatime get into the
  sum too, and so does an AI tool that Hackatime sees as ordinary coding, on a computer
  without Ember. That is why it is labelled, never verified and kept off receipts' hours.
- <a id="sending-hours-to-hackatime"></a>**Sending hours to Hackatime** (`ember auto on
  hackatime-send`) is off on every server until its owner turns it on. Hackatime has no
  written rule about hours from another tracker, but its maintainer asks people who build
  one to talk to the Fraud Squad before using it for real projects, and tools that make up
  heartbeats get people banned. So ask first.
  - It was tested on a private copy of Hackatime's own code, never on
    hackatime.hackclub.com.
  - Ember can't take back what it sent. Hackatime can't delete single heartbeats.
  - A program that adds Ember's and Hackatime's hours itself must skip projects that start
    with `ember - `. Ember also skips a project of your own with such a name.
  - `ember wakatime status` shows Hackatime's own total, with these hours in it.
- `ember map` is a guess ([how](how-time-is-counted.md#which-files-your-hours-went-into)). It reads
  file names only from Claude Code, so time with other AI tools goes by your commits. Code you
  moved to another file shows as changed again. Only the 40 files with the most time are checked
  for lines that are still there.
- The browser extension is loaded by hand from the `extension/` folder; it is
  not in any browser store.
- Plain syncs are self-reported: they show on the public profile as logged time,
  and streaks, the heatmap, leaderboards, program boards and the server's public
  total hours are built from them. Days can be filled in after the fact, back to
  about when the account was made and at most about a month.
  Only a receipt (with its checks) adds *verified* time.
- Receipts include commit subjects. Receipt pages hide your other projects.
- Reviewer sign-in uses a shared program key, not a login per reviewer.
- A program key reads the exact times of everyone on the server, not only of its roster, and
  people aren't asked before a program adds them. So a person approves each program.
