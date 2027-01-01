"""RFC-0080 §14 stdin/stdout JSON-line server for Python controllers."""

from __future__ import annotations

import asyncio
import inspect
import json
import sys
import threading
import traceback
from typing import Any, Callable, TextIO

from .codec import decode_value, encode_value
from .descriptor import _resolve_hints, _stream_signature, build_descriptor
from .types import Error, MethodMeta, snake_to_camel

SDK_VERSION = "byard-python 0.1.0"
PROTOCOL_VERSION = [1, 0]
MAX_LINE_BYTES = 64 * 1024 * 1024


def _compatible_hello(message: dict[str, Any]) -> bool:
    version = message.get("protocol")
    return (
        message.get("t") == "hello"
        and isinstance(version, list)
        and len(version) == 2
        and all(type(n) is int and 0 <= n <= 65535 for n in version)
        and version[0] == PROTOCOL_VERSION[0]
    )


def _object(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate field {key}")
        result[key] = value
    return result


def _invalid_number(text: str) -> None:
    raise ValueError(f"invalid JSON number {text}")


def _read_message(inp: TextIO) -> dict[str, Any] | None:
    # Bound the read itself, including when a peer never writes a newline.
    # Read the real pipe as bytes so multi-byte UTF-8 counts against the cap.
    line = getattr(inp, "buffer", inp).readline(MAX_LINE_BYTES + 2)
    if isinstance(line, str):
        line = line.encode("utf-8")
    return _decode_line(line)


def _decode_line(line: bytes) -> dict[str, Any] | None:
    if not line.endswith(b"\n"):
        return None
    body = line[:-1].removesuffix(b"\r")
    if len(body) > MAX_LINE_BYTES:
        return None
    try:
        value = json.loads(body.decode("utf-8"), object_pairs_hook=_object,
                           parse_constant=_invalid_number)
    except (ValueError, RecursionError):
        return None
    return value if isinstance(value, dict) else None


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
        self.is_stream, self.stream_item_ann = _stream_signature(fn, self.return_ann, meta.mode)
        self.is_async = inspect.iscoroutinefunction(fn)


def _collect_methods(controller: Any) -> dict[str, _MethodEntry]:
    cls = type(controller)
    out: dict[str, _MethodEntry] = {}
    for attr_name, attr_val in cls.__dict__.items():
        meta: MethodMeta | None = getattr(attr_val, "__byard_method__", None)
        if meta is None:
            continue
        wire_name = meta.name or snake_to_camel(attr_name)
        sig = inspect.signature(attr_val)
        hints = _resolve_hints(attr_val)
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
        self.pending: dict[str, Any] | None = None
        self.drained = asyncio.Event()
        self.drained.set()

    def add_credit(self, n: int, send: Callable[[dict[str, Any]], None]) -> None:
        if n > 0:
            self.credit += n
            if self.pending is not None and not self.cancelled:
                self.credit -= 1
                send(self.pending)
                self.pending = None
                self.drained.set()
            self.event.set()

    def cancel(self) -> None:
        self.cancelled = True
        self.pending = None
        self.drained.set()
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
        encoded = line.encode("utf-8")
        if len(encoded) > MAX_LINE_BYTES:
            raise ValueError("message exceeds the controller line limit")
        with self.write_lock:
            # A pipe can use a non-UTF-8 locale, especially on Windows.
            if hasattr(self.out, "buffer"):
                self.out.buffer.write(encoded + b"\n")
                self.out.buffer.flush()
            else:
                self.out.write(line + "\n")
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
                        result = await asyncio.to_thread(entry.fn, *args)
            elif entry.is_async:
                result = await entry.fn(*args)
            else:
                result = await asyncio.to_thread(entry.fn, *args)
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

            async def offer(item: Any) -> bool:
                if state.cancelled:
                    return False
                message = {"t": "item", "id": wire_id,
                           "value": encode_value(item, entry.stream_item_ann)}
                if state.coalescing and not state.credit:
                    # Keep producing even while the view has no credit. A new
                    # credit flushes the last item even if the source is idle.
                    state.pending = message
                    state.drained.clear()
                    await asyncio.sleep(0)
                elif await state.take_credit():
                    self.send(message)
                return not state.cancelled

            source = entry.fn(*args)
            if inspect.isawaitable(source):
                source = await source
            if hasattr(source, "__aiter__"):
                iterator = aiter(source)
                try:
                    async for item in iterator:
                        if not await offer(item):
                            return
                finally:
                    close = getattr(iterator, "aclose", None)
                    if close is not None:
                        await close()
            else:
                iterator = iter(source)
                try:
                    for item in iterator:
                        if not await offer(item):
                            return
                finally:
                    close = getattr(iterator, "close", None)
                    if close is not None:
                        close()
            await state.drained.wait()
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
        hello = await asyncio.to_thread(_read_message, self.inp)
        if not hello or not _compatible_hello(hello):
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

        # One outstanding read, with no unbounded callback or message queue.
        try:
            while True:
                msg = await asyncio.to_thread(_read_message, self.inp)
                if msg is None:
                    break
                tag = msg.get("t")
                if tag == "bye":
                    break
                if tag in ("start", "credit", "cancel"):
                    wire_id = msg.get("id")
                    if type(wire_id) is not int or not 0 <= wire_id < 1 << 64:
                        break
                if tag == "start":
                    if (wire_id in self.tasks or not isinstance(msg.get("args"), list)
                            or not isinstance(msg.get("method"), str)):
                        break
                    method_name = msg["method"]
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
                        credit = msg.get("credit", 0)
                        if type(credit) is not int or not 0 <= credit < 1 << 32:
                            break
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
                    n = msg.get("n")
                    if type(n) is not int or not 0 < n < 1 << 32:
                        break
                    st = self.streams.get(wire_id)
                    if st is not None:
                        st.add_credit(n, self.send)
                elif tag == "cancel":
                    st = self.streams.get(wire_id)
                    if st is not None:
                        st.cancel()
                    task = self.tasks.get(wire_id)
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
