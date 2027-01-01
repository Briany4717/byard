# Byard Python controller SDK

The SDK uses the Python 3.10+ standard library. Run its tests from this directory
with `python3 -B -m unittest discover -s tests -v`.

## Shipping a controller

For an example, see [Stockroom](../../examples/inventory/controllers/stockroom.py).
In a checkout it can load the SDK directly from this directory.

To ship it with an app, copy the `byard/` package from this directory next to
`controllers/stockroom.py` before running `byard bundle`. The resulting project
should contain `controllers/byard/__init__.py` and the other SDK modules.
Stockroom checks that location first, including in Python isolated mode.
The target machine still needs a Python interpreter. The bundler omits
`__pycache__` directories and `.pyc` files.

From the packaged project directory, check the controller handshake with

```sh
printf '%s\n' '{"t":"hello","protocol":[1,0],"controller":"Stockroom"}' '{"t":"bye"}' | python3 -I -B -S controllers/stockroom.py
```

The response should be a JSON line with a `Stockroom` descriptor.

## Testing a controller process

Use `byard.testing.open_controller` in an async test to run the controller as
a child process. This example runs from the SDK directory and writes only
inside a temporary directory.

```python
import asyncio
import sys
import tempfile
from byard.testing import open_controller


async def check_export():
    with tempfile.TemporaryDirectory() as folder:
        async with open_controller(
            "Stockroom", sys.executable, "-I", "-B", "-S",
            "../../examples/inventory/controllers/stockroom.py", "--dir", folder,
        ) as controller:
            assert "exportCsv" in controller.descriptor["methods"]
            request = await controller.start("exportCsv", [])
            reply = await controller.receive()
            assert reply["id"] == request and reply["t"] == "ok"
            assert reply["value"]["rows"] == 0


asyncio.run(check_export())
```

The session checks the protocol major and controller name. Check the returned
descriptor for the methods and types your app needs. Arguments and replies use
the JSON representation of the wire protocol. Each receive returns the next
frame in delivery order, so concurrent tests can check ids explicitly.

For a stream, pass `credit=1` to `start`, then grant more items with
`await controller.credit(request, count)`. Cancel with
`await controller.cancel(request)`. Cancellation has no acknowledgement.
Cancelling a `complete` call suppresses its reply. The write still runs in
submission order, and the next write waits until it finishes. On shutdown,
pending writes share a two-second grace period. A running synchronous method
cannot be interrupted by cancelling its Python task.
The default timeout is five seconds per operation. Pass `timeout=2.0` to
`open_controller` to shorten it. A failed test or handshake stops the child.
