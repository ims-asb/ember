"""The frame every page of the Ember website shares: head tags, header with
search and the light/dark switch, and footer. Run build.py, not this file."""
import html
import os

# Where the site will live once someone hosts it. Only the sitemap and the
# share-image tags need a full address; every link between pages is relative.
# Set EMBER_SITE_URL when building to host it somewhere else.
SITE_URL = os.environ.get("EMBER_SITE_URL", "https://ims-asb.github.io/ember/").rstrip("/") + "/"
REPO = "https://github.com/ims-asb/ember"

# Ember's mark: a pixel flame, 12 by 14 squares.
# Ember's mark: a pixel flame, 12 by 14 squares.
MARK = ('<svg viewBox="0 0 14 14" shape-rendering="crispEdges" aria-hidden="true" focusable="false">'
        '<rect x="7" y="0" width="1" height="1" fill="#c9400a"/>'
        '<rect x="6" y="1" width="2" height="1" fill="#c9400a"/>'
        '<rect x="6" y="2" width="3" height="1" fill="#c9400a"/>'
        '<rect x="3" y="3" width="1" height="1" fill="#c9400a"/>'
        '<rect x="5" y="3" width="2" height="1" fill="#c9400a"/>'
        '<rect x="7" y="3" width="1" height="1" fill="#f9761f"/>'
        '<rect x="8" y="3" width="1" height="1" fill="#c9400a"/>'
        '<rect x="3" y="4" width="4" height="1" fill="#c9400a"/>'
        '<rect x="7" y="4" width="2" height="1" fill="#f9761f"/>'
        '<rect x="9" y="4" width="2" height="1" fill="#c9400a"/>'
        '<rect x="2" y="5" width="3" height="1" fill="#c9400a"/>'
        '<rect x="5" y="5" width="5" height="1" fill="#f9761f"/>'
        '<rect x="10" y="5" width="2" height="1" fill="#c9400a"/>'
        '<rect x="2" y="6" width="2" height="1" fill="#c9400a"/>'
        '<rect x="4" y="6" width="7" height="1" fill="#f9761f"/>'
        '<rect x="11" y="6" width="1" height="1" fill="#c9400a"/>'
        '<rect x="1" y="7" width="2" height="1" fill="#c9400a"/>'
        '<rect x="3" y="7" width="4" height="1" fill="#f9761f"/>'
        '<rect x="7" y="7" width="1" height="1" fill="#ffc04d"/>'
        '<rect x="8" y="7" width="3" height="1" fill="#f9761f"/>'
        '<rect x="11" y="7" width="2" height="1" fill="#c9400a"/>'
        '<rect x="1" y="8" width="2" height="1" fill="#c9400a"/>'
        '<rect x="3" y="8" width="3" height="1" fill="#f9761f"/>'
        '<rect x="6" y="8" width="2" height="1" fill="#ffc04d"/>'
        '<rect x="8" y="8" width="3" height="1" fill="#f9761f"/>'
        '<rect x="11" y="8" width="2" height="1" fill="#c9400a"/>'
        '<rect x="1" y="9" width="2" height="1" fill="#c9400a"/>'
        '<rect x="3" y="9" width="2" height="1" fill="#f9761f"/>'
        '<rect x="5" y="9" width="4" height="1" fill="#ffc04d"/>'
        '<rect x="9" y="9" width="2" height="1" fill="#f9761f"/>'
        '<rect x="11" y="9" width="2" height="1" fill="#c9400a"/>'
        '<rect x="1" y="10" width="2" height="1" fill="#c9400a"/>'
        '<rect x="3" y="10" width="2" height="1" fill="#f9761f"/>'
        '<rect x="5" y="10" width="4" height="1" fill="#ffc04d"/>'
        '<rect x="9" y="10" width="2" height="1" fill="#f9761f"/>'
        '<rect x="11" y="10" width="2" height="1" fill="#c9400a"/>'
        '<rect x="2" y="11" width="2" height="1" fill="#c9400a"/>'
        '<rect x="4" y="11" width="2" height="1" fill="#f9761f"/>'
        '<rect x="6" y="11" width="2" height="1" fill="#ffc04d"/>'
        '<rect x="8" y="11" width="2" height="1" fill="#f9761f"/>'
        '<rect x="10" y="11" width="2" height="1" fill="#c9400a"/>'
        '<rect x="3" y="12" width="3" height="1" fill="#c9400a"/>'
        '<rect x="6" y="12" width="2" height="1" fill="#f9761f"/>'
        '<rect x="8" y="12" width="3" height="1" fill="#c9400a"/>'
        '<rect x="5" y="13" width="4" height="1" fill="#c9400a"/>'
        '</svg>')

