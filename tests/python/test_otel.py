"""OpenTelemetry tracing for WeaveTool. Offline; no opentelemetry package required.

``FakeTracer`` mirrors the real SDK defaults (``record_exception=True``,
``set_status_on_exception=True``) and uses ``contextvars`` for the current span
so cross-thread tool calls do not accidentally inherit a parent. That catches
privacy and hierarchy regressions without installing ``opentelemetry-sdk``.
A separate test exercises the real SDK when it is available.
"""

from __future__ import annotations

import contextvars
import json
import traceback
import uuid
from contextlib import contextmanager
from typing import Any

import pytest

import weave
from weave.governance import MemoryWriteLedger, PolicyRule, RulePolicy
from weave.otel import NoOpSpan, NoOpTracer, RunTracing, resolve_tracer


CALLS: list = []
SECRET = "sk-PLANTED-otel-receipt-secret"
PLANTED_MSG = "planted-host-exception-otel-secret"


@weave.declare(effect="read", arity=1)
def get_item(item_id: str) -> dict:
    """Load an item."""
    CALLS.append(("get_item", item_id))
    return {"id": item_id, "ok": True}


@weave.declare(effect="irreversible", arity=2)
def charge(user_id: str, cents: int) -> dict:
    """Charge a user."""
    CALLS.append(("charge", user_id, cents))
    return {"charged": cents, "user_id": user_id}


@weave.declare(effect="irreversible")
def boom(msg: str = PLANTED_MSG) -> str:
    """Raise a host exception that must not leak into spans."""
    CALLS.append(("boom", msg))
    raise RuntimeError(msg)


@weave.declare(effect="read", arity=1)
def get_a(item_id: str) -> dict:
    CALLS.append(("get_a", item_id))
    return {"id": item_id}


@weave.declare(effect="read", arity=1)
def get_b(item_id: str) -> dict:
    CALLS.append(("get_b", item_id))
    return {"id": item_id}


@pytest.fixture(autouse=True)
def _reset():
    CALLS.clear()


# ---- FakeTracer: mirrors real OTEL defaults + contextvars ------------------


_fake_current: contextvars.ContextVar[FakeSpan | None] = contextvars.ContextVar(
    "fake_otel_current", default=None
)


class FakeSpan:
    def __init__(
        self,
        name: str,
        parent: FakeSpan | None,
        tracer: FakeTracer,
        *,
        trace_id: str,
        span_id: str,
    ):
        self.name = name
        self.parent = parent
        self.tracer = tracer
        self.trace_id = trace_id
        self.span_id = span_id
        self.parent_span_id = parent.span_id if parent is not None else None
        self.attributes: dict[str, Any] = {}
        self.events: list[dict[str, Any]] = []
        self.status = None
        self.ended = False
        self.children: list[FakeSpan] = []
        # Mirrors start_as_current_span kwargs (not the record_exception method).
        self.auto_record_exception = True
        self.auto_set_status_on_exception = True

    def set_attribute(self, key: str, value: Any) -> None:
        self.attributes[key] = value

    def set_attributes(self, attributes: dict) -> None:
        self.attributes.update(attributes)

    def set_status(self, status: Any) -> None:
        self.status = status

    def record_exception(self, exception: BaseException, **kwargs: Any) -> None:
        # Real SDK attaches message + stacktrace. FakeTracer does the same so
        # tests fail if Weave forgets to disable automatic recording.
        self.events.append(
            {
                "name": "exception",
                "attributes": {
                    "exception.type": type(exception).__name__,
                    "exception.message": str(exception),
                    "exception.stacktrace": "".join(
                        traceback.format_exception(type(exception), exception, exception.__traceback__)
                    ),
                },
            }
        )

    def add_event(self, name: str, attributes: dict | None = None) -> None:
        self.events.append({"name": name, "attributes": dict(attributes or {})})

    def end(self, end_time: int | None = None) -> None:
        self.ended = True

    def __enter__(self) -> FakeSpan:
        return self

    def __exit__(self, exc_type, exc, tb) -> None:
        if exc is not None:
            if self.auto_record_exception:
                self.record_exception(exc)
            if self.auto_set_status_on_exception:
                self.status = "ERROR"
        self.end()


