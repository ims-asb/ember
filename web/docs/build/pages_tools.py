"""Tools index and one setup page per supported tool."""
from layout import cmd, page

RESTART_FIX = "Restart {app} after setup. Ember's hooks only load when the tool starts."
MOVED_FIX = ('<b>doctor says the hook "points at an old ember location".</b> You moved or reinstalled <code>ember</code>. '
             'Run <code>{cmd}</code> again.')


def hooked(slug, name, file, hooks, restart, extra_fixes=(), intro="", in_all=True, doctor_name=None):
    doctor_name = doctor_name or name
    fixes = [f"<b>Nothing shows up in <code>ember status</code>.</b> {restart}",
             MOVED_FIX.format(cmd=f"ember setup {slug} --write")] + list(extra_fixes)
    if not in_all:
        fixes.insert(0, f"<b><code>ember setup all</code> skipped {name}.</b> That's expected: <code>setup all</code> doesn't look for {name}. Use the command on this page.")
    return dict(slug=slug, name=name, kind="hook", file=file, short=f"Hook, <code>ember setup {slug} --write</code>",
                body=f'''
<p class="lead">{intro or f"Ember adds small hooks to {name}. They tell Ember when you send a prompt, when the AI finishes, and when it uses a tool."}</p>
<h2 id="setup" style="margin-top:28px">Set it up</h2>
<p>See what would change (nothing is written yet):</p>
{cmd(f"ember setup {slug}")}
<p>Do it:</p>
{cmd(f"ember setup {slug} --write")}
<p>Ember edits <code>{file}</code>, and keeps your old copy next to it with <code>.ember-backup</code> on the end. It only adds its own entries and leaves your other settings alone.</p>
<p>Then: <b>{restart}</b></p>
<p class="out">The hooks it adds: {hooks}.</p>
<h2 id="check">Check it works</h2>
{cmd("ember doctor")}
<p class="out">Look for <code>✓ {doctor_name} hook: installed</code>.</p>
<p>Now send one prompt in {name}, then:</p>
{cmd("ember status")}
<p class="out">"Events logged" should end with <code>via {slug}</code>.</p>
<h2 id="fixes">Common fixes</h2>
<ul>{"".join(f"<li>{f}</li>" for f in fixes)}</ul>
<h2 id="remove">Remove it</h2>
{cmd(f"ember setup {slug} --remove --write")}
<p class="out">Leave out <code>--write</code> to see what would be removed first.</p>
''')


def reader(slug, name, where, env, tool_names, extra="", extra_fixes=()):
    fixes = [f"<b>Nothing shows up.</b> Run <code>ember import</code>. It says how many new events it read from {name}, or that it found nothing and where it looked."] + list(extra_fixes)
    return dict(slug=slug, name=name, kind="reader", short="No setup. Ember reads its logs.",
                body=f'''
<p class="lead">No setup. Ember reads {name}'s own session files, so there is nothing to install.</p>
<h2 id="setup" style="margin-top:28px">How it works</h2>
<p>Ember looks in <code>{where}</code>. {env}</p>
<p>It reads new sessions by itself whenever you run <code>ember report</code>, <code>sync</code>, <code>export</code> or <code>receipt</code>. To read them right now:</p>
{cmd("ember import")}
{extra}
<h2 id="check">Check it works</h2>
<p>Use {name} for a minute, then:</p>
{cmd("ember import")}
{cmd("ember status")}
<p class="out">"Events logged" should end with {tool_names}.</p>
<h2 id="fixes">Common fixes</h2>
<ul>{"".join(f"<li>{f}</li>" for f in fixes)}</ul>
<h2 id="remove">Stop tracking it</h2>
<p>There's no hook to remove. To stop Ember counting one project, run <code>ember exclude</code> inside its folder. To stop everything for a while, <code>ember pause</code>.</p>
''')


