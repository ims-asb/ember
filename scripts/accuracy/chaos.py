# SPDX-License-Identifier: AGPL-3.0-only
"""The messiest days: a new window every 5 to 10 seconds, two monitors, and games.

The person never settles. They hop between the terminal, the editor, the docs, a chat, a
video and a game, mid-prompt too. Most have two screens: code on one, everything else on the
other, where they can look, or scroll, without bringing anything to the front, and where the
mouse often stays while they type. While the AI works they flip around or play.

Like mess.py, every number is a guess about people, not a measurement. They were written down
before any tracker was run on them, and must not be changed to make one look better.

What is the person's own time is the same as there: typing, reading what the AI did, looking
at code, trying the project, looking something up for it, coding by hand. Not: chat, videos,
games, breaks, and only watching the AI work, however short the visit.
"""
from mess import AGENT, BROWSER_TEST, CHAT, DOCS, EDITOR, TOUCH, VIDEO, LONG, SLEEPS, BUMP, Mess, spans

PLAY = "play"

TWO_SCREENS = 0.7
SECOND = {DOCS, VIDEO, CHAT, PLAY}  # what is on the second screen, for those who have one
MOUSE = 0.6  # of people scroll with the mouse, which puts it over what they read; the rest use keys
CLICKS = 0.6  # of switches to the other screen are a click there; the rest a key, the mouse stays
ONLY_LOOKS = 0.5  # of visits to the other screen bring nothing to the front

# While it is their own time: what is looked at next, how often, and for about how long.
BUSY = [(AGENT, 0.40, 8), (EDITOR, 0.22, 8), (BROWSER_TEST, 0.10, 8), (DOCS, 0.12, 7),
        (CHAT, 0.07, 5), (VIDEO, 0.05, 7), (PLAY, 0.04, 6)]
OWN = {AGENT, EDITOR, BROWSER_TEST, DOCS}
# Seconds between two uses in each window. The AI window and the docs follow the person.
EVERY = {EDITOR: 3, BROWSER_TEST: 3, CHAT: 3, PLAY: 1}
STILL = 0.3  # of visits to read something touch nothing
VIDEO_TOUCH = 0.2  # of visits to a video get one

# While the AI works.
WAITING = [("watch", 0.20), ("flips", 0.35), ("game", 0.20), ("video", 0.10), ("leave", 0.10), ("by_hand", 0.05)]
FLIPPING = [(AGENT, 0.35, 5), (CHAT, 0.30, 7), (VIDEO, 0.25, 8), (DOCS, 0.10, 8)]
ROUND, PEEK = 20, 5  # seconds in the game, then a look at the terminal
INTERRUPTS = 0.3  # of stretches of about 20 s of typing are broken by a flick elsewhere


