#!/usr/bin/env python3
"""Draws the icons of Refraction Shell, one SVG each, on a 256 grid.

Every icon is a solid body with a pane of glass over part of it. What is behind the
pane shows through it moved, grown and soft, as it does through real glass. That is the
whole family: a body, a pane, and at most one mark in white.

    python3 draw.py <folder>

It writes the SVG files. The shell takes them as pictures, in two sizes:

    resvg -w 192 files.svg files.png
    resvg -w 72 files.svg files-s.png
"""
import math
import re
import sys
from pathlib import Path

AZURE, VERDANT, AMBER, CORAL, VIOLET = "#0a84ff", "#00c965", "#ffb000", "#ff3355", "#8b2eff"
# The two ends of each body, and the tint of its glass.
LIGHTS = {
    "azure": ("#3fb0ff", "#0560e8", "#bfe0ff"),
    "verdant": ("#3fe88f", "#00944c", "#bdf5d8"),
    "amber": ("#ffd24a", "#f58a00", "#ffeab8"),
    "coral": ("#ff7a8a", "#e0153f", "#ffd0d8"),
    "violet": ("#b57bff", "#6a17e6", "#e2ceff"),
    "night": ("#3a4556", "#0d121a", "#aeb9c9"),
    "ink": ("#8492a6", "#333e4e", "#d5dde8"),
}
SPECTRUM = (AZURE, VERDANT, AMBER, CORAL, VIOLET)


def n(v):
    return f"{v:.2f}".rstrip("0").rstrip(".")


def rr(x, y, w, h, r):
    """A box with round corners; `r` is one radius or four, clockwise from the top left."""
    a, b, c, d = r if isinstance(r, tuple) else (r,) * 4
    k = 0.4477
    return (
        f"M{n(x+a)} {n(y)}H{n(x+w-b)}C{n(x+w-b*k)} {n(y)} {n(x+w)} {n(y+b*k)} {n(x+w)} {n(y+b)}"
        f"V{n(y+h-c)}C{n(x+w)} {n(y+h-c*k)} {n(x+w-c*k)} {n(y+h)} {n(x+w-c)} {n(y+h)}"
        f"H{n(x+d)}C{n(x+d*k)} {n(y+h)} {n(x)} {n(y+h-d*k)} {n(x)} {n(y+h-d)}"
        f"V{n(y+a)}C{n(x)} {n(y+a*k)} {n(x+a*k)} {n(y)} {n(x+a)} {n(y)}Z"
    )


def disc(cx, cy, r):
    return f"M{n(cx-r)} {n(cy)}a{n(r)} {n(r)} 0 1 1 {n(2*r)} 0a{n(r)} {n(r)} 0 1 1 {n(-2*r)} 0Z"


def poly(points, r):
    """A polygon with its corners rounded by an arc of `r`, or of its own third number."""
    out = []
    for i, p in enumerate(points):
        a, b = points[i - 1], points[(i + 1) % len(points)]
        va, vb = (a[0] - p[0], a[1] - p[1]), (b[0] - p[0], b[1] - p[1])
        la, lb = math.hypot(*va), math.hypot(*vb)
        half = math.acos((va[0] * vb[0] + va[1] * vb[1]) / (la * lb)) / 2
        cut = min((p[2] if len(p) > 2 else r) / math.tan(half), la / 2, lb / 2)
        s = (p[0] + va[0] / la * cut, p[1] + va[1] / la * cut)
        e = (p[0] + vb[0] / lb * cut, p[1] + vb[1] / lb * cut)
        round_, turn = n(cut * math.tan(half)), int(va[0] * vb[1] - va[1] * vb[0] < 0)
        out.append(f"{'L' if out else 'M'}{n(s[0])} {n(s[1])}A{round_} {round_} 0 0 {turn} {n(e[0])} {n(e[1])}")
    return "".join(out) + "Z"


def oval(cx, cy, rx, ry):
    return f"M{n(cx-rx)} {n(cy)}a{n(rx)} {n(ry)} 0 1 1 {n(2*rx)} 0a{n(rx)} {n(ry)} 0 1 1 {n(-2*rx)} 0Z"


