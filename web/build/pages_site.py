"""The site's own pages: home, download, what's new and 404.

Release facts come from release.json (a snapshot of the latest GitHub release,
refreshed by fetch_release.py). Everything else here is checked against main
by hand; the what's new list names each pull request it came from.
"""
import json
import os

import example_week
from layout import MARK, REPO, SITE_URL, cmd, esc, frame, os_tabs

HERE = os.path.dirname(os.path.abspath(__file__))
INSTALL_SH = "curl -fsSL https://raw.githubusercontent.com/ims-asb/ember/main/scripts/install.sh | sh"
INSTALL_PS = "irm https://raw.githubusercontent.com/ims-asb/ember/main/scripts/install.ps1 | iex"
CARGO = "cargo install --git https://github.com/ims-asb/ember ember"


def release():
    with open(os.path.join(HERE, "release.json")) as f:
        return json.load(f)


def pr(n):
    return f'<a href="{REPO}/pull/{n}">#{n}</a>'


# ---------- Home ----------

# Every tool with a help page: (page, name).
TOOLS = [
    ("claude-code", "Claude Code"), ("codex", "Codex"), ("cursor", "Cursor"), ("copilot", "GitHub Copilot"),
    ("gemini", "Gemini CLI"), ("opencode", "opencode"), ("qwen", "Qwen Code"), ("amp", "Amp"),
    ("antigravity", "Antigravity"), ("droid", "Factory Droid"), ("windsurf", "Windsurf"), ("cline", "Cline, Roo Code, Kilo Code"),
    ("pi", "Pi"), ("hermes", "Hermes Agent"), ("freebuff", "Freebuff"), ("junie", "JetBrains Junie CLI"),
    ("kilo", "Kilo Code CLI"), ("browser", "ChatGPT and Claude web chats"), ("ssh", "AI tools over SSH"), ("git", "git commits"),
]


# What the home page tells a program organizer. Each line has to be true of
# the server that is running, not only of main.
CHECKS = [
    ("The AI running on its own", "Shown apart and never counted."),
    ("\u201cContinue\u201d, again and again", "A short prompt like that can claim one minute at most."),
    ("Hours claimed too high", "The server counts again with the same rules and holds the claim."),
    ("An edited log", "Every entry is chained to the one before, so a change shows."),
    ("The same minutes sent twice", "They count once across all of a person's receipts."),
    ("Prompts sent in a loop", "The receipt is held until a reviewer has looked."),
]
SERVER = "https://ember.luke1i.hackclub.app"
STEPS = [
    ("Members sign in before they build", f"ember login --browser --server {SERVER}",
     "Only time the server sees within 6 hours is verified. There is no timer to start or stop."),
    ("They send you a link", "ember receipt --submit --hours 168",
     "Run inside the project. This one covers the last week."),
    ("You check it and approve", "",
     "The link opens in a browser. A receipt with no holds has text ready to paste into your Airtable."),
]

# The two lists under "What gets sent".
SENT = ["When you worked, and on which project", "How many prompts you sent",
        "Commit titles, only in a receipt", "Your time zone and a random device ID"]
STAYS = ["Your prompts and the AI's replies", "Your code", "File names and paths", "Which keys you press"]


def dur(minutes):
    return f"{minutes // 60} h {minutes % 60} m" if minutes >= 60 else f"{minutes} m"


def day_row(i, day, last):
    bars = "".join(
        f'<i class="{kind}" style="left:{a / 14.4:.2f}%;width:{(b - a) / 14.4:.2f}%"></i>'
        for kind in ("ai", "you") for a, b in day[kind])
    return (f'<li><button type="button" data-day="{i}" aria-pressed="{"true" if last else "false"}">'
            f'<b><span class="full">{day["name"]}</span><span class="short">{day["name"][:3]}</span></b>'
            f'<span class="mini" aria-hidden="true">{bars}</span><em>{dur(day["credited"])}</em></button></li>')


def counted(day):
    return f'counted on {day["name"]}. {dur(day["alone"])} of the AI running alone is not.'


