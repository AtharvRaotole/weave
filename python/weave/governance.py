"""Pre-execution governance: plan-level policy, approval receipts, write ledger.

Standard library only for the core path. OPA and Cedar adapters are optional and
fail closed; they never import third-party packages unless the host supplies an
evaluator or those packages are already installed.
"""

from __future__ import annotations

import errno
import hashlib
import hmac
import json
import os
import re
import sqlite3
import stat
import threading
import urllib.error
import urllib.request
from collections.abc import Sequence
from dataclasses import dataclass, field
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any, Callable, Iterable, Literal, Mapping, Protocol, runtime_checkable

from weave.errors import ToolError, describe_exception

__all__ = [
    "AUDIT_CHAIN_GENESIS_HASH",
    "MAX_CHECKPOINT_LINE_BYTES",
    "MAX_HEAD_ANCHOR_BYTES",
    "MAX_POLICY_BYTES",
    "ApprovalReceipt",
    "AuditAnchor",
    "AuditChainResult",
    "CedarPolicy",
    "IndeterminateWriteError",
    "MemoryWriteLedger",
    "OpaPolicy",
    "Policy",
    "PolicyDecision",
    "PolicyReport",
    "PolicyRule",
    "RulePolicy",
    "SqliteWriteLedger",
    "WriteLedger",
    "WriteRecord",
    "args_hash",
    "canonical_json",
    "compute_audit_entry_hash",
    "evaluate_policy",
    "format_audit_anchor",
    "idempotency_key",
    "issue_receipt",
    "load_policy_file",
    "parse_checkpoint_anchor_bytes",
    "parse_head_anchor_bytes",
    "parse_policy_bytes",
    "parse_policy_str",
    "plan_hash",
    "policy_digest",
    "verify_audit_chain_lines",
    "verify_audit_log",
    "verify_receipt",
]

# Genesis ``prev_hash`` for the first audit entry (``seq == 1``). Matches Rust
# ``weave::governance::AUDIT_CHAIN_GENESIS_HASH``.
AUDIT_CHAIN_GENESIS_HASH = (
    "sha256:0000000000000000000000000000000000000000000000000000000000000000"
)

# External audit-chain head / checkpoint anchor file caps (parity with Rust
# ``weave::governance::audit_anchor``). Checkpoint files are streamed with a
# per-line cap only — there is no whole-file size limit.
MAX_HEAD_ANCHOR_BYTES = 4096
MAX_CHECKPOINT_LINE_BYTES = 64 * 1024

_AUDIT_MAX_LINE_BYTES = 1_048_576
# Match serde_json's default recursion budget, counting the root object.
_AUDIT_MAX_DEPTH = 127
_AUDIT_DECISIONS = frozenset({"allowed", "denied", "error"})
_SHA256_HEX_LEN = 64
_ASCII_WHITESPACE = frozenset(" \t\n\r\v\f")

EffectName = Literal["pure", "read", "reversible", "irreversible"]
PolicyEffect = Literal["allow", "deny", "require_approval"]
WriteStatus = Literal["pending", "committed", "failed", "indeterminate"]

_WRITE_EFFECTS = frozenset({"reversible", "irreversible"})
_POLICY_EFFECTS = frozenset({"allow", "deny", "require_approval"})
_WRITE_STATUSES = frozenset({"pending", "committed", "failed", "indeterminate"})


# ---- hashing / canonical JSON ----------------------------------------------


def canonical_json(data: Any) -> bytes:
    """Deterministic UTF-8 JSON with sorted object keys. Rejects non-JSON types."""

    def validate(item: Any) -> None:
        if type(item) is dict:
            for key, value in item.items():
                if type(key) is not str:
                    raise ValueError("expected string keys")
                validate(value)
        elif type(item) is list:
            for value in item:
                validate(value)
        elif item is not None and type(item) not in (str, int, float, bool):
            raise ValueError("expected JSON data")

    validate(data)
    return json.dumps(
        data, sort_keys=True, ensure_ascii=False, allow_nan=False, separators=(",", ":")
    ).encode("utf-8")