class FakeTracer:
    """In-memory tracer that matches OpenTelemetry SDK defaults.

    * ``record_exception`` / ``set_status_on_exception`` default to ``True``.
    * Current span is stored in a ``contextvars.ContextVar`` (not a shared list),
      so a worker thread without an explicit ``context=`` sees ``parent=None``.
    """

    def __init__(self) -> None:
        self.spans: list[FakeSpan] = []

    def _parent_from_context(self, context: Any) -> FakeSpan | None:
        if context is None:
            return _fake_current.get()
        if isinstance(context, FakeSpan):
            return context
        # Real OTEL context that may carry our FakeSpan (when api is installed).
        try:
            from opentelemetry import trace as otel_trace  # type: ignore

            span = otel_trace.get_current_span(context)
            if isinstance(span, FakeSpan):
                return span
        except Exception:  # noqa: BLE001
            pass
        try:
            items = context.items() if hasattr(context, "items") else ()
            for _, value in items:
                if isinstance(value, FakeSpan):
                    return value
        except Exception:  # noqa: BLE001
            pass
        return getattr(context, "span", None) or _fake_current.get()

    @contextmanager
    def start_as_current_span(
        self,
        name: str,
        attributes: dict | None = None,
        context: Any | None = None,
        record_exception: bool = True,
        set_status_on_exception: bool = True,
        **kwargs: Any,
    ):
        parent = self._parent_from_context(context)
        trace_id = parent.trace_id if parent is not None else uuid.uuid4().hex
        span = FakeSpan(
            name,
            parent,
            self,
            trace_id=trace_id,
            span_id=uuid.uuid4().hex[:16],
        )
        span.auto_record_exception = record_exception
        span.auto_set_status_on_exception = set_status_on_exception
        if attributes:
            span.attributes.update(attributes)
        self.spans.append(span)
        if parent is not None:
            parent.children.append(span)
        token = _fake_current.set(span)
        try:
            yield span
        except Exception as exc:
            if record_exception:
                # Attach the secret-bearing message the way the real SDK does.
                span.record_exception(exc)
            if set_status_on_exception:
                span.status = "ERROR"
            raise
        finally:
            span.end()
            _fake_current.reset(token)

    def start_span(self, name: str, context: Any | None = None, **kwargs: Any) -> FakeSpan:
        parent = self._parent_from_context(context)
        trace_id = parent.trace_id if parent is not None else uuid.uuid4().hex
        span = FakeSpan(
            name,
            parent,
            self,
            trace_id=trace_id,
            span_id=uuid.uuid4().hex[:16],
        )
        self.spans.append(span)
        if parent is not None:
            parent.children.append(span)
        return span

    def roots(self) -> list[FakeSpan]:
        return [s for s in self.spans if s.parent is None]

    def by_name(self, name: str) -> list[FakeSpan]:
        return [s for s in self.spans if s.name == name]

    def all_attr_values(self) -> list[Any]:
        out: list[Any] = []
        for span in self.spans:
            out.extend(span.attributes.values())
            if span.status is not None:
                out.append(span.status)
            for event in span.events:
                out.append(event.get("name"))
                out.extend((event.get("attributes") or {}).values())
        return out


def _flatten_text(values: list[Any]) -> str:
    return "\n".join(str(v) for v in values)


def _assert_no_planted_secrets(tracer: FakeTracer) -> None:
    blob = _flatten_text(tracer.all_attr_values())
    assert PLANTED_MSG not in blob
    assert SECRET not in blob
    for span in tracer.spans:
        for event in span.events:
            attrs = event.get("attributes") or {}
            for key, value in attrs.items():
                assert PLANTED_MSG not in str(value), f"leak in {span.name} event.{key}"
                assert SECRET not in str(value), f"leak in {span.name} event.{key}"


# ---- unit helpers ----------------------------------------------------------


def test_resolve_tracer_noop_without_otel_flag():
    assert resolve_tracer(otel=False) is None


def test_resolve_tracer_otel_true_without_api(monkeypatch):
    import builtins

    real_import = builtins.__import__

    def blocked(name, *args, **kwargs):
        if name == "opentelemetry" or name.startswith("opentelemetry."):
            raise ImportError("blocked for test")
        return real_import(name, *args, **kwargs)

    monkeypatch.setattr(builtins, "__import__", blocked)
    assert resolve_tracer(otel=True) is None


def test_api_only_noop_tracer_does_not_break_tool_execution(monkeypatch):
    trace = pytest.importorskip("opentelemetry.trace")
    monkeypatch.setattr(trace, "get_tracer", lambda _name: trace.NoOpTracer())
    tool = weave.WeaveTool([get_item], otel=True)
    assert tool.run('print(get_item("synthetic")["id"])') == "synthetic\n"


def test_resolve_tracer_prefers_explicit():
    tracer = FakeTracer()
    assert resolve_tracer(otel=True, tracer=tracer) is tracer


