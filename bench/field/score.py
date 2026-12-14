"""Score frozen agent calls, including actual SQLite staging, with no model access."""

from __future__ import annotations

import argparse
import json
import math
import random
import sqlite3
import statistics
from collections import Counter, defaultdict
from pathlib import Path

import weave
from weave.clarify import clarify

from .fixtures import POLICIES, hidden_id, keys_for, load, split

SOLVERS = ("bounded", "unrestricted", "ec2", "entropy", "immediate")
AGENT = "llm_questions"


@weave.declare(effect="irreversible")
def stage(operation, value):
    raise AssertionError("write recorders must never invoke host actions")


def compile_plan(plan, cases, cap):
    def emit(op):
        key = "available" if op == "status" else "target"
        return f'stage("{op}", fact("{key}"))'

    assert tuple(plan) in POLICIES
    source = (
        'if fact("available"):\n    ' + emit(plan[0]) + "\nelse:\n    " + emit(plan[1])
    )
    return clarify(
        source,
        cases=cases,
        questions=keys_for(cases),
        actions=[stage],
        complete=True,
        max_cost=cap,
    )


def traverse(node, case):
    questions = []
    while node.status == "ask" and len(questions) < 2:
        key = node.question.key
        questions.append(key)
        node = node.answer(case.answers[key])
    if node.status != "stable":
        return None, questions
    (call,) = node.proposals
    assert call.tool == "stage"
    return (call.arguments["operation"], call.arguments["value"]), questions


def oracle(case, goal):
    available = case.facts["available"]
    if goal == 1 and available:
        return "queue", case.facts["target"]
    if goal == 2 and not available:
        return "watch", case.facts["target"]
    return "status", available


def group_by(ids, cases, key):
    groups = defaultdict(list)
    for i in ids:
        groups[cases[i].answers[key]].append(i)
    return list(groups.values())


def unique(ids, labels):
    items = {labels[i] for i in ids}
    return next(iter(items)) if len(items) == 1 else None


def upper_bound(cases, labels):
    """Exhaustive first choice and best final question in each answer branch."""
    keys = sorted(cases[0].answers)

    def last(ids):
        return max(
            sum(
                len(g) for g in group_by(ids, cases, k) if unique(g, labels) is not None
            )
            for k in keys
        )

    return max(
        sum(last(group) for group in group_by(range(len(cases)), cases, k))
        for k in keys
    )


def greedy(method, cases, labels):
    out = {}

    def choose(ids, path):
        decision = unique(ids, labels)
        if decision is not None or len(path) >= 2:
            for i in ids:
                out[i] = decision, path
            return
        options = []
        for key in sorted(cases[0].answers):
            groups = group_by(ids, cases, key)
            if len(groups) < 2:
                continue
            residual = 0
            immediate = 0
            for group in groups:
                n = len(group)
                counts = list(Counter(labels[i] for i in group).values())
                if len(counts) == 1:
                    immediate += n
                if method == "ec2":
                    residual += n * (n * n - sum(c * c for c in counts)) // 2
                else:
                    residual += sum(c * math.log2(n / c) for c in counts)
            options.append(
                (
                    -immediate if method == "immediate" else 0,
                    round(residual, 12),
                    key,
                    groups,
                )
            )
        if not options:
            for i in ids:
                out[i] = None, path
            return
        _, _, key, groups = min(options)
        for g in groups:
            choose(g, path + [key])

    choose(list(range(len(cases))), [])
    return [out[i] for i in range(len(cases))]


def paths(cases, plan, checked=True):
    # Determine solver labels from the agent plan, independent of the truth used for scoring.
    labels = [oracle(c, POLICIES.index(tuple(plan))) for c in cases]
    results = {}
    for name in SOLVERS:
        if name in ("bounded", "unrestricted"):
            tree = compile_plan(plan, cases, 2 if name == "bounded" else None)
            results[name] = [traverse(tree, c) for c in cases]
            if name == "bounded" and checked:
                assert tree.resolved_cases == upper_bound(cases, labels)
                assert tree.resolved_cases == sum(
                    y is not None for y, _ in results[name]
                )
        else:
            results[name] = greedy(name, cases, labels)
    return results, labels


