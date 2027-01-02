"""Start here, Privacy, Organizers and FAQ pages."""
from layout import cmd, os_tabs, page

# The public server. Ember has it built in from v0.1.3 (crates/ember, DEFAULT_SERVER).
SERVER = "https://ember.luke1i.hackclub.app"
LOGIN = f"ember login --server {SERVER} --browser"

SERVER_NOTE = (f'<div class="note"><p><b>Which server?</b> <code>{SERVER}</code> is the public one. '
               'If your program runs its own Ember server, it gives you that URL: use it instead. '
               'Tracking works without signing in.</p></div>')


def start():
    hero = '''<div class="hero"><h1>Getting started with Ember</h1>
<p>Five steps, from installing it to your first receipt. If you only want to see your own time, you can stop after step 3. The last two are for a public profile and for programs that check your hours.</p></div>'''

    install = os_tabs(
        "inst",
        '<p>Open <b>Terminal</b> and paste this:</p>'
        + cmd("curl -fsSL https://raw.githubusercontent.com/ims-asb/ember/main/scripts/install.sh | sh")
        + '<p>It puts <code>ember</code> in <code>~/.local/bin</code>. It also adds that folder to your PATH, so open a new Terminal window when it finishes.</p>',
        '<p>Open <b>PowerShell</b> and paste this:</p>'
        + cmd("irm https://raw.githubusercontent.com/ims-asb/ember/main/scripts/install.ps1 | iex")
        + '<p>It puts <code>ember.exe</code> in <code>%LOCALAPPDATA%\\Ember\\bin</code> and adds that folder to your PATH. Open a new PowerShell window after it finishes.</p>',
        '<p>Open a terminal and paste this:</p>'
        + cmd("curl -fsSL https://raw.githubusercontent.com/ims-asb/ember/main/scripts/install.sh | sh")
        + '<p>It puts <code>ember</code> in <code>~/.local/bin</code>. It adds that folder to your PATH if it isn\'t there yet. Open a new terminal when it finishes.</p>',
    )

    body = f'''
<h2 id="install" style="margin-top:0">1. Install Ember</h2>
<p>The installer downloads the newest release for your computer, checks it against the release's <code>SHA256SUMS</code> file, and stops if they don't match. It needs no admin rights.</p>
{install}
<p>Check that it worked:</p>
{cmd("ember --version")}
<p class="out">You should see <code>ember 0.1.4</code> or newer.</p>
<p>Release builds exist for Mac (Apple chips and Intel), Windows (x64) and Linux (x64 and ARM64). On anything else, build it yourself with Rust:</p>
{cmd("cargo install --git https://github.com/ims-asb/ember ember")}
<div class="note"><p><b>Want it somewhere else?</b> Set <code>EMBER_INSTALL_DIR</code> before you run the installer.</p></div>

<h2 id="connect">2. Connect your AI tool</h2>
<p>Ember learns what you do from small "hooks" that your AI tool runs when you send a prompt or when the AI finishes. This shows what Ember would change, without changing anything:</p>
{cmd("ember setup all")}
<p>This does it. It keeps a backup of every file it edits (it ends in <code>.ember-backup</code>):</p>
{cmd("ember setup all --write")}
<p><code>setup all</code> looks for Claude Code, Cursor, Copilot, Gemini CLI, opencode, Qwen Code, Droid, Windsurf, Kilo Code CLI and Junie. <b>Amp and Antigravity aren't found by <code>setup all</code></b>, so set them up by name. Codex, Cline, Roo Code, Kilo Code, Pi, Hermes and Freebuff need no setup at all. See <a href="tools/index.html">every tool</a>.</p>
<p>Restart your AI tool afterwards so it loads the new hooks. Then check:</p>
{cmd("ember doctor")}
<p class="out">Each line starts with ✓ (fine), – (not needed or not done yet) or ✗ (needs a fix). Every ✗ line comes with a "Fix:" line that says what to run.</p>

<h2 id="first">3. Track your first project</h2>
<p>There's no start button. Open your project folder and use your AI tool like you always do. Ember names the project after the folder that holds <code>.git</code>, or the folder you're in if there's no git.</p>
<p>Want your commits to count as your own work too? Run this once inside the project:</p>
{cmd("ember setup git --write")}
<p class="out">It says: "Your commits in this repository now count as your own work."</p>
<p>After a few prompts, see your time:</p>
{cmd("ember report")}
<p>It shows, per project, the time credited to <b>you</b>, how much of that was <b>inferred</b> (reading what the AI did), the time the <b>AI ran alone</b> (never counted), and how many prompts you sent. Want to see why each minute counted or didn't?</p>
{cmd("ember explain")}
<p><code>ember explain --web</code> draws the last week as a timeline in your browser. There's also a <a href="app.html">desktop app</a>.</p>
<p>For a whole week, day by day and by project, there's <code>ember recap</code>.</p>
<p>To check Ember is listening right now:</p>
{cmd("ember status")}
<p class="out">"Events logged" shows the last thing Ember saw, which project, and which tool sent it.</p>

<h2 id="signin">4. Sign in</h2>
<p>You only need to sign in to get a public profile, sync your totals and send receipts.</p>
{SERVER_NOTE}
{cmd(LOGIN)}
<p>Ember opens your browser to sign in with your Hack Club account, then waits. If the browser doesn't open, copy the URL it prints. When it says "Signed in.", it asks if you want to show up on the public boards. The answer is no unless you type yes. That question is only about the boards: your profile page, with your project names and hours, is public either way. <a href="privacy.html#who">Who can see what</a>.</p>
<p><b>Does "Continue with Hack Club" do nothing?</b> Some browsers block that button. Open <a href="{SERVER}/auth/login">{SERVER}/auth/login</a> instead, sign in there, and run the command it shows you.</p>
<p>After you sign in, Ember sends your daily totals by itself, at most every 5 minutes, while you work. To send them now:</p>
{cmd("ember sync")}
<p>Already have a sign-in token from your Ember site? Run <code>ember login --server {SERVER}</code> and paste it when it asks. Ember checks it with the server straight away.</p>

<h2 id="receipt">5. Send your first receipt</h2>
<p>A receipt is proof of your hours that a reviewer can check. It covers one project, for the last 24 hours unless you say otherwise. Run it <b>inside the project folder</b>, so your git commits are included:</p>
{cmd("ember receipt --submit")}
<p>First it syncs. Then it shows exactly what will become public and asks <code>Submit? [y/N]</code>. Type <code>y</code> and it prints the receipt's link. Send that link to your program.</p>
<p>Some useful changes:</p>
<ul>
<li>Longer window: <code>ember receipt --submit --hours 72</code> (any number from 1 to 2160).</li>
<li>Another project: <code>ember receipt --submit --project my-game</code> (commits are only added when you run it inside that project's folder).</li>
<li>Read it first without sending: <code>ember receipt --out receipt.json</code></li>
</ul>
<p>If the receipt has holds or notes, they're printed under the link. <a href="organizers.html#holds">What each one means</a>.</p>

<h2 id="next">What next</h2>
<ul>
<li><a href="time.html">How time counts</a>, with a timeline you can drag around.</li>
<li><a href="privacy.html">What leaves your computer</a> (short answer: counts, never your prompts or code).</li>
<li><a href="tools/ssh.html">AI tools on a server</a> you reach over SSH.</li>
<li><a href="faq.html">Something wrong?</a></li>
</ul>
<h3 id="uninstall">Removing Ember</h3>
<p>First, in each project where you added the git hook, run <code>ember setup git --remove --write</code>. The uninstaller doesn't touch git hooks.</p>
<p>Then, on Mac and Linux:</p>
{cmd("curl -fsSL https://raw.githubusercontent.com/ims-asb/ember/main/scripts/uninstall.sh | sh")}
<p>It takes Ember's hooks out of your tools and deletes the program. Your log in <code>~/.ember</code> stays. To delete that too, add <code>-s -- --purge</code> after <code>sh</code>.</p>
<p>Windows:</p>
{cmd("irm https://raw.githubusercontent.com/ims-asb/ember/main/scripts/uninstall.ps1 | iex")}
<p>Set <code>$env:EMBER_PURGE = '1'</code> first to delete your log too. Your server account is separate: see <a href="privacy.html#delete">deleting</a>.</p>
<div class="pager"><span></span><a href="tools/index.html">Set up your tool →</a></div>
'''
    toc = [("install", "Install"), ("connect", "Connect your AI tool"), ("first", "Track a project"),
           ("signin", "Sign in"), ("receipt", "Send a receipt"), ("next", "What next")]
    return page("index.html", "Start here",
                "Getting-started guide for Ember, a CLI that counts the time a person spends building with AI coding tools. "
                "Covers installing on Mac, Windows and Linux, connecting AI tools, signing in and sending a receipt. Orange Hack Club style help site with search.",
                body, toc=toc, hero=hero)


