"""Draws the home page's pixel art. Needs Pillow; run only when the art changes:

    python3 web/build/art.py

The pictures have see-through backgrounds, so the page colour is the sky."""
import os
import random

from PIL import Image, ImageDraw

OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "assets", "art")

C = {
    "k": "#24101c", "r": "#d9433f", "o": "#f7772f", "y": "#ffc23d", "w": "#fff1d6",
    "s": "#eaa97b", "h": "#4a2433", "g": "#3fa58b", "G": "#2c7c69", "b": "#5568a8",
    "B": "#3c4a80", "l": "#c3c9da", "d": "#727a98", "t": "#9a5634", "u": "#6a3724",
    "m": "#a9bdd0", "n": "#65798f", "c": "#7ff0f5",
}


def rgba(key):
    v = C.get(key, key)
    return tuple(int(v[i:i + 2], 16) for i in (1, 3, 5)) + (255,)


def sprite(rows):
    img = Image.new("RGBA", (max(map(len, rows)), len(rows)))
    for y, row in enumerate(rows):
        for x, ch in enumerate(row):
            if ch in C:
                img.putpixel((x, y), rgba(ch))
    return img


def outline(img, key="k"):
    """A one pixel dark edge round everything drawn."""
    out = Image.new("RGBA", (img.width + 2, img.height + 2))
    out.paste(img, (1, 1))
    src = out.copy()
    for y in range(out.height):
        for x in range(out.width):
            if src.getpixel((x, y))[3]:
                continue
            for dx, dy in ((1, 0), (-1, 0), (0, 1), (0, -1)):
                i, j = x + dx, y + dy
                if 0 <= i < out.width and 0 <= j < out.height and src.getpixel((i, j))[3]:
                    out.putpixel((x, y), rgba(key))
                    break
    return out


def flame():
    img = Image.new("RGBA", (20, 24))
    d = ImageDraw.Draw(img)
    d.polygon([(11, 0), (13, 4), (16, 8), (18, 13), (18, 18), (15, 22), (12, 23), (7, 23), (4, 22), (1, 18),
               (1, 13), (3, 8), (5, 11), (7, 9), (8, 4)], fill=rgba("o"))
    d.polygon([(10, 8), (13, 12), (15, 16), (14, 20), (11, 22), (8, 22), (5, 20), (4, 16), (6, 14), (8, 13)], fill=rgba("y"))
    for x in (7, 12):
        d.rectangle([x, 15, x + 1, 17], fill=rgba("k"))
        img.putpixel((x, 15), rgba("w"))
    for x, y in ((8, 19), (9, 20), (10, 20), (11, 19)):
        img.putpixel((x, y), rgba("k"))
    return outline(img, "#8f2a1e")


LOGS = sprite([
    "tt..................tt",
    ".tttt............tttt.",
    "...ttttt......ttttt...",
    "......tttttttttt......",
    "......uuuuuuuuuu......",
    "...uuuuu......uuuuu...",
    ".uuuu............uuuu.",
])

PERSON = sprite([
    "......hhhhhh.........",
    ".....hhhhhhhh........",
    "....hhhhhhhhhh.......",
    "....hhhhssssss.......",
    "....hhhsssssss.......",
    "....hhssssksss.......",
    "....hhssssssss.......",
    ".....hsssssss........",
    "......sssss..........",
    "....ggggsggg.........",
    "...gggggggggg.....l..",
    "...Gggggggggg....ll..",
    "...Ggggggggggg...ll..",
    "...GgggGGggggg..ll...",
    "...GgggggGggsss.ll...",
    "...Gggggggggssslll...",
    "...GGgggggddddddd....",
    "....bbbbbbbbbbbb.....",
    "....bbbbbbbbbbbbb....",
    ".....BBBBBBBbbbbb....",
    ".............BBbb....",
    "..............Bbb....",
    "..............Bbb....",
    "..............kkkk...",
])

LOG_SEAT = sprite([
    ".tttttttttttttt.",
    "tuuuuuuuuuuuutyt",
    "tuuuuuuuuuuuutty",
    ".uuuuuuuuuuuutt.",
])

ROBOT = sprite([
    ".........r.........",
    ".........n.........",
    "......mmmmmmm......",
    ".....mmmmmmmmm.....",
    ".....kkkkkkkmm.....",
    ".....kcckcckmm.....",
    ".....kkkkkkkmm.....",
    ".....mmmmmmmmm.....",
    "......nnnnnnn......",
    "........nn.........",
    "..l..mmmmmmmmm.....",
    "..ll.mmmmmmmmmm....",
    "..ll.mmmmrmmmmmm...",
    "...llmmmmmmmmmnm...",
    "...llnnnmmmmmmnm...",
    "...lllnnnmmmmmnm...",
    "....dddddddmmm.....",
    "......nnnnnnnn.....",
    "......nn....nn.....",
    "......nn....nn.....",
    ".....nnn...nnn.....",
])

STUMP = sprite([
    "tttttttttt",
    "tyttttttyt",
    "uuuuuuuuuu",
    "uutuuuutuu",
    "uuuuuuuuuu",
])

