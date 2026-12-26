"""RFC-0080 §14 stdin/stdout JSON-line server for Python controllers."""

from __future__ import annotations

import asyncio
import inspect
import json
import sys
import threading
import traceback
from typing import Any, Callable, TextIO, get_args, get_origin, get_type_hints

from .codec import decode_value, encode_value
from .descriptor import build_descriptor
from .types import Error, MethodMeta, snake_to_camel

SDK_VERSION = "byard-python 0.1.0"
PROTOCOL_VERSION = [1, 0]


class _MethodEntry:
    def __init__(
        self,
        wire_name: str,
        fn: Callable[..., Any],
        meta: MethodMeta,
        sig: inspect.Signature,
        hints: dict[str, Any],
    ) -> None:
        self.wire_name = wire_name
        self.fn = fn
        self.meta = meta
        self.params = [
            (name, hints.get(name, p.annotation))
            for name, p in sig.parameters.items()
            if name != "self"
        ]
        self.return_ann = hints.get("return", sig.return_annotation)
        self.is_stream = inspect.isasyncgenfunction(fn) or inspect.isgeneratorfunction(fn)
        self.is_async = inspect.iscoroutinefunction(fn)
        self.stream_item_ann = _stream_item_ann(self.return_ann)


def _stream_item_ann(ann: Any) -> Any:
    origin = get_origin(ann)
    args = get_args(ann)
    if origin is not None and args:
        return args[0]
    return Any


def _collect_methods(controller: Any) -> dict[str, _MethodEntry]:
    cls = type(controller)
    out: dict[str, _MethodEntry] = {}
    for attr_name, attr_val in cls.__dict__.items():
        meta: MethodMeta | None = getattr(attr_val, "__byard_method__", None)
        if meta is None:
            continue
        wire_name = meta.name or snake_to_camel(attr_name)
        sig = inspect.signature(attr_val)
        try:
            hints = get_type_hints(attr_val)
        except Exception:
            hints = getattr(attr_val, "__annotations__", {})
        bound = getattr(controller, attr_name)
        out[wire_name] = _MethodEntry(wire_name, bound, meta, sig, hints)
    return out


class _StreamState:
    def __init__(self, initial_credit: int, coalescing: bool) -> None:
        self.credit = max(0, initial_credit)
        self.coalescing = coalescing
        self.event = asyncio.Event()
        if self.credit > 0:
            self.event.set()
        self.cancelled = False

    def add_credit(self, n: int) -> None:
        if n > 0:
            self.credit += n
            self.event.set()

    def cancel(self) -> None:
        self.cancelled = True
        self.event.set()

    async def take_credit(self) -> bool:
        while not self.cancelled and self.credit == 0:
            self.event.clear()
            await self.event.wait()
        if self.cancelled:
            return False
        self.credit -= 1
        return True


