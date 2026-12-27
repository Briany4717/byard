"""Decorators, error base class, and bounded numeric types for Byard controllers."""

from __future__ import annotations

import dataclasses
from dataclasses import dataclass
from typing import Any, Callable, Iterable, Sequence, TypeVar

T = TypeVar("T")

I64_MIN = -(1 << 63)
I64_MAX = (1 << 63) - 1


@dataclass(frozen=True)
class IntRange:
    """Inclusive bounds attached to an integer annotation."""

    min: int = I64_MIN
    max: int = I64_MAX


class _BoundedIntMeta(type):
    def __repr__(cls) -> str:
        return cls.__name__


class BoundedInt(int, metaclass=_BoundedIntMeta):
    """Base class for bounded integer annotations matching Rust integer types."""

    byard_range: IntRange = IntRange()


class U8(BoundedInt):
    byard_range = IntRange(0, 255)


class U16(BoundedInt):
    byard_range = IntRange(0, 65535)


class U32(BoundedInt):
    byard_range = IntRange(0, 4294967295)


class I8(BoundedInt):
    byard_range = IntRange(-128, 127)


class I16(BoundedInt):
    byard_range = IntRange(-32768, 32767)


class I32(BoundedInt):
    byard_range = IntRange(-2147483648, 2147483647)


class Duration(int):
    """Non-negative duration in milliseconds."""

    byard_is_duration: bool = True


def snake_to_camel(name: str) -> str:
    """Converts `snake_case` Python method names to `camelCase` Byld names."""
    if "_" not in name:
        return name
    parts = [p for p in name.split("_") if p]
    if not parts:
        return name
    head = parts[0]
    tail = "".join(p[:1].upper() + p[1:] for p in parts[1:])
    return head + tail


def record(cls: type[T]) -> type[T]:
    """Marks a class as a Byard record (wrapped with `dataclasses.dataclass`)."""
    dc = dataclasses.dataclass(cls)
    setattr(dc, "__byard_record__", True)
    return dc


class Error(Exception):
    """Base class for typed controller errors sent over RFC-0080."""

    __byard_error__: bool = True
    kind: str | None = None

    def __init__(self, message: str | None = None, **fields: Any) -> None:
        self.error_fields: dict[str, Any] = fields
        for key, value in fields.items():
            setattr(self, key, value)
        self.error_kind: str = self.kind or type(self).__name__
        if message is not None:
            self.error_message = message
        else:
            doc = (type(self).__doc__ or "").strip()
            if doc:
                try:
                    self.error_message = doc.format(**fields)
                except (KeyError, IndexError, ValueError):
                    self.error_message = doc
            elif fields:
                self.error_message = f"{self.error_kind}: {fields}"
            else:
                self.error_message = self.error_kind
        super().__init__(self.error_message)


@dataclass(frozen=True)
class MethodMeta:
    """Metadata attached by `@method`, `@read`, `@complete`, `@latest`, or `@state`."""

    name: str | None = None
    mode: str | None = None
    errors: tuple[type[Error], ...] = ()
    err_type: Any = None
    secret: frozenset[str] = frozenset()


def _tag_method(
    fn: Callable[..., Any],
    *,
    name: str | None = None,
    mode: str | None = None,
    errors: Sequence[type[Error]] = (),
    err: Any = None,
    secret: Iterable[str] = (),
) -> Callable[..., Any]:
    setattr(
        fn,
        "__byard_method__",
        MethodMeta(
            name=name,
            mode=mode,
            errors=tuple(errors),
            err_type=err,
            secret=frozenset(secret),
        ),
    )
    return fn


def method(
    fn: Callable[..., Any] | None = None,
    *,
    name: str | None = None,
    errors: Sequence[type[Error]] = (),
    err: Any = None,
    secret: Iterable[str] = (),
) -> Any:
    """Marks a method on a `@controller` class."""
    if fn is not None:
        return _tag_method(
            fn, name=name, mode=None, errors=errors, err=err, secret=secret
        )
    return lambda inner: _tag_method(
        inner, name=name, mode=None, errors=errors, err=err, secret=secret
    )


def read(
    fn: Callable[..., Any] | None = None,
    *,
    name: str | None = None,
    errors: Sequence[type[Error]] = (),
    secret: Iterable[str] = (),
) -> Any:
    """Marks a read-only method (cancelled immediately on app exit)."""
    if fn is not None:
        return _tag_method(fn, name=name, mode="read", errors=errors, secret=secret)
    return lambda inner: _tag_method(
        inner, name=name, mode="read", errors=errors, secret=secret
    )


def complete(
    fn: Callable[..., Any] | None = None,
    *,
    name: str | None = None,
    errors: Sequence[type[Error]] = (),
    secret: Iterable[str] = (),
) -> Any:
    """Marks a serialized method that finishes even if the view unmounts."""
    if fn is not None:
        return _tag_method(fn, name=name, mode="complete", errors=errors, secret=secret)
    return lambda inner: _tag_method(
        inner, name=name, mode="complete", errors=errors, secret=secret
    )


def latest(
    fn: Callable[..., Any] | None = None,
    *,
    name: str | None = None,
    errors: Sequence[type[Error]] = (),
    secret: Iterable[str] = (),
) -> Any:
    """Marks a stream where only the newest value matters when backpressured."""
    if fn is not None:
        return _tag_method(fn, name=name, mode="latest", errors=errors, secret=secret)
    return lambda inner: _tag_method(
        inner, name=name, mode="latest", errors=errors, secret=secret
    )


def state(
    fn: Callable[..., Any] | None = None,
    *,
    name: str | None = None,
    errors: Sequence[type[Error]] = (),
    secret: Iterable[str] = (),
) -> Any:
    """Marks a state stream (reopened automatically on controller restart)."""
    if fn is not None:
        return _tag_method(fn, name=name, mode="state", errors=errors, secret=secret)
    return lambda inner: _tag_method(
        inner, name=name, mode="state", errors=errors, secret=secret
    )


@dataclass(frozen=True)
class ControllerMeta:
    """Metadata attached by `@controller`."""

    name: str
    version: int
    needs: tuple[str, ...]


def controller(
    cls: type[T] | None = None,
    *,
    name: str | None = None,
    version: int = 1,
    needs: Sequence[str] = (),
) -> Any:
    """Marks a class as a Byard process controller."""

    def wrap(target: type[T]) -> type[T]:
        ctrl_name = name or target.__name__
        setattr(
            target,
            "__byard_controller__",
            ControllerMeta(name=ctrl_name, version=version, needs=tuple(needs)),
        )
        return target

    if cls is not None:
        return wrap(cls)
    return wrap