def paste(base, img, x, floor):
    """Put a sprite with its bottom edge on the line `floor`."""
    base.alpha_composite(img, (x, floor - img.height))


def person():
    img = Image.new("RGBA", (26, 28))
    paste(img, outline(LOG_SEAT), 0, 28)
    paste(img, outline(PERSON), 0, 27)
    return img


def robot():
    img = Image.new("RGBA", (22, 27))
    paste(img, outline(STUMP), 8, 27)
    paste(img, outline(ROBOT), 0, 25)
    return img


def campfire():
    img = Image.new("RGBA", (24, 33))
    paste(img, outline(LOGS), 0, 33)
    paste(img, flame(), 1, 30)
    return img


def pine(d, x, floor, h, col):
    for i in range(h):
        half = (i % 7) // 2 + i // 5
        d.line([(x - half, floor - h + i), (x + half, floor - h + i)], fill=col)
    d.line([(x, floor), (x, floor + 2)], fill=col)


def scene():
    """The camp: you by the fire, and a robot working on its own further off."""
    w, h = 320, 96
    rnd = random.Random(7)
    img = Image.new("RGBA", (w, h))
    d = ImageDraw.Draw(img)
    for _ in range(70):
        x, y = rnd.randrange(w), rnd.randrange(h - 44)
        d.point((x, y), fill=(255, 241, 214, rnd.choice((70, 120, 200))))
    for x, y in ((48, 14), (205, 8), (291, 30), (120, 26)):
        d.line([(x - 1, y), (x + 1, y)], fill=rgba("w"))
        d.line([(x, y - 1), (x, y + 1)], fill=rgba("w"))
    # moon
    moon = Image.new("RGBA", (15, 15))
    m = ImageDraw.Draw(moon)
    m.ellipse([0, 0, 14, 14], fill=rgba("w"))
    m.ellipse([5, -3, 19, 11], fill=(0, 0, 0, 0))
    img.alpha_composite(moon, (252, 10))

    def hill(base, amp, step, col):
        layer = Image.new("RGBA", (w, h))
        ld = ImageDraw.Draw(layer)
        import math
        for x in range(w):
            y = int(base + amp * math.sin(x / step) + amp / 2 * math.sin(x / (step / 2.7) + 1))
            ld.line([(x, y), (x, h)], fill=col)
        img.alpha_composite(layer)

    hill(56, 7, 31, (0, 0, 0, 36))
    hill(68, 4, 19, (0, 0, 0, 48))
    trees = Image.new("RGBA", (w, h))
    td = ImageDraw.Draw(trees)
    for x, ht in ((14, 34), (30, 25), (43, 18), (268, 22), (284, 36), (304, 28), (74, 14), (240, 15)):
        pine(td, x, 79, ht, (0, 0, 0, 105))
    img.alpha_composite(trees)
    d = ImageDraw.Draw(img)
    # ground, then the fire's light on it
    ground = Image.new("RGBA", (w, h))
    gd = ImageDraw.Draw(ground)
    gd.rectangle([0, 80, w, h], fill=(0, 0, 0, 90))
    img.alpha_composite(ground)
    for rx, ry, a in ((64, 12, 22), (44, 9, 30), (26, 6, 44)):
        glow = Image.new("RGBA", (w, h))
        ImageDraw.Draw(glow).ellipse([160 - rx, 83 - ry, 160 + rx, 83 + ry], fill=(255, 150, 60, a))
        img.alpha_composite(glow)
    paste(img, person(), 118, 85)
    paste(img, campfire(), 148, 85)
    paste(img, robot(), 204, 82)
    d = ImageDraw.Draw(img)
    for x, y in ((158, 44), (163, 36), (155, 30), (166, 49), (161, 22)):
        d.point((x, y), fill=rgba("y"))
    return img


def flames():
    """One tile of the edge between the orange and the paper: a row of flames,
    orange inside, then lighter, then pale at the tips."""
    width = 72
    # (column, height) of each tongue; the sides fall one or two squares a column.
    tongues = [(3, 8), (10, 6), (16, 11), (25, 7), (31, 9), (39, 6), (46, 12), (55, 7), (62, 9), (68, 6)]

    def height(x):
        best = 4
        for c, h in tongues:
            for off in (-width, 0, width):
                dx = x - c - off
                best = max(best, h - abs(dx) - max(abs(dx) - 2, 0) // 2)
        return best

    img = Image.new("RGBA", (width, 12))
    d = ImageDraw.Draw(img)
    for x in range(width):
        h = height(x)
        for colour, tall in (("#ffd9b3", h), ("#ff8c37", h - 2), ("#c4480a", max(h - 4, 2))):
            d.line([(x, 12 - tall), (x, 11)], fill=rgba(colour))
    return img


def main():
    os.makedirs(OUT, exist_ok=True)
    for name, img in (("camp", scene()), ("flames", flames())):
        img.save(os.path.join(OUT, name + ".png"))


if __name__ == "__main__":
    main()
