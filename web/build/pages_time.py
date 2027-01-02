"""How time counts, with the timeline demo."""
from layout import page, cmd

EXAMPLES = [
    ("You send a prompt. The AI works for 20 minutes. 2 minutes after it stops, you send a 12-word prompt.",
     "1 min 36 s, inferred", "The 2 minutes after it stopped count as reading, but a prompt can only claim 60 s + 3 s per word (12 words = 96 s). With a 20-word prompt you'd get the full 2 minutes. The 20 minutes are AI alone."),
    ("The AI stops. You come back 30 minutes later.", "0", "That's more than 5 minutes after it stopped, so it's a break."),
    ("You send a prompt, then edit by hand at 1:00 and 2:00. The AI stops at 10:00.", "2 min", "Each edit is within 2 minutes of your last action. The other 8 minutes are AI alone."),
    ("You edit in project A, then in project B a minute later, then back in A a minute after that.", "1 min, for A", "Two minutes passed, but a minute is never counted twice. The first edit in B is B's first action, so it earns nothing; the move back to A earns the minute since B."),
    ("The AI stops. 4 minutes later you type \"continue\".", "1 min", "\"continue\" is a generic prompt, so it can claim 1 minute at most."),
    ("The AI stops. 4 minutes later you send a 10-word prompt.", "1 min 30 s", "Reading time for a prompt is capped at 60 s + 10 × 3 s."),
    ("The AI stops. 4 minutes later you edit a file.", "4 min, inferred", "An edit isn't capped like a prompt, so all 4 minutes of reading count."),
]


