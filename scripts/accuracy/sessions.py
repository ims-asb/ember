# SPDX-License-Identifier: AGPL-3.0-only
"""Work sessions where the true time is known.

A session is written as what the person and the agents did, second by second.
That gives the true numbers by construction:

- **you**: every second the person was reading, typing, testing or coding.
- **AI alone**: every second an agent was working and the person was not.
  An agent that waits for the person is not working.

Nothing here knows Ember's rules. When Ember can't see something (reading for
ten minutes, coding by hand), the session still says it happened, and the gap
shows up as a miss.
"""
import random

import tools

# 2035-12-03 09:00 UTC. In the future, because Ember takes a program that started
# after a session did for a different one, and the ones here start when you run this.
START = 2_080_285_200
WORDS = ("add move the menu button left score player jump level enemy save load sound colour title map door key "
         "light wall speed when then after before please make sure that it also works with small screens and keep "
         "old tests passing fix wrong number shown under health bar use same style as other page").split()


class Agent:
    """One AI session in one project."""

    def __init__(self, day, tool, project="game"):
        self.day = day
        self.tool = tools.ALL[tool](f"s{len(day.agents) + 1}-{tool}", day.root / project, day.home)
        day.agents.append(self)

    def _at(self, t, what, *args):
        self.day.events.append((t, len(self.day.events), self, what, args))

    def _work(self, start, secs, busy=0):
        """The agent works, and runs a short tool every 45 s once the first
        `busy` seconds (one long command) are over."""
        self.day.agent_spans.append((start, start + secs))
        for t in range(start + busy + 45, start + secs - 5, 45):
            self._at(t, "tool")

    def prompt(self, words, runs, ends="stop"):
        """The person sends a prompt now. The agent works for `runs` seconds.
        Returns when it ends. `ends` is what it reports then."""
        t = self.day.now
        self._at(t, "prompt", self.day.text(words))
        self._work(t, runs)
        if ends:
            self._at(t + runs, ends)
        return t + runs

    def resume(self, t, runs, busy=0):
        """The agent goes on by itself from `t`."""
        self._work(t, runs, busy)
        self._at(t + runs, "stop")
        return t + runs


class Day:
    def __init__(self, root, home, seed=0):
        self.root, self.home = root, home
        self.now = START
        self.agents, self.events, self.you_spans, self.agent_spans = [], [], [], []
        self.phone_spans = []  # the part of you_spans away from the computer
        self.random = random.Random(seed)

    def text(self, words):
        return " ".join(self.random.choice(WORDS) for _ in range(words))

    def you(self, secs):
        self.you_spans.append((self.now, self.now + secs))
        self.now += secs

    def phone(self, secs):
        """The person reads or types on their phone, with nobody at the computer."""
        self.phone_spans.append((self.now, self.now + secs))
        self.you(secs)

    def away(self, secs):
        self.now += secs

    def until(self, t):
        """The person does nothing until `t`."""
        self.now = max(self.now, t)

    def did(self, what, **more):
        """A commit or a test run, which Ember logs itself."""
        self.events.append((self.now, len(self.events), None, what, more))

    def present(self):
        return {t for a, b in self.you_spans for t in range(a, b)}

    def truth(self):
        you = self.present()
        agents = set()
        for a, b in self.agent_spans:
            agents.update(range(a, b))
        return len(you), len(agents - you)


def turns(day, agent, n, runs=180, reads=50, types=20, words=14):
    """`n` ordinary turns: type, wait for the agent, read what it did."""
    for _ in range(n):
        day.you(types)
        end = agent.prompt(words, runs)
        day.until(end)
        day.you(reads)


# ---- One situation at a time ------------------------------------------------

def plain(day, tool):
    a = Agent(day, tool)
    turns(day, a, 3)
    day.did("commit")


def question(day, tool):
    a = Agent(day, tool)
    turns(day, a, 1)
    for _ in range(3):
        day.you(20)
        day.until(a.prompt(14, 120, ends="ask"))
        day.you(75)
        a._at(day.now, "answer", day.text(3))
        day.until(a.resume(day.now, 120))
        day.you(40)
        day.did("commit")
        day.away(400)


def interrupt(day, tool):
    a = Agent(day, tool)
    turns(day, a, 1)
    for _ in range(3):
        day.you(20)
        # You read along, see it going wrong, and stop it.
        end = a.prompt(14, 60, ends="interrupt")
        day.until(end)
        day.you(50)
        day.until(a.prompt(18, 200))
        day.you(40)
        day.did("commit")


