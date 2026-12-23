"""Build the Ember help site: python3 build/build.py (from the site folder).

Writes every page, then a search index made from the built pages' own
headings and text, so search always matches what's on the page."""
import json
import os
import re
import sys
from html.parser import HTMLParser

HERE = os.path.dirname(os.path.abspath(__file__))
SITE = os.path.dirname(HERE)
sys.path.insert(0, HERE)

from pages_main import start, privacy, organizers, faq  # noqa: E402
from pages_tools import tool_pages  # noqa: E402
from pages_cmds import commands  # noqa: E402
from pages_time import time_page  # noqa: E402


VOID = {"br", "img", "input", "meta", "link", "hr", "wbr", "source"}


class Sections(HTMLParser):
    """Split an article into sections at each h1/h2/h3 with an id (or a <details>)."""

    def __init__(self):
        super().__init__()
        self.in_article = 0
        self.stack = []
        self.skip = 0
        self.sections = []  # [id, head, text]
        self.cur = [None, "", ""]
        self.in_head = False
        self.in_summary = False
        self.title = ""
        self.in_title = False

    def handle_starttag(self, tag, attrs):
        a = dict(attrs)
        if tag == "title":
            self.in_title = True
        if tag == "article":
            self.in_article += 1
        if not self.in_article:
            return
        if tag not in VOID:
            skipping = tag in ("script", "style", "button") or (tag == "div" and any(c in (a.get("class") or "").split() for c in ("pager", "os", "sum", "tools", "presets", "keyrow")))
            self.stack.append(skipping)
            if skipping:
                self.skip += 1
        if tag in ("h1", "h2", "h3"):
            self.sections.append(self.cur)
            self.cur = [a.get("id"), "", ""]
            self.in_head = True
        if tag == "summary":
            self.sections.append(self.cur)
            self.cur = [None, "", ""]
            self.in_summary = True

    def handle_endtag(self, tag):
        if tag == "title":
            self.in_title = False
        if tag == "article":
            self.in_article -= 1
        if self.in_article and tag not in VOID and self.stack:
            if self.stack.pop():
                self.skip -= 1
        if tag in ("h1", "h2", "h3"):
            self.in_head = False
        if tag == "summary":
            self.in_summary = False

    def handle_data(self, data):
        if self.in_title:
            self.title += data
        if not self.in_article or self.skip:
            return
        if self.in_head or self.in_summary:
            self.cur[1] += data
        else:
            self.cur[2] += data

    def done(self):
        self.sections.append(self.cur)
        return self.sections


def squash(s):
    return re.sub(r"\s+", " ", s).strip()


def index_for(path, html):
    p = Sections()
    p.feed(html)
    secs = p.done()
    title = squash(p.title).replace(" · Ember help", "")
    if title == "Ember help":
        title = "Start here"
    out = []
    last_id = None
    for sid, head, text in secs:
        head, text = squash(head), squash(text)
        if sid:
            last_id = sid
        if not head and not text:
            continue
        url = path + (f"#{sid or last_id}" if (sid or last_id) else "")
        # The page's own h1 points at the page itself.
        if sid is None and not last_id:
            url = path
        out.append({"url": url, "title": title, "head": head if head != title else "", "text": text[:1200]})
    return out


def main():
    pages = {}
    pages["index.html"] = start()
    pages.update(tool_pages())
    pages["time.html"] = time_page()
    pages["privacy.html"] = privacy()
    pages["organizers.html"] = organizers()
    pages["commands.html"] = commands()
    pages["faq.html"] = faq()
    index = []
    for path, html in pages.items():
        full = os.path.join(SITE, path)
        os.makedirs(os.path.dirname(full), exist_ok=True)
        with open(full, "w", encoding="utf-8") as f:
            f.write(html)
        index.extend(index_for(path, html))
    with open(os.path.join(SITE, "assets", "search-index.js"), "w", encoding="utf-8") as f:
        f.write("// Made by build/build.py from the pages' own text. Do not edit.\nwindow.EMBER_INDEX=")
        f.write(json.dumps(index, ensure_ascii=False, separators=(",", ":")))
        f.write(";\n")
    print(f"{len(pages)} pages, {len(index)} search entries")


if __name__ == "__main__":
    main()
