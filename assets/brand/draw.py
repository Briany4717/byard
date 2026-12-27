#!/usr/bin/env python3
"""Draws the marks of Byard, byld, Iris and Estela, with their logos and icons, from one description.

    python3 assets/brand/draw.py

Aurora is a five-lobed shape with a light in each lobe. The outline is the same
curve `site/aurora.js` moves, so the still files and the live mark match. The
colours are the mark's own and are the same on light and dark grounds.

byld's mark is what one of its attributes looks like while it is written: the
brackets, and the caret between them as a line of light. It has the same five
lights. The file icons are the same drawing for 16 px, with no halo.

Iris's mark is the second form Aurora takes, a circle with two of its corners left
sharp, with a hole in it: an eye. It has the same lights in the same places.

Estela's mark is one drop at three instants of its way: where it is, and what is
left to see of the two it was before, each clear of the next by the same gap.

The name is set in Mona Sans (weight 640, width 112) and written as outlines,
which needs `fonttools` and `brotli`. The PNG files are drawn from the SVG by a
browser: open `byard-icon.svg` at 1024 px, `favicon.svg` at 64 px,
`byld-icon.svg` at 128 px, which is the VS Code extension's `icon.png`, and
`iris-icon.svg` and `estela-icon.svg` at 1024 px, which are the `assets/icon.png`
of `crates/iris` and `crates/estela`.
"""
import math
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BRAND = ROOT / "assets/brand"
GUIDE = ROOT / "docs/guide"
VSCODE = ROOT / "editors/vscode/images"
FONT = ROOT / "site/fonts/MonaSans-Variable.woff2"

LIGHTS = ["#0a84ff", "#00e36f", "#ffb800", "#ff2f4e", "#8b2eff"]  # from the top, clockwise
INK, PAPER, NIGHT = "#0e1217", "#eef2f7", "#0b0e13"
C = 128  # the middle of the 256 unit box


def radius(a):
    """The outline at angle `a`: a circle with five lobes, one pointing up."""
    r = 0.47 * 0.98
    return 256 * (r * 0.9 + 0.1 * r * math.cos(5 * (a + math.pi / 2)))


def outline(n=40):
    """A closed smooth curve through `n` points of the outline."""
    turn = [2 * math.pi * i / n for i in range(n)]
    p = [(C + radius(a) * math.cos(a), C + radius(a) * math.sin(a)) for a in turn]
    d = f"M{p[0][0]:.1f} {p[0][1]:.1f}"
    for i in range(n):
        a, b, c, e = p[i - 1], p[i], p[(i + 1) % n], p[(i + 2) % n]
        d += "C" + " ".join(
            f"{v:.1f}"
            for v in (
                b[0] + (c[0] - a[0]) / 6, b[1] + (c[1] - a[1]) / 6,
                c[0] - (e[0] - b[0]) / 6, c[1] - (e[1] - b[1]) / 6, *c,
            )
        )
    return d + "Z"


SHAPE = outline()


def lights():
    """Five wedges, one per light, that a blur melts into each other."""
    out = f'<rect width="256" height="256" fill="{LIGHTS[4]}"/>'
    for i, colour in enumerate(LIGHTS):
        points = []
        for a in (-37, 0, 37):
            t = math.radians(-90 + 72 * i + a)
            points.append(f"{C + 225 * math.cos(t):.0f} {C + 225 * math.sin(t):.0f}")
        out += f'<path fill="{colour}" d="M128 128L{"L".join(points)}Z"/>'
    return out


# An eye: a circle with two of its corners left sharp, and the hole of its pupil.
EYE = (
    "M38 128A90 90 0 0 1 128 38H202Q218 38 218 54V128A90 90 0 0 1 128 218H54Q38 218 38 202Z"
    "M89 128a39 39 0 1 0 78 0a39 39 0 1 0 -78 0Z"
)


# The drop's middle and radius, how far down its way each echo is, and the gap.
DROP, DROP_R, ECHOES, GAP = (154, 102), 70, (0, 35, 61), 11


def drop(x, y, r=DROP_R):
    """A circle with its top right corner nearly sharp."""
    q = r * 0.16
    return (
        f"M{x - r:g} {y:g}A{r} {r} 0 0 1 {x:g} {y - r:g}H{x + r - q:g}Q{x + r:g} {y - r:g} {x + r:g} {y - r + q:g}"
        f"V{y:g}A{r} {r} 0 0 1 {x - r:g} {y:g}Z"
    )


