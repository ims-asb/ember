# SPDX-License-Identifier: AGPL-3.0-only
"""Stands in for the AI tool's own program: it runs the hooks it is told to, one
line each, and can be killed. run.py copies it under the real tool's name."""
import json
import os
import subprocess
import sys

for line in sys.stdin:
    now, command, payload, more = json.loads(line)
    done = subprocess.run(command, input=payload, text=True, capture_output=True, encoding="utf-8",
                          env={**os.environ, "EMBER_BENCH_NOW": str(now), **more})
    print(json.dumps(done.stderr if done.returncode else ""), flush=True)
