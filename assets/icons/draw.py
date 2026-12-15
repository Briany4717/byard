#!/usr/bin/env python3
"""Draws Byard's icons into this folder, one SVG per icon.

Each icon is written down as the centre lines of its strokes on a 24 px grid,
and this script turns every stroke into a filled outline: 1.5 px wide, square
caps and mitred corners, the line weight of a control's border. The files hold
filled paths only, because `VectorIcon` reads fills and not strokes, and they
paint with `currentColor`, so the text around an icon gives it its colour.

    python3 assets/icons/draw.py

The rules for using them are in docs/design/identity.md, under Icons.
"""
import math
from pathlib import Path

HALF = 0.75  # half the stroke width
MITRE_LIMIT = 3.0  # a sharper corner than this is bevelled


def fmt(v):
    s = f"{v:.2f}".rstrip("0").rstrip(".")
    return "0" if s == "-0" else s


def pt(p):
    return f"{fmt(p[0])} {fmt(p[1])}"


def area(pts):
    return sum(a[0] * b[1] - b[0] * a[1] for a, b in zip(pts, pts[1:] + pts[:1])) / 2


def oriented(pts, positive):
    return pts if (area(pts) > 0) == positive else pts[::-1]


def ring_path(pts):
    return "M" + " L".join(pt(p) for p in pts) + " Z"


def unit(a, b):
    dx, dy = b[0] - a[0], b[1] - a[1]
    n = math.hypot(dx, dy)
    return dx / n, dy / n


def offset_side(pts, d, closed):
    """The points of one side of a stroke, `d` to the left of the centre line."""
    n = len(pts)
    segs = list(range(n if closed else n - 1))
    lines = []
    for i in segs:
        a, b = pts[i], pts[(i + 1) % n]
        ux, uy = unit(a, b)
        nx, ny = -uy, ux
        lines.append(((a[0] + d * nx, a[1] + d * ny), (b[0] + d * nx, b[1] + d * ny), (ux, uy)))

    def join(l1, l2):
        (p, _, u), (q, _, v) = l1, l2
        cross = u[0] * v[1] - u[1] * v[0]
        if abs(cross) < 1e-9:
            return [l1[1]]
        t = ((q[0] - p[0]) * v[1] - (q[1] - p[1]) * v[0]) / cross
        m = (p[0] + t * u[0], p[1] + t * u[1])
        corner = l1[1]
        if math.hypot(m[0] - corner[0], m[1] - corner[1]) > MITRE_LIMIT * abs(d) * 2:
            return [l1[1], l2[0]]
        return [m]

    out = []
    if closed:
        for i in range(len(lines)):
            out += join(lines[i - 1], lines[i])
    else:
        out.append(lines[0][0])
        for i in range(1, len(lines)):
            out += join(lines[i - 1], lines[i])
        out.append(lines[-1][1])
    return out


def stroke(*pts, start="square", end="square"):
    """An open line through `pts`. A square end runs on by half the width; a
    flat one stops at its point, so it can meet another shape edge to edge."""
    pts = [tuple(p) for p in pts]
    if start == "square":
        ux, uy = unit(pts[0], pts[1])
        pts[0] = (pts[0][0] - ux * HALF, pts[0][1] - uy * HALF)
    if end == "square":
        ux, uy = unit(pts[-2], pts[-1])
        pts[-1] = (pts[-1][0] + ux * HALF, pts[-1][1] + uy * HALF)
    left = offset_side(pts, HALF, False)
    right = offset_side(pts, -HALF, False)
    return ring_path(oriented(left + right[::-1], True))


def outline(*pts):
    """A closed line through `pts`: a ring with a hole."""
    pts = [tuple(p) for p in pts]
    outer = offset_side(pts, HALF, True)
    inner = offset_side(pts, -HALF, True)
    if abs(area(outer)) < abs(area(inner)):
        outer, inner = inner, outer
    return ring_path(oriented(outer, True)) + " " + ring_path(oriented(inner, False))


def box(x0, y0, x1, y1):
    return outline((x0, y0), (x1, y0), (x1, y1), (x0, y1))


def solid(*pts):
    return ring_path(oriented([tuple(p) for p in pts], True))


def circle_path(cx, cy, r, positive):
    # Two half arcs. The sweep flag sets the direction, so the hole of a washer
    # runs the other way round from its outside.
    s = 1 if positive else 0
    return (f"M{fmt(cx + r)} {fmt(cy)} A{fmt(r)} {fmt(r)} 0 1 {s} {fmt(cx - r)} {fmt(cy)} "
            f"A{fmt(r)} {fmt(r)} 0 1 {s} {fmt(cx + r)} {fmt(cy)} Z")


