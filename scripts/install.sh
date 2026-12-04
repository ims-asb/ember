#!/bin/sh
# Install the Ember agent on macOS or Linux.
#
#   curl -fsSL https://raw.githubusercontent.com/ims-asb/ember/main/scripts/install.sh | sh
#
# Settings (all optional):
#   EMBER_INSTALL_DIR   where to put `ember` (default: ~/.local/bin)
#   EMBER_DOWNLOAD_BASE where release files live (default: the latest GitHub release)
set -eu

base="${EMBER_DOWNLOAD_BASE:-https://github.com/ims-asb/ember/releases/latest/download}"
dir="${EMBER_INSTALL_DIR:-$HOME/.local/bin}"

# https only. Plain http is allowed for this machine alone, so tests can serve
# files locally.
proto='=https'
case "$base" in
  https://*) ;;
  http://127.0.0.1:* | http://127.0.0.1/* | http://localhost:* | http://localhost/*) proto='=http,https' ;;
  *) echo "ember: EMBER_DOWNLOAD_BASE must start with https://" >&2; exit 1 ;;
esac

case "$(uname -s)" in
  Linux) os=linux ;;
  Darwin) os=macos ;;
  *) echo "ember: this script is for macOS and Linux. On Windows, use install.ps1." >&2; exit 1 ;;
esac
case "$(uname -m)" in
  x86_64 | amd64) arch=x86_64 ;;
  arm64 | aarch64) arch=arm64 ;;
  *) echo "ember: no build for $(uname -m) yet. You can build it with: cargo install --git https://github.com/ims-asb/ember ember" >&2; exit 1 ;;
esac
name="ember-$os-$arch"

fetch() {
  if command -v curl >/dev/null 2>&1; then
    curl --proto "$proto" --tlsv1.2 -fsSL "$1" -o "$2"
  elif command -v wget >/dev/null 2>&1; then
    if [ "$proto" = '=https' ]; then wget --https-only -qO "$2" "$1"; else wget -qO "$2" "$1"; fi
  else
    echo "ember: needs curl or wget" >&2
    exit 1
  fi
}

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

echo "Downloading $name..."
fetch "$base/$name" "$tmp/ember"

# The download must match the release's published checksum. A missing
# SHA256SUMS file or a missing line for this build stops the install.
if ! fetch "$base/SHA256SUMS" "$tmp/SHA256SUMS"; then
  echo "ember: could not download SHA256SUMS; not installing" >&2
  exit 1
fi
want="$(grep -E "^[0-9a-fA-F]{64} [ *]$name\$" "$tmp/SHA256SUMS" | cut -d' ' -f1 || true)"
if [ -z "$want" ]; then
  echo "ember: SHA256SUMS has no line for $name; not installing" >&2
  exit 1
fi
if command -v sha256sum >/dev/null 2>&1; then
  got="$(sha256sum "$tmp/ember" | cut -d' ' -f1)"
elif command -v shasum >/dev/null 2>&1; then
  got="$(shasum -a 256 "$tmp/ember" | cut -d' ' -f1)"
else
  echo "ember: needs sha256sum or shasum to check the download" >&2
  exit 1
fi
if [ "$want" != "$got" ]; then
  echo "ember: checksum mismatch for $name; not installing" >&2
  exit 1
fi

mkdir -p "$dir"
chmod +x "$tmp/ember"
mv "$tmp/ember" "$dir/ember"
echo "Installed $dir/ember"

case ":$PATH:" in
  *":$dir:"*) ;;
  *) echo "Add $dir to your PATH to run \`ember\` from anywhere, for example:"
     echo "  export PATH=\"$dir:\$PATH\"   (put that line in ~/.zshrc or ~/.bashrc)" ;;
esac

cat <<'NEXT'

Next step: connect your AI tools. This shows what it would change:
  ember setup all
and this applies it (Codex needs no setup):
  ember setup all --write
Then check that tracking works:
  ember doctor

Later, inside each project:  ember setup git --write
To sign in (optional):       ember login --server URL --browser
NEXT