def mix(colors, at):
    """The colour `at`, 0 to 1, along `colors`."""
    i = min(int(at * (len(colors) - 1)), len(colors) - 2)
    k = at * (len(colors) - 1) - i
    a, b = ([int(c[j:j + 2], 16) for j in (1, 3, 5)] for c in colors[i:i + 2])
    return "#" + "".join(f"{round(x + (y - x) * k):02x}" for x, y in zip(a, b))


def gauge(cx, cy, r, wide, colors, reach=135, steps=54):
    """An arc open at the bottom, as far to one side as to the other, whose colour runs along it."""
    def at(a):
        a = math.radians(a)
        return f"{n(cx + r * math.sin(a))} {n(cy - r * math.cos(a))}"

    out = ""
    for i in range(steps):
        a, b = (-reach + 2 * reach * k / steps for k in (i, i + 1))
        # Each one goes a little under the one before, so no seam shows between them.
        out = (f'<path d="M{at(a)}A{n(r)} {n(r)} 0 0 1 {at(b + (i < steps - 1))}" fill="none" '
               f'stroke="{mix(colors, i / (steps - 1))}" stroke-width="{wide}"/>') + out
    for a, c in ((-reach, colors[0]), (reach, colors[-1])):
        out = f'<circle cx="{at(a).replace(" ", chr(34) + " cy=" + chr(34))}" r="{n(wide / 2)}" fill="{c}"/>' + out
    return out


def lobes(cx, cy, r, count, deep, turn=0.0):
    """A round with soft lobes."""
    steps = count * 24
    pts = []
    for i in range(steps):
        a = 2 * math.pi * i / steps
        k = r * (1 + deep * math.cos(count * (a - turn)))
        pts.append((cx + k * math.sin(a), cy - k * math.cos(a)))
    return "M" + "L".join(f"{n(x)} {n(y)}" for x, y in pts) + "Z"


def moved(d, x, y):
    """A path of moves and curves, by `x` and `y`."""
    at = iter(re.findall(r"[A-Z]|-?[0-9.]+", d))
    return " ".join(v if v.isalpha() else f"{n(float(v) + x)} {n(float(next(at)) + y)}" for v in at)


def white(d, width=None, opacity=1.0):
    if width:
        return (f'<path d="{d}" fill="none" stroke="#fff" stroke-width="{width}" '
                f'stroke-linecap="round" stroke-linejoin="round" opacity="{opacity}"/>')
    return f'<path d="{d}" fill="#fff" opacity="{opacity}"/>'


class Icon:
    def __init__(self, light, body, glass, mark="", bend=(0, 0, 1.0), paints=None, soft=5.0,
                 clear=0.34, about=(128, 128), tint=None, seen=1.0):
        self.light, self.glass, self.mark = light, glass, mark
        self.bend, self.soft, self.clear, self.about, self.tint = bend, soft, clear, about, tint
        self.seen = seen
        self.bodies = body if isinstance(body, list) else [(body, None)]
        self.paints = paints or ""

    def svg(self, name):
        hot, deep, tint = LIGHTS[self.light]
        end = hot
        if self.tint:
            tint = end = self.tint
        body = "".join(
            f'<path d="{d}" fill="{paint or "url(#b)"}"/>' if not d.startswith("<") else d
            for d, paint in self.bodies
        )
        dx, dy, k = self.bend
        ax, ay = self.about
        bent = f"translate({n(ax+dx)} {n(ay+dy)}) scale({n(k)}) translate({n(-ax)} {n(-ay)})"
        return f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256" role="img" aria-label="{name}">
