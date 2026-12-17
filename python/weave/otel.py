"""Optional OpenTelemetry tracing for WeaveTool.

Zero mandatory dependencies: when ``opentelemetry-api`` is not installed, every
helper no-ops. Hosts opt in with ``WeaveTool(..., otel=True)`` (auto-discovers
``opentelemetry.trace.get_tracer("weave")``) or ``tracer=...``.

Privacy by default: span attributes never carry raw tool arguments, return
values, secrets, ``receipt_secret``, or host exception messages. On error only
the exception **type name** is recorded (matching Weave's redaction model).
Pass ``record_args=True`` to attach a redacted argument summary; secrets are
still never recorded.
"""

from __future__ import annotations

import contextvars
import functools
from contextlib import contextmanager, nullcontext
from typing import Any, Callable, Iterator, Mapping

__all__ = [
    "NoOpSpan",
    "NoOpTracer",
    "RunTracing",
    "ledger_status_var",
    "resolve_tracer",
    "set_ledger_status",
]

# LedgerGuard (and hosts) publish the outcome of the current write call here so
# the tool span can set ``weave.ledger.status`` without coupling to OTEL.
ledger_status_var: contextvars.ContextVar[str] = contextvars.ContextVar(
    "weave_ledger_status", default="none"
)


def set_ledger_status(status: str) -> None:
    """Record ``committed`` / ``replayed`` / ``indeterminate`` / ``none`` for the active tool span."""
    ledger_status_var.set(status)


def resolve_tracer(*, otel: bool = False, tracer: Any = None) -> Any | None:
    """Return an explicit tracer, an auto-discovered one, or ``None`` (tracing off).

    ``otel=True`` imports ``opentelemetry.trace.get_tracer("weave")`` when the
    package is installed; missing OpenTelemetry is a silent no-op so CI and
    default installs stay dependency-free.
    """
    if tracer is not None:
        return tracer
    if not otel:
        return None
    try:
        from opentelemetry import trace  # type: ignore
    except ImportError:
        return None
    return trace.get_tracer("weave")


class NoOpSpan:
    """Span stand-in when OpenTelemetry is absent or tracing is disabled."""

    def set_attribute(self, key: str, value: Any) -> None:
        return None

    def set_attributes(self, attributes: Mapping[str, Any]) -> None:
        return None

    def set_status(self, status: Any) -> None:
        return None

    def record_exception(self, exception: BaseException, **kwargs: Any) -> None:
        return None

    def add_event(self, name: str, attributes: Mapping[str, Any] | None = None) -> None:
        return None

    def end(self, end_time: int | None = None) -> None:
        return None

    def __enter__(self) -> NoOpSpan:
        return self

    def __exit__(self, *exc: Any) -> None:
        return None


class NoOpTracer:
    """Tracer that yields :class:`NoOpSpan` contexts."""

    def start_as_current_span(self, name: str, **kwargs: Any) -> NoOpSpan:
        return NoOpSpan()

    def start_span(self, name: str, **kwargs: Any) -> NoOpSpan:
        return NoOpSpan()


def _safe_attr(value: Any) -> Any:
    """Coerce a value to an OpenTelemetry-friendly attribute (no nested secrets)."""
    if value is None or isinstance(value, (bool, int, float, str)):
        return value
    if isinstance(value, (list, tuple)):
        return [_safe_attr(v) for v in value]
    return str(type(value).__name__)


def _args_summary(args: tuple, kwargs: dict) -> str:
    """Compact, non-secret shape of a call (arity + kwarg names only)."""
    keys = ",".join(sorted(str(k) for k in kwargs))
    return f"args={len(args)};kwargs={keys}"


class RunTracing:
    """Per-``WeaveTool`` tracing helper. Disabled instances are cheap no-ops."""

    def __init__(self, tracer: Any | None = None, *, record_args: bool = False):
        self.tracer = tracer
        self.record_args = bool(record_args)
        self.enabled = tracer is not None

    @classmethod
    def resolve(
        cls,
        *,
        otel: bool = False,
        tracer: Any = None,
        record_args: bool = False,
    ) -> RunTracing:
        return cls(resolve_tracer(otel=otel, tracer=tracer), record_args=record_args)

    def _start(self, name: str, attributes: Mapping[str, Any] | None = None):
        if not self.enabled:
            return nullcontext(NoOpSpan())
        attrs = {k: _safe_attr(v) for k, v in (attributes or {}).items() if v is not None}
        return self.tracer.start_as_current_span(name, attributes=attrs or None)

    @contextmanager
    def run_span(self) -> Iterator[Any]:
        """Root ``weave.run`` span for one script execution."""
        with self._start("weave.run") as span:
            yield span

    @contextmanager
    def govern_span(self) -> Iterator[Any]:
        """Child ``weave.govern`` span covering policy, approval, and receipts."""
        with self._start("weave.govern") as span:
            yield span

    def wrap_tool(self, func: Callable) -> Callable:
        """Wrap a host tool so each call emits a ``weave.tool`` span."""
        if not self.enabled:
            return func

        meta = getattr(func, "__weave__", None) or {}
        effect = meta.get("effect") or "irreversible"
        name = getattr(func, "__name__", "tool")
        tracing = self

        @functools.wraps(func)
        def traced(*args, **kwargs):
            token = ledger_status_var.set("none")
            attributes = {
                "weave.tool.name": name,
                "weave.tool.effect": effect,
            }
            if tracing.record_args:
                attributes["weave.tool.args_summary"] = _args_summary(args, kwargs)
            with tracing._start("weave.tool", attributes=attributes) as span:
                try:
                    value = func(*args, **kwargs)
                except Exception as exc:
                    span.set_attribute("weave.ledger.status", ledger_status_var.get())
                    span.set_attribute("exception.type", type(exc).__name__)
                    _mark_error(span, type(exc).__name__)
                    raise
                else:
                    span.set_attribute("weave.ledger.status", ledger_status_var.get())
                    return value
                finally:
                    ledger_status_var.reset(token)

        # Preserve Weave metadata for effect / schema listing.
        if hasattr(func, "__weave__"):
            traced.__weave__ = func.__weave__  # type: ignore[attr-defined]
        if hasattr(func, "__weave_returns__"):
            traced.__weave_returns__ = func.__weave_returns__  # type: ignore[attr-defined]
        return traced

    def set_run_attributes(self, span: Any, **attrs: Any) -> None:
        if span is None:
            return
        for key, value in attrs.items():
            if value is not None:
                span.set_attribute(key, _safe_attr(value))


def _mark_error(span: Any, exception_type: str) -> None:
    """Record an error status with type name only (never the message)."""
    try:
        from opentelemetry.trace import Status, StatusCode  # type: ignore

        span.set_status(Status(StatusCode.ERROR, exception_type))
    except Exception:  # noqa: BLE001 - noop tracers / missing SDK
        try:
            span.set_status("ERROR")
        except Exception:  # noqa: BLE001
            pass
