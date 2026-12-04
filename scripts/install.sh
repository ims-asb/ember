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
    curl -fsSL "$1" -o "$2"
  elif command -v wget >/dev/null 2>&1; then
    wget -qO "$2" "$1"
  else
    echo "ember: needs curl or wget" >&2
    exit 1
  fi
}

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

echo "Downloading $name..."
fetch "$base/$name" "$tmp/ember"

# Check the download against the published checksums when we can.
if fetch "$base/SHA256SUMS" "$tmp/SHA256SUMS" 2>/dev/null; then
  want="$(grep " $name\$" "$tmp/SHA256SUMS" | cut -d' ' -f1)"
  if command -v sha256sum >/dev/null 2>&1; then
    got="$(sha256sum "$tmp/ember" | cut -d' ' -f1)"
  elif command -v shasum >/dev/null 2>&1; then
    got="$(shasum -a 256 "$tmp/ember" | cut -d' ' -f1)"
  else
    echo "ember: no sha256sum or shasum here, so the download was not checked" >&2
    got="$want"
  fi
  if [ -n "$want" ] && [ "$want" != "$got" ]; then
    echo "ember: checksum mismatch for $name; not installing" >&2
    exit 1
  fi
fi

mkdir -p "$dir"
chmod +x "$tmp/ember"
mv "$tmp/ember" "$dir/ember"
echo "Installed $dir/ember"

case ":$PATH:" in
  *":$dir:"*) ;;
  *) echo "Add $dir to your PATH to run \`ember\` from anywhere." ;;
esac

cat <<'NEXT'

Next, connect your AI tools (each shows the change first; add --write to apply):
  ember setup claude-code
  ember setup cursor
  ember setup git        (run inside each project)
NEXT
