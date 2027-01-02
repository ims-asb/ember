# SPDX-License-Identifier: AGPL-3.0-only
"""Messier days than mess.py: a screen split between shorts and the coding tool, quick flips
between the two, a phone in the hand, a game while the AI works, prompts said out loud or
written in another app, and trying the project on another device.

Like mess.py, every number is a guess about people, not a measurement. They were written down
before any tracker was run on them, and must not be changed to make one look better.

What is the person's own time is the same as there. So on a split screen the seconds spent on
the shorts are not, and the seconds spent reading what the AI did are.

A second thing is written down here: which window the mouse is over (`pointer`). Scrolling goes
to that window on Mac, Windows and Linux without bringing it to the front, so a person can
swipe through shorts while the coding tool stays the app in front.
"""
from mess import AGENT, VIDEO, Mess, spans

NOTES, PLAY = "notes", "play"

# What a person does while the AI works. The rest behave as in mess.py.
SPLIT, FLIPS, PHONE, PLAYS = 0.40, 0.20, 0.15, 0.10
HABIT = 0.7  # how often they do it when they have to wait; else as in mess.py
SHORT = 18  # seconds one short is watched for
SCROLLS = 0.5  # of people swipe by scrolling over the shorts; the rest click or press a key there
LIKES = 0.15  # of shorts get one more touch: a like, the sound, the comments
ONE_MORE = 0.6  # of the times the AI is done, they finish this short (and maybe another) first
PEEKS = 0.25  # after a stretch of reading on a split screen, one short in between
FLIP_AWAY, FLIP_BACK = 14, 3  # seconds on the shorts, then a look at the tool
LATE = 25  # seconds the phone is still looked at once the AI is done
FIDGETS, FIDGET = 0.2, 4  # of people scroll about while they watch the AI, this often
SPEAKS = 0.10  # of people say their prompts: a key to start, a key to stop
WRITES_ELSEWHERE = 0.10  # of people write prompts in a notes app and paste them
OTHER_DEVICE = 0.03  # of stretches of about 30 s of reading start with a try on a phone or a board


class Messier(Mess):
    def __init__(self, day, seed):
        self.pointer = []
        self.habit = None
        super().__init__(day, f"er-{seed}")

    def people(self):
        """Who this is. Picked on first use, because Mess plays the day while it is made."""
        if self.habit is None:
            r = self.r
            at, self.habit = r.random(), "none"
            for name, share in (("split", SPLIT), ("flips", FLIPS), ("phone", PHONE), ("plays", PLAYS)):
                if at < share:
                    self.habit = name
                    break
                at -= share
            self.scrolls = r.random() < SCROLLS
            self.fidgets = r.random() < FIDGETS
            how = r.random()
            self.prompts = "speaks" if how < SPEAKS else "notes" if how < SPEAKS + WRITES_ELSEWHERE else "types"
            self.on_shorts = False  # what the last wait ended in
        return self.habit

    def over(self, t, window):
        """The mouse moves over a window, which is a use of it."""
        if not self.pointer or self.pointer[-1][1] != window:
            self.pointer.append((t, window))
            self.uses.add(t)

    def go(self, t, window):
        """To the front. On a split screen half the time with a key, which leaves the mouse
        where it was; else the new window is under the mouse too."""
        if not self.front or self.front[-1][1] != window:
            super().go(t, window)
            if self.people() != "split" or window not in (AGENT, VIDEO) or self.r.random() < 0.5:
                self.over(t, window)

    def types(self, a, b):
        self.people()
        if self.prompts == "speaks":
            self.go(a, AGENT)
            self.mine.update(range(a, b))
            self.uses.update((a, b - 1))
        elif self.prompts == "notes" and b - a > 12:
            self.go(a, NOTES)
            front, self.front = self.front, [(a, AGENT)]  # the same keys, in another app
            super().types(a, b)
            self.front = front
            self.go(b - 3, AGENT)
        else:
            super().types(a, b)

    def shorts(self, a, b):
        """Shorts beside the tool. The person looks only at them."""
        if a >= b:
            return
        if not self.scrolls:
            self.go(a, VIDEO)
        self.over(a, VIDEO)
        t = a
        while t < b:
            end = t + self.about(SHORT, 0.7)
            if self.r.random() < LIKES and end - t > 4:
                self.uses.add(min(b - 1, self.r.randrange(t + 2, end)))
            if end < b:
                self.uses.add(end)
            t = end

    def reads(self, a, b):
        habit = self.people()
        if self.on_shorts and habit in ("split", "flips") and self.r.random() < ONE_MORE:
            until = min(b, a + self.about(SHORT, 0.7))
            if habit == "split":
                self.shorts(a, until)
            a = until
        elif self.on_shorts and habit == "phone":
            a = min(b, a + self.about(LATE))
        self.on_shorts = False
        if habit != "split":
            self.look(a, b)
            return
        t = a
        while t < b:
            end = min(b, t + self.about(40))
            self.look(t, end)
            t = end
            if t < b and self.r.random() < PEEKS:
                end = min(b, t + self.about(SHORT, 0.7))
                self.shorts(t, end)
                t = end

    def look(self, a, b):
        """Reading as in mess.py, but some of the trying is done on another device."""
        if a < b and self.r.random() < OTHER_DEVICE * max(1, (b - a) // 30):
            until = min(b, a + self.about(40))
            self.mine.update(range(a, until))  # nothing on this computer is touched
            a = until
        if a < b:
            if self.front and self.front[-1][1] == AGENT and self.r.random() < 0.7:
                self.over(a, AGENT)  # most people scroll through what they read
            super().reads(a, b)

    def waits(self, a, b, kind):
        habit = self.people()
        self.on_shorts = False
        if (kind == "idle" and b - a >= 600) or b - a < 15 or habit == "none" or self.r.random() >= HABIT:
            before = len(self.watching)
            super().waits(a, b, kind)
            if self.fidgets and len(self.watching) > before and b - a >= 15:
                self.use(a, b, FIDGET)
            return
        self.on_shorts = True
        start = min(b - 1, a + self.r.randint(1, 6))
        if habit == "split":
            self.shorts(start, b)
        elif habit == "plays":
            self.go(start, PLAY)
            self.use(start, b, 1.5)
        elif habit == "flips":
            t = start
            while t < b:
                self.go(t, VIDEO)
                end = min(b, t + self.about(FLIP_AWAY))
                self.use(t, end, SHORT)
                t = end
                if t < b:
                    self.go(t, AGENT)
                    end = min(b, t + self.about(FLIP_BACK))
                    self.watching.update(range(t, end))
                    t = end
        # The phone: the window stays, and nothing is touched.


def make(day, seed):
    """Replace the tidy person in `day` with a messier one."""
    day.mess = Messier(day, seed)
    day.you_spans = spans(day.mess.mine)
    return day
