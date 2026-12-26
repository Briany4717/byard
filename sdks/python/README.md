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