def _sha256_hex(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def args_hash(args: Any) -> str:
    """SHA-256 of canonical JSON for tool arguments (or a JSON-safe snapshot)."""
    try:
        return _sha256_hex(canonical_json(args))
    except (TypeError, ValueError):
        return _sha256_hex(canonical_json({"_repr": repr(args)}))


def _normalized_plan_calls(plan: Mapping[str, Any]) -> list[dict]:
    """Stable projection of a static plan used for hashing and receipts."""
    calls = plan.get("calls") or []
    if not isinstance(calls, list):
        raise ValueError("plan.calls must be a list")
    rows = []
    for call in calls:
        if not isinstance(call, Mapping):
            raise ValueError("plan call must be an object")
        rows.append(
            {
                "tool": call.get("tool"),
                "effect": call.get("effect"),
                "min_count": call.get("min_count"),
                "max_count": call.get("max_count"),
                "args": call.get("args"),
                "writes": call.get("writes"),
                "line": call.get("line"),
                "col": call.get("col"),
                "id": call.get("id"),
            }
        )
    return rows


def plan_hash(plan: Mapping[str, Any]) -> str:
    """Canonical SHA-256 over normalized tool calls of a static plan."""
    payload = {
        "calls": _normalized_plan_calls(plan),
        "may_write": bool(plan.get("may_write")),
        "max_effect": plan.get("max_effect"),
        "min_calls": plan.get("min_calls"),
        "max_calls": plan.get("max_calls"),
    }
    return _sha256_hex(canonical_json(payload))


def idempotency_key(
    *,
    plan_hash_value: str,
    call_index: int,
    tool_name: str,
    arguments_hash: str,
    run_id: str | None = None,
) -> str:
    """Deterministic ledger key.

    With ``run_id``, the key is ``{run_id}:{call_index}`` so a job can retry the
    same script after a crash. Rows still store ``plan_hash``, ``tool_name`` and
    ``args_hash``; :class:`LedgerGuard` verifies those on every hit so a later
    script cannot reuse another call's committed result under the same index.
    Without ``run_id``, the key already includes tool and argument identity.
    """
    if run_id is not None:
        if type(run_id) is not str or not run_id.strip():
            raise ValueError("run_id must be a non-empty string")
        return f"{run_id}:{int(call_index)}"
    return f"{plan_hash_value}:{int(call_index)}:{tool_name}:{arguments_hash}"


# ---- policy ----------------------------------------------------------------


@dataclass(frozen=True)
class PolicyDecision:
    """Result of evaluating a plan against a policy."""

    effect: PolicyEffect
    reason: str = ""
    policy_id: str | None = None
    metadata: dict = field(default_factory=dict)

    def __post_init__(self) -> None:
        if self.effect not in _POLICY_EFFECTS:
            raise ValueError(f"unknown policy effect {self.effect!r}")
        if type(self.reason) is not str:
            raise TypeError("reason must be a string")
        if self.policy_id is not None and type(self.policy_id) is not str:
            raise TypeError("policy_id must be a string or None")
        if type(self.metadata) is not dict:
            raise TypeError("metadata must be a dict")


@runtime_checkable
class Policy(Protocol):
    """Callable or object that decides whether a static plan may run."""

    def evaluate(self, plan: dict, context: dict | None = None) -> PolicyDecision:
        ...


@dataclass(frozen=True)
class PolicyRule:
    """One declarative rule for :class:`RulePolicy`.

    A rule matches when every configured constraint holds. Empty / ``None``
    constraints are ignored. ``max_writes`` / ``max_calls`` match when the plan
    would exceed that count (``plan['max_calls']`` or sum of write ``max_count``).
    An unbounded count (``None``) is treated as exceeding every finite limit.
    """

    effect: PolicyEffect
    tools: frozenset[str] | None = None
    effects: frozenset[str] | None = None
    max_writes: int | None = None
    max_calls: int | None = None
    arg_predicate: Callable[[dict], bool] | None = None
    reason: str = ""
    policy_id: str | None = None

    def __post_init__(self) -> None:
        if self.effect not in _POLICY_EFFECTS:
            raise ValueError(f"unknown rule effect {self.effect!r}")
        if self.tools is not None:
            object.__setattr__(self, "tools", frozenset(self.tools))
            if not self.tools:
                raise ValueError("tools must be non-empty when set")
        if self.effects is not None:
            object.__setattr__(self, "effects", frozenset(self.effects))
            unknown = set(self.effects) - {"pure", "read", "reversible", "irreversible"}
            if unknown:
                raise ValueError(f"unknown effect class(es): {sorted(unknown)}")
        if self.max_writes is not None and self.max_writes < 0:
            raise ValueError("max_writes must be >= 0")
        if self.max_calls is not None and self.max_calls < 0:
            raise ValueError("max_calls must be >= 0")


def _coerce_rule(rule: PolicyRule | Mapping[str, Any]) -> PolicyRule:
    if isinstance(rule, PolicyRule):
        return rule
    if not isinstance(rule, Mapping):
        raise TypeError("rule must be a PolicyRule or mapping")
    data = dict(rule)
    tools = data.get("tools")
    if tools is not None and not isinstance(tools, frozenset):
        data["tools"] = frozenset(tools)
    effects = data.get("effects")
    if effects is not None and not isinstance(effects, frozenset):
        data["effects"] = frozenset(effects)
    return PolicyRule(**data)


def _finite_count(value: Any) -> int | None:
    """Return a non-negative int bound, or None when the count is unknown."""
    if type(value) is bool or type(value) is not int:
        return None
    if value < 0:
        return None
    return value


def _write_budget(plan: Mapping[str, Any]) -> int | None:
    """Upper bound on writes, or None when any write site is unbounded."""
    total = 0
    for call in plan.get("calls") or ():
        if not isinstance(call, Mapping):
            continue
        if call.get("effect") in _WRITE_EFFECTS:
            count = _finite_count(call.get("max_count"))
            if count is None:
                return None
            total += count
    return total


def _call_budget(plan: Mapping[str, Any]) -> int | None:
    """Upper bound on calls, or None when the plan call count is unbounded."""
    if "max_calls" in plan:
        if plan["max_calls"] is None:
            return None
        return _finite_count(plan["max_calls"])
    total = 0
    for call in plan.get("calls") or ():
        if isinstance(call, Mapping):
            count = _finite_count(call.get("max_count"))
            if count is None:
                return None
            total += count
    return total


def _exceeds_budget(budget: int | None, limit: int) -> bool:
    """True when the plan may exceed ``limit``. Unknown bounds fail closed."""
    return budget is None or budget > limit


class RulePolicy:
    """Zero-dependency declarative policy.

    Default combining is deny-overrides: any matching deny wins, then
    require_approval, then allow. Pass ``combining="first_match"`` for the
    old first-applicable order.
    """

    def __init__(
        self,
        rules: Iterable[PolicyRule | Mapping[str, Any]] = (),
        *,
        default: Literal["allow", "deny"] = "deny",
        policy_id: str | None = None,
        combining: Literal["deny_overrides", "first_match"] = "deny_overrides",
    ):
        if default not in ("allow", "deny"):
            raise ValueError("default must be 'allow' or 'deny'")
        if combining not in ("deny_overrides", "first_match"):
            raise ValueError("combining must be 'deny_overrides' or 'first_match'")
        self.rules = [_coerce_rule(r) for r in rules]
        self.default = default
        self.policy_id = policy_id
        self.combining = combining

    def evaluate(self, plan: dict, context: dict | None = None) -> PolicyDecision:
        del context  # reserved for host metadata; rules are plan-static
        if not isinstance(plan, Mapping):
            raise TypeError("plan must be a mapping")
        matched = [rule for rule in self.rules if self._matches(rule, plan)]
        if self.combining == "first_match":
            if matched:
                rule = matched[0]
                return PolicyDecision(
                    effect=rule.effect,
                    reason=rule.reason or f"matched rule effect={rule.effect}",
                    policy_id=rule.policy_id or self.policy_id,
                    metadata={"matched": True, "combining": "first_match"},
                )
        else:
            for effect in ("deny", "require_approval", "allow"):
                for rule in matched:
                    if rule.effect == effect:
                        return PolicyDecision(
                            effect=rule.effect,
                            reason=rule.reason or f"matched rule effect={rule.effect}",
                            policy_id=rule.policy_id or self.policy_id,
                            metadata={"matched": True, "combining": "deny_overrides"},
                        )
        return PolicyDecision(
            effect=self.default,
            reason="no rule matched" if self.default == "deny" else "default allow",
            policy_id=self.policy_id,
            metadata={"matched": False, "combining": self.combining},
        )

    def overlapping_rules(self) -> list[dict[str, Any]]:
        """Flag rule pairs that can both match and disagree."""
        findings = []
        for i, left in enumerate(self.rules):
            for right in self.rules[i + 1 :]:
                if left.effect == right.effect:
                    continue
                if _rules_may_overlap(left, right):
                    findings.append(
                        {
                            "left": left.reason or left.effect,
                            "right": right.reason or right.effect,
                            "effects": [left.effect, right.effect],
                        }
                    )
        return findings

    def _matches(self, rule: PolicyRule, plan: Mapping[str, Any]) -> bool:
        calls = [c for c in (plan.get("calls") or ()) if isinstance(c, Mapping)]
        if rule.tools is not None:
            names = {c.get("tool") for c in calls}
            if names.isdisjoint(rule.tools):
                return False
        if rule.effects is not None:
            present = {c.get("effect") for c in calls}
            if present.isdisjoint(rule.effects):
                return False
        if rule.max_writes is not None and not _exceeds_budget(
            _write_budget(plan), rule.max_writes
        ):
            return False
        if rule.max_calls is not None and not _exceeds_budget(
            _call_budget(plan), rule.max_calls
        ):
            return False
        if rule.arg_predicate is not None:
            try:
                if not any(rule.arg_predicate(c) for c in calls):
                    return False
            except Exception as exc:  # noqa: BLE001 - fail closed at evaluate_policy
                raise RuntimeError(f"arg_predicate failed: {type(exc).__name__}") from exc
        # A bare allow/deny/require rule with no constraints matches every plan.
        constrained = any(
            x is not None
            for x in (rule.tools, rule.effects, rule.max_writes, rule.max_calls, rule.arg_predicate)
        )
        return True if constrained else True


def _rules_may_overlap(left: PolicyRule, right: PolicyRule) -> bool:
    if left.tools is not None and right.tools is not None and left.tools.isdisjoint(right.tools):
        return False
    if left.effects is not None and right.effects is not None and left.effects.isdisjoint(right.effects):
        return False
    return True


def plan_has_runtime_write_targets(plan: Mapping[str, Any]) -> bool:
    if plan.get("runtime_write_targets"):
        return True
    for call in plan.get("calls") or ():
        if not isinstance(call, Mapping):
            continue
        if call.get("effect") not in _WRITE_EFFECTS:
            continue
        if call.get("runtime_target"):
            return True
        # New plans already decided whether the write target is runtime-derived.
        # A computed payload on a literal target is not a runtime target.
        if "runtime_target" in call:
            continue
        for arg in call.get("args") or ():
            source = (arg or {}).get("source") or {}
            if source.get("kind") and source.get("kind") != "literal":
                return True
    return False


def evaluate_policy(
    policy: Policy | Callable[..., Any] | None,
    plan: dict,
    context: dict | None = None,
    *,
    debug: bool = False,
) -> PolicyDecision:
    """Run ``policy`` fail-closed. Never leaks host exception text unless debug."""
    if policy is None:
        return PolicyDecision(effect="allow", reason="no policy configured")
    try:
        if hasattr(policy, "evaluate") and callable(policy.evaluate):
            decision = policy.evaluate(plan, context)
        else:
            try:
                decision = policy(plan, context)  # type: ignore[misc]
            except TypeError:
                decision = policy(plan)  # type: ignore[misc]
    except Exception as exc:  # noqa: BLE001
        return PolicyDecision(
            effect="deny",
            reason=f"policy evaluation failed ({describe_exception(exc, debug=debug)})",
            metadata={"failed": True},
        )
    if isinstance(decision, PolicyDecision):
        return decision
    if isinstance(decision, Mapping) and decision.get("effect") in _POLICY_EFFECTS:
        return PolicyDecision(
            effect=decision["effect"],
            reason=str(decision.get("reason") or ""),
            policy_id=decision.get("policy_id"),
            metadata=dict(decision.get("metadata") or {}),
        )
    return PolicyDecision(
        effect="deny",
        reason="policy returned an invalid decision",
        metadata={"failed": True},
    )


class OpaPolicy:
    """Evaluate a plan with Open Policy Agent via HTTP or the ``opa`` CLI.

    Fail closed on transport errors, timeouts, and unexpected responses.
    No mandatory dependency: uses ``urllib`` / ``subprocess`` only.
    """

    def __init__(
        self,
        *,
        url: str | None = None,
        package_path: str = "weave/allow",
        policy_id: str | None = "opa",
        timeout_s: float = 2.0,
        opa_bin: str = "opa",
        policy_files: Iterable[str] | None = None,
        fail_closed: bool = True,
    ):
        if url is None and not policy_files:
            raise ValueError("OpaPolicy needs url= or policy_files=")
        if timeout_s <= 0:
            raise ValueError("timeout_s must be positive")
        self.url = url
        self.package_path = package_path
        self.policy_id = policy_id
        self.timeout_s = timeout_s
        self.opa_bin = opa_bin
        self.policy_files = list(policy_files or ())
        self.fail_closed = fail_closed

    def input_document(self, plan: dict, context: dict | None = None) -> dict:
        """Structured OPA input built from the static plan (no host secrets)."""
        return {
            "plan": {
                "may_write": bool(plan.get("may_write")),
                "max_effect": plan.get("max_effect"),
                "min_calls": plan.get("min_calls"),
                "max_calls": plan.get("max_calls"),
                "calls": _normalized_plan_calls(plan),
                "plan_hash": plan_hash(plan),
            },
            "context": dict(context or {}),
        }

    def evaluate(self, plan: dict, context: dict | None = None) -> PolicyDecision:
        payload = self.input_document(plan, context)
        try:
            result = self._query(payload)
            return self._decision_from_result(result)
        except Exception as exc:  # noqa: BLE001
            if not self.fail_closed:
                raise
            return PolicyDecision(
                effect="deny",
                reason=f"OPA evaluation failed ({type(exc).__name__})",
                policy_id=self.policy_id,
                metadata={"failed": True},
            )

    def _query(self, payload: dict) -> Any:
        if self.url:
            return self._http(payload)
        return self._cli(payload)

    def _http(self, payload: dict) -> Any:
        body = json.dumps({"input": payload}).encode("utf-8")
        request = urllib.request.Request(
            self.url,
            data=body,
            headers={"Content-Type": "application/json"},
            method="POST",
        )
        try:
            with urllib.request.urlopen(request, timeout=self.timeout_s) as response:
                raw = response.read()
        except urllib.error.HTTPError as exc:
            raise RuntimeError(f"OPA HTTP {exc.code}") from exc
        except urllib.error.URLError as exc:
            raise RuntimeError("OPA HTTP unreachable") from exc
        data = json.loads(raw.decode("utf-8"))
        if isinstance(data, dict) and "result" in data:
            return data["result"]
        return data

    def _cli(self, payload: dict) -> Any:
        import subprocess
        import tempfile

        with tempfile.TemporaryDirectory() as tmp:
            input_path = Path(tmp) / "input.json"
            input_path.write_text(json.dumps({"input": payload}), encoding="utf-8")
            cmd = [self.opa_bin, "eval", "-f", "json", "-i", str(input_path),
                   f"data.{self.package_path.replace('/', '.')}"]
            for path in self.policy_files:
                cmd.extend(["-d", path])
            completed = subprocess.run(
                cmd,
                capture_output=True,
                text=True,
                timeout=self.timeout_s,
                check=False,
            )
            if completed.returncode != 0:
                raise RuntimeError("opa CLI failed")
            data = json.loads(completed.stdout)
            results = data.get("result") or []
            if not results:
                raise RuntimeError("opa CLI returned no result")
            expressions = results[0].get("expressions") or []
            if not expressions:
                raise RuntimeError("opa CLI returned no expressions")
            return expressions[0].get("value")

    def _decision_from_result(self, result: Any) -> PolicyDecision:
        if isinstance(result, bool):
            return PolicyDecision(
                effect="allow" if result else "deny",
                reason="OPA boolean result",
                policy_id=self.policy_id,
            )
        if isinstance(result, str) and result in _POLICY_EFFECTS:
            return PolicyDecision(effect=result, reason="OPA effect string", policy_id=self.policy_id)
        if isinstance(result, Mapping):
            effect = result.get("effect") or result.get("allow")
            if effect is True:
                effect = "allow"
            elif effect is False:
                effect = "deny"
            if effect in _POLICY_EFFECTS:
                return PolicyDecision(
                    effect=effect,
                    reason=str(result.get("reason") or "OPA object result"),
                    policy_id=str(result.get("policy_id") or self.policy_id or ""),
                    metadata={k: v for k, v in result.items() if k not in ("effect", "allow", "reason", "policy_id")},
                )
        raise RuntimeError("unrecognized OPA result shape")


class CedarPolicy:
    """Build a Cedar authorization request from a plan; delegate evaluation.

    Pass ``evaluator`` (callable) or rely on optional ``cedarpy`` if installed.
    Always fail closed when evaluation errors or returns an unknown answer.
    """

    def __init__(
        self,
        *,
        principal: str = 'User::"weave"',
        action: str = 'Action::"run_plan"',
        resource: str = 'Resource::"weave_plan"',
        evaluator: Callable[[dict], Any] | None = None,
        policy_id: str | None = "cedar",
        fail_closed: bool = True,
    ):
        self.principal = principal
        self.action = action
        self.resource = resource
        self.evaluator = evaluator
        self.policy_id = policy_id
        self.fail_closed = fail_closed

    def authorization_request(self, plan: dict, context: dict | None = None) -> dict:
        """Structured Cedar-oriented request derived from the static plan."""
        tools = sorted({c.get("tool") for c in (plan.get("calls") or ()) if isinstance(c, Mapping)})
        effects = sorted({c.get("effect") for c in (plan.get("calls") or ()) if isinstance(c, Mapping)})
        return {
            "principal": self.principal,
            "action": self.action,
            "resource": self.resource,
            "context": {
                # Plan fields are authoritative. Caller policy_context is nested
                # under "context" (same shape as OpaPolicy) so it cannot clobber
                # plan_hash / may_write / calls.
                "plan_hash": plan_hash(plan),
                "may_write": bool(plan.get("may_write")),
                "max_effect": plan.get("max_effect"),
                "max_calls": plan.get("max_calls"),
                "tools": tools,
                "effects": effects,
                "calls": _normalized_plan_calls(plan),
                "context": dict(context or {}),
            },
        }

    def evaluate(self, plan: dict, context: dict | None = None) -> PolicyDecision:
        request = self.authorization_request(plan, context)
        try:
            result = self._evaluate(request)
            return self._decision_from_result(result)
        except Exception as exc:  # noqa: BLE001
            if not self.fail_closed:
                raise
            return PolicyDecision(
                effect="deny",
                reason=f"Cedar evaluation failed ({type(exc).__name__})",
                policy_id=self.policy_id,
                metadata={"failed": True},
            )

    def _evaluate(self, request: dict) -> Any:
        if self.evaluator is not None:
            return self.evaluator(request)
        try:
            import cedarpy  # type: ignore
        except ImportError as exc:
            raise RuntimeError("CedarPolicy needs evaluator= or cedarpy") from exc
        # Best-effort optional binding; hosts should prefer an explicit evaluator.
        if hasattr(cedarpy, "is_authorized"):
            return cedarpy.is_authorized(request)
        raise RuntimeError("cedarpy has no is_authorized helper")

    def _decision_from_result(self, result: Any) -> PolicyDecision:
        if isinstance(result, PolicyDecision):
            return result
        if isinstance(result, bool):
            return PolicyDecision(
                effect="allow" if result else "deny",
                reason="Cedar boolean result",
                policy_id=self.policy_id,
            )
        text = str(result).strip().lower() if result is not None else ""
        if text in ("allow", "permit", "authorized"):
            return PolicyDecision(effect="allow", reason="Cedar allow", policy_id=self.policy_id)
        if text in ("deny", "forbid", "unauthorized"):
            return PolicyDecision(effect="deny", reason="Cedar deny", policy_id=self.policy_id)
        if text in ("require_approval", "challenge"):
            return PolicyDecision(
                effect="require_approval", reason="Cedar require_approval", policy_id=self.policy_id
            )
        if isinstance(result, Mapping) and result.get("effect") in _POLICY_EFFECTS:
            return PolicyDecision(
                effect=result["effect"],
                reason=str(result.get("reason") or "Cedar object result"),
                policy_id=str(result.get("policy_id") or self.policy_id or ""),
                metadata=dict(result.get("metadata") or {}),
            )
        raise RuntimeError("unrecognized Cedar result shape")


# ---- approval receipts -----------------------------------------------------


def _utc_now_iso() -> str:
    return datetime.now(timezone.utc).replace(microsecond=0).isoformat().replace("+00:00", "Z")


def _secret_bytes(secret: bytes | str | None) -> bytes | None:
    if secret is None:
        return None
    if isinstance(secret, bytes):
        return secret
    if isinstance(secret, str):
        return secret.encode("utf-8")
    raise TypeError("signing secret must be bytes or str")


@dataclass(frozen=True)
class ApprovalReceipt:
    """Immutable record that a specific plan hash was approved."""

    plan_hash: str
    approved_at: str
    approver: str | None = None
    policy_id: str | None = None
    allowed_writes: tuple[str, ...] = ()
    signature: str | None = None
    expires_at: str | None = None

    def to_dict(self) -> dict:
        return {
            "plan_hash": self.plan_hash,
            "approved_at": self.approved_at,
            "approver": self.approver,
            "policy_id": self.policy_id,
            "allowed_writes": list(self.allowed_writes),
            "signature": self.signature,
            "expires_at": self.expires_at,
        }

    def signing_payload(self) -> bytes:
        body = {
            "plan_hash": self.plan_hash,
            "approved_at": self.approved_at,
            "approver": self.approver,
            "policy_id": self.policy_id,
            "allowed_writes": list(self.allowed_writes),
        }
        # Include expires_at in the HMAC body only when set so older receipts
        # (without the field) stay interoperable with Rust weave-mcp.
        if self.expires_at is not None:
            body["expires_at"] = self.expires_at
        return canonical_json(body)

    def verify(
        self,
        expected_plan_hash: str,
        secret: bytes | str | None = None,
        *,
        expected_policy_id: str | None = None,
        plan_write_tools: Sequence[str] | set[str] | None = None,
        max_ttl_secs: int | None = None,
        now: str | datetime | None = None,
    ) -> bool:
        return verify_receipt(
            self,
            expected_plan_hash,
            secret,
            expected_policy_id=expected_policy_id,
            plan_write_tools=plan_write_tools,
            max_ttl_secs=max_ttl_secs,
            now=now,
        )


def issue_receipt(
    plan: Mapping[str, Any],
    *,
    approver: str | None = None,
    policy_id: str | None = None,
    secret: bytes | str | None = None,
    approved_at: str | None = None,
    expires_at: str | None = None,
) -> ApprovalReceipt:
    """Build a receipt for ``plan``. Signs with HMAC-SHA256 when ``secret`` is set."""
    digest = plan_hash(plan)
    writes = tuple(
        sorted({c["tool"] for c in (plan.get("calls") or ()) if isinstance(c, Mapping) and c.get("effect") in _WRITE_EFFECTS})
    )
    receipt = ApprovalReceipt(
        plan_hash=digest,
        approved_at=approved_at or _utc_now_iso(),
        approver=approver,
        policy_id=policy_id,
        allowed_writes=writes,
        signature=None,
        expires_at=expires_at,
    )
    key = _secret_bytes(secret)
    if key is not None:
        signature = hmac.new(key, receipt.signing_payload(), hashlib.sha256).hexdigest()
        receipt = ApprovalReceipt(
            plan_hash=receipt.plan_hash,
            approved_at=receipt.approved_at,
            approver=receipt.approver,
            policy_id=receipt.policy_id,
            allowed_writes=receipt.allowed_writes,
            signature=signature,
            expires_at=receipt.expires_at,
        )
    return receipt


def _parse_receipt_mapping(receipt: Mapping[str, Any]) -> ApprovalReceipt:
    return ApprovalReceipt(
        plan_hash=str(receipt["plan_hash"]),
        approved_at=str(receipt["approved_at"]),
        approver=receipt.get("approver"),
        policy_id=receipt.get("policy_id"),
        allowed_writes=tuple(receipt.get("allowed_writes") or ()),
        signature=receipt.get("signature"),
        expires_at=receipt.get("expires_at"),
    )


def _is_leap_year(year: int) -> bool:
    return (year % 4 == 0 and year % 100 != 0) or year % 400 == 0


def _days_in_month(year: int, month: int) -> int:
    if month in (1, 3, 5, 7, 8, 10, 12):
        return 31
    if month in (4, 6, 9, 11):
        return 30
    if month == 2:
        return 29 if _is_leap_year(year) else 28
    return 0


def _days_from_civil(year: int, month: int, day: int) -> int | None:
    """Howard Hinnant civil → days since 1970-01-01 (matches Rust/TS)."""
    y = year - 1 if month <= 2 else year
    era = y // 400
    yoe = y - era * 400
    mp = month - 3 if month > 2 else month + 9
    doy = (153 * mp + 2) // 5 + day - 1
    if doy < 0 or doy > 365:
        return None
    doe = yoe * 365 + yoe // 4 - yoe // 100 + doy
    return era * 146_097 + doe - 719_468


def _ascii_digits(value: str, length: int) -> int | None:
    """Parse exactly ``length`` ASCII digits ``0..=9`` (never Unicode digits)."""
    if len(value) != length:
        return None
    if not all(c in "0123456789" for c in value):
        return None
    return int(value)


def _split_rfc3339_offset(value: str) -> tuple[str, int] | None:
    """Split ``YYYY-MM-DDTHH:MM:SS[.frac](Z|±HH:MM)`` → (datetime, offset_secs)."""
    if value.endswith("Z"):
        return value[:-1], 0
    t_pos = value.find("T")
    if t_pos < 0:
        return None
    after_t = value[t_pos + 1 :]
    rel = -1
    for i in range(len(after_t) - 1, -1, -1):
        if after_t[i] in "+-":
            rel = i
            break
    if rel < 0:
        return None
    abs_idx = t_pos + 1 + rel
    sign_ch = value[abs_idx]
    sign = 1 if sign_ch == "+" else -1 if sign_ch == "-" else 0
    if sign == 0:
        return None
    datetime_part = value[:abs_idx]
    offset = value[abs_idx + 1 :]
    if ":" not in offset:
        return None
    oh_str, om_str = offset.split(":", 1)
    oh = _ascii_digits(oh_str, 2)
    om = _ascii_digits(om_str, 2)
    if oh is None or om is None:
        return None
    if not (0 <= oh <= 23 and 0 <= om <= 59):
        return None
    return datetime_part, sign * (oh * 3600 + om * 60)


def parse_rfc3339_utc_secs(value: str) -> int | None:
    """Parse strict RFC 3339 to UTC unix seconds (matches Rust/TS).

    Exact ``YYYY-MM-DDTHH:MM:SS[.d+](Z|±HH:MM)`` with ASCII digits only, fixed
    widths, uppercase ``T``/``Z``, year ``0001..=9999``, Gregorian calendar days,
    and leap-second ``:60``. Rejects whitespace, leading ``+/-`` on the year,
    Unicode digits, empty/non-digit fractional seconds, and malformed offsets.
    """
    if type(value) is not str:
        return None
    # No leading/trailing whitespace; exact grammar only.
    if not value or any(ch.isspace() for ch in value):
        return None
    split = _split_rfc3339_offset(value)
    if split is None:
        return None
    datetime_part, offset_secs = split
    if "." in datetime_part:
        datetime_part, frac = datetime_part.split(".", 1)
        if not frac or not all(c in "0123456789" for c in frac):
            return None
    if "T" not in datetime_part:
        return None
    date, time = datetime_part.split("T", 1)
    d_parts = date.split("-")
    t_parts = time.split(":")
    if len(d_parts) != 3 or len(t_parts) != 3:
        return None
    year = _ascii_digits(d_parts[0], 4)
    month = _ascii_digits(d_parts[1], 2)
    day = _ascii_digits(d_parts[2], 2)
    hour = _ascii_digits(t_parts[0], 2)
    minute = _ascii_digits(t_parts[1], 2)
    second = _ascii_digits(t_parts[2], 2)
    if None in (year, month, day, hour, minute, second):
        return None
    assert year is not None and month is not None and day is not None
    assert hour is not None and minute is not None and second is not None
    if not (1 <= year <= 9999):
        return None
    if not (1 <= month <= 12):
        return None
    dim = _days_in_month(year, month)
    if day < 1 or day > dim:
        return None
    if not (0 <= hour <= 23 and 0 <= minute <= 59 and 0 <= second <= 60):
        return None
    local_days = _days_from_civil(year, month, day)
    if local_days is None:
        return None
    return local_days * 86_400 + hour * 3600 + minute * 60 + second - offset_secs


def parse_rfc3339_utc(value: str) -> datetime | None:
    """Strict RFC 3339 parser matching Rust/TS (returns aware UTC ``datetime``)."""
    utc_secs = parse_rfc3339_utc_secs(value)
    if utc_secs is None:
        return None
    try:
        return datetime.fromtimestamp(utc_secs, tz=timezone.utc)
    except (OverflowError, OSError, ValueError):
        return None


def _parse_aware_datetime(value: str) -> datetime | None:
    """Parse strict RFC 3339 with ``Z`` or numeric offset; fail closed."""
    return parse_rfc3339_utc(value)


def _coerce_now(now: str | datetime | None) -> datetime | None:
    """Resolve ``now`` for expiry/TTL checks. Naive datetimes fail closed."""
    if now is None:
        return datetime.now(timezone.utc)
    if isinstance(now, datetime):
        if now.tzinfo is None:
            return None
        return now
    if type(now) is str:
        return _parse_aware_datetime(now)
    return None


def _receipt_not_expired(
    expires_at: str | None, *, now: str | datetime | None = None
) -> bool:
    """True when ``expires_at`` is missing or strictly after ``now`` (UTC)."""
    if expires_at is None:
        return True
    exp = _parse_aware_datetime(expires_at)
    if exp is None:
        return False
    current = _coerce_now(now)
    if current is None:
        return False
    return exp > current


def _check_expected_policy_id(
    receipt: ApprovalReceipt, expected_policy_id: str | None
) -> bool:
    """Fail closed on empty/whitespace ``expected_policy_id``; else exact match."""
    if expected_policy_id is None:
        return True
    if type(expected_policy_id) is not str or not expected_policy_id.strip():
        return False
    return receipt.policy_id == expected_policy_id


def _check_plan_write_tools(
    receipt: ApprovalReceipt,
    plan_write_tools: Sequence[str] | set[str] | None,
) -> bool:
    """When ``allowed_writes`` is non-empty, every plan write tool must be listed."""
    if plan_write_tools is None:
        return True
    # Empty allowed_writes preserves backward compatibility (no extra restriction).
    if not receipt.allowed_writes:
        return True
    allowed = set(receipt.allowed_writes)
    try:
        tools = list(plan_write_tools)
    except TypeError:
        return False
    for tool in tools:
        if type(tool) is not str or tool not in allowed:
            return False
    return True


def _check_max_ttl_secs(
    receipt: ApprovalReceipt,
    max_ttl_secs: int | None,
    *,
    now: str | datetime | None = None,
) -> bool:
    """Require ``expires_at`` within ``now + max_ttl_secs`` (Rust ``check_receipt_max_ttl``)."""
    if max_ttl_secs is None:
        return True
    # ``bool`` is a subclass of ``int`` — reject True/False fail-closed.
    if type(max_ttl_secs) is not int or max_ttl_secs < 1:
        return False
    if receipt.expires_at is None:
        return False
    exp = _parse_aware_datetime(receipt.expires_at)
    if exp is None:
        return False
    current = _coerce_now(now)
    if current is None:
        return False
    # Huge integers must fail closed as ``False`` (never raise OverflowError).
    try:
        max_allowed = current + timedelta(seconds=max_ttl_secs)
    except (OverflowError, ValueError):
        return False
    return exp <= max_allowed


def verify_receipt(
    receipt: ApprovalReceipt | Mapping[str, Any],
    expected_plan_hash: str,
    secret: bytes | str | None = None,
    *,
    expected_policy_id: str | None = None,
    plan_write_tools: Sequence[str] | set[str] | None = None,
    max_ttl_secs: int | None = None,
    now: str | datetime | None = None,
) -> bool:
    """True only when the receipt matches the live plan hash (and HMAC, if used).

    Optional keyword checks match Rust gate/receipt helpers:

    - ``expected_policy_id``: exact ``policy_id`` match (empty/whitespace rejects)
    - ``plan_write_tools``: when ``allowed_writes`` is non-empty, every listed
      write tool must appear in ``allowed_writes``
    - ``max_ttl_secs``: positive ``int >= 1``; require ``expires_at`` and
      ``expires_at <= now + max_ttl_secs`` (``bool`` / ``<= 0`` reject)
    """
    if isinstance(receipt, Mapping):
        receipt = _parse_receipt_mapping(receipt)
    if not hmac.compare_digest(str(receipt.plan_hash), str(expected_plan_hash)):
        return False
    if not _receipt_not_expired(receipt.expires_at, now=now):
        return False
    key = _secret_bytes(secret)
    if key is None and receipt.signature is None:
        hmac_ok = True
    elif key is None or receipt.signature is None:
        return False
    else:
        expected = hmac.new(key, receipt.signing_payload(), hashlib.sha256).hexdigest()
        hmac_ok = hmac.compare_digest(str(receipt.signature), expected)
    if not hmac_ok:
        return False
    if not _check_expected_policy_id(receipt, expected_policy_id):
        return False
    if not _check_plan_write_tools(receipt, plan_write_tools):
        return False
    if not _check_max_ttl_secs(receipt, max_ttl_secs, now=now):
        return False
    return True


# ---- write ledger ----------------------------------------------------------


class IndeterminateWriteError(ToolError):
    """A write may already have happened; refusing to invoke it again."""


@dataclass
class WriteRecord:
    key: str
    status: WriteStatus
    tool_name: str = ""
    plan_hash: str = ""
    args_hash: str = ""
    result: Any = None
    error: str | None = None
    updated_at: str = field(default_factory=_utc_now_iso)

    def to_dict(self) -> dict:
        return {
            "key": self.key,
            "status": self.status,
            "tool_name": self.tool_name,
            "plan_hash": self.plan_hash,
            "args_hash": self.args_hash,
            "result": self.result,
            "error": self.error,
            "updated_at": self.updated_at,
        }


def assert_write_identity(
    record: WriteRecord,
    *,
    tool_name: str,
    plan_hash_value: str,
    args_hash_value: str,
) -> None:
    """Fail closed when a ledger hit belongs to a different write."""
    if (
        record.tool_name != tool_name
        or record.plan_hash != plan_hash_value
        or record.args_hash != args_hash_value
    ):
        raise IndeterminateWriteError(
            f"refusing to re-run {tool_name}: ledger key collides with a different write"
        )


@runtime_checkable
class WriteLedger(Protocol):
    def get(self, key: str) -> WriteRecord | None:
        ...

    def begin(
        self,
        key: str,
        *,
        tool_name: str = "",
        plan_hash: str = "",
        args_hash: str = "",
    ) -> tuple[WriteRecord, bool]:
        """Insert ``pending`` or return the existing row.

        Returns ``(record, created)``. ``created`` is True only when this call
        inserted the pending row or reclaimed a ``failed`` row; callers that
        see ``created=False`` must not invoke the side effect. A ``failed``
        row is a definite error result, not a committed write, so the next
        identical call may run again. Stored ``tool_name`` / ``plan_hash`` /
        ``args_hash`` identify the write for collision checks.
        """

    def commit(self, key: str, result: Any) -> WriteRecord:
        ...

    def fail(self, key: str, error: str | None = None) -> WriteRecord:
        ...

    def mark_indeterminate(self, key: str, error: str | None = None) -> WriteRecord:
        ...

    def resolve_indeterminate(
        self, key: str, status: WriteStatus, result: Any = None, error: str | None = None
    ) -> WriteRecord:
        ...


def write_result_is_error(func: Callable, value: Any) -> bool:
    """True when a write returned a definite backend failure.

    The backend reported failure as a value, so the write did not commit.
    Detection follows the existing error conventions:

    * If the tool declares ``error_key``, a dict whose value under that key
      is not ``None`` is an error. ``None`` under the key is a success, which
      matches ``weave.declare(error_key=...)``.
    * If the tool declares no ``error_key``, a dict with an ``"error"`` key
      whose value is not ``None`` is an error. ``{"error": None}`` is a success.

    A raised exception is not classified here. The caller cannot tell whether
    the write landed, so the ledger keeps that outcome indeterminate.
    """
    if not isinstance(value, dict):
        return False
    meta = getattr(func, "__weave__", None) or {}
    key = meta.get("error_key") or "error"
    if key not in value:
        return False
    return value.get(key) is not None


def _error_result_message(func: Callable, value: Any) -> str:
    meta = getattr(func, "__weave__", None) or {}
    key = meta.get("error_key") or "error"
    detail = value.get(key) if isinstance(value, dict) else value
    name = getattr(func, "__name__", "tool")
    return f"{name} returned an error result: {detail}"


def _serialize_result(value: Any) -> Any:
    """JSON-safe snapshot of a tool return value for ledger storage.

    Preserves object key order (Python 3.7+) so replayed results match the
    original tool return when printed. Falls back to a redacted repr envelope
    for non-JSON values.
    """
    try:
        return json.loads(json.dumps(value, ensure_ascii=False, allow_nan=False))
    except (TypeError, ValueError):
        return {"_repr": repr(value)}


class MemoryWriteLedger:
    """In-process ledger. Thread-safe; does not survive process exit."""

    def __init__(self) -> None:
        self._lock = threading.RLock()
        self._rows: dict[str, WriteRecord] = {}

    def get(self, key: str) -> WriteRecord | None:
        with self._lock:
            row = self._rows.get(key)
            return None if row is None else WriteRecord(**row.to_dict())

    def begin(
        self,
        key: str,
        *,
        tool_name: str = "",
        plan_hash: str = "",
        args_hash: str = "",
    ) -> tuple[WriteRecord, bool]:
        with self._lock:
            existing = self._rows.get(key)
            if existing is not None:
                if existing.status == "failed":
                    assert_write_identity(
                        existing,
                        tool_name=tool_name,
                        plan_hash_value=plan_hash,
                        args_hash_value=args_hash,
                    )
                    existing.status = "pending"
                    existing.result = None
                    existing.error = None
                    existing.updated_at = _utc_now_iso()
                    return WriteRecord(**existing.to_dict()), True
                return WriteRecord(**existing.to_dict()), False
            row = WriteRecord(
                key=key,
                status="pending",
                tool_name=tool_name,
                plan_hash=plan_hash,
                args_hash=args_hash,
            )
            self._rows[key] = row
            return WriteRecord(**row.to_dict()), True

    def commit(self, key: str, result: Any) -> WriteRecord:
        with self._lock:
            row = self._require(key)
            row.status = "committed"
            row.result = _serialize_result(result)
            row.error = None
            row.updated_at = _utc_now_iso()
            return WriteRecord(**row.to_dict())

    def fail(self, key: str, error: str | None = None) -> WriteRecord:
        with self._lock:
            row = self._require(key)
            row.status = "failed"
            row.error = error
            row.updated_at = _utc_now_iso()
            return WriteRecord(**row.to_dict())

    def mark_indeterminate(self, key: str, error: str | None = None) -> WriteRecord:
        with self._lock:
            row = self._require(key)
            row.status = "indeterminate"
            row.error = error
            row.updated_at = _utc_now_iso()
            return WriteRecord(**row.to_dict())

    def resolve_indeterminate(
        self, key: str, status: WriteStatus, result: Any = None, error: str | None = None
    ) -> WriteRecord:
        if status not in ("committed", "failed", "indeterminate"):
            raise ValueError("resolution status must be committed, failed, or indeterminate")
        with self._lock:
            row = self._require(key)
            if row.status not in ("pending", "indeterminate"):
                raise ValueError(f"cannot resolve write in status {row.status!r}")
            row.status = status
            row.result = _serialize_result(result) if status == "committed" else row.result
            row.error = error
            row.updated_at = _utc_now_iso()
            return WriteRecord(**row.to_dict())

    def recover_pending(self, error: str | None = "process interrupted") -> int:
        """Mark every ``pending`` row indeterminate (crash recovery helper)."""
        with self._lock:
            count = 0
            for row in self._rows.values():
                if row.status == "pending":
                    row.status = "indeterminate"
                    row.error = error
                    row.updated_at = _utc_now_iso()
                    count += 1
            return count

    def _require(self, key: str) -> WriteRecord:
        row = self._rows.get(key)
        if row is None:
            raise KeyError(key)
        return row


class SqliteWriteLedger:
    """SQLite ledger with WAL mode and atomic transactions. Stdlib only."""

    def __init__(self, path: str | Path):
        self.path = str(path)
        self._lock = threading.RLock()
        self._conn = sqlite3.connect(self.path, check_same_thread=False, isolation_level=None)
        self._conn.row_factory = sqlite3.Row
        with self._lock:
            self._conn.execute("PRAGMA journal_mode=WAL")
            # FULL + busy_timeout: committed receipts survive power loss; writers wait
            # briefly under contention instead of failing spuriously.
            self._conn.execute("PRAGMA synchronous=FULL")
            self._conn.execute("PRAGMA busy_timeout=5000")
            self._conn.execute(
                """
                CREATE TABLE IF NOT EXISTS write_ledger (
                    key TEXT PRIMARY KEY,
                    status TEXT NOT NULL,
                    tool_name TEXT NOT NULL DEFAULT '',
                    plan_hash TEXT NOT NULL DEFAULT '',
                    args_hash TEXT NOT NULL DEFAULT '',
                    result_json TEXT,
                    error TEXT,
                    updated_at TEXT NOT NULL
                )
                """
            )
            self._migrate_identity_columns()

    def _migrate_identity_columns(self) -> None:
        cols = {row[1] for row in self._conn.execute("PRAGMA table_info(write_ledger)")}
        if "plan_hash" not in cols:
            self._conn.execute(
                "ALTER TABLE write_ledger ADD COLUMN plan_hash TEXT NOT NULL DEFAULT ''"
            )
        if "args_hash" not in cols:
            self._conn.execute(
                "ALTER TABLE write_ledger ADD COLUMN args_hash TEXT NOT NULL DEFAULT ''"
            )

    def close(self) -> None:
        with self._lock:
            self._conn.close()

    def get(self, key: str) -> WriteRecord | None:
        with self._lock:
            row = self._conn.execute(
                "SELECT key, status, tool_name, plan_hash, args_hash, result_json, error, updated_at "
                "FROM write_ledger WHERE key = ?",
                (key,),
            ).fetchone()
            return None if row is None else self._row(row)

    def begin(
        self,
        key: str,
        *,
        tool_name: str = "",
        plan_hash: str = "",
        args_hash: str = "",
    ) -> tuple[WriteRecord, bool]:
        with self._lock:
            self._conn.execute("BEGIN IMMEDIATE")
            try:
                existing = self._conn.execute(
                    "SELECT key, status, tool_name, plan_hash, args_hash, result_json, error, updated_at "
                    "FROM write_ledger WHERE key = ?",
                    (key,),
                ).fetchone()
                if existing is not None:
                    if existing["status"] == "failed":
                        assert_write_identity(
                            self._row(existing),
                            tool_name=tool_name,
                            plan_hash_value=plan_hash,
                            args_hash_value=args_hash,
                        )
                        now = _utc_now_iso()
                        self._conn.execute(
                            "UPDATE write_ledger SET status = 'pending', result_json = NULL, "
                            "error = NULL, updated_at = ? WHERE key = ?",
                            (now, key),
                        )
                        self._conn.execute("COMMIT")
                        return WriteRecord(
                            key=key,
                            status="pending",
                            tool_name=existing["tool_name"],
                            plan_hash=existing["plan_hash"] if "plan_hash" in existing.keys() else "",
                            args_hash=existing["args_hash"] if "args_hash" in existing.keys() else "",
                            updated_at=now,
                        ), True
                    self._conn.execute("COMMIT")
                    return self._row(existing), False
                now = _utc_now_iso()
                self._conn.execute(
                    "INSERT INTO write_ledger(key, status, tool_name, plan_hash, args_hash, "
                    "result_json, error, updated_at) VALUES (?, ?, ?, ?, ?, NULL, NULL, ?)",
                    (key, "pending", tool_name, plan_hash, args_hash, now),
                )
                self._conn.execute("COMMIT")
                return WriteRecord(
                    key=key,
                    status="pending",
                    tool_name=tool_name,
                    plan_hash=plan_hash,
                    args_hash=args_hash,
                    updated_at=now,
                ), True
            except Exception:
                self._conn.execute("ROLLBACK")
                raise

    def commit(self, key: str, result: Any) -> WriteRecord:
        return self._set(key, "committed", result=_serialize_result(result), error=None)

    def fail(self, key: str, error: str | None = None) -> WriteRecord:
        return self._set(key, "failed", result=None, error=error)

    def mark_indeterminate(self, key: str, error: str | None = None) -> WriteRecord:
        return self._set(key, "indeterminate", result=None, error=error)

    def resolve_indeterminate(
        self, key: str, status: WriteStatus, result: Any = None, error: str | None = None
    ) -> WriteRecord:
        if status not in ("committed", "failed", "indeterminate"):
            raise ValueError("resolution status must be committed, failed, or indeterminate")
        with self._lock:
            self._conn.execute("BEGIN IMMEDIATE")
            try:
                row = self._conn.execute(
                    "SELECT key, status, tool_name, plan_hash, args_hash, result_json, error, updated_at "
                    "FROM write_ledger WHERE key = ?",
                    (key,),
                ).fetchone()
                if row is None:
                    raise KeyError(key)
                if row["status"] not in ("pending", "indeterminate"):
                    raise ValueError(f"cannot resolve write in status {row['status']!r}")
                now = _utc_now_iso()
                result_json = (
                    json.dumps(_serialize_result(result), ensure_ascii=False, allow_nan=False)
                    if status == "committed"
                    else row["result_json"]
                )
                self._conn.execute(
                    "UPDATE write_ledger SET status = ?, result_json = ?, error = ?, updated_at = ? WHERE key = ?",
                    (status, result_json, error, now, key),
                )
                self._conn.execute("COMMIT")
                return WriteRecord(
                    key=key,
                    status=status,
                    tool_name=row["tool_name"],
                    plan_hash=row["plan_hash"],
                    args_hash=row["args_hash"],
                    result=json.loads(result_json) if result_json else None,
                    error=error,
                    updated_at=now,
                )
            except Exception:
                self._conn.execute("ROLLBACK")
                raise

    def recover_pending(self, error: str | None = "process interrupted") -> int:
        with self._lock:
            self._conn.execute("BEGIN IMMEDIATE")
            try:
                now = _utc_now_iso()
                cur = self._conn.execute(
                    "UPDATE write_ledger SET status = 'indeterminate', error = ?, updated_at = ? WHERE status = 'pending'",
                    (error, now),
                )
                self._conn.execute("COMMIT")
                return int(cur.rowcount or 0)
            except Exception:
                self._conn.execute("ROLLBACK")
                raise

    def _set(self, key: str, status: WriteStatus, *, result: Any, error: str | None) -> WriteRecord:
        with self._lock:
            self._conn.execute("BEGIN IMMEDIATE")
            try:
                row = self._conn.execute(
                    "SELECT key, status, tool_name, plan_hash, args_hash, result_json, error, updated_at "
                    "FROM write_ledger WHERE key = ?",
                    (key,),
                ).fetchone()
                if row is None:
                    raise KeyError(key)
                now = _utc_now_iso()
                result_json = (
                    json.dumps(result, ensure_ascii=False, allow_nan=False)
                    if status == "committed"
                    else None
                )
                self._conn.execute(
                    "UPDATE write_ledger SET status = ?, result_json = ?, error = ?, updated_at = ? WHERE key = ?",
                    (status, result_json, error, now, key),
                )
                self._conn.execute("COMMIT")
                return WriteRecord(
                    key=key,
                    status=status,
                    tool_name=row["tool_name"],
                    plan_hash=row["plan_hash"],
                    args_hash=row["args_hash"],
                    result=result if status == "committed" else None,
                    error=error,
                    updated_at=now,
                )
            except Exception:
                self._conn.execute("ROLLBACK")
                raise

    @staticmethod
    def _row(row: sqlite3.Row) -> WriteRecord:
        result = json.loads(row["result_json"]) if row["result_json"] else None
        return WriteRecord(
            key=row["key"],
            status=row["status"],
            tool_name=row["tool_name"],
            plan_hash=row["plan_hash"] if "plan_hash" in row.keys() else "",
            args_hash=row["args_hash"] if "args_hash" in row.keys() else "",
            result=result,
            error=row["error"],
            updated_at=row["updated_at"],
        )


class LedgerGuard:
    """Per-run wrapper that deduplicates reversible/irreversible tool calls.

    A committed success is replayed and never executed again. An error result
    (see :func:`write_result_is_error`) is stored as ``failed`` and is not
    replayed; the next identical call executes. A raised exception, timeout,
    or transport failure stays ``indeterminate`` and the next call is refused.
    """

    def __init__(
        self,
        ledger: WriteLedger,
        *,
        read_names: Iterable[str] = (),
    ):
        self.ledger = ledger
        self.read_names = set(read_names)
        self._lock = threading.Lock()
        self.plan_hash: str | None = None
        self.run_id: str | None = None
        self._call_index = 0
        self.last_keys: list[str] = []

    def begin_run(self, *, plan_hash_value: str, run_id: str | None = None) -> None:
        with self._lock:
            self.plan_hash = plan_hash_value
            self.run_id = run_id
            self._call_index = 0
            self.last_keys = []

    def end_run(self) -> None:
        with self._lock:
            self.plan_hash = None
            self.run_id = None
            self._call_index = 0

    def wrap(self, func: Callable) -> Callable:
        import functools

        meta = getattr(func, "__weave__", None) or {}
        name = getattr(func, "__name__", "tool")
        is_write = (meta.get("effect") or "irreversible") in _WRITE_EFFECTS and name not in self.read_names
        guard = self

        if not is_write:
            return func

        @functools.wraps(func)
        def guarded(*args, **kwargs):
            with guard._lock:
                if guard.plan_hash is None:
                    raise IndeterminateWriteError(
                        "write ledger has no active plan hash; refusing to run the write"
                    )
                call_index = guard._call_index
                guard._call_index += 1
                plan_digest = guard.plan_hash
                run_id = guard.run_id
            arguments = {"args": list(args), "kwargs": dict(kwargs)}
            arguments_digest = args_hash(arguments)
            key = idempotency_key(
                plan_hash_value=plan_digest,
                call_index=call_index,
                tool_name=name,
                arguments_hash=arguments_digest,
                run_id=run_id,
            )
            with guard._lock:
                guard.last_keys.append(key)

            from weave.otel import set_ledger_status

            existing = guard.ledger.get(key)
            if existing is not None:
                assert_write_identity(
                    existing,
                    tool_name=name,
                    plan_hash_value=plan_digest,
                    args_hash_value=arguments_digest,
                )
                if existing.status == "committed":
                    set_ledger_status("replayed")
                    return existing.result
                if existing.status != "failed":
                    set_ledger_status("indeterminate")
                    raise IndeterminateWriteError(
                        f"refusing to re-run {name}: ledger status is {existing.status} for this write"
                    )

            begun, created = guard.ledger.begin(
                key,
                tool_name=name,
                plan_hash=plan_digest,
                args_hash=arguments_digest,
            )
            if not created:
                assert_write_identity(
                    begun,
                    tool_name=name,
                    plan_hash_value=plan_digest,
                    args_hash_value=arguments_digest,
                )
                if begun.status == "committed":
                    set_ledger_status("replayed")
                    return begun.result
                set_ledger_status("indeterminate")
                raise IndeterminateWriteError(
                    f"refusing to re-run {name}: ledger status is {begun.status} for this write"
                )

            try:
                value = func(*args, **kwargs)
            except Exception:
                set_ledger_status("indeterminate")
                try:
                    guard.ledger.mark_indeterminate(key, error=f"{name} raised before confirmation")
                except Exception:  # noqa: BLE001
                    pass
                raise
            if write_result_is_error(func, value):
                try:
                    guard.ledger.fail(key, error=_error_result_message(func, value))
                except Exception:
                    set_ledger_status("indeterminate")
                    try:
                        guard.ledger.mark_indeterminate(key, error=f"{name} error result not recorded")
                    except Exception:  # noqa: BLE001
                        pass
                    raise
                set_ledger_status("failed")
                return value
            try:
                guard.ledger.commit(key, value)
            except Exception:
                set_ledger_status("indeterminate")
                try:
                    guard.ledger.mark_indeterminate(key, error=f"{name} result not confirmed")
                except Exception:  # noqa: BLE001
                    pass
                raise
            set_ledger_status("committed")
            return value

        return guarded


# ---- static policy.json / policy_digest (parity with weave policy check) ----


MAX_POLICY_BYTES = 1_048_576
_U64_MAX = (1 << 64) - 1
_U64_TOKEN_RE = re.compile(r"^(0|[1-9][0-9]*)$")
_U64_FIELDS = frozenset({"max_calls", "max_writes", "max_fan_out", "max_stages"})
_POLICY_KNOWN_FIELDS = frozenset(
    {
        "policy_id",
        "forbid_writes",
        "deny_effects",
        "deny_tools",
        "allow_tools",
        "max_calls",
        "max_writes",
        "max_fan_out",
        "max_stages",
        "require_approval_for_effects",
        "allow_runtime_write_targets",
    }
)
_POLICY_KNOWN_EFFECTS = frozenset({"pure", "read", "reversible", "irreversible"})
# Unicode White_Space — parity with Rust ``char::is_whitespace``.
_RUST_WHITESPACE = frozenset(
    {
        0x0009,
        0x000A,
        0x000B,
        0x000C,
        0x000D,
        0x0020,
        0x0085,
        0x00A0,
        0x1680,
        *range(0x2000, 0x200B),
        0x2028,
        0x2029,
        0x202F,
        0x205F,
        0x3000,
    }
)


@dataclass(frozen=True)
class PolicyReport:
    """Validated fail-closed ``policy.json`` plus content ``policy_digest``.

    ``policy_digest`` is ``sha256:`` + SHA-256 of the exact UTF-8 document bytes
    (same algorithm as ``weave policy digest`` / weave-mcp ``policy_reload``).
    """

    policy_digest: str
    policy_id: str | None = None
    forbid_writes: bool | None = None
    deny_effects: tuple[str, ...] | None = None
    deny_tools: tuple[str, ...] | None = None
    allow_tools: tuple[str, ...] | None = None
    max_calls: int | None = None
    max_writes: int | None = None
    max_fan_out: int | None = None
    max_stages: int | None = None
    require_approval_for_effects: tuple[str, ...] | None = None
    allow_runtime_write_targets: bool | None = None


def _policy_fail(message: str) -> None:
    raise ValueError(message)


def _contains_lone_surrogate(text: str) -> bool:
    for ch in text:
        code = ord(ch)
        if 0xD800 <= code <= 0xDFFF:
            return True
    return False


def _assert_no_lone_surrogates_in_value(value: Any) -> None:
    """Reject lone UTF-16 surrogates in decoded JSON strings (Rust UTF-8 parity).

    Iterative stack walk — never raises ``RecursionError`` on deep nesting.
    """
    stack: list[Any] = [value]
    while stack:
        item = stack.pop()
        if type(item) is str:
            if _contains_lone_surrogate(item):
                _policy_fail("invalid policy JSON")
            continue
        if type(item) is list:
            stack.extend(item)
            continue
        if type(item) is dict:
            for key, child in item.items():
                if type(key) is str and _contains_lone_surrogate(key):
                    _policy_fail("invalid policy JSON")
                stack.append(child)


def _is_rust_whitespace(ch: str) -> bool:
    return ord(ch) in _RUST_WHITESPACE


def _is_blank_like_rust(text: str) -> bool:
    """True when ``text`` is empty or only Rust ``char::is_whitespace`` code points."""
    return all(_is_rust_whitespace(ch) for ch in text)


def _reject_policy_constant(_name: str) -> None:
    _policy_fail("invalid policy JSON")


def _policy_object_pairs(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    out: dict[str, Any] = {}
    for key, value in pairs:
        if key in out:
            _policy_fail("invalid policy JSON")
        out[key] = value
    return out


def _decode_policy_utf8(data: bytes) -> str:
    if len(data) > MAX_POLICY_BYTES:
        _policy_fail("policy file exceeds 1 MiB limit")
    if data.startswith(b"\xef\xbb\xbf"):
        _policy_fail("policy file must not begin with a UTF-8 BOM")
    try:
        text = data.decode("utf-8")
    except UnicodeDecodeError:
        _policy_fail("policy file is not valid UTF-8")
    if _contains_lone_surrogate(text):
        _policy_fail("invalid policy JSON")
    return text


def _skip_json_ws(text: str, i: int) -> int:
    n = len(text)
    while i < n and text[i] in " \t\n\r":
        i += 1
    return i


def _read_json_string(text: str, i: int) -> int | None:
    if i >= len(text) or text[i] != '"':
        return None
    j = i + 1
    n = len(text)
    while j < n:
        ch = text[j]
        if ch == "\\":
            j += 2
            continue
        if ch == '"':
            return j + 1
        if ord(ch) < 0x20:
            return None
        j += 1
    return None


def _skip_json_value(text: str, i: int, depth: int = 0) -> int | None:
    if depth > 128:
        return None
    i = _skip_json_ws(text, i)
    if i >= len(text):
        return None
    ch = text[i]
    if ch == '"':
        return _read_json_string(text, i)
    if ch == "{":
        i += 1
        i = _skip_json_ws(text, i)
        if i < len(text) and text[i] == "}":
            return i + 1
        while True:
            end = _read_json_string(text, i)
            if end is None:
                return None
            i = _skip_json_ws(text, end)
            if i >= len(text) or text[i] != ":":
                return None
            i = _skip_json_ws(text, i + 1)
            end = _skip_json_value(text, i, depth + 1)
            if end is None:
                return None
            i = _skip_json_ws(text, end)
            if i >= len(text):
                return None
            if text[i] == "}":
                return i + 1
            if text[i] != ",":
                return None
            i = _skip_json_ws(text, i + 1)
    if ch == "[":
        i += 1
        i = _skip_json_ws(text, i)
        if i < len(text) and text[i] == "]":
            return i + 1
        while True:
            end = _skip_json_value(text, i, depth + 1)
            if end is None:
                return None
            i = _skip_json_ws(text, end)
            if i >= len(text):
                return None
            if text[i] == "]":
                return i + 1
            if text[i] != ",":
                return None
            i = _skip_json_ws(text, i + 1)
    if text.startswith("true", i):
        return i + 4
    if text.startswith("false", i):
        return i + 5
    if text.startswith("null", i):
        return i + 4
    if ch == "-" or ch.isdigit():
        j = i + 1
        n = len(text)
        while j < n and text[j] in "0123456789.+-eE":
            j += 1
        return j if j > i else None
    return None


def _validate_u64_raw_token(token: str) -> int:
    """Accept only ``^(0|[1-9][0-9]*)$`` with value ``<= u64::MAX`` (serde_json parity)."""
    if not _U64_TOKEN_RE.fullmatch(token):
        _policy_fail("invalid policy JSON")
    value = int(token)
    if value > _U64_MAX:
        _policy_fail("invalid policy JSON")
    return value


def _assert_u64_field_tokens(text: str) -> dict[str, int | None]:
    """Scan top-level object for u64 fields; validate raw number tokens."""
    found: dict[str, int | None] = {}
    i = _skip_json_ws(text, 0)
    if i >= len(text) or text[i] != "{":
        return found
    i += 1
    i = _skip_json_ws(text, i)
    if i < len(text) and text[i] == "}":
        return found
    while True:
        key_end = _read_json_string(text, i)
        if key_end is None:
            _policy_fail("invalid policy JSON")
        try:
            key = json.loads(text[i:key_end])
        except Exception:
            _policy_fail("invalid policy JSON")
        i = _skip_json_ws(text, key_end)
        if i >= len(text) or text[i] != ":":
            _policy_fail("invalid policy JSON")
        value_start = _skip_json_ws(text, i + 1)
        value_end = _skip_json_value(text, value_start)
        if value_end is None:
            _policy_fail("invalid policy JSON")
        if type(key) is str and key in _U64_FIELDS:
            raw = text[value_start:value_end]
            if raw == "null":
                found[key] = None
            else:
                found[key] = _validate_u64_raw_token(raw)
        i = _skip_json_ws(text, value_end)
        if i >= len(text):
            _policy_fail("invalid policy JSON")
        if text[i] == "}":
            return found
        if text[i] != ",":
            _policy_fail("invalid policy JSON")
        i = _skip_json_ws(text, i + 1)


def _parse_optional_bool(value: Any) -> bool | None:
    if value is None:
        return None
    if type(value) is bool:
        return value
    _policy_fail("invalid policy JSON")
    raise AssertionError("unreachable")


def _parse_optional_string_list(value: Any) -> tuple[str, ...] | None:
    if value is None:
        return None
    if type(value) is not list:
        _policy_fail("invalid policy JSON")
    out: list[str] = []
    for item in value:
        if type(item) is not str:
            _policy_fail("invalid policy JSON")
        out.append(item)
    return tuple(out)


def _validate_effect_list(effects: tuple[str, ...] | None) -> None:
    if effects is None:
        return
    for effect in effects:
        if effect not in _POLICY_KNOWN_EFFECTS:
            _policy_fail("policy contains an invalid effect value")


def _validate_tool_name_list(tools: tuple[str, ...] | None) -> None:
    if tools is None:
        return
    seen: set[str] = set()
    for name in tools:
        if _is_blank_like_rust(name):
            _policy_fail("policy contains an empty tool entry")
        if name in seen:
            _policy_fail("policy contains a duplicate tool entry")
        seen.add(name)


def _validate_no_duplicate_effects(effects: tuple[str, ...] | None) -> None:
    if effects is None:
        return
    seen: set[str] = set()
    for effect in effects:
        if effect in seen:
            _policy_fail("policy contains a duplicate effect entry")
        seen.add(effect)


def _validate_policy_mapping(value: Any) -> dict[str, Any]:
    if type(value) is not dict:
        _policy_fail("invalid policy JSON")
    for key in value:
        if type(key) is not str or key not in _POLICY_KNOWN_FIELDS:
            _policy_fail("policy contains an unknown field")
    return value


def _build_policy_report(
    text: str, raw: Mapping[str, Any], u64_fields: Mapping[str, int | None]
) -> PolicyReport:
    policy_id = raw.get("policy_id") if "policy_id" in raw else None
    if "policy_id" in raw:
        if policy_id is not None and type(policy_id) is not str:
            _policy_fail("invalid policy JSON")
        if type(policy_id) is str and _is_blank_like_rust(policy_id):
            _policy_fail("policy contains an invalid policy_id")

    forbid_writes = (
        _parse_optional_bool(raw["forbid_writes"]) if "forbid_writes" in raw else None
    )
    deny_effects = (
        _parse_optional_string_list(raw["deny_effects"]) if "deny_effects" in raw else None
    )
    deny_tools = (
        _parse_optional_string_list(raw["deny_tools"]) if "deny_tools" in raw else None
    )
    allow_tools = (
        _parse_optional_string_list(raw["allow_tools"]) if "allow_tools" in raw else None
    )
    # Prefer raw-token-validated u64 values (rejects -0 / 1.0 / 1e2 / overflow).
    max_calls = u64_fields["max_calls"] if "max_calls" in u64_fields else None
    max_writes = u64_fields["max_writes"] if "max_writes" in u64_fields else None
    max_fan_out = u64_fields["max_fan_out"] if "max_fan_out" in u64_fields else None
    max_stages = u64_fields["max_stages"] if "max_stages" in u64_fields else None
    allow_runtime_write_targets = (
        _parse_optional_bool(raw["allow_runtime_write_targets"])
        if "allow_runtime_write_targets" in raw
        else None
    )
    require_approval_for_effects = (
        _parse_optional_string_list(raw["require_approval_for_effects"])
        if "require_approval_for_effects" in raw
        else None
    )

    _validate_effect_list(deny_effects)
    _validate_effect_list(require_approval_for_effects)
    _validate_tool_name_list(deny_tools)
    _validate_tool_name_list(allow_tools)
    _validate_no_duplicate_effects(deny_effects)
    _validate_no_duplicate_effects(require_approval_for_effects)

    digest = f"sha256:{_sha256_hex(text.encode('utf-8'))}"
    return PolicyReport(
        policy_digest=digest,
        policy_id=policy_id if type(policy_id) is str else None,
        forbid_writes=forbid_writes,
        deny_effects=deny_effects,
        deny_tools=deny_tools,
        allow_tools=allow_tools,
        max_calls=max_calls,
        max_writes=max_writes,
        max_fan_out=max_fan_out,
        max_stages=max_stages,
        require_approval_for_effects=require_approval_for_effects,
        allow_runtime_write_targets=allow_runtime_write_targets,
    )


_POLICY_STRUCTURAL_ERRORS = frozenset(
    {
        "invalid policy JSON",
        "policy contains an unknown field",
        "policy contains an invalid effect value",
        "policy contains an invalid policy_id",
        "policy contains an empty tool entry",
        "policy contains a duplicate tool entry",
        "policy contains a duplicate effect entry",
        "policy file exceeds 1 MiB limit",
        "policy file must not begin with a UTF-8 BOM",
        "policy file is not valid UTF-8",
        "policy path is a directory",
        "policy path is not a regular file",
        "policy file is unreadable",
    }
)


def parse_policy_str(text: str) -> PolicyReport:
    """Parse and strictly validate a ``policy.json`` document string.

    Fail-closed with zero-echo ``ValueError`` messages (never interpolates
    field names, values, tool names, or raw document bytes). Digest is SHA-256
    of the exact UTF-8 encoding of ``text``.
    """
    if type(text) is not str:
        _policy_fail("invalid policy JSON")
    if text.startswith("\ufeff"):
        _policy_fail("policy file must not begin with a UTF-8 BOM")
    if _contains_lone_surrogate(text):
        _policy_fail("invalid policy JSON")
    encoded = text.encode("utf-8")
    if len(encoded) > MAX_POLICY_BYTES:
        _policy_fail("policy file exceeds 1 MiB limit")
    try:
        value = json.loads(
            text,
            parse_constant=_reject_policy_constant,
            object_pairs_hook=_policy_object_pairs,
        )
        raw = _validate_policy_mapping(value)
        _assert_no_lone_surrogates_in_value(raw)
        u64_fields = _assert_u64_field_tokens(text)
        return _build_policy_report(text, raw, u64_fields)
    except RecursionError:
        _policy_fail("invalid policy JSON")
    except ValueError as err:
        # Preserve our own structural messages; map json errors to a fixed string.
        if str(err) in _POLICY_STRUCTURAL_ERRORS:
            raise
        _policy_fail("invalid policy JSON")
    except Exception:
        _policy_fail("invalid policy JSON")
    raise AssertionError("unreachable")


def parse_policy_bytes(data: bytes) -> PolicyReport:
    """Parse and strictly validate ``policy.json`` bytes (BOM / UTF-8 / 1 MiB)."""
    if type(data) is not bytes:
        _policy_fail("invalid policy JSON")
    text = _decode_policy_utf8(data)
    return parse_policy_str(text)


def policy_digest(data: bytes | str) -> str:
    """Validate strictly, then return the canonical ``sha256:…`` content digest."""
    if type(data) is bytes:
        return parse_policy_bytes(data).policy_digest
    if type(data) is str:
        return parse_policy_str(data).policy_digest
    _policy_fail("invalid policy JSON")
    raise AssertionError("unreachable")


def _open_regular_policy_file(path: str | os.PathLike[str]) -> int:
    """Open ``path`` as a regular file only (Unix: ``O_NONBLOCK`` + ``fstat``)."""
    flags = os.O_RDONLY
    if hasattr(os, "O_NONBLOCK"):
        flags |= os.O_NONBLOCK
    try:
        fd = os.open(os.fspath(path), flags)
    except OSError:
        _policy_fail("policy file is unreadable")
        raise AssertionError("unreachable")
    try:
        mode = os.fstat(fd).st_mode
        if stat.S_ISDIR(mode):
            os.close(fd)
            fd = -1
            _policy_fail("policy path is a directory")
        if not stat.S_ISREG(mode):
            os.close(fd)
            fd = -1
            _policy_fail("policy path is not a regular file")
        if hasattr(os, "set_blocking"):
            try:
                os.set_blocking(fd, True)
            except OSError:
                pass
        return fd
    except ValueError:
        if fd >= 0:
            try:
                os.close(fd)
            except OSError:
                pass
        raise
    except Exception:
        if fd >= 0:
            try:
                os.close(fd)
            except OSError:
                pass
        _policy_fail("policy file is unreadable")
        raise AssertionError("unreachable")


def _read_policy_fd_bounded(fd: int) -> bytes:
    chunks: list[bytes] = []
    total = 0
    while True:
        piece = os.read(fd, 64 * 1024)
        if not piece:
            break
        total += len(piece)
        if total > MAX_POLICY_BYTES:
            _policy_fail("policy file exceeds 1 MiB limit")
        chunks.append(piece)
    return b"".join(chunks)


def load_policy_file(path: str | os.PathLike[str] | Path) -> PolicyReport:
    """Load and strictly validate a ``policy.json`` file.

    Unix: ``O_RDONLY|O_NONBLOCK`` + ``fstat`` so FIFOs/devices/directories fail
    closed without hanging. Windows: best-effort regular-file check. Enforces
    the 1 MiB cap and the same zero-echo validation as :func:`parse_policy_bytes`.
    """
    fd = _open_regular_policy_file(path)
    try:
        try:
            size = os.fstat(fd).st_size
            if size > MAX_POLICY_BYTES:
                _policy_fail("policy file exceeds 1 MiB limit")
        except OSError:
            pass
        try:
            data = _read_policy_fd_bounded(fd)
        except ValueError:
            raise
        except OSError:
            _policy_fail("policy file is unreadable")
            raise AssertionError("unreachable")
    finally:
        try:
            os.close(fd)
        except OSError:
            pass
    return parse_policy_bytes(data)


def is_audit_chain_hash(value: object) -> bool:
    """True when ``value`` is exactly ``sha256:`` + 64 lowercase hex digits."""
    if type(value) is not str:
        return False
    if not value.startswith("sha256:"):
        return False
    hex_part = value[7:]
    if len(hex_part) != _SHA256_HEX_LEN:
        return False
    return all(c in "0123456789abcdef" for c in hex_part)


# ---- external audit-chain head / checkpoint anchors ------------------------


@dataclass(frozen=True)
class AuditAnchor:
    """One external anchor pin: chain ``seq`` + verified ``entry_hash`` / head."""

    seq: int
    hash: str


def format_audit_anchor(seq: int, hash: str) -> str:
    """Serialize one anchor record as compact JSON (canonical writer form)."""
    return f'{{"seq":{seq},"hash":"{hash}"}}'


def _anchor_fail(message: str) -> None:
    raise ValueError(message)


def _anchor_skip_ws(data: bytes, i: int) -> int:
    n = len(data)
    while i < n and data[i] in (0x20, 0x09, 0x0A, 0x0D):
        i += 1
    return i


def _anchor_read_json_string(data: bytes, i: int) -> tuple[str, int]:
    """Decode one JSON string; reject lone surrogates and control bytes."""
    n = len(data)
    if i >= n or data[i] != 0x22:  # "
        _anchor_fail("malformed anchor JSON")
    j = i + 1
    out: list[str] = []
    while j < n:
        b = data[j]
        if b == 0x5C:  # \
            j += 1
            if j >= n:
                _anchor_fail("malformed anchor JSON")
            esc = data[j]
            if esc in (0x22, 0x5C, 0x2F):  # " \ /
                out.append(chr(esc))
            elif esc == 0x62:  # b
                out.append("\b")
            elif esc == 0x66:  # f
                out.append("\f")
            elif esc == 0x6E:  # n
                out.append("\n")
            elif esc == 0x72:  # r
                out.append("\r")
            elif esc == 0x74:  # t
                out.append("\t")
            elif esc == 0x75:  # u
                if j + 4 >= n:
                    _anchor_fail("malformed anchor JSON")
                hex_bytes = data[j + 1 : j + 5]
                # Strict ASCII hex only — reject ``+``, whitespace, ``_``, etc.
                # that Python ``int(..., 16)`` would otherwise accept.
                if not all(
                    (0x30 <= b <= 0x39) or (0x41 <= b <= 0x46) or (0x61 <= b <= 0x66)
                    for b in hex_bytes
                ):
                    _anchor_fail("malformed anchor JSON")
                try:
                    hex_part = hex_bytes.decode("ascii")
                    code = int(hex_part, 16)
                except (UnicodeDecodeError, ValueError):
                    _anchor_fail("malformed anchor JSON")
                # Reject lone surrogates (parity with Rust ``char::from_u32``).
                if 0xD800 <= code <= 0xDFFF:
                    _anchor_fail("malformed anchor JSON")
                out.append(chr(code))
                j += 4
            else:
                _anchor_fail("malformed anchor JSON")
            j += 1
            continue
        if b == 0x22:  # "
            return "".join(out), j + 1
        if b < 0x20:
            _anchor_fail("malformed anchor JSON")
        # Consume one UTF-8 scalar from the remaining bytes.
        rest = data[j:]
        try:
            ch = rest.decode("utf-8")[0]
        except (UnicodeDecodeError, IndexError):
            _anchor_fail("anchor file is not valid UTF-8")
        out.append(ch)
        j += len(ch.encode("utf-8"))
    _anchor_fail("malformed anchor JSON")
    raise AssertionError("unreachable")


def _anchor_read_u64_token(data: bytes, i: int) -> tuple[int, int]:
    """Strict ``^(0|[1-9][0-9]*)$`` with value ``<= 2**64-1``."""
    n = len(data)
    if i >= n:
        _anchor_fail(
            "malformed anchor seq (expected unsigned decimal integer with no leading zeros)"
        )
    start = i
    j = i
    while j < n and 0x30 <= data[j] <= 0x39:
        j += 1
    if j == start:
        _anchor_fail(
            "malformed anchor seq (expected unsigned decimal integer with no leading zeros)"
        )
    if j < n and data[j] in (0x2E, 0x65, 0x45, 0x2B, 0x2D):  # . e E + -
        _anchor_fail(
            "malformed anchor seq (expected unsigned decimal integer with no leading zeros)"
        )
    try:
        token = data[start:j].decode("ascii")
    except UnicodeDecodeError:
        _anchor_fail(
            "malformed anchor seq (expected unsigned decimal integer with no leading zeros)"
        )
    if not _U64_TOKEN_RE.fullmatch(token):
        _anchor_fail(
            "malformed anchor seq (expected unsigned decimal integer with no leading zeros)"
        )
    value = int(token)
    if value > _U64_MAX:
        _anchor_fail(
            "malformed anchor seq (expected unsigned decimal integer with no leading zeros)"
        )
    return value, j


def parse_anchor_object(text: str) -> AuditAnchor:
    """Parse one ``{\"seq\":…,\"hash\":…}`` object (optional surrounding WS)."""
    data = text.encode("utf-8")
    i = _anchor_skip_ws(data, 0)
    if i >= len(data) or data[i] != 0x7B:  # {
        _anchor_fail("malformed anchor JSON")
    i += 1

    seq: int | None = None
    hash_value: str | None = None

    i = _anchor_skip_ws(data, i)
    if i < len(data) and data[i] == 0x7D:  # }
        _anchor_fail("anchor missing seq")

    while True:
        i = _anchor_skip_ws(data, i)
        key, i = _anchor_read_json_string(data, i)
        i = _anchor_skip_ws(data, i)
        if i >= len(data) or data[i] != 0x3A:  # :
            _anchor_fail("malformed anchor JSON")
        i = _anchor_skip_ws(data, i + 1)

        if key == "seq":
            if seq is not None:
                _anchor_fail("anchor has duplicate field")
            seq, i = _anchor_read_u64_token(data, i)
        elif key == "hash":
            if hash_value is not None:
                _anchor_fail("anchor has duplicate field")
            value, i = _anchor_read_json_string(data, i)
            if not is_audit_chain_hash(value):
                _anchor_fail(
                    "malformed anchor hash (expected sha256: followed by 64 lowercase hex digits)"
                )
            hash_value = value
        else:
            _anchor_fail("anchor has unknown field")

        i = _anchor_skip_ws(data, i)
        if i >= len(data):
            _anchor_fail("malformed anchor JSON")
        if data[i] == 0x7D:  # }
            i += 1
            break
        if data[i] != 0x2C:  # ,
            _anchor_fail("malformed anchor JSON")
        i += 1

    i = _anchor_skip_ws(data, i)
    if i != len(data):
        _anchor_fail("anchor has trailing garbage")
    if seq is None:
        _anchor_fail("anchor missing seq")
    if hash_value is None:
        _anchor_fail("anchor missing hash")
    return AuditAnchor(seq=seq, hash=hash_value)


def parse_head_anchor_bytes(data: bytes) -> AuditAnchor:
    """Parse a head-anchor file body (single JSON object). Empty input fails.

    ``seq`` may be ``0`` (empty-log / genesis pin).
    """
    if not isinstance(data, (bytes, bytearray, memoryview)):
        _anchor_fail("malformed anchor JSON")
    raw = bytes(data)
    if len(raw) > MAX_HEAD_ANCHOR_BYTES:
        _anchor_fail("anchor file exceeds size limit")
    if not raw:
        _anchor_fail("anchor file is empty")
    if raw.startswith(b"\xef\xbb\xbf"):
        _anchor_fail("anchor file must not begin with a UTF-8 BOM")
    try:
        text = raw.decode("utf-8")
    except UnicodeDecodeError:
        _anchor_fail("anchor file is not valid UTF-8")
    if _contains_lone_surrogate(text):
        _anchor_fail("malformed anchor JSON")
    return parse_anchor_object(text)


# Fast path for the exact ASCII form emitted by format_audit_anchor. All
# other shapes (including escaped keys) use the strict parser below.
_CHECKPOINT_RECORD = re.compile(
    rb'\{"seq":(0|[1-9][0-9]{0,19}),"hash":"(sha256:[0-9a-f]{64})"\}'
)


def _parse_checkpoint_record(raw: bytes, line_no: int) -> AuditAnchor:
    match = _CHECKPOINT_RECORD.fullmatch(raw)
    if match:
        seq = int(match[1])
        if seq <= _U64_MAX:
            return AuditAnchor(seq, match[2].decode("ascii"))
    try:
        text = raw.decode("utf-8")
    except UnicodeDecodeError:
        _anchor_fail(
            f"checkpoint line {line_no}: anchor file is not valid UTF-8"
        )
    if _contains_lone_surrogate(text):
        _anchor_fail(f"checkpoint line {line_no}: malformed anchor JSON")
    if all(ch in _ASCII_WHITESPACE for ch in text):
        _anchor_fail(f"checkpoint line {line_no}: blank line")
    try:
        return parse_anchor_object(text)
    except ValueError as err:
        _anchor_fail(f"checkpoint line {line_no}: {err}")


def _consume_checkpoint_line(
    raw: bytes, *, line_no: int, last_seq: int | None
) -> AuditAnchor:
    """Parse one already-sliced checkpoint JSONL line (no trailing ``\\n``)."""
    if raw.endswith(b"\r"):
        raw = raw[:-1]
    if len(raw) > MAX_CHECKPOINT_LINE_BYTES:
        _anchor_fail(f"checkpoint line {line_no}: line exceeds size limit")
    anchor = _parse_checkpoint_record(raw, line_no)
    if anchor.seq < 1:
        _anchor_fail(
            f"checkpoint line {line_no}: malformed anchor seq (checkpoint seq must be >= 1)"
        )
    if last_seq is not None and anchor.seq <= last_seq:
        _anchor_fail(
            f"checkpoint line {line_no}: seq not strictly increasing"
        )
    return anchor


def _read_checkpoint_line_capped(
    stream: Any, pending: bytearray, start: list[int], max_bytes: int
) -> tuple[bytes, bool] | None | str:
    """Read one JSONL line (without ``\\n``) with a hard byte cap.

    ``start[0]`` is the live offset into ``pending`` so consuming a line is
    O(1) (no ``del pending[:n]`` memmove). Compacts when the prefix grows large.

    Returns ``None`` at EOF with no pending content, ``\"oversize\"`` when a
    line exceeds ``max_bytes``, or ``(raw_bytes, terminated)``.
    """
    while True:
        view_start = start[0]
        nl = pending.find(b"\n", view_start)
        if nl >= 0:
            length = nl - view_start
            if length > max_bytes:
                return "oversize"
            raw = bytes(pending[view_start:nl])
            start[0] = nl + 1
            # Compact occasionally so ``pending`` stays O(chunk) not O(file).
            if start[0] > 64 * 1024 and start[0] * 2 >= len(pending):
                del pending[: start[0]]
                start[0] = 0
            return raw, True
        live = len(pending) - view_start
        if live > max_bytes:
            return "oversize"
        chunk = stream.read(64 * 1024)
        if not chunk:
            if live == 0:
                return None
            if live > max_bytes:
                return "oversize"
            raw = bytes(pending[view_start:])
            pending.clear()
            start[0] = 0
            return raw, False
        if view_start > 0 and view_start * 2 >= len(pending):
            del pending[:view_start]
            start[0] = 0
        pending.extend(chunk)


def _parse_checkpoint_stream(stream: Any) -> list[AuditAnchor]:
    """Stream-parse checkpoint JSONL from a binary readable (O(N) time)."""
    first = stream.read(3)
    if first == b"\xef\xbb\xbf":
        _anchor_fail("anchor file must not begin with a UTF-8 BOM")
    pending = bytearray(first)
    start = [0]

    out: list[AuditAnchor] = []
    last_seq: int | None = None
    line_no = 0
    saw_content = False
    last_byte_was_newline = True

    while True:
        # Allow one extra byte so a trailing CR in CRLF is not charged against
        # the per-line content cap before stripping (LF / CRLF parity).
        got = _read_checkpoint_line_capped(
            stream, pending, start, MAX_CHECKPOINT_LINE_BYTES + 1
        )
        if got is None:
            break
        line_no += 1
        if got == "oversize":
            _anchor_fail(f"checkpoint line {line_no}: line exceeds size limit")
        assert isinstance(got, tuple)
        raw, terminated = got
        saw_content = True
        last_byte_was_newline = terminated
        anchor = _consume_checkpoint_line(raw, line_no=line_no, last_seq=last_seq)
        last_seq = anchor.seq
        out.append(anchor)

    if saw_content and not last_byte_was_newline:
        _anchor_fail(f"checkpoint line {line_no}: truncated line")
    return out


def parse_checkpoint_anchor_bytes(data: bytes) -> list[AuditAnchor]:
    """Parse checkpoint-anchor JSONL into ordered pins (``seq >= 1``, strict ↑).

    An empty file yields an empty list (no checkpoints to enforce). No whole-file
    size cap — only :data:`MAX_CHECKPOINT_LINE_BYTES` per line. Walks ``data``
    with an offset cursor (O(N); no per-line remainder copies).
    """
    if not isinstance(data, (bytes, bytearray, memoryview)):
        _anchor_fail("malformed anchor JSON")
    raw = bytes(data)
    if raw.startswith(b"\xef\xbb\xbf"):
        _anchor_fail("anchor file must not begin with a UTF-8 BOM")
    if not raw:
        return []

    out: list[AuditAnchor] = []
    last_seq: int | None = None
    line_no = 0
    offset = 0
    n = len(raw)
    # Allow one extra byte so a trailing CR in CRLF is not charged against the
    # per-line content cap before stripping (LF / CRLF parity). The consume
    # helper still enforces <= MAX_CHECKPOINT_LINE_BYTES after CR strip.
    line_cap = MAX_CHECKPOINT_LINE_BYTES + 1
    while offset < n:
        nl = raw.find(b"\n", offset)
        line_no += 1
        if nl < 0:
            # Truncated final line (content without trailing newline).
            piece = raw[offset:]
            if len(piece) > line_cap:
                _anchor_fail(
                    f"checkpoint line {line_no}: line exceeds size limit"
                )
            # Force the truncated-line error path via consume + flag.
            _consume_checkpoint_line(piece, line_no=line_no, last_seq=last_seq)
            _anchor_fail(f"checkpoint line {line_no}: truncated line")
        length = nl - offset
        if length > line_cap:
            _anchor_fail(f"checkpoint line {line_no}: line exceeds size limit")
        piece = raw[offset:nl]
        offset = nl + 1
        anchor = _consume_checkpoint_line(
            piece, line_no=line_no, last_seq=last_seq
        )
        last_seq = anchor.seq
        out.append(anchor)
    return out


def _open_regular_anchor_file(path: str | os.PathLike[str], *, label: str) -> int:
    """Open ``path`` as a regular file only (Unix: ``O_NONBLOCK`` + ``fstat``)."""
    flags = os.O_RDONLY
    if hasattr(os, "O_NONBLOCK"):
        flags |= os.O_NONBLOCK
    try:
        fd = os.open(os.fspath(path), flags)
    except OSError:
        _anchor_fail(f"{label} is unreadable")
        raise AssertionError("unreachable")
    try:
        mode = os.fstat(fd).st_mode
        if stat.S_ISDIR(mode):
            os.close(fd)
            fd = -1
            _anchor_fail(f"{label} is a directory")
        if not stat.S_ISREG(mode):
            os.close(fd)
            fd = -1
            _anchor_fail(f"{label} is not a regular file")
        if hasattr(os, "set_blocking"):
            try:
                os.set_blocking(fd, True)
            except OSError:
                pass
        return fd
    except ValueError:
        if fd >= 0:
            try:
                os.close(fd)
            except OSError:
                pass
        raise
    except Exception:
        if fd >= 0:
            try:
                os.close(fd)
            except OSError:
                pass
        _anchor_fail(f"{label} is unreadable")
        raise AssertionError("unreachable")


def _read_anchor_fd_bounded(fd: int, max_bytes: int) -> bytes:
    chunks: list[bytes] = []
    total = 0
    while True:
        piece = os.read(fd, 64 * 1024)
        if not piece:
            break
        total += len(piece)
        if total > max_bytes:
            _anchor_fail("anchor file exceeds size limit")
        chunks.append(piece)
    return b"".join(chunks)


def _load_anchor_file_bytes(
    path: str | os.PathLike[str] | Path,
    *,
    max_bytes: int,
    label: str,
) -> bytes:
    fd = _open_regular_anchor_file(path, label=label)
    try:
        try:
            size = os.fstat(fd).st_size
            if size > max_bytes:
                _anchor_fail("anchor file exceeds size limit")
        except OSError:
            pass
        try:
            return _read_anchor_fd_bounded(fd, max_bytes)
        except ValueError:
            raise
        except OSError:
            _anchor_fail(f"{label} is unreadable")
            raise AssertionError("unreachable")
    finally:
        try:
            os.close(fd)
        except OSError:
            pass


def load_head_anchor_file(path: str | os.PathLike[str] | Path) -> AuditAnchor:
    """Load a head-anchor file via hardened ``O_NONBLOCK`` + ``fstat`` IO."""
    data = _load_anchor_file_bytes(
        path, max_bytes=MAX_HEAD_ANCHOR_BYTES, label="head anchor"
    )
    return parse_head_anchor_bytes(data)


def load_checkpoint_anchor_file(
    path: str | os.PathLike[str] | Path,
) -> list[AuditAnchor]:
    """Load a checkpoint-anchor JSONL file via hardened streaming IO."""
    fd = _open_regular_anchor_file(path, label="checkpoint anchor")
    try:
        stream = os.fdopen(fd, "rb")
        fd = -1  # ownership transferred to stream
        try:
            return _parse_checkpoint_stream(stream)
        finally:
            stream.close()
    except ValueError:
        raise
    except OSError:
        _anchor_fail("checkpoint anchor is unreadable")
        raise AssertionError("unreachable")
    finally:
        if fd >= 0:
            try:
                os.close(fd)
            except OSError:
                pass


def compute_audit_entry_hash(entry: Mapping[str, Any]) -> str:
    """Canonical SHA-256 digest of an audit event, excluding ``\"entry_hash\"``.

    Format: ``\"sha256:<64 lowercase hex>\"``. Byte-for-byte parity with Rust
    ``compute_audit_entry_hash`` (sorted-key compact JSON, ``ensure_ascii=False``).
    """
    if not isinstance(entry, Mapping):
        raise TypeError("entry must be a mapping")
    view = {k: v for k, v in entry.items() if k != "entry_hash"}
    digest = _sha256_hex(canonical_json(view))
    return f"sha256:{digest}"


@dataclass(frozen=True)
class AuditChainResult:
    """Outcome of verifying a weave-mcp SHA-256 audit hash chain.

    ``failure_reason`` is structural only — never includes raw line bytes,
    field values, or secrets.
    """

    valid: bool
    total_events: int
    allowed: int
    denied: int
    error: int
    chain_head: str | None
    chain_last_seq: int
    anchor_verified: bool | None
    expected_head_verified: bool | None
    failure_line: int | None
    failure_reason: str | None


def _audit_fail(
    *,
    line: int | None,
    reason: str,
    total_events: int = 0,
    allowed: int = 0,
    denied: int = 0,
    error: int = 0,
    chain_head: str | None = None,
    chain_last_seq: int = 0,
    anchor_verified: bool | None = None,
    expected_head_verified: bool | None = None,
) -> AuditChainResult:
    return AuditChainResult(
        valid=False,
        total_events=total_events,
        allowed=allowed,
        denied=denied,
        error=error,
        chain_head=chain_head,
        chain_last_seq=chain_last_seq,
        anchor_verified=anchor_verified,
        expected_head_verified=expected_head_verified,
        failure_line=line,
        failure_reason=reason,
    )


def _audit_ok(
    *,
    total_events: int,
    allowed: int,
    denied: int,
    error: int,
    chain_head: str,
    chain_last_seq: int,
    anchor_verified: bool | None,
    expected_head_verified: bool | None,
) -> AuditChainResult:
    return AuditChainResult(
        valid=True,
        total_events=total_events,
        allowed=allowed,
        denied=denied,
        error=error,
        chain_head=chain_head,
        chain_last_seq=chain_last_seq,
        anchor_verified=anchor_verified,
        expected_head_verified=expected_head_verified,
        failure_line=None,
        failure_reason=None,
    )


def _decode_audit_line(raw: str | bytes, line_no: int) -> tuple[str | None, AuditChainResult | None]:
    if isinstance(raw, bytes):
        try:
            text = raw.decode("utf-8")
        except UnicodeDecodeError:
            return None, _audit_fail(
                line=line_no,
                reason=f"audit chain line {line_no}: not valid UTF-8 JSON",
            )
    elif type(raw) is str:
        text = raw
    else:
        return None, _audit_fail(
            line=line_no,
            reason=f"audit chain line {line_no}: expected str or bytes",
        )
    if text.endswith("\n"):
        text = text[:-1]
    if text.endswith("\r"):
        text = text[:-1]
    return text, None


def _line_is_blank(text: str) -> bool:
    return all(ch.isspace() for ch in text)


def _check_audit_depth(text: str) -> None:
    """Bound nesting before decoding, independent of the Python JSON backend."""
    # A cheap upper bound avoids a Python scan for ordinary audit records.
    if text.count("[") + text.count("{") <= _AUDIT_MAX_DEPTH:
        return
    depth = 0
    quoted = escaped = False
    for ch in text:
        if quoted:
            if escaped:
                escaped = False
            elif ch == "\\":
                escaped = True
            elif ch == '"':
                quoted = False
        elif ch == '"':
            quoted = True
        elif ch in "[{":
            depth += 1
            if depth > _AUDIT_MAX_DEPTH:
                raise RecursionError
        elif ch in "]}":
            depth -= 1


def _normalize_pin_tuple(
    pin: object,
    *,
    allow_zero: bool,
    label: str,
) -> tuple[int, str] | AuditChainResult:
    """Validate an in-memory ``(seq, hash)`` pin; return fail result on error."""
    if type(pin) is not tuple or len(pin) != 2:
        return _audit_fail(
            line=None,
            reason=f"malformed {label} (expected (seq, hash) tuple)",
        )
    seq_raw, hash_raw = pin
    if type(seq_raw) is not int or isinstance(seq_raw, bool):
        return _audit_fail(
            line=None,
            reason=(
                f"malformed {label} seq (expected int >= 0)"
                if allow_zero
                else f"malformed {label} seq (expected int >= 1)"
            ),
        )
    if allow_zero:
        if seq_raw < 0:
            return _audit_fail(
                line=None,
                reason=f"malformed {label} seq (expected int >= 0)",
            )
    elif seq_raw < 1:
        return _audit_fail(
            line=None,
            reason=f"malformed {label} seq (expected int >= 1)",
        )
    if not is_audit_chain_hash(hash_raw):
        return _audit_fail(
            line=None,
            reason=(
                f"malformed {label} hash "
                "(expected sha256: followed by 64 lowercase hex digits)"
            ),
        )
    return (seq_raw, hash_raw)


def _resolve_external_anchors(
    *,
    expected_head: str | None,
    anchor: tuple[int, str] | None,
    head_anchor_path: str | os.PathLike[str] | Path | None,
    checkpoint_path: str | os.PathLike[str] | Path | None,
    head_anchor: tuple[int, str] | None,
    checkpoints: Sequence[tuple[int, str]] | None,
) -> tuple[
    str | None,
    tuple[int, str] | None,
    list[tuple[int, str]],
    AuditChainResult | None,
]:
    """Load/validate path + in-memory anchors before chain verification.

    Returns ``(expected_head, head_anchor, checkpoint_pins, early_fail)``.
    """
    if expected_head is not None and not is_audit_chain_hash(expected_head):
        return (
            None,
            None,
            [],
            _audit_fail(
                line=None,
                reason=(
                    "malformed expected_head "
                    "(expected sha256: followed by 64 lowercase hex digits)"
                ),
            ),
        )

    resolved_head: tuple[int, str] | None = None
    if head_anchor_path is not None:
        try:
            loaded = load_head_anchor_file(head_anchor_path)
        except ValueError as err:
            return None, None, [], _audit_fail(line=None, reason=str(err))
        resolved_head = (loaded.seq, loaded.hash)

    if head_anchor is not None:
        normalized = _normalize_pin_tuple(
            head_anchor, allow_zero=True, label="head_anchor"
        )
        if isinstance(normalized, AuditChainResult):
            return None, None, [], normalized
        if resolved_head is not None and resolved_head != normalized:
            return (
                None,
                None,
                [],
                _audit_fail(
                    line=None,
                    reason="conflicting head_anchor and head_anchor_path",
                ),
            )
        resolved_head = normalized

    if (
        expected_head is not None
        and resolved_head is not None
        and expected_head != resolved_head[1]
    ):
        return (
            None,
            None,
            [],
            _audit_fail(
                line=None,
                reason="conflicting expected_head and head_anchor hash",
            ),
        )

    checkpoint_pins: list[tuple[int, str]] = []
    if checkpoint_path is not None:
        try:
            loaded_pins = load_checkpoint_anchor_file(checkpoint_path)
        except ValueError as err:
            return None, None, [], _audit_fail(line=None, reason=str(err))
        checkpoint_pins = [(p.seq, p.hash) for p in loaded_pins]

    if checkpoints is not None:
        # Reject unsorted in-memory lists up front so behavior matches with or
        # without checkpoint_path (never silently sort caller-supplied order).
        normalized_mem: list[tuple[int, str]] = []
        for pin in checkpoints:
            normalized = _normalize_pin_tuple(
                pin, allow_zero=False, label="checkpoint"
            )
            if isinstance(normalized, AuditChainResult):
                return None, None, [], normalized
            seq, hash_value = normalized
            if normalized_mem and seq <= normalized_mem[-1][0]:
                return (
                    None,
                    None,
                    [],
                    _audit_fail(
                        line=None,
                        reason="checkpoint seq not strictly increasing",
                    ),
                )
            normalized_mem.append((seq, hash_value))

        # O(N) merge: dict lookup instead of scanning the growing pin list.
        by_seq: dict[int, str] = {s: h for s, h in checkpoint_pins}
        had_path_pins = bool(checkpoint_pins)
        merged: list[tuple[int, str]] = []
        for seq, hash_value in normalized_mem:
            existing = by_seq.get(seq)
            if existing is not None:
                if existing != hash_value:
                    return (
                        None,
                        None,
                        [],
                        _audit_fail(
                            line=None,
                            reason=f"conflicting checkpoint pin at seq {seq}",
                        ),
                    )
                # Same pin already present from path — keep path order/hash.
                continue
            by_seq[seq] = hash_value
            merged.append((seq, hash_value))
        if not had_path_pins:
            # In-memory-only: keep encounter order (monotonic check below).
            checkpoint_pins = merged
        elif merged:
            # Path pins + sorted extras: merge by seq (memory already monotonic).
            checkpoint_pins = sorted(by_seq.items(), key=lambda item: item[0])

    if anchor is not None:
        normalized = _normalize_pin_tuple(
            anchor, allow_zero=False, label="anchor"
        )
        if isinstance(normalized, AuditChainResult):
            return None, None, [], normalized
        seq, hash_value = normalized
        by_seq = {s: h for s, h in checkpoint_pins}
        existing = by_seq.get(seq)
        if existing is not None:
            if existing != hash_value:
                return (
                    None,
                    None,
                    [],
                    _audit_fail(
                        line=None,
                        reason=(
                            f"conflicting anchor / checkpoint pin at seq {seq}"
                        ),
                    ),
                )
        else:
            insert_at = len(checkpoint_pins)
            for i, (s, _) in enumerate(checkpoint_pins):
                if s > seq:
                    insert_at = i
                    break
            checkpoint_pins.insert(insert_at, (seq, hash_value))

    # Reject non-monotonic checkpoint lists supplied in-memory.
    for i in range(1, len(checkpoint_pins)):
        if checkpoint_pins[i][0] <= checkpoint_pins[i - 1][0]:
            return (
                None,
                None,
                [],
                _audit_fail(
                    line=None,
                    reason="checkpoint seq not strictly increasing",
                ),
            )

    return expected_head, resolved_head, checkpoint_pins, None


def _verify_audit_chain_lines_resolved(
    lines: Iterable[str | bytes],
    *,
    expected_head: str | None,
    resolved_head: tuple[int, str] | None,
    checkpoint_pins: list[tuple[int, str]],
    had_legacy_anchor: bool,
) -> AuditChainResult:
    """Single-pass chain verify against already-resolved external pins (O(N))."""
    had_checkpoint_pins = bool(checkpoint_pins)
    had_expected_head = expected_head is not None or resolved_head is not None

    expected_seq = 1
    expected_prev = AUDIT_CHAIN_GENESIS_HASH
    total = 0
    allowed = 0
    denied = 0
    error = 0
    last_seq = 0
    chain_head = AUDIT_CHAIN_GENESIS_HASH
    checkpoint_idx = 0
    line_no = 0

    for raw in lines:
        line_no += 1
        text, early_line = _decode_audit_line(raw, line_no)
        if early_line is not None:
            return early_line
        assert text is not None
        if _line_is_blank(text):
            return _audit_fail(
                line=line_no,
                reason=f"audit chain line {line_no}: blank line in chained audit log",
                total_events=total,
                allowed=allowed,
                denied=denied,
                error=error,
                chain_head=chain_head if total else None,
                chain_last_seq=last_seq,
            )

        try:
            _check_audit_depth(text)
            value = json.loads(text)
        except RecursionError:
            return _audit_fail(
                line=line_no,
                reason=f"audit chain line {line_no}: nesting depth exceeded",
                total_events=total,
                allowed=allowed,
                denied=denied,
                error=error,
                chain_head=chain_head if total else None,
                chain_last_seq=last_seq,
            )
        except (TypeError, ValueError, json.JSONDecodeError):
            return _audit_fail(
                line=line_no,
                reason=f"audit chain line {line_no}: malformed JSON",
                total_events=total,
                allowed=allowed,
                denied=denied,
                error=error,
                chain_head=chain_head if total else None,
                chain_last_seq=last_seq,
            )
        if type(value) is not dict:
            return _audit_fail(
                line=line_no,
                reason=f"audit chain line {line_no}: expected a JSON object",
                total_events=total,
                allowed=allowed,
                denied=denied,
                error=error,
                chain_head=chain_head if total else None,
                chain_last_seq=last_seq,
            )

        ts = value.get("ts")
        if type(ts) is not str or parse_rfc3339_utc(ts) is None:
            return _audit_fail(
                line=line_no,
                reason=f"audit chain line {line_no}: invalid ts timestamp",
                total_events=total,
                allowed=allowed,
                denied=denied,
                error=error,
                chain_head=chain_head if total else None,
                chain_last_seq=last_seq,
            )

        decision = value.get("decision")
        if type(decision) is not str or decision not in _AUDIT_DECISIONS:
            return _audit_fail(
                line=line_no,
                reason=f"audit chain line {line_no}: invalid decision",
                total_events=total,
                allowed=allowed,
                denied=denied,
                error=error,
                chain_head=chain_head if total else None,
                chain_last_seq=last_seq,
            )

        seq = value.get("seq")
        if type(seq) is not int or isinstance(seq, bool):
            return _audit_fail(
                line=line_no,
                reason=f"audit chain line {line_no}: missing or wrong-typed seq",
                total_events=total,
                allowed=allowed,
                denied=denied,
                error=error,
                chain_head=chain_head if total else None,
                chain_last_seq=last_seq,
            )
        if seq != expected_seq:
            return _audit_fail(
                line=line_no,
                reason=f"audit chain line {line_no}: seq mismatch",
                total_events=total,
                allowed=allowed,
                denied=denied,
                error=error,
                chain_head=chain_head if total else None,
                chain_last_seq=last_seq,
            )

        prev_hash = value.get("prev_hash")
        if type(prev_hash) is not str:
            return _audit_fail(
                line=line_no,
                reason=f"audit chain line {line_no}: missing or wrong-typed prev_hash",
                total_events=total,
                allowed=allowed,
                denied=denied,
                error=error,
                chain_head=chain_head if total else None,
                chain_last_seq=last_seq,
            )
        if not is_audit_chain_hash(prev_hash):
            return _audit_fail(
                line=line_no,
                reason=f"audit chain line {line_no}: malformed sha256 hash format",
                total_events=total,
                allowed=allowed,
                denied=denied,
                error=error,
                chain_head=chain_head if total else None,
                chain_last_seq=last_seq,
            )
        if prev_hash != expected_prev:
            return _audit_fail(
                line=line_no,
                reason=f"audit chain line {line_no}: prev_hash mismatch",
                total_events=total,
                allowed=allowed,
                denied=denied,
                error=error,
                chain_head=chain_head if total else None,
                chain_last_seq=last_seq,
            )

        entry_hash = value.get("entry_hash")
        if type(entry_hash) is not str:
            return _audit_fail(
                line=line_no,
                reason=f"audit chain line {line_no}: missing or wrong-typed entry_hash",
                total_events=total,
                allowed=allowed,
                denied=denied,
                error=error,
                chain_head=chain_head if total else None,
                chain_last_seq=last_seq,
            )
        if not is_audit_chain_hash(entry_hash):
            return _audit_fail(
                line=line_no,
                reason=f"audit chain line {line_no}: malformed sha256 hash format",
                total_events=total,
                allowed=allowed,
                denied=denied,
                error=error,
                chain_head=chain_head if total else None,
                chain_last_seq=last_seq,
            )

        try:
            computed = compute_audit_entry_hash(value)
        except RecursionError:
            return _audit_fail(
                line=line_no,
                reason=f"audit chain line {line_no}: nesting depth exceeded",
                total_events=total,
                allowed=allowed,
                denied=denied,
                error=error,
                chain_head=chain_head if total else None,
                chain_last_seq=last_seq,
            )
        except (TypeError, ValueError, UnicodeEncodeError):
            return _audit_fail(
                line=line_no,
                reason=f"audit chain line {line_no}: failed to canonicalize entry",
                total_events=total,
                allowed=allowed,
                denied=denied,
                error=error,
                chain_head=chain_head if total else None,
                chain_last_seq=last_seq,
            )
        if computed != entry_hash:
            return _audit_fail(
                line=line_no,
                reason=f"audit chain line {line_no}: entry_hash mismatch",
                total_events=total,
                allowed=allowed,
                denied=denied,
                error=error,
                chain_head=chain_head if total else None,
                chain_last_seq=last_seq,
            )

        while (
            checkpoint_idx < len(checkpoint_pins)
            and checkpoint_pins[checkpoint_idx][0] == expected_seq
        ):
            anchor_seq, anchor_hash = checkpoint_pins[checkpoint_idx]
            if entry_hash != anchor_hash:
                return _audit_fail(
                    line=line_no,
                    reason=(
                        f"audit chain line {line_no}: "
                        f"anchor hash mismatch at seq {anchor_seq}"
                    ),
                    total_events=total,
                    allowed=allowed,
                    denied=denied,
                    error=error,
                    chain_head=chain_head if total else None,
                    chain_last_seq=last_seq,
                )
            checkpoint_idx += 1

        total += 1
        if decision == "allowed":
            allowed += 1
        elif decision == "denied":
            denied += 1
        else:
            error += 1
        last_seq = expected_seq
        chain_head = entry_hash
        expected_prev = entry_hash
        if expected_seq == (1 << 64) - 1:
            return _audit_fail(
                line=line_no,
                reason=f"audit chain line {line_no}: seq overflow",
                total_events=total,
                allowed=allowed,
                denied=denied,
                error=error,
                chain_head=chain_head,
                chain_last_seq=last_seq,
            )
        expected_seq += 1

    if checkpoint_idx < len(checkpoint_pins):
        return _audit_fail(
            line=None,
            reason="audit log does not reach anchor seq",
            total_events=total,
            allowed=allowed,
            denied=denied,
            error=error,
            chain_head=chain_head if total else AUDIT_CHAIN_GENESIS_HASH,
            chain_last_seq=last_seq,
            anchor_verified=False,
        )

    anchor_verified: bool | None = None
    if had_checkpoint_pins or had_legacy_anchor:
        anchor_verified = True

    if resolved_head is not None:
        head_seq, head_hash = resolved_head
        if last_seq != head_seq or chain_head != head_hash:
            return _audit_fail(
                line=None,
                reason="audit chain head mismatch",
                total_events=total,
                allowed=allowed,
                denied=denied,
                error=error,
                chain_head=chain_head,
                chain_last_seq=last_seq,
                anchor_verified=anchor_verified,
                expected_head_verified=False,
            )
    elif expected_head is not None and chain_head != expected_head:
        return _audit_fail(
            line=None,
            reason="audit chain head mismatch",
            total_events=total,
            allowed=allowed,
            denied=denied,
            error=error,
            chain_head=chain_head,
            chain_last_seq=last_seq,
            anchor_verified=anchor_verified,
            expected_head_verified=False,
        )

    return _audit_ok(
        total_events=total,
        allowed=allowed,
        denied=denied,
        error=error,
        chain_head=chain_head,
        chain_last_seq=last_seq,
        anchor_verified=anchor_verified,
        expected_head_verified=True if had_expected_head else None,
    )


def verify_audit_chain_lines(
    lines: Iterable[str | bytes],
    *,
    expected_head: str | None = None,
    anchor: tuple[int, str] | None = None,
    head_anchor_path: str | os.PathLike[str] | Path | None = None,
    checkpoint_path: str | os.PathLike[str] | Path | None = None,
    head_anchor: tuple[int, str] | None = None,
    checkpoints: Sequence[tuple[int, str]] | None = None,
) -> AuditChainResult:
    """Verify a SHA-256 hash-chained weave-mcp audit JSONL sequence.

    Enforces blank-line rejection, strict RFC 3339 ``ts``, ``decision`` in
    ``{allowed, denied, error}``, monotonic 1-based ``seq``, ``prev_hash`` /
    ``entry_hash`` format and linkage, and optional ``anchor`` /
    ``expected_head`` / external head+checkpoint pins. Failure reasons never
    echo raw contents. JSON may nest up to 127 containers including the root.
    """
    (
        expected_head,
        resolved_head,
        checkpoint_pins,
        early,
    ) = _resolve_external_anchors(
        expected_head=expected_head,
        anchor=anchor,
        head_anchor_path=head_anchor_path,
        checkpoint_path=checkpoint_path,
        head_anchor=head_anchor,
        checkpoints=checkpoints,
    )
    if early is not None:
        return early
    return _verify_audit_chain_lines_resolved(
        lines,
        expected_head=expected_head,
        resolved_head=resolved_head,
        checkpoint_pins=checkpoint_pins,
        had_legacy_anchor=anchor is not None,
    )


def _open_regular_audit_file(path: str | os.PathLike[str]) -> int:
    """Open ``path`` as a regular file only (Unix: ``O_NONBLOCK`` + ``fstat``)."""
    flags = os.O_RDONLY
    if hasattr(os, "O_NONBLOCK"):
        flags |= os.O_NONBLOCK
    try:
        fd = os.open(os.fspath(path), flags)
    except OSError as err:
        raise OSError(f"audit log is unreadable: {err.strerror}") from None
    try:
        mode = os.fstat(fd).st_mode
        if stat.S_ISDIR(mode):
            os.close(fd)
            raise OSError("audit log is a directory")
        if not stat.S_ISREG(mode):
            os.close(fd)
            raise OSError("audit log is not a regular file")
        # Drop O_NONBLOCK for subsequent reads on regular files.
        if hasattr(os, "set_blocking"):
            os.set_blocking(fd, True)
        return fd
    except Exception:
        try:
            os.close(fd)
        except OSError:
            pass
        raise


def _iter_bounded_audit_lines(fd: int) -> Iterable[bytes]:
    """Yield JSONL content lines (without ``\\n``), enforcing the 1 MiB cap.

    Raises ``ValueError`` with a structural message on oversized or truncated
    trailing lines (no final newline after content).
    """
    buf = bytearray()
    line_no = 0
    saw_content = False
    last_terminated = True

    while True:
        chunk = os.read(fd, 64 * 1024)
        if not chunk:
            break
        saw_content = True
        start = 0
        for i, byte in enumerate(chunk):
            if byte == 0x0A:  # \n
                line_no += 1
                piece = chunk[start:i]
                if buf:
                    buf.extend(piece)
                    line = bytes(buf)
                    buf.clear()
                else:
                    line = bytes(piece)
                if len(line) > _AUDIT_MAX_LINE_BYTES:
                    raise ValueError(
                        f"audit chain line {line_no}: line exceeds {_AUDIT_MAX_LINE_BYTES} byte limit"
                    )
                yield line
                start = i + 1
                last_terminated = True
            else:
                last_terminated = False
        rem = chunk[start:]
        if rem:
            if len(buf) + len(rem) > _AUDIT_MAX_LINE_BYTES:
                line_no += 1
                raise ValueError(
                    f"audit chain line {line_no}: line exceeds {_AUDIT_MAX_LINE_BYTES} byte limit"
                )
            buf.extend(rem)
            last_terminated = False

    if buf:
        line_no += 1
        if len(buf) > _AUDIT_MAX_LINE_BYTES:
            raise ValueError(
                f"audit chain line {line_no}: line exceeds {_AUDIT_MAX_LINE_BYTES} byte limit"
            )
        # Truncated trailing content (no final newline) fails closed.
        raise ValueError(f"audit chain line {line_no}: truncated line")

    if saw_content and not last_terminated:
        # Unreachable when buf empty implies last_terminated, but keep guard.
        raise ValueError(f"audit chain line {line_no}: truncated line")


def verify_audit_log(
    path: str | os.PathLike[str],
    *,
    expected_head: str | None = None,
    anchor: tuple[int, str] | None = None,
    head_anchor_path: str | os.PathLike[str] | Path | None = None,
    checkpoint_path: str | os.PathLike[str] | Path | None = None,
    head_anchor: tuple[int, str] | None = None,
    checkpoints: Sequence[tuple[int, str]] | None = None,
) -> AuditChainResult:
    """Stream-verify a weave-mcp audit JSONL file (constant memory, 1 MiB/line).

    Rejects non-regular files safely on Unix (``O_RDONLY|O_NONBLOCK`` +
    ``S_ISREG``) so FIFOs/devices/sockets/directories cannot hang the caller.
    Optional ``head_anchor_path`` / ``checkpoint_path`` are loaded via the same
    hardened reader before chain verification.
    """
    # Parse external anchor files first so structural failures never depend on
    # audit-log IO (and never echo planted secrets from those files).
    (
        expected_head,
        resolved_head,
        _checkpoint_pins,
        early,
    ) = _resolve_external_anchors(
        expected_head=expected_head,
        anchor=anchor,
        head_anchor_path=head_anchor_path,
        checkpoint_path=checkpoint_path,
        head_anchor=head_anchor,
        checkpoints=checkpoints,
    )
    if early is not None:
        return early

    try:
        fd = _open_regular_audit_file(path)
    except OSError as err:
        # Structural only — path may be attacker-controlled; avoid echoing it.
        # Do not match ENOENT's "No such file or directory" as a directory.
        msg = str(err)
        if (
            isinstance(err, IsADirectoryError)
            or getattr(err, "errno", None) == errno.EISDIR
            or msg == "audit log is a directory"
        ):
            reason = "audit log is a directory"
        elif msg == "audit log is not a regular file" or "not a regular file" in msg:
            reason = "audit log is not a regular file"
        else:
            reason = "audit log is unreadable"
        return _audit_fail(line=None, reason=reason)

    try:
        try:
            # Single resolve + single-pass verify (no second pin merge walk).
            return _verify_audit_chain_lines_resolved(
                _iter_bounded_audit_lines(fd),
                expected_head=expected_head,
                resolved_head=resolved_head,
                checkpoint_pins=_checkpoint_pins,
                had_legacy_anchor=anchor is not None,
            )
        except ValueError as err:
            return _audit_fail(line=None, reason=str(err))
        except OSError:
            return _audit_fail(line=None, reason="audit log read error")
    finally:
        try:
            os.close(fd)
        except OSError:
            pass
