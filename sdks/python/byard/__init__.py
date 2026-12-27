"""Python SDK for Byard out-of-process controllers (RFC-0080 §14)."""

from .codec import decode_value, encode_value
from .descriptor import FORMAT, build_descriptor
from .server import SDK_VERSION, serve
from .types import (
    I8,
    I16,
    I32,
    U8,
    U16,
    U32,
    Duration,
    Error,
    IntRange,
    complete,
    controller,
    latest,
    method,
    read,
    record,
    state,
)

__all__ = [
    "Duration",
    "Error",
    "FORMAT",
    "I8",
    "I16",
    "I32",
    "IntRange",
    "SDK_VERSION",
    "U8",
    "U16",
    "U32",
    "build_descriptor",
    "complete",
    "controller",
    "decode_value",
    "encode_value",
    "latest",
    "method",
    "read",
    "record",
    "serve",
    "state",
]
