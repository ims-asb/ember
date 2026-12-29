"""The week the home page draws. It is an example, made up, and the page says
so. A day is (name, your own stretches, stretches the AI ran alone). A real
profile can take its place once enough people use Ember."""

WEEK = [
    ("Monday", "16:38-17:52 20:31-21:44", "17:52-18:19 21:44-21:58"),
    ("Tuesday", "07:12-07:36 17:06-18:33 21:02-22:47", "18:33-19:08"),
    ("Wednesday", "19:49-20:31", "20:31-21:17"),
    ("Thursday", "16:14-18:06 22:09-23:28", "18:06-18:22 23:28-23:56"),
    ("Friday", "17:03-17:46 19:14-20:36 20:57-22:51", "17:46-18:11 20:36-20:57 22:51-23:41"),
    ("Saturday", "10:21-12:44 14:07-16:39 20:16-21:33", "00:00-01:31 12:44-13:02 16:39-17:14"),
    ("Sunday", "09:36-11:49 13:29-15:07 16:02-17:24 21:11-22:42", "11:49-12:16 15:07-15:52 22:42-23:05"),
]


def _spans(text):
    out = []
    for part in text.split():
        start, end = (int(t[:2]) * 60 + int(t[3:]) for t in part.split("-"))
        out.append((start, end))
    return out


def days():
    out = []
    for name, you, alone in WEEK:
        you, alone = _spans(you), _spans(alone)
        out.append({"name": name, "you": you, "ai": alone,
                    "credited": sum(b - a for a, b in you), "alone": sum(b - a for a, b in alone)})
    return out