def privacy():
    body = f'''
<h1>Privacy</h1>
<p class="lead">Your prompts, code and file names never leave your computer. This page lists what Ember writes down and what it sends.</p>

<h2 id="never" style="margin-top:28px">What Ember never collects</h2>
<p>Prompt text, AI replies, code, file contents, file names, folder paths, window titles and keystrokes. When you send a prompt, the hook reads it once to count its words and letters, then throws it away.</p>
<p>One exception you start yourself: <code>ember kindle</code> takes screenshots. They stay on your computer unless you choose to share the video. <a href="#kindle">More below</a>.</p>

<h2 id="local">What stays on your computer</h2>
<p>Everything lives in one folder: <code>~/.ember</code> (on Windows, <code>%USERPROFILE%\\.ember</code>). Set <code>EMBER_DIR</code> to use another folder.</p>
<div class="scroll"><table class="stack"><thead><tr><th>File</th><th>What's in it</th></tr></thead><tbody>
<tr><td><code>ledger.jsonl</code></td><td>Your log. One line per event: the time, project name, tool, and what happened. For a prompt: how many letters and words, whether it was "generic", whether it ran with no person at the keyboard, and two hashes of its words. For an edit or commit: lines added, lines removed, bytes and files changed. Each line includes a hash of the line before, so edits to the log show up.</td></tr>
<tr><td><code>simhash_salt</code></td><td>A random secret mixed into the prompt hashes, so nobody can turn them back into words. It never leaves your computer.</td></tr>
<tr><td><code>device</code></td><td>A random ID for this computer.</td></tr>
<tr><td><code>config.json</code></td><td>Your server URL and sign-in token, after <code>ember login</code>.</td></tr>
<tr><td><code>seals.jsonl</code></td><td>Signed notes the server sends back after each sync. Receipts use them as proof.</td></tr>
<tr><td><code>journal/</code></td><td>Devlog drafts from <code>ember journal</code>, made from your own commit messages.</td></tr>
<tr><td><code>explain.html</code></td><td>The page <code>ember explain --web</code> writes: times, project names, tools and the rule behind each stretch. It loads nothing from the web.</td></tr>
<tr><td><code>map.html</code></td><td>The page <code>ember map --web</code> writes: file names, time and commit messages of one project, but no code. It loads nothing from the web.</td></tr>
<tr><td><code>submitted.jsonl</code></td><td>The project, time span and device of each receipt you sent, so <code>ember move</code> leaves that time alone.</td></tr>
<tr><td><code>reminder.json</code></td><td>Whether the desktop app's streak reminder is off, and the day it last reminded you.</td></tr>
<tr><td><code>remotes.json</code></td><td>Servers you added with <code>ember remote add</code>.</td></tr>
<tr><td><code>kindle/</code></td><td>Timelapse screenshots and videos, if you used <code>ember kindle</code>.</td></tr>
<tr><td><code>hand-edits/</code></td><td>For each git repo you used lately: its folder, project name, and when you and the AI were last active in it. On by default once Ember has told you. The code itself is only read, as hashes of lines kept in memory, and never written down or sent.</td></tr>
<tr><td>Small bookkeeping files</td><td>Where Ember got up to in each tool's logs, pause and excluded-folder settings, locks.</td></tr>
</tbody></table></div>
<p>Ember also edits your AI tools' settings files when you run <code>ember setup … --write</code>, and keeps a <code>.ember-backup</code> copy of each one.</p>
<div class="note"><p><b>Pick project names you're happy to show.</b> The project name is your folder's name, and it shows on your public profile once you sync. To hide it, run <code>ember private on</code> in that folder.</p></div>

<h2 id="activity">Keyboard and mouse use</h2>
<p>This is how reading and coding by hand count, and it is <b>on by default</b>. While you use an AI tool, and for 30 minutes after, a process on your computer asks the system every 2 seconds how long ago the keyboard or mouse was last used, and which app is in front. With no AI tool in use, time counts only within 10 minutes after a change you saved or a commit, in a git repo Ember knows. For that, Ember starts with your computer.</p>
<ul>
<li>It doesn't see which keys you press. It checks which app the mouse is over, not where it is. The app's name is compared with a built-in list of terminals, editors, AI coding apps and web browsers, then dropped. No window titles.</li>
<li>It also reads where the program in front is stored and, for Python, Node and the like, which file it was told to run. That is how trying your own game or app counts. Both are compared with your project folders, then dropped. On Windows only where the program is stored is read, and on Wayland nothing.</li>
<li>Your log gets stretches like "active for 60 seconds, project my-game". They're synced and put on receipts like your other events.</li>
<li>Nothing is looked at until <code>ember setup</code>, <code>ember report</code>, <code>ember status</code> or the desktop app has told you. <code>ember auto off activity</code> turns it off. <code>ember auto off hand-coding</code> turns off only the part with no AI.</li>
</ul>

<h2 id="sent">What gets sent, and when</h2>
<p><b>Nothing</b> is sent until you run <code>ember login</code>. After that:</p>
<h3 id="sync">Syncs</h3>
<p>While you work, Ember syncs by itself at most every 5 minutes. <code>ember sync</code> does it now. A sync sends exactly what <code>ember export</code> prints, so run that to see it:</p>
{cmd("ember export")}
<ul>
<li><b>Daily totals</b> per project: credited seconds, inferred seconds, AI-alone seconds, number of prompts and generic prompts.</li>
<li><b>Work blocks</b>: the start and end time of each stretch that counted, with its project, tool, and whether it was you, inferred, or the AI alone.</li>
<li>Your computer's random <b>device ID</b> and its <b>time zone offset</b> from UTC.</li>
<li>How many lines your log has and the hash of the newest one, so the server can tell later if the log was changed.</li>
</ul>
<p>To stop the automatic syncs, set <code>EMBER_AUTO_SYNC=0</code> and run <code>ember sync</code> yourself.</p>
<h3 id="receipt-data">Receipts</h3>
<p>Only when you run <code>ember receipt --submit</code>, and only after you say yes. A receipt holds:</p>
<ul>
<li>that project's events in the window (times, kinds, word counts, edit sizes);</li>
<li>that project's git commits in the window: hash, time and <b>subject line</b> (text you wrote, so read it first), and lines and files changed;</li>
<li>your other projects' events, shrunk to hashes, so the chain still checks out but nothing about them shows. The exception is time you moved here with <code>ember move</code>: those events are sent in full, <b>with the name of the project they were logged under</b>. The preview names it before you say yes.</li>
<li>the seals from your earlier syncs.</li>
</ul>
<p>Receipts are public to anyone with the link.</p>
<h3 id="other-sends">Other things that get sent</h3>
<ul>
<li><code>ember link</code> sends the GitHub URL you give it.</li>
<li><code>ember wakatime on</code> sends your editor's WakaTime plugin data to your Ember server, and still to Hackatime or wherever it went before. It has file paths and line numbers in it; the Ember server throws those away and keeps only the time, project, category and whether you saved. Your Hackatime key stays on your computer and only goes to Hackatime. <code>ember pause</code> and <code>ember exclude</code> keep that time from the Ember server, not from Hackatime.</li>
<li>If you're signed in, the server asks Hackatime for your public time, by the Slack ID you signed in with. It starts a day after Ember tells you, and <code>ember auto off hackatime</code> stops it and deletes that time. Projects only Hackatime has show as "Private project" unless you run <code>ember auto on hackatime</code>. With an older server, your computer reads and sends your daily Hackatime totals instead. Your Hackatime key only ever goes to Hackatime.</li>
<li>Once a day at most, Ember asks GitHub whether a newer release is out, and the command line installs it a day after it came out. <code>ember update --auto off</code> stops the installing. <code>ember update --notices off</code> or <code>EMBER_NO_UPDATE_CHECK=1</code> stops both.</li>
</ul>
<h3 id="remote-data">Servers you read over SSH</h3>
<p><code>ember remote</code> copies the server's Ember events into your laptop's own log over your own <code>ssh</code>. They then sync like any other time, so nothing new leaves your laptop. The server itself never signs in. <a href="tools/ssh.html">More</a>.</p>
<h3 id="chat-data">Web chats</h3>
<p>With "Count time on" ticked for ChatGPT or Claude in the browser extension, Ember writes down the times you were active in a chat and its project. It never reads what you or the AI wrote. <a href="tools/browser.html">More</a>.</p>

<h2 id="who">Who can see what</h2>
<p><b>Anyone</b> can see your username, hours per project and per day, your verified hours, when you last synced, your receipts, and repo links you added. They can also see when in the day you worked, rounded to 15 minutes. Profiles are at <code>/u/your-name</code>, receipts at <code>/s/id</code>. This is so whether or not you join the boards.</p>
<ul>
<li><code>ember private on</code> shows a project as "Private project" on your profile. Its hours still count. A receipt's data still includes the project's name.</li>
<li>The public boards are off until you run <code>ember leaderboard join</code>. They show your username, rank and time, never project names.</li>
<li>A program's weekly board is a separate choice: <code>ember leaderboard join PROGRAM</code>. It shows anyone your username and how many days that week you worked on your program project, so <b>it shows that you're in the program</b>. It shows no hours or project names. <code>ember leaderboard leave PROGRAM</code> takes you off.</li>
<li>Your profile shows badges for days built, longest streak and verified public projects, never for hours.</li>
<li>If you moved time into a receipt's project from a private project, the receipt's public data leaves out the raw events.</li>
<li>A reviewer reading your receipt sees the project name, hours, prompt counts, commit subjects, and holds and notes.</li>
<li>Your profile also draws a year of days, darker on days with more logged time. It uses the same daily totals the profile already shows. Verified time per day isn't public, so it isn't drawn.</li>
<li>The weekly recap at <code>/recap/your-name</code> regroups that same logged time by day and project for one week. Private projects are added together with no name.</li>
<li>Nobody can read your prompts, code or files. The server never gets them.</li>
</ul>

<h2 id="export">Get a copy of your server data</h2>
{cmd("ember account export --out my-ember-data.json")}
<p>One file with everything the server holds about you: account, daily totals, syncs, receipts, editor time, private projects and repo links. Only you can open the file.</p>

<h2 id="delete">Delete your data</h2>
<p><b>On the server:</b></p>
{cmd("ember account delete")}
<p>It asks you to type your username to be sure. Then the server deletes your account and everything tied to it, receipts too, and Ember forgets your sign-in on this computer. A program's record of hours it already approved for you is kept, with your user number but not your name. The server also keeps hashes of the log entries a program approved time for, with no account, name, project or time, so the same hours can't be paid twice. Your log on your computer stays, so <code>ember report</code> still works.</p>
<p><b>On your computer:</b> delete the <code>~/.ember</code> folder. Or run the uninstaller with <code>--purge</code> (see <a href="index.html#uninstall">Removing Ember</a>).</p>
<p><b>Just stop using a sign-in:</b> <code>ember logout</code> forgets it here. <code>ember logout --revoke</code> also switches it off on the server. <code>ember token rotate</code> swaps it for a new one.</p>

<h2 id="kindle">Kindle timelapse</h2>
<p><code>ember kindle record</code> takes a screenshot every few seconds and saves it in <code>~/.ember/kindle</code>. With <code>--camera</code> it takes a camera picture each time too. The pictures and video stay on your computer unless you share the video yourself. Make sure everyone who could be on camera is okay with it.</p>
<p><code>ember kindle share</code> puts the video behind a link, if your Ember server has that switched on. It plays the video for you first, and sends nothing until you type <code>share</code>. The camera pictures aren't in it. Anyone with the link can watch it and save a copy, so check it for messages, names and faces. The server deletes it after 14 days (you can pick 1 to 30), or sooner if you run <code>ember kindle unshare</code>.</p>
<p>The desktop app can start a timelapse by itself while you work in a creative app like Blender or Krita. It asks you once and is off until you say yes. A picture shows everything on your screen, and Ember can't tell which file is open, so files from folders you excluded are pictured too. Pause Ember first. The pictures can take up to 5 GB.</p>
<p>If you run <code>ember receipt --kindle NAME</code>, the receipt gets a short summary of that timelapse: the first and last picture times, how many pictures, pauses and repeats, active time, and a hash of the last picture. No pictures, no video, no session name and no app list. The server can't check it, and it changes no hours. A reviewer who wants to see the timelapse has to ask you for it.</p>

<h2 id="lookback">Before Ember</h2>
<p><code>ember lookback</code>, and <code>ember setup</code> the first time, read the sessions Claude Code keeps in <code>~/.claude/projects</code> to work out your hours from before you had Ember. They count the words of each prompt and drop the text, and look up when you made commits in those folders. Nothing is saved or sent, and folders you excluded are left out.</p>

<h2 id="read-check">Read check</h2>
<p>Ember's VS Code extension puts a blue edge beside new lines you didn't type, until they've been on your screen long enough to read. When you commit, Ember saves two numbers on your computer: how many of those lines there were, and how many had been on your screen. No code and no file names.</p>
<p>They're only sent if you run <code>ember receipt --read-check</code>, and then they show on the public receipt. The server can't check them, and they change no hours. Turn it off with <code>ember.readCheck</code> in VS Code's settings.</p>

<h2 id="tries">Terminal tries</h2>
<p>Off until you run <code>ember setup terminal --write</code>. Then, when you run your program, its tests, a build or a board flash in bash or zsh, Ember saves which of the four it was, when, how long it took and whether it failed. It never saves the command. It stays off in the terminals of editors like VS Code and Cursor.</p>
<p>The counts are only sent if you run <code>ember receipt --tries</code>, and then they show on the public receipt. The server can't check them, and they change no hours.</p>

<h2 id="tokens">Token stats</h2>
<p>Off until you run <code>ember tokens on</code>. Then <code>ember tokens</code> adds up how many tokens each AI model used, from Claude Code's and Codex's own logs. Only the model name, time and counts are read, and nothing is saved or sent. It also shows an estimated cost per model at API list prices, which isn't what a subscription bills you.</p>
<div class="pager"><a href="time.html">← How time counts</a><a href="organizers.html">For organizers →</a></div>
'''
    toc = [("never", "Never collected"), ("local", "On your computer"), ("sent", "What gets sent"),
           ("activity", "Keyboard and mouse"), ("who", "Who can see what"), ("export", "Get a copy"), ("delete", "Delete"), ("kindle", "Kindle"), ("lookback", "Before Ember"), ("read-check", "Read check"), ("tries", "Terminal tries"), ("tokens", "Token stats")]
    return page("privacy.html", "Privacy",
                "Ember's privacy page: which files stay on your computer, exactly what a sync or receipt sends, who can see your profile, and how to export or delete your data.",
                body, toc=toc)


