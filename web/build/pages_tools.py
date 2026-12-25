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
<p class="lead">No setup. Ember reads {name}'s own session files, so there's nothing to install.</p>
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
    hooked("junie", "JetBrains Junie CLI", "~/.junie/config.json", "SessionStart, UserPromptSubmit, Stop and PostToolUse",
           "Restart Junie.", doctor_name="Junie",
           intro="Ember adds hooks to Junie CLI, JetBrains' AI agent for the terminal. They tell Ember when a session starts, when you send a prompt, when the AI finishes, and when it uses a tool. The Junie plugin inside JetBrains IDEs isn't tracked.",
           extra_fixes=["<b>You set <code>JUNIE_HOME</code>.</b> Then the hooks go in <code>$JUNIE_HOME/config.json</code>. Make sure it's set the same way when you run setup.",
                        "<b>Time went to the wrong project.</b> Junie only names the project when a session starts or you send a prompt, so Ember remembers that project for up to 12 hours. With two Junie sessions open in different projects, the AI's work goes to whichever one you used last.",
                        "<b>Headless runs show no prompts.</b> Junie only reports prompts typed in its terminal screen, so runs without it, and other apps that drive Junie, log no prompts."]),
    hooked("kilo", "Kilo Code CLI", "~/.config/kilo/plugins/ember.js", "a small plugin that listens for chat.message, session.idle and tool.execute.after",
           "Restart Kilo Code CLI.",
           intro="Ember adds a small plugin to the Kilo Code CLI. It tells Ember when you send a prompt, when the session goes idle, and when a tool runs. The Kilo Code editor extension needs nothing: see <a href=\"cline.html\">Cline, Roo Code and Kilo Code</a>."),
    reader("codex", "Codex", "~/.codex/sessions", "If you set <code>CODEX_HOME</code>, it looks there instead.", "<code>via codex</code>",
           extra='<p>Runs started with <code>codex exec</code> are skipped, since nobody was typing. Events dated more than 5 minutes in the future, or older than 30 days, are ignored.</p>',
           extra_fixes=["<b>doctor says \"N session files found, none read yet\".</b> Run <code>ember import</code>.",
                        "<b>Old Codex work is missing.</b> Ember only reads the last 30 days."]),
    reader("cline", "Cline, Roo Code and Kilo Code", "User/globalStorage/…/tasks",
           "That's inside the settings folder of VS Code, VS Code Insiders, VSCodium, Cursor or Windsurf, for each of the three extensions. Set <code>EMBER_VSCODE_DIR</code> if your editor keeps its settings somewhere else.",
           "<code>via cline</code>, <code>via roo-code</code> or <code>via kilo-code</code>",
           extra='<h3 id="cline-cli">Cline CLI</h3><p>It needs nothing either. Ember reads its sessions in <code>~/.cline/data/sessions</code>. One-off runs that a script starts don\'t count, since nobody was typing. The Kilo Code CLI is different: it needs <a href="kilo.html">a plugin</a>.</p>',
           extra_fixes=["<b>It says \"No Cline, Roo Code or Kilo Code tasks found.\"</b> Run one task in the extension first, or point <code>EMBER_VSCODE_DIR</code> at your editor's settings folder."]),
    reader("pi", "Pi", "~/.pi/agent/sessions", "If you set <code>PI_CODING_AGENT_DIR</code>, it looks there instead.", "<code>via pi</code>"),
    reader("hermes", "Hermes Agent", "~/.hermes", "It reads <code>state.db</code> there. If you set <code>HERMES_HOME</code>, it looks there instead.", "<code>via hermes</code>"),
    reader("freebuff", "Freebuff and Codebuff", "~/.config/manicode", "If you set <code>FREEBUFF_CONFIG_DIR</code>, it looks there instead.", "<code>via freebuff</code>"),
]

N_HOOKED = sum(1 for t in TOOLS if t["kind"] == "hook")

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

