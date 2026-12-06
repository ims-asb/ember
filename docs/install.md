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
and Linux) or `%LOCALAPPDATA%\Stoke\bin` (Windows). Set `STOKE_INSTALL_DIR` to
choose another folder.

Builds: Linux x86_64 and arm64, macOS arm64 and x86_64, Windows x86_64.

> **Status:** the scripts need a published `v*` release. Until the first one is
> out, use "Build from source".

Read a script before you pipe it into a shell. Both are short.

## Updating

```sh
stoke update --check    # only says whether a newer version exists
stoke update            # downloads it, checks it, and replaces this binary
```

`stoke update` reads the latest release from GitHub and picks the file for your
system (`stoke-linux-x86_64`, `stoke-linux-arm64`, `stoke-macos-arm64`,
`stoke-macos-x86_64` or `stoke-windows-x86_64.exe`). It downloads that file and the
release's `SHA256SUMS`, and installs only if the hashes match. It will only
download over https from `github.com` and GitHub's release file hosts (every
redirect is checked too).

The swap is safe to interrupt. On macOS and Linux the new file is written next to
the old one, flushed to disk, then renamed over it. On Windows the running
`stoke.exe` is renamed to `stoke.exe.old` first and deleted the next time Stoke
starts. Afterwards, hooks that already have an Stoke command are refreshed with
`stoke setup <tool> --write`. The git hook is per repository, so re-run
`stoke setup git --write` there if you moved the binary.

Stoke never updates by itself. Nothing checks for new versions unless you run
`stoke update`. If you installed with `cargo install`, update the same way
(`cargo install --git ... stoke`) so cargo's records stay right.

## Build from source

You need [Rust](https://rustup.rs).

```sh
cargo install --git https://github.com/ims-asb/ember stoke
```

or from a clone:

```sh
cargo build --release
./target/release/stoke --help
```

## Connect your tools

Without `--write`, each command only prints what it would change.

```sh
stoke setup claude-code --write    # edits ~/.claude/settings.json
stoke setup cursor --write         # edits ~/.cursor/hooks.json
cd my-project && stoke setup git --write   # adds .git/hooks/post-commit
```

Setup merges into your existing files, keeps a `.stoke-backup` copy, and is safe to
run twice. Restart Claude Code (or run `/hooks`) and Cursor afterwards.

Codex needs nothing. Stoke reads `~/.codex/sessions` (or `$CODEX_HOME/sessions`).

If you move the `stoke` binary, run `stoke setup ... --write` again so the hooks
point at the new path.

## Check it works

```sh
stoke report --days 1
stoke verify
```

`report` shows nothing until you have done a few things in a connected tool.

## Where things live

| Path | What |
| --- | --- |
| `~/.stoke/ledger.jsonl` | your event log (set `STOKE_DIR` to move `~/.stoke`) |
| `~/.stoke/journal/<project>/` | devlog drafts |
| `~/.stoke/codex.json` | how far Codex logs were read |

## Sync to a server (optional)

```sh
stoke login --server https://<server> --token <token>
stoke sync
```

On a public server you get the token by signing in with Hack Club at
`/auth/login`. Once logged in, hooks sync on their own at most every 5 minutes.
Set `STOKE_AUTO_SYNC=0` to turn that off. See [api.md](api.md).

If your token leaks, `stoke token rotate` gets a new one (saved for you, the old one
stops working), and `stoke logout` removes it here (it still works on the server). `stoke logout --revoke`
also revokes it on the server. An account made with plain sign-up can't sign back in
after that, so it gets a warning and needs a typed `yes` (or `--yes`); use `rotate`
there instead. If the server can't be reached, `--revoke` still removes the token here
and says so.

`stoke receipt --submit` prints what will become public (project, window, claimed
time, every commit subject) and asks `Submit? [y/N]`. `--yes` skips the question;
with no terminal and no `--yes` it refuses.