def home():
    week = example_week.days()
    today = week[-1]
    rows = "".join(day_row(i, d, i == len(week) - 1) for i, d in enumerate(week))
    data = json.dumps(week, separators=(",", ":"))
    checks = "".join(f"<li><b>{what}</b><span>{then}</span></li>" for what, then in CHECKS)
    steps = step_rows(STEPS)
    tools = "".join(f'<li><a href="docs/tools/{slug}.html">{name}</a></li>' for slug, name in TOOLS)
    sent, stays = ("".join(f"<li>{text}</li>" for text in rows_) for rows_ in (SENT, STAYS))
    content = f'''<main id="content" class="home" tabindex="-1">
<section class="h-in h-top" aria-labelledby="h-title">
 <div>
  <h1 id="h-title">Show you did it</h1>
  <p class="h-lead">Hour tracking for YSWS programs. Only a person's own time counts, and the server counts it again before you see it.</p>
  <p class="h-cta"><a class="h-btn" href="organizers.html">Use it in your program</a><a href="review-demo/index.html">Try the reviewer demo</a></p>
 </div>
 <div class="h-total">
  <p class="h-tag">Example hours</p>
  <p class="h-big" id="big">{dur(today["credited"])}</p>
  <p class="h-sub" id="sub">{counted(today)}</p>
 </div>
</section>

<div class="h-in h-stage">
 <canvas id="strip" role="img" aria-label="An example day as a 24 hour strip. Solid orange is the person's own time, stripes are the AI working alone."></canvas>
 <div class="h-player"><button id="play" type="button">Play the day</button><time id="clock">24:00</time><input id="seek" type="range" min="0" max="1440" value="1440" aria-label="Move through the day"></div>
 <ul class="h-key"><li><i></i>you</li><li class="ai"><i></i>AI alone, not counted</li><li><a href="docs/time.html">Counting rules</a></li></ul>
</div>

<section class="h-in h-sec" aria-labelledby="week-title">
 <h2 id="week-title">One member's week</h2>
 <ul class="h-days">{rows}</ul>
 <p class="h-fine">These hours are an example, not a real person's.</p>
</section>

<section class="h-in h-sec" id="accuracy" aria-labelledby="accuracy-title">
 <h2 id="accuracy-title">Accurate hours</h2>
 <ul class="h-rows">{checks}</ul>
 <p class="h-after">It can't prove who sat at the keyboard, so a reviewer still decides. <a href="docs/time.html">Counting rules</a> <a href="docs/organizers.html#holds">What gets held</a></p>
</section>

<section class="h-in h-sec" id="program" aria-labelledby="program-title">
 <h2 id="program-title">In your program</h2>
 <ol class="h-rows h-steps">{steps}</ol>
 <p class="h-after">Approve and reject buttons and weekly totals need your program added on the server. <a href="docs/organizers.html#run">How that works</a></p>
</section>

<section class="h-in h-sec" id="privacy" aria-labelledby="privacy-title">
 <h2 id="privacy-title">What gets sent</h2>
 <p>Nothing, until you sign in. <a href="docs/privacy.html">The full list</a></p>
 <div class="h-lists">
  <div><h3>Sent to the server</h3><ul>{sent}</ul></div>
  <div><h3>Stays on your computer</h3><ul>{stays}</ul></div>
 </div>
</section>

<section class="h-in h-sec" id="tools" aria-labelledby="tools-title">
 <h2 id="tools-title">Works with</h2>
 <ul class="h-tools">{tools}</ul>
</section>

<section class="h-in h-sec h-end" aria-labelledby="end-title">
 <h2 id="end-title">Use Ember in your program</h2>
 <p>Free and open source. Members can be on Mac, Windows or Linux.</p>
 <p class="h-cta"><a class="h-btn" href="organizers.html">For organizers</a><a href="download.html">Building something? Download Ember</a></p>
</section>
<script type="application/json" id="week-data">{data}</script>
</main>'''
    return frame("index.html", "Ember: show you did it",
                 "Hour tracking for YSWS programs. Ember counts a person's own time building with AI, leaves out the AI running alone, and gives reviewers a receipt the server has checked.",
                 content, share="home", css=("assets/home.css",), js=("assets/home.js",),
                 body_class="page-home")


# ---------- For organizers ----------

ORGANIZER_STEPS = [
    ("Members install it", "", 'One download for Mac, Windows or Linux, from <a href="download.html">the download page</a>.'),
    (STEPS[0][0], STEPS[0][1], "Only time the server sees within 6 hours is verified."),
    (STEPS[1][0], STEPS[1][1], STEPS[1][2]),
    ("You read it", "", "It opens in any browser. Look at the holds and notes, then check that the commits match their repository."),
    ("You paste the justification", "",
     "A receipt with no holds has text for the \u201cOptional - Override Hours Spent Justification\u201d field in your Airtable."),
]

# The two receipts in build/samples are the server's own pages, filled with
# made-up work. The numbers below are the ones on them.
SAMPLES = [
    ("clean", "A clean receipt", "1 h 01 m verified. 1 h 16 m of the AI running alone is left out."),
    ("held", "A held receipt", "0 m verified. Its prompts are all one length and arrive once a minute."),
]


def step_rows(steps):
    return "".join(
        f'<li><b>{what}</b><div>{f"<code>{command}</code>" if command else ""}<span>{note}</span></div></li>'
        for what, command, note in steps)


def organizers_page():
    samples = "".join(
        f'<li><b><a href="samples/{slug}.html">{name}</a></b><span>{what}</span></li>' for slug, name, what in SAMPLES)
    content = f'''<main id="content" class="home" tabindex="-1">
<section class="h-in h-top" aria-labelledby="h-title">
 <div>
  <h1 id="h-title">For organizers</h1>
  <p class="h-lead">Set Ember up for a YSWS program, and see what you get back.</p>
  <p class="h-cta"><a class="h-btn" href="samples/clean.html">Open a sample receipt</a><a href="review-demo/index.html">Try the reviewer demo</a></p>
 </div>
</section>

<section class="h-in h-sec" id="setup" aria-labelledby="setup-title">
 <h2 id="setup-title">Set it up</h2>
 <ol class="h-rows h-steps">{step_rows(ORGANIZER_STEPS)}</ol>
</section>

<section class="h-in h-sec" id="samples" aria-labelledby="samples-title">
 <h2 id="samples-title">Sample receipts</h2>
 <ul class="h-rows">{samples}</ul>
</section>

<section class="h-in h-sec h-end" id="queue" aria-labelledby="queue-title">
 <h2 id="queue-title">A review queue</h2>
 <p>Add your program on the server and reviewers get pages to approve, reject, release a hold, add hardware hours and download a CSV. They work on a phone.</p>
 <p class="h-after"><a href="docs/organizers.html#run">How to add a program</a> <a href="docs/organizers.html#holds">What gets held</a></p>
</section>
</main>'''
    return frame("organizers.html", "Ember for organizers",
                 "How to set Ember up for a YSWS program: what members run, what you check, two sample receipts and the review queue.",
                 content, share="home", css=("assets/home.css",), body_class="page-home")