BROWSER = dict(slug="browser", name="Browser: localhost and web chats", kind="other", short="Extension, Mac and Linux", body=f'''
<p class="lead">The Ember browser extension counts the time you spend in the browser on your project: testing it on <code>localhost</code>, and chatting about it on ChatGPT or Claude. It works in Chrome, Chromium, Edge and Firefox 128 or newer, on Mac and Linux.</p>
<p>Windows works too, from v0.1.2 on.</p>
<div class="note"><p>Everything is off until you tick a box. Then, every 30 seconds, if the tab in front is a page you turned on and you were active in the last minute, it sends one tick to Ember on your computer. The tick has no URL, title, port or chat text. No script runs on any page, and the extension never talks to a server.</p></div>
<h2 id="setup" style="margin-top:28px">Set it up</h2>
<ol class="steps">
<li><b>Let the extension talk to Ember</b>{cmd("ember setup browser --write")}<p>Leave out <code>--write</code> to see what it would write. If Ember was installed before the chat boxes existed, run <code>ember update</code> first, or chat time is logged as localhost time.</p></li>
<li><b>Load the extension</b><p>The extension is the <code>extension/</code> folder in the <a href="https://github.com/ims-asb/ember/tree/main/extension">Ember repo</a>, so download or clone the repo first.</p>
<p>Chrome, Edge or Chromium: open <code>chrome://extensions</code>, turn on <b>Developer mode</b>, click <b>Load unpacked</b>, and pick the <code>extension</code> folder.</p>
<p>Firefox: open <code>about:debugging</code>, click <b>This Firefox</b>, then <b>Load Temporary Add-on</b>, and pick <code>extension/manifest.json</code>.</p></li>
<li><b>Pick what to count</b><p>Click the Ember icon. Under <b>Count time on</b>, tick <b>localhost</b>, <b>ChatGPT</b> or <b>Claude</b>. The browser asks for access to a chat site only when you tick its box.</p></li>
</ol>
<h3 id="projects">Which project gets the time</h3>
<p><b>localhost:</b> leave <b>Project</b> empty and the time goes to the last project you used with any tool. It's logged as <code>via browser</code>.</p>
<p><b>Web chats</b><b>:</b> type a project in the popup first, or nothing is counted. The icon shows <b>on</b> while a chat is being counted, so change or clear the project when you switch to something else. Chats are logged as <code>via chatgpt-web</code> or <code>via claude-web</code>, and that name shows on your receipts.</p>
<p>Time is never counted twice. The ticks go in the same log as your other tools, and <a href="../time.html">the same rules</a> split one timeline. A chat tick shows you were there, but it isn't a test run or a hand edit, so it doesn't stop a run of prompts from being capped.</p>
<h2 id="check">Check it works</h2>
<p>Use a page you turned on for a minute. Then run <code>ember status</code>. "Events logged" should end with <code>via browser</code>, <code>via chatgpt-web</code> or <code>via claude-web</code>.</p>
<h2 id="fixes">Common fixes</h2>
<ul>
<li><b>"browser setup isn't supported on Windows yet".</b> v0.1.1 has no Windows support. Run <code>ember update</code> to get v0.1.2, which does.</li>
<li><b>"found no Chrome, Chromium, Edge or Firefox profile folder".</b> Open your browser once so it makes its profile folder, then run setup again.</li>
<li><b>"no project yet".</b> Ember doesn't know which project you're testing. Send one prompt with your AI tool first, or type a project in the popup.</li>
<li><b>A chat isn't counted.</b> Chats need a project in the popup, and the tab has to be in front.</li>
<li><b>Firefox forgot it.</b> Temporary add-ons are removed when Firefox closes. Load it again.</li>
</ul>
''')

