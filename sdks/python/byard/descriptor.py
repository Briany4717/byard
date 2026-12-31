"""RFC-0080 §2 JSON descriptor generation for Python controllers.

Inspects a `@byard.controller` class without instantiating it or running any
controller code, so tools and handshakes never trigger side effects.
"""

from __future__ import annotations

import collections.abc
import dataclasses
import enum
import inspect
import types
import typing
from typing import Any, get_args, get_origin, get_type_hints

from .types import (
    I64_MAX,
    I64_MIN,
    BoundedInt,
    ControllerMeta,
    Duration,
    Error,
    IntRange,
    MethodMeta,
    snake_to_camel,
)

FORMAT: list[int] = [1, 0]

_VALID_NEEDS = frozenset({"network", "files", "processes", "devices"})

_STREAM_ORIGINS = (
    collections.abc.AsyncGenerator,
    collections.abc.AsyncIterator,
    collections.abc.AsyncIterable,
    collections.abc.Generator,
    collections.abc.Iterator,
    collections.abc.Iterable,
)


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


def _is_error_cls(cls: Any) -> bool:
    return isinstance(cls, type) and issubclass(cls, Error) and cls is not Error


def _is_enum_cls(cls: Any) -> bool:
    return isinstance(cls, type) and issubclass(cls, enum.Enum)


def _stream_signature(fn: Any, ann: Any, mode: str | None) -> tuple[bool, Any]:
    """Use the same return shape in the descriptor and the dispatcher."""
    annotated = (get_origin(ann) or ann) in _STREAM_ORIGINS
    stream = annotated or inspect.isgeneratorfunction(fn) or inspect.isasyncgenfunction(fn)
    if (stream and mode in ("complete", "read")) or (not stream and mode in ("state", "latest")):
        raise TypeError(f"{fn.__name__}: {mode} requires a {'call' if stream else 'stream'}")
    args = get_args(ann) if annotated else ()
    return stream, args[0] if args else Any


def _type_text_and_ranges(
    ann: Any,
    types_out: dict[str, dict[str, Any]],
    ranges: list[IntRange],
) -> str:
    if ann is Any or ann is inspect.Parameter.empty or ann is inspect.Signature.empty:
        return "Any"
    if ann is None or ann is type(None):
        return ""
    is_opt, inner = _is_optional(ann)
    if is_opt:
        return f"{_type_text_and_ranges(inner, types_out, ranges)}?"
    if ann is bool:
        return "Bool"
    if ann is float:
        return "Float"
    if ann is str:
        return "Str"
    if ann is Duration:
        return "Duration"
    if isinstance(ann, type) and issubclass(ann, BoundedInt):
        ranges.append(ann.byard_range)
        return "Int"
    if ann is int:
        ranges.append(IntRange())
        return "Int"

    origin = get_origin(ann)
    args = get_args(ann)
    if origin in (list, collections.abc.Sequence, collections.abc.MutableSequence):
        elem = args[0] if args else Any
        return f"List<{_type_text_and_ranges(elem, types_out, ranges)}>"
    if origin in (set, frozenset, collections.abc.Set):
        elem = args[0] if args else Any
        return f"Set<{_type_text_and_ranges(elem, types_out, ranges)}>"
    if origin in (dict, collections.abc.Mapping, collections.abc.MutableMapping):
        k = args[0] if len(args) >= 1 else Any
        v = args[1] if len(args) >= 2 else Any
        k_text = _type_text_and_ranges(k, types_out, ranges)
        v_text = _type_text_and_ranges(v, types_out, ranges)
        return f"Map<{k_text}, {v_text}>"

    if _is_record(ann):
        _register_record(ann, types_out)
        return ann.__name__
    if _is_enum_cls(ann):
        _register_enum(ann, types_out)
        return ann.__name__
    if _is_error_cls(ann):
        _register_error_type(ann.__name__, [ann], types_out)
        return ann.__name__

    raise TypeError(f"unsupported Byard annotation: {ann!r}")


def _type_members(ann: Any, types_out: dict[str, dict[str, Any]]) -> dict[str, Any]:
    ranges: list[IntRange] = []
    text = _type_text_and_ranges(ann, types_out, ranges)
    members: dict[str, Any] = {"type": text}
    if len(ranges) == 1:
        r = ranges[0]
        if r.min != I64_MIN:
            members["min"] = r.min
        if r.max != I64_MAX:
            members["max"] = r.max
    elif any(r != IntRange() for r in ranges):
        members["ranges"] = [
            [
                None if r.min == I64_MIN else r.min,
                None if r.max == I64_MAX else r.max,
            ]
            for r in ranges
        ]
    return members


def _field_entry(ann: Any, types_out: dict[str, dict[str, Any]]) -> Any:
    members = _type_members(ann, types_out)
    if len(members) == 1:
        return members["type"]
    return members