HOLDS = [
    ("Log chain broken at entry N", "The log was edited, or has a gap. Serious."),
    ("Events outside the submitted window", "Usually old history that was read in late. Check the dates."),
    ("Entries timestamped earlier than entries before them", "The clock went backwards, or the log was put together out of order. Tools read after the fact (Codex, Pi, Hermes, Freebuff, Cline, Roo Code, Kilo Code) are left out of this check."),
    ("Claims X min but the log supports Y min", "The hours asked for are more than the rules give."),
    ("N of M prompts reuse about half of one prompt's subject words", "The same request, reworded and sent again and again."),
    ("N prompts have a SimHash but no MinHash", "An old Ember, or a hash was stripped out to dodge the check above."),
    ("N prompts are all of similar length", "15 or more prompts of nearly the same length. Hand-written prompts vary far more."),
    ("N of M edits report the same diffstat down to the byte", "Real edits don't repeat exactly."),
    ("N of M prompts are near-duplicates", "Probably one prompt sent in a loop."),
    ("The edits claim over 8 times as many lines as the commits", "Edits add up to 400+ lines, but the commits show far fewer. Check a commit hash against the repo."),
    ("N of M prompts were marked as non-interactive runs", "Most prompts came from runs like <code>claude -p</code> or <code>codex exec</code>, with no person typing."),
    ("Entry N differs from the one this account synced earlier", "The log was rewritten after a sync. Serious."),
    ("Entries timestamped after the server received them, in the future, or before 2020", "The computer's clock was changed."),
    ("Seals that fail their check", "A sync proof was forged or belongs to another account."),
    ("Activity is unusually regular, or repeats the same pattern every N s", "Events on an even beat, or a short loop. Looks like a script."),
    ("A day claims over 16 hours", "Honest marathons can trip this. Ask."),
    ("Over 6 hours with no break of 20 minutes", "People stop to eat and rest."),
    ("N minutes of typing time in one day come from receipts with prompts but no edit, test or commit", "Several receipts of nothing but prompts. It can be a script hopping between folders, or a day of steering AIs. Ask what was made."),
    ("Another account synced this same log first", "One account is a copy. The copy is held; if nobody was first, both are."),
    ("N min of the time moved here from another project was already submitted on an earlier receipt", "The same time was sent twice under two project names. Serious."),
    ("More than 500 moves between projects on one receipt", "None of the moves were read."),
    ("This account sent too many receipts from around that time to compare them all", "Too many to check against each other."),
]

