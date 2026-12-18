"""Optional OpenTelemetry tracing for WeaveTool.

Zero mandatory dependencies: when ``opentelemetry-api`` is not installed, every
helper no-ops. Hosts opt in with ``WeaveTool(..., otel=True)`` (auto-discovers
``opentelemetry.trace.get_tracer("weave")``) or ``tracer=...``.

Privacy by default: span attributes never carry raw tool arguments, return
values, secrets, ``receipt_secret``, or host exception messages. On error only
the exception **type name** is recorded (matching Weave's redaction model).
Pass ``record_args=True`` to attach a redacted argument summary; secrets are
still never recorded.

The real OpenTelemetry SDK defaults ``record_exception=True`` and
``set_status_on_exception=True`` on ``start_as_current_span``. Weave always
disables both so a re-raised host exception cannot attach ``exception.message``
or a stacktrace to the span. Host tools also run on worker threads that do not
inherit ``contextvars``; ``RunTracing`` therefore captures the ``weave.run``
context and passes it explicitly when starting ``weave.tool`` spans.
"""

from __future__ import annotations

import contextvars
import functools
import inspect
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

# Captured on the run thread while ``weave.run`` is active; tool wrappers on
# Rust worker threads attach child spans to this context explicitly.
_run_context_var: contextvars.ContextVar[Any | None] = contextvars.ContextVar(
    "weave_otel_run_context", default=None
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


def _accepts_kwarg(fn: Any, name: str) -> bool:
    """True when ``fn`` takes ``name`` or ``**kwargs`` (custom tracers may omit OTEL kwargs)."""
    try:
        params = inspect.signature(fn).parameters
    except (TypeError, ValueError):
        return True  # bound C / opaque callables: try the kwarg and fall back
    if name in params:
        return True
    return any(p.kind is inspect.Parameter.VAR_KEYWORD for p in params.values())


def _span_context(span: Any) -> Any | None:
    """Parent token for child spans: OTEL ``Context`` for real spans, else the span.

    Real SDK spans are wrapped with ``set_span_in_context`` so
    ``start_as_current_span(..., context=...)`` links the child. Custom /
    in-memory test spans (no valid ``get_span_context``) are returned as-is:
    ``set_span_in_context`` does not round-trip them through
    ``get_current_span`` (it yields an invalid ``NonRecordingSpan``), which
    would orphan ``weave.tool`` spans on worker threads that do not inherit
    ``contextvars``.
    """
    # Disabled tracing reaches here on every script. A no-op span cannot
    # produce an OTEL parent, so do not look up the optional module at all.
    if type(span) is NoOpSpan:
        return span
    try:
        from opentelemetry import context as otel_context  # type: ignore
        from opentelemetry import trace as otel_trace  # type: ignore
    except ImportError:
        return span

    get_sc = getattr(span, "get_span_context", None)
    if not callable(get_sc):
        return span
    try:
        sc = get_sc()
        if sc is None or not getattr(sc, "is_valid", False):
            if type(span) is not otel_trace.NonRecordingSpan:
                return span
            # An API tracer with no provider creates an invalid, but genuine
            # OTEL span. Its child API calls still require a Context object.
    except Exception:  # noqa: BLE001
        return span
    try:
        return otel_trace.set_span_in_context(span, otel_context.get_current())
    except Exception:  # noqa: BLE001
        return span


class RunTracing:
    """Per-``WeaveTool`` tracing helper. Disabled instances are cheap no-ops."""

    def __init__(self, tracer: Any | None = None, *, record_args: bool = False):
        self.tracer = tracer
        self.record_args = bool(record_args)
        self.enabled = tracer is not None
        # Snapshot of the active weave.run context for cross-thread tool spans.
        self._run_context: Any | None = None

    @classmethod
    def resolve(
        cls,
        *,
        otel: bool = False,
        tracer: Any = None,
        record_args: bool = False,
    ) -> RunTracing:
        return cls(resolve_tracer(otel=otel, tracer=tracer), record_args=record_args)

    def _start(
        self,
        name: str,
        attributes: Mapping[str, Any] | None = None,
        *,
        context: Any | None = None,
    ):
        if not self.enabled:
            return nullcontext(NoOpSpan())
        attrs = {k: _safe_attr(v) for k, v in (attributes or {}).items() if v is not None}
        # Privacy: never let the SDK attach exception.message / stacktrace on re-raise.
        kwargs: dict[str, Any] = {
            "attributes": attrs or None,
            "record_exception": False,
            "set_status_on_exception": False,
        }
        if context is not None:
            kwargs["context"] = context
        return self._call_start(name, kwargs)

    def _call_start(self, name: str, kwargs: dict[str, Any]):
        """Invoke ``start_as_current_span``, dropping unsupported kwargs for custom tracers."""
        start = self.tracer.start_as_current_span
        filtered = dict(kwargs)
        for key in ("record_exception", "set_status_on_exception", "context", "attributes"):
            if key in filtered and not _accepts_kwarg(start, key):
                # Still try once; opaque callables report True above. If TypeError,
                # peel kwargs until the call succeeds.
                pass
        try:
            return start(name, **filtered)
        except TypeError:
            # Custom / minimal tracers may reject unknown keyword arguments.
            for key in ("record_exception", "set_status_on_exception", "context", "attributes"):
                if key not in filtered:
                    continue
                retry = dict(filtered)
                retry.pop(key, None)
                try:
                    return start(name, **retry)
                except TypeError:
                    filtered = retry
            return start(name)

    @contextmanager
    def run_span(self) -> Iterator[Any]:
        """Root ``weave.run`` span for one script execution."""
        with self._start("weave.run") as span:
            previous = self._run_context
            captured = _span_context(span)
            self._run_context = captured
            token = _run_context_var.set(captured)
            try:
                yield span
            finally:
                _run_context_var.reset(token)
                self._run_context = previous

    @contextmanager
    def govern_span(self) -> Iterator[Any]:
        """Child ``weave.govern`` span covering policy, approval, and receipts."""
        # Govern runs on the same thread as weave.run, so ambient context is enough;
        # still pass the captured run context when present for consistency.
        with self._start("weave.govern", context=self._run_context) as span:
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
            # Prefer the instance snapshot (set on the run thread); fall back to
            # the contextvar for same-thread callers / nested tooling.
            parent_ctx = tracing._run_context
            if parent_ctx is None:
                parent_ctx = _run_context_var.get()
            with tracing._start("weave.tool", attributes=attributes, context=parent_ctx) as span:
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