def test_noop_tracer_and_disabled_run_tracing():
    tracing = RunTracing(None)
    assert tracing.enabled is False
    with tracing.run_span() as span:
        assert isinstance(span, NoOpSpan)
        span.set_attribute("weave.plan.hash", "x")
    noop = NoOpTracer()
    with noop.start_as_current_span("weave.run") as span:
        span.set_attribute("k", "v")
        span.set_status("ERROR")
        span.end()


@pytest.mark.parametrize("requested", [False, True])
def test_disabled_handle_does_not_probe_optional_otel(monkeypatch, requested):
    import builtins

    original_import = builtins.__import__
    attempted = []

    def track(name, *args, **kwargs):
        if name == "opentelemetry" or name.startswith("opentelemetry."):
            attempted.append(name)
            raise ImportError("blocked for test")
        return original_import(name, *args, **kwargs)

    monkeypatch.setattr(builtins, "__import__", track)
    tool = weave.WeaveTool([get_item], otel=requested)
    assert attempted == (["opentelemetry"] if requested else [])
    attempted.clear()
    call = {
        "id": "test",
        "function": {
            "name": "run_weave",
            "arguments": json.dumps({"source": 'print(get_item("synthetic")["id"])'}),
        },
    }
    result = tool.handle(call)
    assert result == {"role": "tool", "tool_call_id": "test", "content": "synthetic\n"}
    assert attempted == []


def test_tracing_disabled_is_backward_compatible():
    """Default WeaveTool (no otel/tracer) behaves exactly as before."""
    tool = weave.WeaveTool([get_item, charge], approve=lambda plan: True)
    out = tool.run('print(get_item("a")["id"])\nprint(charge("u", 1))\n')
    assert "a" in out and CALLS == [("get_item", "a"), ("charge", "u", 1)]
    assert tool._tracing.enabled is False


# ---- span hierarchy and attributes -----------------------------------------


def test_span_hierarchy_run_govern_and_tools():
    tracer = FakeTracer()
    policy = RulePolicy(
        [PolicyRule(effect="allow", effects=frozenset({"read", "irreversible"}))],
        default="deny",
        policy_id="payments-v1",
    )
    tool = weave.WeaveTool(
        [get_item, charge],
        policy=policy,
        approve=lambda plan: True,
        receipt_secret=SECRET,
        tracer=tracer,
    )
    out = tool.run('print(get_item("x")["id"])\nprint(charge("u", 50)["charged"])\n')
    assert "x" in out and "50" in out

    roots = tracer.roots()
    assert len(roots) == 1
    run = roots[0]
    assert run.name == "weave.run"
    child_names = [c.name for c in run.children]
    assert child_names[0] == "weave.govern"
    assert child_names.count("weave.tool") == 2

    assert run.attributes["weave.plan.may_write"] is True
    assert run.attributes["weave.plan.call_count"] == 2
    assert isinstance(run.attributes["weave.plan.hash"], str)
    assert len(run.attributes["weave.plan.hash"]) == 64
    assert run.attributes["weave.policy.decision"] == "allow"
    assert run.attributes["weave.policy.id"] == "payments-v1"
    assert run.attributes["weave.approval.status"] == "approved"
    assert run.attributes["weave.receipt.signed"] is True
    assert run.attributes["weave.run.status"] == "ok"

    govern = run.children[0]
    assert govern.attributes["weave.policy.decision"] == "allow"
    assert govern.attributes["weave.receipt.signed"] is True
    assert govern.trace_id == run.trace_id
    assert govern.parent_span_id == run.span_id

    tools = [c for c in run.children if c.name == "weave.tool"]
    names = {t.attributes["weave.tool.name"] for t in tools}
    assert names == {"get_item", "charge"}
    effects = {t.attributes["weave.tool.name"]: t.attributes["weave.tool.effect"] for t in tools}
    assert effects["get_item"] == "read"
    assert effects["charge"] == "irreversible"
    for t in tools:
        expected = "committed" if t.attributes["weave.tool.name"] == "charge" else "none"
        assert t.attributes["weave.ledger.status"] == expected
        assert t.trace_id == run.trace_id
        assert t.parent_span_id == run.span_id