def washer(cx, cy, r):
    return circle_path(cx, cy, r + HALF, True) + " " + circle_path(cx, cy, r - HALF, False)


def disc(cx, cy, r):
    return circle_path(cx, cy, r, True)



def arrow(start, tip, length=6.5, half=4):
    """A line with a solid head, the arrow of a dimension line. The line stops
    flat on the head's base, so the two meet without overlapping."""
    ux, uy = unit(start, tip)
    base = (tip[0] - ux * length, tip[1] - uy * length)
    head = solid((base[0] - uy * half, base[1] + ux * half), tip,
                 (base[0] + uy * half, base[1] - ux * half))
    return [stroke(start, base, end="flat"), head]


def crescent(big, small):
    """The outline of the part of circle `big` outside circle `small`, each
    given as (cx, cy, r), built from arcs so its two tips stay clean."""
    def ang(c, p):
        return math.degrees(math.atan2(p[1] - c[1], p[0] - c[0])) % 360

    def walk(c, r, p, q, toward, inside):
        """The arc of circle (c, r) from p to q that does, or does not, pass the
        direction `toward`: its sweep flag, large-arc flag and middle point."""
        a, b, t = ang(c, p), ang(c, q), ang(c, toward)
        span = (b - a) % 360
        passes = (t - a) % 360 < span
        if passes == inside:
            sweep, d = 1, span
        else:
            sweep, d = 0, 360 - span
        mid = math.radians(a + (d / 2 if sweep else -d / 2))
        return sweep, int(d > 180), (c[0] + r * math.cos(mid), c[1] + r * math.sin(mid))

    def contour(R, r, positive):
        c0, c1 = big[:2], small[:2]
        d = math.hypot(c1[0] - c0[0], c1[1] - c0[1])
        a = (R * R - r * r + d * d) / (2 * d)
        h = math.sqrt(R * R - a * a)
        ex, ey = (c1[0] - c0[0]) / d, (c1[1] - c0[1]) / d
        m = (c0[0] + a * ex, c0[1] + a * ey)
        p, q = (m[0] + h * ey, m[1] - h * ex), (m[0] - h * ey, m[1] + h * ex)
        # Round the big circle away from the small one, then back round the
        # small circle on the side that faces the big one's centre.
        s1, l1, m1 = walk(c0, R, p, q, c1, False)
        s2, l2, m2 = walk(c1, r, q, p, c0, True)
        if (area([p, m1, q, m2]) > 0) != positive:
            p, q = q, p
            s1, l1, _ = walk(c0, R, p, q, c1, False)
            s2, l2, _ = walk(c1, r, q, p, c0, True)
        return (f"M{pt(p)} A{fmt(R)} {fmt(R)} 0 {l1} {s1} {pt(q)} "
                f"A{fmt(r)} {fmt(r)} 0 {l2} {s2} {pt(p)} Z")

    return (contour(big[2] + HALF, small[2] - HALF, True) + " "
            + contour(big[2] - HALF, small[2] + HALF, False))


def gear():
    pts = []
    teeth = 8
    for i in range(teeth):
        a = 360 / teeth * i - 90
        for da, r in ((-14, 6.25), (-9, 8.75), (9, 8.75), (14, 6.25)):
            t = math.radians(a + da)
            pts.append((12 + r * math.cos(t), 12 + r * math.sin(t)))
    return pts


def sun():
    parts = [washer(12, 12, 3.75)]
    for i in range(8):
        t = math.radians(45 * i)
        c, s = math.cos(t), math.sin(t)
        parts.append(stroke((12 + 6.75 * c, 12 + 6.75 * s), (12 + 8.25 * c, 12 + 8.25 * s)))
    return parts




def sliders():
    parts = []
    for y, k in ((6.75, 8.5), (12, 15.5), (17.25, 11)):
        parts.append(stroke((3.75, y), (k - 3.5, y)))
        parts.append(box(k - 1.75, y - 1.75, k + 1.75, y + 1.75))
        parts.append(stroke((k + 3.5, y), (20.25, y)))
    return parts


def chip():
    parts = [box(7.75, 7.75, 16.25, 16.25), box(10.75, 10.75, 13.25, 13.25)]
    for v in (10, 14):
        parts += [stroke((v, 3.75), (v, 5.25)), stroke((v, 18.75), (v, 20.25)),
                  stroke((3.75, v), (5.25, v)), stroke((18.75, v), (20.25, v))]
    return parts