NOTES = [
    ("Many hours, few committed lines", "Shown first, in bold. 3+ hours with over 10 minutes per committed line. Images count as 0 lines, and long debugging can end in a tiny fix. Look at the repo."),
    ("Many generic prompts", "6+ prompts, over a third like \"continue\". Each is already capped at 1 minute."),
    ("Over an hour with no commits", "Could be research or design. Ask what was made."),
    ("The AI ran alone more than 4x as long as the person worked", "Mostly watching an agent. That time never counts anyway."),
    ("No hand edits logged", "20+ actions and no edit by hand. Normal for someone who works only through an AI in a terminal."),
    ("N min credited for X changed lines", "Over 10 minutes per changed line, across an hour or more."),
    ("Entries first seen late, or not synced yet", "Not verified, because the server didn't see them in time."),
    ("Overlaps an earlier submission", "Those minutes are already counted on the other receipt, so they count once."),
    ("N min overlap an earlier receipt for another project", "Counted once, on the earlier receipt."),
    ("N min of this time was logged under another project and moved here", "The submitter used <code>ember move</code>. That it belongs here is their word."),
    ("N min logged in this project was moved to another project", "Not counted here."),
    ("N moves into this project say they brought far more time than their log entries earn", "Only what the entries earn is counted."),
    ("N min of N come from browser ticks", "Most of the time is the browser extension saying a page was in use, which shows nothing about what was made."),
    ("N prompts came from Pi or Hermes logs", "Those tools don't record whether a person or a script typed the prompt."),
    ("Codex events imported more than 6 hours later", "Ember reads Codex's logs after the fact. They aren't verified; judge whether the delay is normal."),
    ("N entries were in a receipt approved under an account that has since been deleted", "Those are not counted again."),
    ("Nothing in this receipt was seen by the server before it was submitted", "No sync covered it, so none of it is verified."),
]