SUN = ('<svg class="sun" viewBox="0 0 24 24" aria-hidden="true" focusable="false" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round">'
       '<circle cx="12" cy="12" r="4.5"/><path d="M12 1.5v2.5M12 20v2.5M1.5 12H4M20 12h2.5M4.6 4.6l1.8 1.8M17.6 17.6l1.8 1.8M4.6 19.4l1.8-1.8M17.6 6.4l1.8-1.8"/></svg>')
MOON = ('<svg class="moon" viewBox="0 0 24 24" aria-hidden="true" focusable="false" fill="currentColor">'
        '<path d="M20.5 14.6A8.6 8.6 0 0 1 9.4 3.5a8.6 8.6 0 1 0 11.1 11.1z"/></svg>')

# The main parts of the site, in header order.
NAV = [
    ("download.html", "Download"),
    ("docs/index.html", "Help"),
    ("whats-new.html", "What's new"),
    ("wrapped/index.html", "Wrapped"),
    ("review-demo/index.html", "Reviewers"),
]

FOOT_NAV = [
    ("index.html", "Home"),
    ("download.html", "Download"),
    ("docs/index.html", "Help"),
    ("docs/commands.html", "Commands"),
    ("docs/privacy.html", "Privacy"),
    ("whats-new.html", "What's new"),
    ("wrapped/index.html", "Ember Wrapped"),
    ("review-demo/index.html", "Reviewer demo"),
]


def esc(s):
    return html.escape(s, quote=True)


def root_of(path):
    return "../" * path.count("/")


def _current(path, href):
    if href == "docs/index.html":
        return path.startswith("docs/")
    return path == href


def head(path, title, desc, share):
    """Everything a page's <head> needs from the site. `share` names the
    picture in assets/share/ that link previews show."""
    root = root_of(path)
    img = f"{SITE_URL}assets/share/{share}.png"
    # The home page's header is orange, in light and dark.
    theme = '<meta name="theme-color" content="#ff8c37">' if path == "index.html" else (
        '<meta name="theme-color" content="#ffffff" media="(prefers-color-scheme: light)">\n'
        '<meta name="theme-color" content="#17171d" media="(prefers-color-scheme: dark)">')
    url = SITE_URL + ("" if path == "index.html" else path)
    return f'''<title>{esc(title)}</title>
<meta name="description" content="{esc(desc)}">
<meta name="claude:search" content="{esc(desc)}">
{theme}
<meta property="og:type" content="website">
<meta property="og:site_name" content="Ember">
<meta property="og:title" content="{esc(title)}">
<meta property="og:description" content="{esc(desc)}">
<meta property="og:url" content="{esc(url)}">
<meta property="og:image" content="{esc(img)}">
<meta property="og:image:width" content="1200">
<meta property="og:image:height" content="630">
<meta property="og:image:alt" content="{esc(title)}">
<meta name="twitter:card" content="summary_large_image">
<link rel="icon" href="{root}assets/favicon.svg" type="image/svg+xml">
<link rel="stylesheet" href="{root}assets/site.css">
<script src="{root}assets/theme.js"></script>'''


def top(path, skip="#content", skip_label="Skip to content"):
    root = root_of(path)
    nav = ''.join(
        f'<a href="{root}{href}"{" aria-current=page" if _current(path, href) else ""}>{label}</a>'
        for href, label in NAV)
    return f'''<a class="site-skip" href="{skip}">{skip_label}</a>
<header class="site-head">
 <div class="site-bar">
  <a class="site-brand" href="{root}index.html"{" aria-current=page" if path == "index.html" else ""}>{MARK}ember</a>
  <nav class="site-nav" aria-label="Site">{nav}</nav>
  <div class="site-find" role="search">
   <label for="site-q" class="site-hide">Search the Ember website</label>
   <input id="site-q" type="search" placeholder="Search Ember" autocomplete="off" spellcheck="false" role="combobox" aria-expanded="false" aria-controls="site-hits" aria-autocomplete="list">
   <kbd aria-hidden="true">/</kbd>
   <div id="site-hits" class="site-hits" role="listbox" aria-label="Search results"></div>
  </div>
  <button class="site-theme" type="button" aria-pressed="false" aria-label="Dark mode" title="Switch light and dark">{SUN}{MOON}</button>
 </div>
</header>'''


