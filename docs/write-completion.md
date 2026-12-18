# Verify completion separately from approval

An approval receipt authorizes a plan. It does not prove that any write happened. A tool can return normally and Weave can record a committed ledger row even when the backend silently did not apply a requested update. Final model text is not execution evidence either.

`weave.completion.assess_completion` is an opt-in, non-executing reference helper for fixed, ordered write intents. It never dispatches, retries, changes product defaults, or declares unrelated work complete.

1. Before execution, the host establishes the exact expected write intent separately from the model: an ordered list of tool names and argument hashes. Use `args_hash({"args": [...], "kwargs": {...}})` on canonical JSON-safe invocation arguments. Bind this intent to your trusted approval process and verify the exact plan. Each required write must have one definite call site. Do not derive requirements from model text, a scorecard, or what happened to run. The helper checks the signed plan and its write tool sites; it does not infer or authorize host intent from the planner's display strings.
2. Use a unique host/adapter run ID scoped to this one attempt and bound to the backend journal. It is not necessarily the Weave ledger ID. Your backend adapter must correlate the actual observed operation ordinal, tool, and arguments with the attempted run and use those observations to compute its `operation_key`. Do not compute evidence keys from the expectation alone. Weave's ledger shortcut when a run ID is present is not evidence; a replayed ledger result must not masquerade as a fresh write.
3. Only a trusted adapter can say `confirmed`: for example, use a durable transaction/operation acknowledgment or an authoritative read-back correlated with this attempt. A current value that could already have existed is not enough. Each confirmation or definite non-commit must have a distinct backend proof ID (use operation-level IDs for transactions with multiple writes). Missing/ambiguous, eventual-consistency or lost-response cases are `unknown`, not definite non-commit. Never route tool-result strings or untrusted model-supplied JSON into this evidence adapter.
4. Mark the host workflow complete only on `complete`. A definitive non-commit yields `incomplete`; unresolved operations yield `unknown`; contradictory, duplicate, stale-run, unexpected or malformed evidence yields `invalid`. A missing or non-verifying receipt yields `unverified_approval` and does not imply that no action took place. If results are not complete, reconcile using authoritative backend state; do not automatically retry possible effects.

This helper is not a security boundary against an untrusted adapter, not a new receipt format, and not a general workflow engine for dynamic/branching writes. For data-dependent operations, first derive intent from trusted reads or use an adapter with a stronger domain-specific contract.

Run `python examples/receipt_completion.py` after installing a source build. The local toy backend shows both writes confirmed, one silent no-op despite ordinary `ok` returns, an uncertain response after the first write, and denial with no writes.

The [SQLite regression](../tests/python/test_completion_sqlite.py) exercises the
real `WeaveTool` path in offline CI. A toy counter update and its attempt-bound
journal record share one database transaction. A fresh read-only connection
can confirm a commit even if the tool response is lost, without replaying the
write. An already-correct value alone does not confirm the current attempt.
