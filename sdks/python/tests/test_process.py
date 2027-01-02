"""End-to-end tests of the public controller test session."""

import asyncio
import os
import shutil
import sys
import threading
import time
import tempfile
import unittest
from pathlib import Path
from typing import AsyncIterator, Iterator

import byard
from byard.testing import open_controller

SDK = Path(__file__).resolve().parents[1]
PYTHON = (sys.executable, "-I", "-B", "-S")
WORKER = (*PYTHON, "-c", """
import runpy, sys
sys.path.insert(0, sys.argv[1])
runpy.run_path(sys.argv[2], run_name="__main__")
""", str(SDK), str(Path(__file__).resolve()))


@byard.controller
class Probe:
    def __init__(self):
        self.closed = asyncio.Event()
        self.order = []
        self.resume = asyncio.Event()
        self.sync_resume = threading.Event()
        self.sync_order = []
        self.blockers = 0
        self.blockers_lock = threading.Lock()

    @byard.method
    def numbers(self) -> Iterator[int]:
        return iter([3, 2, 1])

    @byard.method
    async def events(self) -> AsyncIterator[int]:
        async def source():
            try:
                yield 1
                yield 2
            finally:
                self.closed.set()
        return source()

    @byard.read
    async def released(self) -> bool:
        await self.closed.wait()
        return True

    @byard.complete
    async def write(self, value: int) -> str:
        self.order.append(value)
        if value == 0:
            await self.resume.wait()
        return str(self.order)

    @byard.read
    async def release(self) -> str:
        before = str(self.order)
        self.resume.set()
        return before

    @byard.complete
    def sync_write(self, value: int) -> int:
        self.sync_order.append(f"start {value}")
        if value == 0:
            self.sync_resume.wait(5)
        self.sync_order.append(f"end {value}")
        return value

    @byard.read
    async def sync_status(self) -> str:
        return ",".join(self.sync_order)

    @byard.read
    async def resume_sync(self) -> bool:
        self.sync_resume.set()
        return True

    @byard.method
    def block_worker(self) -> bool:
        with self.blockers_lock:
            self.blockers += 1
        self.sync_resume.wait(5)
        return True

    @byard.read
    async def worker_count(self) -> int:
        with self.blockers_lock:
            return self.blockers


