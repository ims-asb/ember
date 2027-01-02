# SPDX-License-Identifier: AGPL-3.0-only
# Tells Ember when you run your own program or tests in a terminal, and whether it worked.
# For bash and zsh: put `. /path/to/hook.sh` in ~/.bashrc or ~/.zshrc.
#
# The command itself is never written down: only "test", "run", "build" or "flash", when,
# how long it took and whether it failed. It works where Ember can't see the keyboard
# (over SSH, on some Linux desktops).

_ember_kind() {
  # `cd game && npm test` is a test: look at each part until one fits.
  _ember_what=
  while IFS= read -r _ember_part; do
    _ember_one "$_ember_part"
    [ -n "$_ember_what" ] && return
  done <<EOF
$(printf '%s\n' "$1" | awk 'NR == 1 {
    n = split(substr($0, 1, 500), part, /&&|;|[|]/)
    for (i = 1; i <= n; i++) {
      p = part[i]
      while (sub(/^ *(sudo|time|env|then|do|if|while true|[A-Za-z_]+=[^ ]*)  */, "", p)) {}
      gsub(/^ +| +$/, "", p)
      if (p != "") print p
    }
  }')
EOF
}

_ember_one() {
  case "$1" in
    *--help* | *--version* | *" -h") return ;;
    pytest* | "python -m pytest"* | "python3 -m pytest"* | "uv run pytest"* | "cargo test"* | "cargo nextest"* | "go test"* | \
    "npm test"* | "npm run test"* | "npm t" | "pnpm test"* | "yarn test"* | "bun test"* | "deno test"* | "npx vitest"* | "npx jest"* | \
    "npx playwright test"* | "make test"* | "make check"* | "node --test"* | "mvn test"* | "gradle test"* | "./gradlew test"* | rspec* | \
    "bundle exec rspec"* | "zig test"* | "zig build test"* | "swift test"* | "dotnet test"* | phpunit* | ctest* | "mix test"*) _ember_what=test ;;
    "pio run"*upload* | "platformio run"*upload* | "arduino-cli upload"* | esptool* | avrdude* | "west flash"* | "idf.py"*flash* | \
    "make flash"* | "make upload"* | "qmk flash"* | picotool\ load* | "probe-rs run"* | "cargo embed"*) _ember_what=flash ;;
    "cargo build"* | "cargo check"* | "npm run build"* | "pnpm build"* | "yarn build"* | "go build"* | make | "make "* | cmake* | gcc* | g++* | \
    clang* | tsc* | "npx tsc"* | "zig build"* | "swift build"* | "dotnet build"* | "pio run"* | "arduino-cli compile"* | "gradle build"* | \
    "./gradlew"*) _ember_what=build ;;
    "python "*.py* | "python3 "*.py* | "uv run "* | "node "*.js* | "node "*.mjs* | "node ." | "npx tsx "* | "deno run"* | "bun "*.ts* | "bun run"* | \
    "npm start"* | "npm run dev"* | "npm run start"* | "pnpm dev"* | "pnpm start"* | "yarn dev"* | "yarn start"* | "cargo run"* | "go run"* | \
    "flask run"* | "uvicorn "* | "love "* | "godot "* | "ruby "*.rb* | "java "* | "lua "* | "php "*.php* | "zig run"* | "dotnet run"* | \
    "swift run"* | "streamlit run"* | ./*) _ember_what=run ;;
  esac
}

_ember_before() {
  [ -n "${_ember_busy-}" ] && return
  _ember_busy=1 _ember_from= _ember_kind "$1"
  [ -n "$_ember_what" ] || return 0
  _ember_from=${EPOCHSECONDS:-$(date +%s)}
  # You are here now, so it is logged now. How it ended is added to the notes below.
  (ember event test_run --tool cli >/dev/null 2>&1 &)
}

_ember_after() {
  _ember_code=$?
  _ember_busy=
  [ -n "${_ember_from-}" ] || return $_ember_code
  _ember_now=${EPOCHSECONDS:-$(date +%s)}
  _ember_root=$(git rev-parse --show-toplevel 2>/dev/null) || _ember_root=$PWD
  # Ctrl+C (130) is how you end a server, not a failure.
  printf '{"ts":%s,"project":"%s","what":"%s","secs":%s,"ok":%s}\n' "$_ember_from" \
    "$(basename "$_ember_root" | tr -d '"\\')" "$_ember_what" "$((_ember_now - _ember_from))" \
    "$([ $_ember_code = 0 ] || [ $_ember_code = 130 ] && echo true || echo false)" >>"${EMBER_TRIES:-$HOME/.ember/tries.jsonl}"
  _ember_from=
  return $_ember_code
}

# Only a terminal with you in it. VS Code, Cursor and the like also run their AI's commands in
# one (they say `vscode`), and nothing there tells those from yours.
case "$-${CLAUDECODE-}${TERM_PROGRAM-}" in
  *vscode*) ;;
  *i*)
    if [ -t 0 ] && [ -z "${CLAUDECODE-}" ] && [ -z "${CODEX_SANDBOX-}" ] && [ -z "${GEMINI_CLI-}" ]; then
      if [ -n "${ZSH_VERSION-}" ]; then
        setopt interactivecomments 2>/dev/null
        autoload -Uz add-zsh-hook
        _ember_zsh_before() { emulate -L sh; _ember_before "$1"; }
        add-zsh-hook preexec _ember_zsh_before
        add-zsh-hook precmd _ember_after
      elif [ -n "${BASH_VERSION-}" ]; then
        # The whole line from the history, once for each prompt: a loop is one thing you typed.
        _ember_bash_before() {
          [ -n "${COMP_LINE-}" ] || [ -n "${_ember_ready-}" ] || return 0
          [ -n "${_ember_ready-}" ] && { _ember_ready=; _ember_before "$(HISTTIMEFORMAT= history 1 | sed -E 's/^ *[0-9]+\*? *//')"; }
          return 0
        }
        _ember_arm() { _ember_ready=1; }
        trap '_ember_bash_before' DEBUG
        PROMPT_COMMAND="_ember_after;${PROMPT_COMMAND:+$PROMPT_COMMAND;}_ember_arm"
      fi
    fi ;;
esac
