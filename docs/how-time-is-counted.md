# How time is counted

Ember counts time you were present, not time an agent was running. The rules are in
[`crates/ember-core/src/credit.rs`](../crates/ember-core/src/credit.rs) with tests,
and a server re-runs the same code on receipts.

## What earns time

Only actions by you start a stretch of credit. [Using the keyboard or mouse](#reading-and-coding-by-hand)
in a coding app carries it on. The actions:

| Event | Source |
| --- | --- |
| prompt | Claude Code, Cursor, Codex. Answering a question the AI asks you, or approving its plan, counts as a prompt too (see below for which tools) |
| hand edit | code you change yourself (see [below](#coding-by-hand-between-prompts)) or `ember event human_edit` (sized by how the working tree changed; zero-change edits earn nothing) |
| test or app run | `ember event test_run` (a run with no duration and no changed files doesn't restart the prompt streak) |
| commit | git post-commit hook |
| web chat (ChatGPT or Claude, opt-in) | [browser extension](../extension/README.md), one tick every 30 s while you're active |

A web chat tick is logged as a `test_run` with no evidence, so it follows the
rules below, does not count as hand work for rule 8, and is not counted as a test
run on the reviewer card.

Agent events (`agent_stop`, `agent_tool`) never earn credit. Full list:
[events.md](events.md).

## Rules

1. Only the gap before one of your events can earn credit. A lone event earns nothing.
2. Two of your events in the same project at most **2 minutes** apart: the whole gap counts.
3. After the agent finishes, acting again within **5 minutes** counts as reading,
   testing and deciding. This is reported as *inferred*. If the next thing you do
   is only a prompt (no edit, test or commit), the credit is capped at 60 s plus
   3 s per word of that prompt, up to the 5 minutes.
4. Time the agent runs with no sign of you is **AI alone**. It is shown and never counted.
5. A generic prompt (4 words or fewer, naming no file or code: "continue", "make it
   better") can claim at most **1 minute**.
6. A prompt sent while the agent is still running, straight after another prompt,
   can claim the time it takes to type, from **15 seconds** up to **1 minute** (see
   [below](#typing-while-the-agent-runs)). It can still claim that when your last
   action was up to 30 minutes ago. What this adds comes out of an allowance of 10
   minutes, which only an edit, test or commit fills up again.
7. At most one commit per project per **5 minutes** earns credit. Empty commits and
   commits with an AI `Co-Authored-By` trailer are not logged as yours.
8. After **3 prompts in a row** with no edit, test or commit between them, each
   further prompt can claim at most **15 seconds**, or its typing time if you sent
   it while the agent was running (rule 6). A person steering an AI still
   works by hand now and then; a script that only sends prompts does not. A test or
   commit starts the count again, and so does an edit of 2 lines or more, unless its
   diffstat is exactly the previous edit's.
9. A hand edit whose diffstat says no lines changed earns nothing and is ignored
   completely: it is not a sign of presence. (A cron job that logs an edit every
   two minutes without changing anything is what this is for.)
10. A hand edit with no diffstat at all is capped at 15 s once it follows more than 10 other
    no-diffstat edits with no prompt, test, commit or measured edit between. Old
    logs and tools that cannot measure edits are fine in short runs; a long unbroken
    run of unmeasured edits is not.
11. Time is never counted twice. When you switch projects, the new stretch starts
    from your last action anywhere.
12. Time moved to another project with `ember move` is worked out under the project
    it was logged in, then counted for the new one. The total never changes.

13. While you use the keyboard or mouse with a terminal, code editor or AI app in
    front (or a web browser, for a moment), that time counts even where rules 2 to 8 give less (see [below](#reading-and-coding-by-hand)).
    It only adds seconds no other rule counted. It stops 30 minutes after your last
    action or the agent's last stop, and after **2 hours** with no edit of yours, test or
    commit. A break of 4 hours starts those 2 hours again.
14. In an [art app you chose](#art-apps) the same use counts with no action near it, up to
    **3 hours** without a break of 10 minutes.

## Reading and coding by hand

AI tools don't tell Ember that you are reading a long change or fixing a bug by hand.
So Ember checks every 2 seconds:

- how long ago you last used the keyboard or mouse, and
- which app is in front, and which one the mouse is over, and
- where the program in front is stored and, for Python, Node and the like, which file it was
  told to run. Both are compared with your project folders, then dropped.

Terminals, code editors and AI coding apps count. A web browser counts only for a short trip (see below).

Uses at most a minute apart make a stretch, which ends at the last one. While the AI works and
nothing has finished since your last action, they have to be at most 20 seconds apart: a touch
now and then is only watching it. That holds for a short AI run too, which is over before you
touch anything again. Nothing is added after a stretch, except when your next use is in another app you switched to
within 4 seconds: you were in the first one until then. Waiting for the AI for over a minute with your hands off doesn't count, and
neither does a game, a chat or any app Ember doesn't know as a coding app, unless it is your
own project (below).

- **Shorts beside your terminal don't count.** Scrolling goes to the window under the mouse, even
  when another one is in front. So while the mouse is over an app that doesn't count, uses have to be at
  most 10 seconds apart. Typing is quicker than that, swiping through videos is slower. If you read
  slowly in one window with the mouse parked over another app, some of that is missed.
- **A second screen.** While the AI works and has given you nothing new to read, a use with the mouse
  over an app that doesn't count isn't counted at all, however quick: that is scrolling a chat or a
  video on the other screen. So code you change by hand meanwhile, with the mouse left over such an
  app, is missed until the AI is done. Typing your next prompt meanwhile with the mouse left there
  isn't active time either. It still gets the usual 15 to 60 seconds for typing once you send it
  ([below](#typing-while-the-agent-runs)), so only a long prompt loses anything.
- **Trying your own game or app counts.** For 10 minutes after you leave a coding app,
  the program in front counts while you use it at least every 10 seconds, also while the AI
  works, if it was run from a git repository where you used an AI tool in the last 30 minutes:
  its own file is in that folder, or it is Python, Node, Java, Godot, LÖVE and the like and its
  command names a file in it (only the first file it names). The 10 minutes start again once you did
  something in the project (a prompt, an edit, a test, a commit) or used a coding app for a minute in all: a glance at the
  terminal isn't enough. A program only started from that folder doesn't count, nor does anything
  installed (in a game library such as Steam's, Program Files, Applications and the like), nor
  anything if the repository is your whole home folder. This needs
  hand edits on (that is where Ember notes your folders). It is logged as `own-program`, so a
  receipt shows how much of its time it was. On Windows only the program's own
  file is seen, and on Wayland nothing is.
- **Trying your project in a browser counts, briefly.** Once the AI is done, a browser counts for 2
  minutes after you leave a coding app, while you use it at least every 10 seconds. Ember can't see which
  page it is. A video you only watch is quieter than that; a chat in a tab can look the same.
- **A quick look-up counts while the AI works too.** A browser counts for the first 30 seconds
  after you leave a coding app, 30 seconds in all: each second back in a coding app earns one back,
  and a prompt, edit or commit earns all of them. A video or a chat there counts that way too, if
  you keep touching the keyboard or mouse.

- **With no AI tool in use** (none in the last 30 minutes) time counts from your first saved change or
  commit until **10 minutes** after the last one, in a repository Ember knows. Nothing else says that you are
  working, or on what, so reading before the first save isn't counted. `ember auto off hand-coding`
  turns this part off.
- **It is on by default, but not before you were told.** `ember setup`, `ember report`,
  `ember status` and the desktop app say what it does, once. Until then it doesn't run. `ember
  auto off activity` turns it off within seconds.
- **The time goes to the project you last did something in.** Ember doesn't look at
  which project a window shows, so commit or prompt in the new one when you switch. After you prompt in an excluded
  folder, nothing is counted this way until you do something in one that isn't.
- **It eases the strict rules only while you are there.** Reading for over 5 minutes and
  prompts after the third in a row count in full then. With no sign of you, rules 3
  and 8 are as strict as before.
- **A mouse mover looks like a person to it.** That is what the 30 minutes and the 2
  hours are for. A receipt also shows reviewers how much time has nothing but this
  behind it, and is held when that passes 2 hours in a day. Time like this with no AI tool
  used in the half hour before is held after 2 hours too, except between two edits of yours at most
  5 minutes apart. So when you code by hand all day, save often or turn on autosave. If you
  used the AI in another project meanwhile, send that project's receipt first.
- **Where it works:** macOS, Windows, Linux with X11, and these Wayland desktops:

  | Wayland desktop | Works? | Tried with |
  |---|---|---|
  | KDE Plasma | Yes, on recent versions | KWin 6.5 and 6.8 (6.3 and older: no) |
  | Sway | Yes, 1.11 and later | 1.11 and 1.12 (1.10 and older: no) |
  | GNOME 45 and later | Yes, with Ember's extension: `ember auto on activity`, then log out and back in | GNOME 51 |
  | labwc | Yes | labwc 0.20 |
  | Hyprland, niri and others | Should, if the compositor has `ext-idle-notify-v1` version 2 and `wlr-foreign-toplevel-management` | not tried |
  | COSMIC, GNOME 44 and older | No | |

  On Wayland Ember can't tell which app the mouse is over, so a video beside your terminal
  isn't noticed there.

  Older desktops can't say whether you stopped typing while a video or a "stay awake" tool
  holds the screen on, so Ember doesn't guess there. It also can't work over SSH or with no
  screen, where the other rules count as before. Tools without a hook, like Codex, start it only
  while the desktop app is open or after another tool's hook did.

What it keeps is in [privacy.md](privacy.md#keyboard-and-mouse-use-on-by-default).

## Typing while the agent runs

Ember never sees your keys. It estimates how long a prompt took to type from the
word and character counts that are already in the log:

> 10 seconds to think and start, plus the prompt's length at your typing pace.

- **Your pace** starts at 40 words a minute in each project and moves with every
  prompt whose gap looks like typing: a quarter of the way to it when you were
  faster, an eighth when you were slower. It stays between 25 and 100 words a minute.
- **The gap before it** is the limit: a prompt sent 20 seconds after your last action
  can't earn more than 20 seconds.
- **Pasted text** (faster than 150 words a minute), generic prompts and prompts a
  script sent get no estimate. They can claim 15 seconds after a short gap, and
  nothing once your last action was over 2 minutes ago.

**The allowance.** Without a limit, a script that sends long prompts in a loop would
earn a minute for each one. So the time this rule adds, on top of the 15 seconds (or
nothing after a long gap) a prompt gets anyway, comes out of 10 minutes per project.
A real edit, test or commit fills it up again (the same kind that starts rule 8's
count again), once an hour at most, and so does a break of 4 hours. When it is used
up, these prompts go back to 15 seconds, or nothing after a long gap. If you only ever
prompt, that happens after about 15 long prompts or 30 medium ones. Commits with an AI `Co-Authored-By`
trailer are not logged as yours, so they don't fill it up.

Receipts from one account that show typing time and no hand work are also added up by
date: once they pass 30 minutes in a day, the next one is held for a reviewer. That
stops a script from starting a new project each time the allowance runs out.

The pace is worked out from the log each time, so the server gets the same number
from a receipt as you do. It is learned again in each project, each day of the daily
totals and each receipt, because a receipt shows nothing else to learn it from.

| At the starting pace, 90 s after your last prompt | Credited |
| --- | --- |
| 5 words (30 characters) | 19 s |
| 15 words (90 characters) | 37 s |
| 27 words (160 characters) | 58 s |

## Examples

| What happened | Credited |
| --- | --- |
| Prompt, agent runs 20 min, you prompt again 2 min after it stops | 2 min (inferred). 20 min is AI alone |
| Prompt, agent stops, you come back after 30 min | 0 |
| Prompt, you edit by hand at 1:00 and 2:00, agent stops at 10:00 | 2 min. 8 min is AI alone |
| Edit in project A, edit in B 60 s later, back to A | the switch itself is not credited to either |
| Agent stops, you send "continue" 4 min later | 1 min (generic cap) |
| Agent stops, you send a 10-word prompt 4 min later | 1.5 min (60 s + 10 x 3 s) |
| Agent stops, you edit a file 4 min later | 4 min (inferred) |
| Agent stops, you scroll through its change in your editor for 8 min, then prompt | 8 min |
| Agent stops, you watch a video for 8 min, then prompt | 0 |

## Coding by hand between prompts

Rule 13 counts the time you code by hand. Ember also logs
the edits themselves, so a reviewer sees them and they count as hand work for rules 6, 8
and 13. Around AI use it works where rule 13 can't (SSH, some Wayland desktops). It is on once you were
told, and `ember auto off hand-edits` turns it off.

The rules above don't change. This only logs the hand edits they already count.
After you use an AI tool in a git repository, a small background process looks at
the repository every 20 to 50 seconds. When code changed, it logs a hand edit with
the time the file was saved. Later than 30 minutes after an AI
tool was last used there, it looks only while you are using a coding app, at up to 5 repositories
where in the last 30 days you used an AI tool, committed with Ember's git hook or ran `ember auto on
hand-coding`. A change saved more than a minute after you last used one is some program's, not yours.

Not counted as yours:

- Anything that changed while an agent was working in that repository, in any
  session, or within 10 seconds of one of its events. So typing next to a running
  agent earns nothing from this.
- Anything that changed together with a commit, pull, checkout or stash.
- More than 200 lines or 10 files at once.
- Whitespace, moved lines, deleted files, a file going back to contents it had
  before, lock files, logs, ignored files and files that aren't text.

If you interrupt an agent and the tool doesn't report a stop, Ember still thinks it
is working, so your edits don't count until that session's next stop (or 30 minutes).
Save often: only the gap before a save counts, up to the usual 2 minutes.
Running a program or a debugger leaves no trace here. Log that with
`ember event test_run`.

Editor time from a WakaTime plugin pointed at Ember stays on its own line and is
never added to this. The two overlap: do not add them together.

## One total with Hackatime

Ember adds the time Hackatime has and Ember doesn't, such as code you typed on a computer
without Ember. It starts a day after Ember told you about it, and `ember auto off hackatime` stops it and
deletes it. `ember auto on hackatime` starts it at once and shows your Hackatime project names. The
Ember server asks Hackatime itself, by the Slack id you signed in with. The only thing
your computer tells it is when Ember was paused, which can only take time away.

Your profile then shows Ember's hours, Hackatime's part and the sum. Projects that only
Hackatime has show as "Private project" until you run `ember auto on hackatime`. Programs that read
your hours get Ember's own, and the sum only if they ask for it (`hackatime=true`).
What is left out of Hackatime's part:

- **Any minute Ember already judged.** Time Ember credited, time the AI ran alone and
  time on any of your receipts comes off first. So editor activity while an agent
  runs adds nothing, the same as without Hackatime.
- **AI coding**, and browsing, meetings and chat, as Hackatime labels them. When one
  stretch mixes AI and hand coding, Ember asks Hackatime about smaller and smaller parts
  of it and never adds more than Hackatime's own count without AI. What it can't check
  in one go is left out, and the total says it is partial.
- **Time while Ember was paused**, on any of your computers. And while a folder is excluded,
  the total doesn't start by itself, and one that did stops: the server is never told which
  folders those are, so it can't leave one out.
- **A second project at the same moment.** The one that started first has it.
- **As much time as Ember can't place on the clock.** If a computer's totals for a day,
  credited or AI alone, are more than the times it sent can hold, the rest comes off, in
  case it is the same minutes. Old versions of `ember` sent totals with no times.
- **More than 4,000 stretches in 30 days, or 20,000 in all.** The newest stay, and the
  total says it is partial. Heavy real use is about a thousand a month.
- Projects Kairos copied to Hackatime (`kairos - NAME`), and names with a comma, which
  Hackatime can't be asked about.
- Hours Ember itself sent there (`ember - NAME`).

A day never passes 24 hours. The time is read about every half hour, goes back one
year, and is removed if Hackatime bans the account or its public stats are off.

Hackatime counts its part by its own rule: up to 2 minutes after each heartbeat. Ember
didn't check it. So it is **never verified time**, a receipt shows it on its own line
outside the receipt's hours, and it is not in approvals, leaderboards, streaks,
badges, share cards or the server's public totals.

| What happened | Added from Hackatime |
| --- | --- |
| You code by hand for 2 hours on a computer with no Ember | 2 h |
| Ember credits 10:00 to 10:30, your editor sent heartbeats 10:00 to 11:00 | 30 min |
| Your editor sends heartbeats while Claude runs alone for 40 min | 0 |
| Hackatime has 3 hours of "ai coding" | 0 |

## Sending hours to Hackatime

Some programs read only Hackatime. If the server allows it, `ember auto on hackatime-send
--project NAME` sends the hours Ember credits you for that project to your own Hackatime,
as `ember - NAME`. It is off until you turn it on, for each project.

- **Never more than Ember credited**, for each project and day.
- Only time after you turned it on. A day is sent about 6 hours after it ends, and up to 14
  days later if your computer was off.
- No minute twice, also after `ember move` or turning it off and on again.
- Minutes Hackatime already has, in any project, are left out for good.
- Private projects and time on a held receipt are left out.
- Stretches shorter than 2 minutes are left out. Breaks Ember counted as work are too.
- If Ember later credits you less for a day it already sent, however long ago, that much
  of your next time on that project is never sent.
- All of it is marked as AI coding, also what you typed by hand, so it never avoids the cut
  Hackatime and some programs make for AI time.

Expect a bit less on Hackatime than on Ember.

## Art apps

Drawing and modelling have no prompts or commits. Pick the apps you work in with
`ember apps add blender` (or under "art apps" in the desktop app), and time counts
while that app is in front and you are using the keyboard or mouse. `ember apps`
lists them: Blender, Krita, Aseprite, Figma (the desktop app), Blockbench, GIMP,
Inkscape, Photoshop, Illustrator, Clip Studio Paint, Affinity, Pixelorama,
LibreSprite, MediBang Paint, FireAlpaca, Paint.NET, MagicaVoxel, KiCad and FreeCAD.
The list is fixed, so a game can't be added.

- The time goes to a project named after the app. `--project NAME` picks another,
  and `ember move` can move time later.
- A pause of more than 1 minute with no key or mouse use doesn't count.
- After 3 hours of art app time with no break of 10 minutes, it stops counting until
  you take one (rule 14). All art apps share this.
- No second is counted twice, and nothing here needs an AI tool.
- A receipt with more than 30 minutes of it tells the reviewer to ask for the art
  files.
- More than 3 hours of it on one date, added up over your receipts from around then, is
  held out of verified time until a program's reviewer has seen the files and released
  it. Your own totals still have it.
- While any app is chosen, Ember starts with your computer (one entry for your user:
  a LaunchAgent, an `autostart` file or a `Run` value). Removing the last app removes
  it if nothing else needs it, and so does `ember setup all --remove --write`.
- Deleting Ember or the desktop app doesn't remove that entry. Run `ember setup all
  --remove --write` first (the desktop app's program takes the same words), or delete it
  yourself: the `Run` value named Ember, `ember-apps.desktop` or
  `com.hackclub.ember.apps.plist`.
- It can't see the app in front on some Wayland desktops (see above), over SSH, on an iPad (so not Procreate)
  or inside a browser tab (so not Figma on the web).
- Update the server before a client release with this: an older one doesn't know
  these tool names.

## Seeing it for your own time

`ember explain --web` opens a page with your last 7 days: each stretch of time,
whether it counted, and the rule that decided it. The desktop app has the same page
under "why did this count?". It is a file on your own computer that only you can
read, because the server is never sent single actions. `--days N` (up to 31),
`--date YYYY-MM-DD` and `--project NAME` choose what it covers, and `--out FILE`
writes it somewhere else without opening it (some Linux browsers can't read
`~/.ember`). `ember explain` prints one day in the terminal.

## Which files your hours went into

Run `ember map` in your project's folder. It lists your files with the time that went
into each, and how much of that is in lines that are still there. `ember map FILE` shows
one file with the time beside its lines, and `--web` draws a page.

It splits time that already counted, to the second. It never adds any, and it isn't in
reports, syncs or receipts.

- A prompt's time goes to the files Claude Code changed just before and after it, which
  it reads from Claude Code's own session files.
- Anything else goes to the files in your next commit, by how many lines changed. Files
  Claude Code wrote don't count there, unless there are no others.
- `git blame` says which lines are still there. Changing only the spaces in a line
  doesn't count as changing it.
- Commits by other people are left out, and so are lock files and other generated ones.

It's a guess. In a made-up project where the right answer is known, about a tenth of
the time landed on the wrong file with Claude Code. Coding by hand with six tasks in
each commit, it was about a quarter, so commit often if you want a good map.

## Before you had Ember

Claude Code keeps a file for each session in `~/.claude/projects`, with the time of
every message. `ember lookback` reads them, turns them into the events the hooks would
have logged, and counts those with the same rules. Your own commits in those folders
count too, if git still has them. It stops where Ember's log starts, and leaves out time
the log already has, so no hour shows twice.

These hours are **never verified**. Anyone can edit those files, so Ember only shows
them to you: nothing is written to the log, and reports, goals, syncs and receipts are
all made from the log.

It can come out lower than your real time:

- Claude Code deletes sessions after 30 days, unless told to keep them. `ember setup
  claude-code` asks it to keep a year.
- Reading and coding by hand leave nothing in those files, so only prompts, answers
  and commits count. Long rows of prompts run into rule 8.
- Scripts (`claude -p`) don't count, because the files can't say who started them.
- If your Claude Code didn't write down when you allowed a command, that wait shows as
  AI alone. Your own time is the same.

## When time is missing

`ember missing --start 14:00 --end 16:00` (or "time missing?" in the desktop app) says how much
of a stretch counted and why the rest didn't: Ember was paused, nothing reached it, you were
in an app that doesn't count, a rule held time back, the AI worked alone, or a tool isn't
connected. Each comes with what to do about it. It reads the log and settings on your computer.

If none of that explains it, `--send` reports it to whoever runs your Ember server. That
never adds time. Their answer shows up in `ember missing` and in the app.

## Missing stop events

If you send a new prompt and the previous run never reported a stop (you
interrupted it, or typed the next prompt while it worked), the AI alone time of that run
goes up to the last thing the AI was seen doing, such as running a command. Ember does not
guess what came after that. If it saw nothing, it adds nothing.

A tool that is killed or crashes says nothing. On macOS and Linux, Ember notices at your
next prompt that the program is gone (Claude Code, Copilot, Gemini, Qwen and opencode), and
ends its run at the last line of its session file. If there is none, it ends at the last
tool it used, or at your last prompt.

## Two AIs in one project

Ember tells the sessions of one tool apart by a scrambled number made from the session's
id. When you come back to a session that finished, the time since your last action in any
session counts as reading it (rule 3). Opening a new one while another works counts for
at most 15 s. Rules 7 and 8 look at all the sessions of a project together, and no second
is counted twice, so running more of them never earns more. AI alone time counts each second once too,
however many agents ran. Tools that don't name their session (or that Ember hasn't been
tested with) share one.

How close all of this gets to the truth is measured, misses included, in
[scripts/accuracy](../scripts/accuracy/README.md) with made-up days, and in
[scripts/real-lab](../scripts/real-lab/README.md) with the real AI tools. Anyone can rerun both.

## Claude Code: what is you and what is not

Claude Code runs its prompt hook for more than what you type, so Ember sorts them:

- **Not you:** a background job that finished, a message from another session, and a
  `/loop` or scheduled prompt firing. They count as the agent working. If you type
  exactly the same text as a prompt that is scheduled in that session, it isn't
  counted either.
- **You:** answering a question Claude asks, or approving its plan. While it waits,
  the agent is not running, so the wait is not AI alone time. Your answer follows
  the same rules as a prompt sent after the agent stops: 60 s plus 3 s per word of
  the answer at most, and rule 8. An answer within 2 seconds came from a program
  and is ignored.
- **Waiting for "allow this?":** the wait is not AI alone time either. Allowing a
  command earns nothing.
- **Stopped:** pressing Esc, closing the terminal, or a turn that fails with an error,
  ends the run, so your next prompt counts as one sent after the agent stopped.

Questions, plans, permissions, Esc and closing the terminal need Claude Code 2.1.335 or newer. After updating Claude
Code, run `ember setup claude-code --write` once (`ember doctor` tells you when).

## Other AI tools: what is you and what is not

The same rules, as far as each tool says what is going on. Each line was checked by
running the real program with a fake model.

| Tool | Not counted as you | Your answers to its questions | When you interrupt it |
|---|---|---|---|
| Codex | Subagents, their results | Counted | The run ends there |
| Copilot CLI | Subagents, "agent finished" notes | Counted | Found at your next prompt |
| opencode, Kilo | Subagents, finished background tasks, Kilo's timers | Counted | The run ends there |
| Qwen Code | Finished background work, scheduled prompts | Counted, and approving a plan | The run ends there |
| Gemini CLI | Subagents | Counted | Found at your next prompt |
| Cline CLI | Subagents | Counted | Not recorded: the run ends at its last activity |
| Hermes | Subagents, finished background work | Counted | Not recorded: the run ends at its last activity |
| Pi | Has no subagents of its own | Has no questions of its own | The run ends there |

Closing the terminal while it works also ends the run in Copilot, Gemini and Qwen. If the
tool goes on working after its window is gone, as Claude Code, Copilot and Gemini can, that
is still AI alone time.

The wait for "allow this?" is left out of AI alone time in Codex, Copilot, Gemini, Qwen, opencode
and Kilo, as in Claude Code. Gemini doesn't say when you allowed a command, so there the time the
command ran is left out too. Codex says how long a command took, and Ember takes the rest as the wait.
Cline and Hermes don't say that they waited, so in those it still counts as the AI working.

Copilot, Gemini, Qwen, opencode and Kilo need the newest hooks or plugin for this: run
`ember setup <tool> --write` once after updating. `ember doctor` says when that is
needed.

Cursor and Antigravity need a sign-in, so what Ember does with them comes from their
documentation and was never checked in the real programs:

- Antigravity: each prompt counts once, however often it calls the model and whichever
  model you pick. Its subagents, and it going on by itself after background work, are
  not you. Interrupting it ends the run.
- Cursor: interrupting it, or closing the chat or window while it works, ends the run.
  Cursor also runs the hooks in Claude Code's settings; Ember ignores those, so a turn
  is not logged twice. Run `ember setup cursor --write` to track Cursor.
- In both, two chats in one project are told apart. Your answers to their questions
  are not seen: neither has a hook for them.

Not checked, because they need a sign-in or a screen: Amp,
Droid, Windsurf, Junie, Freebuff and the VS Code extensions. Ember counts what
their hooks report and may still be off in the ways above. Droid's documentation says
it reports no stop when you interrupt it.

## Which project it goes to

The project is the name of the git repository's folder. A linked git worktree goes
to the repository it was made from. Before this, each worktree was a project of its
own; `ember move --from WORKTREE --to PROJECT` puts older time in the right place.
Outside git, Claude Code time goes to the folder you started it in, even when
Claude moves to another one.

## Why it is built this way

- A tool that counts whenever an agent is running rewards leaving it alone. Ember
  does not.
- Reading and deciding is real work, so it counts, but only for a short window and
  it is always labeled inferred.
- Every number can be recomputed from the log by anyone with the log:
  [reviewing-receipts.md](reviewing-receipts.md).
