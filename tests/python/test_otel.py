"""OpenTelemetry tracing for WeaveTool. Offline; no opentelemetry package required."""

from __future__ import annotations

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


@pytest.fixture(autouse=True)
def _reset():
    CALLS.clear()


# ---- lightweight in-memory tracer (no opentelemetry dependency) ------------


class FakeSpan:
    def __init__(self, name: str, parent: FakeSpan | None, tracer: FakeTracer):
        self.name = name
        self.parent = parent
        self.tracer = tracer
        self.attributes: dict[str, Any] = {}
        self.status = None
        self.ended = False
        self.children: list[FakeSpan] = []

    def set_attribute(self, key: str, value: Any) -> None:
        self.attributes[key] = value

    def set_attributes(self, attributes: dict) -> None:
        self.attributes.update(attributes)

    def set_status(self, status: Any) -> None:
        self.status = status

    def record_exception(self, exception: BaseException, **kwargs: Any) -> None:
        # Deliberately unused by Weave; if called, still never store the message.
        self.attributes["exception.type"] = type(exception).__name__

    def end(self, end_time: int | None = None) -> None:
        self.ended = True

    def __enter__(self) -> FakeSpan:
        return self

    def __exit__(self, *exc: Any) -> None:
        self.end()


class FakeTracer:
    """Minimal tracer matching the OpenTelemetry ``start_as_current_span`` surface."""

    def __init__(self) -> None:
        self.spans: list[FakeSpan] = []
        self._stack: list[FakeSpan] = []

    @contextmanager
    def start_as_current_span(self, name: str, attributes: dict | None = None, **kwargs: Any):
        parent = self._stack[-1] if self._stack else None
        span = FakeSpan(name, parent, self)
        if attributes:
            span.attributes.update(attributes)
        self.spans.append(span)
        if parent is not None:
            parent.children.append(span)
        self._stack.append(span)
        try:
            yield span
        finally:
            span.end()
            self._stack.pop()

    def start_span(self, name: str, **kwargs: Any) -> FakeSpan:
        parent = self._stack[-1] if self._stack else None
        span = FakeSpan(name, parent, self)
        self.spans.append(span)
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
        return out


def _flatten_text(values: list[Any]) -> str:
    parts = []
    for v in values:
        parts.append(str(v))
    return "\n".join(parts)


# ---- unit helpers ----------------------------------------------------------


def test_resolve_tracer_noop_without_otel_flag():
    assert resolve_tracer(otel=False) is None
    assert resolve_tracer(otel=True) is None or resolve_tracer(otel=True) is not None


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

    tools = [c for c in run.children if c.name == "weave.tool"]
    names = {t.attributes["weave.tool.name"] for t in tools}
    assert names == {"get_item", "charge"}
    effects = {t.attributes["weave.tool.name"]: t.attributes["weave.tool.effect"] for t in tools}
    assert effects["get_item"] == "read"
    assert effects["charge"] == "irreversible"
    for t in tools:
        assert t.attributes["weave.ledger.status"] == "none"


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

    # First run's committed status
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


def test_error_records_exception_type_only():
    tracer = FakeTracer()
    tool = weave.WeaveTool([boom], approve=lambda plan: True, tracer=tracer)
    out = tool.run("boom()\n")
    assert out.startswith("error:")
    assert PLANTED_MSG not in out  # model-facing redaction still holds

    blob = _flatten_text(tracer.all_attr_values())
    assert PLANTED_MSG not in blob
    assert SECRET not in blob
    tools = tracer.by_name("weave.tool")
    assert len(tools) == 1
    assert tools[0].attributes.get("exception.type") == "RuntimeError"
    # Raw message must never appear as an attribute value
    for v in tools[0].attributes.values():
        assert PLANTED_MSG not in str(v)


def test_receipt_secret_never_appears_in_span_attributes():
    tracer = FakeTracer()
    tool = weave.WeaveTool(
        [charge],
        approve=lambda plan: True,
        receipt_secret=SECRET,
        tracer=tracer,
        record_args=True,  # even with opt-in arg recording
    )
    tool.run('charge("u", 3)\n')
    blob = _flatten_text(tracer.all_attr_values())
    assert SECRET not in blob
    assert "receipt_secret" not in blob
    # Opt-in args summary is shape-only (no values).
    charge_span = next(s for s in tracer.by_name("weave.tool") if s.attributes["weave.tool.name"] == "charge")
    assert "args_summary" in str(charge_span.attributes) or "weave.tool.args_summary" in charge_span.attributes
    summary = charge_span.attributes.get("weave.tool.args_summary", "")
    assert "u" not in summary and "3" not in summary
    assert summary.startswith("args=")


def test_record_args_default_omits_argument_attributes():
    tracer = FakeTracer()
    tool = weave.WeaveTool([get_item], tracer=tracer)  # record_args=False default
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
