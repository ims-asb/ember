"""Shared page frame for the Ember help site. Run build.py, not this file."""
import html

MARK = ('<svg viewBox="0 0 100 100" aria-hidden="true" fill="currentColor">'
        '<rect x="10" y="12" width="20" height="76" rx="5"/>'
        '<rect x="10" y="12" width="56" height="20" rx="5"/><rect x="72" y="12" width="18" height="20" rx="5"/>'
        '<rect x="10" y="40" width="62" height="20" rx="5"/>'
        '<rect x="10" y="68" width="80" height="20" rx="5"/></svg>')

SECTIONS = [
    ("index.html", "Start here"),
    ("tools/index.html", "Tools"),
    ("time.html", "How time counts"),
    ("privacy.html", "Privacy"),
    ("organizers.html", "For organizers"),
    ("commands.html", "Commands"),
    ("faq.html", "FAQ and fixes"),
]


def esc(s):
    return html.escape(s, quote=True)


_n = [0]


def cmd(text, note=None):
    """A command row with a Copy button. `text` is plain text."""
    _n[0] += 1
    out = f'<div class="cmd"><pre><code>{esc(text)}</code></pre><button type="button" aria-label="Copy command">Copy</button></div>'
    if note:
        out += f'<p class="out">{note}</p>'
    return out


def os_tabs(gid, mac, win, linux):
    """Mac / Windows / Linux tab group. Each value is HTML."""
    tabs = [("mac", "Mac", mac), ("win", "Windows", win), ("linux", "Linux", linux)]
    head = ''.join(
        f'<button type="button" role="tab" id="{gid}-{k}" data-os="{k}" aria-controls="{gid}-{k}-p" aria-selected="false">{label}</button>'
        for k, label, _ in tabs)
    panes = ''.join(
        f'<div role="tabpanel" id="{gid}-{k}-p" aria-labelledby="{gid}-{k}" tabindex="0">{body}</div>'
        for k, _, body in tabs)
    return f'<div data-os-group><div class="os" role="tablist" aria-label="Your computer">{head}</div>{panes}</div>'


def page(path, title, search_desc, body, toc=None, wide=False, hero="", scripts=()):
    depth = path.count("/")
    root = "../" * depth
    current = path
    nav = ''.join(
        f'<a href="{root}{href}"{" aria-current=page" if href == current or (href == "tools/index.html" and path.startswith("tools/")) else ""}>{label}</a>'
        for href, label in SECTIONS)
    toc_html = ""
    if toc:
        toc_html = '<nav class="toc" aria-label="On this page"><b>On this page</b>' + ''.join(
            f'<a href="#{i}">{esc(l)}</a>' for i, l in toc) + '</nav>'
    extra = ''.join(f'<script src="{root}assets/{s}"></script>' for s in scripts)
    full_title = "Ember help" if path == "index.html" else f"{title} · Ember help"
    return f'''<!DOCTYPE html>
<html lang="en" data-root="{root}">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{esc(full_title)}</title>
<meta name="claude:search" content="{esc(search_desc)}">
<meta name="theme-color" content="#ff8c37">
<link rel="icon" href="{root}assets/favicon.svg" type="image/svg+xml">
<link rel="stylesheet" href="{root}assets/style.css">
</head>
<body>
<a class="skip" href="#content">Skip to content</a>
<header class="top">
 <div class="bar">
  <a class="brand" href="{root}index.html">{MARK}ember <small>help</small></a>
  <div class="find" role="search">
   <label for="q" class="skip">Search the help pages</label>
   <input id="q" type="search" placeholder="Search help" autocomplete="off" role="combobox" aria-expanded="false" aria-controls="hits" aria-autocomplete="list">
   <kbd aria-hidden="true">/</kbd>
   <div id="hits" class="hits" role="listbox" aria-label="Search results"></div>
  </div>
 </div>
 <nav class="sections" aria-label="Sections"><div class="row">{nav}</div></nav>
</header>
{hero}
<main id="content" class="{"wide" if wide or not toc else ""}" tabindex="-1">
{toc_html}
<article>
{body}
</article>
</main>
<footer><div class="row">{MARK}<span>Ember help, written from the code on <code>main</code> of <a href="https://github.com/ims-asb/ember">ims-asb/ember</a>. Ember is AGPL-3.0.</span></div></footer>
<script src="{root}assets/search-index.js"></script>
<script src="{root}assets/site.js"></script>
{extra}
</body>
</html>
'''
