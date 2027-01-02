# Hosting Ember on Hack Club Nest

Ember can run on [Hack Club Nest](https://hackclub.app) or on Fly.io. This page is
Nest. (Fly: see `fly.toml` and [api.md](api.md).) On Nest your data sits on a
server in Helsinki, Finland.

Nest gives you a Linux container: you are `root`, there are 2 cores, 2 GB of memory
and 16 GB of disk. Nest's web proxy (Caddy) takes visitors from
`https://USERNAME.hackclub.app` and passes them to a port in your container. Ember
listens on port 8787.

Run everything below as `root` inside your container. Run one copy of Ember only:
the data is a single SQLite file.

## Fast path

As `root` in your container, one command does steps 1 to 5 (it needs a few minutes to compile):

```
curl -fsSL https://raw.githubusercontent.com/ims-asb/ember/main/deploy/nest/setup.sh | bash -s -- https://USERNAME.hackclub.app
```

Then do steps 6, 7 and 9. The long version follows.

## 1. Install the tools

```
apt update
apt install -y build-essential git curl ca-certificates sqlite3
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
. "$HOME/.cargo/env"
```

## 2. Build

```
git clone https://github.com/ims-asb/ember
cd ember
cargo build --profile server --locked -p ember-server
```

This takes a few minutes. If it is killed for lack of memory, run it again with
`CARGO_BUILD_JOBS=1` in front.

## 3. Make the user and the data folder

The server runs as its own user, `ember`, not as root.

```
useradd --system --home-dir /var/lib/ember --shell /usr/sbin/nologin ember
install -d -o ember -g ember -m 750 /var/lib/ember /var/lib/ember/backups
install -m 755 target/server/ember-server /usr/local/bin/ember-server
```

## 4. Fill in the settings

```
install -d -m 755 /etc/ember
install -m 600 deploy/nest/ember.env.example /etc/ember/ember.env
nano /etc/ember/ember.env
```

Set `EMBER_PUBLIC_URL` to `https://USERNAME.hackclub.app` (your Nest username).
Leave `EMBER_HC_CLIENT_ID`, `EMBER_HC_CLIENT_SECRET` and `EMBER_TRUSTED_PROXY` empty
for now; steps 7 and 9 fill them in. Never add `EMBER_OPEN_SIGNUP`: it lets anyone
make accounts.

## 5. Start it

```
cp deploy/nest/ember.service deploy/nest/ember-backup.service deploy/nest/ember-backup.timer /etc/systemd/system/
systemctl daemon-reload
systemctl enable --now ember.service ember-backup.timer
```

`systemctl status ember` should say `active (running)`. The server's messages are in
`journalctl -u ember`.

## 6. Point your address at it

In the Nest dashboard, open the **Domains** tab. Add your domain
(`USERNAME.hackclub.app`, or your own) and set the port to **8787**.

## 7. Hack Club sign-in

Register an app at [auth.hackclub.com/developer/apps](https://auth.hackclub.com/developer/apps)
with the redirect URI `<EMBER_PUBLIC_URL>/auth/callback`, for example
`https://USERNAME.hackclub.app/auth/callback`. Copy the client id and secret into
`/etc/ember/ember.env`, then:

```
systemctl restart ember
```

## 8. Check it

```
curl https://USERNAME.hackclub.app/healthz
```

It answers `ok`. Then open the address in a browser and sign in.

## 9. Tell Ember about Nest's proxy

Ember limits how often one visitor can ask for things. Behind Nest's proxy every
visitor seems to come from the proxy, so until you do this step they all share one
allowance.

1. Load your site once from a browser or with the `curl` above.
2. Run `journalctl -u ember | grep EMBER_TRUSTED_PROXY`. The server prints the
   address the requests arrived from, for example
   `If 10.0.0.2 is your reverse proxy, set EMBER_TRUSTED_PROXY=10.0.0.2`.
3. Put that address in `/etc/ember/ember.env` as `EMBER_TRUSTED_PROXY=10.0.0.2`.
   Use only the proxy's own address, not a wide range: a visitor must not be able
   to pick their own address.
4. `systemctl restart ember`. The start-up line in `journalctl -u ember` now says
   `X-Forwarded-For from trusted proxies`.

## Before a program starts

- Do step 9. Without it a whole program shares one person's rate limit.
- Set up the outside uptime monitor ([When something is wrong](#when-something-is-wrong)).
- Copy a backup to another computer now and then ([Backups](#backups)).
- Disk: a receipt takes about 30 KB of database for each hour of work in it, so 1,000
  people with 50 hours each is about 1.5 GB. Backups are full copies; the oldest go
  early when the disk gets short, and the newest two always stay.

## The website (optional)

`web/` can run beside the server, on its own address and port, without touching
the server. As `root`, with the address you want for it:

```
curl -fsSL https://raw.githubusercontent.com/ims-asb/ember/main/deploy/nest/website.sh | bash -s -- https://ember-site.USERNAME.hackclub.app
```

Then add that address in the **Domains** tab with port **8788**. Run the command
again to publish the newest `web/`. To remove it:
`systemctl disable --now ember-site` and delete the domain.

## Update

Run the fast path command again. It backs up the database, keeps the old server as
`/usr/local/bin/ember-server.previous`, restarts and checks `/healthz`.

To go back to the server from before the update (the database stays as it is):

```
install -m 755 /usr/local/bin/ember-server.previous /usr/local/bin/ember-server
systemctl restart ember
```

Check that backups still work after going back: `systemctl start ember-backup`. A server
from before `backup --into` can't run them, so don't stay on it for long.

By hand instead (take a backup first, see below):

```
cd ember
git pull
cargo build --profile server --locked -p ember-server
install -m 755 target/server/ember-server /usr/local/bin/ember-server
systemctl restart ember
```

## Backups

`ember-backup.timer` runs every 6 hours. Each time it writes a copy of the database to
`/var/lib/ember/backups/` (`ember-YYYY-MM-DD-HHMMSS.db`, times in UTC), checks it, and
tidies: it keeps everything from the last two days, then one a day, and nothing older
than 14 days. When the disk is nearly full it deletes the oldest ones first, so that
the server keeps `EMBER_MIN_FREE_MB` to take uploads in, but never the newest two. Ember's database is in WAL mode, so never copy the live file
with `cp`: you would get a broken copy.

Check it:

```
systemctl list-timers ember-backup.timer
systemctl start ember-backup.service   # make one now
ls -l /var/lib/ember/backups
```

To take one by hand (safe while the server runs, refuses to overwrite a file, and checks the copy):

```
sudo -u ember env EMBER_DB=/var/lib/ember/ember.db ember-server backup /var/lib/ember/backups/ember-manual.db
```

A backup holds every account, so keep the folder private.

These copies are on the same disk as the database. They help against a bad update or a
mistake, not against losing the whole container. For that, now and then copy the newest
one to your own computer, and keep it as private as the server:

```
ssh USERNAME@hackclub.app 'cat "$(ls -t /var/lib/ember/backups/ember-*.db | head -1)"' > ember-backup.db
```

The settings in `/etc/ember/ember.env` (the Hack Club client secret among them) are not
in a backup. Keep a copy of that file too. To bring a lost server back: run the fast
path, put `ember.env` back, upload the backup and restore it (below).

## Updates without logging in

Turn it on once, on the server:

```
curl -fsSL https://raw.githubusercontent.com/ims-asb/ember/main/deploy/nest/setup.sh | EMBER_AUTO_UPDATE=1 bash -s -- https://YOUR-PUBLIC-ADDRESS
```

Every 10 minutes the server reads `deploy/nest/live` on main. When that names a
newer commit, it runs `setup.sh` for it: a backup, a build, a restart and a
health check. If the new server doesn't answer, the one before it is put back and
that commit isn't tried again. `GET /version` shows what is running, and
`journalctl -u ember-update` shows what happened. Turn it off with
`systemctl disable --now ember-update.timer`.

Whoever can change main on the repository it follows can then change what your
server runs. Only turn it on if you trust that.

## Restore a backup

```
bash /opt/ember/deploy/nest/restore.sh          # lists the backups
bash /opt/ember/deploy/nest/restore.sh FILE     # restores that one
```

It checks the backup, stops the server for a few seconds, puts the backup in place and
starts the server again. If the backup is bad, nothing changes. The replaced database
stays in `/var/lib/ember/` as `ember.db.replaced-<time>`: delete it once all is well.

If the replaced database can still be read, only tracked time (daily totals, blocks,
editor time) goes back to how it was. What people did since the backup is kept: new and
deleted accounts, revoked tokens, privacy choices, receipts, approvals, programs. To get
everything exactly as in the backup, for example because accounts were wiped by mistake, add
`--exact`. The command says which of the two it did.

Time synced since the backup comes back by itself if the backup is at most two days
old: every sync sends the last days again. For an older one, ask people to run
`ember sync --days 14`. When nothing could be kept, accounts made since the backup have
to sign in again, and receipts and approvals from after it are gone.

To practise without touching the server, restore to a scratch path:

```
EMBER_DB=/tmp/practice.db ember-server restore /var/lib/ember/backups/FILE && rm /tmp/practice.db
```

## When something is wrong

Ember starts by itself after a crash (5 seconds later) and after the container reboots.

`/healthz` answers `ok` when the server can read its database. `/healthz/full` also
looks at the disk and the backups, and answers 503 when one of them needs you:

| It says | Do |
| --- | --- |
| no answer | `systemctl status ember`, then `journalctl -u ember -n 50` |
| `"database":"not answering"` | `systemctl restart ember` |
| `"disk":"low"` | Uploads are refused until there is room (people's time is safe on their computers). See what is big: `du -xh / \| sort -h \| tail -20`. `rm -rf /opt/ember/target` is always safe |
| `"backup":"old"` or `"none"` | `systemctl start ember-backup`, then `journalctl -u ember-backup -n 20` |

To be told when that happens, point an outside uptime monitor (many are free) at
`https://<your address>/healthz/full` and let it email you when the answer isn't 200.
Something on the server itself can't tell you the server is gone.

`.github/workflows/uptime.yml` is only a second look: it asks for the same page and opens a
GitHub issue when it fails for three minutes. It is set to every 15 minutes, but GitHub
starts scheduled jobs late, by hours in this repository, or skips them, so don't rely on it alone.

## Limits on what people can store

One account can store about 100 MB a day in receipts, heartbeats and
new synced rows (sending the same days again costs nothing). When less than
`EMBER_MIN_FREE_MB` (500) is free, all uploads get a 507 until there is room; pages, sign-in
and account deletion keep working.

Timelapse links (`ember kindle share`) are off until you set `EMBER_TIMELAPSE_MB`, the
space all shared videos may use together; `2000` is plenty on Nest's 16 GB disk. Each is at
most 50 MB, 5 per account, and deleted after at most 30 days. They live in `timelapses/`
next to the database and are left out of backups. People can show anything in a video, so
have someone who can answer a report before you turn it on
([how to remove one](api.md#moderation-for-whoever-runs-the-server)).
If a proxy in front limits request sizes, allow 50 MB for `/api/timelapses`.

## Look after accounts

The `users` commands need the database path and the right user:

```
runuser -u ember -- env EMBER_DB=/var/lib/ember/ember.db ember-server users list
```

The other `users` commands (`suspend`, `unsuspend`, `rename`, `log`) are in
[api.md](api.md#moderation-for-whoever-runs-the-server). Run them the same way.