class _WireServer:
    def __init__(self, controller: Any, inp: TextIO, out: TextIO) -> None:
        self.controller = controller
        self.inp = inp
        self.out = out
        self.write_lock = threading.Lock()
        self.methods = _collect_methods(controller)
        self.complete_lock = asyncio.Lock()
        self.tasks: dict[int, asyncio.Task[None]] = {}
        self.streams: dict[int, _StreamState] = {}

    def send(self, obj: dict[str, Any]) -> None:
        line = json.dumps(obj, ensure_ascii=False, separators=(",", ":"), allow_nan=False)
        with self.write_lock:
            self.out.write(line)
            self.out.write("\n")
            self.out.flush()

    def _error_payload(self, exc: Exception) -> dict[str, Any]:
        if isinstance(exc, Error):
            payload: dict[str, Any] = {
                "kind": exc.error_kind,
                "message": exc.error_message,
            }
            for k, v in exc.error_fields.items():
                payload[k] = encode_value(v, Any)
            return payload
        traceback.print_exc(file=sys.stderr)
        return {"kind": "panicked", "message": str(exc) or type(exc).__name__}

    def _decode_args(self, entry: _MethodEntry, raw_args: list[Any]) -> list[Any]:
        decoded: list[Any] = []
        for idx, (_name, ann) in enumerate(entry.params):
            if idx < len(raw_args):
                decoded.append(decode_value(raw_args[idx], ann))
            else:
                decoded.append(None)
        return decoded

    async def _run_call(self, wire_id: int, entry: _MethodEntry, raw_args: list[Any]) -> None:
        try:
            args = self._decode_args(entry, raw_args)
            if entry.meta.mode == "complete":
                async with self.complete_lock:
                    if entry.is_async:
                        result = await entry.fn(*args)
                    else:
                        result = entry.fn(*args)
            elif entry.is_async:
                result = await entry.fn(*args)
            else:
                result = entry.fn(*args)
            encoded = encode_value(result, entry.return_ann)
            self.send({"t": "ok", "id": wire_id, "value": encoded})
        except asyncio.CancelledError:
            return
        except Exception as exc:
            self.send({"t": "err", "id": wire_id, "error": self._error_payload(exc)})
        finally:
            self.tasks.pop(wire_id, None)

    async def _run_stream(
        self,
        wire_id: int,
        entry: _MethodEntry,
        raw_args: list[Any],
        state: _StreamState,
    ) -> None:
        try:
            args = self._decode_args(entry, raw_args)
            if inspect.isasyncgenfunction(entry.fn):
                async for item in entry.fn(*args):
                    if not await state.take_credit():
                        return
                    self.send(
                        {
                            "t": "item",
                            "id": wire_id,
                            "value": encode_value(item, entry.stream_item_ann),
                        }
                    )
            else:
                for item in entry.fn(*args):
                    if not await state.take_credit():
                        return
                    self.send(
                        {
                            "t": "item",
                            "id": wire_id,
                            "value": encode_value(item, entry.stream_item_ann),
                        }
                    )
            if not state.cancelled:
                self.send({"t": "done", "id": wire_id})
        except asyncio.CancelledError:
            return
        except Exception as exc:
            if not state.cancelled:
                self.send({"t": "err", "id": wire_id, "error": self._error_payload(exc)})
        finally:
            self.streams.pop(wire_id, None)
            self.tasks.pop(wire_id, None)

    async def run(self) -> None:
        hello_line = await asyncio.to_thread(self.inp.readline)
        if not hello_line:
            return
        try:
            hello = json.loads(hello_line)
        except json.JSONDecodeError:
            return
        if not isinstance(hello, dict) or hello.get("t") != "hello":
            return
        proto = hello.get("protocol")
        if not isinstance(proto, list) or len(proto) != 2 or proto[0] != 1:
            return

        descriptor = build_descriptor(self.controller)
        self.send(
            {
                "t": "hello",
                "protocol": PROTOCOL_VERSION,
                "sdk": SDK_VERSION,
                "descriptor": descriptor,
            }
        )

        loop = asyncio.get_running_loop()
        queue: asyncio.Queue[str | None] = asyncio.Queue()

        def reader() -> None:
            try:
                for line in self.inp:
                    loop.call_soon_threadsafe(queue.put_nowait, line)
            finally:
                loop.call_soon_threadsafe(queue.put_nowait, None)

        reader_thread = threading.Thread(target=reader, name="byard-py-reader", daemon=True)
        reader_thread.start()

        try:
            while True:
                line = await queue.get()
                if line is None:
                    break
                text = line.strip()
                if not text:
                    continue
                try:
                    msg = json.loads(text)
                except json.JSONDecodeError:
                    break
                if not isinstance(msg, dict):
                    break
                tag = msg.get("t")
                if tag == "bye":
                    break
                if tag == "start":
                    wire_id = int(msg["id"])
                    method_name = str(msg["method"])
                    raw_args = msg.get("args") or []
                    entry = self.methods.get(method_name)
                    if entry is None:
                        self.send(
                            {
                                "t": "err",
                                "id": wire_id,
                                "error": {
                                    "kind": "unknown_method",
                                    "message": f"unknown method `{method_name}`",
                                },
                            }
                        )
                        continue
                    if entry.is_stream:
                        credit = int(msg.get("credit") or 0)
                        coalescing = entry.meta.mode in ("latest", "state")
                        st = _StreamState(credit, coalescing)
                        self.streams[wire_id] = st
                        self.tasks[wire_id] = asyncio.create_task(
                            self._run_stream(wire_id, entry, raw_args, st)
                        )
                    else:
                        self.tasks[wire_id] = asyncio.create_task(
                            self._run_call(wire_id, entry, raw_args)
                        )
                elif tag == "credit":
                    wire_id = int(msg["id"])
                    n = int(msg.get("n") or 0)
                    st = self.streams.get(wire_id)
                    if st is not None:
                        st.add_credit(n)
                elif tag == "cancel":
                    wire_id = int(msg["id"])
                    st = self.streams.get(wire_id)
                    if st is not None:
                        st.cancel()
                    task = self.tasks.pop(wire_id, None)
                    if task is not None:
                        task.cancel()
                elif tag == "unknown":
                    continue
                else:
                    self.send({"t": "unknown", "of": str(tag)})
        finally:
            pending = list(self.tasks.values())
            for task in pending:
                task.cancel()
            if pending:
                await asyncio.gather(*pending, return_exceptions=True)


def serve(controller: Any) -> None:
    """Serves a `@byard.controller` instance over stdin/stdout (RFC-0080 §14).

    Saves the real `sys.stdout` for protocol framing and redirects `sys.stdout`
    to `sys.stderr` so `print()` calls never corrupt the JSON-line channel.
    """
    real_stdout = sys.stdout
    sys.stdout = sys.stderr
    try:
        server = _WireServer(controller, sys.stdin, real_stdout)
        asyncio.run(server.run())
    finally:
        sys.stdout = real_stdout