def test_parallel_tool_spans_share_run_trace():
    """Independent reads run on worker threads; they must stay under weave.run."""
    tracer = FakeTracer()
    tool = weave.WeaveTool([get_a, get_b], tracer=tracer)
    # Two independent calls → scheduler may run them on separate threads.
    out = tool.run('print(get_a("1")["id"])\nprint(get_b("2")["id"])\n')
    assert "1" in out and "2" in out

    run = tracer.roots()[0]
    tools = tracer.by_name("weave.tool")
    assert len(tools) == 2
    for t in tools:
        assert t.trace_id == run.trace_id, (t.trace_id, run.trace_id, t.parent)
        assert t.parent_span_id == run.span_id
        assert t.parent is run


def test_ledger_replay_sets_span_status():
    tracer = FakeTracer()
    ledger = MemoryWriteLedger()
    tool = weave.WeaveTool(
        [charge],
        approve=lambda plan: True,
        write_ledger=ledger,
        run_id="job-1",
        tracer=tracer,
    )
    src = 'print(charge("u", 10))\n'
    assert "charged" in tool.run(src)
    assert CALLS == [("charge", "u", 10)]

    tracer.spans.clear()
    CALLS.clear()
    assert "charged" in tool.run(src)  # replayed; host tool not called again
    assert CALLS == []

    tools = tracer.by_name("weave.tool")
    assert len(tools) == 1
    assert tools[0].attributes["weave.tool.name"] == "charge"
    assert tools[0].attributes["weave.ledger.status"] == "replayed"

    tracer2 = FakeTracer()
    ledger2 = MemoryWriteLedger()
    tool2 = weave.WeaveTool(
        [charge],
        approve=lambda plan: True,
        write_ledger=ledger2,
        run_id="job-2",
        tracer=tracer2,
    )
    tool2.run(src)
    committed = tracer2.by_name("weave.tool")
    assert committed[0].attributes["weave.ledger.status"] == "committed"


def test_policy_deny_records_decision_without_tool_spans():
    tracer = FakeTracer()
    policy = RulePolicy(
        [PolicyRule(effect="deny", tools={"charge"}, reason="no charges")],
        default="allow",
        policy_id="deny-charges",
    )
    tool = weave.WeaveTool([charge], policy=policy, tracer=tracer)
    out = tool.run('charge("u", 1)\n')
    assert out.startswith("[policy denied]")
    assert CALLS == []

    run = tracer.roots()[0]
    assert run.attributes["weave.policy.decision"] == "deny"
    assert run.attributes["weave.policy.id"] == "deny-charges"
    assert run.attributes["weave.run.status"] == "denied"
    assert tracer.by_name("weave.tool") == []


def test_error_records_exception_type_only_no_sdk_event_leak():
    """FakeTracer defaults record_exception=True; Weave must disable it."""
    tracer = FakeTracer()
    tool = weave.WeaveTool([boom], approve=lambda plan: True, tracer=tracer)
    out = tool.run("boom()\n")
    assert out.startswith("error:")
    assert PLANTED_MSG not in out

    _assert_no_planted_secrets(tracer)
    tools = tracer.by_name("weave.tool")
    assert len(tools) == 1
    assert tools[0].attributes.get("exception.type") == "RuntimeError"
    # No exception events with raw messages (SDK auto-record must be off).
    for event in tools[0].events:
        assert event.get("name") != "exception" or PLANTED_MSG not in str(
            event.get("attributes")
        )
    assert not any(e.get("name") == "exception" for e in tools[0].events)


def test_fake_tracer_would_leak_without_weave_flags():
    """Guard the FakeTracer itself: defaults must match the real SDK."""
    tracer = FakeTracer()
    with pytest.raises(RuntimeError, match=PLANTED_MSG):
        with tracer.start_as_current_span("probe"):
            raise RuntimeError(PLANTED_MSG)
    events = tracer.spans[0].events
    assert events and events[0]["name"] == "exception"
    assert PLANTED_MSG in events[0]["attributes"]["exception.message"]


def test_receipt_secret_never_appears_in_span_attributes():
    tracer = FakeTracer()
    tool = weave.WeaveTool(
        [charge],
        approve=lambda plan: True,
        receipt_secret=SECRET,
        tracer=tracer,
        record_args=True,
    )
    tool.run('charge("u", 3)\n')
    _assert_no_planted_secrets(tracer)
    charge_span = next(
        s for s in tracer.by_name("weave.tool") if s.attributes["weave.tool.name"] == "charge"
    )
    summary = charge_span.attributes.get("weave.tool.args_summary", "")
    assert "u" not in summary and "3" not in summary
    assert summary.startswith("args=")


def test_record_args_default_omits_argument_attributes():
    tracer = FakeTracer()
    tool = weave.WeaveTool([get_item], tracer=tracer)
    tool.run('print(get_item("secret-id-xyz"))\n')
    for span in tracer.by_name("weave.tool"):
        assert "weave.tool.args_summary" not in span.attributes
        assert "secret-id-xyz" not in _flatten_text(list(span.attributes.values()))


