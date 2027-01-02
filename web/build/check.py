"""Tests for the built website. Run from anywhere:

    python3 web/build/check.py            # offline: links, commands, pages
    python3 web/build/check.py --online   # also asks GitHub about the release and pull requests

It fails (exit 1) when:
1. A link or asset between pages is missing, an #anchor isn't on its page, or a
   link starts with "/" (the site must work from any folder).
2. A link into this repository (github.com/ims-asb/ember/blob|tree/main/...,
   raw.githubusercontent.com/ims-asb/ember/main/...) names a file that isn't here.
3. An `ember ...` command shown on the site doesn't exist, or uses a flag its
   command doesn't take. Commands, flags, setup targets and subcommands are read
   from crates/ember/src/args.rs and setup.rs, so this follows main.
4. A page lacks a title, a description, a share image that exists, a language or
   exactly one <main>; the sitemap misses a page or lists one that isn't there.
5. A page loads a script, stylesheet or image from another site, or uses cookies.
6. The download page links a release file that isn't in build/release.json.
"""
import json
import os
import re
import sys
import urllib.request
from html.parser import HTMLParser

SITE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
REPO = os.path.dirname(SITE)
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from layout import SITE_URL  # noqa: E402

GH = "https://github.com/ims-asb/ember/"
RAW = "https://raw.githubusercontent.com/ims-asb/ember/main/"
# Commands whose first word after the name must be one of their subcommands.
STRICT_SUBS = {"kindle", "remote", "event"}


class Grab(HTMLParser):
    def __init__(self):
        super().__init__()
        self.links, self.ids, self.code, self.buf, self.depth = [], set(), [], None, 0
        self.title, self.search, self.desc, self.og_image, self.lang = None, None, None, None, None
        self.mains, self.in_title, self.external = 0, False, []

    def handle_starttag(self, tag, attrs):
        a = dict(attrs)
        if tag == "html":
            self.lang = a.get("lang")
        if "id" in a:
            self.ids.add(a["id"])
        for k in ("href", "src"):
            if k in a and tag in ("a", "link", "script", "img", "source"):
                self.links.append(a[k])
                if tag in ("script", "link", "img", "source") and a[k].startswith(("http:", "https:", "//")):
                    self.external.append(a[k])
        if tag == "meta":
            if a.get("name") == "claude:search":
                self.search = a.get("content")
            if a.get("name") == "description":
                self.desc = a.get("content")
            if a.get("property") == "og:image":
                self.og_image = a.get("content")
        if tag == "title":
            self.in_title, self.title = True, ""
        if tag == "main":
            self.mains += 1
        if tag in ("code", "pre"):
            if self.buf is None:
                self.buf = ""
            self.depth += 1

    def handle_endtag(self, tag):
        if tag == "title":
            self.in_title = False
        if tag in ("code", "pre") and self.buf is not None:
            self.depth -= 1
            if self.depth == 0:
                self.code.append(self.buf)
                self.buf = None

    def handle_data(self, d):
        if self.in_title:
            self.title += d
        if self.buf is not None:
            self.buf += d


def pages():
    for dp, dirs, fs in os.walk(SITE):
        dirs[:] = [d for d in dirs if d != "build"]
        for f in fs:
            if f.endswith(".html"):
                yield os.path.relpath(os.path.join(dp, f), SITE).replace(os.sep, "/")


def load_args():
    src = open(os.path.join(REPO, "crates/ember/src/args.rs"), encoding="utf-8").read()
    cmds = {}
    for m in re.finditer(r'name: "([^"]+)",\s*positional: &\[(.*?)\],\s*valued: &\[(.*?)\],\s*switches: &\[(.*?)\],', src, re.S):
        valued = set(re.findall(r'\("(--[a-z-]+)"', m.group(3)))
        switches = set(re.findall(r'"(--[a-z-]+)"', m.group(4)))
        subs = set()
        for p in re.findall(r'"([^"]+)"', m.group(2)):
            if "|" in p:
                subs |= set(p.strip("<>[]").split("|"))
        cmds[m.group(1)] = (valued, switches, subs)
    return cmds


def load_setup_targets():
    src = open(os.path.join(REPO, "crates/ember/src/setup.rs"), encoding="utf-8").read()
    block = re.search(r"pub const TOOLS: &\[&str\] = &\[(.*?)\];", src, re.S).group(1)
    return set(re.findall(r'"([a-z-]+)"', block)) | {"git", "browser", "terminal", "all"}


def load_event_kinds():
    src = open(os.path.join(REPO, "crates/ember/src/cli.rs"), encoding="utf-8").read()
    body = re.search(r"fn log_event\(.*?let kind = match kind \{(.*?)other =>", src, re.S).group(1)
    return set(re.findall(r'"([a-z_]+)" =>', body))


PLACEHOLDER = re.compile(r"^(<.*>|\[.*\]|[A-Z][A-Z_]*|…|\.\.\.)$")