def sample_receipt(slug):
    """One of the sample receipts, styled as the server styles it."""
    with open(os.path.join(HERE, "samples", f"{slug}.html"), encoding="utf-8") as f:
        receipt = f.read()
    name = next(n for s, n, _ in SAMPLES if s == slug)
    other, other_name = next((s, n) for s, n, _ in SAMPLES if s != slug)
    desc = f"{name} from Ember, filled with made-up work, as a program reviewer sees it."
    return f'''<!DOCTYPE html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Sample: {name.lower()} · Ember</title>
<meta name="description" content="{desc}">
<meta name="claude:search" content="{desc}">
<meta property="og:image" content="{SITE_URL}assets/share/home.png">
<link rel="icon" href="../assets/favicon.svg" type="image/svg+xml">
<link rel="stylesheet" href="../assets/receipt.css"></head><body>
<header class="site"><a href="../index.html">{MARK}ember</a><nav><a href="../organizers.html">For organizers</a></nav></header>
<main>
<p class="sample-note">A sample with made-up work. <a href="{other}.html">See {other_name.lower()}</a></p>
{receipt}</main>
<footer><p class="muted"><a href="{REPO}">Source code</a> (AGPL-3.0)</p></footer>
</body></html>
'''


# ---------- Download ----------

PLATFORMS = [
    # (os, arch, label, asset name)
    ("mac", "arm64", "Mac with an Apple chip (M1 and newer)", "ember-macos-arm64"),
    ("mac", "x86_64", "Mac with an Intel chip", "ember-macos-x86_64"),
    ("win", "x86_64", "Windows x64 (Intel or AMD)", "ember-windows-x86_64.exe"),
    ("win", "arm64", "Windows ARM64", "ember-windows-arm64.exe"),
    ("linux", "x86_64", "Linux x64 (Intel or AMD)", "ember-linux-x86_64"),
    ("linux", "arm64", "Linux ARM64", "ember-linux-arm64"),
]


def _size(n):
    return f"{n / 1_000_000:.1f} MB"


def file_rows(rel, os_key):
    have = {a["name"]: a for a in rel["assets"]}
    rows = []
    for o, arch, label, name in PLATFORMS:
        if o != os_key:
            continue
        a = have.get(name)
        if a:
            rows.append(f'<li data-arch="{arch}"><a href="{esc(a["url"])}">{esc(label)}</a> <span class="dl-meta">{esc(name)}, {_size(a["size"])}</span></li>')
        else:
            rows.append(f'<li data-arch="{arch}" class="dl-missing"><span>{esc(label)}</span> <span class="dl-meta">No file in {esc(rel["tag"])}. <a href="#source">Build it from source</a>.</span></li>')
    return "<ul class=\"dl-files\">" + "".join(rows) + "</ul>"


APP_FILES = [
    ("Mac with an Apple chip", "ember-app-macos-arm64.dmg"),
    ("Mac with an Intel chip", "ember-app-macos-x86_64.dmg"),
    ("Windows x64 (Intel or AMD)", "ember-app-windows-x86_64.msi"),
    ("Linux x64 (Intel or AMD)", "ember-app-linux-x86_64.AppImage"),
]


# The one big button: which installer each computer gets, and what happens next.
# (id, button text, asset name, what to do with the file)
APP_GET = [
    ("mac", "Download Ember for Mac", "ember-app-macos-arm64.dmg",
     "Open the file and drag Ember into Applications. The first time, macOS says it can't check Ember: "
     "click <b>Done</b>, open <b>System Settings, Privacy &amp; Security</b> and click <b>Open Anyway</b>."),
    ("mac-x86_64", "Download Ember for an Intel Mac", "ember-app-macos-x86_64.dmg",
     "Open the file and drag Ember into Applications. The first time, macOS says it can't check Ember: "
     "click <b>Done</b>, open <b>System Settings, Privacy &amp; Security</b> and click <b>Open Anyway</b>."),
    ("win", "Download Ember for Windows", "ember-app-windows-x86_64.msi",
     "Open the file. If Windows says it protected your PC, click <b>More info</b>, then <b>Run anyway</b>."),
    ("linux", "Download Ember for Linux", "ember-app-linux-x86_64.AppImage",
     "Make the file runnable (<code>chmod +x</code>) and open it. It needs FUSE 2 (<code>libfuse2</code>)."),
]


