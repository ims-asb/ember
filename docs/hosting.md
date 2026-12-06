# Hosting Stoke on Hack Club Nest

Stoke can run on [Hack Club Nest](https://hackclub.app) or on Fly.io. This page is
Nest. (Fly: see `fly.toml` and [api.md](api.md).) On Nest your data sits on a
server in Helsinki, Finland.

Nest gives you a Linux container: you are `root`, there are 2 cores, 2 GB of memory
and 16 GB of disk. Nest's web proxy (Caddy) takes visitors from
`https://USERNAME.hackclub.app` and passes them to a port in your container. Stoke
listens on port 8787.

Run everything below as `root` inside your container. Run one copy of Stoke only:
the data is a single SQLite file.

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
cd stoke
cargo build --release --locked -p stoke-server
```

This takes a few minutes. If it is killed for lack of memory, run it again with
`CARGO_BUILD_JOBS=1` in front.

## 3. Make the user and the data folder

The server runs as its own user, `stoke`, not as root.

```
useradd --system --home-dir /var/lib/stoke --shell /usr/sbin/nologin stoke
install -d -o stoke -g stoke -m 750 /var/lib/stoke /var/lib/stoke/backups
install -m 755 target/release/stoke-server /usr/local/bin/stoke-server
```

## 4. Fill in the settings

```
install -d -m 755 /etc/stoke
install -m 600 deploy/nest/stoke.env.example /etc/stoke/stoke.env
nano /etc/stoke/stoke.env
```

Set `STOKE_PUBLIC_URL` to `https://USERNAME.hackclub.app` (your Nest username).
Leave `STOKE_HC_CLIENT_ID`, `STOKE_HC_CLIENT_SECRET` and `STOKE_TRUSTED_PROXY` empty
for now; steps 7 and 9 fill them in. Never add `STOKE_OPEN_SIGNUP`: it lets anyone
make accounts.

## 5. Start it

```
cp deploy/nest/stoke.service deploy/nest/stoke-backup.service deploy/nest/stoke-backup.timer /etc/systemd/system/
systemctl daemon-reload
systemctl enable --now stoke.service stoke-backup.timer
```

`systemctl status stoke` should say `active (running)`. The server's messages are in
`journalctl -u stoke`.

## 6. Point your address at it

In the Nest dashboard, open the **Domains** tab. Add your domain
(`USERNAME.hackclub.app`, or your own) and set the port to **8787**.

## 7. Hack Club sign-in

Register an app at [auth.hackclub.com/developer/apps](https://auth.hackclub.com/developer/apps)
with the redirect URI `<STOKE_PUBLIC_URL>/auth/callback`, for example
`https://USERNAME.hackclub.app/auth/callback`. Copy the client id and secret into
`/etc/stoke/stoke.env`, then:

```
systemctl restart stoke
```

## 8. Check it

```
curl https://USERNAME.hackclub.app/healthz
```

It answers `ok`. Then open the address in a browser and sign in.

## 9. Tell Stoke about Nest's proxy

Stoke limits how often one visitor can ask for things. Behind Nest's proxy every
visitor seems to come from the proxy, so until you do this step they all share one
allowance.

1. Load your site once from a browser or with the `curl` above.
2. Run `journalctl -u stoke | grep STOKE_TRUSTED_PROXY`. The server prints the
   address the requests arrived from, for example
   `If 10.0.0.2 is your reverse proxy, set STOKE_TRUSTED_PROXY=10.0.0.2`.
3. Put that address in `/etc/stoke/stoke.env` as `STOKE_TRUSTED_PROXY=10.0.0.2`.
   Use only the proxy's own address, not a wide range: a visitor must not be able
   to pick their own address.
4. `systemctl restart stoke`. The start-up line in `journalctl -u stoke` now says
   `X-Forwarded-For from trusted proxies`.

## Update

```
cd stoke
git pull
cargo build --release --locked -p stoke-server
install -m 755 target/release/stoke-server /usr/local/bin/stoke-server
systemctl restart stoke
```

## Backups

`stoke-backup.timer` copies the database once a day to `/var/lib/stoke/backups/`
(`stoke-YYYY-MM-DD.db`) and deletes copies older than 14 days. It uses SQLite's own
backup command. Stoke's database is in WAL mode, so never copy the live file with
`cp`: you would get a broken copy.

Check it:

```
systemctl list-timers stoke-backup.timer
systemctl start stoke-backup.service   # make one now
ls -l /var/lib/stoke/backups
```

A backup holds every account, so keep the folder private.

## Restore a backup

```
systemctl stop stoke
mkdir -p /var/lib/stoke/old
mv /var/lib/stoke/stoke.db* /var/lib/stoke/old/
cp /var/lib/stoke/backups/stoke-YYYY-MM-DD.db /var/lib/stoke/stoke.db
chown stoke:stoke /var/lib/stoke/stoke.db
systemctl start stoke
```

Replace `YYYY-MM-DD` with the day you want. The `mv` keeps the broken database in
`/var/lib/stoke/old/` in case you need it.

## Look after accounts

The `users` commands need the database path and the right user:

```
runuser -u stoke -- env STOKE_DB=/var/lib/stoke/stoke.db stoke-server users list
```

The other `users` commands (`suspend`, `unsuspend`, `rename`, `log`) are in
[api.md](api.md#moderation-for-whoever-runs-the-server). Run them the same way.