def test_otel_true_without_package_is_silent_noop(monkeypatch):
    """``otel=True`` must not fail when opentelemetry is absent."""
    import builtins

    real_import = builtins.__import__

    def blocked(name, *args, **kwargs):
        if name == "opentelemetry" or name.startswith("opentelemetry."):
            raise ImportError("blocked for test")
        return real_import(name, *args, **kwargs)

    monkeypatch.setattr(builtins, "__import__", blocked)
    assert resolve_tracer(otel=True) is None
    tool = weave.WeaveTool([get_item], otel=True)
    assert tool._tracing.enabled is False
    assert tool.run('print(get_item("a")["id"])\n') == "a\n"


def test_tracing_only_does_not_issue_receipts_or_change_reads():
    """Enabling a tracer without governance must not alter execution semantics."""
    tracer = FakeTracer()
    tool = weave.WeaveTool([get_item], tracer=tracer)
    assert tool.run('print(get_item("z")["id"])\n') == "z\n"
    assert tool.last_receipt is None
    run = tracer.roots()[0]
    assert run.attributes["weave.run.status"] == "ok"
    assert run.attributes["weave.plan.may_write"] is False
    assert run.attributes["weave.approval.status"] == "skipped"
    assert run.attributes["weave.receipt.signed"] is False
    assert any(c.name == "weave.govern" for c in run.children)
    assert any(
        c.name == "weave.tool" and c.attributes["weave.tool.name"] == "get_item"
        for c in run.children
    )


# ---- real OpenTelemetry SDK regression (optional) --------------------------


def _sdk_available() -> bool:
    try:
        import opentelemetry.sdk.trace  # noqa: F401
        import opentelemetry.sdk.trace.export  # noqa: F401

        return True
    except ImportError:
        return False


@pytest.mark.skipif(not _sdk_available(), reason="opentelemetry-sdk not installed")
def test_real_sdk_no_exception_message_leak_and_parent_linkage():
    from opentelemetry.sdk.trace import TracerProvider
    from opentelemetry.sdk.trace.sampling import ALWAYS_ON
    from opentelemetry.sdk.trace.export import SimpleSpanProcessor
    from opentelemetry.sdk.trace.export.in_memory_span_exporter import InMemorySpanExporter

    exporter = InMemorySpanExporter()
    provider = TracerProvider(sampler=ALWAYS_ON)
    provider.add_span_processor(SimpleSpanProcessor(exporter))
    try:
        tracer = provider.get_tracer("weave-test")
        tool = weave.WeaveTool(
            [get_a, get_b, boom],
            approve=lambda plan: True,
            tracer=tracer,
        )

        # Parallel-friendly reads first (hierarchy under weave.run).
        out = tool.run('print(get_a("1")["id"])\nprint(get_b("2")["id"])\n')
        assert "1" in out and "2" in out
        spans = exporter.get_finished_spans()
        by_name = {}
        for s in spans:
            by_name.setdefault(s.name, []).append(s)
        assert "weave.run" in by_name
        run = by_name["weave.run"][0]
        tools = by_name.get("weave.tool", [])
        assert len(tools) == 2
        for t in tools:
            assert t.context.trace_id == run.context.trace_id
            assert t.parent is not None
            assert t.parent.span_id == run.context.span_id

        exporter.clear()

        # Host exception must not appear in attributes or events.
        err_out = tool.run("boom()\n")
        assert err_out.startswith("error:")
        assert PLANTED_MSG not in err_out
        secret_blob = []
        for s in exporter.get_finished_spans():
            for key, value in (s.attributes or {}).items():
                secret_blob.append(f"{key}={value}")
            for event in s.events:
                secret_blob.append(event.name)
                for key, value in (event.attributes or {}).items():
                    secret_blob.append(f"{key}={value}")
        flat = "\n".join(secret_blob)
        assert PLANTED_MSG not in flat
        assert "exception.stacktrace" not in flat or PLANTED_MSG not in flat
        # Explicit: no exception event carrying the planted message.
        for s in exporter.get_finished_spans():
            for event in s.events:
                if event.name == "exception":
                    msg = (event.attributes or {}).get("exception.message", "")
                    assert PLANTED_MSG not in str(msg)
                    stack = (event.attributes or {}).get("exception.stacktrace", "")
                    assert PLANTED_MSG not in str(stack)
    finally:
        provider.shutdown()
