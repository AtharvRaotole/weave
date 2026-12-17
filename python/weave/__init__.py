"""Weave Python package. The runtime is the native extension."""

from weave._native import CancelToken, Engine, Run, Session, Speculation, declare
from weave.agent_tool import WeaveTool
from weave.errors import ToolError
from weave.governance import (
    AUDIT_CHAIN_GENESIS_HASH,
    ApprovalReceipt,
    AuditChainResult,
    CedarPolicy,
    IndeterminateWriteError,
    MemoryWriteLedger,
    OpaPolicy,
    PolicyDecision,
    PolicyRule,
    RulePolicy,
    SqliteWriteLedger,
    args_hash,
    compute_audit_entry_hash,
    evaluate_policy,
    idempotency_key,
    issue_receipt,
    plan_hash,
    verify_audit_chain_lines,
    verify_audit_log,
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
    "AUDIT_CHAIN_GENESIS_HASH",
    "ApprovalReceipt",
    "AuditChainResult",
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
    "compute_audit_entry_hash",
    "declare",
    "evaluate_policy",
    "idempotency_key",
    "issue_receipt",
    "plan_hash",
    "resolve_tracer",
    "verify_audit_chain_lines",
    "verify_audit_log",
    "verify_receipt",
]
