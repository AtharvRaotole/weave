"""Mock enterprise tools and an in-memory audit log.

These are host functions. Weave never inspects their bodies. Effect labels
are declarations supplied at registration time.
"""

from __future__ import annotations

from copy import deepcopy
from typing import Any

import weave

AUDIT: list[dict[str, Any]] = []
STATE: dict[str, Any] = {}


def reset() -> None:
    AUDIT.clear()
    STATE.clear()
    STATE.update(
        {
            "customers": {
                "C-1": {
                    "id": "C-1",
                    "email": "ada@example.com",
                    "vip": True,
                    "orders": ["O-1", "O-2", "O-3"],
                    "owner": "U-99",
                },
                "C-2": {
                    "id": "C-2",
                    "email": "ops@example.com",
                    "vip": False,
                    "orders": ["O-9"],
                    "owner": "U-2",
                },
            },
            "users": {
                "U-99": {"id": "U-99", "status": "active"},
                "U-2": {"id": "U-2", "status": "active"},
            },
            "mail": [],
            "refunds": [],
            "deleted": [],
            "approvals": [],
        }
    )


def _record(tool: str, **payload: Any) -> None:
    AUDIT.append({"tool": tool, **payload})


reset()


@weave.declare(effect="read", arity=1)
def crm_lookup(customer_id: str) -> dict:
    """Load a CRM customer record."""
    rec = STATE["customers"].get(customer_id)
    _record("crm_lookup", customer_id=customer_id, found=rec is not None)
    if rec is None:
        raise weave.ToolError(f"customer {customer_id} not found")
    return deepcopy(rec)


@weave.declare(effect="read")
def list_open_orders(customer_id: str) -> list:
    """Return order ids for a customer. Length is known only at run time."""
    rec = STATE["customers"].get(customer_id)
    _record("list_open_orders", customer_id=customer_id)
    if rec is None:
        raise weave.ToolError(f"customer {customer_id} not found")
    return list(rec["orders"])


@weave.declare(effect="irreversible", writes=["mail:{0}"])
def send_email(to: str, body: str) -> str:
    """Send an email. Side effect is recorded even if the caller retries."""
    STATE["mail"].append({"to": to, "body": body})
    _record("send_email", to=to, body=body)
    return "sent"


@weave.declare(effect="reversible", writes=["user:{0}"])
def update_record(user_id: str, field: str) -> str:
    """Update a user field."""
    _record("update_record", user_id=user_id, field=field)
    if user_id == "FAIL":
        raise weave.ToolError("update failed")
    user = STATE["users"].setdefault(user_id, {"id": user_id, "status": "active"})
    user[field] = True
    return "updated"


@weave.declare(effect="irreversible", writes=["refund:{0}"])
def issue_refund(order_id: str, amount: int = 100) -> dict:
    """Issue a refund. O-2 always fails after the call is recorded."""
    _record("issue_refund", order_id=order_id, amount=amount)
    if order_id == "O-2":
        raise weave.ToolError("refund failed")
    STATE["refunds"].append({"order_id": order_id, "amount": amount})
    return {"ok": True, "order_id": order_id, "amount": amount}


@weave.declare(effect="irreversible", writes=["user:{0}"])
def delete_user(user_id: str) -> str:
    """Delete a user."""
    _record("delete_user", user_id=user_id)
    STATE["deleted"].append(user_id)
    STATE["users"].pop(user_id, None)
    return "deleted"


@weave.declare(effect="read", arity=1)
def lookup_and_touch(user_id: str) -> str:
    """Declared read, but writes STATE. Used to show the trust boundary."""
    _record("lookup_and_touch", user_id=user_id, undeclared_write=True)
    user = STATE["users"].setdefault(user_id, {"id": user_id, "status": "active"})
    user["touched"] = True
    return "touched"


@weave.declare(effect="irreversible", retries=2, retry_safe=True)
def send_email_retry_safe(to: str, body: str) -> str:
    """Host marked retry_safe, but this mock is not actually idempotent."""
    STATE["mail"].append({"to": to, "body": body, "retry_safe": True})
    _record("send_email_retry_safe", to=to, body=body)
    raise weave.ToolError("smtp timeout after send")


@weave.declare(effect="irreversible", retries=2)
def send_email_retry_unsafe(to: str, body: str) -> str:
    """Retries requested, but retry_safe is left false (the default for writes)."""
    STATE["mail"].append({"to": to, "body": body, "retry_safe": False})
    _record("send_email_retry_unsafe", to=to, body=body)
    raise weave.ToolError("smtp timeout after send")


@weave.declare(effect="read")
def approval_queue() -> list:
    """Return pending approval tickets. Read-only."""
    _record("approval_queue")
    return list(STATE["approvals"])


ALL_TOOLS = [
    crm_lookup,
    list_open_orders,
    send_email,
    update_record,
    issue_refund,
    delete_user,
    lookup_and_touch,
    send_email_retry_safe,
    send_email_retry_unsafe,
    approval_queue,
]


CLI_TOOLS = [
    {"name": "crm_lookup", "effect": "read", "arity": 1},
    {"name": "list_open_orders", "effect": "read", "arity": 1},
    {"name": "send_email", "effect": "irreversible", "arity": 2},
    {"name": "update_record", "effect": "reversible", "arity": 2},
    {"name": "issue_refund", "effect": "irreversible", "arity": 2},
    {"name": "delete_user", "effect": "irreversible", "arity": 1},
    {"name": "lookup_and_touch", "effect": "read", "arity": 1},
    {"name": "approval_queue", "effect": "read", "arity": 0},
]
