#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
# Copyright (C) Ember contributors. See LICENSE.
"""Puts the replay demo in one file: replay/demo.html.

    cargo run -p ember-core --example replay_sample > replay/sample.json
    python3 replay/build.py          # write demo.html
    python3 replay/build.py --check  # fail if demo.html is out of date
"""

import base64
import json
import re
import sys
from pathlib import Path

HERE = Path(__file__).parent
FONT = HERE.parent / "web/assets/fonts/figtree-latin.woff2"


def build() -> str:
    data = json.dumps(json.loads((HERE / "sample.json").read_text("utf-8")), separators=(",", ":"))
    parts = {
        "FONT": base64.b64encode(FONT.read_bytes()).decode(),
        "DATA": data.replace("<", "\\u003c"),
        "REPLAY": (HERE / "replay.js").read_text("utf-8").strip(),
        "PLAYER": (HERE / "player.js").read_text("utf-8").strip(),
    }
    page = (HERE / "page.html").read_text("utf-8")
    page = re.sub(r"%(FONT|DATA|REPLAY|PLAYER)%", lambda m: parts[m[1]], page)
    outside = re.findall(r"""(?:src|href|url\()\s*=?\s*["']?(?:https?:)?//[^"')\s]+""", page)
    if outside:
        sys.exit(f"The demo must not load anything from outside: {outside}")
    return page


if __name__ == "__main__":
    page, target = build(), HERE / "demo.html"
    if "--check" in sys.argv:
        if not target.exists() or target.read_text("utf-8") != page:
            sys.exit("replay/demo.html is out of date. Run: python3 replay/build.py")
        print("replay/demo.html is up to date")
    else:
        target.write_text(page, "utf-8")
        print(f"wrote {target} ({len(page.encode()) // 1024} KB)")