def app_button(rel):
    """A button per computer, all hidden until the page knows which one you're
    on. Without that (or without a file for yours) the list below is offered."""
    have = {a["name"]: a for a in rel["assets"]}
    out = ['<div class="dl-get" id="dl-get-any"><p><a class="btn" href="#dl-app">Download Ember</a></p></div>']
    for key, text, name, after in APP_GET:
        a = have.get(name)
        if not a:
            continue
        intel = have.get("ember-app-macos-x86_64.dmg")
        other = (f' <span class="dl-intel">Older Mac with an Intel chip (Apple menu, About This Mac)? <a href="{esc(intel["url"])}">Get this one</a>.</span>'
                 if key == "mac" and intel else "")
        out.append(f'<div class="dl-get" id="dl-get-{key}" hidden><p><a class="btn" href="{esc(a["url"])}">{esc(text)}</a></p>'
                   f'<p class="dl-after">{after}{other}</p></div>')
    return "".join(out)


def app_files(rel):
    """The desktop app's installers: links once the release has them."""
    have = {a["name"]: a for a in rel["assets"]}
    rows = []
    for label, name in APP_FILES:
        a = have.get(name)
        if a:
            rows.append(f'<li><a href="{esc(a["url"])}">{esc(label)}</a> <span class="dl-meta">{esc(name)}, {_size(a["size"])}</span></li>')
        else:
            rows.append(f'<li class="dl-missing"><span>{esc(label)}</span> <span class="dl-meta">{esc(name)}</span></li>')
    lead = "" if any(n in have for _, n in APP_FILES) else f"<p>Not in {esc(rel['tag'])}. The next release has these files.</p>"
    return f'{lead}<ul class="dl-files">{"".join(rows)}</ul>'


def download():
    rel = release()
    day = rel["published"][:10]
    sums = next((a for a in rel["assets"] if a["name"] == "SHA256SUMS"), None)
    mac = f'''<h3>Install with one command</h3>
<p>Open Terminal and paste this:</p>{cmd(INSTALL_SH)}
<p>It downloads the right file for your Mac, checks its hash against the release, and puts <code>ember</code> in <code>~/.local/bin</code>. It needs no admin rights. Read the script first if you like: it's short.</p>
<h3>Or get the file yourself</h3>{file_rows(rel, "mac")}
<p>Then make it runnable with <code>chmod +x</code> and move it to a folder on your <code>PATH</code>. The command above does both for you.</p>'''
    win = f'''<h3>Install with one command</h3>
<p>Open PowerShell and paste this:</p>{cmd(INSTALL_PS)}
<p>It downloads <code>ember-windows-x86_64.exe</code>, checks its hash against the release, puts it in <code>%LOCALAPPDATA%\\Ember\\bin</code> as <code>ember.exe</code>, and adds that folder to your PATH. Open a new terminal afterwards.</p>
<h3>Or get the file yourself</h3>{file_rows(rel, "win")}'''
    linux = f'''<h3>Install with one command</h3>
<p>Paste this into a terminal:</p>{cmd(INSTALL_SH)}
<p>It downloads the right file for your computer, checks its hash against the release, and puts <code>ember</code> in <code>~/.local/bin</code>. It needs no root. Read the script first if you like: it's short.</p>
<h3>Or get the file yourself</h3>{file_rows(rel, "linux")}
<p>Then make it runnable with <code>chmod +x</code> and move it to a folder on your <code>PATH</code>.</p>'''
    sums_line = (f'<a href="{esc(sums["url"])}">SHA256SUMS</a> lists a SHA256 hash for every file.' if sums
                 else 'This release has no SHA256SUMS file, so the install commands will stop.')
    content = f'''<main id="content" class="dl" tabindex="-1">
<section class="p-top" aria-labelledby="dl-title">
 <div class="p-in">
  <h1 id="dl-title">Download Ember</h1>
  <p class="p-lead">{esc(rel["name"])}, released {day}. <a href="{esc(rel["url"])}">Release page on GitHub</a>.</p>
  <p class="dl-detect" id="dl-detect" aria-live="polite">The desktop app for Mac, Windows and Linux. No terminal needed.</p>
  {app_button(rel)}
 </div>
</section>
<div class="p-in p-body">
<section aria-labelledby="dl-app">
<h2 id="dl-app" class="p-h2">All desktop app files</h2>
{app_files(rel)}
<p>The installers aren't signed with a paid certificate, so Mac and Windows warn you the first time. <a href="docs/app.html#install">How to get past that</a>. <a href="docs/app.html">What the app does</a>.</p>
</section>

<section aria-labelledby="dl-pick">
<h2 id="dl-pick" class="p-h2">Or use the terminal</h2>
<p>Just the CLI. Your system won't warn you about this one.</p>
{os_tabs("dl", mac, win, linux)}
</section>

<section aria-labelledby="dl-next">
<h2 id="dl-next" class="p-h2">After a terminal install</h2>
<ol class="p-steps">
<li><p>Connect the AI tools Ember finds. Without <code>--write</code> it only shows what it would change.</p>{cmd("ember setup all --write")}</li>
<li><p>Check that everything is in place. Each problem comes with a fix.</p>{cmd("ember doctor")}</li>
<li><p>Inside a project, let your own commits count too.</p>{cmd("ember setup git --write")}</li>
<li><p>Build as usual, then look at your time.</p>{cmd("ember report")}</li>
</ol>
<p>Signing in is only for a public profile and receipts. The help has the command, with the server's URL. <a href="docs/index.html#signin">Signing in</a>.</p>
</section>

<section aria-labelledby="dl-check">
<h2 id="dl-check" class="p-h2">Check a file</h2>
<p>{sums_line} Every file also has signed build provenance, so you can check it was built by Ember's own release workflow:</p>
{cmd("gh attestation verify ember-macos-arm64 --repo ims-asb/ember")}
<p>Use your file's name in place of <code>ember-macos-arm64</code>. You need the GitHub CLI, <code>gh</code>.</p>
</section>

<section aria-labelledby="source">
<h2 id="source" class="p-h2">Build from source</h2>
<p>For a computer with no file above, or to get changes newer than {esc(rel["tag"])}. You need <a href="https://rustup.rs">Rust</a>.</p>
{cmd(CARGO)}
</section>

<section aria-labelledby="dl-update">
<h2 id="dl-update" class="p-h2">Update or remove</h2>
<p><code>ember update</code> downloads the newest release, checks its hash and replaces itself. <code>ember update --check</code> only looks. If you installed with cargo, update with cargo. <a href="docs/index.html#uninstall">Removing Ember</a>.</p>
</section>
</div>
</main>'''
    data = json.dumps({"tag": rel["tag"], "have": [a["name"] for a in rel["assets"]]})
    content = content.replace('<main id="content" class="dl" tabindex="-1">', f'<main id="content" class="dl" tabindex="-1" data-release=\'{esc(data)}\'>')
    return frame("download.html", "Download · Ember",
                 f"Install Ember on Mac, Windows or Linux. {rel['name']}, with the files, hashes and the steps after installing.",
                 content, share="download", css=("assets/pages.css",), js=("assets/download.js",), body_class="page-dl")


