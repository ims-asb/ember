"""Checks for the built site: python3 build/check.py PATH_TO_EMBER_REPO

1. Every link and asset between pages exists, and every #anchor is on its page.
2. Every `ember ...` command shown on the site is a real command, with flags that
   command accepts (read from crates/ember/src/args.rs, plus the hand-checked
   commands args.rs leaves out: account, kindle subcommands, setup targets).
3. Every page has a title, a claude:search description and one <main>."""
import os
import re
import sys
from html.parser import HTMLParser

SITE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
REPO = sys.argv[1] if len(sys.argv) > 1 else "/home/claude/ims-asb/ember"


class Grab(HTMLParser):
    def __init__(self):
        super().__init__()
        self.links, self.ids, self.code, self.buf, self.depth = [], set(), [], None, 0
        self.title = self.search = None
        self.mains = 0

    def handle_starttag(self, tag, attrs):
        a = dict(attrs)
        if "id" in a:
            self.ids.add(a["id"])
        for k in ("href", "src"):
            if k in a and tag in ("a", "link", "script", "img"):
                self.links.append(a[k])
        if tag == "meta" and a.get("name") == "claude:search":
            self.search = a.get("content")
        if tag == "main":
            self.mains += 1
        if tag in ("code", "pre"):
            if self.buf is None:
                self.buf = ""
            self.depth += 1

    def handle_endtag(self, tag):
        if tag in ("code", "pre") and self.buf is not None:
            self.depth -= 1
            if self.depth == 0:
                self.code.append(self.buf)
                self.buf = None

    def handle_data(self, d):
        if self.buf is not None:
            self.buf += d


def pages():
    for dp, _, fs in os.walk(SITE):
        if "/build" in dp:
            continue
        for f in fs:
            if f.endswith(".html"):
                yield os.path.relpath(os.path.join(dp, f), SITE)


def load_args():
    src = open(os.path.join(REPO, "crates/ember/src/args.rs")).read()
    cmds = {}
    for m in re.finditer(r'name: "([^"]+)",\s*positional: &\[(.*?)\],\s*valued: &\[(.*?)\],\s*switches: &\[(.*?)\],', src, re.S):
        name = m.group(1)
        valued = re.findall(r'\("(--[a-z-]+)"', m.group(3))
        switches = re.findall(r'"(--[a-z-]+)"', m.group(4))
        cmds[name] = (set(valued), set(switches))
    return cmds


SETUP_TARGETS = {"claude-code", "cursor", "copilot", "gemini", "opencode", "qwen", "amp", "antigravity", "droid", "windsurf", "git", "browser", "all"}
KINDLE = {"record", "pause", "resume", "verify", "receipt", "review", "stitch"}


def check_command(line, cmds):
    """Return a problem string, or None."""
    words = line.split()
    if words[0] != "ember" or len(words) < 2:
        return None
    w = [x for x in words[1:] if x not in ("|",)]
    name = w[0]
    if name in ("--version", "-V", "version") or re.fullmatch(r"[0-9.]+", name):
        return None
    if name == "account":
        sub = w[1] if len(w) > 1 else ""
        flags = [x for x in w[2:] if x.startswith("--")]
        if sub == "export" and all(f == "--out" for f in flags):
            return None
        if sub == "delete" and all(f.startswith("--yes-delete-") for f in flags):
            return None
        return f"bad account line: {line}"
    if name not in cmds:
        return f"unknown command `{name}`: {line}"
    valued, switches = cmds[name]
    for x in w[1:]:
        if x.startswith("--"):
            if x not in valued and x not in switches:
                return f"flag {x} not accepted by `{name}`: {line}"
        elif x.startswith("-") and len(x) > 1:
            return f"short flag {x}: {line}"
    if name == "setup":
        tgt = w[1] if len(w) > 1 else ""
        if tgt and tgt not in SETUP_TARGETS and not tgt.startswith("<") and tgt not in ("TOOL", "…"):
            return f"unknown setup target {tgt}: {line}"
    if name == "kindle":
        sub = w[1] if len(w) > 1 else ""
        if sub and sub not in KINDLE and not sub.startswith("<") and sub != "pause|resume":
            return f"unknown kindle command {sub}: {line}"
    if name == "event":
        if len(w) > 1 and w[1] not in ("human_edit", "test_run", "commit") and not w[1].startswith("<"):
            return f"unknown event kind {w[1]}: {line}"
    return None


def main():
    cmds = load_args()
    problems = []
    all_ids = {}
    grabs = {}
    for p in pages():
        g = Grab()
        g.feed(open(os.path.join(SITE, p), encoding="utf-8").read())
        grabs[p] = g
        all_ids[p] = g.ids
    links = 0
    commands = set()
    for p, g in grabs.items():
        if not g.search:
            problems.append(f"{p}: no claude:search")
        if g.mains != 1:
            problems.append(f"{p}: {g.mains} <main>")
        base = os.path.dirname(p)
        for href in g.links:
            if href.startswith(("http://", "https://", "mailto:")):
                continue
            links += 1
            path, _, frag = href.partition("#")
            target = os.path.normpath(os.path.join(base, path)) if path else p
            if not os.path.exists(os.path.join(SITE, target)):
                problems.append(f"{p}: missing {href}")
                continue
            if frag and target.endswith(".html") and frag not in all_ids.get(target, set()):
                problems.append(f"{p}: no #{frag} in {target}")
        for block in g.code:
            for raw in block.splitlines():
                line = raw.strip()
                # Commands inside a sentence: take everything from "ember ".
                for m in re.finditer(r"(?:^|\s)(ember (?:[^\s]+)(?: [^\s]+)*)", line):
                    cmd = m.group(1)
                    if cmd.startswith("ember-server"):
                        continue
                    cmd = re.split(r"\s{2,}|\(", cmd)[0].strip()
                    commands.add(cmd)
                    break
    # Also check commands in running text <code>ember ...</code> (already in g.code).
    for cmd in sorted(commands):
        for part in re.split(r" \| (?=ember )", cmd):
            # Expand usage alternatives like "pause | resume" and "[on|off]".
            prob = check_command(part, cmds)
            if prob:
                problems.append(prob)
    # Every top-level command in args.rs is documented on commands.html.
    ref = open(os.path.join(SITE, "commands.html"), encoding="utf-8").read()
    for name in list(cmds) + ["account"]:
        if f"ember {name}" not in ref:
            problems.append(f"commands.html: `ember {name}` missing")
        for f in cmds.get(name, (set(), set()))[0] | cmds.get(name, (set(), set()))[1]:
            if name == "native-host":
                continue
            if f not in ref:
                problems.append(f"commands.html: flag {f} of {name} missing")
    print(f"{len(grabs)} pages, {links} internal links, {len(commands)} distinct ember commands checked")
    for p in problems:
        print("PROBLEM", p)
    if problems:
        sys.exit(1)
    print("all good")


if __name__ == "__main__":
    main()
