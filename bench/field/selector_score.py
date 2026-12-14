"""Score the official selector and replay the selective rule with that fallback."""

from __future__ import annotations

import json
import random
import sys
from collections import Counter
from pathlib import Path

from .route_score import EXTRA, PRIMARY, keyed


def summarize(reference, selector):
    if len(selector) != 160 or set(selector) != set(reference):
        raise ValueError("missing or unpaired selector data")
    matrix = []
    calls = []
    saved = []
    for key, r in reference.items():
        s = selector[key]
        calls.extend(s["usage"])
        if r["skip"]:
            saved.extend(s["usage"])
        gold = r["gold"]

        def correct(method, row=r, expected=gold):
            return int(row["choices"][method] == expected)

        direct = int(s["index"] == gold)
        routed = correct("embedding") if r["skip"] else direct
        matrix.append(
            (
                correct("select_qwen"),
                routed,
                direct,
                *(correct(k) for k in PRIMARY + EXTRA),
            )
        )

    def totals(sample):
        return list(map(sum, zip(*sample)))

    def gaps(counts):
        return [
            (counts[0] - counts[2]) / 160,
            (counts[1] - counts[2]) / 160,
            (counts[0] - max(counts[2:])) / 160,
        ]

    n = totals(matrix)
    rng = random.Random(7209)
    samples = [gaps(totals([rng.choice(matrix) for _ in matrix])) for _ in range(10000)]
    paired = {}
    for name, diff, col in zip(
        ("qwen_vs_selector", "routed_selector_vs_selector", "qwen_vs_expanded"),
        gaps(n),
        zip(*samples),
    ):
        values = sorted(col)
        paired[name] = {"diff": diff, "ci95": [values[250], values[9749]]}

    def usage(batch):
        return {
            "calls": len(batch),
            **{k: sum(c[k] for c in batch) for k in ("in", "out", "ms")},
        }

    return {
        "correct": {"select_qwen": n[0], "select_langchain": n[1], "langchain": n[2]},
        "paired": paired,
        "raw": usage(calls),
        "avoided": usage(saved),
        "statuses": dict(Counter(s["status"] for s in selector.values())),
    }


if __name__ == "__main__":
    result = summarize(keyed(Path(sys.argv[1])), keyed(Path(sys.argv[2])))
    print(json.dumps(result, indent=2))
