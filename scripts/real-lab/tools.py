# SPDX-License-Identifier: AGPL-3.0-only
"""How to start each AI tool, talk to it, and point it at the fake model.

Settings come from `../real-tools/run.py`; what is added here is only what a person
answers once on the first start (theme, trust this folder) and the allow list, so that
`sleep` runs without a question and `python3` asks.
"""
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "real-tools"))
import importlib.util  # noqa: E402

spec = importlib.util.spec_from_file_location("real_tools", Path(__file__).resolve().parent.parent / "real-tools" / "run.py")
real = importlib.util.module_from_spec(spec)
spec.loader.exec_module(real)


ASK_PYTHON = {"permission": {"bash": {"*": "allow", "python3 *": "ask"}}}
WARM = Path(tempfile.gettempdir()) / "ember-real-lab-warm"  # what a tool downloads on its first start


def copy(old, new):
    """A file or a folder, if there is one and it isn't there yet."""
    if new.exists() or not old.exists():
        return
    new.parent.mkdir(parents=True, exist_ok=True)
    if old.is_dir():
        shutil.copytree(old, new, symlinks=True)
    else:
        shutil.copy2(old, new)


def merge(path, more):
    old = json.loads(path.read_text()) if path.exists() else {}
    real.write(path, {**old, **more})


class Tool:
    ready = r"."            # what the window shows when you can type
    # and when it asks something, or wants a yes for a command
    asks = r"Which colour|Do you want to proceed|Would you like to run|awaiting approval|Allow execution of|Allow once"
    stop_keys = ("Escape",)  # how you interrupt it
    can = {"ask", "permit", "agent", "background", "interrupt"}  # what it has, with this fake model
    setup = None            # `ember setup` name, None when Ember reads the tool's own files
    logged_as = None
    warm = ()               # folders under the home that a second start would find already there
    dialogs = ()            # (pattern, keys) shown once at the first start

    def __init__(self, home, project, url):
        self.home, self.project, self.url = home, project, url
        env, _ = real.TOOLS[self.name][0](home, url)
        self.env = {**env, **self.more_env()}
        self.configure()
        for path in self.warm:
            copy(WARM / path, home / path)

    def keep_warm(self):
        """After the first start: keep what it downloaded for the next homes."""
        for path in self.warm:
            copy(self.home / path, WARM / path)

    def more_env(self):
        return {}

    def configure(self):
        pass


class Claude(Tool):
    name = logged_as = setup = "claude-code"
    # Claude Code's newer "auto mode" asks a second model instead of you; this is the mode that asks you.
    ready = r"❯"
    command = ("claude", "--permission-mode", "default")

    def configure(self):
        merge(self.home / ".claude.json", {
            "hasCompletedOnboarding": True, "theme": "dark", "customApiKeyResponses": {"approved": ["sk-ant-mock"], "rejected": []},
            "projects": {str(self.project): {"hasTrustDialogAccepted": True, "hasCompletedProjectOnboarding": True}}})
        merge(self.home / ".claude" / "settings.json", {"permissions": {"allow": ["Bash(sleep:*)"]}})


class Codex(Tool):
    name = logged_as = "codex"
    ready = r"Ask Codex"
    command = ("codex",)

    def configure(self):
        config = self.home / ".codex" / "config.toml"
        config.write_text(config.read_text().replace('"never"', '"on-request"')
                          + f'[projects."{self.project}"]\ntrust_level = "trusted"\n'
                          # Codex only asks questions in plan mode today; this lets it ask in any mode.
                          '[features]\ndefault_mode_request_user_input = true\n')
        real.write(self.home / ".codex" / "rules" / "default.rules", 'prefix_rule(pattern=["python3"], decision="prompt")\n')


class Copilot(Tool):
    name = logged_as = setup = "copilot"
    ready = r"/ commands"
    command = ("copilot", "--allow-tool", "shell(sleep:*)")
    dialogs = ((r"Do you trust the files", ("Return",)),)
    stop_keys = ("ctrl+c",)


class Gemini(Tool):
    name = logged_as = setup = "gemini"
    ready = r"Type your message"
    command = ("gemini", "-m", "gemini-2.5-flash")

    def configure(self):
        rule = '[[rule]]\ntoolName = "run_shell_command"\ncommandPrefix = "{}"\ndecision = "{}"\npriority = 100\n'
        real.write(self.home / ".gemini" / "policies" / "lab.toml", rule.format("sleep", "allow") + rule.format("python3", "ask_user"))


class Qwen(Tool):
    name = logged_as = setup = "qwen"
    ready = r"Type your message"
    can = {"ask", "permit", "background", "interrupt"}  # its subagent tool is hidden behind a search
    command = ("qwen", "--approval-mode", "default", "--allowed-tools", "run_shell_command(sleep)")


class Opencode(Tool):
    name = logged_as = setup = "opencode"
    ready = r"Ask anything"
    can = {"ask", "permit", "agent", "interrupt"}
    command = ("opencode", "-m", "mock/mock-model")
    warm = (".config/opencode/node_modules", ".config/opencode/package.json", ".config/opencode/package-lock.json",
            ".cache/opencode")
    stop_keys = ("Escape", "Escape")

    def more_env(self):
        return {"OPENCODE_DISABLE_MODELS_FETCH": "1", "OPENCODE_DISABLE_AUTOUPDATE": "1"}

    def configure(self):
        # Its first start spends a minute or more fetching its plugin package. Later ones find it there.
        merge(self.home / ".config" / "opencode" / "opencode.json", ASK_PYTHON)


class Kilo(Tool):
    name = setup = "kilo"
    logged_as = "kilo-code"
    stop_keys = ("Escape", "Escape")
    ready = r"Ask anything"
    can = {"ask", "permit", "agent", "interrupt"}
    command = ("kilo", "-m", "mock/mock-model")

    def configure(self):
        merge(self.home / ".config" / "kilo" / "kilo.json", ASK_PYTHON)


class Pi(Tool):
    name = logged_as = "pi"
    ready = r"escape interrupt"
    can = {"interrupt"}
    command = ("pi", "--provider", "mock", "--model", "mock-model")


class Cline(Tool):
    name = logged_as = "cline"
    ready = r"What can I do for you|Ask anything"
    can = {"ask", "interrupt"}
    command = ("cline",)
    dialogs = ((r"Open ClinePass|any other key to close", ("Escape",)),)  # an ad

    def configure(self):
        auth = real.TOOLS["cline"][0](self.home, self.url)[1][0]
        subprocess.run(auth, env={**os.environ, "HOME": str(self.home), **self.env}, stdout=subprocess.DEVNULL, check=True)


class Hermes(Tool):
    name = logged_as = "hermes"
    ready = r"Type your message"
    command = ("hermes", "chat")
    stop_keys = ("ctrl+c",)


ALL = {t.name: t for t in (Claude, Codex, Copilot, Opencode, Gemini, Qwen, Kilo, Pi, Cline, Hermes)}
