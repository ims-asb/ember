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
cargo build --release --locked -p ember-server
```

This takes a few minutes. If it is killed for lack of memory, run it again with
`CARGO_BUILD_JOBS=1` in front.

## 3. Make the user and the data folder

The server runs as its own user, `ember`, not as root.

```
useradd --system --home-dir /var/lib/ember --shell /usr/sbin/nologin ember
install -d -o ember -g ember -m 750 /var/lib/ember /var/lib/ember/backups
install -m 755 target/release/ember-server /usr/local/bin/ember-server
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

By hand instead (take a backup first, see below):

```
cd ember
git pull
cargo build --release --locked -p ember-server
install -m 755 target/release/ember-server /usr/local/bin/ember-server
systemctl restart ember
```

## Backups

`ember-backup.timer` copies the database once a day to `/var/lib/ember/backups/`
(`ember-YYYY-MM-DD.db`) and deletes copies older than 14 days. It uses SQLite's own
backup command. Ember's database is in WAL mode, so never copy the live file with
`cp`: you would get a broken copy.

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

## Restore a backup

```
systemctl stop ember
mkdir -p /var/lib/ember/old
mv /var/lib/ember/ember.db* /var/lib/ember/old/
cp /var/lib/ember/backups/ember-YYYY-MM-DD.db /var/lib/ember/ember.db
chown ember:ember /var/lib/ember/ember.db
systemctl start ember
```

Replace `YYYY-MM-DD` with the day you want. The `mv` keeps the broken database in
`/var/lib/ember/old/` in case you need it.

## Look after accounts

The `users` commands need the database path and the right user:

```
runuser -u ember -- env EMBER_DB=/var/lib/ember/ember.db ember-server users list
```

The other `users` commands (`suspend`, `unsuspend`, `rename`, `log`) are in
[api.md](api.md#moderation-for-whoever-runs-the-server). Run them the same way.