class ProcessTests(unittest.IsolatedAsyncioTestCase):
    async def test_iterator_factory_obeys_credit_and_finishes(self):
        async with open_controller("Probe", *WORKER) as session:
            self.assertEqual(session.descriptor["methods"]["numbers"]["each"], "Int")
            stream = await session.start("numbers", credit=1)
            self.assertEqual(await session.receive(), {"t": "item", "id": stream, "value": 3})
            barrier = await session.start("write", 5)
            self.assertEqual(await session.receive(), {"t": "ok", "id": barrier, "value": "[5]"})
            await session.credit(stream, 2)
            for n in (2, 1):
                self.assertEqual(await session.receive(), {"t": "item", "id": stream, "value": n})
            self.assertEqual(await session.receive(), {"t": "done", "id": stream})

    async def test_cancel_closes_async_iterator_waiting_for_credit(self):
        async with open_controller("Probe", *WORKER) as session:
            stream = await session.start("events", credit=1)
            self.assertEqual(await session.receive(), {"t": "item", "id": stream, "value": 1})
            await session.cancel(stream)
            await session.credit(stream)
            call = await session.start("released")
            self.assertEqual(await session.receive(), {"t": "ok", "id": call, "value": True})

    async def test_malformed_handshake_closes_the_child(self):
        for reply in ('broken', '{"t":"hello","protocol":[true,0]}', '{"t":"hello","protocol":[2,0]}'):
            command = f"import time; input(); print({reply!r}, flush=True); time.sleep(30)"
            with self.subTest(reply=reply), self.assertRaises(ValueError):
                async with open_controller("Probe", *PYTHON, "-c", command):
                    self.fail("accepted invalid handshake")

    async def test_complete_calls_stay_ordered(self):
        async with open_controller("Probe", *WORKER) as session:
            ids = [await session.start("write", i) for i in range(4)]
            release = await session.start("release")
            self.assertEqual(await session.receive(), {"t": "ok", "id": release, "value": "[0]"})
            for i, wire_id in enumerate(ids):
                self.assertEqual(await session.receive(), {
                    "t": "ok", "id": wire_id, "value": str(list(range(i + 1))),
                })

    async def test_cancelled_sync_writes_run_in_order_without_replies(self):
        async with open_controller("Probe", *WORKER) as session:
            first = await session.start("syncWrite", 0)
            while True:
                status = await session.start("syncStatus")
                reply = await session.receive()
                self.assertEqual(reply["id"], status)
                if reply["value"] == "start 0":
                    break
                await asyncio.sleep(0.01)
            second = await session.start("syncWrite", 1)
            await session.cancel(first)
            await session.cancel(second)
            third = await session.start("syncWrite", 2)
            status = await session.start("syncStatus")
            self.assertEqual(await session.receive(), {
                "t": "ok", "id": status, "value": "start 0",
            })
            release = await session.start("resumeSync")
            self.assertEqual(await session.receive(), {"t": "ok", "id": release, "value": True})
            self.assertEqual(await session.receive(), {"t": "ok", "id": third, "value": 2})
            status = await session.start("syncStatus")
            self.assertEqual(await session.receive(), {
                "t": "ok", "id": status,
                "value": "start 0,end 0,start 1,end 1,start 2,end 2",
            })

    async def test_blocked_sync_workers_do_not_starve_input(self):
        async with open_controller("Probe", *WORKER) as session:
            workers = min(32, (os.cpu_count() or 1) + 4)
            calls = [await session.start("blockWorker") for _ in range(workers)]
            while True:
                count = await session.start("workerCount")
                reply = await session.receive()
                self.assertEqual(reply["id"], count)
                if reply["value"] == workers:
                    break
                await asyncio.sleep(0.01)
            release = await session.start("resumeSync")
            self.assertEqual(await session.receive(), {"t": "ok", "id": release, "value": True})
            replies = [await session.receive() for _ in calls]
            self.assertEqual({reply["id"] for reply in replies}, set(calls))
            self.assertTrue(all(reply["t"] == "ok" for reply in replies))

    async def test_quit_does_not_wait_indefinitely_for_a_sync_write(self):
        async with open_controller("Probe", *WORKER) as session:
            await session.start("syncWrite", 0)
            while True:
                status = await session.start("syncStatus")
                reply = await session.receive()
                self.assertEqual(reply["id"], status)
                if reply["value"] == "start 0":
                    break
                await asyncio.sleep(0.01)
            quitting = time.monotonic()
        self.assertLess(time.monotonic() - quitting, 4.5)

    async def test_silent_process_has_a_deadline(self):
        with self.assertRaises(asyncio.TimeoutError):
            async with open_controller("Probe", *PYTHON, "-c", "import time; time.sleep(30)", timeout=0.5):
                self.fail("silent controller completed the handshake")

    async def test_wrong_controller_rejected_before_calls(self):
        with self.assertRaisesRegex(ValueError, "expected a descriptor for Other"):
            async with open_controller("Other", *WORKER):
                self.fail("unexpected handshake")

    async def test_invalid_modes_fail_during_description(self):
        def stream(self) -> Iterator[int]:
            return iter([1])

        def call(self) -> int:
            return 1

        for mode, fn in [(byard.read, stream), (byard.complete, stream),
                         (byard.latest, call), (byard.state, call)]:
            with self.subTest(mode=mode.__name__):
                invalid = byard.controller(type("Invalid", (), {"run": mode(fn)}))
                with self.assertRaisesRegex(TypeError, "requires"):
                    byard.build_descriptor(invalid)

    async def test_packaged_stockroom_recovers_after_io_error(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            script = root / "stockroom.py"
            shutil.copyfile(SDK.parents[1] / "examples/inventory/controllers/stockroom.py", script)
            shutil.copytree(SDK / "byard", root / "byard", ignore=shutil.ignore_patterns("__pycache__"))
            output = root / "exports"
            output.touch()
            async with open_controller("Stockroom", *PYTHON, str(script), "--dir", str(output)) as session:
                first = await session.start("exportCsv", [])
                failure = await session.receive()
                self.assertEqual((failure["t"], failure["id"]), ("err", first))
                self.assertEqual(failure["error"]["kind"], "no_folder")
                output.unlink()
                row = dict(id=7, sku="A-1", name='Té, "verde"', category="茶",
                           qty=3, min=2, price=4.5, location=None, updated="2026-12-30")
                second = await session.start("exportCsv", [row])
                reply = await session.receive()
                self.assertEqual((reply["t"], reply["id"]), ("ok", second))
                self.assertEqual(reply["value"]["rows"], 1)
                self.assertEqual(
                    (output / "stockroom-products.csv").read_bytes(),
                    ('id,sku,name,category,qty,min,price,location,updated\n'
                     '7,A-1,"Té, ""verde""",茶,3,2,4.50,,2026-12-30\n').encode(),
                )


if __name__ == "__main__":
    byard.serve(Probe())
