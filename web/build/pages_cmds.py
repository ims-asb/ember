"""Command reference. Every command and flag in crates/ember/src/args.rs and cli.rs on main."""
from layout import esc, page

# (id, group, usage lines, what it does (HTML), [(flag, meaning HTML)])
CMDS = [
    # Getting going
    ("setup", "Set up", ["ember setup <tool|git|browser|terminal|all> [--write] [--remove]"],
     "Connects Ember to an AI tool. Without <code>--write</code> it only shows the change. Tools: <code>claude-code</code>, <code>cursor</code>, <code>copilot</code>, <code>gemini</code>, <code>opencode</code>, <code>qwen</code>, <code>amp</code>, <code>antigravity</code>, <code>droid</code>, <code>windsurf</code>, <code>kilo</code>, <code>junie</code>, plus <code>git</code> (run inside a project), <code>browser</code>, <code>terminal</code> (for <code>ember tries</code>) and <code>all</code>. <code>all</code> leaves <code>git</code>, <code>browser</code> and <code>terminal</code> for you to add. <a href=\"tools/index.html\">Setup pages</a>.",
     [("--write", "Make the change. A <code>.ember-backup</code> copy of the old file is kept."),
      ("--remove", "Take Ember out of that tool instead. Add <code>--write</code> to do it.")]),
    ("doctor", "Set up", ["ember doctor"],
     "Checks everything: sign-in, every tool's hook, the git hook, Codex, your log, syncing, locks and folder privacy. Each problem comes with a \"Fix:\" line. It exits with an error if something essential is broken.", []),
    ("import", "Set up", ["ember import"],
     "Reads new sessions from tools that need no setup: Codex, Cline, Roo Code, Kilo Code, Pi, Hermes Agent and Freebuff. <code>report</code>, <code>sync</code>, <code>export</code>, <code>receipt</code>, <code>explain</code> and <code>live</code> do this by themselves.", []),
    ("update", "Set up", ["ember update [--check]", "ember update --auto <on|off>", "ember update --notices <on|off>"],
     "Downloads the newest release, checks its hash, and replaces itself. From v0.1.4 the command line does this on its own about once a day, starting a day after it told you. It only installs full releases that have been out for a day. The desktop app updates with its installer.",
     [("--check", "Only say whether there's a newer version."),
      ("--auto on|off", "Turn updating on its own on or off."),
      ("--notices on|off", "Turn the once-a-day notice on or off. Off also stops updating on its own. <code>EMBER_NO_UPDATE_CHECK=1</code> does the same.")]),

    # Seeing your time
    ("status", "Your time", ["ember status"],
     "Whether Ember is recording, which folders you excluded, whether you're signed in, Hackatime, the last event it saw (with project and tool), and your time today.", []),
    ("report", "Your time", ["ember report [--days N]"],
     "A table per project: time credited to you, how much of it was inferred, time the AI ran alone, and prompts. Then your total.",
     [("--days N", "Only the last N days. Without it: all time.")]),
    ("explain", "Your time", ["ember explain [--date YYYY-MM-DD] [--project NAME] [--all]", "ember explain --web [--date YYYY-MM-DD] [--days N] [--project NAME] [--out FILE]"],
     "One day, action by action: what each earned and which rule or break decided it. Uses your local time.",
     [("--date YYYY-MM-DD", "Which day. Default: today."),
      ("--project NAME", "Only this project."),
      ("--all", "List every action, not just the ones a rule or break changed."),
      ("--web", "Draw a timeline page instead and open it in your browser. It's a private file, <code>~/.ember/explain.html</code>, and nothing is uploaded."),
      ("--days N", "With <code>--web</code>: how many days, from 1 to 31. Default 7, ending on <code>--date</code>."),
      ("--out FILE", "With <code>--web</code>: write the page here and don't open it. Use this if your browser can't read <code>~/.ember</code> (Ubuntu's built-in Firefox can't).")]),
    ("map", "Your time", ["ember map [FILE] [--project NAME]", "ember map --web [--project NAME] [--out FILE]"],
     "Run it in your project's folder. It guesses which files your hours went into and how much of that you changed again later, from your commits and the files Claude Code changed. Name a file to see the time beside its lines. It never adds time, and nothing is sent.",
     [("--project NAME", "The project's name in Ember, if it isn't the folder's name."),
      ("--web", "Draw a page instead and open it in your browser. It's a private file, <code>~/.ember/map.html</code>, with file names and commit messages but no code."),
      ("--out FILE", "With <code>--web</code>: write the page here and don't open it.")]),
    ("move", "Your time", ["ember move --from OLD --to NEW [--date YYYY-MM-DD [--start HH:MM] [--end HH:MM]]", "ember move list", "ember move undo [NUMBER]"],
     "Puts time logged under the wrong project under the right one. Your log isn't edited: the move is a new entry in it. <a href=\"time.html#move\">More</a>.",
     [("--from OLD", "The project the time is under now."),
      ("--to NEW", "The project it belongs to."),
      ("--date YYYY-MM-DD", "Only that day. Without it, all of the project's time."),
      ("--start HH:MM / --end HH:MM", "Only part of that day, in your local time. They need <code>--date</code>."),
      ("list", "Show your moves and their numbers."),
      ("undo [NUMBER]", "Take a move back. Without a number, the newest one.")]),
    ("recap", "Your time", ["ember recap [--date YYYY-MM-DD]"],
     "One week, Monday to Sunday, day by day and by project. Without a date: last week, or this week so far when last week is empty. The same view is on your server at <code>/recap/&lt;name&gt;</code>.",
     [("--date YYYY-MM-DD", "Any day in the week you want.")]),
    ("goal", "Your time", ["ember goal", "ember goal set HOURS [--daily|--weekly] [--project NAME]", "ember goal clear [--daily|--weekly] [--project NAME]"],
     "Shows, sets or clears a time goal. A goal is daily unless you say <code>--weekly</code>.",
     [("set HOURS", "Set a goal, like <code>ember goal set 2</code>."),
      ("clear", "Remove goals. Narrow it with the flags."),
      ("--daily / --weekly", "Which kind of goal. Not both."),
      ("--project NAME", "A goal for one project instead of all.")]),
    ("journal", "Your time", ["ember journal [--project NAME] [--hours N] [--print]"],
     "Writes a devlog draft from your time, prompt counts and your own commit messages, and saves it in <code>~/.ember/journal</code> for you to edit. Nothing is uploaded.",
     [("--project NAME", "Which project. Default: this folder's."),
      ("--hours N", "How far back to look. Default 24, from 1 to 2160."),
      ("--print", "Print the draft instead of saving it.")]),
    ("verify", "Your time", ["ember verify"],
     "Checks your log's chain from start to end. Says <code>ok: N entries, chain intact</code> if nothing was changed.", []),
    ("export", "Your time", ["ember export [--days N]"],
     "Prints, as JSON, exactly what a sync would send: daily totals, work blocks, device ID and time zone.",
     [("--days N", "How many days. Default 30.")]),
    ("live", "Your time", ["ember live"],
     "Prints today's time, the day strip, the week, time per tool and agents running now, as JSON. Made for apps that show Ember's numbers.", []),
    ("lookback", "Your time", ["ember lookback"],
     "Shows the hours you worked with Claude Code before you had Ember, worked out from the files it keeps on your computer. Anyone can edit those files, so these hours are never verified. They aren't in your reports, syncs or receipts, and nothing is saved or sent. Claude Code deletes old files after 30 days unless told otherwise, so it may not go back far.", []),
    ("read-check", "Your time", ["ember read-check [--days N]"],
     "How many AI lines you committed, and how many of them had been on your screen in VS Code, per project. Ember's VS Code extension counts them. It can't tell whether you read a line, or what you read in the AI tool itself. It never changes your time.",
      [("--days N", "How many days. Default 7, up to 91.")]),
    ("tries", "Your time", ["ember tries [--days N]"],
     "How often your tests, program, builds or board flashes failed in a terminal before they worked, like \"tests failed 4 times over 38 min, then worked\". Off until you run <code>ember setup terminal --write</code>. Works in bash and zsh. It never keeps the command and never changes your time.",
     [("--days N", "How many days. Default 7, up to 91.")]),
    ("tokens", "Your time", ["ember tokens <on|off>", "ember tokens [--days N]"],
     "Adds up how many tokens each AI model used, from Claude Code's and Codex's own logs. Off until you turn it on. Saves and sends nothing.",
     [("on / off", "Turn token stats on or off. It also shows an estimated cost per model at API list prices, which is not what a subscription bills you."),
      ("--days N", "How many days to add up.")]),

    # Pausing
    ("pause", "Pause and skip", ["ember pause", "ember resume"],
     "<code>pause</code> stops all recording, Kindle included, until you run <code>resume</code>.", []),
    ("exclude", "Pause and skip", ["ember exclude [FOLDER] [--list]", "ember include [FOLDER]"],
     "<code>exclude</code> stops Ember recording work in a folder's project. <code>include</code> undoes it. Without a folder, it uses the one you're in. Time from before stays; time while excluded is never written down.",
     [("--list", "Show your excluded folders.")]),

    # Server
    ("login", "Sign in and sync", ["ember login --server URL --browser", "ember login --server URL [--token TOKEN]"],
     "Signs in to an Ember server. The public one is <code>https://ember.luke1i.hackclub.app</code>; a program with its own server gives you its URL.",
     [("--server URL", "The server's URL. With <code>--browser</code> you can leave it out to use the public server (v0.1.3 and newer)."),
      ("--browser", "Sign in through your browser. Easiest."),
      ("--token TOKEN", "Use a token you already have. It ends up in your shell history, so the <code>EMBER_TOKEN</code> variable, or pasting it when asked, is safer.")]),
    ("sync", "Sign in and sync", ["ember sync [--days N]"],
     "Sends your daily totals and work blocks to the server now. It also happens by itself while you work, at most every 5 minutes.",
     [("--days N", "How many days to send. Default 7."),
      ("--quiet", "Print nothing unless something goes wrong. (Not shown in <code>ember help --all</code>.)")]),
    ("receipt", "Sign in and sync", ["ember receipt [--project NAME] [--hours N] [--out FILE] [--kindle NAME] [--read-check] [--tries] [--submit [--yes]]"],
     "Builds a receipt for one project. Run it inside the project folder so your commits are included. Without <code>--submit</code> or <code>--out</code>, it shows a preview.",
     [("--project NAME", "Which project. Default: this folder's."),
      ("--hours N", "How far back. Default 24, from 1 to 2160."),
      ("--out FILE", "Save the receipt to a file instead."),
      ("--kindle NAME", "Add a summary of a Kindle timelapse: times, counts and a hash, with no pictures. The server can't check it and it changes no hours."),
      ("--read-check", "Add two numbers from VS Code: how many AI lines you committed, and how many had been on your screen. The server can't check them and they change no hours."),
      ("--tries", "Add counts from <code>ember tries</code>: runs, failures, and the longest row of failures. The server can't check them and they change no hours."),
      ("--submit", "Sync, show what becomes public, ask, then send it and print the link."),
      ("--yes", "Don't ask before sending. Needed when there's no terminal to ask in.")]),
    ("link", "Sign in and sync", ["ember link [GITHUB_URL] [--project NAME]"],
     "Adds a GitHub link to a project on your profile. Without a URL it uses the repo's <code>origin</code>.",
     [("--project NAME", "Which project. Default: this folder's.")]),
    ("private", "Sign in and sync", ["ember private <on|off> [--project NAME]"],
     "Shows a project as \"Private project\" on your public profile, or shows its name again. Its hours still count.",
     [("--project NAME", "Which project. Default: this folder's.")]),
    ("leaderboard", "Sign in and sync", ["ember leaderboard [join|leave|status] [PROGRAM]"],
     "Join or leave the public daily and weekly boards. Off unless you join. Shows only your username and time. With a program name, it joins or leaves that program's weekly board instead, which shows your username and days worked, and so shows you are in the program.", []),
    ("devices", "Sign in and sync", ["ember devices", "ember devices remove ID_PREFIX"],
     "Lists computers that synced to your account. <code>remove</code> retires one by the start of its ID (4 characters will do). Its time stays.", []),
    ("remote", "Sign in and sync", ["ember remote [list]", "ember remote add HOST [--install | --setup]", "ember remote skip HOST", "ember remote pull [HOST]", "ember remote watch", "ember remote remove HOST [--uninstall]", "ember remote release"],
     "Counts AI work on a server you reach over SSH, from your laptop. <a href=\"tools/ssh.html\">More</a>.",
     [("add HOST", "Start reading a server, with what you type after <code>ssh</code>."),
      ("--install", "With <code>add</code>: put Ember on the server and connect the AI tools there. It lists the steps and asks first."),
      ("--setup", "With <code>add</code>: Ember is already on the server, so only connect the AI tools there."),
      ("skip HOST", "Don't offer to set up this server again."),
      ("pull [HOST]", "Read the servers now."),
      ("watch", "Read them, and sync if you're signed in, every 5 minutes until you stop it."),
      ("remove HOST", "Read what's new, then stop. Counted time stays."),
      ("--uninstall", "With <code>remove</code>: also take Ember's hooks off the server, and the program if Ember put it there."),
      ("release", "Run on the server: let go of the computer that reads it.")]),
    ("wsl", "Sign in and sync", ["ember wsl [list]", "ember wsl add [DISTRO] [--user NAME] [--setup]", "ember wsl read", "ember wsl remove DISTRO [--user NAME]"],
     "On Windows: counts the AI tools you run inside WSL, on one timeline with Windows. It doesn't start WSL or keep it awake. Install Ember in the distro too, but sign in on Windows only. <a href=\"https://github.com/ims-asb/ember/blob/main/docs/wsl.md\">More</a>.",
     [("add [DISTRO]", "Start counting a distro. Name it if you have more than one."),
      ("--setup", "With <code>add</code>: also connect the AI tools in the distro."),
      ("--user NAME", "For a user that isn't the distro's default one."),
      ("read", "Read the running distros now."),
      ("remove DISTRO", "Read what's new, then stop. Counted time stays."),
      ("--to / --home / --id", "Ember uses these itself when it links a distro. You don't need them.")]),
    ("token", "Sign in and sync", ["ember token rotate"],
     "Swaps your sign-in token for a new one. The old one stops working.", []),
    ("logout", "Sign in and sync", ["ember logout [--revoke [--yes]]"],
     "Forgets the sign-in on this computer. The token keeps working on the server unless you add <code>--revoke</code>.",
     [("--revoke", "Also switch the token off on the server."),
      ("--yes", "Revoke even when it would leave the account with no way to sign in again.")]),
    ("account", "Sign in and sync", ["ember account export [--out FILE]", "ember account delete [--yes-delete-USERNAME]"],
     "<code>export</code> saves everything the server holds about you to one file. <code>delete</code> deletes your account and its data on the server, after you type your username. <a href=\"privacy.html#delete\">More</a>.",
     [("--out FILE", "Where to save the export."),
      ("--yes-delete-USERNAME", "Delete without the typed question, with your username in the flag, like <code>--yes-delete-maya</code>.")]),

    # Other sources
    ("auto", "Other time sources", ["ember auto", "ember auto on hackatime [--yes]", "ember auto off hackatime", "ember auto on|off activity", "ember auto on|off hand-coding", "ember auto on|off hand-edits", "ember auto on|off servers"],
     "Lists the automatic things and turns each on or off. They're on by default, but none starts before Ember has told you. <code>activity</code> counts keyboard and mouse use around your AI sessions (<a href=\"privacy.html#activity\">more</a>). <code>hand-coding</code> counts coding with no AI tool in use, and <code>hand-edits</code> logs the code you change yourself (<a href=\"time.html#hand\">more</a>). <code>hackatime</code> adds the time Hackatime has and Ember didn't see to one total, never verified (<a href=\"tools/wakatime.html#hackatime\">more</a>). <code>servers</code> notices a server you use over SSH and offers to set it up.",
     [("--yes", "Turn it on without asking.")]),
    ("wakatime", "Other time sources", ["ember wakatime [status]", "ember wakatime on [--yes]", "ember wakatime off"],
     "Sends your WakaTime editor plugin's time to your Ember server too, or stops. Hackatime keeps getting it. If you turned it on in v0.1.3 or older, run it again: those versions stopped it reaching Hackatime. <a href=\"tools/wakatime.html\">More</a>.",
     [("--yes", "Go ahead even though Ember can't find the key for the place the plugin sends to now, so that place gets no new time.")]),
    ("apps", "Other time sources", ["ember apps", "ember apps add APP [--project NAME]", "ember apps remove APP"],
     "Counts your time in art apps you choose, like Blender, Krita, Aseprite or GIMP, while you use the keyboard or mouse in them. <code>ember apps</code> lists what's chosen and what you can add. While any app is chosen, Ember starts with your computer to see it. It doesn't work over SSH or on some Wayland desktops (<a href=\"time.html#hand\">which ones work</a>).",
     [("add APP", "Start counting an app."),
      ("remove APP", "Stop counting it."),
      ("--project NAME", "With <code>add</code>: which project the time goes to. Default: the app's name.")]),
    ("event", "Other time sources", ["ember event <human_edit|test_run|commit> [--project NAME] [--tool NAME] [--secs N]"],
     "Logs one action by hand or from a script.",
     [("--project NAME", "Which project. Default: this folder's."),
      ("--tool NAME", "Which tool to log it as. Default <code>cli</code>."),
      ("--secs N", "For <code>test_run</code>: how long the run took.")]),

    # Kindle
    ("kindle", "Kindle timelapse", [
        "ember kindle record [--name N] [--every SECS] [--count N] [--low-cpu] [--camera DEVICE] [--app NAMES]",
        "ember kindle pause|resume [--name N]",
        "ember kindle verify [--name N] [--every SECS]",
        "ember kindle receipt [--name N] [--every SECS]",
        "ember kindle review [--name N]",
        "ember kindle stitch [--name N] [--fps N] [--out FILE] [--low-cpu]",
        "ember kindle share [--name N] [--days N] [--low-cpu]",
        "ember kindle links",
        "ember kindle unshare [--name N | --link ID | --all]",
        "ember kindle auto [on|off]"],
     "A timelapse of your screen. It stays on your computer unless you share the video. <code>record</code> takes a screenshot every few seconds until you press Ctrl+C. <code>verify</code> checks the pictures' chain. <code>receipt</code> prints a summary as JSON. <code>review</code> writes a page to look through it. <code>stitch</code> makes a video with ffmpeg.</p><p><code>share</code> plays the video, and once you type <code>share</code> it uploads it and gives you a link anyone can watch. It only works if your Ember server has timelapse links switched on. <code>links</code> lists what you've shared and <code>unshare</code> deletes it.</p><p><code>auto on</code> lets the desktop app start a timelapse by itself while you use a creative app. It's off until you say yes.",
     [("--name N", "Which timelapse. Default <code>default</code>. Saved in <code>~/.ember/kindle/N</code>."),
      ("--every SECS", "Seconds between pictures. Default 10, or 30 with <code>--low-cpu</code>."),
      ("--count N", "Stop after N pictures."),
      ("--low-cpu", "Fewer pictures and lighter video making."),
      ("--camera DEVICE", "Also take a camera picture each time. Needs ffmpeg."),
      ("--app NAMES", "Only picture these apps' windows. Linux with X11 only; it refuses on macOS, Windows and Wayland. A session keeps the apps it started with."),
      ("--fps N", "Video speed for <code>stitch</code>. Default 24."),
      ("--out FILE", "Where <code>stitch</code> saves the video. Default <code>timelapse.mp4</code> in the session folder."),
      ("--days N", "How long a shared video stays up, 1 to 30 days. Default 14."),
      ("--link ID", "Which shared video to delete. <code>links</code> shows the IDs."),
      ("--all", "Delete every video you've shared.")]),

    # Help
    ("help", "Help", ["ember help [--all]", "ember --version"],
     "<code>help</code> shows the short list. <code>--all</code> shows every command. <code>--version</code> (or <code>-V</code>, or <code>version</code>) prints the version.",
     [("--all", "Every command.")]),
    ("internal", "Used by other programs", ["ember hook <tool>", "ember native-host"],
     "Your AI tools run <code>hook</code> when something happens, and the browser extension runs <code>native-host</code>. You don't run these yourself.", []),
]


