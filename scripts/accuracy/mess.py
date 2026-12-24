# SPDX-License-Identifier: AGPL-3.0-only
"""Makes a tidy session messy: what the person really did at the screen, second by second.

What the AI tool does stays the same. What changes is which window is in front, when the
keyboard or mouse is used, and so which seconds were really the person's.

Every number below is a guess about people, not a measurement. They were written down before
any tracker was run on them, and must not be changed to make one look better.

What counts as the person's own time ("truth"):
- typing prompts, reading what the AI did, looking at code, trying the project out, looking
  something up for it, and coding by hand, whichever window that happens in;
- not: chat, videos, breaks, being away, a bumped mouse, and only watching the AI work.
Whether watching counts is a matter of taste, so `watching` is kept apart and scored both ways.
"""
import random

# window name -> what a tracker can see of it
AGENT, EDITOR, BROWSER_TEST, GAME, DOCS, VIDEO, CHAT = "agent", "editor", "browser_test", "game", "docs", "video", "chat"

TWO_SCREENS = 0.4  # of people; the other screen can show something that isn't "in front"
TOUCH = [6, 12, 25]  # a person's usual seconds between two touches while reading
STILL = 0.3  # of stretches read without touching anything
# While reading: what they do next, how often, and for about how long.
READING = [("read", 0.55, 30), (EDITOR, 0.20, 25), ("try", 0.12, 30), (DOCS, 0.07, 25), ("glance", 0.05, 10), ("break", 0.01, 110)]
TRY_IN_BROWSER = 0.7  # the rest runs as a program of its own
LONG_GLANCE = 0.2  # of glances at chat turn into about a minute
# While the AI works, or before they come back.
WAITING = [("watch", 0.25), ("elsewhere", 0.40), ("leave", 0.25), ("by_hand", 0.10)]
BUMP = 0.2  # of the times they leave, something touches the mouse
VIDEO_SHARE = 0.6  # of "elsewhere"; the rest is chat
STAYS_IN_FRONT = 0.5  # with two screens: the video plays on the other one and the terminal stays in front
READS_BESIDE = 0.5  # with two screens: starts reading while the video or chat still is in front
LONG = 600  # a gap this long, with no AI at work, is mostly leaving
SLEEPS = 0.5  # of those: the laptop is closed


class Mess:
    def __init__(self, day, seed):
        r = self.r = random.Random(f"mess-{seed}")
        self.two = r.random() < TWO_SCREENS
        self.touch = r.choice(TOUCH)
        self.restless = r.lognormvariate(0, 0.5)
        self.front, self.uses, self.mine, self.watching = [], set(), set(), set()
        self.sleeps, self.saves = [], []
        present = day.present()
        busy = {t for a, b in day.agent_spans for t in range(a, b)}
        typing = set()
        for t, _, agent, what, args in day.events:
            if agent is not None and what in ("prompt", "answer"):
                secs = 5 + int(len(args[0].split()) * 1.5) if what == "prompt" else 5
                typing |= {s for s in range(t - secs, t) if s in present}
        first, last = min(present), max(present) + 1

        def kind(t):
            return "type" if t in typing else "here" if t in present else "busy" if t in busy else "idle"

        a = first
        for t in range(first + 1, last + 1):
            if t == last or kind(t) != kind(a):
                {"type": self.types, "here": self.reads}.get(kind(a), lambda x, y, k=kind(a): self.waits(x, y, k))(a, t)
                a = t
        self.uses = sorted(self.uses)

    def pick(self, choices, weight=lambda name, p: p):
        weights = [weight(c[0], c[1]) for c in choices]
        return self.r.choices(choices, weights)[0]

    def about(self, middle, spread=0.6):
        return max(3, int(self.r.lognormvariate(0, spread) * middle))

    def go(self, t, window):
        """Bring a window to the front, which takes a key or a click."""
        if not self.front or self.front[-1][1] != window:
            self.front.append((t, window))
            self.uses.add(t)

    def use(self, a, b, every, spread=1.0):
        t = a + self.about(every, spread)
        while t < b:
            self.uses.add(t)
            t += max(1, int(self.r.lognormvariate(0, spread) * every))

    def types(self, a, b):
        self.go(a, AGENT)
        self.mine.update(range(a, b))
        t = a
        while t < b:  # bursts, and pauses to think
            burst = self.about(12)
            self.uses.update(s for s in range(t, min(b, t + burst)) if self.r.random() < 0.85)
            t += burst + self.r.randint(1, 8)
        self.uses.add(b - 1)

    def reads(self, a, b):
        in_front = self.front[-1][1] if self.front else AGENT
        if self.two and in_front in (VIDEO, CHAT) and self.r.random() < READS_BESIDE:
            until = a + int((b - a) * self.r.uniform(0.3, 1))
            self.mine.update(range(a, until))
            a = until
        t = a
        while t < b:
            what, _, secs = self.pick(READING, lambda n, p: p * self.restless if n in ("glance", "break") else p)
            if what == "glance" and self.r.random() < LONG_GLANCE:
                secs = 60
            end = min(b, t + self.about(secs))
            if what == "break":  # gets up; nothing is locked, the window stays
                t = end
                continue
            if what == "glance":
                self.go(t, CHAT)
                self.use(t, end, 4)
                t = end
                continue
            self.mine.update(range(t, end))
            if what == "try":
                self.go(t, BROWSER_TEST if self.r.random() < TRY_IN_BROWSER else GAME)
                self.use(t, end, 3)
            else:
                self.go(t, {"read": AGENT}.get(what, what))
                if self.r.random() >= STILL:
                    self.use(t, end, self.touch)
            t = end

    def waits(self, a, b, kind):
        if kind == "idle" and b - a >= LONG:
            if self.r.random() < SLEEPS:
                self.sleeps.append((a + 30, b - 5))
                self.uses.update((b - 5, b - 4))
                return
            what = "leave"
        else:
            what = self.pick(WAITING)[0]
            if b - a < 15 or (what == "by_hand" and b - a < 40):
                what = "watch"
        if what == "watch":
            self.watching.update(range(a, b))
            self.use(a, b, 45)
        elif what == "elsewhere":
            window, every = (VIDEO, 25) if self.r.random() < VIDEO_SHARE else (CHAT, 5)
            if window == VIDEO and self.two and self.r.random() < STAYS_IN_FRONT:
                self.use(a, b, 60)
            else:
                start = min(b - 1, a + self.r.randint(2, 10))
                self.go(start, window)
                self.use(start, b, every)
        elif what == "leave":
            if self.r.random() < BUMP:
                at = self.r.randrange(a, b)
                self.uses.update(s for s in (at, at + 1, at + self.r.randint(2, 15)) if s < b)
        else:
            start = a + self.r.randint(3, 10)
            self.go(start, EDITOR)
            self.mine.update(range(start, b))
            self.use(start, b, 3)
            t = start + self.about(45)
            while t < b:
                self.saves.append(t)
                t += self.about(45)


def spans(seconds):
    out = []
    for t in sorted(seconds):
        if out and out[-1][1] == t:
            out[-1][1] = t + 1
        else:
            out.append([t, t + 1])
    return [tuple(s) for s in out]


def make(day, seed):
    """Replace the tidy person in `day` with a messy one."""
    day.mess = Mess(day, seed)
    day.you_spans = spans(day.mess.mine)
    return day