def background(day, tool):
    a = Agent(day, tool)
    turns(day, a, 1)
    for _ in range(4):
        day.you(20)
        end = a.prompt(14, 40)
        day.until(end)
        # The build it started finishes while you are getting coffee.
        done = end + 110
        a._at(done, "background_done")
        day.until(a.resume(done, 30))
        day.away(90)
        day.you(30)


def subagents(day, tool):
    a = Agent(day, tool)
    turns(day, a, 1)
    for _ in range(3):
        day.you(20)
        start = day.now
        end = a.prompt(14, 240)
        for at in (20, 90, 160):
            a._at(start + at, "subagent", day.text(12))
            a._at(start + at + 50, "subagent_done")
        day.until(end)
        day.you(50)
    day.did("commit")


def permission(day, tool):
    a = Agent(day, tool)
    turns(day, a, 1)
    for wait in (30, 600, 240):
        day.you(20)
        day.until(a.prompt(14, 90, ends="wants_permission"))
        day.away(wait)
        # You press "yes". The command runs for 100 s, then it goes on.
        a._at(day.now + 100, "allowed_tool_done", 100)
        day.until(a.resume(day.now, 200, busy=100))
        day.you(50)
    day.did("commit")


def closed_terminal(day, tool):
    a = Agent(day, tool)
    turns(day, a, 1)
    for _ in range(3):
        day.you(20)
        day.until(a.prompt(14, 100, ends="terminal_closed"))
        a = Agent(day, tool)
        day.you(70)
        day.until(a.prompt(20, 180))
        day.you(40)
        day.did("commit")


def two_agents(day, tool, other=None, commits=True):
    """You go back and forth between two agents, and read what each did."""
    a, b = Agent(day, tool), Agent(day, other or tool)
    end_b = START
    for _ in range(4):
        day.you(25)
        end_a = a.prompt(16, 260)
        day.until(end_b)
        day.you(45)
        end_b = b.prompt(16, 420)
        day.until(end_a)
        day.you(45)
        if commits:
            day.did("commit")
    if not commits:
        day.did("commit")


def both_finish(day, tool):
    """Two agents finish at about the same time. You read and
    answer one, then the other."""
    a, b = Agent(day, tool), Agent(day, tool)
    ends = [START, START]
    for _ in range(3):
        day.until(max(ends))
        for i, agent in enumerate((a, b)):
            day.you(70)  # reading what it did
            day.you(25)  # typing
            ends[i] = agent.prompt(16, 240 + 60 * i)
        day.until(max(ends))
        day.you(30)
        day.did("commit")


def two_tools(day, tool):
    """The same, with Codex as the second one."""
    two_agents(day, tool, "codex")


def two_agents_one_commit(day, tool):
    """The same, with a single commit at the end."""
    two_agents(day, tool, commits=False)


# ---- Things Ember is known to miss ------------------------------------------

def killed(day, tool):
    """The program is killed (kill -9, a crash): nothing at all is sent. You see
    it, start it again and tell it what happened."""
    a = Agent(day, tool)
    turns(day, a, 1)
    day.you(20)
    day.until(a.prompt(14, 100, ends="killed"))
    b = Agent(day, tool)
    day.you(70)
    day.until(b.prompt(20, 180))
    day.you(40)
    day.did("commit")


def long_read(day, tool):
    """You read a big change for eight minutes before you answer."""
    a = Agent(day, tool)
    for _ in range(3):
        turns(day, a, 1, reads=480)
    day.did("commit")


def by_hand(day, tool):
    """You code by hand for twenty minutes, with hand edits left off."""
    a = Agent(day, tool)
    turns(day, a, 2)
    day.you(1200)
    turns(day, a, 1)
    day.did("commit")


def typing_ahead(day, tool):
    """You write the next long prompt while the agent is still working."""
    a = Agent(day, tool)
    for _ in range(4):
        end = a.prompt(45, 150)
        day.away(60)
        day.you(70)
        a.prompt(45, 150)
        day.until(end + 130)
        day.you(40)
        day.did("commit")
        day.you(60)


def from_phone(day, tool):
    """You leave the computer and go on from your phone, through Remote Control.
    Sometimes you see at once that it finished, sometimes ten minutes later."""
    a = Agent(day, tool)
    turns(day, a, 1)
    day.did("commit")
    day.you(20)
    day.until(a.prompt(14, 180))
    for late in (30, 600, 20, 900, 400, 60):
        day.away(late)
        day.phone(40)
        day.phone(35)
        day.until(a.prompt(12, 180))


