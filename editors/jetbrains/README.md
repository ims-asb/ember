# Ember for JetBrains editors

Counts the time you spend writing and running code by hand in IntelliJ IDEA,
PyCharm, WebStorm and the other JetBrains editors. It tells the `ember` command
on your computer, and Ember's own rules ([how time is
counted](../../docs/how-time-is-counted.md)) decide what that earns. The plugin
has no rules of its own.

Needs version 2024.2 or newer and [Ember](../../README.md) installed. It uses
only parts that all JetBrains editors share. It has been tested in IntelliJ IDEA
(2024.2 on Linux and Windows, 2025.3 on Linux) and PyCharm Community (2024.2 and
2026.3 on Linux). Not on a Mac, and not in WebStorm, CLion, Rider or the others.

## Install

From the release after v0.1.4, `ember setup` adds it for you: restart the editor.
It isn't in JetBrains Marketplace. To build it yourself, use Java 21. The first time, that
downloads IntelliJ IDEA 2024.2:

```sh
cd editors/jetbrains
./gradlew buildPlugin
```

Then in your editor open **Settings > Plugins**, press the gear, choose **Install
Plugin from Disk** and pick `build/distributions/ember-jetbrains-0.1.0.zip`.

**Settings > Tools > Ember** shows what was sent since the editor started, and any
problem. If the plugin can't find `ember`, choose it there.

## What it logs

| In the editor | Event | When |
|---|---|---|
| You type or edit code | `human_edit` | while you type, at most every 20 to 50 seconds |
| You press Run, Debug or Rerun, for a program or tests | `test_run` | when it starts |

Editing means typing, deleting, cutting, commenting out, and duplicating, joining
or moving lines, with the keyboard or a menu. You don't have to save: these editors
save by themselves, so a save says little.

`ember event` runs in the edited file's folder with `--tool jetbrains`. The plugin
passes on no file name, code or path. `ember` names the project after its
repository, as it does everywhere. Only when there is no repository does the
plugin pass a name: the one of the folder you opened. `ember pause` and `ember
exclude` work as usual, because `ember` itself obeys them.

**Where `ember auto on hand-edits` is watching, the plugin sends no edits,** only
runs: the same edit would be logged twice. That is in a repository where an AI
tool was used in the last 30 minutes, and in the five you used last without one,
if coding with no AI around counts on your computer. Everywhere else the plugin
sends them.

**Edits carry no size.** `ember event human_edit` measures everything that changed
in the repository since the last edit, including lines an AI tool wrote, and would
log those as yours. So the plugin keeps `ember` from measuring. In return Ember's
rule for edits without a size applies: after ten in a row with no run, prompt or
commit between them, each earns at most 15 seconds. An edit without a size also
doesn't end a row of prompts or fill up the allowance for typing prompts while an
agent runs. A run does when the repository has uncommitted changes, and so does a
commit.

**The wait between edits changes each time,** as it does in `ember auto on
hand-edits`. Ember takes events at a steady beat for a script, and with a fixed
wait anyone who types for a while would have one.

## What isn't counted

An edit counts only when the text changed while the editor was handling a key you
pressed or an editing command you chose. When the plugin can't tell, it doesn't
count.

Never counted as yours:

- Text an AI assistant or another plugin puts in, and files changed on disk by an AI tool or git.
- Pasted text and accepted suggestions, from the editor or from an AI.
- Runs started by a plugin or an AI agent, and tests that run again by themselves.

Real work that is missed, because Ember has no event for it or the plugin can't be
sure it was you:

- Undo and redo, Tab, Enter and spaces, unless you also type something.
- Live templates, renaming and other refactoring, quick fixes, and reformatting.
- Files outside the folder you opened, scratch files, and projects you haven't marked as trusted.
- Programs run in the terminal, or from **Run Anything** and **Search Everywhere**.
- Runs that start more than 10 seconds after you press the button, because the
  editor asked something or was indexing first, or that take more than two
  minutes to build.
- Reading code, and stepping through the debugger.
- How long a program ran. Only the start is logged, since it can go on after you leave.

What it can't notice: a program that fakes key presses, a plugin that changes the
text at the very moment you press a key, or an agent that starts a run in the
seconds after you pressed Run and nothing started.

Not tried: editing over remote development or Code With Me, projects inside WSL,
and Vim keys (IdeaVim).

## Tests

```sh
./gradlew test                                   # the parts that need no editor
./gradlew buildPlugin driverJar
cargo build -p ember
python3 tests/run.py --ide /path/to/idea --ember ../../target/debug/ember
```

The last one opens a real IntelliJ IDEA or PyCharm, on Linux or Windows, in a temporary project with its
own home folder, presses real keys and buttons, plays the part of an AI tool, and
reads what the real `ember` wrote to its ledger. It needs the keyboard and mouse
to itself. To keep it off your screen, give it one of its own with a small window
manager:

```sh
xvfb-run -s "-screen 0 1400x900x24" sh -c 'openbox & python3 tests/run.py --ide ... --ember ...'
```

`-PidePath=/path/to/idea` builds against an editor you already have instead of
downloading one. Use the oldest version you want the plugin to work in.
