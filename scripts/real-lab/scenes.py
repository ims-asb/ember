# SPDX-License-Identifier: AGPL-3.0-only
"""What the person does, in real time, in front of a real AI tool.

Each scene is one sitting of 4 to 9 minutes. `run.py` plays it. The words mean the same
as in `../accuracy/sessions.py`:

- **you**: typing, reading what the AI did, answering it, coding.
- **AI alone**: the AI works and you don't. An AI that waits for you isn't working, and
  neither is a build it left running. Only watching it work isn't your time.

Scenes know nothing about Ember's rules.
"""
import random
import time

PROMPTS = (
    "please make the start button bigger and move it to the middle of the page",
    "the player still falls through the floor after a jump, can you find out why",
    "add a pause menu with a resume button and a quit button and keep the style",
    "now use the new colours for the score too and make the numbers easier to read",
    "write a test for the save file so that an old one still loads after this change",
    "that looks better, but the enemy moves too fast on the second level, slow it down",
)


def shell(think, secs):
    return {"think": think, "do": "shell", "secs": secs}


def say(think, **more):
    return {"think": think, "do": "say", **more}


def work(secs):
    """A plan that keeps the AI busy for about `secs`: it thinks, runs things, and answers."""
    steps, left = [], secs
    while left > 45:
        steps.append(shell(15, 15))
        left -= 30
    return [*steps, say(left)]


class Person:
    """Hands on a keyboard and a mouse. Everything they do is written down as the truth."""

    def __init__(self, sitting, seed=1):
        self.s, self.screen, self.model = sitting, sitting.screen, sitting.model
        self.random = random.Random(seed)
        self.you, self.stops, self.sent = [], [], 0

    def open(self, name="ai"):
        """Start the AI tool in a new window and wait until it takes a prompt. Setup, so not counted as yours."""
        return self.s.open(name)

    def _during(self, secs, act):
        start = time.time()
        while (left := start + secs - time.time()) > 0:
            time.sleep(min(left, self.random.uniform(6, 18)))
            if time.time() < start + secs:
                act()
        self.you.append((start, time.time()))

    def prompt(self, window, plan, secs=16, text=None):
        """Type a prompt and send it. Returns its tag."""
        self.sent += 1
        tag = f"p{self.sent}"
        self.model.plans[tag] = plan
        start = time.time()
        window.front()
        self.screen.type(f"{text or PROMPTS[(self.sent - 1) % len(PROMPTS)]} [{tag}]", secs - 0.5)
        time.sleep(0.5)
        self.screen.key("Return")
        self.you.append((start, time.time()))
        return tag

    def read(self, secs):
        """Read what is on the screen, with a scroll or a small mouse move every 6 to 18 seconds."""
        self._during(secs, lambda: self.random.choice((self.screen.nudge, self.screen.scroll))())

    def away(self, secs):
        time.sleep(secs)

    def finished(self, tag, secs=600):
        """Do nothing until the AI has given its answer to `tag`."""
        self.s.wait_for(lambda e: e["ev"] == "sent" and e["plan"] == tag and e["do"] == "say", secs, f"the answer to {tag}")
        time.sleep(0.5)

    def asked(self, window, secs=300):
        """Do nothing until the AI waits for an answer or a yes."""
        if not window.wait(self.s.tool.asks, secs):
            raise RuntimeError("the AI never asked")

    def answer(self, window, secs=6):
        """Read the question and pick the first answer (which is also the "yes, run it")."""
        start = time.time()
        window.front()
        self.screen.nudge()
        time.sleep(secs)
        self.screen.key("Return")
        self.you.append((start, time.time()))

    def interrupt(self, window):
        """Press Esc (or what this tool wants)."""
        start = time.time()
        window.front()
        self.screen.key(*self.s.tool.stop_keys)
        self.stops.append((time.time(), window.name))
        self.you.append((start, time.time()))

    def kill(self, window):
        """The tool dies: `kill -9`, a crash, a dead battery."""
        window.kill()
        self.stops.append((time.time(), window.name))

    def close(self, window):
        """Close the window while it works."""
        window.close()
        self.stops.append((time.time(), window.name))


# ---- The scenes -------------------------------------------------------------

def chat(me):
    """Three ordinary turns: type, wait, read what it did."""
    ai = me.open()
    for secs in (40, 60, 30):
        me.finished(me.prompt(ai, work(secs)))
        me.read(40)


def long_run(me):
    """A long AI run. You read along for a bit, leave, and come back after it finished."""
    ai = me.open()
    tag = me.prompt(ai, work(240))
    me.away(200)
    me.finished(tag)
    me.away(60)
    me.read(45)
    me.finished(me.prompt(ai, work(30)))
    me.read(20)