CASES = [
    ("Ordinary turns", plain, ["claude-code", "codex", "copilot", "opencode", "cursor", "antigravity"]),
    ("The AI asks you something", question,
     ["claude-code", "codex", "copilot", "gemini", "qwen", "opencode", "kilo", "cline"]),
    ("You interrupt it", interrupt,
     ["claude-code", "codex", "copilot", "gemini", "qwen", "opencode", "cursor", "antigravity"]),
    ("A background job finishes", background, ["claude-code", "copilot", "kilo"]),
    ("It starts subagents", subagents, ["copilot", "opencode", "kilo", "antigravity"]),
    ("It waits for you to allow a command", permission, ["claude-code", "qwen"]),
    ("You close the terminal while it works", closed_terminal,
     ["claude-code", "copilot", "gemini", "qwen", "cursor"]),
    ("Two agents in one project", two_agents,
     ["claude-code", "codex", "copilot", "gemini", "qwen", "opencode", "kilo", "cline", "cursor", "antigravity"]),
    ("Two agents finish, you answer both", both_finish, ["claude-code", "codex", "cursor", "antigravity"]),
    ("Two different agents in one project", two_tools, ["claude-code"]),
    ("Two agents, and only one commit", two_agents_one_commit, ["claude-code"]),
    ("You type ahead while it works", typing_ahead, ["claude-code"]),
    ("It crashes or is killed", killed, ["claude-code", "copilot", "gemini", "qwen"]),
    ("You read for 8 minutes at a time", long_read, ["claude-code"]),
    ("You code by hand for 20 minutes", by_hand, ["claude-code"]),
    ("You go on from your phone", from_phone, ["claude-code"]),
]


# ---- Mixed sessions ---------------------------------------------------------

def mixed(day, tool):
    """A session made of random turns. The mix and the lengths below are
    assumptions, not measurements of real people, and changing them changes the
    result. They were not tuned to make Ember look better."""
    r = day.random
    a = Agent(day, tool)
    can = {name for name in ("ask", "interrupt", "background_done", "subagent", "wants_permission", "terminal_closed")
           if hasattr(a.tool, name)}

    def about(middle, spread=0.6):
        return max(5, int(r.lognormvariate(0, spread) * middle))

    for _ in range(r.randint(10, 18)):
        words = about(15)
        day.you(5 + int(words * 1.5))  # 40 words a minute
        kind = r.random()
        if kind < 0.10 and "ask" in can:
            day.until(a.prompt(words, about(90), ends="ask"))
            day.away(r.choice([0, 0, 60, 400]))
            day.you(about(30))
            a._at(day.now, "answer", day.text(r.randint(1, 8)))
            end = a.resume(day.now, about(150))
        elif kind < 0.18 and "interrupt" in can:
            end = a.prompt(words, about(50), ends="interrupt")
        elif kind < 0.30 and "background_done" in can:
            stop = a.prompt(words, about(60))
            done = stop + about(90)
            a._at(done, "background_done")
            end = a.resume(done, about(25))
        elif kind < 0.38 and "subagent" in can:
            start, secs = day.now, 60 + about(180)
            end = a.prompt(words, secs)
            a._at(start + 15, "subagent", day.text(12))
            a._at(start + 50, "subagent_done")
        elif kind < 0.50 and "wants_permission" in can:
            day.until(a.prompt(words, about(60), ends="wants_permission"))
            day.away(r.choice([5, 10, 30, 300]))
            ran = about(30)
            a._at(day.now + ran, "allowed_tool_done", ran)
            end = a.resume(day.now, ran + about(100), busy=ran)
        elif kind < 0.54 and "terminal_closed" in can:
            end = a.prompt(words, about(60), ends="terminal_closed")
            a = Agent(day, tool)
        else:
            end = a.prompt(words, about(150))
        day.until(end)
        day.away(r.choice([0, 0, 0, 20, 60, 900]))
        day.you(about(50, 0.8))
        if r.random() < 0.3:
            day.did("test_run", secs=r.randint(5, 40))
        if r.random() < 0.2:
            day.did("commit")


MIXED_TOOLS = ["claude-code", "codex", "copilot", "opencode", "gemini", "qwen"]