class Chaos(Mess):
    def __init__(self, day, seed):
        self.pointer = []
        self.habits = False
        super().__init__(day, f"chaos-{seed}")

    def person(self):
        """Who this is. Picked on first use, because Mess plays the day while it is made."""
        if not self.habits:
            self.habits = True
            r = self.r
            self.two = r.random() < TWO_SCREENS
            self.touch = r.choice(TOUCH)
            self.mouser = r.random() < MOUSE

    def over(self, t, window):
        if not self.pointer or self.pointer[-1][1] != window:
            self.pointer.append((t, window))
            self.uses.add(t)

    def go(self, t, window):
        """Bring a window to the front. The mouse comes along with a click, and on the same
        screen the new window is under it anyway."""
        self.person()
        if self.front and self.front[-1][1] == window:
            return
        self.front.append((t, window))
        self.uses.add(t)
        under = self.pointer[-1][1] if self.pointer else window
        if not self.two or (under in SECOND) == (window in SECOND) or self.r.random() < CLICKS:
            self.over(t, window)

    def visit(self, a, b, window):
        """Look at `window` from `a` to `b`, using it as people use that kind of window."""
        self.person()
        r = self.r
        if self.two and window in SECOND - {PLAY} and r.random() < ONLY_LOOKS:
            # Eyes on the other screen. Only the mouse may go there, to scroll.
            if window == VIDEO:
                if r.random() < VIDEO_TOUCH:
                    self.over(a, window)
            elif r.random() >= STILL:
                self.over(a, window)
                self.use(a, b, EVERY.get(window, 5))
            return
        self.go(a, window)
        if window == VIDEO:
            if r.random() < VIDEO_TOUCH and b - a > 2:
                self.uses.add(r.randrange(a + 1, b))
        elif window in (AGENT, DOCS):
            if r.random() >= STILL:
                if self.mouser:
                    self.over(a, window)  # scrolling goes to what is under the mouse
                self.use(a, b, self.touch if window == AGENT else 5)
        else:
            if window == EDITOR and self.mouser:
                self.over(a, window)
            self.use(a, b, EVERY[window])

    def hop(self, a, b, choices, mine=OWN, watched=()):
        """Visits one after another from `a` to `b`."""
        t = a
        while t < b:
            window, _, secs = self.pick(choices)
            end = min(b, t + self.about(secs, 0.4))
            self.visit(t, end, window)
            if window in mine:
                self.mine.update(range(t, end))
            elif window in watched:
                self.watching.update(range(t, end))
            t = end

    def types(self, a, b):
        self.person()
        self.go(a, AGENT)
        self.mine.update(range(a, b))
        t = a
        while t < b:  # bursts, and pauses to think
            burst = self.about(12)
            self.uses.update(s for s in range(t, min(b, t + burst)) if self.r.random() < 0.85)
            t += burst + self.r.randint(1, 8)
            if t < b - 8 and self.r.random() < INTERRUPTS:
                window = self.r.choice((CHAT, DOCS, DOCS, VIDEO, PLAY))
                end = t + self.r.randint(3, 8)
                self.visit(t, min(end, b - 3), window)
                if window not in OWN:
                    self.mine.difference_update(range(t, min(end, b - 3)))
                t = min(end, b - 3)
                self.go(t, AGENT)
        self.go(max(a, b - 3), AGENT)
        self.uses.add(b - 1)

    def reads(self, a, b):
        self.person()
        self.hop(a, b, BUSY)

    def waits(self, a, b, kind):
        self.person()
        r = self.r
        if kind == "idle" and b - a >= LONG:
            if r.random() < SLEEPS:
                self.sleeps.append((a + 30, b - 5))
                self.uses.update((b - 5, b - 4))
                return
            what = "leave"
        else:
            what = self.pick(WAITING)[0]
            if b - a < 15 or (what == "by_hand" and b - a < 40):
                what = "watch"
            if what == "video" and not self.two:
                what = "flips"
        if what == "watch":
            self.watching.update(range(a, b))
            self.use(a, b, 45)
        elif what == "flips":
            self.hop(a, b, FLIPPING, mine={DOCS}, watched={AGENT})
        elif what == "game":
            t = a + r.randint(1, 6)
            while t < b:
                end = min(b, t + self.about(ROUND))
                self.visit(t, end, PLAY)
                t = end
                if t < b:
                    end = min(b, t + self.about(PEEK, 0.4))
                    self.go(t, AGENT)
                    self.watching.update(range(t, end))
                    t = end
        elif what == "video":
            # On the other screen, the terminal stays in front.
            self.over(a, VIDEO)
            self.use(a, b, 20)
        elif what == "leave":
            if r.random() < BUMP:
                at = r.randrange(a, b)
                self.uses.update(s for s in (at, at + 1, at + r.randint(2, 15)) if s < b)
        else:
            start = a + r.randint(3, 10)
            self.go(start, EDITOR)
            self.hop(start, b, [(EDITOR, 0.7, 10), (DOCS, 0.2, 7), (CHAT, 0.1, 5)])
            t = start + self.about(45)
            while t < b:
                self.saves.append(t)
                t += self.about(45)


def make(day, seed):
    """Replace the tidy person in `day` with one who never settles."""
    day.mess = Chaos(day, seed)
    day.you_spans = spans(day.mess.mine)
    return day
