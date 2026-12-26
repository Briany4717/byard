"""Unit tests for the pure-stdlib Byard Python SDK (RFC-0080 §14)."""

from __future__ import annotations

import asyncio
import enum
import io
import json
import math
import unittest
from typing import Any

import byard
from byard.server import _WireServer


@byard.record
class Item:
    sku: str
    name: str
    qty: int
    note: str | None


class Color(enum.Enum):
    Red = "red"
    Blue = "blue"


class Missing(byard.Error):
    """there is no part `{sku}`"""

    sku: str


class Short(byard.Error):
    """only {left} left"""

    left: int


@byard.controller(needs=["files"])
class Stock:
    @byard.read(errors=[Missing, Short])
    async def list(self, query: str) -> list[Item]:
        return [Item(sku="A-1", name=query, qty=3, note=None)]

    @byard.complete(errors=[Missing, Short])
    async def take(self, sku: str, count: byard.U32) -> int:
        if sku == "missing":
            raise Missing(sku=sku)
        return count

    @byard.state
    async def low_stock(self) -> Any:
        for n in (3, 2, 1):
            yield n

    @byard.method
    def explode(self) -> str:
        raise RuntimeError("boom")

    @byard.method
    def echo(self, value: Any) -> Any:
        return value

    @byard.method
    def map_colors(self, m: dict[byard.U8, byard.U16]) -> dict[byard.U8, byard.U16]:
        return m

    @byard.method
    def pick_color(self, c: Color) -> Color:
        return c


class DescriptorAndCodecTests(unittest.TestCase):
    def test_descriptor_shape(self) -> None:
        desc = byard.build_descriptor(Stock)
        self.assertEqual(desc["format"], [1, 0])
        self.assertEqual(desc["name"], "Stock")
        self.assertEqual(desc["version"], 1)
        self.assertEqual(desc["needs"], ["files"])
        self.assertIn("Item", desc["types"])
        self.assertEqual(
            desc["types"]["Item"],
            {
                "record": {
                    "sku": "Str",
                    "name": "Str",
                    "qty": "Int",
                    "note": "Str?",
                }
            },
        )
        self.assertEqual(desc["methods"]["take"]["mode"], "complete")
        self.assertEqual(
            desc["methods"]["take"]["params"][1],
            {"name": "count", "type": "Int", "min": 0, "max": 4294967295},
        )
        self.assertEqual(desc["methods"]["list"]["mode"], "read")
        self.assertEqual(desc["methods"]["lowStock"]["mode"], "state")
        self.assertIn("each", desc["methods"]["lowStock"])
        self.assertEqual(
            desc["methods"]["mapColors"]["params"][0]["ranges"],
            [[0, 255], [0, 65535]],
        )

    def test_codec_roundtrips(self) -> None:
        big = (1 << 53) + 1
        self.assertEqual(byard.encode_value(big, int), str(big))
        self.assertEqual(byard.decode_value(str(big), int), big)

        nan_enc = byard.encode_value(float("nan"), float)
        self.assertEqual(nan_enc, "NaN")
        self.assertTrue(math.isnan(byard.decode_value(nan_enc, float)))
        self.assertEqual(byard.encode_value(float("inf"), float), "Infinity")
        self.assertEqual(byard.encode_value(float("-inf"), float), "-Infinity")

        neg_zero = byard.decode_value(byard.encode_value(-0.0, float), float)
        self.assertEqual(math.copysign(1.0, neg_zero), -1.0)

        with self.assertRaises(ValueError):
            byard.decode_value(300, byard.U8)
        with self.assertRaises(ValueError):
            byard.decode_value(-1, byard.U32)
        with self.assertRaises(ValueError):
            byard.decode_value(True, int)

        item = Item(sku="S", name="Screw", qty=5, note=None)
        raw = byard.encode_value(item, Item)
        self.assertEqual(byard.decode_value(raw, Item), item)

        self.assertEqual(byard.encode_value(Color.Red, Color), "Red")
        self.assertEqual(byard.decode_value("Red", Color), Color.Red)


class ServerProtocolTests(unittest.TestCase):
    def _run_session(self, lines: list[dict[str, Any]]) -> list[dict[str, Any]]:
        class _SlowInput:
            def __init__(self, items: list[dict[str, Any]]) -> None:
                self._items = [json.dumps(x) + "\n" for x in items]
                self._idx = 0

            def readline(self) -> str:
                if self._idx >= len(self._items):
                    return ""
                line = self._items[self._idx]
                self._idx += 1
                return line

            def __iter__(self) -> "_SlowInput":
                return self

            def __next__(self) -> str:
                import time

                line = self.readline()
                if not line:
                    raise StopIteration
                if '"t": "bye"' in line:
                    time.sleep(0.05)
                return line

        inp = _SlowInput(lines)
        out = io.StringIO()
        server = _WireServer(Stock(), inp, out)
        asyncio.run(server.run())
        return [json.loads(line) for line in out.getvalue().splitlines() if line]

    def test_hello_call_error_unknown_and_bye(self) -> None:
        replies = self._run_session(
            [
                {
                    "t": "hello",
                    "protocol": [1, 0],
                    "byard": "0.2.0",
                    "controller": "Stock",
                    "digest": "0" * 32,
                },
                {"t": "start", "id": 1, "method": "take", "args": ["A-1", 4]},
                {"t": "start", "id": 2, "method": "take", "args": ["missing", 1]},
                {"t": "start", "id": 3, "method": "explode", "args": []},
                {"t": "futurePing", "v": 1},
                {"t": "bye"},
            ]
        )
        self.assertEqual(replies[0]["t"], "hello")
        self.assertEqual(replies[0]["descriptor"]["name"], "Stock")
        by_id = {r["id"]: r for r in replies if "id" in r}
        self.assertEqual(by_id[1], {"t": "ok", "id": 1, "value": 4})
        self.assertEqual(by_id[2]["t"], "err")
        self.assertEqual(by_id[2]["error"]["kind"], "Missing")
        self.assertEqual(by_id[2]["error"]["message"], "there is no part `missing`")
        self.assertEqual(by_id[3]["t"], "err")
        self.assertEqual(by_id[3]["error"]["kind"], "panicked")
        self.assertIn({"t": "unknown", "of": "futurePing"}, replies)


if __name__ == "__main__":
    unittest.main()
