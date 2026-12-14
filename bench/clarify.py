"""Offline decision-tree comparison. See docs/research/clarify-protocol.md.

    PYTHONPATH=python python bench/clarify.py --out bench/results/clarify
"""
from __future__ import annotations

import argparse
import ast
import hashlib
import json
import math
import statistics
from collections import Counter, defaultdict
from pathlib import Path

import weave
from weave.clarify import Case, Question, clarify

ROOT = Path(__file__).resolve().parents[1]
POLICIES = {
    "availability": 'record_status(candidate()["available"])',
    "shortlist": ('v = candidate()\nif v["available"] and v["price"] <= v["budget"]:\n'
                  '    save(v["item_id"])'),
    "wishlist": 'save(candidate()["item_id"])',
}
METHODS = ("exact", "variant_entropy", "action_entropy", "ec2", "every_field", "majority")


@weave.declare(effect="irreversible")
def record_status(available):
    raise AssertionError("the host must not be called")


@weave.declare(effect="reversible")
def save(item_id):
    raise AssertionError("the host must not be called")


def catalogs():
    seen = set()
    for version in ("v8", "v9", "v10"):
        for path in sorted((ROOT / "bench/results" / version).glob("*tau-retail*/traces.jsonl")):
            with path.open(encoding="utf-8") as stream:
                for trace in map(json.loads, stream):
                    if trace.get("arm") != "weave":
                        continue
                    for message in trace["messages"]:
                        if message.get("role") != "tool":
                            continue
                        try:
                            data = ast.literal_eval((message.get("content") or "").strip())
                        except (ValueError, SyntaxError, TypeError):
                            continue
                        if not isinstance(data, dict) or set(data) != {"name", "product_id", "variants"}:
                            continue
                        by_id = data["variants"]
                        if not isinstance(by_id, dict) or not by_id:
                            continue
                        items = [by_id[k] for k in sorted(by_id)]
                        if not all(set(v["options"]) == set(items[0]["options"]) for v in items):
                            continue
                        assert all(k == v["item_id"] for k, v in by_id.items())
                        digest = hashlib.sha256(json.dumps(data, sort_keys=True).encode()).hexdigest()
                        if digest not in seen:
                            seen.add(digest)
                            yield data["name"], digest, items


def truth(item, policy, budget):
    if policy == "availability":
        return ("record_status", json.dumps({"available": item["available"]}))
    if policy == "shortlist" and (not item["available"] or item["price"] > budget):
        return ()
    return ("save", json.dumps({"item_id": item["item_id"]}))


def partitions(ids, key, items):
    groups = defaultdict(list)
    for i in ids:
        groups[items[i]["options"][key]].append(i)
    return list(groups.values())


def feasible(ids, depth, keys, items, labels):
    """Independent depth decision problem, without vector ordering or memoization."""
    if len({labels[i] for i in ids}) == 1:
        return True
    if depth <= 0:
        return False
    for key in keys:
        groups = partitions(ids, key, items)
        if len(groups) > 1 and all(feasible(g, depth - 1, keys, items, labels) for g in groups):
            return True
    return False


def greedy(method, ids, keys, items, labels, results, depth=0):
    counts = Counter(labels[i] for i in ids)
    if len(counts) == 1 or method in ("majority", "every_field"):
        for i in ids:
            if method == "every_field":
                # All fields uniquely identify the variant in these fixtures.
                assert len({tuple(v["options"][k] for k in keys) for v in items}) == len(items)
                results[i] = (len(keys), labels[i])
            else:
                results[i] = (depth, counts.most_common(1)[0][0])
        return

    def residual(group):
        n = len(group)
        if method == "variant_entropy":
            return n * math.log2(n)
        sizes = Counter(labels[i] for i in group).values()
        if method == "action_entropy":
            return sum(c * math.log2(n / c) for c in sizes)
        assert method == "ec2"
        # Expected remaining cross-class edges, omitting a common denominator.
        return n * (n * n - sum(c * c for c in sizes)) // 2

    choices = [(key, partitions(ids, key, items)) for key in keys]
    _, split = min((p for p in choices if len(p[1]) > 1),
                   key=lambda p: (round(sum(map(residual, p[1])), 12), p[0]))
    for group in split:
        greedy(method, group, keys, items, labels, results, depth + 1)


