"""The site's own pages: home, download, what's new and 404.

Release facts come from release.json (a snapshot of the latest GitHub release,
refreshed by fetch_release.py). Everything else here is checked against main
by hand; the what's new list names each pull request it came from.
"""
import json
import os

from layout import REPO, cmd, esc, frame, os_tabs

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


# A made-up hour for the home page, one block a minute: (kind, minutes, line).
HOUR = [("you", 18, "you prompt and read"), ("ai", 20, "AI works alone"), ("you", 22, "you test and fix")]

# A made-up week for the picture at the top, one square an hour from 8am to
# midnight: "o" is your time, "a" the AI working alone, "." nothing.
WEEK = [
    ("Mon", "........ooa.oo.."),
    ("Tue", ".......oaa..ooo."),
    ("Wed", ".........ooao..."),
    ("Thu", "..o......oooa..."),
    ("Fri", "...........ooaao"),
    ("Sat", "..oooaao.ooo.oa."),
    ("Sun", "...ooa.ooooaa..."),
]

# Small pictures for the two lists, on a 7 by 7 grid.
ICONS = {
    "clock": ["..###..", ".#...#.", "#..#..#", "#..##.#", "#.....#", ".#...#.", "..###.."],
    "chat": ["#######", "#.....#", "#.#.#.#", "#.....#", "#######", ".##....", ".#....."],
    "commit": ["..###..", "..#.#..", "###.###", "..#.#..", "..###..", ".......", "......."],
    "globe": ["..###..", ".#.#.#.", "#######", "#..#..#", "#######", ".#.#.#.", "..###.."],
    "lock": ["..###..", ".#...#.", ".#...#.", "#######", "###.###", "###.###", "#######"],
}
SENT = [("clock", "When you worked, and on which project"), ("chat", "How many prompts you sent"),
        ("commit", "Commit titles, only in a receipt"), ("globe", "Your time zone and a random device ID")]
STAYS = [("lock", "Your prompts and the AI's replies"), ("lock", "Your code"),
         ("lock", "File names and paths"), ("lock", "Which keys you press")]


def icon(name):
    squares = "".join(f'<rect x="{x}" y="{y}" width="1" height="1"/>'
                      for y, row in enumerate(ICONS[name]) for x, c in enumerate(row) if c == "#")
    return f'<svg viewBox="0 0 7 7" shape-rendering="crispEdges" aria-hidden="true" focusable="false" fill="currentColor">{squares}</svg>'


def week_grid():
    kinds = {"o": "you", "a": "ai", ".": ""}
    rows = "".join(
        f'<div class="w-row"><span>{day}</span>' + "".join(f'<i class="{kinds[c]}"></i>' for c in hours) + "</div>"
        for day, hours in WEEK)
    you = sum(hours.count("o") for _, hours in WEEK)
    alone = sum(hours.count("a") for _, hours in WEEK)
    return f'''<figure class="week px">
   <figcaption><b>{you} h</b><span>your time in a made-up week</span></figcaption>
   <div class="w-grid" role="img" aria-label="Seven rows of squares, one row a day and one square an hour. Orange squares are a made-up person's own time, {you} hours. Brown squares are the AI working alone, {alone} hours.">{rows}</div>
   <ul><li class="you"><i></i>you</li><li class="ai"><i></i>AI alone, {alone} h, not counted</li></ul>
  </figure>'''


def hour_strip():
    blocks = "".join(f'<i class="{k}"></i>' * m for k, m, _ in HOUR)
    keys = "".join(f'<li class="{k}"><i></i><b>{m} min</b> {line}</li>' for k, m, line in HOUR)
    you = sum(m for k, m, _ in HOUR if k == "you")
    return f'''<div class="strip" aria-hidden="true">{blocks}</div>
    <ul class="keys">{keys}</ul>
    <p class="h-total">{you} of {sum(m for _, m, _ in HOUR)} minutes count.</p>'''


