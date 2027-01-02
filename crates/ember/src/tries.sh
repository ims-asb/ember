# SPDX-License-Identifier: AGPL-3.0-only
# Copyright (C) Ember contributors. See LICENSE.
#
# Ember's terminal tries, for bash and zsh. `ember setup terminal --write` puts
# this file here and one line in your ~/.bashrc or ~/.zshrc.
# `ember setup terminal --remove --write` takes both out again.
#
# When you run your program, its tests, a build or a board flash, it tells
# `ember` which of the four it was, how long it took and its exit code. The
# command itself never leaves this shell. None of it is time in Ember.

# Sets _ember_what to test, run, build or flash, or to nothing. $1 is one command.
_ember_kind() {
  _ember_what=
  case "$1" in
    '' | *--help* | *--version* | *' -h' | *' -version') return 0 ;;
  esac
  _ember_c=$1
  # What can stand in front of it: `sudo`, `A=1`, `uv run`.
  while :; do
    case "$_ember_c" in
      ' '*) _ember_c=${_ember_c# } ;;
      'sudo '* | 'env '* | 'time '* | 'command '* | 'exec '* | 'npx '* | 'bunx '*) _ember_c=${_ember_c#* } ;;
      'uv run '* | 'poetry run '* | 'pipenv run '* | 'pnpm exec '* | 'bundle exec '*) _ember_c=${_ember_c#* } _ember_c=${_ember_c#* } ;;
      [A-Za-z_]*=*)
        case "${_ember_c%% *}" in
          "$_ember_c") return 0 ;;
          *=*) _ember_c=${_ember_c#* } ;;
          *) break ;;
        esac
        ;;
      *) break ;;
    esac
  done
  # `.venv/bin/pytest -x` is `pytest -x`.
  _ember_w=${_ember_c%% *}
  _ember_b=${_ember_w##*/}${_ember_c#"$_ember_w"}
  case "$_ember_b" in
    pytest | 'pytest '* | 'python'*' -m pytest'* | 'python'*' -m unittest'* | 'python'*'manage.py test'* | tox | 'tox '* | \
    'cargo test'* | 'cargo nextest'* | 'go test'* | 'npm test'* | 'npm run test'* | 'npm t' | 'pnpm test'* | 'pnpm run test'* | \
    'yarn test'* | 'bun test'* | 'bun run test'* | 'deno test'* | vitest | 'vitest '* | jest | 'jest '* | 'playwright test'* | \
    'make test'* | 'make check'* | 'node --test'* | 'mvn test'* | 'gradle test'* | 'gradlew test'* | rspec | 'rspec '* | \
    'rails test'* | 'rake test'* | 'zig test'* | 'zig build test'* | 'swift test'* | 'dotnet test'* | phpunit | 'phpunit '* | \
    ctest | 'ctest '* | 'mix test'* | 'flutter test'* | 'pio test'*) _ember_what=test ;;
    'pio run'*upload* | 'platformio run'*upload* | 'arduino-cli upload'* | 'arduino-cli compile'*' -u'* | 'arduino-cli compile'*--upload* | \
    'esptool'*write_flash* | 'esptool'*write-flash* | 'avrdude '* | 'west flash'* | 'idf.py'*flash* | 'make flash'* | 'make upload'* | \
    'qmk flash'* | 'picotool load'* | 'probe-rs run'* | 'probe-rs download'* | 'cargo embed'* | 'cargo flash'* | 'espflash flash'* | \
    'dfu-util '*' -D'*) _ember_what=flash ;;
    'make clean'* | 'make install'* | 'gradlew clean' | 'gradlew tasks'* | configure | 'configure '*) ;;
    'gradlew run'* | 'gradle run'*) _ember_what=run ;;
    'cargo build'* | 'cargo check'* | 'npm run build'* | 'pnpm build'* | 'pnpm run build'* | 'yarn build'* | 'bun run build'* | \
    'go build'* | make | 'make '* | 'cmake --build'* | 'gcc '* | 'g++ '* | 'cc '* | 'clang '* | 'clang++ '* | tsc | 'tsc '* | \
    'zig build'* | 'swift build'* | 'dotnet build'* | 'pio run'* | 'platformio run'* | 'arduino-cli compile'* | 'idf.py build'* | \
    'west build'* | 'mvn compile'* | 'mvn package'* | 'gradle build'* | 'gradlew'* | 'javac '* | 'rustc '*) _ember_what=build ;;
    'python'*' '*.py* | 'py '*.py* | 'node '*.js* | 'node '*.mjs* | 'node '*.ts* | 'node .' | 'tsx '* | 'ts-node '* | \
    'deno run'* | 'deno task'* | 'bun '*.ts* | 'bun '*.js* | 'bun run'* | 'npm start'* | 'npm run dev'* | 'npm run start'* | \
    'pnpm dev'* | 'pnpm run dev'* | 'pnpm start'* | 'yarn dev'* | 'yarn start'* | 'cargo run'* | 'go run'* | 'flask run'* | \
    'flask '*' run'* | 'uvicorn '* | 'streamlit run'* | 'rails s'* | 'love '* | 'godot '* | 'ruby '*.rb* | 'java '* | 'lua '*.lua* | \
    'php '*.php* | 'zig run'* | 'dotnet run'* | 'swift run'* | 'flutter run'* | 'Rscript '* | 'julia '*.jl*) _ember_what=run ;;
    *)
      case "$_ember_w" in
        ./* | ../* | */*.py | */*.sh) _ember_what=run ;;
      esac
      ;;
  esac
}

# The command _ember_what stands for begins now.
_ember_begin() {
  _ember_from=${SECONDS%.*}
  _ember_dir=$PWD
}

# It ended with exit code $1.
_ember_end() {
  _ember_w=$_ember_what
  _ember_what=
  # Without this file, Ember was taken out while this terminal was open.
  [ -n "$_ember_w" ] && [ -r "$_ember_file" ] || return 0
  (
    builtin cd -- "$_ember_dir" >/dev/null 2>&1 || exit 0
    "$_ember_exe" tries-note "$_ember_w" --secs "$((${SECONDS%.*} - _ember_from))" --code "$1" </dev/null >/dev/null 2>&1 &
  )
  return 0
}

# Only in a terminal with you in it. AI tools say who they are. In an editor's own
# terminal the AI's commands look the same as yours, so Ember stays out of those.
_ember_ok() {
  case $- in
    *i*) ;;
    *) return 1 ;;
  esac
  [ -t 0 ] && [ -t 1 ] || return 1
  [ -z "${CLAUDECODE-}${CODEX_SANDBOX-}${CODEX_SANDBOX_NETWORK_DISABLED-}${GEMINI_CLI-}${CURSOR_AGENT-}${OPENCODE-}${QWEN_CODE-}" ] || return 1
  [ -z "${VSCODE_INJECTION-}${VSCODE_IPC_HOOK_CLI-}${VSCODE_GIT_IPC_HANDLE-}${CURSOR_TRACE_ID-}${ZED_TERM-}" ] || return 1
  case "${TERM_PROGRAM-} ${TERMINAL_EMULATOR-}" in
    vscode* | zed* | *JetBrains*) return 1 ;;
  esac
}

# The parts for one shell are text, so the other one never has to understand them.
if ! _ember_ok; then
  :
elif [ -n "${ZSH_VERSION-}" ]; then
  eval '
    _ember_zsh_before() {
      emulate -L zsh
      _ember_what=
      (( $#3 < 2000 )) || return 0
      # Only the last command of a line: $? is about that one.
      local -a words
      words=(${(z)3})
      [[ $words[-1] == ";" ]] && words[-1]=()
      local i
      for (( i = $#words; i > 0; i-- )); do
        case $words[i] in
          ";" | "&&" | "||" | "|" | "|&" | "&" | "&!" | "&|" | "(" | ")" | "{" | "}" | done | fi | esac | end) break ;;
        esac
      done
      _ember_kind "${(j: :)words[i+1,-1]}"
      [[ -z $_ember_what ]] || _ember_begin
    }
    _ember_zsh_after() {
      local code=$?
      emulate -L zsh
      _ember_end $code
      return $code
    }
    autoload -Uz add-zsh-hook && add-zsh-hook preexec _ember_zsh_before && add-zsh-hook precmd _ember_zsh_after
  '
elif [ -n "${BASH_VERSION-}" ]; then
  eval '
    # Runs before each command of a line. $1 is how the one before it ended. The
    # caller adds $_ behind it, and so $_ stays what it was.
    _ember_bash_before() {
      [ -z "${COMP_LINE-}" ] || return 0
      _ember_n=$((_ember_n + 1))
      if [ "$_ember_n" -gt 50 ]; then
        # A long loop. Looking at each turn would slow it down.
        _ember_what=
        return 0
      fi
      case "${PROMPT_COMMAND[*]-}" in
        # Your line is done and the prompt is next.
        *"$BASH_COMMAND"*)
          [ -z "$_ember_what" ] || _ember_bash_end "$1"
          return 0
          ;;
      esac
      # Something came after it on the line, so $? is no longer about it.
      _ember_kind "$BASH_COMMAND"
      [ -n "$_ember_what" ] || return 0
      _ember_begin
      _ember_job=${!-}
      return 0
    }
    _ember_bash_end() {
      # `command &` is still going.
      [ "$_ember_job" = "${!-}" ] || _ember_what=
      _ember_end "$1"
    }
    # Runs before each prompt. $1 is _ember_n, or the first time the trap that is
    # there already: another tool that uses it keeps it, and Ember stays out.
    _ember_bash_after() {
      local code=$?
      case "$1" in
        off) return "$code" ;;
        "" | *_ember_bash_before*)
          _ember_what= _ember_job=
          if [ -n "${bash_preexec_imported-}${__bp_imported-}" ]; then
            _ember_n=off
            return "$code"
          fi
          trap '\''_ember_bash_before "$?" "$_"'\'' DEBUG
          ;;
        *[!0-9]*)
          _ember_n=off
          return "$code"
          ;;
        *) _ember_bash_end "$code" ;;
      esac
      _ember_n=0
      return "$code"
    }
    unset _ember_n
    _ember_w='\''_ember_bash_after "${_ember_n:-$(trap -p DEBUG)}"'\''
    if [[ "${PROMPT_COMMAND[*]-}" == *_ember_bash_after* ]]; then
      : # ~/.bashrc was read again.
    elif [[ "$(declare -p PROMPT_COMMAND 2>/dev/null)" == "declare -a"* ]]; then
      PROMPT_COMMAND=("$_ember_w" "${PROMPT_COMMAND[@]}")
    else
      PROMPT_COMMAND="$_ember_w${PROMPT_COMMAND:+
$PROMPT_COMMAND}"
    fi
  '
fi
unset -f _ember_ok
