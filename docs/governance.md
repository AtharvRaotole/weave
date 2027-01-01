# Pre-execution governance

Weave can enforce **plan-level policy**, issue **cryptographic approval
receipts**, and record **idempotent writes** before any host side effect runs.
Safe defaults are on for `WeaveTool`. Pass `legacy_defaults=True` to turn off the safe defaults.

Related: [production](production.md), [privacy](privacy.md),
[observability](observability.md),
[cancellation and retries](cancellation-and-retries.md).

## What you get

| Layer | Hook | When it runs | Failure mode |
| --- | --- | --- | --- |
| Policy engine | `WeaveTool(..., policy=...)` | After static check, before any tool call | `deny` / evaluator errors abort; messages redact host exceptions |
| Human / host approval | `approve=` (existing) | Writing plans, or whenever policy returns `require_approval` | `[not approved]`; approval exceptions redact like tools |
| Approval receipt | automatic when a writing plan is allowed; HMAC when `receipt_secret=` is set | Issued after policy/approve; re-hashed and verified immediately before execution | Fail closed on plan-hash / HMAC mismatch |
| Write ledger | on by default; `write_ledger=` to replace it | Around each `reversible` / `irreversible` call | `committed` returns the stored result only when tool/args match; `pending` / `indeterminate` / `failed` / identity mismatch refuse to double-fire |
| Runtime write targets | on by default | Before any call, unless `approve=`, `write_gate=`, or `allow_runtime_write_targets=True`. A computed payload on a literal target is allowed. If `writes=` is omitted, any non-literal argument is treated as a possible target. | `[policy denied]` |
| Effect capability | on by default | Around each in-process tool call | A read-labeled tool that calls `weave.note_write` is halted |

Nothing here changes scripts that only read, unless a policy explicitly
`require_approval`s them.

## Quick start

```python
import weave
from weave import RulePolicy, PolicyRule, MemoryWriteLedger

@weave.declare(effect="read", arity=1)
def get_user(user_id: str) -> dict:
    return {"id": user_id, "plan": "pro"}

@weave.declare(effect="irreversible")
def charge(user_id: str, cents: int) -> dict:
    return {"charged": cents}

policy = RulePolicy(
    [
        PolicyRule(effect="deny", tools={"charge"}, max_writes=3, reason="too many charges"),
        PolicyRule(effect="require_approval", effects={"irreversible"}, reason="money movement"),
        PolicyRule(effect="allow", effects={"read", "pure"}),
    ],
    default="deny",
    policy_id="payments-v1",
)

ledger = MemoryWriteLedger()  # or SqliteWriteLedger("writes.sqlite")

tool = weave.WeaveTool(
    [get_user, charge],
    policy=policy,
    approve=lambda plan: True,          # host UI / ticket / break-glass
    write_ledger=ledger,
    receipt_secret="replace-me",        # HMAC-SHA256 over the receipt body
    run_id="job-42",                    # retry scope; rows still bind tool+args
)

print(tool.run('u = get_user("u1")\nprint(charge(u["id"], 500))\n'))
print(tool.last_receipt.to_dict())      # audit trail; never contains the secret
print(tool.last_policy_decision)        # PolicyDecision(...)
# A later script with different arguments under the same run_id fails closed
# (never silently returns the first charge's result).
```

On a successful writing run, `tool.last_receipt` holds an
`ApprovalReceipt(plan_hash=..., approved_at=..., approver=..., policy_id=...,
allowed_writes=..., signature=...)`. HMAC signing requires `receipt_secret=`;
without it the receipt is hash-only. Verify offline with
`weave.verify_receipt(receipt, expected_plan_hash, secret)`.

## Policy engine

### `PolicyDecision`

```python
PolicyDecision(
    effect="allow" | "deny" | "require_approval",
    reason="...",
    policy_id="payments-v1",   # optional
    metadata={},               # optional, JSON-friendly
)
```

A policy is any object with `evaluate(plan, context=None) -> PolicyDecision`,
or a callable `(plan) -> ...` / `(plan, context) -> ...`. Invalid returns and
raised exceptions become **deny** (fail closed). Exception text is redacted
unless it is a `weave.ToolError` or the tool was constructed with `debug=True`.

### `RulePolicy` (zero dependencies)

Declarative rules over the static plan. The default combining rule is
deny-overrides: any matching deny wins over allow. Pass
`combining="first_match"` for the old first-applicable order.
`overlapping_rules()` lists rule pairs that can both match and disagree.

- `tools={"charge", "refund"}` — plan mentions at least one of these tools
- `effects={"irreversible"}` — plan mentions at least one of these effect classes
- `max_writes=N` / `max_calls=N` — match when the plan's write/call **upper bound**
  exceeds `N`. If that bound is unknown (`max_count` or `max_calls` is `None`
  because a loop length is known only at run time), the rule matches. The
  budget fails closed instead of treating the unknown count as 0.
- `arg_predicate=fn` — `fn(call_dict) -> bool`; rule matches if any call is true
- `default="allow" | "deny"` when no rule matches

```python
from weave import RulePolicy, PolicyRule

policy = RulePolicy(
    [
        {"effect": "deny", "tools": ["shell"], "reason": "shell disabled"},
        PolicyRule(effect="allow", effects=frozenset({"read", "pure"})),
    ],
    default="deny",
)
```