def walk_away(me):
    """It finishes quickly while you are out of the room, twice."""
    ai = me.open()
    for gone in (200, 110):
        me.finished(me.prompt(ai, work(20)))
        me.away(gone)
        me.read(20)
    me.finished(me.prompt(ai, work(20)))
    me.read(20)


def interrupt(me):
    """You see it going wrong and press Esc. Once you go on, once you leave."""
    ai = me.open()
    for rest in ("read", "leave"):
        me.prompt(ai, work(200))
        me.away(35)
        me.interrupt(ai)
        if rest == "read":
            me.read(25)
        else:
            me.away(130)
            me.read(15)
    me.finished(me.prompt(ai, work(30)))
    me.read(20)


def question(me):
    """It asks you something. You answer quickly once, and after a while once."""
    ai = me.open()
    for gone in (5, 120):
        tag = me.prompt(ai, [shell(10, 10), {"think": 5, "do": "ask"}, shell(20, 15), say(10)])
        me.asked(ai)
        me.away(gone)
        me.answer(ai)
        me.finished(tag)
        me.read(25)


def permission(me):
    """It wants your yes for a command that then runs for 40 seconds."""
    ai = me.open()
    for gone in (5, 120):
        tag = me.prompt(ai, [shell(10, 10), {"think": 5, "do": "permit", "secs": 40}, say(15)])
        me.asked(ai)
        me.away(gone)
        me.answer(ai)
        me.finished(tag)
        me.read(25)


def subagents(me):
    """It hands work to a subagent, waits for it, and answers."""
    ai = me.open()
    for i in (1, 2):
        me.model.plans[f"s{i}"] = [shell(15, 20), shell(15, 20), say(15)]
        tag = me.prompt(ai, [{"think": 8, "do": "agent", "tag": f"s{i}"}, say(10, wake=10)])
        me.finished(f"s{i}")
        me.finished(tag)
        me.away(20)
        me.read(35)


def background(me):
    """It leaves a build running and stops. You leave too. When the build is done it goes on by itself."""
    ai = me.open()
    for _ in (1, 2):
        tag = me.prompt(ai, [{"think": 8, "do": "background", "secs": 60}, say(5, wake=20)])
        me.finished(tag)
        me.read(20)
        me.away(120)
        me.read(20)
    me.finished(me.prompt(ai, work(20)))


def type_ahead(me):
    """You write the next prompt while it still works on the last one."""
    ai = me.open()
    for _ in (1, 2):
        me.prompt(ai, work(80))
        me.away(30)
        me.finished(me.prompt(ai, work(45), secs=25))
        me.read(30)


def two_sessions(me):
    """Two windows with the same tool in the same project, and you go back and forth."""
    a, b = me.open("first"), me.open("second")
    last = None
    for _ in (1, 2):
        one = me.prompt(a, work(90))
        if last:
            me.finished(last)
            b.front()
            me.read(25)
        last = me.prompt(b, work(120))
        me.finished(one)
        a.front()
        me.read(25)
    me.finished(last)
    b.front()
    me.read(20)


def killed(me):
    """It dies in the middle of a run while you are out. You start it again and go on."""
    ai = me.open()
    me.finished(me.prompt(ai, work(20)))
    me.read(15)
    me.prompt(ai, work(300))
    me.away(60)
    me.kill(ai)
    me.away(120)
    ai = me.open("again")
    me.finished(me.prompt(ai, work(30)))
    me.read(20)


def closed(me):
    """You close the window in the middle of a run, and leave for two minutes."""
    ai = me.open()
    me.prompt(ai, work(300))
    me.away(50)
    me.close(ai)
    me.away(120)
    ai = me.open("again")
    me.finished(me.prompt(ai, work(30)))
    me.read(20)


def midnight(me):
    """Ordinary turns while the date changes, with the AI working at twelve."""
    ai = me.open()
    me.finished(me.prompt(ai, work(30)))
    me.read(30)
    me.finished(me.prompt(ai, work(100)))
    me.read(40)
    me.finished(me.prompt(ai, work(30)))
    me.read(30)


ALL = {f.__name__: f for f in (chat, long_run, walk_away, interrupt, question, permission, subagents, background,
                               type_ahead, two_sessions, killed, closed, midnight)}
NEEDS = {"question": "ask", "permission": "permit", "subagents": "agent", "background": "background", "interrupt": "interrupt"}


def fits(tool, scene):
    return NEEDS.get(scene) in (None, *tool.can)