TOOLS = [
    hooked("claude-code", "Claude Code", "~/.claude/settings.json", "UserPromptSubmit, Stop and PostToolUse",
           "Restart Claude Code, or run <code>/hooks</code> inside it.",
           extra_fixes=["<b>Setup says it also sets <code>cleanupPeriodDays</code> to 365.</b> That only happens if you never set it. It makes Claude Code keep its transcripts for a year instead of 30 days. If you set your own number, Ember leaves it alone and tells you."]),
    hooked("cursor", "Cursor", "~/.cursor/hooks.json", "beforeSubmitPrompt, stop and afterFileEdit", "Restart Cursor."),
    hooked("copilot", "GitHub Copilot", "~/.copilot/hooks/ember.json", "UserPromptSubmit, Stop and PostToolUse",
           "Reload VS Code, or restart Copilot CLI.", doctor_name="Copilot",
           intro="Ember adds hooks for GitHub Copilot in VS Code and in Copilot CLI. They tell Ember when you send a prompt, when the AI finishes, and when it uses a tool.",
           extra_fixes=["<b>You use a custom Copilot folder.</b> If <code>COPILOT_HOME</code> is set, Ember writes to <code>$COPILOT_HOME/hooks/ember.json</code> instead. Make sure it's set the same way when you run setup."]),
    hooked("gemini", "Gemini CLI", "~/.gemini/settings.json", "BeforeAgent, AfterAgent and AfterTool", "Restart Gemini CLI."),
    hooked("opencode", "opencode", "~/.config/opencode/plugins/ember.js", "a small plugin that listens for chat.message, session.idle and tool.execute.after",
           "Restart opencode.", intro="Ember adds a small plugin to opencode. It tells Ember when you send a prompt, when the session goes idle, and when a tool runs."),
    hooked("qwen", "Qwen Code", "~/.qwen/settings.json", "UserPromptSubmit, Stop and PostToolUse", "Restart Qwen Code."),
    hooked("amp", "Amp", "~/.config/amp/plugins/ember.js", "a small plugin that listens for agent.start, agent.end and tool.result",
           "Run <code>plugins: reload</code> in Amp, or restart it.", in_all=False,
           intro="Ember adds a small plugin to Amp. It tells Ember when you send a prompt, when the AI finishes, and when a tool runs.",
           extra_fixes=["<b>You set <code>XDG_CONFIG_HOME</code>.</b> Then the plugin goes in <code>$XDG_CONFIG_HOME/amp/plugins/ember.js</code>."]),
    hooked("antigravity", "Antigravity", "~/.gemini/config/hooks.json", "PreInvocation, Stop and PostToolUse", "Restart Antigravity.", in_all=False),
    hooked("droid", "Factory Droid", "~/.factory/settings.json", "UserPromptSubmit, Stop and PostToolUse", "Restart Droid.", doctor_name="Factory Droid"),
    hooked("windsurf", "Windsurf", "~/.codeium/windsurf/hooks.json", "pre_user_prompt, post_cascade_response, post_write_code and post_run_command", "Restart Windsurf."),
    reader("codex", "Codex", "~/.codex/sessions", "If you set <code>CODEX_HOME</code>, it looks there instead.", "<code>via codex</code>",
           extra='<p>Runs started with <code>codex exec</code> are skipped, since nobody was typing. Events dated more than 5 minutes in the future, or older than 30 days, are ignored.</p>',
           extra_fixes=["<b>doctor says \"N session files found, none read yet\".</b> Run <code>ember import</code>.",
                        "<b>Old Codex work is missing.</b> Ember only reads the last 30 days."]),
    reader("cline", "Cline, Roo Code and Kilo Code", "User/globalStorage/…/tasks",
           "That's inside the settings folder of VS Code, VS Code Insiders, VSCodium, Cursor or Windsurf, for each of the three extensions. Set <code>EMBER_VSCODE_DIR</code> if your editor keeps its settings somewhere else.",
           "<code>via cline</code>, <code>via roo-code</code> or <code>via kilo-code</code>",
           extra_fixes=["<b>It says \"No Cline, Roo Code or Kilo Code tasks found.\"</b> Run one task in the extension first, or point <code>EMBER_VSCODE_DIR</code> at your editor's settings folder."]),
    reader("pi", "Pi", "~/.pi/agent/sessions", "If you set <code>PI_CODING_AGENT_DIR</code>, it looks there instead.", "<code>via pi</code>"),
    reader("hermes", "Hermes Agent", "~/.hermes", "It reads <code>state.db</code> there. If you set <code>HERMES_HOME</code>, it looks there instead.", "<code>via hermes</code>"),
    reader("freebuff", "Freebuff and Codebuff", "~/.config/manicode", "If you set <code>FREEBUFF_CONFIG_DIR</code>, it looks there instead.", "<code>via freebuff</code>"),
]