ICONS = {
    # Arrows: links, downloads and places outside the site.
    "arrow-right": arrow((3.75, 12), (20.25, 12)),
    "arrow-up-right": arrow((5.5, 18.5), (18.5, 5.5), length=6, half=3.5),
    "download": arrow((12, 3), (12, 15.25), length=6) + [
        stroke((4.75, 16.75), (4.75, 20.25), (19.25, 20.25), (19.25, 16.75))],
    "copy": [box(4.75, 8.75, 15.25, 19.25),
             stroke((8.75, 6.75), (8.75, 4.75), (19.25, 4.75), (19.25, 15.25), (17.25, 15.25))],
    "check": [stroke((5, 12.5), (9.75, 17.25), (19, 8))],

    # Things in the project.
    "book": [outline((3.75, 4.75), (10.25, 4.75), (12, 6.5), (13.75, 4.75), (20.25, 4.75),
                     (20.25, 18.25), (13.75, 18.25), (12, 20), (10.25, 18.25), (3.75, 18.25)),
             stroke((12, 8.5), (12, 17))],
    "steps": [outline((4.75, 19.25), (4.75, 14.75), (9.5, 14.75), (9.5, 10), (14.25, 10),
                      (14.25, 4.75), (19.25, 4.75), (19.25, 19.25))],
    "grid": [box(4.75, 4.75, 10.25, 10.25), box(13.75, 4.75, 19.25, 10.25),
             box(4.75, 13.75, 10.25, 19.25), box(13.75, 13.75, 19.25, 19.25)],
    "terminal": [box(3.75, 4.75, 20.25, 19.25), stroke((7.5, 9.5), (10.5, 12.5), (7.5, 15.5)),
                 stroke((12.5, 15.5), (16.5, 15.5))],
    "window": [box(3.75, 4.75, 20.25, 19.25), stroke((4.5, 8.75), (19.5, 8.75), start="flat", end="flat"),
               disc(6.5, 6.75, 0.75), disc(9, 6.75, 0.75)],
    "editor": [box(3.75, 4.75, 20.25, 19.25), stroke((4.5, 8.75), (19.5, 8.75), start="flat", end="flat"),
               stroke((10, 11.5), (7.75, 13.75), (10, 16)),
               stroke((14, 11.5), (16.25, 13.75), (14, 16))],
    "chip": chip(),
    "checked": [box(4.75, 4.75, 19.25, 19.25), stroke((8.5, 12.25), (11, 14.75), (15.75, 10))],
    "sliders": sliders(),
    "package": [box(3.75, 3.75, 20.25, 7.25), box(5.25, 9.75, 18.75, 20.25),
                stroke((10, 13.25), (14, 13.25))],
    "gear": [outline(*gear()), washer(12, 12, 2.5)],
    "tag": [outline((4.5, 12), (9.25, 6.75), (19.25, 6.75), (19.25, 17.25), (9.25, 17.25)),
            washer(10, 12, 1.5)],
    "document": [box(5.75, 3.75, 18.25, 20.25),
                 stroke((9, 8), (13, 8)), stroke((9, 12), (15, 12)), stroke((9, 16), (15, 16))],
    "flag": [stroke((5.75, 3.75), (5.75, 20.25)),
             outline((8.75, 4.75), (18.75, 4.75), (16, 8.75), (18.75, 12.75), (8.75, 12.75))],
    "pen": [outline((15, 4.25), (19.75, 9), (9, 19.75), (4.25, 19.75), (4.25, 15)),
            stroke((12.78, 7.53), (16.47, 11.22), start="flat", end="flat")],
    "crop": [stroke((4.75, 8.5), (4.75, 4.75), (8.5, 4.75)), stroke((15.5, 4.75), (19.25, 4.75), (19.25, 8.5)),
             stroke((19.25, 15.5), (19.25, 19.25), (15.5, 19.25)), stroke((8.5, 19.25), (4.75, 19.25), (4.75, 15.5))],

    # The theme switch.
    "sun": sun(),
    "moon": [crescent((12, 12, 7.5), (16, 8.5, 6))],
    "auto": [washer(12, 12, 7.5), "M12 6.75 A5.25 5.25 0 0 0 12 17.25 Z"],
}


def svg(parts):
    d = " ".join(parts)
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="24" height="24">'
            f'<path fill="currentColor" d="{d}"/></svg>\n')


def main():
    here = Path(__file__).resolve().parent
    for name, parts in ICONS.items():
        (here / f"{name}.svg").write_text(svg(parts))
    print(f"drew {len(ICONS)} icons")


if __name__ == "__main__":
    main()
