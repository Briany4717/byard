"""RFC-0080 §5 JSON value codec matching `crates/byard-core/src/bridge/process/value.rs`."""

from __future__ import annotations

import collections.abc
import dataclasses
import enum
import math
import types
import typing
from typing import Any, get_args, get_origin, get_type_hints

from .types import BoundedInt, Duration, IntRange

JS_SAFE_INT = 1 << 53


def _is_optional(ann: Any) -> tuple[bool, Any]:
    origin = get_origin(ann)
    if origin is typing.Union or origin is types.UnionType:
        args = get_args(ann)
        non_none = [a for a in args if a is not type(None)]
        if len(non_none) == 1 and len(non_none) != len(args):
            return True, non_none[0]
    return False, ann


def _is_record(cls: Any) -> bool:
    return (
        isinstance(cls, type)
        and dataclasses.is_dataclass(cls)
        and bool(getattr(cls, "__byard_record__", False))
    )


def _is_enum_cls(cls: Any) -> bool:
    return isinstance(cls, type) and issubclass(cls, enum.Enum)


def _encode_int(n: int) -> int | str:
    if -JS_SAFE_INT <= n <= JS_SAFE_INT:
        return int(n)
    return str(int(n))


def _encode_float(f: float) -> float | str:
    if math.isnan(f):
        return "NaN"
    if math.isinf(f):
        return "Infinity" if f > 0 else "-Infinity"
    return float(f)


def _decode_int(val: Any, int_range: IntRange | None = None) -> int:
    if isinstance(val, bool):
        raise ValueError(f"expected Int, got Bool {val!r}")
    if isinstance(val, int):
        n = val
    elif isinstance(val, str):
        n = int(val)
    else:
        raise ValueError(f"expected Int, got {type(val).__name__}")
    if int_range is not None and not (int_range.min <= n <= int_range.max):
        raise ValueError(f"integer {n} is outside range {int_range.min}..={int_range.max}")
    return n


def _decode_float(val: Any) -> float:
    if isinstance(val, bool):
        raise ValueError(f"expected Float, got Bool {val!r}")
    if isinstance(val, (int, float)):
        return float(val)
    if isinstance(val, str):
        if val == "NaN":
            return float("nan")
        if val == "Infinity":
            return float("inf")
        if val == "-Infinity":
            return float("-inf")
    raise ValueError(f"expected Float, got {val!r}")


def _resolve_hints(target: Any) -> dict[str, Any]:
    try:
        return get_type_hints(target)
    except Exception:
        return getattr(target, "__annotations__", {})


def encode_value(value: Any, ann: Any = Any) -> Any:
    """Encodes a Python value into its RFC-0080 JSON wire representation."""
    if value is None:
        return None
    if isinstance(value, bool):
        return value
    if isinstance(value, int):
        return _encode_int(value)
    if isinstance(value, float):
        return _encode_float(value)
    if isinstance(value, str):
        return value
    if isinstance(value, enum.Enum):
        return value.name
    if dataclasses.is_dataclass(value) and not isinstance(value, type):
        hints = _resolve_hints(type(value))
        out: dict[str, Any] = {}
        for field in dataclasses.fields(value):
            fval = getattr(value, field.name)
            fann = hints.get(field.name, field.type)
            out[field.name] = encode_value(fval, fann)
        return out
    if isinstance(value, dict):
        origin = get_origin(ann)
        args = get_args(ann)
        if origin in (dict, collections.abc.Mapping, collections.abc.MutableMapping):
            k_ann = args[0] if len(args) >= 1 else Any
            v_ann = args[1] if len(args) >= 2 else Any
            return [
                [encode_value(k, k_ann), encode_value(v, v_ann)]
                for k, v in value.items()
            ]
        return {str(k): encode_value(v, Any) for k, v in value.items()}
    if isinstance(value, (list, tuple, set, frozenset)):
        args = get_args(ann)
        elem_ann = args[0] if args else Any
        return [encode_value(item, elem_ann) for item in value]
    raise TypeError(f"cannot encode value of type {type(value).__name__}")


def decode_value(raw: Any, ann: Any = Any) -> Any:
    """Decodes an RFC-0080 JSON wire value into the annotated Python type."""
    if ann is Any or ann is None:
        return raw
    if ann is type(None):
        if raw is not None:
            raise ValueError(f"expected null, got {raw!r}")
        return None
    is_opt, inner = _is_optional(ann)
    if is_opt:
        return None if raw is None else decode_value(raw, inner)
    if ann is bool:
        if not isinstance(raw, bool):
            raise ValueError(f"expected Bool, got {raw!r}")
        return raw
    if ann is Duration:
        n = _decode_int(raw)
        if n < 0:
            raise ValueError("Duration must be non-negative milliseconds")
        return n
    if isinstance(ann, type) and issubclass(ann, BoundedInt):
        return _decode_int(raw, ann.byard_range)
    if ann is int:
        return _decode_int(raw, IntRange())
    if ann is float:
        return _decode_float(raw)
    if ann is str:
        if not isinstance(raw, str):
            raise ValueError(f"expected Str, got {raw!r}")
        return raw

    origin = get_origin(ann)
    args = get_args(ann)
    if origin in (list, collections.abc.Sequence, collections.abc.MutableSequence):
        if not isinstance(raw, list):
            raise ValueError(f"expected List, got {type(raw).__name__}")
        elem = args[0] if args else Any
        return [decode_value(item, elem) for item in raw]
    if origin in (set, frozenset, collections.abc.Set):
        if not isinstance(raw, list):
            raise ValueError(f"expected Set, got {type(raw).__name__}")
        elem = args[0] if args else Any
        decoded = {decode_value(item, elem) for item in raw}
        return frozenset(decoded) if origin is frozenset else decoded
    if origin in (dict, collections.abc.Mapping, collections.abc.MutableMapping):
        if not isinstance(raw, list):
            raise ValueError(f"expected Map array, got {type(raw).__name__}")
        k_ann = args[0] if len(args) >= 1 else Any
        v_ann = args[1] if len(args) >= 2 else Any
        out: dict[Any, Any] = {}
        for pair in raw:
            if not isinstance(pair, list) or len(pair) != 2:
                raise ValueError(f"expected [key, value] entry, got {pair!r}")
            out[decode_value(pair[0], k_ann)] = decode_value(pair[1], v_ann)
        return out

    if _is_record(ann):
        if not isinstance(raw, dict):
            raise ValueError(f"expected record object for {ann.__name__}")
        hints = _resolve_hints(ann)
        kwargs: dict[str, Any] = {}
        for field in dataclasses.fields(ann):
            fann = hints.get(field.name, field.type)
            if field.name in raw:
                kwargs[field.name] = decode_value(raw[field.name], fann)
            else:
                f_opt, _ = _is_optional(fann)
                if f_opt:
                    kwargs[field.name] = None
                elif field.default is not dataclasses.MISSING:
                    kwargs[field.name] = field.default
                elif field.default_factory is not dataclasses.MISSING:
                    kwargs[field.name] = field.default_factory()
                else:
                    raise ValueError(f"missing required field `{field.name}`")
        return ann(**kwargs)

    if _is_enum_cls(ann):
        if isinstance(raw, str):
            try:
                return ann[raw]
            except KeyError as exc:
                raise ValueError(f"unknown enum case `{raw}`") from exc
        raise ValueError(f"expected enum case string for {ann.__name__}")

    return raw
