# Install

## One-liners

macOS and Linux:

```sh
curl -fsSL https://raw.githubusercontent.com/ims-asb/ember/main/scripts/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://raw.githubusercontent.com/ims-asb/ember/main/scripts/install.ps1 | iex
```

The scripts download the binary for your system from the latest GitHub release and
check it against the release's `SHA256SUMS`. If that file or its line for your
build is missing, the install stops. Each release binary also has signed build
provenance: `gh attestation verify <file> --repo ims-asb/ember` checks it was built
by this repository's release workflow. They install to `~/.local/bin` (macOS
and Linux) or `%LOCALAPPDATA%\Ember\bin` (Windows). Set `EMBER_INSTALL_DIR` to
choose another folder.

If the default folder is not on your `PATH` (macOS doesn't have it there), the
install adds it: one line marked `added by Ember` in your shell's startup file on
macOS and Linux (set `EMBER_NO_PATH_EDIT=1` to skip that), your user `PATH` on
Windows.

## One-step setup

From the release after v0.1.4, both scripts finish by running `ember setup`, which:

1. Lists what it found and, after you say yes, adds Ember's hooks to your AI
   tools. Each file it changes is backed up first.
2. Adds Ember's extension to VS Code, VS Code Insiders, VSCodium, Cursor and
   Windsurf, through the editor's own command line. The extension is carried
   inside `ember`, so nothing is downloaded for it. It has only been tried in
   VS Code.
3. Adds Ember's plugin to JetBrains editors 2024.2 or newer and Android Studio:
   `ember-jetbrains.jar` from the release of your version, checked against
   `SHA256SUMS`, put in each editor's plugin folder.
4. Offers to sign in with Hack Club. The answer is no unless you type `y`.

An editor is only touched if you have used it. With nobody to answer (a script, a
server), nothing changes; `ember setup --yes` does steps 1 to 3. Run `ember setup`
again after installing another tool or editor. `ember setup all --write` refreshes
the plugins after an update, and `ember setup all --remove --write` takes out the
hooks and plugins. `ember setup vscode` and `ember setup jetbrains` do one kind
of plugin. Set `EMBER_NO_SETUP=1` to have the scripts only install.

Git commit hooks are per project: `ember setup git --write` inside each one.

Builds: Linux x86_64 and arm64, macOS arm64 and x86_64, Windows x86_64.

Read a script before you pipe it into a shell. Both are short.

## Desktop app

Every release from v0.1.1 on also carries the desktop app.

| System | File |
| --- | --- |
| Windows | `ember-app-windows-x86_64.msi` |
| macOS, Apple Silicon | `ember-app-macos-arm64.dmg` |
| macOS, Intel | `ember-app-macos-x86_64.dmg` |
| Linux x86_64 | `ember-app-linux-x86_64.AppImage` |

Each is listed in the release's `SHA256SUMS`, and
`gh attestation verify <file> --repo ims-asb/ember` checks it was built by this
repository.

**The installers are not signed with a paid certificate, so your system warns you.**
Only continue if you got the file from
[this repository's releases](https://github.com/ims-asb/ember/releases).

- **Windows:** SmartScreen shows "Windows protected your PC" (unknown publisher).
  Click **More info**, then **Run anyway**.
- **macOS:** drag Ember into Applications and open it. macOS says it could not
  verify that Ember is free of malware. Click **Done**, open **System Settings >
  Privacy & Security**, and click **Open Anyway** next to Ember. Run it from
  Applications, not from the disk image, or setup will ask you to move it.
- **Linux:** no warning. Run `chmod +x ember-app-linux-x86_64.AppImage`, then
  start it. It needs FUSE 2 (`libfuse2`, or `libfuse2t64` on Ubuntu 24.04 and later).

The first time it opens (from the release after v0.1.2), Ember says what it
records, including reading and hand coding, before any of that starts. **start
counting** sets up every AI tool it found, and **sign in with Hack Club** already
has the server's address. A program with its own server gives you that address:
change it under **server**.

Keep the app (or AppImage file) where it is after you set up your tools: their
hooks point at it. If you move it, run setup again. The app does not update
itself; download the newer installer. An AppImage starts more slowly than the
command-line binary, so if hooks feel slow, set them up with `ember` instead.

## Updating

```sh
ember update --check    # only says whether a newer version exists
ember update            # downloads it, checks it, and replaces this binary
```

`ember update` reads the latest release from GitHub and picks the file for your
system (`ember-linux-x86_64`, `ember-linux-arm64`, `ember-macos-arm64`,
`ember-macos-x86_64` or `ember-windows-x86_64.exe`). It downloads that file and the
release's `SHA256SUMS`, and installs only if the hashes match. It will only
download over https from `github.com` and GitHub's release file hosts (every
redirect is checked too).

The swap is safe to interrupt. On macOS and Linux the new file is written next to
the old one, flushed to disk, then renamed over it. On Windows the running
`ember.exe` is renamed to `ember.exe.old` first and deleted the next time Ember
starts. Afterwards, hooks that already have an Ember command are refreshed with
`ember setup <tool> --write`. The git hook is per repository, so re-run
`ember setup git --write` there if you moved the binary.

### Updating on its own (on by default)

About once a day, the command-line `ember` runs this update in the background.
It is started by your AI tool's hooks, the activity watcher or `ember report`.
It starts only after `report`, `status` or `setup` has told you about it, at
least a day later. It installs only full releases (never drafts or pre-releases)
that were published over 24 hours ago, only when the checksum matches, and only after the new program has started here and reported
its version. If anything fails you keep the version you have. The next `ember
report` or `ember status` tells you what was updated. Turn it off with `ember
update --auto off`. Turning notices off (below) turns it off too. The desktop
app does not update itself, and neither does a copy you built (in `.cargo/bin`
or a `target` folder). `ember update` by hand does not wait.

Ember also tells you when a newer version is out:
after `ember report` in a terminal, and at the top of the desktop app. At most
once a day it asks GitHub for the latest release's version number. The request
contains nothing about you or your work (GitHub sees your IP address, as with any
download). The report never waits for it: it shows what the last lookup found and
starts the next one in the background, so it works the same offline. Scripts and
pipes never trigger it. Turn it off with `ember update --notices off` (or in the
app's setup screen, or by setting `EMBER_NO_UPDATE_CHECK=1`).

The desktop app is updated by downloading the new one, not with `ember update`.

If you installed with `cargo install`, update the same way
(`cargo install --git ... ember`) so cargo's records stay right.

## Build from source

You need [Rust](https://rustup.rs).

```sh
cargo install --git https://github.com/ims-asb/ember ember
```

or from a clone:

```sh
cargo build --release
./target/release/ember --help
```

## Connect your tools

Without `--write`, each command only prints what it would change.

```sh
ember setup claude-code --write    # edits ~/.claude/settings.json
ember setup cursor --write         # edits ~/.cursor/hooks.json
cd my-project && ember setup git --write   # adds a post-commit hook where git runs hooks
```

Setup merges into your existing files, keeps a `.ember-backup` copy, and is safe to
run twice. Restart Claude Code (or run `/hooks`) and Cursor afterwards.

Codex needs nothing. Ember reads `~/.codex/sessions` (or `$CODEX_HOME/sessions`).

If you move the `ember` binary, run `ember setup ... --write` again so the hooks
point at the new path.

## Check it works

```sh
ember report --days 1
ember verify
```

`report` shows nothing until you have done a few things in a connected tool.

## Where things live

| Path | What |
| --- | --- |
| `~/.ember/ledger.jsonl` | your event log (set `EMBER_DIR` to move `~/.ember`) |
| `~/.ember/journal/<project>/` | devlog drafts |
| `~/.ember/codex.json` | how far Codex logs were read |

## Sync to a server (optional)

```sh
ember login --server https://ember.luke1i.hackclub.app --browser
ember sync
```

That is the public server. If your program runs its own, it gives you the address.
Versions after v0.1.2 know the public one, so `ember login --browser` is enough there.
Your browser opens to sign in with Hack Club. If "Continue with Hack Club" does nothing
on that page (some browsers block it), sign in at <https://ember.luke1i.hackclub.app/auth/login>
instead and run the command it shows you.

Once logged in, hooks sync on their own at most every 5 minutes.
Set `EMBER_AUTO_SYNC=0` to turn that off. See [api.md](api.md).

If your token leaks, `ember token rotate` gets a new one (saved for you, the old one
stops working), and `ember logout` removes it here (it still works on the server). `ember logout --revoke`
also revokes it on the server. An account made with plain sign-up can't sign back in
after that, so it gets a warning and needs a typed `yes` (or `--yes`); use `rotate`
there instead. If the server can't be reached, `--revoke` still removes the token here
and says so.

`ember receipt --submit` prints what will become public (project, window, claimed
time, every commit subject) and asks `Submit? [y/N]`. `--yes` skips the question;
with no terminal and no `--yes` it refuses.
