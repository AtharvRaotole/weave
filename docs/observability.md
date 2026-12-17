# OpenTelemetry tracing

Weave can emit **structured OpenTelemetry spans** around each script run,
governance phase, and tool call. Tracing is **optional** and adds **no mandatory
runtime dependency**: without `opentelemetry-api`, every helper no-ops.

Related: [governance](governance.md), [privacy](privacy.md),
[production](production.md).

## Setup

```bash
pip install "weave-lang[otel]"   # opentelemetry-api>=1.20
# or: pip install opentelemetry-api
```

Configure an exporter in your host process as usual (OTLP, Jaeger, console, …).
Weave only needs a `Tracer`.

```python
import weave
from opentelemetry import trace
from opentelemetry.sdk.trace import TracerProvider
from opentelemetry.sdk.trace.export import BatchSpanProcessor, ConsoleSpanExporter

trace.set_tracer_provider(TracerProvider())
trace.get_tracer_provider().add_span_processor(
    BatchSpanProcessor(ConsoleSpanExporter())
)

@weave.declare(effect="read", arity=1)
def get_user(user_id: str) -> dict:
    return {"id": user_id}

# Auto-discover opentelemetry.trace.get_tracer("weave")
tool = weave.WeaveTool([get_user], otel=True)

# Or pass an explicit tracer (works with test doubles; no SDK required)
tool = weave.WeaveTool([get_user], tracer=trace.get_tracer("weave"))
```

`otel=True` with OpenTelemetry missing is a silent no-op (scripts still run).
Default construction (`WeaveTool([...])`) never traces.

## Spans

| Span | When | Parent |
| --- | --- | --- |
| `weave.run` | One `WeaveTool.run` / adapter invoke | root |
| `weave.govern` | Static plan load, policy, approval, receipt verify, ledger arm | `weave.run` |
| `weave.tool` | Each host tool invocation (including ledger replays) | `weave.run` |

Per-tool spans require in-process tools (the same constraint as `write_gate=` /
`write_ledger=`). Under `worker_pool=N`, run/govern spans still emit; tool
wrappers are skipped because they are not pickle-safe.

### `weave.run` attributes

| Attribute | Meaning |
| --- | --- |
| `weave.plan.hash` | SHA-256 of the normalized static plan |
| `weave.plan.may_write` | Whether the plan can perform a write |
| `weave.plan.call_count` | Number of planned call sites |
| `weave.policy.decision` | `allow` / `deny` / `require_approval` (when `policy=` is set) |
| `weave.policy.id` | Policy identifier when provided |
| `weave.approval.status` | `approved` / `denied` / `skipped` |
| `weave.receipt.signed` | Whether the approval receipt carried an HMAC signature |
| `weave.run.status` | `ok` / `error` / `denied` / `not_approved` |

### `weave.tool` attributes

| Attribute | Meaning |
| --- | --- |
| `weave.tool.name` | Declared tool name |
| `weave.tool.effect` | `pure` / `read` / `reversible` / `irreversible` |
| `weave.ledger.status` | `committed` / `replayed` / `indeterminate` / `none` |
| `exception.type` | Exception **type name** only, on failure |
| `weave.tool.args_summary` | Only when `record_args=True`: `args=N;kwargs=a,b` (no values) |

## Privacy guarantees

Matches Weave’s host-redaction model ([privacy](privacy.md)):

- **Never** attached by default: raw tool arguments, return values, secrets,
  `receipt_secret`, host exception **messages**, or tracebacks.
- On error, spans record `exception.type` (e.g. `RuntimeError`) only — the same
  information scripts see without `debug=True`.
- Weave starts every span with `record_exception=False` and
  `set_status_on_exception=False` so the OpenTelemetry SDK cannot attach
  `exception.message` / `exception.stacktrace` when a host exception is
  re-raised after Weave records the type name.
- `record_args=True` adds a **shape** summary (arity + keyword names), not
  argument values. Secrets and `receipt_secret` still never appear.
- Planted-secret coverage: `tests/python/test_otel.py` (FakeTracer mirrors SDK
  defaults; a real-SDK test runs when `opentelemetry-sdk` is installed).

## Span parentage across threads

Host tools often run on Rust worker threads that do not inherit Python
`contextvars`. Weave captures the `weave.run` context on the calling thread and
passes it as `context=` when starting `weave.tool` spans, so every tool span
shares `weave.run`'s `trace_id` and parent span id — including parallel reads.

## Testing without OpenTelemetry

Pass any object that implements `start_as_current_span(name, attributes=...)`
as a context manager (see the `FakeTracer` in `tests/python/test_otel.py`).
CI runs those tests with zero extra packages.

```bash
pytest tests/python/test_otel.py
```