SSH = dict(slug="ssh", name="AI on a server (SSH)", kind="other", short="<code>ember remote add HOST</code>, Mac and Linux servers", body=f'''
<p class="lead">If you run Claude Code, Codex or another AI tool on a server over SSH, Ember on your laptop can count that time too, in the same log as everything else.</p>
<h2 id="setup" style="margin-top:28px">Set it up</h2>
<p>From v0.1.4, Ember can do it for you. It lists each step and asks before it connects:</p>
{cmd("ember remote add me@devbox --install")}
<p>Say no if other people use the same account on the server, because their AI time would count as yours. Ember also offers this when it notices you using a server. <code>ember auto off servers</code> stops that. To undo the setup, run <code>ember remote remove me@devbox --uninstall</code>.</p>
<h3 id="by-hand">Or by hand</h3>
<ol class="steps">
<li><b>Install Ember on the server</b><p>Use the <a href="../../download.html">Linux or Mac install</a>. Don't sign in on the server.</p></li>
<li><b>Add the server from your laptop</b><p>Use what you normally type after <code>ssh</code>:</p>{cmd("ember remote add me@devbox --setup")}<p><code>--setup</code> also runs <code>ember setup all --write</code> on the server, which connects the AI tools it finds there. Leave it out to do that yourself.</p></li>
</ol>
<p>That's all. <code>ember report</code>, <code>sync</code>, <code>receipt</code> and <code>status</code> on your laptop read the server first, at most once a minute. Counting starts when you add the server, so what it logged before isn't counted.</p>
<div class="scroll"><table class="stack"><thead><tr><th>Command</th><th>What it does</th></tr></thead><tbody>
<tr><td><code>ember remote</code></td><td>Lists your servers, when each was last read, and any problem.</td></tr>
<tr><td><code>ember remote pull</code></td><td>Reads them now. Add a host to read only that one.</td></tr>
<tr><td><code>ember remote watch</code></td><td>Reads them, and syncs if you're signed in, every 5 minutes until you stop it.</td></tr>
<tr><td><code>ember remote remove HOST</code></td><td>Reads what's new, then stops. Time already counted stays.</td></tr>
<tr><td><code>ember remote release</code></td><td>Run on the server: lets go of the computer that reads it.</td></tr>
</tbody></table></div>
<p><b>Working only on the server?</b> Your laptop's hooks are what start the automatic syncs, so if nothing runs there, leave <code>ember remote watch</code> open. Time first synced more than 6 hours after it happened shows on your profile but can't be verified.</p>
<h3 id="honest">Why it isn't counted twice</h3>
<ul>
<li>The server's events go into your laptop's own log, so the rules see one timeline. Ten minutes in both places at once is ten minutes.</li>
<li>A server read this way refuses <code>ember login</code> and <code>ember sync</code>. A server that's already signed in can't be added until you run <code>ember logout</code> there.</li>
<li>Only one computer can read a server at a time.</li>
<li>The server's log is chained like your laptop's. If it was edited or replaced, nothing is read.</li>
<li>Its events keep their real times and carry <code>@ssh</code> after the tool's name, like <code>claude-code@ssh</code>. Reviewers see that on receipts.</li>
<li>A server clock that's off by up to 10 minutes is corrected for. More than that is refused.</li>
</ul>
<h2 id="check">Check it works</h2>
{cmd("ember remote")}
<p class="out">Each server shows when it was last read, or what went wrong.</p>
<h2 id="fixes">Common fixes</h2>
<ul>
<li><b>It asks for a password, or hangs.</b> <code>ssh HOST</code> has to work without typing a password: use a key, an ssh agent, or a connection that's already open. Ember uses your own <code>ssh</code> and its settings. Set <code>EMBER_SSH</code> to use another program.</li>
<li><b>The server is Windows.</b> Not supported. The server has to be Linux or Mac.</li>
<li><b>Another computer already reads the server.</b> Only one can. Run <code>ember remote release</code> on the server first, then add it again from this laptop.</li>
</ul>
<h2 id="remove">Remove it</h2>
{cmd("ember remote remove me@devbox")}
<p class="out">The host name only ever lived in <code>~/.ember/remotes.json</code> on your laptop. It isn't in your log, syncs or receipts.</p>
''')

