# AI tools inside WSL

If you use Windows and run Claude Code, Codex or another AI tool inside WSL, Ember
on Windows can count that time too, on one timeline with everything else.

## Set it up

1. Install Ember in Windows and in the distro ([install.md](install.md)). Sign in on
   Windows only.
2. In Windows:

   ```sh
   ember wsl add --setup
   ```

   With more than one distro, name it: `ember wsl add Ubuntu --setup`. `--setup` also
   runs `ember setup all --write` in the distro, which connects the AI tools there.

Counting starts when you add it. What it logged before is not counted.

| Command | What it does |
| --- | --- |
| `ember wsl` | lists your distros, when each was last read, and any problem |
| `ember wsl add [DISTRO] [--user NAME] [--setup]` | counts a distro. `--user` is for one that isn't the distro's default user |
| `ember wsl read` | reads the running ones now |
| `ember wsl remove DISTRO [--user NAME]` | reads what is new, then stops. This starts the distro if it isn't running |
| `ember remote release` | in the distro: ends the link from that side |

**Only one of the two installed?** Ember only in Windows sees nothing inside WSL. Ember
only in WSL works as on any Linux, but can't see the keyboard, so reading and typing
by hand aren't counted.

## How it works

The AI tool and its hooks run in the distro. The keyboard and the window belong to
Windows. So Ember runs on both sides:

- Each time Ember in the distro logs something, it also writes it to a folder in
  Ember's own folder on the Windows drive (`.ember\wsl`). Nothing stays running
  in the distro.
- Ember on Windows reads that folder and adds the events to its own log, with `@wsl`
  after the tool's name. The activity watcher then knows which project your typing
  belongs to.

**It doesn't start WSL or keep it awake.** A distro stops about 15 seconds after the last
thing in it ends. Opening a file under `\\wsl$` starts it, or resets those 15
seconds, so Ember never looks there. Tools without hooks (Codex and others) only
leave their own logs inside the distro. Ember asks the distro to read those, but
only when it has stayed up for 2 minutes since the last question. By then
something else is keeping it up. (With a longer `instanceIdleTimeout` in
`.wslconfig`, it waits longer.)

## Why time isn't counted twice

- There is one log, so the [credit rules](how-time-is-counted.md) see one timeline.
  Ten minutes in Windows and in WSL at once is ten minutes.
- A linked distro refuses `ember login`, `ember sync` and `ember move`. Run them in Windows.
- If a tool's hooks run on both sides for one event, the second report within
  3 seconds is left out.
- A tool folder in your Windows home that the distro uses too (a shared
  `.codex`) is read by Windows only.
- Several distros, or several users of one, are each their own link.

WSL 1 and WSL 2 both work.

**The clock.** The clock in WSL 2 can fall behind while the computer sleeps. Ember
compares it with Windows' each time it writes, and corrects the times, also when WSL
sets its clock right while Ember is writing. WSL 1 uses the clock of Windows.

## Privacy

What crosses over is what Ember logs everywhere: times and counts, no prompts, code,
file names or paths. The distro's name and user stay in `wsl.json` on your computer.
They are not in the log, a sync or a receipt.

## What it doesn't do

- A Codex prompt can show up a few minutes late, or when the distro next runs for
  more than 2 minutes. `ember wsl read` gets it now.
- `EMBER_DIR` or `CODEX_HOME` set only in the distro's `.bashrc` isn't seen when Windows
  asks, so leave those at their defaults there.
- Code you change by hand in WSL isn't looked for (`hand-edits` and `hand-coding` in `ember auto`):
  looking would keep WSL awake. Your typing still counts around AI use, and with no AI tool in use
  for 10 minutes after a commit there, if the repository has Ember's git hook.
- One folder on another drive (like `D:`) used by the same tool from both sides can
  be logged twice. The time still counts once.