# ---------- What's new ----------

V011 = [
    ("Desktop app", [
        ("Installers for Mac, Windows and Linux", "Ember in a window, with today's time, agents running now and setup buttons. There's a .dmg, .msi and .AppImage. <a href=\"docs/app.html\">More</a>.", [149]),
    ]),
    ("Count more of your work", [
        ("AI tools on a server", "If you run Claude Code, Codex or another AI tool on a server over SSH, Ember on your laptop can count that time too, with <code>ember remote add</code>. <a href=\"docs/tools/ssh.html\">How</a>.", [150]),
        ("ChatGPT and Claude in the browser", "The browser extension can count time you spend in ChatGPT and Claude web chats, once you tick them and pick a project. It never reads what you or the AI wrote. <a href=\"docs/tools/browser.html\">How</a>.", [145]),
        ("JetBrains Junie", "Junie CLI is tracked with hooks, and <code>ember setup all</code> finds it.", [146]),
        ("Code you type yourself", "With <code>ember auto on hand-edits</code>, Ember counts code you write by hand between prompts, after you used an AI tool in that repo. It's off until you turn it on, and it never counts what changed while an agent was working. <a href=\"docs/time.html#hand\">How</a>.", [152]),
        ("Cline CLI, Kilo CLI and older Hermes", "Runs from the Cline and Kilo CLIs count, and so do older Hermes Agent versions.", [158]),
    ]),
    ("See your time", [
        ("Why did this count?", "<code>ember explain --web</code> draws your week as a timeline with the rule behind each stretch. It's a private file on your computer. <a href=\"docs/commands.html#explain\">How</a>.", [153]),
        ("Move time to the right project", "<code>ember move</code> fixes work logged under the wrong project, without editing your log. <a href=\"docs/time.html#move\">How</a>.", [156]),
        ("Program boards, badges and a streak reminder", "Join your program's weekly board, get badges on your profile for days built and streaks, and let the desktop app remind you before a streak ends. <a href=\"docs/app.html#reminder\">The reminder</a>.", [157]),
        ("Weekly recap", "<code>ember recap</code> shows a week day by day and by project. The same view is on your server at <code>/recap/your-name</code>.", [160]),
        ("A year of days on your profile", "Your public profile shows a square for every day of the past year, darker when you logged more. Verified time per day stays private.", [148]),
        ("A badge for your README", "Your server can draw a badge with your verified hours, for one project or all of them.", [144]),
        ("Update notices and cost estimates", "Ember tells you, at most once a day, when a newer release is out, and you can turn that off. <code>ember tokens</code> also estimates cost per model at API list prices.", [155]),
    ]),
    ("Kindle timelapse", [
        ("A timelapse of your screen", "<code>ember kindle record</code> takes a screenshot every few seconds, with pause and resume, a low-CPU mode, optional camera pictures, a review page and a video. It all stays on your computer unless you choose to share the video.", [132, 134, 137, 138, 141]),
        ("Only the apps you choose", "<code>--app</code> pictures only the windows of the apps you name. Linux with X11 only for now.", [147]),
        ("A summary on your receipt", "<code>ember receipt --kindle NAME</code> adds the timelapse's times and counts to a receipt, with no pictures. It changes no hours.", [159]),
    ]),
    ("For reviewers and servers", [
        ("Releasing a hold", "A program reviewer who has looked at a held receipt can release the hold, with a written reason. The release counts only in that program, and it can be undone. Some holds, like a broken chain, can never be released. <a href=\"docs/organizers.html#release\">How</a>.", [151, 161, 166]),
        ("Reviewer checks and an audit log", "The server can point a reviewer at odd patterns in a receipt, like prompts on a timer, without changing anyone's hours. It also keeps a hash-chained audit log.", [142, 163]),
        ("Safer server upgrades", "The Nest server setup backs up the database and keeps the old server before it replaces it.", [162]),
        ("Backups, accessibility and a deploy checklist", "<code>ember-server backup</code> copies the database safely, server pages work better with screen readers, and there's a checklist for deploying.", [139]),
    ]),
    ("Fixes and tests", [
        ("Smaller things", "A rounder logo, more tests (honest users, server abuse and load), and quicker checks on PRs.", [125, 126, 133, 143, 164]),
    ]),
]

