"""Follow-up to bench.clarify. Compare equivalent scripts with and without path reuse.

    PYTHONPATH=python python -m bench.clarify_reuse --out bench/results/clarify/reuse.json
"""
import argparse
import ast
import json
import statistics
from dataclasses import replace
from pathlib import Path

from bench.clarify import POLICIES, Case, Question, catalogs, clarify, record_status, save

FIELDS = {
    "availability": 'record_status(fact("available"))',
    "shortlist": ('if fact("available") and fact("price") <= fact("budget"):\n'
                  '    save(fact("item_id"))'),
    "wishlist": 'save(fact("item_id"))',
}


def evaluate():
    rows = []
    for name, _, items in catalogs():
        budget = statistics.median(v["price"] for v in items)
        cases = [Case(dict(v, budget=budget), dict(v["options"])) for v in items]
        questions = [Question(k, f"Which {k}?") for k in sorted(items[0]["options"])]
        inputs = dict(cases=cases, actions=[save, record_status], questions=questions, complete=True)
        for policy, source in FIELDS.items():
            full = clarify(POLICIES[policy], **inputs)
            separate = clarify(source, reuse=False, **inputs)
            shared = clarify(source, **inputs)
            assert full.status != "blocked" and separate.simulations == len(items)
            assert full == separate == replace(shared, simulations=len(items))
            # An optimistic static baseline knows every literal key in the source.
            keys = sorted({n.args[0].value for n in ast.walk(ast.parse(source))
                           if isinstance(n, ast.Call) and isinstance(n.func, ast.Name) and n.func.id == "fact"})
            static = {json.dumps([c.facts[k] for k in keys]) for c in cases}
            rows.append({"catalog": name, "policy": policy, "full": len(items),
                         "static_projection": len(static), "observed": shared.simulations})
    return {"scripts": FIELDS, "rows": rows, "same_trees": len(rows),
            "total": {k: sum(r[k] for r in rows) for k in ("full", "static_projection", "observed")}}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    data = evaluate()
    print(data["total"])
    if args.out:
        args.out.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
