#!/usr/bin/env python3
"""Draws Glowjar's icons into this folder, one SVG per icon.

The pen is Byard's own (assets/icons/draw.py at the root of the repository):
centre lines on a 24 px grid turned into filled outlines 1.5 px wide, painted
with `currentColor`. Glowjar draws them at 16 px, where a stroke is one pixel,
the line weight of the JetBrains New UI icons the window is laid out after.

    python3 crates/glowjar/assets/icons/draw.py
"""
import importlib.util
import math
from pathlib import Path

HERE = Path(__file__).resolve().parent
_spec = importlib.util.spec_from_file_location(
    "byard_icons", HERE.parents[3] / "assets" / "icons" / "draw.py")
pen = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(pen)

stroke, outline, box, solid, washer, disc, arrow, svg = (
    pen.stroke, pen.outline, pen.box, pen.solid, pen.washer, pen.disc, pen.arrow, pen.svg)


def chevron(dx, dy, cx=12, cy=12, size=4):
    """A chevron pointing along (dx, dy)."""
    if dx:
        return stroke((cx - dx * size / 2, cy - size), (cx + dx * size / 2, cy),
                      (cx - dx * size / 2, cy + size))
    return stroke((cx - size, cy - dy * size / 2), (cx, cy + dy * size / 2),
                  (cx + size, cy - dy * size / 2))


def page():
    """A page with its corner folded."""
    return outline((5.75, 3.75), (14, 3.75), (18.25, 8), (18.25, 20.25), (5.75, 20.25))


def folder():
    return outline((3.75, 5.75), (9.5, 5.75), (11.5, 7.75), (20.25, 7.75),
                   (20.25, 18.25), (3.75, 18.25))


def bell():
    """A bell: straight sides under a round crown, a flared rim, a clapper."""
    crown = [(17.5 - 5.5 * (1 - math.cos(math.radians(a))), 10.5 - 5.5 * math.sin(math.radians(a)))
             for a in range(0, 181, 20)]
    body = [(6.5, 15), (4.75, 17.25), (19.25, 17.25), (17.5, 15)] + crown
    return [outline(*body), stroke((10, 20.25), (14, 20.25))]


def bug():
    body = [(12 + 4.25 * math.cos(math.radians(a)), 13.5 + 5.75 * math.sin(math.radians(a)))
            for a in range(0, 360, 20)]
    return [outline(*body),
            stroke((12, 8.25), (12, 19.25), start="flat", end="flat"),
            stroke((7.75, 12), (4.25, 10.5)), stroke((16.25, 12), (19.75, 10.5)),
            stroke((7.75, 15.5), (4.25, 17)), stroke((16.25, 15.5), (19.75, 17)),
            stroke((9.75, 7.75), (8.25, 4.75)), stroke((14.25, 7.75), (15.75, 4.75))]


