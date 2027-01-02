"""The desktop app's help page. Facts from app/ and docs/install.md on main."""
from layout import cmd, page


def desktop_app():
    body = '''
<h1>Desktop app</h1>
<p class="lead">Ember in a window. It has the same log and the same rules as the CLI, so you can use either one.</p>

<h2 id="install" style="margin-top:28px">Install it</h2>
<p>Get the file for your computer from the <a href="../download.html#dl-app">download page</a>:</p>
<div class="scroll"><table class="stack"><thead><tr><th>Computer</th><th>File</th></tr></thead><tbody>
<tr><td>Mac with an Apple chip</td><td><code>ember-app-macos-arm64.dmg</code></td></tr>
<tr><td>Mac with an Intel chip</td><td><code>ember-app-macos-x86_64.dmg</code></td></tr>
<tr><td>Windows</td><td><code>ember-app-windows-x86_64.msi</code></td></tr>
<tr><td>Linux x64 (Intel or AMD)</td><td><code>ember-app-linux-x86_64.AppImage</code></td></tr>
</tbody></table></div>
<p>The installers aren't signed with a paid certificate, so your system warns you. Only go on if the file came from <a href="https://github.com/ims-asb/ember/releases">Ember's releases</a>.</p>
<ul>
<li><b>Windows</b> says "Windows protected your PC". Click <b>More info</b>, then <b>Run anyway</b>.</li>
<li><b>Mac:</b> drag Ember into Applications and open it. When macOS says it can't verify it, click <b>Done</b>, open <b>System Settings &gt; Privacy &amp; Security</b>, and click <b>Open Anyway</b> next to Ember.</li>
<li><b>Linux:</b> make the file runnable, then start it. It needs FUSE 2 (<code>libfuse2</code>, or <code>libfuse2t64</code> on Ubuntu 24.04 and later).</li>
</ul>
''' + cmd("chmod +x ember-app-linux-x86_64.AppImage") + '''
<p>Once you've connected your tools, leave the app where it is. Their hooks point at it. If you move it, run setup again.</p>

<h2 id="use">What's in it</h2>
<ul>
<li>Today's time and the day hour by hour, split into yours and the AI's alone.</li>
<li><b>Why did this count?</b> opens your week as a timeline in your browser, like <code>ember explain --web</code>.</li>
<li>The agents running right now.</li>
<li>The last 7 days, and time by tool today.</li>
<li><b>Timelapse:</b> record your screen, pause, watch it and make a video. It stays on your computer.</li>
<li>Pause.</li>
<li><b>Setup:</b> connect your AI tools with one button, sign in with Hack Club (if your program runs its own server, put its URL under <b>server</b>), choose art apps to count, and leave folders out with <b>exclude a folder</b>. The first time you open the app, a welcome screen says what Ember records before anything starts.</li>
</ul>
<p>Closing the window keeps Ember in the tray. Quit really quits.</p>

<h2 id="reminder">Streak reminder</h2>
<p>A day counts toward your streak with 10 minutes of your own time. If a streak of 2 days or more would end at midnight, the app reminds you once, between 5 pm and 9 pm on your clock. It never does while you're paused, and it works from your own log, with no server. The app has to be running.</p>
<p>It's on by default. Turn it off under <b>setup</b>.</p>

<h2 id="update">Updates</h2>
<p>The app says when a newer version is out. It doesn't update itself: download the new installer. You can turn the notice off under <b>setup</b>.</p>
<div class="pager"><a href="tools/index.html">← Tools</a><a href="time.html">How time counts →</a></div>
'''
    toc = [("install", "Install"), ("use", "What's in it"), ("reminder", "Streak reminder"), ("update", "Updates")]
    return page("app.html", "Desktop app",
                "Ember's desktop app for Mac, Windows and Linux: installing it, getting past the unsigned-app warning, what it shows, and the streak reminder.",
                body, toc=toc)