def commands():
    groups = []
    for c in CMDS:
        if c[1] not in groups:
            groups.append(c[1])
    parts = ['<h1>Command reference</h1><p class="lead">Every <code>ember</code> command and flag on <code>main</code>.</p>',
             '<p>Flags are always spelled out (<code>--days</code>, never <code>-d</code>). A wrong flag or an extra word stops the command with an error, so a typo can\'t quietly do the wrong thing. Folder-based commands use the project of the folder you\'re in unless you give <code>--project</code>.</p>']
    toc = []
    name = lambda usage: " / ".join(dict.fromkeys(u.split()[1] for u in usage))
    parts.append('<label class="find-cmd" id="find-cmd" hidden>Filter commands<input type="search" autocomplete="off" spellcheck="false" placeholder="receipt, sync, --days"></label>')
    parts.append('<p class="out" id="no-cmd" role="status"></p>')
    parts.append('<ul class="cmd-index" data-noindex>' + ''.join(f'<li><a href="#{c[0]}">{esc(name(c[2]))}</a></li>' for c in CMDS if c[0] != "internal") + '</ul>')
    for g in groups:
        gid = "g-" + g.lower().replace(" ", "-")
        toc.append((gid, g))
        parts.append(f'<h2 id="{gid}">{esc(g)}</h2>')
        for cid, grp, usage, what, flags in CMDS:
            if grp != g:
                continue
            parts.append(f'<section class="cmd-doc"><h3 id="{cid}">{esc(name(usage))}</h3>')
            parts.append('<pre><code>' + '\n'.join(esc(u) for u in usage) + '</code></pre>')
            parts.append(f'<p>{what}</p>')
            if flags:
                rows = ''.join(f'<tr><td><code>{esc(f)}</code></td><td>{m}</td></tr>' for f, m in flags)
                parts.append(f'<div class="scroll"><table class="stack"><thead><tr><th>Flag</th><th>What it does</th></tr></thead><tbody>{rows}</tbody></table></div>')
            parts.append('</section>')
    parts.append('<h2 id="env">Settings you can change with variables</h2>')
    envs = [
        ("EMBER_DIR", "Use another folder instead of <code>~/.ember</code>."),
        ("EMBER_AUTO_SYNC=0", "Turn off the automatic sync."),
        ("EMBER_TOKEN", "A sign-in token for <code>ember login</code>, so it stays out of your shell history."),
        ("EMBER_INSTALL_DIR", "Where the Mac and Linux installer puts <code>ember</code>."),
        ("EMBER_VSCODE_DIR", "Where your editor keeps its settings, for Cline, Roo Code and Kilo Code."),
        ("CODEX_HOME, PI_CODING_AGENT_DIR, HERMES_HOME, FREEBUFF_CONFIG_DIR", "Where those tools keep their sessions, if not the usual place."),
        ("COPILOT_HOME", "Copilot's folder, if not <code>~/.copilot</code>."),
    ]
    parts.append('<div class="scroll"><table class="stack"><thead><tr><th>Variable</th><th>What it does</th></tr></thead><tbody>' +
                 ''.join(f'<tr><td><code>{esc(a)}</code></td><td>{b}</td></tr>' for a, b in envs) + '</tbody></table></div>')
    toc.append(("env", "Variables"))
    parts.append('<div class="pager"><a href="organizers.html">← For organizers</a><a href="faq.html">FAQ and fixes →</a></div>')
    return page("commands.html", "Command reference",
                "Reference for every ember command and flag: setup, doctor, report, explain, receipt, login, sync, export, account, kindle and more, plus environment variables.",
                ''.join(parts), toc=toc, scripts=("docs/assets/commands.js",))


# Every command line shown on the site, for the checker.
def all_usage():
    return [u for c in CMDS for u in c[2]]