def check_command(line, cmds, targets):
    """Return a problem string, or None. `line` starts with `ember `."""
    w = [x for x in line.split()[1:] if x != "|"]
    if not w:
        return None
    name = w[0]
    if name in ("--version", "-V", "version", "--help", "-h") or PLACEHOLDER.match(name) or re.fullmatch(r"[0-9][0-9.]*", name):
        return None
    if name == "account":
        sub = w[1] if len(w) > 1 else ""
        flags = [x.strip("[]") for x in w[2:] if x.strip("[]").startswith("--")]
        if sub == "export" and all(f == "--out" for f in flags):
            return None
        if sub == "delete" and all(f.startswith("--yes-delete-") for f in flags):
            return None
        if sub == "" or PLACEHOLDER.match(sub):
            return None
        return f"bad account line: {line}"
    if name not in cmds:
        return f"unknown command `{name}`: {line}"
    valued, switches, subs = cmds[name]
    for x in w[1:]:
        x = x.strip("[]")
        if x.startswith("--"):
            for flag in x.split("|"):
                flag = flag.split("=")[0]
                if flag not in valued and flag not in switches:
                    return f"flag {flag} not accepted by `{name}`: {line}"
        elif re.fullmatch(r"-[A-Za-z]", x):
            return f"short flag {x}: {line}"
    arg = w[1] if len(w) > 1 else ""
    if not arg or arg.startswith(("-", "[-")) or PLACEHOLDER.match(arg):
        return None
    words = arg.strip("[]<>").split("|")
    if name == "setup":
        bad = [t for t in words if t not in targets and not PLACEHOLDER.match(t)]
        if bad:
            return f"unknown setup target {bad[0]}: {line}"
    elif name in STRICT_SUBS:
        bad = [t for t in words if t not in subs]
        if bad:
            return f"unknown `{name}` subcommand {bad[0]}: {line}"
    return None


def commands_in(code_blocks):
    out = set()
    for block in code_blocks:
        for raw in block.splitlines():
            line = raw.strip()
            m = re.search(r"(?:^|[\s(])(ember (?:[^\s]+)(?: [^\s]+)*)", line)
            if m:
                cmd = re.split(r"\s{2,}|\s#|\s\(", m.group(1))[0].strip().rstrip(".,;:)")
                out.add(cmd)
    return out


def repo_path(url):
    """The repository file a GitHub link points at, or None if it isn't one."""
    for pre in (GH + "blob/main/", GH + "tree/main/", RAW):
        if url.startswith(pre):
            return url[len(pre):].split("#")[0].split("?")[0]
    return None


