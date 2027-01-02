# Ember for Godot

Counts the time you spend making a game by hand in the Godot editor: writing
scripts, changing scenes and playing the game. It tells the `ember` command on
your computer, and Ember's own rules ([how time is
counted](../../docs/how-time-is-counted.md)) decide what that earns. The plugin
has no rules of its own.

Needs Godot 4.3 or newer and [Ember](../../README.md) installed. It has been
tested in Godot 4.3, 4.5.1 and 4.8 on Linux. An earlier version was also tested in
4.4.1 on Linux and 4.5.1 on Windows. It hasn't been tried on a Mac.

## Install

1. Copy `addons/ember` from this folder into your project's `addons` folder.
2. In Godot, open **Project > Project Settings > Plugins** and turn on **Ember**.

**Project > Tools > Ember: what was counted** prints what was sent since Godot
started, and any problem. If it can't find `ember`, set **Ember > Command** in
**Editor Settings**.

Turning a plugin on is saved in `project.godot`. If you share the project, the
people you share it with get the plugin too, and it runs *their* `ember`, if they
have one. Games you export don't contain it.

## What it logs

| In Godot | Event | When |
|---|---|---|
| You type in a script and save it | `human_edit` | at most once every 15 to 35 seconds |
| You change a scene and save it | `human_edit` | same |
| You play the game | `test_run` with how many seconds it ran | when the game stops |

`ember event` runs in the project's folder with `--tool godot`. The plugin passes
on no file name, code, scene, path or project name. `ember` names the project
after its folder, as it does everywhere. `ember pause` and `ember exclude` work as
usual, because `ember` itself obeys them.

**Where `ember auto on hand-edits` is watching, the plugin sends no edits,** only
plays: the same edit would be logged twice. That is in a repository where an AI
tool was used in the last 30 minutes. Everywhere else the plugin sends them.

**Edits carry no size.** `ember event human_edit` measures everything that
changed in the repository since the last edit, including lines an AI tool wrote,
and would log those as yours. So the plugin keeps `ember` from measuring. In
return Ember's rule for edits without a size applies: after ten in a row with no
play, prompt, test or commit between them, each earns at most 15 seconds.

## What isn't counted

A save counts only when the plugin saw you make the change with the keyboard or
mouse. When it can't tell, it doesn't count.

Never counted as yours:

- Files changed on disk by an AI tool, git or another editor, and what Godot loads again because of it.
- Text an add-on puts into a script, and scene changes an add-on makes on its own.
- Pasted text and accepted suggestions, unless you type something too.
- Changes to blank lines, spaces or the order of lines only, and going back to a version already seen.
- Plays an add-on starts.

Real work that is missed, because Ember has no event for it or the plugin can't
be sure it was you:

- Shaders, resources saved in their own file (`.tres`), text files, import and project settings.
- Scripts written in an external editor. Use that editor's plugin, or hand-edits.
- Changes you leave unsaved for more than two minutes after the last one.
- Reading code, looking around a scene, and stepping through the debugger.
- Running on a phone or in a browser from the editor (remote deploy).
- Typing through a plugin that handles the keys itself, such as Vim keys.
- A play that starts more than three seconds after you press the button, as a slow C# build can do.
- A play of more than two minutes, unless you touched the editor in its last two
  (stopping it there is enough). The plugin can't see you play. Ember gives a long
  play at most the two minutes it allows between events.

What it can't notice: an AI add-on running *inside* Godot that changes a scene
within a second of you using the mouse, that puts in a character or two at the
moment you press a key, or that fakes key presses.

## Tests

```sh
cargo build -p ember
python3 editors/godot/tests/run.py --godot /path/to/godot --ember target/debug/ember
```

This opens the real editor in a temporary project with its own home folder,
presses keys and mouse buttons in it, and reads what the real `ember` wrote to
its ledger. Add `--window` to run it on a screen (or under `xvfb-run`): without
one the game can't start, so the check that a play is counted fails.