ICONS = {
    "menu": [stroke((4, 6.25), (20, 6.25)), stroke((4, 12), (20, 12)), stroke((4, 17.75), (20, 17.75))],
    "back": arrow((19.5, 12), (4.5, 12), length=5.5, half=4),
    "forward": arrow((4.5, 12), (19.5, 12), length=5.5, half=4),
    "chevron-down": [chevron(0, 1)],
    "chevron-right": [chevron(1, 0)],
    "chevron-up": [chevron(0, -1)],
    "branch": [washer(7, 5.75, 2), washer(7, 18.25, 2), washer(17, 8.25, 2),
               stroke((7, 8.5), (7, 15.5), start="flat", end="flat"),
               stroke((17, 11), (17, 12.5), (9.25, 16.5), start="flat", end="flat")],
    "play": [outline((7.25, 4.75), (19, 12), (7.25, 19.25))],
    "run": [solid((6.5, 3.75), (20, 12), (6.5, 20.25))],
    "bug": bug(),
    "stop": [box(5.75, 5.75, 18.25, 18.25)],
    "more": [disc(5.5, 12, 1.6), disc(12, 12, 1.6), disc(18.5, 12, 1.6)],
    "more-v": [disc(12, 5.5, 1.6), disc(12, 12, 1.6), disc(12, 18.5, 1.6)],
    "search": [washer(10.5, 10.5, 6), stroke((15, 15), (20, 20))],
    # A frame-time trace: flat, a spike, flat again.
    "pulse": [stroke((3.5, 13), (8, 13), (10.5, 6), (13.5, 19), (16, 13), (20.5, 13))],
    "gear": [outline(*pen.gear()), washer(12, 12, 2.5)],
    "bell": bell(),
    "folder": [folder()],
    "file": [page()],
    "file-byd": [page(), solid((12, 10), (15, 13.5), (12, 17), (9, 13.5))],
    "file-toml": [page(), stroke((9, 11), (15, 11)), stroke((9, 14.5), (15, 14.5)),
                  stroke((9, 18), (12.5, 18))],
    "file-rust": [page(), washer(12, 14, 3)],
    "file-image": [page(), solid((7.5, 18.25), (10.5, 13.5), (12.75, 16.25), (14.25, 14.75),
                                 (16.5, 18.25)), disc(14.5, 10.75, 1.25)],
    "file-font": [page(), stroke((8.75, 10.5), (15.25, 10.5)),
                  stroke((12, 10.5), (12, 17.75), start="flat")],
    "file-text": [page(), stroke((9, 11), (15, 11)), stroke((9, 14.5), (15, 14.5))],
    "view": [box(3.75, 4.75, 20.25, 19.25), stroke((4.5, 9.25), (19.5, 9.25), start="flat", end="flat"),
             box(7.25, 12.25, 12.75, 16.25)],
    "element": [box(5.75, 5.75, 18.25, 18.25), disc(12, 12, 2)],
    "state": [washer(12, 12, 6.5), disc(12, 12, 2.25)],
    "when": [stroke((12, 3.75), (12, 9.5), start="square", end="flat"),
             stroke((12, 9.5), (6.5, 15), (6.5, 20.25)), stroke((12, 9.5), (17.5, 15), (17.5, 20.25))],
    "for": [stroke((8, 17.25), (4.75, 17.25), (4.75, 6.75), (16, 6.75), start="flat", end="flat"),
            solid((15.5, 3.5), (19.75, 6.75), (15.5, 10)),
            stroke((16, 6.75), (19.25, 6.75), (19.25, 17.25), (8, 17.25), start="flat", end="flat"),
            solid((8.5, 14), (4.25, 17.25), (8.5, 20.5))],
    "match": [stroke((4.75, 12), (10, 12)), stroke((10, 5.75), (10, 18.25), start="flat", end="flat"),
              stroke((10, 5.75), (19.25, 5.75)), stroke((10, 12), (19.25, 12)), stroke((10, 18.25), (19.25, 18.25))],
    "project": [folder()],
    "structure": [box(3.75, 3.75, 9.75, 8.75), box(13.25, 10, 20.25, 14), box(13.25, 16.5, 20.25, 20.5),
                  stroke((6.75, 9.5), (6.75, 18.5), (12.5, 18.5), start="flat", end="flat"),
                  stroke((6.75, 12), (12.5, 12), start="flat", end="flat")],
    "live": [box(6.75, 2.75, 17.25, 21.25), stroke((10.5, 18.25), (13.5, 18.25))],
    "problems": [washer(12, 12, 8.25), stroke((12, 7.25), (12, 13)), disc(12, 16.5, 1.1)],
    "close": [stroke((7, 7), (17, 17)), stroke((17, 7), (7, 17))],
    "minimize": [stroke((6, 12), (18, 12))],
    "code": [stroke((4.5, 6.75), (19.5, 6.75)), stroke((4.5, 12), (19.5, 12)),
             stroke((4.5, 17.25), (14, 17.25))],
    "split": [box(3.75, 4.75, 20.25, 19.25), stroke((12, 5.5), (12, 18.5), start="flat", end="flat"),
              stroke((6.5, 9), (9.5, 9)), stroke((6.5, 12), (9.5, 12)), stroke((6.5, 15), (9.5, 15))],
    "design": [box(3.75, 4.75, 20.25, 19.25), solid((6, 17), (10, 11.5), (13, 15), (15, 13), (18, 17)),
               disc(15.5, 8.5, 1.5)],
    "zoom-in": [washer(10.5, 10.5, 6), stroke((15, 15), (20, 20)),
                stroke((7.5, 10.5), (13.5, 10.5)), stroke((10.5, 7.5), (10.5, 13.5))],
    "zoom-out": [washer(10.5, 10.5, 6), stroke((15, 15), (20, 20)), stroke((7.5, 10.5), (13.5, 10.5))],
    "fit": [stroke((4.75, 9), (4.75, 4.75), (9, 4.75)), stroke((15, 4.75), (19.25, 4.75), (19.25, 9)),
            stroke((19.25, 15), (19.25, 19.25), (15, 19.25)), stroke((9, 19.25), (4.75, 19.25), (4.75, 15))],
    "device": [box(6.75, 2.75, 17.25, 21.25), stroke((7.5, 6), (16.5, 6), start="flat", end="flat"),
               stroke((7.5, 17.5), (16.5, 17.5), start="flat", end="flat")],
    "plus": [stroke((12, 5), (12, 19)), stroke((5, 12), (19, 12))],
    "refresh": [stroke(*[(12 + 7 * math.cos(math.radians(a)), 12 + 7 * math.sin(math.radians(a)))
                         for a in range(-60, 211, 15)], end="flat"),
                solid((19.6, 4.9), (19.6, 10.4), (14.1, 10.4))],
    "lock": [box(5.75, 10.75, 18.25, 20.25),
             stroke(*([(8.5, 10.75)] + [(12 - 3.5 * math.cos(math.radians(a)), 7.5 - 3.5 * math.sin(math.radians(a)))
                                       for a in range(0, 181, 15)] + [(15.5, 10.75)]), start="flat", end="flat")],
    "check": [stroke((5, 12.5), (9.75, 17.25), (19, 8))],
    "pick": [washer(12, 12, 5.5), stroke((12, 2.75), (12, 6.5)), stroke((12, 17.5), (12, 21.25)),
             stroke((2.75, 12), (6.5, 12)), stroke((17.5, 12), (21.25, 12))],
    "plug": [stroke((9, 3.75), (9, 8)), stroke((15, 3.75), (15, 8)),
             outline((6.25, 8), (17.75, 8), (17.75, 12), (12, 16.5), (6.25, 12)),
             stroke((12, 16.5), (12, 20.25), start="flat")],
    "collapse": [chevron(0, 1, cy=7.5), chevron(0, -1, cy=16.5)],
    "expand": [chevron(0, -1, cy=8.5), chevron(0, 1, cy=15.5)],
    "info": [washer(12, 12, 8.25), stroke((12, 11), (12, 16.75)), disc(12, 7.5, 1.1)],
    "warning": [outline((12, 3.75), (20.75, 19.25), (3.25, 19.25)), stroke((12, 9.5), (12, 13.75)),
                disc(12, 16.5, 1.05)],
    "open": [stroke((10, 4.75), (4.75, 4.75), (4.75, 19.25), (19.25, 19.25), (19.25, 14))] +
            arrow((10.5, 13.5), (19.25, 4.75), length=5.5, half=3.5),
    # The design canvas.
    "pin": [outline((9, 3.75), (15, 3.75), (14.25, 10), (17.25, 13.5), (6.75, 13.5), (9.75, 10)),
            stroke((12, 13.5), (12, 20.75), start="flat")],
    "matrix": [box(3.75, 3.75, 10.75, 10.75), box(13.25, 3.75, 20.25, 10.75),
               box(3.75, 13.25, 10.75, 20.25), box(13.25, 13.25, 20.25, 20.25)],
    "undo": [stroke((5.5, 9.5), (14.5, 9.5), (17.5, 10.5), (19.25, 13.5), (17.5, 16.5), (14.5, 17.5),
                    (9, 17.5), end="flat"),
             solid((4, 9.5), (9, 5.25), (9, 13.75))],
    "redo": [stroke((18.5, 9.5), (9.5, 9.5), (6.5, 10.5), (4.75, 13.5), (6.5, 16.5), (9.5, 17.5),
                    (15, 17.5), end="flat"),
             solid((20, 9.5), (15, 5.25), (15, 13.75))],
    "copy": [box(8.75, 8.75, 20.25, 20.25), stroke((15.25, 5.5), (15.25, 3.75), (3.75, 3.75), (3.75, 15.25),
                                                  (5.5, 15.25), start="flat", end="flat")],
    "paste": [box(5.75, 5.75, 18.25, 20.25), box(9.25, 3.75, 14.75, 7.25)],
    "delete": [stroke((4.75, 6.25), (19.25, 6.25)), stroke((9.75, 6), (9.75, 3.75), (14.25, 3.75), (14.25, 6),
                                                         start="flat", end="flat"),
               outline((6.75, 6.25), (17.25, 6.25), (16.25, 20.25), (7.75, 20.25)),
               stroke((10.5, 10), (10.5, 16.5)), stroke((13.5, 10), (13.5, 16.5))],
    "duplicate": [box(3.75, 3.75, 15.25, 15.25), box(8.75, 8.75, 20.25, 20.25)],
    "wrap": [stroke((7.5, 3.75), (3.75, 3.75), (3.75, 20.25), (7.5, 20.25), start="flat", end="flat"),
             stroke((16.5, 3.75), (20.25, 3.75), (20.25, 20.25), (16.5, 20.25), start="flat", end="flat"),
             box(8.25, 8.75, 15.75, 15.25)],
    "unwrap": [stroke((7.5, 3.75), (3.75, 3.75), (3.75, 20.25), (7.5, 20.25), start="flat", end="flat"),
               stroke((16.5, 3.75), (20.25, 3.75), (20.25, 20.25), (16.5, 20.25), start="flat", end="flat"),
               stroke((9, 9), (15, 15)), stroke((15, 9), (9, 15))],
    "extract": [box(3.75, 3.75, 13.25, 13.25)] + arrow((11, 11), (20, 20), length=5, half=3.5),
    "palette": [box(3.75, 3.75, 10.75, 10.75), washer(17, 7.25, 3.5),
                outline((3.75, 20.25), (7.25, 13.5), (10.75, 20.25)), box(13.25, 13.25, 20.25, 20.25)],
    "edit": [outline((15.5, 4.25), (19.75, 8.5), (9, 19.25), (4.25, 19.75), (4.75, 15))],
    # A horseshoe magnet: what snapping is in most design tools.
    "magnet": [stroke(*([(5.75, 4.75)] + [(12 - 6.25 * math.cos(math.radians(a)), 13 + 6.25 * math.sin(math.radians(a)))
                                         for a in range(0, 181, 20)] + [(18.25, 4.75)]),
                      start="flat", end="flat"),
               stroke((5, 8.25), (8.5, 8.25), start="flat", end="flat"),
               stroke((15.5, 8.25), (19, 8.25), start="flat", end="flat")],
    "arrow-up": arrow((12, 19.5), (12, 4.5), length=5, half=4.5),
    # Each side of a box set on its own.
    "sides": [stroke((8, 3.75), (16, 3.75)), stroke((8, 20.25), (16, 20.25)),
              stroke((3.75, 8), (3.75, 16)), stroke((20.25, 8), (20.25, 16)),
              box(8.75, 8.75, 15.25, 15.25)],
    # Glowjar and the editor in step: two rings of a chain.
    "link": [washer(8.75, 12, 4.75), washer(15.25, 12, 4.75)],
    # Recent Locations: a clock.
    "clock": [washer(12, 12, 8.25), stroke((12, 7.5), (12, 12), (15.25, 14.25))],
}


def main():
    for name, parts in ICONS.items():
        (HERE / f"{name}.svg").write_text(svg(parts))
    print(f"drew {len(ICONS)} icons")


if __name__ == "__main__":
    main()