def home():
    tools = "".join(f'<li><a href="docs/tools/{slug}.html">{name}</a></li>' for slug, name in TOOLS)
    sent, stays = ("".join(f"<li>{icon(i)}<span>{text}</span></li>" for i, text in rows) for rows in (SENT, STAYS))
    content = f'''<main id="content" class="home" tabindex="-1">
<section class="h-hero" aria-labelledby="h-title">
 <div class="h-in h-two">
  <div>
   <h1 id="h-title">Show you<br>did it</h1>
   <p class="h-lead">Ember tracks the time you spend building with AI.</p>
   <p class="h-cta"><a class="h-btn px" href="download.html">Download</a><a href="docs/index.html">How to set it up</a></p>
   <p class="h-small">Free and open source. Mac, Windows and Linux.</p>
  </div>
  {week_grid()}
 </div>
</section>
<div class="flames down" aria-hidden="true"></div>

<section class="h-sec" id="counts" aria-labelledby="counts-title">
 <div class="h-in h-two">
  <div>
   <h2 id="counts-title">Only your time counts</h2>
   <p>Prompting, reading, testing and fixing all count. When the AI works on its own, that time is shown apart.</p>
   <p><a href="docs/time.html">Counting rules</a></p>
  </div>
  <div>
    {hour_strip()}
  </div>
 </div>
</section>

<section class="h-sec" id="how" aria-labelledby="how-title">
 <div class="h-in h-two">
  <div>
   <h2 id="how-title">How it works</h2>
   <ol class="h-steps">
    <li class="px"><b>Install it</b><span>One download. It finds your AI tools.</span></li>
    <li class="px"><b>Build like you normally do</b><span>No timer to start or stop.</span></li>
    <li class="px"><b>Hand in your hours</b><span>Send one link. The server counts the time again.</span></li>
   </ol>
  </div>
  <div class="camp px">
   <img src="assets/art/camp.png" width="960" height="288" alt="Pixel art of a campfire at night. A person on a log types on a laptop beside a smiling flame, and a robot types on its own further off.">
   <div class="term px"><p>a sample day</p><p><b>3h 11m</b></p><p>AI alone 56m, not counted</p></div>
  </div>
 </div>
</section>

<section class="h-sec" id="privacy" aria-labelledby="privacy-title">
 <div class="h-in">
  <h2 id="privacy-title">What gets sent</h2>
  <p>Nothing, until you sign in. <a href="docs/privacy.html">The full list</a></p>
  <div class="h-two h-lists">
   <div class="frame px"><h3>Sent to the server</h3><ul>{sent}</ul></div>
   <div class="frame px"><h3>Stays on your computer</h3><ul>{stays}</ul></div>
  </div>
 </div>
</section>

<section class="h-sec" id="tools" aria-labelledby="tools-title">
 <div class="h-in h-two">
  <h2 id="tools-title">Works with</h2>
  <ul class="h-tools">{tools}</ul>
 </div>
</section>

<div class="flames" aria-hidden="true"></div>
<section class="h-end" aria-labelledby="end-title">
 <div class="h-in">
  <h2 id="end-title">Start counting your hours</h2>
  <p class="h-cta"><a class="h-btn px" href="download.html">Download</a><a href="review-demo/index.html">Checking hours? See the reviewer demo</a></p>
 </div>
</section>
</main>'''
    return frame("index.html", "Ember: show you did it",
                 "Ember counts the time you spend building with AI tools, leaves out the time the AI runs alone, and can turn your hours into a receipt someone can check.",
                 content, share="home", css=("assets/home.css",),
                 body_class="page-home")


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

# Merged after v0.1.4. Move these to a list of their own when the next release is out.
SINCE_RELEASE = [
    ("Timelapses", [
        ("Timelapses that start by themselves", "The desktop app can record while you work in a creative app like Blender or Krita. It asks you once, and is off until you say yes.", [232]),
    ]),
]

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
    since = plain(SINCE_RELEASE)
    mid = V012_RELEASE
    old = V013_RELEASE
    gid = lambda g: "wn-" + "-".join(g.lower().split())
    groups = "".join(f'<div class="wn-block"><h3 class="wn-group" id="{gid(g)}">{g}</h3><ul class="wn-list">{_items(items)}</ul></div>' for g, items in V014)
    jump = "".join(f'<a href="#{gid(g)}">{g}</a>' for g, _ in V014) + f'<a href="#wn-013">{old["tag"]}</a><a href="#wn-012">{mid["tag"]}</a><a href="#wn-011">{prev["tag"]}</a><a href="#wn-010">{first["tag"]}</a>'
    content = f'''<main id="content" class="wn" tabindex="-1">
<section class="p-top" aria-labelledby="wn-title">
 <div class="p-in">
  <h1 id="wn-title">What's new</h1>
  <p class="p-lead">What changed in each release, taken from the release notes and the merged PRs.</p>
 </div>
</section>
<div class="p-in p-body wn-body">
<nav class="wn-jump" aria-label="On this page">{jump}</nav>
<section class="wn-rel" aria-labelledby="wn-main">
 <h2 id="wn-main">Not in a release yet</h2>
 {since}
</section>
<section class="wn-rel" aria-labelledby="wn-014">
 <h2 id="wn-014">{esc(rel["tag"])} <span class="wn-date">{rel["published"][:10]}</span></h2>
 <p><a href="{esc(rel["url"])}">Release notes</a>. Already have Ember? Run <code>ember update</code>.</p>
 {groups}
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
                 f"What changed in Ember: what's in {rel['tag']}, and what was in {old['tag']}, {mid['tag']}, {prev['tag']} and {first['tag']}.",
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
