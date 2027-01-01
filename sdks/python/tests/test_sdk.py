"""Unit tests for the pure-stdlib Byard Python SDK (RFC-0080 §14)."""

from __future__ import annotations

import asyncio
import enum
import io
import json
import math
import time
import threading
import unittest
from typing import Any

import byard
from byard.server import _WireServer, _StreamState, _read_message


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

    @byard.method
    def slow_sync(self, seconds: float) -> str:
        time.sleep(seconds)
        return "done"

    @byard.method
    def fast_sync(self) -> str:
        return "fast"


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

        class Number(enum.IntEnum):
            One = 1

        class Label(str, enum.Enum):
            Green = "green"

        self.assertEqual(byard.encode_value(Number.One), "One")
        self.assertEqual(byard.encode_value(Label.Green), "Green")
        self.assertEqual(byard.encode_value(Color.Red, Color), "Red")
        self.assertEqual(byard.decode_value("Red", Color), Color.Red)


class ServerProtocolTests(unittest.TestCase):
    def _run_session(self, lines: list[dict[str, Any]]) -> list[dict[str, Any]]:
        class _SlowInput:
            def __init__(self, items: list[dict[str, Any]]) -> None:
                self._items = [json.dumps(x) + "\n" for x in items]
                self._idx = 0

            def readline(self, limit: int) -> str:
                if self._idx >= len(self._items):
                    return ""
                line = self._items[self._idx]
                self._idx += 1
                return line[:limit]

        inp = _SlowInput(lines)
        out = io.StringIO()
        server = _WireServer(Stock(), inp, out)
        asyncio.run(server.run())
        return [json.loads(line) for line in out.getvalue().splitlines() if line]

    def test_rejects_malformed_hello_and_frames(self) -> None:
        for version in ([1, -1], [True, 0], [1, "bad"], [2, 0], [1, 65536]):
            self.assertEqual(self._run_session([{"t": "hello", "protocol": version}]), [])
        for line in ('{"t":"hello","t":"hello"}\n', '{}', '{"n":NaN}\n'):
            self.assertIsNone(_read_message(io.StringIO(line)))
        self.assertEqual(_read_message(io.StringIO('{}\r\n')), {})

    def test_state_keeps_only_the_latest_item_but_plain_streams_keep_all(self) -> None:
        async def check(coalescing: bool) -> list[int]:
            output = io.StringIO()
            server = _WireServer(Stock(), io.StringIO(), output)
            state = _StreamState(1, coalescing)
            task = asyncio.create_task(server._run_stream(7, server.methods["lowStock"], [], state))
            for _ in range(4):
                await asyncio.sleep(0)
            self.assertEqual(len(output.getvalue().splitlines()), 1)
            state.add_credit(2, server.send)
            await asyncio.wait_for(task, 1)
            messages = [json.loads(line) for line in output.getvalue().splitlines()]
            self.assertEqual(messages[-1], {"t": "done", "id": 7})
            return [message["value"] for message in messages[:-1]]

        self.assertEqual(asyncio.run(check(True)), [3, 1])
        self.assertEqual(asyncio.run(check(False)), [3, 2, 1])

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

    def test_cancelling_response_task_does_not_release_sync_write_lock(self) -> None:
        async def check() -> None:
            started = threading.Event()
            release = threading.Event()
            order: list[str] = []

            @byard.controller
            class Writer:
                @byard.complete
                def write(self, value: int) -> int:
                    order.append(f"start {value}")
                    if value == 0:
                        started.set()
                        release.wait(3)
                    order.append(f"end {value}")
                    return value

            output = io.StringIO()
            server = _WireServer(Writer(), io.StringIO(), output)
            first = asyncio.create_task(server._run_call(1, server.methods["write"], [0]))
            try:
                for _ in range(200):
                    if started.is_set():
                        break
                    await asyncio.sleep(0.01)
                self.assertTrue(started.is_set())
                second = asyncio.create_task(server._run_call(2, server.methods["write"], [1]))
                first.cancel()
                await first
                await asyncio.sleep(0.05)
                self.assertEqual(order, ["start 0"])
                release.set()
                await asyncio.wait_for(second, 2)
                self.assertEqual(order, ["start 0", "end 0", "start 1", "end 1"])
                self.assertEqual(json.loads(output.getvalue()), {"t": "ok", "id": 2, "value": 1})
            finally:
                release.set()
                server.input_pool.close()
                server.handler_pool.close()

        asyncio.run(check())

    def test_sync_methods_do_not_block_event_loop(self) -> None:
        async def check() -> tuple[list[str], float]:
            order: list[str] = []

            class _RecordingOut:
                def write(self, data: str) -> int:
                    for line in data.splitlines():
                        if not line:
                            continue
                        msg = json.loads(line)
                        if msg.get("t") == "ok":
                            order.append(str(msg["value"]))
                    return len(data)

                def flush(self) -> None:
                    pass

            server = _WireServer(Stock(), io.StringIO(), _RecordingOut())
            slow = asyncio.create_task(
                server._run_call(1, server.methods["slowSync"], [0.35])
            )
            await asyncio.sleep(0.02)
            t0 = time.monotonic()
            await server._run_call(2, server.methods["fastSync"], [])
            fast_elapsed = time.monotonic() - t0
            await slow
            return order, fast_elapsed

        order, fast_elapsed = asyncio.run(check())
        self.assertEqual(order, ["fast", "done"])
        self.assertLess(fast_elapsed, 0.2)


if __name__ == "__main__":
    unittest.main()