### OPA and Cedar adapters

`OpaPolicy` and `CedarPolicy` are thin, optional adapters. They do **not** add
package dependencies. Both default to fail-closed.

**OPA** — HTTP data API or `opa` CLI:

```python
from weave import OpaPolicy

# POST {"input": {"plan": {...}, "context": {...}}} -> {"result": {"effect": "allow", ...}}
policy = OpaPolicy(url="http://127.0.0.1:8181/v1/data/weave/allow", timeout_s=2.0)

# Or: opa eval -d policy.rego -i input.json 'data.weave.allow'
policy = OpaPolicy(policy_files=["policy.rego"], package_path="weave/allow", timeout_s=2.0)
```

**Cedar** — build a structured authorization request, then delegate:

```python
from weave import CedarPolicy

policy = CedarPolicy(
    evaluator=lambda request: "Allow",  # or wire cedarpy / your PDP
    principal='User::"agent"',
    action='Action::"run_plan"',
    resource='Resource::"weave_plan"',
)
# request["context"] includes plan_hash, tools, effects, normalized calls;
# caller policy_context is nested under request["context"]["context"].
```

### Interaction with `approve=`

1. `policy` runs first on the static plan.
2. `deny` → `[policy denied] Nothing ran...` (no tool calls).
3. `require_approval` → call `approve=`; if it is missing, deny.
4. `allow` → still call `approve=` when it is configured and the plan may write
   (existing behavior).
5. Read-only plans skip `approve=` unless policy forced `require_approval`.

## Approval receipts

```python
from weave import issue_receipt, verify_receipt, plan_hash

plan = tool.plan(source)
receipt = issue_receipt(plan, approver="alice", policy_id="payments-v1", secret="...")
assert verify_receipt(receipt, plan_hash(plan), secret="...")
```

`plan_hash` is SHA-256 over canonical sorted-key JSON of the normalized call
list (tool, effect, counts, args, writes, positions) plus plan totals. Receipts
store `allowed_writes` (tool names) and, when `receipt_secret=` is supplied, an
HMAC-SHA256 `signature` verified with `hmac.compare_digest`. WeaveTool re-hashes
the live plan and verifies the receipt immediately before execution: that catches
in-process plan mutation during an `approve=` / policy callback (a TOCTOU window
inside the host process), not a distributed race against an external planner.

Receipts are exposed on `tool.last_receipt` for audit logs and traces. The
signing secret never appears in the receipt dict or model-facing output.

## Idempotent write ledger

Keys default to `(plan_hash, call_index, tool_name, args_hash)`. Pass `run_id=`
to WeaveTool to key rows as `(run_id, call_index)` so a job can retry the **same**
script after a crash. Every row still stores `plan_hash`, `tool_name`, and
`args_hash`; on a key hit the guard checks those fields and raises
`IndeterminateWriteError` if they differ — so a second script under the same
`run_id` cannot silently return another call's committed result.

Lifecycle:

```
pending → committed (stores a JSON-safe result)
       → failed
       → indeterminate   # crash / timeout / unconfirmed result
```

Before each write:

- **committed** and identity matches → return the stored result; do not call again
- **pending** / **indeterminate** / **failed**, or identity mismatch → raise
  `IndeterminateWriteError` (a `ToolError`) so the model sees a clear refusal
  instead of a double charge

### Backends

```python
from weave import MemoryWriteLedger, SqliteWriteLedger

memory = MemoryWriteLedger()
sqlite = SqliteWriteLedger("var/writes.sqlite")  # WAL + synchronous=FULL

# After a crash, pending rows are still pending on disk:
n = sqlite.recover_pending()          # mark them indeterminate
sqlite.resolve_indeterminate(
    key,
    "committed",                      # or "failed" / "indeterminate"
    result={"ok": True},
)
```

`write_ledger=` wraps tools in-process (same constraint as `write_gate=`): it
cannot be combined with `worker_pool=` or a custom `engine=`.

## Privacy

Governance follows the same redaction rules as host tools and `approve=`:

- Policy / approval / ledger operator errors show the exception **type** only,
  unless they raise `weave.ToolError` or you set `debug=True`.
- Receipts and policy metadata must not include secrets; do not put tokens in
  `reason` or `policy_context` if that context is logged.
- Planted-secret coverage lives in `tests/python/test_governance.py` alongside
  `tests/python/test_privacy.py`.

## Static `policy.json` / `policy_digest`

For MCP / CLI gate files (`deny_unknown_fields`), Python and TypeScript expose
the same strict validator and content digest as `weave policy check|digest`:

```python
from weave import load_policy_file, parse_policy_str, policy_digest

report = parse_policy_str('{"forbid_writes": true, "deny_tools": ["charge"]}')
assert report.policy_digest == policy_digest('{"forbid_writes": true, "deny_tools": ["charge"]}')
report = load_policy_file("policy.json")  # regular file only, max 1 MiB
```

`policy_digest` is `sha256:` + SHA-256 of the **exact UTF-8 bytes** (whitespace
and key order change the digest). Shared vectors:
[`tests/fixtures/policy_digest_vectors.json`](../tests/fixtures/policy_digest_vectors.json).

## Testing

```bash
pytest tests/python/test_governance.py tests/python/test_policy_digest.py tests/python/test_plan.py tests/python/test_privacy.py
```