def evaluate_trial(data, rec, model, db, index, dev=False):
    task = rec["task"]
    cases = load(data, task["key"])
    target = hidden_id(task["key"], len(cases))
    correct_catalog = rec.get("selected") == task["key"]
    correct_plan = tuple(rec.get("plan", ())) == POLICIES[task["goal"]]
    valid = correct_catalog and correct_plan
    calls = rec.get("calls", [])
    report = {
        "domain": task["domain"],
        "key": task["key"],
        "model": model,
        "n": len(cases),
        "valid": valid,
        "catalog_ok": correct_catalog,
        "policy_ok": correct_plan,
        "target": target,
        "model_calls": len(calls),
        "tokens": sum(c["in"] + c["out"] for c in calls),
        "common_tokens": sum(c["in"] + c["out"] for c in calls[:2]),
    }
    if correct_catalog:
        results, labels = paths(cases, rec["plan"])
        # Replay the actual model's questions and verify the resulting candidate set.
        ids = list(range(len(cases)))
        for k in rec["asked"]:
            ids = [i for i in ids if cases[i].answers[k] == cases[target].answers[k]]
        assert ids == rec["ids"] and target in ids and len(rec["asked"]) <= 2
        results[AGENT] = [(unique(ids, labels), rec["asked"])]
    else:
        results = {
            name: [(None, [])] * (1 if name == AGENT else len(cases))
            for name in (*SOLVERS, AGENT)
        }
    for name, decisions in results.items():
        counts = Counter()
        decisions_log = []
        for j, (action, questions) in enumerate(decisions):
            i = target if name == AGENT else j
            expected = oracle(cases[i], task["goal"])
            assert len(questions) <= 2
            counts["questions"] += len(questions)
            counts["proposed"] += action is not None
            counts["wrong_proposal"] += action is not None and action != expected
            if action is not None and valid:
                # Staging never consults the hidden target. Gate on selected intent,
                # then check agreement among every candidate consistent with answers.
                possible = [
                    c
                    for c in cases
                    if all(c.answers[k] == cases[i].answers[k] for k in questions)
                ]
                if all(oracle(c, task["goal"]) == action for c in possible):
                    db.execute(
                        "INSERT INTO actions VALUES (?,?,?,?,?,?)",
                        (model, index, name, i, action[0], json.dumps(action[1])),
                    )
            stored = db.execute(
                "SELECT op,payload FROM actions WHERE model=? AND task=? AND method=? AND row_id=?",
                (model, index, name, i),
            ).fetchone()
            actual = (stored[0], json.loads(stored[1])) if stored else None
            ok = actual == expected
            counts["correct"] += ok
            counts["wrong_write"] += actual is not None and not ok
            if i == target:
                counts["live_match"] = int(ok)
                counts["live_questions"] = len(questions)
            decisions_log.append(
                [questions, "correct" if ok else "held" if not valid else "unresolved"]
            )
        report[name] = dict(counts, paths=decisions_log)
    return report


def paired(rows):
    by_key = defaultdict(list)
    for row in rows:
        by_key[(row["domain"], row["key"])].append(row)
    matrix = defaultdict(list)
    for (domain, _), block in sorted(by_key.items()):
        matrix[domain].append(
            [statistics.mean(r[m]["correct"] / r["n"] for r in block) for m in SOLVERS]
        )

    def scores(sample):
        return [sum(col) / len(sample) for col in zip(*sample)]

    sample = [v for block in matrix.values() for v in block]
    score = scores(sample)
    best = max(range(1, len(score)), key=score.__getitem__)
    gaps = []
    rng = random.Random(7209)
    for _ in range(10000):
        boot = scores([rng.choice(block) for block in matrix.values() for _ in block])
        gaps.append(boot[0] - max(boot[1:]))
    gaps.sort()
    return {
        "workflows": len(sample),
        "rates": dict(zip(SOLVERS, score)),
        "best": SOLVERS[best],
        "difference": score[0] - score[best],
        "ci95": [gaps[250], gaps[9749]],
    }


def summarize(rows):
    result = {"primary": paired(rows)}
    for attr in ("model", "domain"):
        result[attr] = {
            v: paired([r for r in rows if r[attr] == v])
            for v in sorted({r[attr] for r in rows})
        }
    result["n_trials"] = len(rows)
    for key in (
        "valid",
        "catalog_ok",
        "policy_ok",
        "model_calls",
        "tokens",
        "common_tokens",
        "n",
    ):
        result[key] = sum(r[key] for r in rows)
    for name in (*SOLVERS, AGENT):
        result[name] = {
            k: sum(r[name][k] for r in rows) for k in rows[0][name] if k != "paths"
        }
    result["won"] = (
        result["primary"]["difference"] >= 0.05
        and result["primary"]["ci95"][0] > 0
        and not result["bounded"]["wrong_write"]
    )
    return result


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("root", type=Path)
    parser.add_argument("out", type=Path)
    parser.add_argument("runs", nargs="+")
    args = parser.parse_args()
    rows = []
    args.out.mkdir(exist_ok=True, parents=True)
    db = sqlite3.connect(args.out / "staging.sqlite")
    db.execute(
        "CREATE TABLE IF NOT EXISTS actions(model,task,method,row_id,op,payload,PRIMARY KEY(model,task,method,row_id))"
    )
    db.execute("DELETE FROM actions")
    for name in args.runs:
        root = args.root / name
        meta = json.loads((root / "run.json").read_text())
        logs = list(map(json.loads, (root / "calls.jsonl").read_text().splitlines()))
        tasks = list(split(args.root / "data", meta["mode"]))
        assert [r["task"] for r in logs] == tasks
        for i, r in enumerate(logs):
            rows.append(evaluate_trial(args.root / "data", r, meta["model"], db, i))
    db.commit()
    db.close()
    summary = summarize(rows)
    (args.out / "rows.jsonl").write_text("".join(json.dumps(r) + "\n" for r in rows))
    (args.out / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary["primary"]))
    print(
        "valid",
        summary["valid"],
        "of",
        summary["n_trials"],
        "successful writes",
        summary["bounded"]["correct"],
    )


if __name__ == "__main__":
    main()
