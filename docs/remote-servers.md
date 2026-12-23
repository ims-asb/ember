# AI agents on a server (SSH)

If you run Claude Code, Codex or another AI tool on a server over SSH, Ember on
your laptop can count that time too.

## Set it up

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
your laptop. It is not in the log, a sync or a receipt. Your Ember token never
goes to the server. The server keeps a hash that stands for your laptop, not its
name.