def echo(near, far):
    """What shows of the drop `far` down its way behind the one at `near`: the moon
    between its own circle and the other's, which is wider by the gap."""
    (x, y), wide = DROP, DROP_R + GAP
    apart = (far - near) * math.sqrt(2)
    along = (apart**2 + wide**2 - DROP_R**2) / (2 * apart)
    across = math.sqrt(wide**2 - along**2)
    points = []
    for side in (-across, across):
        px = x - near + (side - along) / math.sqrt(2)
        py = y + near + (side + along) / math.sqrt(2)
        points.append(f"{px:.2f} {py:.2f}")
    top, foot = points
    # Its own side is more than half its circle while the points are past the middle.
    large = int(along < apart)
    return f"M{top}A{DROP_R} {DROP_R} 0 {large} 0 {foot}A{wide} {wide} 0 0 1 {top}Z"


ECHO = drop(*DROP) + "".join(echo(a, b) for a, b in zip(ECHOES, ECHOES[1:]))
# All of it with no gaps, for the ground under them: the halo stays outside.
WAY = "".join(drop(DROP[0] - d, DROP[1] + d) for d in ECHOES)


def aurora(glow=0.0, shape=SHAPE, under=""):
    """The mark's definitions and drawing. `glow` is the strength of its halo,
    `shape` the outline its lights fill, and `under` what the halo is kept out of."""
    rule = "" if shape is SHAPE else ' clip-rule="evenodd"'
    defs = (
        '<filter id="m" x="-40%" y="-40%" width="180%" height="180%"><feGaussianBlur stdDeviation="16.5"/></filter>'
        '<filter id="e" x="-10%" y="-10%" width="120%" height="120%"><feGaussianBlur stdDeviation="2.2"/></filter>'
        f'<clipPath id="a"><path{rule} d="{shape}"/></clipPath>'
    )
    halo = ""
    if glow:
        defs += '<filter id="h" x="-50%" y="-50%" width="200%" height="200%"><feGaussianBlur stdDeviation="13"/></filter>'
        halo = f'<g filter="url(#h)" opacity="{glow}"><g clip-path="url(#a)"><g filter="url(#m)">{lights()}</g></g></g>'
        halo += f'<path fill="{NIGHT}" d="{under}"/>' if under else ""
    body = (
        f'{halo}<g clip-path="url(#a)"><g filter="url(#m)">{lights()}</g>'
        f'<path d="{shape}" fill="none" stroke="#fff" stroke-opacity=".28" stroke-width="6.5" filter="url(#e)"/></g>'
    )
    return defs, body


def byld(caret, glow=0.0, box=256):
    """byld's mark in a square of `box` units. `caret` is the colour at the top of
    its line of light, and `glow` the strength of the halo."""
    k = box / 256
    small = box <= 16
    # On 16 pixels every edge is on one, and the strokes are 2 wide.
    left, right, top, foot, arm, bend = (2, 14, 2, 14, 0.5, 2.5) if small else (44, 212, 44, 212, 18, 30)
    wide, (x, y, w, h) = (2, (7, 5, 2, 6)) if small else (30, (114, 78, 28, 100))

    def ramp(name, stops, y1, y2):
        inside = "".join(f'<stop offset="{at}" stop-color="{c}"/>' for at, c in stops)
        return f'<linearGradient id="{name}" gradientUnits="userSpaceOnUse" x1="0" y1="{y1}" x2="0" y2="{y2}">{inside}</linearGradient>'

    defs = (
        ramp("p", [(0, LIGHTS[0]), (1, LIGHTS[4])], top, foot)
        + ramp("q", [(0, LIGHTS[2]), (1, LIGHTS[3])], top, foot)
        + ramp("c", [(0, caret), (1, LIGHTS[1])], y, y + h * 0.7)
    )

    def bracket(side, turn, paint):
        inner = side + turn * bend
        end = inner + turn * arm
        sweep = 0 if turn > 0 else 1
        return (
            f'<path d="M{end} {top}H{inner}A{bend} {bend} 0 0 {sweep} {side} {top + bend}V{foot - bend}'
            f'A{bend} {bend} 0 0 {sweep} {inner} {foot}H{end}" fill="none" stroke="url(#{paint})" '
            f'stroke-width="{wide}" stroke-linecap="round"/>'
        )

    body = (
        bracket(left, 1, "p")
        + bracket(right, -1, "q")
        + f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="{w / 2:g}" fill="url(#c)"/>'
    )
    if glow:
        defs += f'<filter id="g" x="-50%" y="-50%" width="200%" height="200%"><feGaussianBlur stdDeviation="{12 * k:g}"/></filter>'
        body = f'<g filter="url(#g)" opacity="{glow}">{body}</g>{body}'
    return defs, body


