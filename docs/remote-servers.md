# AI agents on a server (SSH)

If you run Claude Code, Codex or another AI tool on a server over SSH, Ember on
your laptop can count that time too.

## Let Ember set it up

While you have an SSH session open to a server for a few minutes, Ember on your laptop
notices which server it is, and offers to count AI tools there: in the app, after
`ember report` or `ember status` in a terminal, and in `ember remote`. Say yes in the app, or run:

```sh
ember remote add me@devbox --install
```

It lists what it will do and asks. Nothing connects to the server before you say yes.
After a yes, Ember:

1. puts one program on the server, `~/.local/bin/ember`: the version you have,
   from Ember's GitHub release, checked against its checksums on your laptop and sent
   over your `ssh`. If Ember is already there, that one is used and not changed;
2. adds Ember's hook to the settings of each AI tool it finds in your home folder there.
   A few tools get a small plugin file instead. An old file is kept next to it, ending in
   `.ember-backup`;
3. asks Claude Code there to keep its sessions for a year (`cleanupPeriodDays`), if it's there
   and you haven't set that yourself, as `ember setup` does everywhere;
4. starts a log there, in `~/.ember`, and reads it from your laptop from then on.

It uses no sudo, and changes no other account and no shell startup file. **Say no if other people use
the same account on the server:** their AI time would count as yours.

| To | Run |
| --- | --- |
| never be asked about that server again | `ember remote skip HOST`, or answer no |
| undo it | `ember remote remove HOST --uninstall` |
| turn noticing off | `ember auto off servers` |

Undoing takes out the hooks, and deletes the program if Ember put it there. It leaves
`~/.ember`, the `.ember-backup` files and `cleanupPeriodDays` as they are on the server.

**How it notices.** It looks at your own running programs called `ssh`, and only at the
words they were started with (`ssh me@devbox`). It never sees what you type in the session, and it
doesn't read your shell history. It looks when Ember runs anyway: at a report, a sync, in the app, and with
[active time](how-time-is-counted.md) on, every so often. It leaves out git hosts such as `github.com`,
`git@...`, single commands, `scp`, `rsync`, tunnels and jump hosts, and VS Code's own
connections. For those servers, run the command above yourself.

**When it stops.** `ssh HOST` has to work with the name alone and without typing a password. If
you use `-i` or `-J`, put that in `~/.ssh/config` first. If the server's key is new to your `ssh`
or has changed, Ember doesn't go on: connect once with `ssh HOST` and look at the key yourself.
If a step fails after the program was put there, Ember takes it off again, or tells
you how. Running the same command again goes on from where it stopped.

## Set it up by hand

1. Install Ember on the server ([install.md](install.md)). Don't sign in there.
2. On your laptop, with what you type after `ssh`:

   ```sh
   ember remote add me@devbox --setup
   ```

   `--setup` also runs `ember setup all --write` on the server, which connects the
   AI tools it finds there. Leave it out to do that yourself.

That's all. `ember report`, `sync`, `receipt` and `status` on the laptop read the
server first, at most once a minute. Counting starts when you add the server;
what it logged before is not counted.

| Command | What it does |
| --- | --- |
| `ember remote` | lists your servers, when each was last read, and any problem |
| `ember remote pull [HOST]` | reads them now |
| `ember remote watch` | reads them (and syncs, if you're signed in) every 5 minutes until you stop it |
| `ember remote remove HOST` | reads what is new, then stops. Counted time stays |
| `ember remote release` | on the server: lets go of the computer that reads it |

`ssh HOST` has to work without typing a password (a key, an ssh agent, or a
shared connection that is already open). Ember uses your own `ssh` and its config;
set `EMBER_SSH` to use another program. The server has to be Linux or macOS.

**Working only on the server?** Hooks on the laptop start the automatic syncs, so if
nothing runs there, leave `ember remote watch` open. Time first synced more than
6 hours after it happened shows on your profile but can't be *verified*.

## Why time isn't counted twice

- The server's events go into your laptop's own log, so the
  [credit rules](how-time-is-counted.md) see one timeline. Ten minutes in both
  places at once is ten minutes, in one project or in two.
- A server that is read this way refuses `ember login` and `ember sync`. A server
  that is already signed in can't be added until you run `ember logout` there.
- One computer reads a server at a time. A second one is refused.
- If you release a server and sign in on it later, it leaves out the entries your
  laptop already read.

**Time filed under the wrong project?** Run `ember move` on the laptop. It covers
the server's time too. A server that is read this way refuses `ember move`, and moves
in its log are not read.

## What keeps it honest

- The server's log is hash-chained too. Each read has to continue from the exact
  entry the last one ended on. If the log was edited or replaced, nothing is read.
- Events keep their real times, so they can be older than the entry before them
  in your laptop's log. They carry `@ssh` after the tool's name
  (`claude-code@ssh`), which the receipt page shows to the reviewer.
- A clock that is off by up to 10 minutes is corrected for. More than that is refused.
- Pausing Ember on the laptop, or excluding a project, covers the server's events too.
- Every other rule and hold applies as usual.

## Privacy

The laptop reads counts and times, the same events Ember logs everywhere: no
prompts, code or file names. The host name stays in `~/.ember/remotes.json` on
your laptop. Servers it noticed, or that you said no to, stay in `~/.ember/ssh_hosts.json`.
They are not in the log, a sync or a receipt. Your Ember token never goes to the
server. The server keeps a hash that stands for your laptop, not its name.
