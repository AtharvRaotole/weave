"""Weave Python package. The runtime is the native extension."""

from weave._native import CancelToken, Engine, Run, Session, Speculation, declare
from weave.agent_tool import WeaveTool
from weave.errors import ToolError
from weave.governance import (
    ApprovalReceipt,
    CedarPolicy,
    IndeterminateWriteError,
    MemoryWriteLedger,
    OpaPolicy,
    PolicyDecision,
    PolicyRule,
    RulePolicy,
    SqliteWriteLedger,
    args_hash,
    evaluate_policy,
    idempotency_key,
    issue_receipt,
    plan_hash,
    verify_receipt,
)
from weave.otel import NoOpSpan, NoOpTracer, RunTracing, resolve_tracer
from weave.workers import WorkerLimits

try:
    from importlib.metadata import PackageNotFoundError, version

    __version__ = version("weave-lang")  # distribution name; import name is `weave`
except PackageNotFoundError:  # running from a source tree without an install
    __version__ = "0.0.0"

__all__ = [
    "ApprovalReceipt",
    "CancelToken",
    "CedarPolicy",
    "Engine",
    "IndeterminateWriteError",
    "MemoryWriteLedger",
    "NoOpSpan",
    "NoOpTracer",
    "OpaPolicy",
    "PolicyDecision",
    "PolicyRule",
    "RulePolicy",
    "Run",
    "RunTracing",
    "Session",
    "Speculation",
    "SqliteWriteLedger",
    "ToolError",
    "WeaveTool",
    "WorkerLimits",
    "__version__",
    "args_hash",
    "declare",
    "evaluate_policy",
    "idempotency_key",
    "issue_receipt",
    "plan_hash",
    "resolve_tracer",
    "verify_receipt",
]