V010 = [
    ("Tracks your AI tools", "Hooks for Claude Code, Cursor, Copilot, Gemini CLI, opencode, Qwen Code, Amp, Antigravity, Factory Droid and Windsurf, and reading Codex, Cline, Roo Code, Kilo Code, Pi, Hermes Agent and Freebuff sessions with no setup.", [95]),
    ("Counts time by clear rules", "Gaps over two minutes are breaks, reading the AI's work counts for up to five minutes, short prompts like \"continue\" count less, and time the AI works alone never counts. <code>ember explain</code> shows a day rule by rule.", [108, 115]),
    ("Receipts reviewers can check", "<code>ember receipt --submit</code> sends a receipt with a hash chain, server seals, holds and notes, and a reviewer card.", [103]),
    ("Hackatime and WakaTime", "See your Hackatime totals next to Ember's, never added in, and point your WakaTime plugin at your Ember server.", [99, 102, 104, 105, 106]),
    ("Private by default", "You choose whether to show up on the public boards when you sign in, and <code>ember private on</code> hides a project's name.", [94]),
    ("Fixes before the release", "Safer syncs, no reused account IDs, the git hook in the right place, and caps that can't overflow.", [91, 100, 116, 117, 119, 120, 122, 123, 124]),
]


V012 = [
    ("Counting", [
        ("Typing while the agent runs", "A prompt you send while the AI is still working now counts the time it takes to type, up to a minute, instead of 15 seconds at most. The allowance for it runs low without edits, tests or commits. <a href=\"docs/time.html#rules\">The rules</a>.", [169]),
        ("Reading and coding by hand", "Using the keyboard or mouse in a terminal, editor or AI app counts while you use an AI tool and for 30 minutes after. It's on by default once Ember has told you, and <code>ember auto off activity</code> turns it off. <a href=\"docs/privacy.html#activity\">What it looks at</a>.", [193]),
        ("Claude Code counted more exactly", "Messages it sends to itself no longer count as your prompts, answering its questions and plans counts as your time, Esc ends the run, and work in a git worktree goes to the real project.", [174]),
        ("Other AI tools counted more exactly", "The same kind of fixes for Copilot, Codex, Gemini CLI, Qwen Code, opencode, Kilo, Hermes, Cline, Cursor and Antigravity, with a benchmark anyone can rerun.", [186]),
        ("One total with Hackatime", "If you also code by hand, <code>ember auto on hackatime</code> adds the Hackatime time Ember didn't see and shows one total, with no minute counted twice. It's off until you say yes, and it's never verified time.", [177]),
    ]),
    ("Profiles and tools", [
        ("Profiles worth sharing", "Your profile leads with verified time, has a Share button, and each project gets its own preview card.", [172]),
        ("Browser extension on Windows", "<code>ember setup browser --write</code> now works on Windows too, and <code>--remove</code> takes it out. <a href=\"docs/tools/browser.html\">How</a>.", [178]),
    ]),
    ("For programs and reviewers", [
        ("Review a pile of receipts quickly", "A waiting list across every week, one receipt per page, batch approval of receipts with no holds or notes, and a CSV of what was approved.", [173]),
        ("Reviewer text and approved projects", "The program API gives the justification text to paste, and the server can list approved projects as a CSV.", [179]),
        ("Accept Ember kit", "Ready-made code to take Ember receipts in your program's own submissions: JavaScript, Python, a GitHub Action, an Airtable script and a sample site. <a href=\"https://github.com/ims-asb/ember/tree/main/kit\">The kit</a>.", [176]),
    ]),
]

V013 = [
    ("For you", [
        ("One-click setup", "The desktop app's welcome screen says what Ember records, then one button sets up your tools and another signs you in with Hack Club. <code>ember login --browser</code> knows the public server; a program with its own server still gives you its URL.", [199]),
        ("Art apps", "<code>ember apps add blender</code> counts your time in art apps you choose, like Blender, Krita, Aseprite or GIMP. <a href=\"docs/commands.html#apps\">How</a>.", [192, 214]),
        ("A progress bar", "The installers and <code>ember update</code> show how far the download is.", [199]),
    ]),
    ("Fixes", [
        ("The Windows app no longer freezes", "It could sit on a blank screen for many seconds.", [214]),
        ("Signing in from the terminal or app", "The Hack Club button now works in Chrome and Edge.", [209]),
        ("Clear about what is public", "The question at sign-in says that your profile page is public whether or not you join the leaderboard.", [221]),
    ]),
    ("For servers and reviewers", [
        ("Safer to run in public", "Restoring from a backup, limits on storage, and ways to notice when the server is down.", [201, 205]),
        ("Holds for unusual activity", "Keyboard and mouse time or test runs with no AI use near them are held for a reviewer.", [202]),
        ("Server pages on big screens", "Pages fill wide screens, and the leaderboard shows open places instead of a blank page.", [203]),
    ]),
]

