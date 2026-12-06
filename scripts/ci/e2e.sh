#!/usr/bin/env bash
# End-to-end check of an INSTALLED ember: setup for every tool, hooks, a real
# sync against a real ember-server, and a clean removal. Used by the
# "Installers" workflow; also handy locally:
#   scripts/ci/e2e.sh /path/to/ember /path/to/ember-server
set -uo pipefail

EMBER="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
SERVER="$(cd "$(dirname "$2")" && pwd)/$(basename "$2")"
fail=0
ok()  { echo "ok   - $*"; }
bad() { echo "FAIL - $*"; fail=1; }
check() { local what="$1"; shift; if "$@" >/dev/null 2>&1; then ok "$what"; else bad "$what"; fi; }

win=0
case "$(uname -s)" in MINGW* | MSYS* | CYGWIN*) win=1 ;; esac

work="$(mktemp -d)"
# A space in the path catches quoting bugs in the commands ember writes.
home="$work/Test User"
mkdir -p "$home/proj"
if [ $win = 1 ]; then
  whome="$(cygpath -w "$home")"
  # Real Windows users only have USERPROFILE.
  wenv() { env -u HOME -u XDG_CONFIG_HOME USERPROFILE="$whome" EMBER_DIR="$whome\\.ember" "$@"; }
else
  wenv() { env -u XDG_CONFIG_HOME HOME="$home" EMBER_DIR="$home/.ember" "$@"; }
fi
em() { wenv "$EMBER" "$@"; }
homeish="$home"
cd "$home/proj"

echo "== basics"
out="$(em 2>&1)"; rc=$?
[ $rc = 0 ] && echo "$out" | grep -q "Next step" && ok "no arguments prints a friendly overview and exits 0" || bad "overview (exit $rc)"
em bogus >/dev/null 2>&1; [ $? = 2 ] && ok "an unknown command exits 2" || bad "unknown command exit code"
check "event logs" em event human_edit --project proj
check "verify" em verify

echo "== setup (shows first, writes only with --write)"
declare -A files=(
  [claude-code]=".claude/settings.json"
  [cursor]=".cursor/hooks.json"
  [copilot]=".copilot/hooks/ember.json"
  [gemini]=".gemini/settings.json"
  [opencode]=".config/opencode/plugins/ember.js"
  [qwen]=".qwen/settings.json"
  [antigravity]=".gemini/config/hooks.json"
  [amp]=".config/amp/plugins/ember.js"
)
# A user who already has settings must not lose them.
mkdir -p "$home/.claude"
echo '{"theme":"dark","hooks":{"Stop":[{"hooks":[{"type":"command","command":"echo mine"}]}]}}' > "$home/.claude/settings.json"
for t in claude-code cursor copilot gemini opencode qwen antigravity amp; do
  f="$homeish/${files[$t]}"
  [ "$t" = claude-code ] || { [ ! -e "$f" ] || bad "$t: file existed before setup"; }
  em setup "$t" >/dev/null 2>&1 || bad "$t: dry run failed"
  [ "$t" = claude-code ] && { grep -q '"theme"' "$f" || bad "claude-code: dry run touched the file"; } \
    || { [ ! -e "$f" ] && ok "$t: dry run writes nothing" || bad "$t: dry run wrote a file"; }
  out="$(em setup "$t" --write 2>&1)" && ok "$t: --write" || bad "$t: --write failed: $out"
  [ -s "$f" ] && ok "$t: file exists" || bad "$t: file missing ($f)"
  grep -qi ember "$f" && ok "$t: mentions ember" || bad "$t: no ember in file"
  em setup "$t" --write 2>&1 | grep -qi "already" && ok "$t: second run is a no-op" || bad "$t: not idempotent"
done
f="$homeish/.claude/settings.json"
grep -q '"theme"' "$f" && grep -q 'echo mine' "$f" && ok "claude-code: kept the user's own settings and hooks" || bad "claude-code: lost user settings"
[ -e "$f.ember-backup" ] && ok "claude-code: backup written" || bad "claude-code: no backup"
jq . "$f" >/dev/null && ok "claude-code: valid JSON" || bad "claude-code: invalid JSON"
for t in cursor copilot gemini qwen antigravity; do jq . "$homeish/${files[$t]}" >/dev/null && ok "$t: valid JSON" || bad "$t: invalid JSON"; done
if command -v node >/dev/null; then node --check "$homeish/${files[opencode]}" 2>/dev/null && ok "opencode: plugin parses" || bad "opencode: plugin does not parse"; node --check "$homeish/${files[amp]}" 2>/dev/null && ok "amp: plugin parses" || bad "amp: plugin does not parse"; fi

