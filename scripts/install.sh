#!/bin/sh
# Install the Ember agent on macOS or Linux.
#
#   curl -fsSL https://raw.githubusercontent.com/ims-asb/ember/main/scripts/install.sh | sh
#
# Settings (all optional):
#   EMBER_INSTALL_DIR   where to put `ember` (default: ~/.local/bin)
#   EMBER_DOWNLOAD_BASE where release files live (default: the latest GitHub release)
#   EMBER_NO_PATH_EDIT  set to 1 to leave your shell startup file alone
#   EMBER_NO_SETUP      set to 1 to only install, and run `ember setup` later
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

# `fetch URL FILE bar` draws a progress bar, if there is a terminal to draw on.
fetch() {
  bar=
  if [ "${3:-}" = bar ] && [ -t 2 ]; then bar=1; fi
  if command -v curl >/dev/null 2>&1; then
    if [ -n "$bar" ]; then quiet=--progress-bar; else quiet=-sS; fi
    curl --proto "$proto" --tlsv1.2 -fL "$quiet" "$1" -o "$2"
  elif command -v wget >/dev/null 2>&1; then
    opts=-q
    if [ -n "$bar" ]; then
      # GNU wget needs asking; BusyBox wget draws a bar unless told to be quiet.
      if wget --help 2>&1 | grep -q -- --show-progress; then opts='-q --show-progress'; else opts=; fi
    fi
    if [ "$proto" = '=https' ]; then opts="--https-only $opts"; fi
    # shellcheck disable=SC2086 # several options on purpose
    wget $opts -O "$2" "$1"
  else
    echo "ember: needs curl or wget" >&2
    exit 1
  fi
}

tmp="$(mktemp -d)"
new=
trap 'rm -rf "$tmp"; if [ -n "$new" ]; then rm -f "$new"; fi' EXIT

echo "Downloading $name..."
fetch "$base/$name" "$tmp/ember" bar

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
# The download can be on another disk, where `mv` copies: a full disk or a lost
# connection would leave half a program in place of a working one. So copy it
# next to the old one first, and swap them in one step.
new="$dir/.ember.new.$$"
cp "$tmp/ember" "$new"
chmod +x "$new"
mv -f "$new" "$dir/ember"
new=
echo "Installed $dir/ember"

# What to type to run it in this terminal.
run=ember

# Put ~/.local/bin on the PATH of new terminals (macOS does not have it there).
# Only for the default folder: a folder of your own is yours to set up.
add_to_path() {
  [ "$dir" = "$HOME/.local/bin" ] && [ -z "${EMBER_NO_PATH_EDIT:-}" ] || return 1
  line='export PATH="$HOME/.local/bin:$PATH" # added by Ember'
  case "${SHELL:-}" in
    */zsh) rc="${ZDOTDIR:-$HOME}/.zshrc" ;;
    */bash)
      rc="$HOME/.bashrc"
      # Terminals on macOS read only the first of these that exists.
      if [ "$os" = macos ]; then
        rc="$HOME/.bash_profile"
        for f in "$HOME/.bash_profile" "$HOME/.bash_login" "$HOME/.profile"; do
          if [ -f "$f" ]; then rc="$f"; break; fi
        done
      fi
      ;;
    */fish)
      rc="${XDG_CONFIG_HOME:-$HOME/.config}/fish/conf.d/ember.fish"
      line='set -gx PATH "$HOME/.local/bin" $PATH # added by Ember'
      mkdir -p "${rc%/*}" 2>/dev/null || return 1
      ;;
    *) rc="$HOME/.profile" ;;
  esac
  if ! grep -qsF "$line" "$rc"; then
    { printf '\n%s\n' "$line" >>"$rc"; } 2>/dev/null || return 1
  fi
}

case ":$PATH:" in
  *":$dir:"*) ;;
  *)
    run="\"$dir/ember\""
    if [ "$dir" = "$HOME/.local/bin" ]; then run="~/.local/bin/ember"; fi
    if add_to_path; then
      echo "Added it to your PATH in $rc, so new terminals can just type \`ember\`."
    else
      echo "Add $dir to your PATH to run \`ember\` from anywhere, for example:"
      echo "  export PATH=\"$dir:\$PATH\"   (put that line in ~/.zshrc or ~/.bashrc)"
    fi
    ;;
esac

# Releases up to v0.1.4 have no one-step `ember setup`, so ask the program.
guided=
if "$dir/ember" setup --check >/dev/null 2>&1; then guided=1; fi

# Set up the tools and editors found, and offer to sign in. `ember setup` asks
# before each step, from your terminal (this script itself may be on stdin).
if [ -n "$guided" ] && [ -z "${EMBER_NO_SETUP:-}" ] && (exec </dev/tty) 2>/dev/null; then
  echo
  EMBER_INSTALLER=1 "$dir/ember" setup </dev/tty || echo "Setup didn't finish. To try again: $run setup"
  cat <<NEXT

Ember updates itself about once a day. To stop that: $run update --auto off
NEXT
  # The PATH line added above only reaches terminals opened from now on.
  if [ "$run" != ember ]; then
    cat <<NEXT

This terminal can't find \`ember\` yet. Open a new one, or type $run here:
  $run report
NEXT
  fi
  exit 0
fi

if [ -n "$guided" ]; then
  cat <<NEXT

Next step: set up your AI tools and editors, and sign in if you like:
  $run setup
NEXT
else
  cat <<NEXT

Next step: connect your AI tools (Codex needs no setup):
  $run setup all --write
(leave off --write to see what it would change first)
To sign in (optional):       $run login --browser
NEXT
fi
cat <<NEXT
Then check that tracking works:
  $run doctor

Later, inside each project:  $run setup git --write

Ember updates itself about once a day. To stop that: $run update --auto off
NEXT