V014 = [
    ("Count more of your work", [
        ("Coding by hand with no AI", "Time counts from your first saved change or commit until 10 minutes after the last one, in git repos Ember knows. It's on by default, but only after Ember has told you. <code>ember auto off hand-coding</code> stops it. <a href=\"docs/time.html#hand\">How</a>.", [224]),
        ("Windows + WSL", "AI tools you run inside WSL count on the same timeline as Windows, with <code>ember wsl add</code>. <a href=\"docs/commands.html#wsl\">How</a>.", [222]),
        ("Linux on Wayland", "Reading and coding by hand count on recent versions of KDE Plasma, Sway and labwc. GNOME 45 and newer needs a small extension: <code>ember auto on activity</code>.", [225]),
        ("Servers over SSH", "Ember notices when you use a server and offers to set it up. It shows what it would do first. <a href=\"docs/tools/ssh.html\">More</a>.", [218]),
        ("Godot plugin", "Counts script edits, scene edits and plays. <a href=\"https://github.com/ims-asb/ember/tree/main/editors/godot\">The plugin</a>.", [223]),
    ]),
    ("Hackatime", [
        ("Hackatime keeps working next to Ember", "<code>ember wakatime on</code> now sends your editor time to both. If you turned it on in v0.1.3 or older, run it again. <a href=\"docs/tools/wakatime.html\">More</a>.", [220]),
        ("One total by default", "Adding Hackatime's time starts a day after Ember tells you about it. Projects only Hackatime has show as \"Private project\".", [224]),
    ]),
    ("App and updates", [
        ("Ember updates itself", "About once a day, after it has told you, and only to full releases that have been out for a day. <code>ember update --auto off</code> stops it. The desktop app still updates with its installer.", [228]),
        ("Timelapses in the desktop app", "Start, pause, watch and make a video. They stay on your computer.", [212]),
        ("Share a timelapse", "<code>ember kindle share</code> puts the video behind a link, if your Ember server has that switched on.", [217]),
    ]),
    ("For reviewers", [
        ("Projects worked on side by side", "Receipts from projects worked on at the same time are compared with each other.", [227]),
    ]),
]

V020 = [
    ("Set up", [
        ("One-step setup", "<code>ember setup</code> finds your AI tools and editors, asks, then adds hooks and Ember's editor plugins and offers sign-in. The install script runs it for you.", [238]),
        ("A clearer first receipt", "Setup says to sign in before you start, and <code>ember receipt</code> says how much of what you sent was verified.", [250]),
    ]),
    ("Count more of your work", [
        ("Trying your own game or app", "After you leave a coding app, a program you run from a repository you've used AI in counts for up to 10 minutes while you use it. Receipts show how much of your time this was.", [271, 273, 277, 279]),
        ("Looking things up", "While the AI works, up to 30 seconds in the browser counts after you leave your editor or terminal.", [286]),
        ("More terminals", "Sakura, QTerminal, Tilix, Yakuake and others that counted nothing now count.", [278]),
        ("Typing in JetBrains and Godot", "Code you type by hand counts. Before, only runs did.", [240]),
    ]),
    ("Count it more exactly", [
        ("Tested against real AI tools", "Eight miscounts fixed. Copilot, Gemini, Qwen, opencode and Kilo need <code>ember setup all --write</code> once more.", [285]),
        ("Second screen", "Scrolling a chat or video on your other screen while the AI works no longer counts.", [241]),
        ("A quicker look at what's in front", "Ember now checks every 2 seconds, not 5.", [281]),
        ("Harder to cheat", "The server holds receipts that leave out or reuse time in ways a cheater would.", [250, 277]),
    ]),
    ("App and speed", [
        ("Timelapses that start by themselves", "The desktop app can record while you work in a creative app like Blender or Krita. It asks you once, and is off until you say yes.", [232]),
        ("Faster", "The local log reads about three times faster, and the app and leaderboard load faster.", [237, 239, 243]),
        ("Fixes", "Setup never writes over settings it can't read, a full disk no longer stops tracking for good, and <code>ember exclude</code> covers the projects inside the folder.", [284, 234]),
    ]),
    ("For programs and reviewers", [
        ("Make your own program key", "Organizers can ask for a program at <code>/programs</code> on the server.", [282]),
        ("Ready for a whole program", "Many people can sign in at once from one network.", [283]),
    ]),
]

V014_RELEASE = {"tag": "v0.1.4", "date": "2026-12-25", "url": REPO + "/releases/tag/v0.1.4"}
V013_RELEASE = {"tag": "v0.1.3", "date": "2026-12-25", "url": REPO + "/releases/tag/v0.1.3"}
V012_RELEASE = {"tag": "v0.1.2", "date": "2026-12-24", "url": REPO + "/releases/tag/v0.1.2"}
V011_RELEASE = {"tag": "v0.1.1", "date": "2026-12-24", "url": REPO + "/releases/tag/v0.1.1"}
FIRST_RELEASE = {"tag": "v0.1.0", "date": "2026-12-13", "url": REPO + "/releases/tag/v0.1.0"}


