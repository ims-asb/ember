#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Run real AI tools against a fake model and check that Ember records them.

    python3 scripts/real-tools/run.py --ember target/debug/ember [tool ...]

Each tool gets a throwaway home folder, so your own settings and keys are never
read or changed. A tool that is not on PATH is reported as "not installed".
No account is used: the model is `mock_llm.py` on this computer.
"""

import argparse
import collections
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
PROMPT = "please print the test line with a shell command and then say done"
KEEP_ENV = ("PATH", "SYSTEMROOT", "SystemRoot", "COMSPEC", "ComSpec", "PATHEXT", "TEMP", "TMP",
            "TMPDIR", "WINDIR", "SystemDrive", "ProgramFiles", "ProgramFiles(x86)", "ProgramData",
            "NUMBER_OF_PROCESSORS", "PROCESSOR_ARCHITECTURE", "LANG")


def write(path, value):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(value if isinstance(value, str) else json.dumps(value, indent=2), encoding="utf-8")


def claude(home, url):
    env = {"ANTHROPIC_BASE_URL": url, "ANTHROPIC_API_KEY": "sk-ant-mock",
           "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1"}
    return env, ["claude", "-p", PROMPT, "--allowedTools", "Bash"]


def codex(home, url):
    write(home / ".codex" / "config.toml",
          'model = "mock-model"\nmodel_provider = "mock"\napproval_policy = "never"\n'
          'sandbox_mode = "danger-full-access"\n[model_providers.mock]\n'
          f'name = "mock"\nbase_url = "{url}/v1"\nenv_key = "MOCK_KEY"\nwire_api = "responses"\n')
    # Codex on Windows finds its home from the system, not from USERPROFILE.
    return {"MOCK_KEY": "mock", "CODEX_HOME": str(home / ".codex")}, ["codex", "exec", "--skip-git-repo-check", PROMPT]


def gemini(home, url):
    write(home / ".gemini" / "settings.json", {"security": {"auth": {"selectedType": "gemini-api-key"}}})
    env = {"GEMINI_API_KEY": "mock", "GOOGLE_GEMINI_BASE_URL": url, "GEMINI_CLI_TRUST_WORKSPACE": "true"}
    return env, ["gemini", "-m", "gemini-2.5-flash", "-p", PROMPT, "--yolo"]


def qwen(home, url):
    write(home / ".qwen" / "settings.json", {"security": {"auth": {"selectedType": "openai"}}})
    env = {"OPENAI_API_KEY": "mock", "OPENAI_BASE_URL": f"{url}/v1", "OPENAI_MODEL": "mock-model"}
    return env, ["qwen", "-p", PROMPT, "--yolo"]


def openai_compatible(url):
    return {"mock": {"npm": "@ai-sdk/openai-compatible", "name": "mock",
                     "options": {"baseURL": f"{url}/v1", "apiKey": "mock"},
                     "models": {"mock-model": {"name": "mock-model"}}}}


def opencode(home, url):
    write(home / ".config" / "opencode" / "opencode.json", {"provider": openai_compatible(url)})
    return {}, ["opencode", "run", "-m", "mock/mock-model", PROMPT]


def kilo(home, url):
    write(home / ".config" / "kilo" / "kilo.json", {"provider": openai_compatible(url)})
    (home / ".config" / "kilo").mkdir(parents=True, exist_ok=True)
    return {}, ["kilo", "run", "--auto", "-m", "mock/mock-model", PROMPT]


def copilot(home, url):
    env = {"COPILOT_PROVIDER_BASE_URL": f"{url}/v1", "COPILOT_PROVIDER_API_KEY": "mock",
           "COPILOT_MODEL": "mock-model", "COPILOT_OFFLINE": "true"}
    return env, ["copilot", "-p", PROMPT, "--allow-all-tools"]


def pi(home, url):
    write(home / ".pi" / "agent" / "models.json", {"providers": {"mock": {
        "baseUrl": f"{url}/v1", "api": "openai-completions", "apiKey": "mock",
        "models": [{"id": "mock-model"}]}}})
    return {}, ["pi", "--provider", "mock", "--model", "mock-model", "-p", PROMPT]


def cline(home, url):
    auth = ["cline", "auth", "-p", "openai-compatible", "-k", "mock", "-m", "mock-model", "-b", f"{url}/v1"]
    return {"CLINE_TRUST_WORKSPACE": "1"}, [auth, ["cline", PROMPT]]


def hermes(home, url):
    # Hermes keeps its home under LOCALAPPDATA on Windows.
    folder = home / "AppData" / "Local" / "hermes" if os.name == "nt" else home / ".hermes"
    write(folder / "config.yaml",
          f"model:\n  default: mock-model\n  provider: custom\n  base_url: {url}/v1\n  api_key: mock\n")
    env = {"OPENAI_API_KEY": "mock", "OPENAI_BASE_URL": f"{url}/v1"}
    return env, ["hermes", "chat", "-q", PROMPT, "--yolo"]


def git(home, url):
    who = ["git", "-c", "user.name=Test", "-c", "user.email=test@example.com"]
    write(home.parent / "my-project" / "main.py", "print('hi')\n")
    return {}, [[*who, "add", "-A"], [*who, "commit", "-qm", "add a file", "--allow-empty"]]


# name: (config, `ember setup` name or None when Ember reads the tool's files,
#        the tool name in Ember's log, whether tool calls should be seen)
TOOLS = {
    "claude-code": (claude, "claude-code", "claude-code", True),
    "codex": (codex, None, "codex", False),
    "gemini": (gemini, "gemini", "gemini", True),
    "qwen": (qwen, "qwen", "qwen", True),
    "opencode": (opencode, "opencode", "opencode", True),
    "copilot": (copilot, "copilot", "copilot", True),
    "pi": (pi, None, "pi", False),
    "cline": (cline, None, "cline", False),
    "kilo": (kilo, "kilo", "kilo-code", True),
    "hermes": (hermes, None, "hermes", False),
    "git": (git, "git", "git", False),
}


def events(home):
    ledger = home / ".ember" / "ledger.jsonl"
    if not ledger.exists():
        return []
    out = []
    for line in ledger.read_text(encoding="utf-8").splitlines():
        entry = json.loads(line)
        out.append(entry.get("event", entry))
    return out


def run(cmd, env, cwd, log):
    exe = shutil.which(cmd[0], path=env["PATH"])
    log.write(f"$ {cmd}\n")
    log.flush()
    try:
        done = subprocess.run([exe, *cmd[1:]], env=env, cwd=cwd, stdin=subprocess.DEVNULL,
                              stdout=log, stderr=subprocess.STDOUT, timeout=240)
        log.write(f"exit {done.returncode}\n")
    except subprocess.TimeoutExpired:
        log.write("timed out\n")
    log.flush()


def check(name, ember, url, out):
    config, setup, logged_as, wants_tool = TOOLS[name]
    root = Path(tempfile.mkdtemp(prefix=f"ember-real-{name}-"))
    home, project = root / "home", root / "my-project"
    home.mkdir()
    project.mkdir()
    env = {k: os.environ[k] for k in KEEP_ENV if k in os.environ}
    env.update(HOME=str(home), USERPROFILE=str(home), APPDATA=str(home / "AppData" / "Roaming"),
               LOCALAPPDATA=str(home / "AppData" / "Local"), XDG_CONFIG_HOME=str(home / ".config"),
               XDG_DATA_HOME=str(home / ".local" / "share"), XDG_CACHE_HOME=str(home / ".cache"),
               XDG_STATE_HOME=str(home / ".local" / "state"), NO_PROXY="127.0.0.1,localhost")
    extra, commands = config(home, url)
    env.update(extra)
    if not isinstance(commands[0], list):
        commands = [commands]
    if not shutil.which(commands[0][0], path=env["PATH"]):
        return "not installed", ""
    with open(out / f"{name}.log", "w", encoding="utf-8") as log:
        subprocess.run(["git", "init", "-q"], cwd=project, env=env, check=True)
        if setup:
            run([ember, "setup", setup, "--write"], env, project, log)
        for cmd in commands:
            run(cmd, env, project, log)
        time.sleep(2)
        if name == "codex":
            # Ember skips `codex exec` on purpose (a script, not you). Mark the
            # real session file as typed, to check Ember can read its format.
            for f in (home / ".codex" / "sessions").rglob("rollout-*.jsonl"):
                text = f.read_text(encoding="utf-8")
                f.write_text(text.replace('"source":"exec"', '"source":"cli"'), encoding="utf-8")
        if name == "cline":
            # The same for a one-off `cline "..."`: mark it as interactive.
            for f in (home / ".cline" / "data" / "sessions").rglob("*.json"):
                text = f.read_text(encoding="utf-8")
                f.write_text(text.replace('"interactive": false', '"interactive": true'), encoding="utf-8")
        if not setup:
            run([ember, "import"], env, project, log)
        seen = [e for e in events(home) if e.get("tool") == logged_as]
        log.write(json.dumps(seen, indent=1) + "\n")
    kinds = collections.Counter(e["kind"] for e in seen)
    summary = ", ".join(f"{n} {k}" for k, n in sorted(kinds.items())) or "no events"
    low = summary.lower()
    if name == "git":
        ok = "commit" in low
    else:
        ok = "prompt" in low and "stop" in low and ("tool" in low or not wants_tool)
    wrong = sorted({e.get("project") for e in seen} - {"my-project"})
    if wrong:
        ok, summary = False, f"{summary}; wrong project {wrong}"
    return ("works" if ok else "BROKEN"), summary


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--ember", required=True)
    ap.add_argument("--logs", default="real-tool-logs")
    ap.add_argument("tools", nargs="*", default=list(TOOLS))
    args = ap.parse_args()
    ember = str(Path(args.ember).resolve())
    out = Path(args.logs).resolve()
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(errors="replace")
    out.mkdir(parents=True, exist_ok=True)
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
    with open(out / "mock.log", "w") as mock_log:
        mock = subprocess.Popen([sys.executable, str(HERE / "mock_llm.py"), str(port)], stderr=mock_log)
        try:
            time.sleep(1)
            results = []
            for name in args.tools or list(TOOLS):
                status, detail = check(name, ember, f"http://127.0.0.1:{port}", out)
                results.append((name, status, detail))
                print(f"{name:12} {status:14} {detail}", flush=True)
                if status == "BROKEN":
                    # CI artifacts aren't always reachable, so show why here.
                    tail = (out / f"{name}.log").read_text(encoding="utf-8", errors="replace")
                    lines = [l[:300] for l in tail.splitlines() if not l.startswith("    at ")]
                    print("\n".join(f"    | {l}" for l in lines[:80]), flush=True)
        finally:
            mock.terminate()
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary:
        with open(summary, "a", encoding="utf-8") as f:
            f.write(f"### Real tools on {sys.platform}\n\n| Tool | Result | Events |\n| --- | --- | --- |\n")
            f.writelines(f"| {n} | {s} | {d} |\n" for n, s, d in results)
    return 1 if any(s == "BROKEN" for _, s, _ in results) else 0


if __name__ == "__main__":
    sys.exit(main())
