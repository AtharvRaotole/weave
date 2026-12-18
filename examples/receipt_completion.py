"""Verify two approved writes using synthetic attempt-scoped backend evidence."""
from __future__ import annotations

from secrets import token_bytes, token_hex

import weave
from weave.completion import RequiredWrite, WriteEvidence, assess_completion, operation_key
from weave.governance import args_hash, plan_hash


def scenario(mode="success"):
    state, journal, attempts = {}, [], []
    secret, run_id = token_bytes(32), token_hex(16)
    # The host chooses these exact operations before model work.
    target = ("alpha", "beta")
    intent = tuple(RequiredWrite(i, "mark", args_hash({"args": [name], "kwargs": {}}))
                   for i, name in enumerate(target))

    @weave.declare(effect="irreversible")
    def mark(name: str) -> str:
        index = len(attempts)
        attempts.append(name)
        # This is the authoritative toy backend, not the tool wrapper or ledger.
        if mode == "timeout" and name == "beta":
            # No definitive backend outcome: leave the journal without a record.
            raise TimeoutError("result unavailable")
        suppressed = ((mode == "silent_noop" and name == "beta")
                      or (mode == "silent_first" and name == "alpha"))
        if suppressed:
            journal.append((index, name, "not_committed", token_hex(16)))
        else:
            state[name] = "done"
            journal.append((index, name, "confirmed", token_hex(16)))
        return "ok"

    tool = weave.WeaveTool([mark], approve=lambda p: mode != "denied" and plan_hash(p) == approval_digest,
                           receipt_secret=secret)
    source = 'mark("alpha")\nmark("beta")\n'
    plan = tool.plan(source)
    approval_digest = plan_hash(plan)
    if mode == "denied":
        tool.run(source)
        return assess_completion(plan, tool.last_receipt, secret=secret, run_id=run_id,
                                 required=intent, evidence=[]), state
    tool.run(source)
    digest = plan_hash(plan)
    observed = [
        WriteEvidence(operation_key(digest, run_id, RequiredWrite(
            index, "mark", args_hash({"args": [name], "kwargs": {}}))),
            outcome, proof)
        for index, name, outcome, proof in journal
    ]
    return assess_completion(plan, tool.last_receipt, secret=secret, run_id=run_id,
                             required=intent, evidence=observed), state


if __name__ == "__main__":
    for mode in ("success", "silent_noop", "silent_first", "timeout", "denied"):
        result, _ = scenario(mode)
        print(mode, result.status, f"{result.confirmed}/{result.required}")
