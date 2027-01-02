#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Does looking back give the same hours as being there?

    python3 experiments/lookback/check.py FOLDER     # made by scripts/real-lab/run.py claude-code

Each sitting there ran the real Claude Code with Ember's hooks on, and knows the true times. This
counts the same sittings from Claude Code's files alone. Both are in seconds."""
import json
import sys
from pathlib import Path

import lookback

rows = []
for truth in sorted(Path(sys.argv[1]).glob("*/truth.json")):
    home = truth.parent / "home"
    lookback.roots.clear()
    back = lookback.count(lookback.look(home / ".claude"))["totals"].get("game", {"you": 0, "ai_alone": 0, "prompts": 0})
    log = [json.loads(line)["event"] for line in (home / ".ember" / "ledger.jsonl").open()]
    live = lookback.count(log)["totals"]["game"]
    blind = lookback.count([e for e in log if e["kind"] != "active"])["totals"]["game"]
    true = json.loads((truth.parent / "result.json").read_text())
    rows.append((truth.parent.name.split(".", 1)[1], true["you"], live["you"], blind["you"], back["you"],
                 true["alone"], live["ai_alone"], back["ai_alone"], live["prompts"], back["prompts"]))
print(f"{'':24}{'YOUR TIME':^36}{'AI ALONE':^25}{'PROMPTS':^14}")
print(f"{'sitting':<24}{'true':>6}{'Ember':>7}{'no keys*':>10}{'look back':>11}  {'true':>6}{'Ember':>7}{'look back':>11}  {'Ember':>6}{'back':>6}")
for r in rows:
    print(f"{r[0]:<24}{r[1]:>6.0f}{r[2]:>7}{r[3]:>10}{r[4]:>11}  {r[5]:>6.0f}{r[6]:>7}{r[7]:>11}  {r[8]:>6}{r[9]:>6}")
n = len(rows)
t = [sum(r[i] for r in rows) for i in range(1, 10)]
print(f"{'all':<24}{t[0]:>6.0f}{t[1]:>7}{t[2]:>10}{t[3]:>11}  {t[4]:>6.0f}{t[5]:>7}{t[6]:>11}  {t[7]:>6}{t[8]:>6}")
print("* Ember without what it saw of the keyboard and mouse")