def organizers():
    holds = ''.join(f'<tr><td>{a}</td><td>{b}</td></tr>' for a, b in HOLDS)
    notes = ''.join(f'<tr><td>{a}</td><td>{b}</td></tr>' for a, b in NOTES)
    body = f'''
<h1>For program organizers</h1>
<p class="lead">For when you run a program, like a Hack Club YSWS, and people send you Ember receipts. Here's how to ask for them and how to read them.</p>

<h2 id="accept" style="margin-top:28px">Accept Ember in your program</h2>
<ol class="steps">
<li><b>Tell people which server to use.</b> They need its URL to sign in. For the public server that's <code>{LOGIN}</code>.</li>
<li><b>Ask for a receipt link.</b> Each person runs <code>ember receipt --submit</code> inside their project and sends you the link it prints. It looks like <code>https://YOUR-SERVER/s/…</code>. Anyone can open it. You don't need Ember installed.</li>
<li><b>Read the reviewer card</b> at the top of the receipt (below).</li>
<li><b>Paste the justification.</b> A receipt with no holds has ready-made text. It's meant for the "Optional - Override Hours Spent Justification" field in your program's YSWS Airtable base. It lists the project, the window, the hours, prompts, commits, the checks, every note, and the link.</li>
</ol>

<h2 id="read">Read a receipt</h2>
<p>A receipt is one project's proof for one stretch of time. The server checks it itself and doesn't trust the person's computer:</p>
<dl class="terms">
<dt>Chain</dt><dd>Every log entry carries a hash of the one before. Editing, deleting or reordering an entry breaks the chain.</dd>
<dt>Recompute</dt><dd>The server runs the <a href="time.html">same counting rules</a> again on the events and compares with the hours claimed.</dd>
<dt>Anchors</dt><dd>It compares the log with what the person synced earlier. A log rebuilt later won't match.</dd>
<dt>Holds and notes</dt><dd>It lists anything that should stop the time (a hold) or that you should look at (a note).</dd>
</dl>
<p>Rows marked "reported by the submitter", "from the submitter's git" or "from the submitter's computer" are the person's word, not checked by the server. That covers commits, commit sizes, test runs and the non-interactive mark.</p>
<p><b>Verified time</b> is time from a receipt whose chain is intact and that has no holds. A check that couldn't run says "not checked".</p>
<h3 id="audit">A quick check, in five steps</h3>
<ol>
<li>Is the chain OK? Any holds or notes?</li>
<li>Are the claimed hours the same as the recomputed hours, or lower?</li>
<li>Do the commit subjects and times match the project?</li>
<li>Does the session look human: prompts spread out, with edits, tests and commits between?</li>
<li>Open the repo. Does its history line up?</li>
</ol>
<p>A receipt proves the log wasn't changed later and the hours follow the rules. It can't prove who sat at the keyboard. That's why a person (you) decides.</p>

<h2 id="holds">Holds</h2>
<p>A hold stops verified time. It means someone should look. Honest people get them too. A program reviewer can approve hours with a written reason, and a reviewer can also release a hold.</p>
<div class="scroll"><table class="stack"><thead><tr><th>Hold</th><th>What it means</th></tr></thead><tbody>{holds}</tbody></table></div>

<h3 id="release">Releasing a hold</h3>
<p>An honest person can trip a hold that is about how the work looks. Once you've looked and the work is honest, a reviewer of a program the person is in can release it, with a written reason. Then the receipt's time counts as verified by the usual rules: only time the server saw within 6 hours, counted once, and never more than was claimed.</p>
<ul>
<li><b>All or nothing.</b> Every hold on the receipt goes, or none.</li>
<li><b>Some can't be released by anyone:</b> a broken chain, entries out of time order, a rewritten log, seals that fail, wrong clocks, and a log another account also has.</li>
<li><b>It counts only in your program:</b> in your list, approvals and totals. The receipt page, the person's profile, the leaderboard and every other program still show it as held.</li>
<li><b>The receipt isn't changed.</b> Your program's review page still lists every hold, and its text to paste says they were released and when.</li>
<li><b>You can undo it.</b> The receipt is held in your program again. Hours you already approved stay approved until you decide again. Until you reject them, that time stays reserved in your program, so it can't be approved again on another receipt.</li>
<li><b>It's on the record.</b> Your program keeps the reason and your name, and the server's audit log keeps every release and undo with a hash of the reason. A receipt sent before releases existed has to be sent again first.</li>
</ul>
<p>In the program pages, a held receipt has a "Release hold" form, or says why it can't be released, and a released one has "Undo release". The API call is <code>POST /api/programs/&lt;program&gt;/submissions/&lt;id&gt;/release</code> with a <code>reason</code> of up to 1,000 characters and a <code>reviewer</code> name; the person who sent the receipt can't be the reviewer. To undo it, send the same body to <code>.../release/undo</code>.</p>

<h2 id="notes">Notes</h2>
<p>A note never stops time. It points at something worth a look.</p>
<div class="scroll"><table class="stack"><thead><tr><th>Note</th><th>What it means</th></tr></thead><tbody>{notes}</tbody></table></div>
<p>Each real minute counts once across all of a person's receipts and projects, so sending the same hours twice, or under a new project name, can't add up to more than the clock had.</p>
<p>Tool names on a receipt are whatever the person's computer wrote. A name Ember doesn't know is marked "unknown tool, reported by the client". Treat that as a question to ask.</p>

<h2 id="board">A public board for your program</h2>
<p>People on your roster can choose to appear on <code>/leaderboard/your-program</code> with <code>ember leaderboard join your-program</code>. It ranks days worked that week, not hours, and shows only usernames. A day counts with 10 minutes or more of the person's own time on their program project. Nobody is on it unless they join, and the page doesn't exist until somebody has.</p>

<h2 id="run">Run your own program on a server</h2>
<p>If you run an Ember server, it can also hold your roster and add up hours. These commands run on the server machine:</p>
<pre><code>ember-server programs create afterglow "Afterglow"
ember-server programs key afterglow
ember-server programs cap afterglow 10
ember-server programs list</code></pre>
<p><code>key</code> prints the program key once, so keep it safe. <code>cap</code> sets the most hours one person can get approved in a week (<code>none</code> for no cap). Weeks run Monday 00:00 to Sunday 23:59 <b>UTC</b>.</p>
<p>Reviewers can then use these pages in a browser, with the program key:</p>
<ul>
<li><code>/p/afterglow/login</code>: sign in with the key and your name. Sessions last 8 hours.</li>
<li><code>/p/afterglow</code>: this week's receipts by crew, each with approve and reject forms, and a form for hardware hours (soldering, CAD) with an evidence link.</li>
<li><code>/p/afterglow/totals</code>: the week by crew and team. Add <code>?week=2026-12-07</code> for another week.</li>
<li><code>/p/afterglow/logout</code>: sign out.</li>
</ul>
<p>Approving more than the verified time needs a reason. Every decision is kept, with who made it and when. Crews, teams and the full JSON API are in <code>docs/programs.md</code> in the repo.</p>
<dl class="terms">
<dt>Credited</dt><dd>What Ember's rules counted.</dd>
<dt>Verified</dt><dd>Credited time backed by a clean receipt.</dd>
<dt>Approved</dt><dd>What a reviewer signed off on.</dd>
<dt>Manual (hardware)</dt><dd>Hours a reviewer typed in for work Ember can't see. Never mixed into the others.</dd>
</dl>
<div class="pager"><a href="privacy.html">← Privacy</a><a href="commands.html">Commands →</a></div>
'''
    toc = [("accept", "Accept Ember"), ("read", "Read a receipt"), ("holds", "Holds"), ("release", "Releasing a hold"), ("notes", "Notes"), ("run", "Run a program")]
    return page("organizers.html", "For program organizers",
                "Guide for program organizers and reviewers who accept Ember hours: how to ask for receipts, read the reviewer card, and what each hold and note on a receipt means.",
                body, toc=toc)