def main():
    online = "--online" in sys.argv
    cmds = load_args()
    cmds["event"][2].update(load_event_kinds())
    targets = load_setup_targets()
    rel = json.load(open(os.path.join(SITE, "build", "release.json"), encoding="utf-8"))
    have = {a["url"] for a in rel["assets"]}
    problems, grabs = [], {}
    for p in pages():
        g = Grab()
        g.text = open(os.path.join(SITE, p), encoding="utf-8").read()
        g.feed(g.text)
        grabs[p] = g
    links, repo_links, external, commands = 0, 0, set(), set()
    for p, g in grabs.items():
        if not (g.title or "").strip():
            problems.append(f"{p}: no <title>")
        if not g.desc:
            problems.append(f"{p}: no description")
        if not g.search:
            problems.append(f"{p}: no claude:search")
        if g.lang != "en":
            problems.append(f"{p}: <html> has no lang")
        if g.mains != 1:
            problems.append(f"{p}: {g.mains} <main>")
        if not g.og_image or not g.og_image.startswith(SITE_URL):
            problems.append(f"{p}: no share image")
        elif not os.path.exists(os.path.join(SITE, g.og_image[len(SITE_URL):])):
            problems.append(f"{p}: share image {g.og_image[len(SITE_URL):]} is missing")
        for x in g.external:
            problems.append(f"{p}: loads {x} from another site")
        if "document.cookie" in g.text:
            problems.append(f"{p}: uses cookies")
        base = os.path.dirname(p)
        for href in g.links:
            if href.startswith("mailto:"):
                continue
            if href.startswith(("http://", "https://")):
                rp = repo_path(href)
                if rp is not None:
                    repo_links += 1
                    if not os.path.exists(os.path.join(REPO, rp)):
                        problems.append(f"{p}: {href} names {rp}, which isn't in the repository")
                if "/releases/download/" in href and href not in have:
                    problems.append(f"{p}: {href} is not a file in release {rel['tag']}")
                external.add(href)
                continue
            if href.startswith("/"):
                problems.append(f"{p}: {href} starts with / (use a relative link)")
                continue
            links += 1
            path, _, frag = href.partition("#")
            target = os.path.normpath(os.path.join(base, path)).replace(os.sep, "/") if path else p
            if path.endswith("/"):
                target += "/index.html"
            if not os.path.exists(os.path.join(SITE, target)):
                problems.append(f"{p}: missing {href}")
                continue
            if frag and target.endswith(".html") and frag not in grabs[target].ids:
                problems.append(f"{p}: no #{frag} in {target}")
        commands |= commands_in(g.code)

    # Files that stylesheets point at (fonts, pictures).
    for dp, dirs, fs in os.walk(SITE):
        dirs[:] = [d for d in dirs if d != "build"]
        for f in fs:
            if f.endswith(".css"):
                css = open(os.path.join(dp, f), encoding="utf-8").read()
                for u in re.findall(r"url\(([^)]+)\)", css):
                    u = u.strip("'\"")
                    if u.startswith(("data:", "#")):
                        continue
                    if u.startswith(("http:", "https:", "//")):
                        problems.append(f"{f}: loads {u} from another site")
                    elif not os.path.exists(os.path.normpath(os.path.join(dp, u))):
                        problems.append(f"{os.path.relpath(os.path.join(dp, f), SITE)}: missing {u}")

    # The command check itself must catch made-up commands, flags and targets.
    for bad in ("ember frobnicate", "ember report --nope", "ember setup vim", "ember kindle explode", "ember event nap"):
        if check_command(bad, cmds, targets) is None:
            problems.append(f"the command check let `{bad}` through")

    for cmd in sorted(commands):
        for part in re.split(r" \| (?=ember )", cmd):
            prob = check_command(part, cmds, targets)
            if prob:
                problems.append(prob)

    # Every command, flag and setup target in the code is on the command reference.
    ref = open(os.path.join(SITE, "docs", "commands.html"), encoding="utf-8").read()
    for name, (valued, switches, _) in cmds.items():
        # Run by AI tools, the browser and Ember itself, never by a person.
        if name in ("hook", "tries-note", "native-host", "hand-watch", "activity-watch", "wakatime-relay"):
            continue
        if f"ember {name}" not in ref:
            problems.append(f"docs/commands.html: `ember {name}` missing")
        for f in sorted(valued | switches):
            # remote's --reader, --after and --claim belong to a hidden command
            # the laptop runs on the server. read-check's --lines, --seen and
            # --check are for the VS Code extension.
            hidden = {"remote": ("--reader", "--after", "--claim"), "read-check": ("--lines", "--seen", "--check")}
            if f not in ref and f not in hidden.get(name, ()):
                problems.append(f"docs/commands.html: flag {f} of {name} missing")
    for t in sorted(targets):
        if f"<code>{t}</code>" not in ref:
            problems.append(f"docs/commands.html: setup target {t} missing")

    # The sitemap lists every page but 404, and nothing else.
    sm = open(os.path.join(SITE, "sitemap.xml"), encoding="utf-8").read()
    listed = set()
    for u in re.findall(r"<loc>([^<]+)</loc>", sm):
        rel_u = u[len(SITE_URL):] if u.startswith(SITE_URL) else u
        listed.add(rel_u + "index.html" if rel_u == "" or rel_u.endswith("/") else rel_u)
    for p in grabs:
        if p != "404.html" and p not in listed:
            problems.append(f"sitemap.xml: {p} missing")
    for u in sorted(listed - set(grabs)):
        problems.append(f"sitemap.xml: lists {u}, which isn't a page")

    if online:
        problems += check_online(rel, external)

    print(f"{len(grabs)} pages, {links} links between pages, {repo_links} links into the repository, "
          f"{len(commands)} distinct ember commands and {len(targets)} setup targets checked")
    for p in problems:
        print("PROBLEM", p)
    if problems:
        sys.exit(1)
    print("all good")


def get(url):
    req = urllib.request.Request(url, headers={"Accept": "application/vnd.github+json", "User-Agent": "ember-site-check"})
    return json.load(urllib.request.urlopen(req, timeout=20))


def check_online(rel, external):
    out = []
    try:
        live = get("https://api.github.com/repos/ims-asb/ember/releases/latest")
    except Exception as e:  # noqa: BLE001
        return [f"couldn't read the latest release: {e}"]
    if live.get("tag_name") != rel["tag"]:
        out.append(f"release.json is {rel['tag']} but the latest release is {live.get('tag_name')}: "
                   "run web/build/fetch_release.py, then build again")
    live_urls = {a["browser_download_url"] for a in live.get("assets", [])}
    for a in rel["assets"]:
        if a["url"] not in live_urls:
            out.append(f"release file {a['name']} is no longer in the release")
    nums = sorted({int(n) for u in external for n in re.findall(r"^" + re.escape(GH) + r"pull/(\d+)$", u)})
    merged = set()
    for page in range(1, 6):
        try:
            rows = get(f"https://api.github.com/repos/ims-asb/ember/pulls?state=closed&per_page=100&page={page}")
        except Exception as e:  # noqa: BLE001
            out.append(f"couldn't list pull requests: {e}")
            return out
        merged |= {r["number"] for r in rows if r.get("merged_at")}
        if len(rows) < 100:
            break
    for n in nums:
        if n not in merged:
            out.append(f"pull request #{n} is linked as merged, but it isn't")
    return out


if __name__ == "__main__":
    main()