def svg(body, defs="", width=256, height=256, label="Byard"):
    defs = f"<defs>{defs}</defs>" if defs else ""
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {width} {height}" role="img" aria-label="{label}">'
        f"{defs}{body}</svg>\n"
    )


def scaled(body, k):
    o = C * (1 - k)
    return f'<g transform="translate({o:.2f} {o:.2f}) scale({k})">{body}</g>'


def name(x, baseline, size):
    """"Byard" in Mona Sans as one path, and the x where it ends."""
    from fontTools.pens.svgPathPen import SVGPathPen
    from fontTools.pens.transformPen import TransformPen
    from fontTools.ttLib import TTFont
    from fontTools.varLib.instancer import instantiateVariableFont

    font = instantiateVariableFont(TTFont(FONT), {"wght": 640, "wdth": 112})
    glyphs, cmap = font.getGlyphSet(), font.getBestCmap()
    k = size / font["head"].unitsPerEm
    pen = SVGPathPen(glyphs, ntos=lambda v: f"{v:.1f}".rstrip("0").rstrip("."))
    for letter in "Byard":
        glyph = glyphs[cmap[ord(letter)]]
        glyph.draw(TransformPen(pen, (k, 0, 0, -k, x, baseline)))
        x += glyph.width * k - 0.03 * size
    return pen.getCommands(), x


def main():
    def write(path, text):
        path.write_text(text)
        print(path.relative_to(ROOT))

    for ground, glow in (("light", 0.35), ("dark", 0.7)):
        defs, body = aurora(glow)
        write(BRAND / f"byard-mark-{ground}.svg", svg(scaled(body, 0.84), defs))

    defs, body = aurora()
    letters, end = name(282, 186, 196)
    for ground, ink in (("light", INK), ("dark", PAPER)):
        logo = svg(f'{body}<path fill="{ink}" d="{letters}"/>', defs, math.ceil(end + 8))
        write(BRAND / f"byard-logo-{ground}.svg", logo)
        write(GUIDE / f"src/byard-brand/byard-logo-{ground}.svg", logo)
    write(GUIDE / "theme/favicon.svg", svg(scaled(body, 1.06), defs))
    write(BRAND / "byard-mark-mono.svg", svg(f'<path fill="currentColor" d="{SHAPE}"/>'))

    tile = "M256 128C256 232.5 232.5 256 128 256S0 232.5 0 128 23.5 0 128 0 256 23.5 256 128Z"
    defs, body = aurora(0.75)
    write(BRAND / "byard-icon.svg", svg(f'<path fill="{NIGHT}" d="{tile}"/>{scaled(body, 0.74)}', defs))

    # On white the caret keeps its green: a hot end would be lost.
    hot = {"light": LIGHTS[1], "dark": "#d9ffe9"}
    for ground, glow in (("light", 0.35), ("dark", 0.6)):
        defs, body = byld(hot[ground], glow)
        write(BRAND / f"byld-mark-{ground}.svg", svg(scaled(body, 0.84), defs, label="byld"))
        defs, body = byld(hot[ground], box=16)
        file = svg(body, defs, 16, 16, "byld")
        write(BRAND / f"byld-file-{ground}.svg", file)
        write(VSCODE / f"file-{ground}.svg", file)
    defs, body = byld(hot["dark"], 0.6)
    icon = svg(f'<path fill="{NIGHT}" d="{tile}"/>{scaled(body, 0.7)}', defs, label="byld")
    write(BRAND / "byld-icon.svg", icon)
    write(VSCODE / "icon.svg", icon)

    defs, body = aurora(0.75, EYE)
    eye = f'{body}<circle cx="128" cy="128" r="16" fill="#fff"/>'
    write(BRAND / "iris-icon.svg", svg(f'<path fill="{NIGHT}" d="{tile}"/>{scaled(eye, 0.82)}', defs, label="Iris"))

    defs, body = aurora(0.75, ECHO, WAY)
    write(BRAND / "estela-icon.svg", svg(f'<path fill="{NIGHT}" d="{tile}"/>{scaled(body, 0.85)}', defs, label="Estela"))


if __name__ == "__main__":
    main()
