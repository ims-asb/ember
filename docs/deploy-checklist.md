# Deploy checklist

Run this top to bottom for a first deploy or any release. Steps that need an
account or money are marked **(Luke)**. Details are in [hosting.md](hosting.md).

## Before you deploy

- [ ] `main` is green in CI (all three operating systems, installers included).
- [ ] Locally: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked`.
- [ ] Every PR in the release was reviewed and merged. Nothing is left half-done on `main`.
- [ ] `docs/known-limits.md` matches what the release does.

## Server

- [ ] `/etc/ember/ember.env` is mode 600 and has `EMBER_PUBLIC_URL`, `EMBER_DB`, `EMBER_ADDR`.
- [ ] `EMBER_OPEN_SIGNUP` is **not** set.
- [ ] **(Luke)** `EMBER_HC_CLIENT_ID` and `EMBER_HC_CLIENT_SECRET` are set from a Hack Club Auth app whose redirect URI is `<EMBER_PUBLIC_URL>/auth/callback`.
- [ ] `EMBER_TRUSTED_PROXY` is the proxy's own address only (see hosting.md step 9). Start-up log says `X-Forwarded-For from trusted proxies`.
- [ ] **(Luke)** The domain points at the server (Nest Domains tab, port 8787).
- [ ] Redeploy: rerun `deploy/nest/setup.sh` with your public address (hosting.md, Fast path).
      It prints `backup: <file>`, `healthz: ok` and `running: <commit>`.

## Check it works

- [ ] `curl https://<your address>/healthz` answers `ok`.
- [ ] `systemctl status ember` says `active (running)`; `journalctl -u ember` has no errors.
- [ ] The home page, `/leaderboard` and a profile page load, in light and dark.
- [ ] Sign in with Hack Club in a browser, then `ember login --browser` from a terminal.
- [ ] `ember sync` from a test account, then open its receipt page.
- [ ] `systemctl list-timers ember-backup.timer` shows a next run, and `ls -l /var/lib/ember/backups` has a recent file.
- [ ] Restore test, once: `EMBER_DB=/tmp/practice.db ember-server restore <backup>` says how many accounts it holds. Then delete `/tmp/practice.db`.
- [ ] `curl https://<your address>/healthz/full` says `"ok":true`, with `"backup":"ok"`.
- [ ] `df -h /var/lib/ember` shows the space you expect.

## Release

- [ ] **(Luke)** Tag: GitHub "new release", tag `vX.Y.Z`, target `main`. Cloud sessions can't push tags.
- [ ] Release CI attached the CLI binaries and `SHA256SUMS`.
- [ ] Installers work from a clean machine: `scripts/install.sh` (macOS or Linux) and `scripts/install.ps1` (Windows). They fail closed if `SHA256SUMS` is missing; that is on purpose.
- [ ] The install command on the landing page points at the new release.

## If it goes wrong

Put the old server back. The database stays, so nothing people synced is lost:

```
install -m 755 /usr/local/bin/ember-server.previous /usr/local/bin/ember-server
systemctl restart ember
```

Only if the data itself is wrong: restore the `ember-predeploy-*.db` backup
(hosting.md, Restore a backup). Anything synced after that backup is gone until
each computer runs `ember sync` again, and receipts, reviews and approvals made
after it are gone for good.