def follow(decision, answers):
    cost = 0
    while decision.status == "ask":
        cost += decision.question.cost
        decision = decision.answer(answers[decision.question.key])
    if decision.status != "stable":
        return cost, None
    if not decision.proposals:
        return cost, ()
    if len(decision.proposals) != 1:
        return cost, ("unexpected extra writes",)
    action, = decision.proposals
    return cost, (action.tool, json.dumps(action.arguments, sort_keys=True))


def evaluate():
    rows = []
    for name, digest, items in catalogs():
        ids = list(range(len(items)))
        keys = sorted(items[0]["options"])
        budget = statistics.median(v["price"] for v in items)
        cases = [Case(dict(v, budget=budget), dict(v["options"])) for v in items]
        questions = [Question(k, f"Which {k}?") for k in keys]
        for policy, source in POLICIES.items():
            labels = [truth(v, policy, budget) for v in items]
            tree = clarify(source, cases=cases, actions=[save, record_status],
                           questions=questions, complete=True)
            independent_minimum = next(d for d in range(len(keys) + 1)
                                       if feasible(ids, d, keys, items, labels))
            row = {"catalog": name, "sha256": digest, "policy": policy, "variants": len(ids),
                   "distinct_actions": len(set(labels)), "min_depth": independent_minimum}
            for method in METHODS:
                if method == "exact":
                    result = [follow(tree, case.answers) for case in cases]
                else:
                    result = [None] * len(ids)
                    greedy(method, ids, keys, items, labels, result)
                depths = [d for d, _ in result]
                row[method] = {"depths": depths, "max": max(depths),
                               "wrong": sum(y is not None and y != t for (_, y), t in zip(result, labels)),
                               "blocked": sum(y is None for _, y in result)}
            rows.append(row)
    return rows


def summarize(rows):
    report = {}
    for name in METHODS:
        costs = [d for row in rows for d in row[name]["depths"]]
        gaps = [row[name]["max"] - row["exact"]["max"] for row in rows]
        report[name] = {
            "paths": len(costs), "mean_max": statistics.mean(row[name]["max"] for row in rows),
            "max": max(costs), "mean": statistics.mean(costs), "total_questions": sum(costs),
            "wrong": sum(row[name]["wrong"] for row in rows),
            "blocked": sum(row[name]["blocked"] for row in rows),
            "exact_better_equal_worse": [sum(g > 0 for g in gaps), gaps.count(0), sum(g < 0 for g in gaps)],
        }
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    rows = evaluate()
    if len(rows) != 24:
        raise ValueError("expected the eight archived catalog snapshots and three policies")
    summary = {"overall": summarize(rows)}
    for policy in POLICIES:
        summary[policy] = summarize([r for r in rows if r["policy"] == policy])
    meta = {"protocol": "aed023c", "model_calls": 0, "host_action_calls": 0,
            "fixture": "v8, v9, v10 retail catalog snapshots", "policies": POLICIES}
    if args.out:
        args.out.mkdir(parents=True, exist_ok=True)
        for name, obj in (("summary", summary), ("run", meta)):
            (args.out / f"{name}.json").write_text(json.dumps(obj, indent=2) + "\n", encoding="utf-8")
        (args.out / "rows.jsonl").write_text("".join(json.dumps(r) + "\n" for r in rows), encoding="utf-8")
    print(json.dumps(summary["overall"], indent=2))
    assert all(r["min_depth"] == r["exact"]["max"] for r in rows)
    assert not any(summary["overall"][m][k] for m in METHODS[:-1] for k in ("wrong", "blocked"))


if __name__ == "__main__":
    main()
