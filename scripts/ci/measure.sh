#!/usr/bin/env bash
# Size and cost of an installed stoke, for judging it on a weak machine.
#   scripts/ci/measure.sh /path/to/stoke [events]
# stoke is not a background service: it runs for a moment when a hook fires, so
# "idle" use is nothing. What matters is how long and how much memory one hook
# run takes, and how that grows as the log grows.
set -uo pipefail
STOKE="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
N="${2:-1500}"
win=0; case "$(uname -s)" in MINGW* | MSYS* | CYGWIN*) win=1 ;; esac
work="$(mktemp -d)"
if [ $win = 1 ]; then
  d="$(cygpath -w "$work")"
  wenv() { env -u HOME USERPROFILE="$d" STOKE_DIR="$d\\.stoke" STOKE_AUTO_SYNC=0 "$@"; }
else
  wenv() { env HOME="$work" STOKE_DIR="$work/.stoke" STOKE_AUTO_SYNC=0 "$@"; }
fi

now_ms() { python3 -c 'import time;print(int(time.time()*1000))' 2>/dev/null || date +%s%3N; }

# peak memory (MB) and wall time (ms) of one run
probe() {
  local label="$1"; shift
  local s e rss="n/a"
  s=$(now_ms)
  case "$(uname -s)" in
    Linux | Darwin)
      # python reports the child's peak memory: KB on Linux, bytes on macOS.
      rss=$(HOME="$work" STOKE_DIR="$work/.stoke" STOKE_AUTO_SYNC=0 python3 -c '
import resource, subprocess, sys
subprocess.run(sys.argv[1:], stdin=open(sys.argv[1+0] and sys.argv[0] and "'"$work"'/in.txt"), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
r = resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss
print("%.1f" % (r / (1048576 if sys.platform == "darwin" else 1024)))' "$@") ;;
    *)
      rss=$(EMB="$STOKE" ARGS="${*:2}" DIR="$d" powershell -NoProfile -Command '
        $env:USERPROFILE=$env:DIR; $env:STOKE_DIR=$env:DIR + "\.stoke"; $env:STOKE_AUTO_SYNC="0"; Remove-Item Env:HOME -ErrorAction SilentlyContinue
        $p = Start-Process -FilePath $env:EMB -ArgumentList $env:ARGS.Split(" ") -NoNewWindow -PassThru -RedirectStandardOutput "$env:DIR\o.txt" -RedirectStandardInput "$env:DIR\in.txt"
        $null = $p.Handle; $max = 0; while (-not $p.HasExited) { try { $p.Refresh(); if ($p.PeakWorkingSet64 -gt $max) { $max = $p.PeakWorkingSet64 } } catch { } }; "{0:N1}" -f ($max/1MB)' 2>/dev/null | tr -d '\r') ;;
  esac
  e=$(now_ms)
  printf '| %-30s | %6d ms | %8s MB |\n' "$label" $((e-s)) "$rss"
}

size=$(wc -c < "$STOKE")
echo "binary size: $((size/1024)) KB ($(awk "BEGIN{printf \"%.1f\", $size/1048576}") MB)"
echo
echo "| run                            | time     | peak memory |"
echo "|--------------------------------|----------|-------------|"
echo '{"hook_event_name":"UserPromptSubmit","cwd":"/a/proj","prompt":"make the jump less floaty please"}' > "$work/in.txt"
probe "hook, empty log" "$STOKE" hook claude-code
probe "report, empty log" "$STOKE" report --days 7

i=0
while [ $i -lt "$N" ]; do wenv "$STOKE" event human_edit --project proj >/dev/null 2>&1; i=$((i+1)); done
echo "(log now has $(wenv "$STOKE" export | grep -o '"ledger_entries": [0-9]*' | grep -o '[0-9]*$') entries, $(( $(wc -c < "$work/.stoke/ledger.jsonl") / 1024 )) KB)"
probe "hook, big log" "$STOKE" hook claude-code
probe "report, big log" "$STOKE" report --days 7
probe "export, big log" "$STOKE" export
probe "verify, big log" "$STOKE" verify
echo
echo "idle: stoke has no background process; between hooks it uses 0% CPU and 0 MB."