WAKATIME = dict(slug="wakatime", name="WakaTime and Hackatime", kind="other", short="Editor plugins, shown apart", body=f'''
<p class="lead">If you use Hackatime or a WakaTime editor plugin, Ember can show that time too. It's never verified time.</p>
<h2 id="setup" style="margin-top:28px">Send editor time to Ember</h2>
<p>You need to be signed in first (<code>ember login</code>). Then:</p>
{cmd("ember wakatime on")}
<p>Your editor time now goes to Ember and still goes to Hackatime, or wherever it went before. A small program on your computer passes it on, so <code>api_url</code> and <code>api_key</code> in <code>~/.wakatime.cfg</code> change. Your Hackatime key stays on your computer.</p>
<p>If Hackatime or Ember is down, your time waits on your computer and is sent later, even after a restart. <code>ember wakatime status</code> shows what's waiting.</p>
<div class="note warn"><p><b>Did you turn this on in v0.1.3 or older?</b> Your editor time hasn't reached Hackatime since. The plugin kept it, so update Ember, run <code>ember wakatime on</code> again, and it's sent to both.</p></div>
<p>Your profile then shows "Editor time from WakaTime plugins". It isn't checked by Ember, so it never counts as verified.</p>
<h3 id="off">Turn it off</h3>
{cmd("ember wakatime off")}
<p class="out">Puts your WakaTime settings back exactly as they were.</p>
<h2 id="hackatime">One total with Hackatime</h2>
<p>Ember adds the time Hackatime has and Ember didn't see, and shows both parts and the sum. No minute counts twice, and time Hackatime labels as AI coding isn't added. You need to be signed in to Ember with Hack Club.</p>
<p>It starts a day after Ember tells you about it. Projects only Hackatime has show as "Private project" on your profile. To start now and show their names:</p>
{cmd("ember auto on hackatime")}
<p>To stop it and delete the Hackatime part from Ember:</p>
{cmd("ember auto off hackatime")}
<h2 id="fixes">Common fixes</h2>
<ul>
<li><b>It says you need to sign in.</b> Run <code>ember login</code> first. The plugin needs your server.</li>
<li><b>Editor time isn't in my total.</b> That's on purpose. Editor plugins can't show whether you or an AI did the typing, so Ember keeps their time apart. Code you type yourself counts <a href="../time.html#hand">another way</a>. Don't add its time to your editor plugin's: they overlap.</li>
</ul>
''')

ALL = TOOLS[:N_HOOKED] + TOOLS[N_HOOKED:] + [GIT, BROWSER, SSH, WAKATIME]
SLUG_FILE = {t["slug"]: f"tools/{t['slug']}.html" for t in ALL}


def tool_pages():
    out = {}
    hooked_rows = ''.join(f'<div class="toolrow"><a href="{t["slug"]}.html">{t["name"]}</a><span>{t["short"]}</span></div>' for t in TOOLS[:N_HOOKED])
    reader_rows = ''.join(f'<div class="toolrow"><a href="{t["slug"]}.html">{t["name"]}</a><span>{t["short"]}</span></div>' for t in TOOLS[N_HOOKED:])
    other_rows = ''.join(f'<div class="toolrow"><a href="{t["slug"]}.html">{t["name"]}</a><span>{t["short"]}</span></div>' for t in (GIT, BROWSER, SSH, WAKATIME))
    body = f'''
<h1>Set up your tool</h1>
<p class="lead">Pick the AI tool you use. Most take one command.</p>
<p>The quick way is <code>ember setup all --write</code>. It sets up every tool with a hook that it finds on your computer, except Amp and Antigravity.</p>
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
                                   "List of every AI coding tool Ember supports and how each is connected: hooks for Claude Code, Cursor, Copilot, Junie and others; log readers for Codex, Cline and others; plus git, the browser extension, AI on a server over SSH, and WakaTime.",
                                   body, toc=[("hooks", "Need a hook"), ("readers", "Need nothing"), ("more", "More ways")])
    order = ALL
    for i, t in enumerate(order):
        prev = order[i - 1] if i else None
        nxt = order[i + 1] if i + 1 < len(order) else None
        pager = '<div class="pager">' + (f'<a href="{prev["slug"]}.html">← {prev["name"]}</a>' if prev else '<a href="index.html">← All tools</a>') + \
            (f'<a href="{nxt["slug"]}.html">{nxt["name"]} →</a>' if nxt else '<a href="index.html">All tools →</a>') + '</div>'
        body = f'<p><a href="index.html">All tools</a></p><h1>{t["name"]}</h1>' + t["body"] + pager
        toc = [("setup", "Set up" if t["kind"] != "reader" else "How it works"), ("check", "Check it works"), ("fixes", "Common fixes")]
        if t["slug"] == "ssh":
            toc = [("setup", "Set up"), ("honest", "Not counted twice"), ("check", "Check it works"), ("fixes", "Common fixes"), ("remove", "Remove")]
        elif t["slug"] == "wakatime":
            toc = [("setup", "Editor time"), ("hackatime", "One total"), ("fixes", "Common fixes")]
        elif t["slug"] == "browser":
            toc.insert(1, ("projects", "Which project"))
        else:
            toc.append(("remove", "Remove"))
        desc = f"Ember setup page for {t['name']}: the exact command to connect it, how to check it works, and common fixes."
        out[f"tools/{t['slug']}.html"] = page(f"tools/{t['slug']}.html", f"{t['name']} setup", desc, body, toc=toc)
    return out
