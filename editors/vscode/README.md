# Ember for VS Code

Counts the time you spend typing, running tests and debugging in VS Code, and
keeps it apart from time an AI worked alone. You don't need a WakaTime plugin.
It has been tested in desktop VS Code 1.151 on Linux, Windows and a Mac.
It uses only standard VS Code extension calls, so it should also run in editors
that accept VS Code extensions, such as Cursor and Windsurf. Nobody has tried it
there yet.

It needs the `ember` program: [install steps](https://github.com/ims-asb/ember/blob/main/docs/install.md).
Without it, the extension says so and counts nothing.

## What you see

- **Status bar:** today's time, split into yours and AI time. Click it for the panel.
- **Panel:** today, this project, your streak and your goals.
- **Commands** (`F1`, then "Ember"): pause, resume, make a receipt, submit a receipt,
  show the next AI lines you haven't had on screen.
- **Read check:** a blue edge beside new lines you didn't type, until they have been
  on your screen long enough to read. More below.

Making a receipt writes a file on your computer. Submitting one asks you first,
then opens a terminal where Ember shows what would become public and asks again.
Nothing is sent unless you answer `y` there.

## What it counts

| You do | Ember logs |
|---|---|
| Type in a file in your workspace, then save it (auto-save too) | `human_edit` |
| Run a task from VS Code's test group | `test_run`, with how long it took |
| Debug | `test_run`, with how long it took |

Ember's own rules turn these into time. They are the same as for every other
tool: [how time is counted](https://github.com/ims-asb/ember/blob/main/docs/how-time-is-counted.md).

## How it tells your typing from an AI's

VS Code doesn't say who changed a file. It does say how the cursor moved just
after. When you press a letter, the cursor moves "by keyboard", to the end of
what you typed. That doesn't happen for an applied diff, an accepted completion,
text an extension writes, an undo, or a file an agent changed on disk. A pasted
text does move it that way, so a change of more than two characters never counts.

When it can't tell, it doesn't count.

### Not counted, though you may have done it

- Pastes, snippets, accepted suggestions and completions, even from a short list.
- Saves where all you did was delete, press Enter, undo, indent, comment, move
  lines, rename a symbol, replace all or format.
- Edits you haven't saved, and edits you took back before saving.
- Notebooks, files outside the workspace folders, files git ignores, and
  folders you haven't trusted.
- Tests started from the Test Explorer (VS Code doesn't tell other extensions),
  or typed in a terminal. Background and watch tasks.
- A test task or debug session when the window wasn't in front, when you hadn't
  touched an editor for 5 minutes, when something else had just changed your
  file, or while Ember knows of an agent working in the project.

A long debugging session is logged once, when it ends, so Ember gives little
time for it unless you also type.

### Counted, though it may not be you

- An extension that calls VS Code's own `type` command looks exactly like you.
- So does pasting only one or two characters.
- A test task an agent starts within 5 minutes of your typing, if the agent has
  no Ember hook.

Typing while an agent works does count: the key presses were seen.

## Read check

After you use an AI tool in a git project, new lines you didn't type get a blue
edge, and the status bar says "12 of 340 AI lines": 12 were on your screen, out of
340 you haven't committed yet. Click it to go to the next one.

- A screen of code needs about 16 seconds. The seconds are shared by all the code
  lines in view, so scrolling past counts as nothing. The window has to be in
  front, with a key, click or scroll in the last minute.
- Blank lines, lines with only brackets, lock files, minified files and files over
  1 MB are left out.
- When you commit, Ember keeps two numbers for that project and day: how many
  lines, and how many were on your screen. See them with `ember read-check`.
- `ember receipt --read-check` adds the two numbers to a receipt for a reviewer.
  It never adds, removes or holds time.

What it can't know:

- Whether you read or understood a line. It only knows the line was on screen.
- What you read in an AI tool's own window, such as a diff in a chat panel or a
  terminal, or on GitHub.
- Who wrote a line. Anything you didn't type in VS Code counts as an AI line: a
  paste, or a line you wrote in another editor.
- Commits made over a day ago while VS Code was closed. Those aren't counted. The
  same folder open in two editors is counted twice.

## How events are sent, and why nothing is counted twice

For anyone building an Ember plugin for another editor:

1. **Only through the program.** Each event is one run of
   `ember event human_edit --tool vscode` (or `test_run --secs N`) in the file's
   folder. No shell, no file names in the arguments, no direct writes to Ember's
   log. Pause and excluded folders are Ember's to enforce, and it does.
   Outside git, `--project` gives the workspace folder's name.
2. **After a save, at most every 15 to 35 seconds.** Ember measures an edit by
   what git sees on disk, so an unsaved edit would have no size. The wait is
   random because Ember holds receipts whose edits come at regular times.
3. **One owner for each edit.** `ember auto on hand-edits` watches a project for
   30 minutes after an AI tool was used there. While you use a coding app, it also
   watches the five projects you used last with no AI around. It keeps a note for
   each project in `hand-edits/` in Ember's data folder. While those notes say it
   is watching, this extension leaves the project's hand edits to it. The check is made at the
   moment of the save. AI tools' hooks log prompts and AI edits, never yours, so
   they don't overlap.
4. **An AI's lines are not yours.** `ember event human_edit` measures everything
   that changed in the project since the last one, an AI's lines too. The
   extension counts the lines you typed. When Ember's number would be bigger, it
   has Ember log the edit with no size.

If you use AI tools, turn on `ember auto on hand-edits` as well. It can leave out
the files an AI changed, where this extension can only leave out the size, and
Ember gives less time to many edits in a row that have no size.

## Privacy

The extension makes no network connections. It gives the `ember` program an event
kind, the tool name `vscode`, a project's folder name where git doesn't give it,
and for tests the seconds they took. No code, file names or paths are logged. What Ember
itself keeps and sends: [privacy](https://github.com/ims-asb/ember/blob/main/docs/privacy.md).

For the read check it reads your changed files and `git diff` inside VS Code. It
gives `ember` two numbers a commit. To know lines again after a restart, VS Code
keeps a scrambled code for each new line on your computer, never the line itself.

## Settings

- `ember.path`: the full path of `ember`, if it isn't on your PATH or where Ember's
  installer puts it.
- `ember.readCheck`: turns the read check off or on. On by default.

## Build and test

`ember setup` adds the extension for you (from v0.2.0). To
build it yourself:

```sh
npm ci
npm run check         # types
npm test              # the parts that need no editor
npm run package       # makes ember-time-0.1.0.vsix
```

Install the file with "Extensions: Install from VSIX…". It isn't in any
marketplace.

`npm run test:editor` opens real VS Code windows, presses real keys, and reads
what the real `ember` logged. It needs `cargo build --bins` first and takes
about 3 minutes. By default it downloads desktop VS Code. To use
[code-server](https://github.com/coder/code-server) and Chromium instead, set
`CODE_SERVER` (its `out/node/entry.js`), `CHROMIUM`, and if needed
`CODE_SERVER_NODE`.
