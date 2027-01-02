#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""The hours you worked before you installed Ember.

    python3 experiments/lookback/lookback.py [--claude ~/.claude] [--before LEDGER] [--mine EMAIL]

Claude Code keeps a file for each session, with the time of every message. This turns those
into the same events Ember's hooks would have logged, adds your own git commits, and lets
Ember's own rules count them. It only prints. It never writes to Ember's log, and the time
can't be verified: these files are plain text that anyone can edit.
"""
import argparse
import collections
import datetime
import json
import re
import subprocess
from pathlib import Path

COUNT = Path(__file__).resolve().parent.parent / "count" / "target" / "release" / "count"
AI = re.compile(r"^co-authored-by:.*(claude|anthropic|copilot|cursor|codex|openai|devin|gemini|qwen|aider)", re.I | re.M)
# What Claude Code itself puts in the place of a prompt.
NOT_TYPED = re.compile(r"\s*<(command-|local-command|task-notification|cross-session-message|teammate-message|channel|bash-|system-reminder)")
ASKS = {"AskUserQuestion", "ExitPlanMode"}


def when(text):
    return int(datetime.datetime.fromisoformat(text.replace("Z", "+00:00")).timestamp())


def words(text):
    n = len(text.split())
    names_something = re.search(r"[/_`\d]|[a-z][A-Z]|\w\.\w", text)
    return {"chars": len(text), "words": n, "generic": n <= 4 and not names_something}


def text_of(content):
    if isinstance(content, str):
        return content
    return "\n".join(b.get("text", "") for b in content if isinstance(b, dict) and b.get("type") == "text")


roots = {}


def root_of(cwd):
    """The git repository a folder is in now, or the folder itself. Gone folders keep their name."""
    if cwd not in roots:
        p = Path(cwd)
        roots[cwd] = next((d for d in [p, *p.parents] if (d / ".git").exists()), p)
    return roots[cwd]


def session(path, number):
    """One session file as Ember events."""
    out, asked, working = [], set(), False

    def add(ts, kind, **more):
        out.append({"ts": ts, "project": project, "tool": "claude-code", "session": number, "kind": kind, **more})
    project = None
    for line in path.open(encoding="utf-8", errors="replace"):
        try:
            d = json.loads(line)
        except ValueError:
            continue
        extra = d.get("attachment") if isinstance(d, dict) and d.get("type") == "attachment" else None
        if isinstance(extra, dict) and extra.get("type") == "queued_command":
            # Typed while it worked. It is filed under the running turn, not as a message of its own.
            d = {**d, "type": "user", "message": {"content": extra.get("prompt")}, "origin": extra.get("origin")}
        if not isinstance(d, dict) or d.get("isSidechain") or "timestamp" not in d or d.get("type") not in ("user", "assistant", "system"):
            continue
        if d.get("cwd") and not (working and project):
            project = root_of(d["cwd"]).name
        if not project:
            continue
        ts, message = when(d["timestamp"]), d.get("message") or {}
        content = message.get("content") or []
        blocks = [b for b in content if isinstance(b, dict)] if isinstance(content, list) else []
        if d["type"] == "assistant":
            working = True
            for b in blocks:
                if b.get("type") == "tool_use":
                    if b.get("name") in ASKS:
                        asked.add(b.get("id"))
                        add(ts, "agent_stop")
                    else:
                        add(ts, "agent_tool")
            if message.get("stop_reason") in ("end_turn", "stop_sequence", "max_tokens"):
                add(ts, "agent_stop")
                working = False
        elif d["type"] == "system":
            if d.get("subtype") in ("turn_duration", "stop_hook_summary") and working:
                add(ts, "agent_stop")
                working = False
        elif any(b.get("type") == "tool_result" for b in blocks):
            for b in blocks:
                if b.get("tool_use_id") in asked and not b.get("is_error"):
                    add(ts, "prompt", chars=0, words=0, generic=False)
                    working = True
        else:
            text = text_of(content)
            if text.startswith("[Request interrupted"):
                add(ts, "agent_stop")
                working = False
            elif text.strip() and not d.get("isMeta") and (d.get("origin") or {}).get("kind", "human") == "human" \
                    and d.get("promptSource", "typed") not in ("sdk", "system") and not NOT_TYPED.match(text):
                add(ts, "prompt", **words(text))
                working = True
    if working and out:
        add(out[-1]["ts"], "agent_stop")  # killed or closed: the file just ends
    return out


def commits(folder, mine):
    """Your commits there, without the ones an AI co-signed."""
    fmt = "--format=%ct%x1f%ae%x1f%B%x1e"
    done = subprocess.run(["git", "-C", str(folder), "log", "--all", "--no-merges", fmt], capture_output=True, text=True)
    me = mine or subprocess.run(["git", "-C", str(folder), "config", "user.email"], capture_output=True, text=True).stdout.strip()
    for row in done.stdout.split("\x1e"):
        parts = row.strip().split("\x1f")
        if len(parts) == 3 and parts[1] == me and not AI.search(parts[2]):
            yield {"ts": int(parts[0]), "project": folder.name, "tool": "git", "kind": "commit",
                   "diff": {"added": 1, "removed": 0, "bytes": 1}}


def count(events):
    done = subprocess.run([str(COUNT)], input="".join(json.dumps(e) + "\n" for e in events), capture_output=True, text=True, check=True)
    return json.loads(done.stdout)


def look(claude, before=None, mine=None):
    """Every event from before Ember's first own entry (or all of them)."""
    events = []
    for i, f in enumerate(sorted(Path(claude).glob("projects/*/*.jsonl"))):
        events += session(f, i + 1)
    # Going on with a session copies its old messages into the new file.
    seen, once = set(), []
    for e in sorted(events, key=lambda e: e["ts"]):
        key = (e["ts"], e["kind"], e["project"], e.get("chars"))
        if key not in seen:
            seen.add(key)
            once.append(e)
    used = {e["project"] for e in once}
    if once:
        first, last = once[0]["ts"] - 3600, once[-1]["ts"] + 3600
        for folder in {r for r in roots.values() if r.name in used and (r / ".git").exists()}:
            once += [c for c in commits(folder, mine) if first <= c["ts"] <= last]
    return [e for e in once if before is None or e["ts"] < before]


def dur(s):
    return f"{s // 3600}h {s % 3600 // 60:02}m" if s >= 3600 else f"{s // 60}m"


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("--claude", type=Path, default=Path.home() / ".claude")
    ap.add_argument("--before", type=Path, metavar="LEDGER", help="stop where this log starts, so nothing is there twice")
    ap.add_argument("--mine", metavar="EMAIL", help="your commits (default: git's user.email)")
    a = ap.parse_args()
    start = json.loads(a.before.open().readline())["event"]["ts"] if a.before and a.before.exists() else None
    got = count(look(a.claude, start, a.mine))
    if not got["totals"]:
        raise SystemExit("Claude Code has no sessions from before.")
    days = collections.Counter()
    for x in got["actions"]:
        days[datetime.date.fromtimestamp(x["ts"])] += x["earned"]
    print("Before you had Ember (from Claude Code's own files, not verified)\n")
    print(f"{'project':<26}{'you':>9}{'AI alone':>10}{'prompts':>9}")
    for name, t in sorted(got["totals"].items(), key=lambda kv: -kv[1]["you"]):
        print(f"{name[:25]:<26}{dur(t['you']):>9}{dur(t['ai_alone']):>10}{t['prompts']:>9}")
    worked = {d: s for d, s in days.items() if s}
    print(f"\n{dur(sum(worked.values()))} over {len(worked)} day{'s' * (len(worked) != 1)}, since {min(days)}.")