<defs>
<linearGradient id="b" x1="0.15" y1="0" x2="0.7" y2="1"><stop offset="0" stop-color="{hot}"/><stop offset="1" stop-color="{deep}"/></linearGradient>
<linearGradient id="t" x1="0" y1="0" x2="0.5" y2="1"><stop offset="0" stop-color="#fff" stop-opacity="0.62"/><stop offset="0.55" stop-color="{tint}" stop-opacity="{self.clear}"/><stop offset="1" stop-color="{end}" stop-opacity="{self.clear}"/></linearGradient>
<linearGradient id="r" x1="0" y1="0" x2="0.6" y2="1"><stop offset="0" stop-color="#fff"/><stop offset="0.5" stop-color="#fff" stop-opacity="0.35"/><stop offset="1" stop-color="#fff" stop-opacity="0.8"/></linearGradient>
<filter id="s" x="-40%" y="-40%" width="180%" height="180%"><feGaussianBlur stdDeviation="{self.soft}"/></filter>
<filter id="d" x="-40%" y="-40%" width="180%" height="180%"><feGaussianBlur stdDeviation="9"/></filter>
<clipPath id="g"><path d="{self.glass}"/></clipPath>
<mask id="m" maskUnits="userSpaceOnUse" x="0" y="0" width="256" height="256"><g fill="#fff">{"".join(f'<path d="{d}"/>' for d, _ in self.bodies if not d.startswith("<"))}</g></mask>
{self.paints}</defs>
<g>{body}</g>
<g mask="url(#m)"><path d="{self.glass}" transform="translate(0 8)" fill="{deep}" opacity="0.5" filter="url(#d)"/></g>
<g clip-path="url(#g)"><path d="{self.glass}" fill="{tint}" opacity="0.92"/><g filter="url(#s)" opacity="{self.seen}"><g transform="{bent}">{body}</g></g><path d="{self.glass}" fill="url(#t)"/><path d="{self.glass}" fill="none" stroke="url(#r)" stroke-width="9"/></g>
{self.mark}
</svg>
"""


def spectrum(id_, x1, y1, x2, y2, colors=SPECTRUM):
    stops = "".join(f'<stop offset="{n(i/(len(colors)-1))}" stop-color="{c}"/>' for i, c in enumerate(colors))
    return (f'<linearGradient id="{id_}" gradientUnits="userSpaceOnUse" x1="{x1}" y1="{y1}" '
            f'x2="{x2}" y2="{y2}">{stops}</linearGradient>')


IRIS = "M28 128A100 100 0 0 1 128 28H208Q228 28 228 48V128A100 100 0 0 1 128 228H48Q28 228 28 208Z"
FOLDER = ("M26 76C26 54 40 40 62 40H98C110 40 118 44 125 52L134 62H194C216 62 230 76 230 98V170"
          "C230 192 216 206 194 206H62C40 206 26 192 26 170Z")
CLOUD = ("M81 202C47 202 23 179 23 149C23 121 44 100 71 97C80 70 104 53 133 53C169 53 197 79 200 114"
         "C219 118 233 134 233 156C233 182 212 202 186 202Z")


def icons():
    mid = "M0 0"
    return {
        "files": Icon("azure", [(FOLDER, None), (rr(60, 78, 136, 90, 16), "#ffffff")],
                      rr(14, 112, 228, 108, 38), bend=(0, 22, 0.94), soft=7),
        "web": Icon("azure", [(disc(128, 128, 104), "url(#w)")],
                    oval(128, 128, 50, 104),
                    paints=spectrum("w", 40, 40, 220, 220, ("#4cc4ff", "#0a6cf0", "#6a2cf0")),
                    bend=(0, 0, 1.5), soft=9, mark=white("M30 128H226M46 78H210M46 178H210", 10, 0.95)),
        "mail": Icon("violet", rr(20, 52, 216, 160, 40),
                     poly([(16, 44, 34), (240, 44, 34), (240, 94, 22), (128, 176, 28), (16, 94, 22)], 26),
                     bend=(0, 30, 1.0), soft=7),
        "calendar": Icon("coral", [(rr(28, 32, 200, 150, 42), None)],
                         rr(18, 90, 220, 140, 42), bend=(0, 24, 0.9), soft=7,
                         mark="".join(f'<path d="{disc(x, y, 10)}" fill="#fff"/>' for x, y in
                                      ((74, 136), (128, 136), (182, 136), (74, 184)))
                         + f'<path d="{rr(112, 166, 36, 36, (18, 6, 18, 18))}" fill="#e0153f"/>'),
        "notes": Icon("amber", [(f'<path transform="rotate(-9 128 128)" d="{rr(40, 24, 156, 180, 36)}" fill="url(#b)"/>', None)],
                      "M100 64H196Q232 64 232 100V160Q232 172 223 181L181 223Q172 232 160 232H100Q64 232 64 196V100Q64 64 100 64Z",
                      bend=(14, 14, 0.96), soft=6,
                      mark=white("M100 112H190M100 148H168M100 184H138", 14, 0.95)),
        "iris": Icon("azure", [(IRIS, "url(#w)")], rr(74, 74, 108, 108, 40),
                     paints=spectrum("w", 50, 40, 206, 216), bend=(0, 0, 1.5), soft=8, clear=0.2,
                     mark=white("M128 100V156M114 100H142M114 156H142", 11)),
        "calc": Icon("verdant", rr(18, 18, 196, 196, 52), rr(110, 110, 128, 128, 44),
                     bend=(22, 22, 1.0), soft=8,
                     mark=white("M68 48V88M48 68H88M146 68H186M54 140L82 168M82 140L54 168", 16)
                     + white("M150 160H198M150 188H198", 16)),
        "clock": Icon("amber", disc(118, 138, 98),
                       "M132 42.4A20 20 0 0 1 156.8 23A104 104 0 0 1 233 99.2A20 20 0 0 1 213.6 124H150A18 18 0 0 1 132 106Z",
                      bend=(16, -14, 1.1), soft=8, mark=white("M118 82V138L156 168", 17)),
        "weather": Icon("amber", disc(153, 103, 70), moved(CLOUD, 0, 21), bend=(-18, 30, 1.0), soft=13, clear=0.6, seen=0.55, about=(153, 103),
                        tint="#dcecff"),
        "music": Icon("coral", [(disc(112, 128, 98), "url(#w)")],
                      rr(104, 92, 136, 136, (68, 20, 68, 68)),
                      paints=spectrum("w", 40, 30, 190, 226, ("#ff8a5c", "#ff2f5e", "#a81cf0")),
                      bend=(22, 14, 1.2), soft=9,
                      mark=white("M164 180V130L208 120V170", 12) + white(disc(153, 184, 17)) + white(disc(197, 174, 17))),
        "photos": Icon("verdant", [(rr(22, 27, 196, 176, 46), "url(#w)"), (disc(92, 85, 24), "#ffe08a")],
                       poly([(22, 229, 18), (92, 139, 16), (128, 181, 12), (172, 95, 18), (246, 229, 18)], 18),
                       paints=spectrum("w", 60, 30, 180, 206, ("#5cc8ff", "#1f8df5", "#00b36a")),
                       bend=(14, 18, 1.1), soft=8),
        "video": Icon("violet", rr(18, 46, 220, 164, 48), poly([(208, 128), (88, 58.7), (88, 197.3)], 18),
                      bend=(20, 0, 1.0), soft=8),
        "camera": Icon("ink", "M20 104C20 82 34 68 56 68H78L92 48C96 42 102 40 110 40H146C154 40 160 42 164 48L178 68H200C222 68 236 82 236 104V180C236 202 222 216 200 216H56C34 216 20 202 20 180Z",
                       disc(128, 142, 64), bend=(0, 0, 1.0), soft=8, clear=0.14,
                       paints=spectrum("w", 90, 104, 166, 180),
                       mark=f'<path d="{disc(128, 142, 36)}" fill="url(#w)"/>' + white(disc(141, 129, 10), None, 0.95)),
        "recorder": Icon("coral", rr(84, 14, 88, 148, 44),
                         "M44 92Q44 80 56 80Q68 80 68 92V116A60 60 0 0 0 188 116V92Q188 80 200 80Q212 80 212 92V116A84 84 0 0 1 144 198.500V218H168Q182 218 182 231Q182 244 168 244H88Q74 244 74 231Q74 218 88 218H112V198.500A84 84 0 0 1 44 116Z",
                         bend=(0, 30, 1.6), soft=10, mark=white("M112 62H144M112 92H144", 11, 0.9)),
        "settings": Icon("ink", lobes(128, 128, 100, 8, 0.085), disc(128, 128, 52), bend=(0, 0, 1.0),
                         paints=spectrum("w", 60, 60, 196, 196), soft=10, clear=0.18,
                         mark=white(disc(128, 128, 17))),
        "walls": Icon("coral", [(rr(20, 18, 216, 172, 46), "url(#w)")],
                      "M134 89.7C152 109 188 148 188 178A60 60 0 0 1 68 178C68 148 104 109 122 89.7A8.2 8.2 0 0 1 134 89.7Z",
                      paints=spectrum("w", 128, 18, 128, 190, ("#5b2be8", "#ff3b6b", "#ffb13d")),
                      bend=(0, 46, 1.0), soft=9),
        "programs": Icon("verdant", [(poly([(40, 99), (128, 149.8, 10), (216, 99), (216, 189.2), (128, 240), (40, 189.2)], 16), "url(#w)")],
                         poly([(128, 15), (232, 75), (128, 135), (24, 75)], 16),
                         paints=spectrum("w", 127.5, 0, 128.5, 0, ("#00b25c", "#007a3f")),
                         bend=(0, -58, 1.0), soft=9, clear=0.5),
        "terminal": Icon("night", rr(18, 34, 220, 188, 50), rr(124, 136, 80, 34, 17), bend=(0, 0, 1.0), soft=8,
                         mark='<path d="M62 96L98 128L62 160" fill="none" stroke="#3fe88f" stroke-width="20" stroke-linecap="round" stroke-linejoin="round"/>'),
        "monitor": Icon("azure", [(gauge(128, 141, 92, 36, (VERDANT, "#a6d800", AMBER, CORAL)), None)], disc(128, 141, 58),
                        soft=10, clear=0.8, mark=white("M128 141L154 115", 15) + white(disc(128, 141, 13))),
        "shot": Icon("violet", "M70 38Q70 20 88 20Q106 20 106 38V150H218Q236 150 236 168Q236 186 218 186H96Q70 186 70 160Z",
                     "M20 88Q20 70 38 70H160Q186 70 186 96V218Q186 236 168 236Q150 236 150 218V106H38Q20 106 20 88Z",
                     bend=(0, 0, 1.25), soft=8),
        "keys": Icon("amber", [('<path d="M74 132V88A54 54 0 0 1 182 88V132" fill="none" stroke="url(#b)" stroke-width="34" stroke-linecap="round"/>', None),
                                    (rr(66, 140, 124, 80, 30), None)],
                          rr(30, 104, 196, 134, 46), bend=(0, 22, 1.12), soft=10,
                          mark=white(disc(128, 160, 17)) + white("M128 164V192", 15)),
    }


def skies():
    """What Weather draws."""
    small = ("M84 174C52 174 30 154 30 126C30 100 50 81 75 78C84 54 106 38 133 38C167 38 193 62 196 94"
             "C214 98 228 113 228 133C228 157 208 174 184 174Z")
    drops = (f"M{x} {y}l-8 26" for x, y in ((82, 192), (116, 206), (150, 192), (184, 206)))
    fall = "".join(f'<path d="{d}" fill="none" stroke="#2f9bff" stroke-width="15" stroke-linecap="round"/>' for d in drops)
    flakes = "".join(f'<path d="{disc(x, y, 10)}" fill="#7cc4ff"/>' for x, y in ((75, 200), (111, 224), (147, 200), (183, 224)))
    bolt = poly([(138, 126, 8), (92, 190, 8), (126, 190, 6), (112, 244, 8), (168, 170, 8), (132, 170, 6), (152, 126, 8)], 8)
    rays = "".join(
        f'<path d="M{n(128+92*math.cos(a))} {n(128+92*math.sin(a))}L{n(128+108*math.cos(a))} {n(128+108*math.sin(a))}" '
        f'fill="none" stroke="#ffb000" stroke-width="18" stroke-linecap="round"/>'
        for a in (i * math.pi / 4 for i in range(8)))
    cloudy = dict(soft=10, clear=0.6, tint="#dcecff")
    grey = dict(soft=10, clear=0.55, tint="#c3d0e2")
    return {
        "sky-sun": Icon("amber", [(disc(128, 128, 70), None), (rays, None)], disc(128, 128, 46), bend=(0, 0, 1.0), clear=0.1),
        "sky-moon": Icon("violet", "M150 26A104 104 0 1 0 230 172A84 84 0 0 1 150 26Z",
                         disc(178, 92, 30), bend=(-20, 10, 1.0), soft=8, clear=0.5),
        "sky-cloud": Icon("azure", CLOUD, "M82 192C50 192 28 174 28 148C28 124 48 106 72 104C82 82 102 70 126 70C158 70 182 90 186 118C204 120 218 134 218 154C218 176 200 192 178 192Z",
                          bend=(-16, 20, 1.0), **cloudy),
        "sky-rain": Icon("ink", [(disc(150, 82, 52), None)], small, bend=(-10, 16, 1.0), mark=fall, seen=0.7, **grey),
        "sky-snow": Icon("azure", [(disc(150, 82, 52), None)], small, bend=(-10, 16, 1.0), mark=flakes, seen=0.6, **cloudy),
        "sky-storm": Icon("violet", [(disc(150, 82, 52), None)], small, bend=(-10, 16, 1.0), seen=0.8, **grey,
                          mark=f'<path d="{bolt}" fill="#ffb000"/>'),
    }


def sheets():
    """What Files draws: a folder that holds a sign, and a sheet for each kind of file."""
    out = {}
    for light in ("azure", "verdant", "amber", "coral", "violet"):
        out[f"folder-{light}"] = Icon(
            light,
FOLDER,
            rr(14, 96, 228, 124, 38), bend=(0, 24, 0.94), soft=7)
    sheet = "M70 14H130Q142 14 150 22L188 60Q196 68 196 80V190Q196 230 156 230H70Q30 230 30 190V54Q30 14 70 14Z"
    for name, light, sign in (
        ("text", "azure", white("M128 152H196M128 180H196M128 208H168", 14)),
        ("picture", "verdant", white(poly([(112, 216, 10), (146, 162, 12), (166, 190, 8), (178, 174, 10), (208, 216, 10)], 10))
         + white(disc(184, 148, 10))),
        ("packed", "amber", white("M162 140V146M162 162V168", 15) + white(rr(147, 180, 30, 38, 12))),
        ("sound", "coral", white("M126 170V190M150 148V212M174 160V200M198 172V188", 15)),
        ("film", "violet", white(poly([(140, 140, 14), (200, 180, 14), (140, 220, 14)], 14))),
        ("code", "ink", white("M142 156L118 180L142 204M182 156L206 180L182 204", 15)),
        ("plain", "ink", white("M140 180H140.1M162 180H162.1M184 180H184.1", 17)),
    ):
        out[f"sheet-{name}"] = Icon(light, sheet, rr(90, 118, 144, 124, 42), bend=(14, 8, 1.0), soft=8, mark=sign)
    return out


TILE = "M256 128C256 232.5 232.5 256 128 256S0 232.5 0 128 23.5 0 128 0 256 23.5 256 128Z"


def sunny(cx, cy, r):
    """A sun of eight round points, the same one as in `src/sunny.byd`."""
    def at(i):
        turn, far = (i / 8 - 0.5) * math.pi, r * 1.046 * (0.8 if i % 2 else 1)
        return cx + math.cos(turn) * far, cy + math.sin(turn) * far

    path = ""
    for i in range(16):
        here, cut = at(i), 0.14 if i % 2 else 0.34
        ends = [" ".join(n(a + (b - a) * cut) for a, b in zip(here, at(i + k))) for k in (-1, 1)]
        path += f"{'L' if i else 'M'}{ends[0]}Q{n(here[0])} {n(here[1])} {ends[1]}"
    return path + "Z"


def shell():
    """The shell's own: a beam of Byard's five lights, and the sun of glass that bends it.

    The tile lightens towards the top and has a lit edge, which keeps its shape on a dark desktop.
    """
    pane = sunny(128, 128, 88)
    turn = math.radians(45)
    along, across = (math.cos(turn), -math.sin(turn)), (math.sin(turn), math.cos(turn))

    def beam(off, wide, paint):
        x, y = 128 + across[0] * off, 128 + across[1] * off
        return (f'<path d="M{n(x - along[0] * 200)} {n(y - along[1] * 200)}L{n(x + along[0] * 200)} '
                f'{n(y + along[1] * 200)}" stroke="{paint}" stroke-width="{n(wide)}"/>')

    def light(id_, off, wide):
        ends = [128 + across[i] * (off + side * wide * 0.44) for side in (-1, 1) for i in (0, 1)]
        return spectrum(id_, *(n(v) for v in ends))

    out, inside = (0, 56), (-37, 92)
    return f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256" role="img" aria-label="Refraction Shell">
<defs>
{light("o", *out)}{light("i", *inside)}
<clipPath id="t"><path d="{TILE}"/></clipPath><clipPath id="g"><path d="{pane}"/></clipPath>
<filter id="h" x="-50%" y="-50%" width="200%" height="200%"><feGaussianBlur stdDeviation="15"/></filter>
<filter id="s" x="-20%" y="-20%" width="140%" height="140%"><feGaussianBlur stdDeviation="2.5"/></filter>
<linearGradient id="r" x1="0" y1="0" x2="0.7" y2="1"><stop offset="0" stop-color="#fff"/><stop offset="0.5" stop-color="#fff" stop-opacity="0.35"/><stop offset="1" stop-color="#fff" stop-opacity="0.85"/></linearGradient>
<linearGradient id="v" x1="0" y1="0" x2="0.4" y2="1"><stop offset="0" stop-color="#fff" stop-opacity="0.4"/><stop offset="0.5" stop-color="#fff" stop-opacity="0.03"/></linearGradient>
<linearGradient id="b" x1="0.2" y1="0" x2="0.7" y2="1"><stop offset="0" stop-color="#3b4560"/><stop offset="1" stop-color="#131824"/></linearGradient>
<linearGradient id="e" x1="0" y1="0" x2="0.5" y2="1"><stop offset="0" stop-color="#fff" stop-opacity="0.45"/><stop offset="0.5" stop-color="#fff" stop-opacity="0.14"/><stop offset="1" stop-color="#fff" stop-opacity="0.28"/></linearGradient>
</defs>
<path fill="url(#b)" d="{TILE}"/>
<g clip-path="url(#t)"><g opacity="0.6" filter="url(#h)">{beam(*out, "url(#o)")}</g>{beam(*out, "url(#o)")}
<path d="{pane}" transform="translate(0 8)" fill="#05070a" opacity="0.55" filter="url(#h)"/></g>
<g clip-path="url(#g)"><path d="{pane}" fill="#1a212c"/><g filter="url(#s)">{beam(*inside, "url(#i)")}</g><path d="{pane}" fill="url(#v)"/><path d="{pane}" fill="none" stroke="url(#r)" stroke-width="13"/></g>
<path clip-path="url(#t)" d="{TILE}" fill="none" stroke="url(#e)" stroke-width="7"/>
</svg>
"""


if __name__ == "__main__":
    to = Path(sys.argv[1])
    to.mkdir(parents=True, exist_ok=True)
    for name, icon in {**icons(), **skies(), **sheets()}.items():
        (to / f"{name}.svg").write_text(icon.svg(name))
    (to / "refraction.svg").write_text(shell())
