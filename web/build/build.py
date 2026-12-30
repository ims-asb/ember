"""Build the Ember website: python3 web/build/build.py

Writes every generated page, puts the shared header and footer into the two
hand-made pages (wrapped/ and review-demo/), then writes a search index made
from all the built pages' own headings and text, a sitemap and robots.txt."""
import json
import os
import re
import sys
from html.parser import HTMLParser

HERE = os.path.dirname(os.path.abspath(__file__))
SITE = os.path.dirname(HERE)
sys.path.insert(0, HERE)

from pages_main import start, privacy, organizers, faq  # noqa: E402
from pages_app import desktop_app  # noqa: E402
from pages_tools import tool_pages  # noqa: E402
from pages_cmds import commands  # noqa: E402
from pages_time import time_page  # noqa: E402
from pages_site import home, download, whats_new, not_found, organizers_page, sample_receipt, SAMPLES  # noqa: E402
from layout import SITE_URL, head, top, foot, scripts  # noqa: E402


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
        if tag == "main":
            self.in_article += 1
        if not self.in_article:
            return
        if tag not in VOID:
            skipping = tag in ("script", "style", "button", "nav", "template", "svg", "canvas") or "data-noindex" in a or (tag == "div" and any(c in (a.get("class") or "").split() for c in ("pager", "os", "sum", "tools", "presets", "keyrow")))
            self.stack.append(skipping)
            if skipping:
                self.skip += 1
        if (tag == "br" or (tag == "span" and self.in_head)) and not self.skip:
            self.handle_data(" ")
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
        if tag == "main":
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
    title = squash(p.title).replace(" · Ember help", "").replace(" · Ember", "")
    if title == "Ember help":
        title = "Help: start here"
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


HAND_MADE = {
    # path: (title, description, share picture, skip link target, skip label)
    "wrapped/index.html": ("Ember Wrapped",
        "A year in review for Ember: drop in your Ember export and swipe through bold slides about your logged time, projects, AI tools and streaks, then save a summary picture. The file never leaves your browser.",
        "wrapped", "#start", "Skip to content"),
    "review-demo/index.html": ("Reviewer demo · Ember",
        "A hands-on demo for people who run programs that pay for logged hours: review a sample queue of Ember receipts, approve, ask or reject, and see what Ember held or noted and why.",
        "review-demo", "#content", "Skip to content"),
}


def splice(text, name, new):
    a, b = f"<!--site:{name}-->", f"<!--/site:{name}-->"
    i, j = text.index(a), text.index(b)
    return text[:i + len(a)] + "\n" + new + "\n" + text[j:]


def hand_made(path):
    """Refresh the shared parts of a hand-made page between its markers."""
    title, desc, share, skip, label = HAND_MADE[path]
    full = os.path.join(SITE, path)
    with open(full, encoding="utf-8") as f:
        text = f.read()
    root = "../" * path.count("/")
    text = re.sub(r'<html lang="en"[^>]*>', f'<html lang="en" data-root="{root}">', text, count=1)
    text = splice(text, "head", head(path, title, desc, share))
    text = splice(text, "top", top(path, skip, label))
    text = splice(text, "foot", foot(path) + "\n" + scripts(path))
    with open(full, "w", encoding="utf-8") as f:
        f.write(text)
    return text


def main():
    pages = {}
    pages["index.html"] = home()
    pages["download.html"] = download()
    pages["whats-new.html"] = whats_new()
    pages["organizers.html"] = organizers_page()
    for slug, _, _ in SAMPLES:
        pages[f"samples/{slug}.html"] = sample_receipt(slug)
    pages["404.html"] = not_found()
    pages["docs/index.html"] = start()
    pages.update({"docs/" + k: v for k, v in tool_pages().items()})
    pages["docs/app.html"] = desktop_app()
    pages["docs/time.html"] = time_page()
    pages["docs/privacy.html"] = privacy()
    pages["docs/organizers.html"] = organizers()
    pages["docs/commands.html"] = commands()
    pages["docs/faq.html"] = faq()
    index = []
    for path, html in pages.items():
        full = os.path.join(SITE, path)
        os.makedirs(os.path.dirname(full), exist_ok=True)
        with open(full, "w", encoding="utf-8") as f:
            f.write(html)
        # The samples are made-up work, so search leaves them out.
        if path != "404.html" and not path.startswith("samples/"):
            index.extend(index_for(path, html))
    for path in HAND_MADE:
        index.extend(index_for(path, hand_made(path)))
    with open(os.path.join(SITE, "assets", "search-index.js"), "w", encoding="utf-8") as f:
        f.write("// Made by build/build.py from the pages' own text. Do not edit.\nwindow.EMBER_INDEX=")
        f.write(json.dumps(index, ensure_ascii=False, separators=(",", ":")))
        f.write(";\n")
    listed = [p for p in list(pages) + list(HAND_MADE) if p != "404.html"]
    with open(os.path.join(SITE, "sitemap.xml"), "w", encoding="utf-8") as f:
        f.write('<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n')
        for p in listed:
            loc = SITE_URL + ("" if p == "index.html" else p)
            f.write(f"  <url><loc>{loc}</loc></url>\n")
        f.write("</urlset>\n")
    with open(os.path.join(SITE, "robots.txt"), "w", encoding="utf-8") as f:
        f.write(f"User-agent: *\nAllow: /\nSitemap: {SITE_URL}sitemap.xml\n")
    print(f"{len(pages) + len(HAND_MADE)} pages, {len(index)} search entries, sitemap for {SITE_URL}")


if __name__ == "__main__":
    main()
