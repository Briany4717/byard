#!/usr/bin/env python3
"""Draws Byard's mark, logos, icons and favicon from one description.

    python3 assets/brand/draw.py

Aurora is a five-lobed shape with a light in each lobe. The outline is the same
curve `site/aurora.js` moves, so the still files and the live mark match. The
colours are the mark's own and are the same on light and dark grounds.

The name is set in Mona Sans (weight 640, width 112) and written as outlines,
which needs `fonttools` and `brotli`. The PNG files are drawn from the SVG by a
browser: open `byard-icon.svg` at 512 px and `favicon.svg` at 64 px.
"""
import math
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BRAND = ROOT / "assets/brand"
GUIDE = ROOT / "docs/guide"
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


def aurora(glow=0.0):
    """The mark's definitions and drawing. `glow` is the strength of its halo."""
    defs = (
        '<filter id="m" x="-40%" y="-40%" width="180%" height="180%"><feGaussianBlur stdDeviation="16.5"/></filter>'
        '<filter id="e" x="-10%" y="-10%" width="120%" height="120%"><feGaussianBlur stdDeviation="2.2"/></filter>'
        f'<clipPath id="a"><path d="{SHAPE}"/></clipPath>'
    )
    halo = ""
    if glow:
        defs += '<filter id="h" x="-50%" y="-50%" width="200%" height="200%"><feGaussianBlur stdDeviation="13"/></filter>'
        halo = f'<g filter="url(#h)" opacity="{glow}"><g clip-path="url(#a)"><g filter="url(#m)">{lights()}</g></g></g>'
    body = (
        f'{halo}<g clip-path="url(#a)"><g filter="url(#m)">{lights()}</g>'
        f'<path d="{SHAPE}" fill="none" stroke="#fff" stroke-opacity=".28" stroke-width="6.5" filter="url(#e)"/></g>'
    )
    return defs, body


def svg(body, defs="", width=256):
    defs = f"<defs>{defs}</defs>" if defs else ""
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {width} 256" role="img" aria-label="Byard">'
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


if __name__ == "__main__":
    main()