def _resolve_hints(target: Any) -> dict[str, Any]:
    try:
        return get_type_hints(target)
    except Exception:
        return getattr(target, "__annotations__", {})


def _register_record(cls: type[Any], types_out: dict[str, dict[str, Any]]) -> None:
    if cls.__name__ in types_out:
        return
    # Reserve slot before recursing so self-referential records terminate.
    types_out[cls.__name__] = {"record": {}}
    hints = _resolve_hints(cls)
    fields: dict[str, Any] = {}
    for field in dataclasses.fields(cls):
        ann = hints.get(field.name, field.type)
        fields[field.name] = _field_entry(ann, types_out)
    types_out[cls.__name__] = {"record": fields}


def _register_enum(cls: type[enum.Enum], types_out: dict[str, dict[str, Any]]) -> None:
    if cls.__name__ in types_out:
        return
    cases: dict[str, dict[str, Any]] = {}
    for member in cls:
        cases[member.name] = {}
    types_out[cls.__name__] = {"enum": cases}


def _register_error_type(
    type_name: str,
    error_classes: list[type[Error]],
    types_out: dict[str, dict[str, Any]],
) -> None:
    if type_name in types_out:
        return
    cases: dict[str, dict[str, Any]] = {}
    for err_cls in error_classes:
        case_name = err_cls.kind or err_cls.__name__
        hints = _resolve_hints(err_cls)
        fields: dict[str, Any] = {}
        for fname, fann in hints.items():
            if fname in ("kind", "__byard_error__"):
                continue
            fields[fname] = _field_entry(fann, types_out)
        cases[case_name] = fields
    types_out[type_name] = {"error": cases}


def _answer_node(ann: Any, types_out: dict[str, dict[str, Any]]) -> str | None:
    if ann is None or ann is type(None):
        return None
    ranges: list[IntRange] = []
    text = _type_text_and_ranges(ann, types_out, ranges)
    return None if text == "" else text


def build_descriptor(target: Any) -> dict[str, Any]:
    """Builds the RFC-0080 §2 JSON descriptor dict for a `@controller` class or instance."""
    cls = target if isinstance(target, type) else type(target)
    meta: ControllerMeta | None = getattr(cls, "__byard_controller__", None)
    if meta is None:
        raise TypeError(f"{cls.__name__} is not decorated with @byard.controller")

    for need in meta.needs:
        if need not in _VALID_NEEDS:
            raise ValueError(f"invalid controller need `{need}`")

    types_out: dict[str, dict[str, Any]] = {}
    methods_out: dict[str, dict[str, Any]] = {}

    for attr_name, attr_val in cls.__dict__.items():
        mmeta: MethodMeta | None = getattr(attr_val, "__byard_method__", None)
        if mmeta is None:
            continue
        wire_name = mmeta.name or snake_to_camel(attr_name)
        sig = inspect.signature(attr_val)
        hints = _resolve_hints(attr_val)

        params: list[dict[str, Any]] = []
        for pname, param in sig.parameters.items():
            if pname == "self":
                continue
            ann = hints.get(pname, param.annotation)
            entry: dict[str, Any] = {"name": pname}
            entry.update(_type_members(ann, types_out))
            if pname in mmeta.secret:
                entry["secret"] = True
            params.append(entry)

        ret_ann = hints.get("return", sig.return_annotation)
        is_stream, item_ann = _stream_signature(attr_val, ret_ann, mmeta.mode)

        method_desc: dict[str, Any] = {}
        doc = (inspect.getdoc(attr_val) or "").strip()
        if doc:
            first_para = doc.split("\n\n", 1)[0].replace("\n", " ").strip()
            if first_para:
                method_desc["doc"] = first_para
        method_desc["params"] = params

        if is_stream:
            ans = _answer_node(item_ann, types_out)
            method_desc["each"] = ans
        else:
            method_desc["ok"] = _answer_node(ret_ann, types_out)

        if mmeta.err_type is not None:
            method_desc["err"] = _answer_node(mmeta.err_type, types_out)
        elif mmeta.errors:
            if len(mmeta.errors) == 1:
                err_name = mmeta.errors[0].__name__
                _register_error_type(err_name, [mmeta.errors[0]], types_out)
                method_desc["err"] = err_name
            else:
                err_name = f"{meta.name}{wire_name[:1].upper()}{wire_name[1:]}Error"
                _register_error_type(err_name, list(mmeta.errors), types_out)
                method_desc["err"] = err_name

        if mmeta.mode is not None:
            method_desc["mode"] = mmeta.mode

        methods_out[wire_name] = method_desc

    return {
        "format": list(FORMAT),
        "name": meta.name,
        "version": meta.version,
        "needs": sorted(set(meta.needs)),
        "types": types_out,
        "methods": methods_out,
    }
