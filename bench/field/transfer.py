"""Exploratory replay. Embed known workflow prompts once, then score offline."""

from __future__ import annotations

import argparse
import json
from collections import Counter
from pathlib import Path

from weave.routing import recommend

from .fixtures import POLICIES, hidden_id, load, split
from .score import compile_plan, oracle, traverse

DOCS = {
    "record": "record: just record availability for either result.",
    "queue": "queue: queue the exact available item, otherwise record status.",
    "watch": "watch: watch a missing item, otherwise record status.",
}


def capture(root, path):
    from .route_infer import embed

    with path.open("x") as out:
        for t in split(root / "data", "test"):
            data = embed(t["prompt"], DOCS)
            row = {"key": t["key"], "scores": data["scores"], "tokens": data["tokens"]}
            out.write(json.dumps(row) + "\n")


def score(root, path):
    embeddings = list(map(json.loads, path.read_text().splitlines()))
    tasks = list(split(root / "data", "test"))
    assert [r["key"] for r in embeddings] == [t["key"] for t in tasks]
    outputs = {}
    for run in ("qtest", "ltest"):
        logs = list(
            map(json.loads, (root / run / "calls.jsonl").read_text().splitlines())
        )
        assert [r["task"] for r in logs] == tasks
        scores = {k: Counter() for k in ("original", "select", "bm25", "embedding")}
        for e, record in zip(embeddings, logs):
            task = record["task"]
            key = task["key"]
            route = recommend(task["prompt"], DOCS, e["scores"])
            old = list(DOCS)[POLICIES.index(tuple(record["plan"]))]
            cases = load(root / "data", key)
            case = cases[hidden_id(key, len(cases))]
            for arm, name in (
                ("original", old),
                ("select", route.suggestion or old),
                ("bm25", route.lexical),
                ("embedding", route.semantic),
            ):
                goal = list(DOCS).index(name)
                valid = record["selected"] == key and goal == task["goal"]
                tree = compile_plan(POLICIES[goal], cases, 2)
                if tree.reason not in ("", "budget"):
                    raise RuntimeError(tree.reason)
                action, qs = traverse(tree, case)
                correct = valid and action == oracle(case, task["goal"])
                if arm == "original":
                    baseline = correct
                counts = scores[arm]
                counts["policy_ok"] += goal == task["goal"]
                counts["valid"] += valid
                counts["resolved"] += correct
                counts["wins"] += correct and not baseline
                counts["losses"] += baseline and not correct
                counts["questions"] += len(qs) if record["selected"] == key else 0
                counts["model_fallbacks"] += arm == "original" or (
                    arm == "select" and route.suggestion is None
                )
        outputs[run] = scores
    return outputs


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("root", type=Path)
    parser.add_argument("file", type=Path)
    parser.add_argument("--capture", action="store_true")
    args = parser.parse_args()
    if args.capture:
        capture(args.root, args.file)
    print(json.dumps(score(args.root, args.file), indent=2))
