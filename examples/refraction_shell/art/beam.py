#!/usr/bin/env python3
"""Draws the light that leaves the sun of the launcher, which widens and fades.

    python3 beam.py <folder>

It writes three PNG of 600 by 240: `beam` and `beam-day` of the five lights, over a dark sky
and over a light one, and `beam-white`. They are pictures because their ramp goes two ways.
"""
import struct
import sys
import zlib
from pathlib import Path

WIDE, HIGH = 600, 240
LIGHTS = ("2e9bff", "0a84ff", "00e36f", "ffb800", "ff2f4e", "8b2eff", "8b2eff")
DAY = ("7cc4ff", "5ab4ff", "5fe3a1", "ffd36b", "ff8492", "b98bff", "b98bff")
ACROSS = (0, 0.14, 0.32, 0.5, 0.68, 0.86, 1)
SOLID = (0, 1, 1, 1, 1, 1, 0)
# Each one: its colours, where they are across it, how solid each is, and half of how wide it
# starts and ends.
BEAMS = {
    "beam": (LIGHTS, ACROSS, SOLID, 30, 92),
    "beam-day": (DAY, ACROSS, SOLID, 30, 92),
    "beam-white": (
        ("ffffff", "eaf2ff", "ffffff", "eaf2ff", "ffffff"),
        (0, 0.3, 0.5, 0.7, 1),
        (0, 0.55, 0.95, 0.55, 0),
        26,
        80,
    ),
}


def pixel(beam, x, y):
    colours, across, solid, start, end = beam
    along = (x + 0.5) / WIDE
    at = ((y + 0.5 - HIGH / 2) / (start + (end - start) * along) + 1) / 2
    if not 0 <= at <= 1:
        return bytes(4)
    i = max(k for k in range(len(across) - 1) if across[k] <= at)
    far = (at - across[i]) / (across[i + 1] - across[i])
    left = min(1, (1 - along) / 0.45)
    fade = left * left * (3 - 2 * left)
    rgb = (
        round(a + (b - a) * far)
        for a, b in zip(bytes.fromhex(colours[i]), bytes.fromhex(colours[i + 1]))
    )
    return bytes((*rgb, round(255 * fade * (solid[i] + (solid[i + 1] - solid[i]) * far))))


def png(beam):
    rows = b"".join(
        b"\0" + b"".join(pixel(beam, x, y) for x in range(WIDE)) for y in range(HIGH)
    )

    def chunk(kind, data):
        return (
            struct.pack(">I", len(data)) + kind + data
            + struct.pack(">I", zlib.crc32(kind + data))
        )

    head = struct.pack(">IIBBBBB", WIDE, HIGH, 8, 6, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", head)
        + chunk(b"IDAT", zlib.compress(rows, 9)) + chunk(b"IEND", b"")
    )


if __name__ == "__main__":
    to = Path(sys.argv[1] if len(sys.argv) > 1 else ".")
    for name, beam in BEAMS.items():
        (to / f"{name}.png").write_bytes(png(beam))
