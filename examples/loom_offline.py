"""Loom offline: plain-text scripts with memoised reads and staged writes. No API key.

    python examples/loom_offline.py
"""

from __future__ import annotations

import weave

STOCK = {"SKU-1": 4, "SKU-2": 9}
SENT: list = []
READS: list = []


@weave.declare(effect="read", arity=1)
def list_skus(category: str) -> list:
    """SKU ids in a category."""
    return list(STOCK)


@weave.declare(effect="read", arity=1)
def get_stock(sku: str) -> dict:
    """On-hand units for one SKU."""
    READS.append(sku)
    return {"sku": sku, "on_hand": STOCK[sku]}


@weave.declare(effect="irreversible", arity=2)
def notify(sku: str, text: str) -> dict:
    """Notify about a SKU (write)."""
    SENT.append((sku, text))
    return {"ok": True}


def main() -> None:
    scripts = iter(
        [
            # First attempt: buffer a write, then fault — nothing reaches the world.
            '```python\nnotify("SKU-1", "hi")\nraise ValueError("boom")\n```',
            # Second attempt: sum stock (reads are fresh), notify, answer.
            "```python\n"
            "total = 0\n"
            'for s in list_skus("all"):\n'
            '    total += get_stock(s)["on_hand"]\n'
            'notify("SKU-1", f"total={total}")\n'
            "answer(total)\n"
            "```",
            # Third turn never requested; solve stops after answer().
        ]
    )
    loom = weave.Loom([list_skus, get_stock, notify])
    result = loom.solve(
        "Sum on-hand units and notify SKU-1. Answer with the integer total.",
        complete=lambda msgs, hot=False: (next(scripts), None),
    )
    assert result.answer == 13, result.answer
    assert SENT == [("SKU-1", "total=13")], SENT
    assert result.attempts[0].status == "runtime_error"
    assert result.attempts[1].status == "answered"

    # Same Loom instance: repeating the reads hits the memo (no new READS entries).
    n = len(READS)
    again = loom.run(
        'total = 0\nfor s in list_skus("all"):\n    total += get_stock(s)["on_hand"]\nanswer(total)\n'
    )
    assert again.status == "answered" and again.answer == 13
    assert len(READS) == n, (n, READS)
    print(f"loom_offline_ok answer={result.answer} writes={SENT} memo_ok")


if __name__ == "__main__":
    main()
