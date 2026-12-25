#!/usr/bin/env bash
# Serves web/ on Hack Club Nest beside the Ember server, on its own port (run as
# root in your container). It doesn't touch the server, its settings or its data.
#   curl -fsSL https://raw.githubusercontent.com/ims-asb/ember/main/deploy/nest/website.sh | bash -s -- SITE_ADDRESS
#   e.g. ... bash -s -- https://ember-site.myname.hackclub.app
# Then point that address at port 8788 in the Nest dashboard's Domains tab.
# Run it again to publish the newest web/. Steps: docs/hosting.md.
set -euo pipefail
URL="${1:?usage: website.sh https://ADDRESS-FOR-THE-WEBSITE}"
PORT="${EMBER_SITE_PORT:-8788}"

have_caddy=1
command -v caddy >/dev/null || have_caddy=0
# </dev/null: this script arrives on stdin, and a package prompt must not eat it.
apt-get update -qq </dev/null
apt-get install -y -qq git python3 curl ca-certificates caddy </dev/null >/dev/null
# A freshly installed Caddy starts its own service on port 80. We don't use it.
[ "$have_caddy" = 1 ] || systemctl disable --now caddy.service >/dev/null 2>&1 || true

# Its own copy of the code, so the server's checkout is left alone.
SRC=/opt/ember-site
if [ -d "$SRC/.git" ]; then git -C "$SRC" pull -q --ff-only; else git clone -q --depth 1 https://github.com/ims-asb/ember "$SRC"; fi

# Build in a scratch copy with this address in the share links and sitemap.
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
cp -r "$SRC/web" "$work/web"
EMBER_SITE_URL="$URL" PYTHONDONTWRITEBYTECODE=1 python3 "$work/web/build/build.py" >/dev/null
rm -rf "$work/web/build"
find "$work/web" -name README.md -delete
chmod -R u=rwX,go=rX "$work/web"
rm -rf /srv/ember-site.new /srv/ember-site.old
cp -r "$work/web" /srv/ember-site.new
[ ! -d /srv/ember-site ] || mv /srv/ember-site /srv/ember-site.old
mv /srv/ember-site.new /srv/ember-site

install -d -m 755 /etc/ember-site
cat > /etc/ember-site/Caddyfile <<CADDY
{
	admin off
	auto_https off
}
:$PORT {
	root * /srv/ember-site
	file_server
	handle_errors {
		# A redirect, so the 404 page's relative links work from any depth.
		@missing expression {http.error.status_code} == 404
		redir @missing /404.html
		respond "{http.error.status_code} {http.error.status_text}" {http.error.status_code}
	}
}
CADDY
# A plain user, like the server's: systemd sandboxing can fail inside a container.
id ember-site >/dev/null 2>&1 || useradd --system --home-dir /var/lib/ember-site --shell /usr/sbin/nologin ember-site
install -d -o ember-site -g ember-site -m 750 /var/lib/ember-site
cat > /etc/systemd/system/ember-site.service <<UNIT
[Unit]
Description=Ember website
After=network-online.target
Wants=network-online.target

[Service]
User=ember-site
Group=ember-site
Environment=XDG_DATA_HOME=/var/lib/ember-site XDG_CONFIG_HOME=/var/lib/ember-site
ExecStart=$(command -v caddy) run --config /etc/ember-site/Caddyfile --adapter caddyfile
Restart=always
RestartSec=5

[Install]
WantedBy=multi-user.target
UNIT
systemctl daemon-reload
systemctl enable -q ember-site.service
systemctl restart ember-site.service

for _ in $(seq 20); do
  if curl -fsS "localhost:$PORT/" 2>/dev/null | grep -q '<title>Ember'; then
    echo "website: ok on port $PORT"
    echo "Next: in the Nest dashboard's Domains tab, add ${URL#https://} with port $PORT."
    exit 0
  fi
  sleep 1
done
echo "The website did not answer. Look at: journalctl -u ember-site -n 50" >&2
exit 1