FAQ = [
    ("Basics", [
        ("Does Ember count the time the AI is working?",
         "<p>No. Time the AI runs while you do nothing is shown as \"AI alone\" and never counts. Ember counts the short gaps between <b>your</b> actions, and a few minutes of reading after the AI stops. <a href=\"time.html\">How time counts</a>.</p>"),
        ("Do I have to sign in?",
         "<p>No. Tracking, <code>ember report</code> and <code>ember explain</code> all work offline. Sign in only when you want a profile or to send a receipt.</p>"),
        ("Can Ember read my prompts or code?",
         "<p>No. A hook reads your prompt once to count its words, then drops it. <a href=\"privacy.html\">Privacy</a> lists every file and every send.</p>"),
        ("Does it run in the background all the time?",
         "<p>Not as a program that stays open. Your AI tool starts <code>ember</code> for a moment each time a hook fires. After you sign in, those moments can also start a quick sync, at most every 5 minutes. Set <code>EMBER_AUTO_SYNC=0</code> to turn that off.</p>"),
        ("I use two computers. Is that okay?",
         "<p>Yes. Sign in on both. <code>ember devices</code> lists them, and <code>ember devices remove ID</code> retires one (its time stays).</p>"),
        ("How do I stop tracking for a while?",
         "<p><code>ember pause</code>, then <code>ember resume</code>. To never track one folder: <code>ember exclude</code> inside it (undo with <code>ember include</code>).</p>"),
        ("The installer says it couldn't download, or has no build for my computer",
         "<p>Build Ember yourself instead. You need <a href=\"https://rustup.rs\">Rust</a> first, then run <code>cargo install --git https://github.com/ims-asb/ember ember</code>. This also gets you the newest code from <code>main</code>.</p>"),
        ("How do I update?",
         "<p><code>ember update</code>. It downloads the newest release and checks its hash before replacing itself. <code>ember update --check</code> only looks. From v0.1.4 the command line also updates itself about once a day, after it has told you. <code>ember update --auto off</code> stops that. The desktop app needs its new installer.</p>"),
    ]),
    ("Nothing is being tracked", [
        ("ember report says \"No tracked time yet\"",
         "<ol><li>Run <code>ember doctor</code>. Look for ✗ lines and run their Fix.</li><li>Restart your AI tool after <code>ember setup</code>. Claude Code can also reload with <code>/hooks</code>.</li><li>Send one prompt, then run <code>ember status</code>. \"Events logged\" should name your tool.</li><li>Check you're not paused: <code>ember status</code> says \"Recording: PAUSED\" if you are.</li></ol>"),
        ("doctor says a hook \"points at an old ember location\"",
         "<p>Hooks remember where <code>ember</code> was when you set them up. If you moved or reinstalled it, run <code>ember setup TOOL --write</code> again for that tool.</p>"),
        ("I set up all my tools, but Amp or Antigravity isn't tracked",
         "<p><code>ember setup all</code> doesn't look for those two. Run <code>ember setup amp --write</code> or <code>ember setup antigravity --write</code>.</p>"),
        ("Codex time is missing",
         "<p>Ember reads Codex's own logs when you run <code>report</code>, <code>sync</code>, <code>export</code> or <code>receipt</code>. Run <code>ember import</code> to read them now. Runs started with <code>codex exec</code> are skipped on purpose.</p>"),
        ("My commits don't count",
         "<p>Run <code>ember setup git --write</code> inside that project. It's per project. Empty commits, and commits with an AI <code>Co-Authored-By</code> line, count as the AI's, not yours.</p>"),
        ("ember: command not found",
         "<p>Open a new terminal first: the installer adds its folder to your PATH, and terminals that were already open don't see that. Still nothing on Mac or Linux? Add <code>~/.local/bin</code> to your PATH yourself. On Windows, open a new PowerShell window.</p>"),
    ]),
    ("My time looks wrong", [
        ("Why so little time?",
         "<p>Run <code>ember explain</code>. It lists each break and each rule that capped an action. The usual reasons: you stepped away for more than 2 minutes while working, or more than 5 minutes after the AI stopped, or you sent short prompts like \"continue\" (1 minute max each).</p>"),
        ("Why does a day look different on the website?",
         "<p>The website stores time per UTC day. <code>ember report</code> and <code>ember explain</code> use your local time.</p>"),
        ("My time is under the wrong project",
         "<p><code>ember move --from OLD --to NEW</code> puts it under the right one, and <code>ember move undo</code> takes that back. It works on time that isn't on a submitted receipt yet. <a href=\"time.html#move\">How</a>.</p>"),
        ("Can I add time Ember missed?",
         "<p>Not to Ember's count. Hand work in an editor counts if you log it with <code>ember event human_edit</code> or send your WakaTime plugin's time there too (<code>ember wakatime on</code>). Program reviewers can add hardware hours by hand.</p>"),
    ]),
    ("Signing in and receipts", [
        ("What's my server URL?",
         "<p>The public server is <code>" + SERVER + "</code>. Use it as <code>" + LOGIN + "</code>. If your program runs its own server, it gives you that URL: use it instead.</p>"),
        ("\"Continue with Hack Club\" does nothing",
         "<p>Some browsers block that button on the page <code>ember login --browser</code> opens. Open <a href=\"" + SERVER + "/auth/login\">" + SERVER + "/auth/login</a> instead, sign in there, and run the command it shows you.</p>"),
        ("\"Your token was replaced or revoked\"",
         "<p>Your sign-in was switched off on the server, or swapped for a new one on another computer. Sign in again with <code>ember login</code>.</p>"),
        ("\"not submitting: there is no terminal to ask you\"",
         "<p><code>ember receipt --submit</code> always asks before sending. Run it in a terminal, or add <code>--yes</code> if you're sure.</p>"),
        ("\"no tracked time for … in the last 24 hours\"",
         "<p>The receipt is for the project of the folder you're in. Move into the right folder, or add <code>--project NAME</code>, or a longer <code>--hours</code>.</p>"),
        ("My receipt has a hold",
         "<p>A hold stops that receipt's time from being \"verified\". It isn't an accusation: a reviewer still decides, and a reviewer of your program can release some holds after looking. <a href=\"organizers.html#holds\">What each hold means</a>.</p>"),
        ("doctor says \"the log was changed or damaged\"",
         "<p>Run <code>ember verify</code>. Don't edit <code>ledger.jsonl</code> by hand: any change breaks the chain, and receipts that cover it get held.</p>"),
    ]),
]


def faq():
    parts = []
    toc = []
    for i, (group, items) in enumerate(FAQ):
        gid = ["basics", "not-tracked", "time-wrong", "signin-receipts"][i]
        toc.append((gid, group))
        parts.append(f'<h2 id="{gid}"{" style=\"margin-top:28px\"" if i == 0 else ""}>{group}</h2>')
        for q, a in items:
            parts.append(f'<details><summary>{q}</summary>{a}</details>')
    body = '<h1>FAQ and troubleshooting</h1><p class="lead">Start with <code>ember doctor</code>. It checks your setup and says what to run for anything broken.</p>' \
        + cmd("ember doctor") + ''.join(parts) + \
        '<div class="pager"><a href="commands.html">← Commands</a><span></span></div>'
    return page("faq.html", "FAQ and troubleshooting",
                "Answers to common Ember questions and fixes for problems like no tracked time, missing hooks, wrong totals, sign-in errors and held receipts.",
                body, toc=toc)
