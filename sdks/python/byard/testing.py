"""Exercise real controller processes over the Byard protocol without a GUI."""

from __future__ import annotations

import asyncio
import json
from contextlib import asynccontextmanager
from typing import Any, AsyncIterator

from .server import MAX_LINE_BYTES, PROTOCOL_VERSION, _compatible_hello, _decode_line


class ControllerSession:
    """One test connection. Values and arguments use their JSON wire form."""

    def __init__(self, process: asyncio.subprocess.Process, timeout: float) -> None:
        self._process = process
        self._timeout = timeout
        self._next = 1
        self.descriptor: dict[str, Any] = {}

    async def _send(self, **message: Any) -> None:
        data = json.dumps(message, allow_nan=False, separators=(",", ":")).encode()
        if len(data) > MAX_LINE_BYTES:
            raise ValueError("message exceeds the controller line limit")
        writer = self._process.stdin
        assert writer is not None
        writer.write(data + b"\n")
        await asyncio.wait_for(writer.drain(), self._timeout)

    async def receive(self) -> dict[str, Any]:
        """Return the next frame in delivery order, including its call id."""
        reader = self._process.stdout
        assert reader is not None
        line = await asyncio.wait_for(reader.readline(), self._timeout)
        if not line:
            raise EOFError("controller closed its output")
        frame = _decode_line(line)
        if frame is None or not isinstance(frame.get("t"), str):
            raise ValueError("invalid controller frame")
        return frame

    async def start(self, method: str, *args: Any, credit: int | None = None) -> int:
        """Start a call or stream and return the assigned id."""
        wire_id = self._next
        self._next += 1
        fields = {} if credit is None else {"credit": credit}
        await self._send(t="start", id=wire_id, method=method, args=args, **fields)
        return wire_id

    async def credit(self, wire_id: int, count: int = 1) -> None:
        """Allow another batch of stream items."""
        await self._send(t="credit", id=wire_id, n=count)

    async def cancel(self, wire_id: int) -> None:
        """Cancel a call or stream. Cancellation has no acknowledgement."""
        await self._send(t="cancel", id=wire_id)


async def _finish(process: asyncio.subprocess.Process) -> int:
    # Discard late frames in bounded chunks so a full output pipe cannot
    # prevent the controller from exiting after bye.
    assert process.stdout is not None
    while await process.stdout.read(65536):
        pass
    return await process.wait()


@asynccontextmanager
async def open_controller(
    name: str, *command: str, timeout: float = 5.0
) -> AsyncIterator[ControllerSession]:
    """Start a controller command, check its handshake and close it on exit.

    The timeout applies to each read, drain and graceful shutdown. Standard
    error is inherited so tracebacks remain visible to the test runner.
    """
    if not command or timeout <= 0:
        raise ValueError("expected a command and a positive timeout")
    process = await asyncio.create_subprocess_exec(
        *command, stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE,
        limit=MAX_LINE_BYTES + 2,
    )
    session = ControllerSession(process, timeout)
    try:
        await session._send(t="hello", controller=name, protocol=PROTOCOL_VERSION)
        hello = await session.receive()
        if not _compatible_hello(hello):
            raise ValueError("incompatible controller handshake")
        descriptor = hello.get("descriptor")
        if not isinstance(descriptor, dict) or descriptor.get("name") != name:
            raise ValueError(f"expected a descriptor for {name}")
        session.descriptor = descriptor
        yield session
        await session._send(t="bye")
        assert process.stdin is not None
        process.stdin.close()
        status = await asyncio.wait_for(_finish(process), timeout)
        if status:
            raise RuntimeError(f"controller exited with status {status}")
    finally:
        if process.stdin is not None:
            process.stdin.close()
        if process.returncode is None:
            try:
                process.kill()
            except ProcessLookupError:
                pass
            await asyncio.wait_for(_finish(process), timeout)