def time_page():
    ex = ''.join(f'<tr><td>{a}</td><td><b>{b}</b></td><td>{c}</td></tr>' for a, b, c in EXAMPLES)
    body = f'''
<h1>How time counts</h1>
<p class="lead">If you're there prompting, reading or fixing, it counts. If the AI is running and you've wandered off, it doesn't.</p>

<h2 id="idea" style="margin-top:28px">The idea</h2>
<p>Ember watches for <b>your</b> actions: a prompt, a hand edit, a test run, a commit. Each one earns the time since your last action, as long as that gap is short. A long gap means you stepped away, so it earns nothing.</p>
<p>When the AI finishes, you usually read what it did before you act again. So a short gap after the AI stops counts too. That time is labeled <b>inferred</b>, because Ember guesses you were reading.</p>

<h2 id="counts">What counts</h2>
<ul>
<li><b>A prompt</b> you send to an AI tool.</li>
<li><b>A hand edit</b>, sized by how many lines changed. AI tools don't report code you type yourself, so Ember <a href="#hand">looks for these itself</a>.</li>
<li><b>A test or app run</b>, from <code>ember event test_run</code> or the browser extension.</li>
<li><b>A commit</b>, from the git hook.</li>
</ul>
<h2 id="doesnt">What doesn't</h2>
<ul>
<li><b>The AI working alone.</b> It's shown as "AI alone" and never counted. A tool that counted it would pay you for walking away.</li>
<li><b>The AI's own edits and tool use.</b> They're the AI's work, not yours.</li>
<li><b>Edits that change 0 lines.</b> A script could fake those all day.</li>
<li><b>Empty commits</b>, and commits with an AI <code>Co-Authored-By</code> line.</li>
<li><b>Breaks.</b> More than 2 minutes between your actions, or more than 5 minutes after the AI finished.</li>
</ul>

<h2 id="rules">The rules</h2>
<p>These are the rules in <code>crates/ember-core/src/credit.rs</code>. The server runs the same code again on every receipt, so the numbers can always be checked.</p>
<ol>
<li><b>Only your actions earn time</b>, and only the gap before them. Your very first action earns nothing, because there's nothing to measure from.</li>
<li><b>2 minutes.</b> Two of your actions in the same project at most 2 minutes apart: the whole gap counts.</li>
<li><b>5 minutes after the AI stops.</b> Acting again within 5 minutes counts as reading (inferred). If what you do next is a prompt, it can claim at most <b>60 seconds plus 3 seconds per word</b>. A one-line "ok" didn't take 5 minutes of reading.</li>
<li><b>AI alone never counts.</b> It's still shown, so you can see it.</li>
<li><b>Generic prompts: 1 minute at most.</b> A prompt of 4 words or fewer that names no file or code, like "continue" or "make it better".</li>
<li><b>Busy prompts: the time they take to type, 1 minute at most.</b> A prompt sent while the AI is still running, straight after another prompt, claims 10 seconds plus its length at your typing pace, and never less than 15 seconds. The pace starts at 40 words a minute and follows your own prompts, worked out from their length and the gap before them. Ember never sees your keys. It still counts when your last action was up to 30 minutes ago. What this adds comes out of 10 minutes per project, and only an edit, test or commit (once an hour at most) or a 4 hour break fills that up again, so a script can't live off it. After that, busy prompts get 15 seconds at most. Pasted text and generic prompts get 15 seconds at most, which is what v0.1.0 gives every busy prompt.</li>
<li><b>One commit per 5 minutes</b> per project earns time.</li>
<li><b>Prompt streaks: 15 seconds at most.</b> After 3 prompts in a row with no edit, test or commit between them, each extra prompt is capped, unless you typed it while the AI was running (rule 6). People steering an AI still test and fix things now and then. A script that only sends prompts doesn't. An edit of 2 or more lines, a test run that took time or changed files, or a commit starts the count again.</li>
<li><b>Edits with no size:</b> after more than 10 of them in a row, with nothing else between, each one is capped at 15 seconds.</li>
<li><b>Nothing counts twice.</b> When you switch projects, the new project's time starts from your last action anywhere.</li>
</ol>
<p>If the AI never reported that it stopped (say you interrupted it), Ember adds no AI-alone time for that run. It doesn't guess.</p>

<h2 id="hand">Coding by hand</h2>
<p>Code you write yourself counts, between prompts and with no AI tool in use. It's on by default, but only after Ember has told you.</p>
<ul>
<li><b>Around AI use</b>, and for 30 minutes after, using the keyboard or mouse in a terminal, editor or AI app counts.</li>
<li><b>With no AI tool in use</b>, time counts from your first saved change or commit until 10 minutes after the last one. Reading before the first save isn't counted.</li>
<li>It has to be a git repo Ember knows: one where in the last 30 days you used an AI tool, committed with Ember's git hook, or ran this:</li>
</ul>
{cmd("ember auto on hand-coding")}
<p>A small background process looks at those repos every 20 to 50 seconds. When code changed, it logs a hand edit with the time the file was saved.</p>
<p>These aren't counted as yours:</p>
<ul>
<li>Anything that changed while an agent was working in that repo, or within 10 seconds of one of its events.</li>
<li>Anything that changed with a commit, pull, checkout or stash.</li>
<li>More than 200 lines or 10 files at once.</li>
<li>Whitespace, moved lines, deleted files, lock files, logs, ignored files and files that aren't text.</li>
</ul>
<p>Save often, because only the gap before a save counts, up to the usual 2 minutes. It keeps only hashes of lines, in memory. The log gets the time, the project and how many lines changed. No file name or code is written down or sent. <code>ember auto off hand-coding</code> turns off only the part with no AI. <code>ember auto off hand-edits</code> turns off all of it.</p>
<p>On Linux with Wayland, keyboard and mouse use works on recent KDE Plasma, Sway and labwc, and on GNOME 45 or newer with a small extension: run <code>ember auto on activity</code>, then log out and back in.</p>

<h3>Trying what you built</h3>
<p>For 10 minutes after you leave a coding app, a program you run from a git repository where you used an AI tool in the last 30 minutes counts while you use it at least every 10 seconds. Receipts show how much of your time this was. On Windows only the program's own file is seen, and on Wayland nothing is.</p>
<p>While the AI works, a browser counts for the first 30 seconds after you leave a coding app. Each second back in a coding app earns one back.</p>

<h2 id="move">Time under the wrong project</h2>
<p>Ember names a project after its folder, so work can land under the wrong name. Move it:</p>
{cmd("ember move --from OLD --to NEW")}
<p>Add <code>--date 2026-12-20</code> to move one day, and <code>--start 14:00 --end 16:00</code> for part of it. <code>ember move list</code> shows your moves and <code>ember move undo</code> takes the newest back.</p>
<ul>
<li><b>No time is added.</b> It counts under the rules for the project it was logged in, then is filed under the new one.</li>
<li><b>The log isn't edited.</b> A move is two new entries at the end, and so is an undo.</li>
<li><b>Submitted time stays.</b> Time on a receipt you already sent can't be moved, or moved back.</li>
<li><b>Reviewers see it.</b> A receipt for the new project shows the move, and its data includes the old project's name. <a href="privacy.html#receipt-data">More</a>.</li>
<li>With AI tools on a server, move on your laptop. If you're signed in, the Ember server must be new enough for moves.</li>
</ul>

<h2 id="examples">Worked examples</h2>
<p>Each of these was run through Ember's own counting code.</p>
<div class="scroll"><table class="stack"><thead><tr><th>What happened</th><th>Counted</th><th>Why</th></tr></thead><tbody>{ex}</tbody></table></div>

<h2 id="try">Try it</h2>
<p>Drag the actions and the breaks along the timeline and watch the counted time change. It uses the same rules as Ember, copied line by line and checked against Ember's own code on 4,000 random sessions.</p>
<noscript><p>The timeline below needs JavaScript. The rules after it say the same thing in words.</p></noscript>
<div class="demo" id="demo">
 <div class="presets" role="group" aria-label="Examples to load">
  <button type="button" class="quiet" data-preset="session">A normal session</button>
  <button type="button" class="quiet" data-preset="ex1">AI runs 20 min</button>
  <button type="button" class="quiet" data-preset="ex2">Back after 30 min</button>
  <button type="button" class="quiet" data-preset="ex3">Edits while AI works</button>
  <button type="button" class="quiet" data-preset="ex5">"continue"</button>
  <button type="button" class="quiet" data-preset="ex6">10-word prompt</button>
  <button type="button" class="quiet" data-preset="ex7">Edit after AI</button>
  <button type="button" class="quiet" data-preset="streak">Prompts only</button>
 </div>
 <div class="tools" role="group" aria-label="Add to the timeline">
  <button type="button" data-add="prompt">+ Prompt</button>
  <button type="button" data-add="stop">+ AI finishes</button>
  <button type="button" data-add="edit">+ Hand edit</button>
  <button type="button" data-add="test">+ Test run</button>
  <button type="button" data-add="commit">+ Commit</button>
  <button type="button" data-add="break">+ Break</button>
  <button type="button" class="quiet" id="clear">Clear</button>
 </div>
 <div class="track" tabindex="-1" aria-label="Timeline. Tab to an action or a break, then use the arrow keys to move it. Hold Shift to move by a minute.">
  <div class="lane" style="top:104px"></div>
 </div>
 <div class="axis" aria-hidden="true"></div>
 <div class="keyrow" aria-hidden="true">
  <span><i style="background:var(--orange)"></i>You</span>
  <span><i style="background:repeating-linear-gradient(135deg,var(--orange) 0 3px,#ffd9b3 3px 6px)"></i>Inferred (reading)</span>
  <span><i style="background:var(--line)"></i>AI alone</span>
  <span><i style="background:repeating-linear-gradient(90deg,transparent 0 3px,var(--blue) 3px 6px)"></i>Break</span>
 </div>
 <p class="out" style="margin:0 0 6px">P prompt · AI the AI finishes · E hand edit · T test run · C commit. Click one to change it. Keys: Tab to it, ← → to move 15 s (Shift for 1 min), Delete to remove. On a break, + and − change its length.</p>
 <div class="sum" aria-hidden="true">
  <div><b id="t-you">0 s</b><span>Counted for you</span></div>
  <div><b id="t-inf">0 s</b><span>of that, inferred</span></div>
  <div><b id="t-ai">0 s</b><span>AI alone, not counted</span></div>
 </div>
 <p id="demo-live" class="skip" aria-live="polite"></p>
 <div class="edit" id="ed" hidden></div>
 <div class="scroll"><table class="stack whys" id="whys"><thead><tr><th>Time</th><th>Action</th><th>Earns</th><th>Why</th></tr></thead><tbody></tbody></table></div>
</div>

<h2 id="yours">See your own</h2>
<p><code>ember explain --web</code> draws your last week as a timeline in your browser, with the reason for each stretch.</p>
<p>For your real day, <code>ember explain</code> lists every break and every rule that changed an action. <code>ember explain --all</code> lists every action, and <code>--date 2026-12-20</code> picks another day.</p>
<p>Days split at your local midnight in <code>report</code> and <code>explain</code>. The website stores them by UTC day.</p>
<div class="pager"><a href="tools/index.html">← Tools</a><a href="privacy.html">Privacy →</a></div>
'''
    toc = [("idea", "The idea"), ("counts", "What counts"), ("doesnt", "What doesn't"), ("rules", "The rules"), ("hand", "Coding by hand"), ("move", "Wrong project"),
           ("examples", "Examples"), ("try", "Try it"), ("yours", "See your own")]
    return page("time.html", "How time counts",
                "How Ember decides which minutes count: your prompts, edits, tests and commits earn the gap before them; AI-alone time never counts. Rules, worked examples and a drag-and-drop timeline demo.",
                body, toc=toc, scripts=("assets/credit.js", "docs/assets/demo.js"))