GIT = dict(slug="git", name="git commits", kind="other", short="Hook per project, <code>ember setup git --write</code>", body=f'''
<p class="lead">With the git hook, every commit you make counts as your own work. It's set up once per project.</p>
<h2 id="setup" style="margin-top:28px">Set it up</h2>
<p>Inside your project's folder:</p>
{cmd("ember setup git --write")}
<p class="out">It says: "Your commits in this repository now count as your own work."</p>
<p>It adds one line to <code>.git/hooks/post-commit</code>. Your own hook lines stay.</p>
<h3 id="rules">What counts</h3>
<ul>
<li>At most one commit per project every 5 minutes earns time.</li>
<li>Empty commits earn nothing.</li>
<li>A commit with a <code>Co-Authored-By</code> line naming an AI (like Claude, Copilot or Cursor) counts as the AI's work, not yours.</li>
</ul>
<h2 id="check">Check it works</h2>
{cmd("ember doctor")}
<p class="out">Inside the project, look for <code>✓ Git commit hook: installed</code>.</p>
<p>Make a commit, then run <code>ember status</code>. "Events logged" should end with <code>via git</code>.</p>
<h2 id="fixes">Common fixes</h2>
<ul>
<li><b>"not inside a git repository".</b> Move into the project folder first (the one with <code>.git</code>).</li>
<li><b>"Ember won't add itself to …"</b> Your repo shares its hooks folder with everyone who clones it (<code>core.hooksPath</code>). Ember refuses, because its line points at the <code>ember</code> on your computer.</li>
<li>{MOVED_FIX.format(cmd="ember setup git --write")}</li>
</ul>
<h2 id="remove">Remove it</h2>
{cmd("ember setup git --remove --write")}
''')

BROWSER = dict(slug="browser", name="Browser (localhost testing)", kind="other", short="Extension, Mac and Linux only", body=f'''
<p class="lead">The Ember browser extension counts the time you spend testing your own project on <code>localhost</code>. It works in Chrome, Chromium, Edge and Firefox, on Mac and Linux.</p>
<div class="note"><p>It's off until you tick a box. Then, every 30 seconds, if the tab in front is a localhost page and you were active in the last minute, it sends one tick to Ember. The tick has no address, title or page text. The extension never talks to the internet.</p></div>
<h2 id="setup" style="margin-top:28px">Set it up</h2>
<ol class="steps">
<li><b>Let the extension talk to Ember</b>{cmd("ember setup browser --write")}<p>Leave out <code>--write</code> to see what it would write.</p></li>
<li><b>Load the extension</b><p>The extension is the <code>extension/</code> folder in the <a href="https://github.com/ims-asb/ember/tree/main/extension">Ember repo</a>, so download or clone the repo first.</p>
<p>Chrome, Edge or Chromium: open <code>chrome://extensions</code>, turn on <b>Developer mode</b>, click <b>Load unpacked</b>, and pick the <code>extension</code> folder.</p>
<p>Firefox: open <code>about:debugging</code>, click <b>This Firefox</b>, then <b>Load Temporary Add-on</b>, and pick <code>extension/manifest.json</code>.</p></li>
<li><b>Turn it on</b><p>Click the Ember icon and tick <b>Count time on localhost pages</b>.</p></li>
</ol>
<p>Ticks count as testing for the <b>last project you used</b> with any tool.</p>
<h2 id="check">Check it works</h2>
<p>Open your project on localhost and use it for a minute. Then run <code>ember status</code>. "Events logged" should end with <code>via browser</code>.</p>
<h2 id="fixes">Common fixes</h2>
<ul>
<li><b>"browser setup isn't supported on Windows yet".</b> Right, Windows doesn't work yet.</li>
<li><b>"found no Chrome, Chromium, Edge or Firefox profile folder".</b> Open your browser once so it makes its profile folder, then run setup again.</li>
<li><b>"no project yet".</b> Ember doesn't know which project you're testing. Send one prompt with your AI tool first.</li>
<li><b>Firefox forgot it.</b> Temporary add-ons are removed when Firefox closes. Load it again.</li>
</ul>
''')

WAKATIME = dict(slug="wakatime", name="WakaTime and Hackatime", kind="other", short="Editor plugins, shown apart", body=f'''
<p class="lead">If you use a WakaTime editor plugin, Ember can collect your editor time too. It's always shown on its own line and never added to your Ember total.</p>
<h2 id="setup" style="margin-top:28px">Send editor time to Ember</h2>
<p>You need to be signed in first (<code>ember login</code>). Then:</p>
{cmd("ember wakatime on")}
<p>It edits only two lines in <code>~/.wakatime.cfg</code>, <code>api_url</code> and <code>api_key</code>, so the plugin sends to your Ember server. Ember saves the old two lines first.</p>
<p>If your plugin already sends somewhere (like Hackatime), Ember changes nothing yet. It tells you where your time goes now and where it would go. If that's what you want, run:</p>
{cmd("ember wakatime on --yes")}
<div class="note warn"><p><b>This replaces where your editor time went before.</b> While it's on, Hackatime (or WakaTime) gets no new editor time from that computer.</p></div>
<p>Your profile then shows "Editor time from WakaTime plugins". It isn't checked by Ember, so it never counts as verified.</p>
<h3 id="off">Turn it off</h3>
{cmd("ember wakatime off")}
<p class="out">Puts your old <code>api_url</code> and <code>api_key</code> back. <code>ember wakatime status</code> shows where the plugin sends now.</p>
<h2 id="hackatime">Or show your Hackatime totals</h2>
<p>To keep using Hackatime and just show its numbers next to Ember's:</p>
{cmd("ember auto on hackatime")}
<p>You need to be signed in to Ember, and have a Hackatime key on this computer. Ember reads your daily Hackatime totals and shows them as "From Hackatime". They're never added to your Ember total. Your Hackatime key only goes to Hackatime. Turn it off with <code>ember auto off hackatime</code>.</p>
<h2 id="fixes">Common fixes</h2>
<ul>
<li><b>It says you need to sign in.</b> Run <code>ember login</code> first. The plugin needs your server.</li>
<li><b>Editor time isn't in my total.</b> That's on purpose. Editor plugins can't show whether you or an AI did the typing, so Ember keeps their time apart. To log a hand edit in Ember's own count, use <code>ember event human_edit</code>.</li>
</ul>
''')