def foot(path):
    root = root_of(path)
    nav = ''.join(f'<a href="{root}{href}">{label}</a>' for href, label in FOOT_NAV)
    return f'''<footer class="site-foot">
 <div class="site-in">
  <a class="site-brand" href="{root}index.html">{MARK}ember</a>
  <nav aria-label="Footer">{nav}<a href="{REPO}">Source on GitHub</a></nav>
  <p>Ember is open source (AGPL-3.0). It was built for Hack Club's AI time tracking bounty but isn't run by Hack Club. This website has no cookies or tracking. It remembers light or dark and which computer you picked, in your own browser.</p>
 </div>
</footer>'''


def scripts(path, extra=()):
    root = root_of(path)
    out = [f'<script src="{root}assets/site.js"></script>']
    out += [f'<script src="{root}{s}"></script>' for s in extra]
    return "\n".join(out)


def frame(path, title, desc, content, share="home", css=(), js=(), body_class=""):
    """A whole page. `content` is everything between header and footer,
    including its <main id="content">. Paths in css/js are from the site root."""
    root = root_of(path)
    links = ''.join(f'\n<link rel="stylesheet" href="{root}{c}">' for c in css)
    cls = f' class="{body_class}"' if body_class else ""
    return f'''<!DOCTYPE html>
<html lang="en" data-root="{root}">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
{head(path, title, desc, share)}{links}
</head>
<body{cls}>
{top(path)}
{content}
{foot(path)}
{scripts(path, js)}
</body>
</html>
'''


# ---------- Help pages ----------

SECTIONS = [
    ("docs/index.html", "Start here"),
    ("docs/tools/index.html", "Tools"),
    ("docs/app.html", "Desktop app"),
    ("docs/time.html", "How time counts"),
    ("docs/privacy.html", "Privacy"),
    ("docs/organizers.html", "For organizers"),
    ("docs/commands.html", "Commands"),
    ("docs/faq.html", "FAQ and fixes"),
]


def cmd(text, note=None):
    """A command row with a Copy button. `text` is plain text."""
    out = f'<div class="cmd"><pre><code>{esc(text)}</code></pre><button type="button" aria-label="Copy command">Copy</button></div>'
    if note:
        out += f'<p class="out">{note}</p>'
    return out


def os_tabs(gid, mac, win, linux):
    """Mac / Windows / Linux tab group. Each value is HTML."""
    tabs = [("mac", "Mac", mac), ("win", "Windows", win), ("linux", "Linux", linux)]
    hd = ''.join(
        f'<button type="button" role="tab" id="{gid}-{k}" data-os="{k}" aria-controls="{gid}-{k}-p" aria-selected="false">{label}</button>'
        for k, label, _ in tabs)
    panes = ''.join(
        f'<div role="tabpanel" id="{gid}-{k}-p" aria-labelledby="{gid}-{k}" tabindex="0">{body}</div>'
        for k, _, body in tabs)
    return f'<div data-os-group><div class="os" role="tablist" aria-label="Your computer">{hd}</div>{panes}</div>'


def sub_nav(path, items, label):
    """The second band under the header: a section's own pages or parts."""
    root = root_of(path)

    def cur(href):
        return href == path or (href == "docs/tools/index.html" and path.startswith("docs/tools/"))
    links = ''.join(
        f'<a href="{href if href.startswith("#") else root + href}"{" aria-current=page" if cur(href) else ""}>{text}</a>'
        for href, text in items)
    return f'<nav class="site-sub" aria-label="{esc(label)}"><div class="site-sub-in">{links}</div></nav>'


def page(path, title, search_desc, body, toc=None, wide=False, hero="", scripts=()):
    """A help page. `path` is inside docs/ ("time.html"); script paths are
    from the site root."""
    path = "docs/" + path
    toc_html = ""
    if toc:
        toc_html = '<nav class="toc" aria-label="On this page"><b>On this page</b>' + ''.join(
            f'<a href="#{i}">{esc(l)}</a>' for i, l in toc) + '</nav>'
    full_title = "Ember help" if path == "docs/index.html" else f"{title} · Ember help"
    grid = "docs-grid" + (" wide" if wide or not toc else "")
    inner = f'''<div class="{grid}">
{toc_html}
<article>
{body}
</article>
</div>'''
    # The hero sits inside <main>, so the page's h1 is where "Skip to content" lands.
    content = f'''{sub_nav(path, SECTIONS, "Help sections")}
<main id="content" tabindex="-1">
{hero}
{inner}
</main>'''
    return frame(path, full_title, search_desc, content, share="help",
                 css=("docs/assets/docs.css",), js=scripts,
                 body_class="docs")