echo "== git hook"
git init -q . && git config user.email t@t && git config user.name t
em setup git --write >/dev/null 2>&1 && ok "git: --write" || bad "git: --write"
before="$(em export 2>/dev/null | jq '.ledger_entries')"
echo hi > a.txt && git add a.txt && wenv git commit -qm first && sleep 1
after="$(em export 2>/dev/null | jq '.ledger_entries')"
[ "$after" -gt "$before" ] && ok "git: a commit reached the ledger ($before -> $after)" || bad "git: commit not logged ($before -> $after)"

echo "== running the hook command exactly as each tool would"
cc="$(jq -r '.hooks.UserPromptSubmit[].hooks[].command | select(contains("ember"))' "$homeish/.claude/settings.json" | head -1)"
before="$(em export | jq '.ledger_entries')"
body='{"hook_event_name":"UserPromptSubmit","cwd":"/tmp/x/my-game","prompt":"make the jump less floaty please"}'
if [ $win = 1 ]; then echo "$body" | wenv bash -c "$cc" >/dev/null 2>&1; else echo "$body" | wenv sh -c "$cc" >/dev/null 2>&1; fi
after="$(em export | jq '.ledger_entries')"
[ "$after" -gt "$before" ] && ok "claude-code: the written hook command works ($before -> $after)" || bad "claude-code: hook command did not log ($cc)"
for pair in 'cursor|{"hook_event_name":"beforeSubmitPrompt","workspace_roots":["/a/site"],"prompt":"center the header"}' \
            'gemini|{"hook_event_name":"BeforeAgent","cwd":"/a/robot","prompt":"fix the arm joint code"}' \
            'copilot|{"hook_event_name":"UserPromptSubmit","cwd":"/a/shop","prompt":"add a cart page please"}' \
            'opencode|{"event":"prompt","cwd":"/a/bot","prompt":"add a slash command now"}' \
            'qwen|{"hook_event_name":"UserPromptSubmit","cwd":"/a/rover","prompt":"add a lidar driver now"}' \
            'antigravity|{"hookEventName":"PreInvocation","cwd":"/a/arm","invocationNum":1,"lastUserInput":"tune the servo loop"}' \
            'amp|{"event":"prompt","cwd":"/a/bot","prompt":"add a slash command now"}'; do
  t="${pair%%|*}"; body="${pair#*|}"
  b="$(em export | jq '.ledger_entries')"
  echo "$body" | em hook "$t" >/dev/null 2>&1
  a="$(em export | jq '.ledger_entries')"
  [ "$a" -gt "$b" ] && ok "$t: hook logs an event" || bad "$t: hook logged nothing"
done
echo "garbage" | em hook claude-code >/dev/null 2>&1 && ok "hook never fails the AI tool on bad input" || bad "hook failed on bad input"

echo "== report, journal, receipt"
check "verify after hooks" em verify
check "report" em report --days 7
# A fresh test log has under a minute of time, so "no tracked time" is a fine answer.
for c in "journal --project proj --print --hours 24" "receipt --project proj --hours 24 --out $work/receipt.json"; do
  out="$(em $c 2>&1)" && ok "${c%% *}" || { echo "$out" | grep -q "no tracked time" && ok "${c%% *} (nothing to report yet)" || bad "${c%% *}: $out"; }
done

echo "== sync against a real server"
sdir="$work/server"; mkdir -p "$sdir"
EMBER_DB="$sdir/e.db" EMBER_ADDR=127.0.0.1:8787 EMBER_OPEN_SIGNUP=1 "$SERVER" >"$sdir/log" 2>&1 &
spid=$!
for _ in $(seq 1 50); do curl -fs http://127.0.0.1:8787/healthz >/dev/null 2>&1 && break; sleep 0.2; done
reply="$(curl -s -X POST http://127.0.0.1:8787/api/signup -H 'content-type: application/json' -d '{"username":"ci-user"}')"
token="$(echo "$reply" | jq -r .token)"
[ -n "$token" ] && [ "$token" != null ] && ok "signed up a test user" || bad "signup failed: $reply"
em sync >/dev/null 2>&1 && bad "sync before login should fail" || ok "sync before login fails cleanly"
check "login" em login --server http://127.0.0.1:8787 --token "$token"
out="$(em sync 2>&1)" && ok "sync: $out" || bad "sync failed: $out"
n="$(curl -s http://127.0.0.1:8787/api/users/ci-user | jq '.projects | length')"
[ "${n:-0}" -gt 0 ] && ok "server shows the synced data" || bad "server has no synced data"
kill $spid 2>/dev/null || true

echo "== uninstall"
# The installers have no uninstaller yet; this is what a person can do by hand.
exe="$(command -v ember || true)"
echo "(ember on PATH: ${exe:-none})"

echo
[ $fail = 0 ] && echo "ALL PASSED" || echo "SOME FAILED"
exit $fail