ALL = TOOLS[:10] + TOOLS[10:] + [GIT, BROWSER, WAKATIME]
SLUG_FILE = {t["slug"]: f"tools/{t['slug']}.html" for t in ALL}


def tool_pages():
    out = {}
    hooked_rows = ''.join(f'<div class="toolrow"><a href="{t["slug"]}.html">{t["name"]}</a><span>{t["short"]}</span></div>' for t in TOOLS[:10])
    reader_rows = ''.join(f'<div class="toolrow"><a href="{t["slug"]}.html">{t["name"]}</a><span>{t["short"]}</span></div>' for t in TOOLS[10:])
    other_rows = ''.join(f'<div class="toolrow"><a href="{t["slug"]}.html">{t["name"]}</a><span>{t["short"]}</span></div>' for t in (GIT, BROWSER, WAKATIME))
    body = f'''
<h1>Set up your tool</h1>
<p class="lead">Pick the AI tool you use. Most take one command.</p>
<p>The quick way is <code>ember setup all --write</code>. It sets up every tool below that it finds on your computer, except Amp and Antigravity.</p>
{cmd("ember setup all --write")}
<h2 id="hooks">Tools that need a hook</h2>
{hooked_rows}
<h2 id="readers">Tools that need nothing</h2>
<p>Ember reads these tools' own logs. T3 Code needs nothing either: it runs Claude Code and Codex, which Ember already covers.</p>
{reader_rows}
<h2 id="more">More ways to log work</h2>
{other_rows}
<h3 id="any">Any other tool</h3>
<p>You can log work by hand from any script:</p>
{cmd("ember event human_edit --project my-game --tool cli")}
<p class="out">The kinds are <code>human_edit</code>, <code>test_run</code> and <code>commit</code>. See <a href="../commands.html#event">ember event</a>.</p>
<div class="pager"><a href="../index.html">← Start here</a><a href="../time.html">How time counts →</a></div>
'''
    out["tools/index.html"] = page("tools/index.html", "Set up your tool",
                                   "List of every AI coding tool Ember supports and how each is connected: hooks for Claude Code, Cursor, Copilot and others; log readers for Codex, Cline and others; plus git, browser and WakaTime.",
                                   body, toc=[("hooks", "Need a hook"), ("readers", "Need nothing"), ("more", "More ways")])
    order = ALL
    for i, t in enumerate(order):
        prev = order[i - 1] if i else None
        nxt = order[i + 1] if i + 1 < len(order) else None
        pager = '<div class="pager">' + (f'<a href="{prev["slug"]}.html">← {prev["name"]}</a>' if prev else '<a href="index.html">← All tools</a>') + \
            (f'<a href="{nxt["slug"]}.html">{nxt["name"]} →</a>' if nxt else '<a href="index.html">All tools →</a>') + '</div>'
        body = f'<p><a href="index.html">All tools</a></p><h1>{t["name"]}</h1>' + t["body"] + pager
        toc = [("setup", "Set up" if t["kind"] != "reader" else "How it works"), ("check", "Check it works"), ("fixes", "Common fixes")]
        if t["slug"] == "wakatime":
            toc = [("setup", "Editor time"), ("hackatime", "Hackatime totals"), ("fixes", "Common fixes")]
        elif t["slug"] != "browser":
            toc.append(("remove", "Remove"))
        desc = f"Ember setup page for {t['name']}: the exact command to connect it, how to check it works, and common fixes."
        out[f"tools/{t['slug']}.html"] = page(f"tools/{t['slug']}.html", f"{t['name']} setup", desc, body, toc=toc)
    return out