def _items(items, h="h4"):
    out = []
    for title, body, prs in items:
        links = ", ".join(pr(n) for n in prs)
        label = "PRs" if len(prs) > 1 else "PR"
        out.append(f'<li><{h}>{title}</{h}><p>{body}</p><p class="wn-prs">{label} {links}</p></li>')
    return "".join(out)


def whats_new():
    rel = release()
    first = FIRST_RELEASE
    prev = V011_RELEASE
    plain = lambda groups: "".join(f'<div class="wn-block"><h3 class="wn-group">{g}</h3><ul class="wn-list">{_items(items)}</ul></div>' for g, items in groups)
    last = V014_RELEASE
    mid = V012_RELEASE
    old = V013_RELEASE
    gid = lambda g: "wn-" + "-".join(g.lower().split())
    groups = "".join(f'<div class="wn-block"><h3 class="wn-group" id="{gid(g)}">{g}</h3><ul class="wn-list">{_items(items)}</ul></div>' for g, items in V020)
    jump = "".join(f'<a href="#{gid(g)}">{g}</a>' for g, _ in V020) + f'<a href="#wn-014">{last["tag"]}</a><a href="#wn-013">{old["tag"]}</a><a href="#wn-012">{mid["tag"]}</a><a href="#wn-011">{prev["tag"]}</a><a href="#wn-010">{first["tag"]}</a>'
    content = f'''<main id="content" class="wn" tabindex="-1">
<section class="p-top" aria-labelledby="wn-title">
 <div class="p-in">
  <h1 id="wn-title">What's new</h1>
  <p class="p-lead">What changed in each release, taken from the release notes and the merged PRs.</p>
 </div>
</section>
<div class="p-in p-body wn-body">
<nav class="wn-jump" aria-label="On this page">{jump}</nav>
<section class="wn-rel" aria-labelledby="wn-020">
 <h2 id="wn-020">{esc(rel["tag"])} <span class="wn-date">{rel["published"][:10]}</span></h2>
 <p><a href="{esc(rel["url"])}">Release notes</a>. Already have Ember? Run <code>ember update</code>, then <code>ember setup</code>.</p>
 {groups}
</section>
<section class="wn-rel" aria-labelledby="wn-014">
 <h2 id="wn-014">{last["tag"]} <span class="wn-date">{last["date"]}</span></h2>
 <p><a href="{last["url"]}">Release notes</a>.</p>
 {plain(V014)}
</section>
<section class="wn-rel" aria-labelledby="wn-013">
 <h2 id="wn-013">{old["tag"]} <span class="wn-date">{old["date"]}</span></h2>
 <p><a href="{old["url"]}">Release notes</a>.</p>
 {plain(V013)}
</section>
<section class="wn-rel" aria-labelledby="wn-012">
 <h2 id="wn-012">{mid["tag"]} <span class="wn-date">{mid["date"]}</span></h2>
 <p><a href="{mid["url"]}">Release notes</a>.</p>
 {plain(V012)}
</section>
<section class="wn-rel" aria-labelledby="wn-011">
 <h2 id="wn-011">{prev["tag"]} <span class="wn-date">{prev["date"]}</span></h2>
 <p><a href="{prev["url"]}">Release notes</a>.</p>
 {plain(V011)}
</section>
<section class="wn-rel" aria-labelledby="wn-010">
 <h2 id="wn-010">{first["tag"]} <span class="wn-date">{first["date"]}, the first release</span></h2>
 <p>Its <a href="{first["url"]}">release notes</a> are empty, so this is from the PRs merged before it.</p>
 <div class="wn-block"><h3 class="wn-group">In this release</h3><ul class="wn-list">{_items(V010)}</ul></div>
</section>
<p>Every change is in the <a href="{REPO}/pulls?q=is%3Apr+is%3Amerged">merged PRs</a> on GitHub.</p>
</div>
</main>'''
    return frame("whats-new.html", "What's new · Ember",
                 f"What changed in Ember: what's in {rel['tag']}, and what was in {last['tag']}, {old['tag']}, {mid['tag']}, {prev['tag']} and {first['tag']}.",
                 content, share="whats-new", css=("assets/pages.css",), body_class="page-wn")


# ---------- 404 ----------

def not_found():
    content = '''<main id="content" class="nf" tabindex="-1">
<section class="p-top" aria-labelledby="nf-title">
 <div class="p-in">
  <h1 id="nf-title">There's no page here</h1>
  <p class="p-lead">The URL has a typo in it, or the page moved. Try the search at the top, or one of these:</p>
  <ul class="nf-links">
   <li><a href="index.html">Home</a></li>
   <li><a href="download.html">Download</a></li>
   <li><a href="docs/index.html">Help</a></li>
   <li><a href="docs/faq.html">FAQ and fixes</a></li>
  </ul>
 </div>
</section>
</main>'''
    return frame("404.html", "Page not found · Ember", "There's no page at this URL.",
                 content, share="home", css=("assets/pages.css",), body_class="page-nf")
