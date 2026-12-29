"""Effect-scoped capabilities for host tools.

Each call receives a capability that names the declared effect. A backend
that checks the capability can refuse a write from a read-labeled tool.
A backend that ignores the capability is still the host's responsibility.
"""

from __future__ import annotations

import contextvars
import functools
from typing import Any, Callable

_CAPABILITY: contextvars.ContextVar[dict[str, Any] | None] = contextvars.ContextVar(
    "weave_capability", default=None
)
_OBSERVED_WRITES: contextvars.ContextVar[list[str] | None] = contextvars.ContextVar(
    "weave_observed_writes", default=None
)


def current_capability() -> dict[str, Any] | None:
    """Capability for the tool call currently running, or None."""
    return _CAPABILITY.get()


def note_write(detail: str = "write") -> None:
    """Host hook: record that the current tool performed a write."""
    observed = _OBSERVED_WRITES.get()
    if observed is not None:
        observed.append(detail)
    cap = _CAPABILITY.get()
    if cap is not None and cap.get("effect") in ("pure", "read"):
        raise PermissionError(
            f"tool {cap.get('tool')} is labeled {cap.get('effect')} but attempted a write"
        )


def wrap_with_capability(func: Callable) -> Callable:
    meta = getattr(func, "__weave__", None) or {}
    effect = meta.get("effect") or "irreversible"
    name = getattr(func, "__name__", "tool")

    @functools.wraps(func)
    def wrapped(*args, **kwargs):
        token = _CAPABILITY.set({"tool": name, "effect": effect})
        observed: list[str] = []
        observed_token = _OBSERVED_WRITES.set(observed)
        try:
            result = func(*args, **kwargs)
            if effect in ("pure", "read") and observed:
                raise PermissionError(
                    f"tool {name} is labeled {effect} but recorded a write"
                )
            return result
        finally:
            _OBSERVED_WRITES.reset(observed_token)
            _CAPABILITY.reset(token)

    wrapped.__weave__ = meta  # type: ignore[attr-defined]
    return wrapped
