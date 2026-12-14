"""Grade selection of a function name. No arguments, messages or tool names in exports."""

from __future__ import annotations

import argparse
import hashlib
import json
import random
from pathlib import Path

BLOBS = {
    "live": "b7c108f2edc86563fd3e1363e5f6fd961452d142",
    "truth": "b2f4c71547d3a534e2e40231db14943bfa81cc74",
}
PRIMARY = ("qwen", "bm25", "embedding", "agree_qwen")
EXTRA = ("llama", "agree_llama", "rrf")
MODELS = ("qwen", "llama")


def verify_inputs(root):
    for name, expected in BLOBS.items():
        raw = (root / (name + ".jsonl")).read_bytes()
        blob = b"blob " + str(len(raw)).encode() + b"\0" + raw
        if hashlib.sha1(blob).hexdigest() != expected:
            raise ValueError(f"unexpected {name} snapshot")


def keyed(path):
    rows = list(map(json.loads, path.read_text().splitlines()))
    output = {r["id"]: r for r in rows}
    if len(rows) != len(output):
        raise ValueError("duplicate id in " + path.name)
    return output


def fuse(*vectors):
    votes = [0.0] * len(vectors[0])
    for vector in vectors:
        for rank, i in enumerate(
            sorted(range(len(vector)), key=vector.__getitem__, reverse=True), 1
        ):
            votes[i] += 1 / (60 + rank)
    return max(range(len(votes)), key=votes.__getitem__)


def rows(root):
    from weave.routing import bm25, recommend

    from .route_infer import records

    verify_inputs(root)
    truth = keyed(root / "truth.jsonl")
    inputs = list(records(root))
    ids = {r[0] for r in inputs}
    embed = keyed(root / "embed.jsonl")
    generation = {
        m: keyed(root / (s + ".jsonl")) for m, s in zip(MODELS, ("generate", "llama"))
    }
    if (
        len(inputs) != 160
        or len(ids) != 160
        or any(set(r) != ids for r in (embed, *generation.values()))
    ):
        raise ValueError("expected 160 paired records per method")
    for key, query, docs in inputs:
        names = list(docs)
        (gold,) = truth[key]["ground_truth"]
        (expected,) = gold
        e = embed[key]
        route = recommend(query, docs, e["scores"])
        if route.__dict__ != e["route"]:
            raise ValueError("router no longer matches recorded choices")
        selections = {
            "bm25": names.index(route.lexical),
            "embedding": names.index(route.semantic),
            "rrf": fuse(bm25(query, list(docs.values())), e["scores"]),
        }
        row = {
            "id": key,
            "n": len(docs),
            "gold": names.index(expected),
            "skip": route.suggestion is not None,
            "agreement": route.agreement,
            "margin": route.margin,
            "choices": selections,
            "embed": {k: e[k] for k in ("tokens", "ms", "load_ms")},
        }
        for m in MODELS:
            g = generation[m][key]
            (usage,) = g["usage"]
            row[m] = {k: usage[k] for k in ("in", "out", "ms")}
            direct = names.index(g["choice"]) if g["choice"] in names else -1
            selections[m] = direct
            selections["agree_" + m] = (
                selections["embedding"] if route.agreement else direct
            )
            selections["select_" + m] = (
                selections["embedding"] if row["skip"] else direct
            )
        yield row


def summarize(data):
    n = len(data)
    methods = (*PRIMARY, *EXTRA, "select_qwen", "select_llama")
    matrix = [
        tuple(int(row["choices"][m] == row["gold"]) for m in methods) for row in data
    ]

    def totals(sample):
        return dict(zip(methods, map(sum, zip(*sample))))

    def gaps(t):
        return {
            "qwen_vs_direct": t["select_qwen"] - t["qwen"],
            "qwen_vs_primary": t["select_qwen"] - max(t[k] for k in PRIMARY),
            "llama_vs_direct": t["select_llama"] - t["llama"],
            **{
                m + "_vs_all": t["select_" + m] - max(t[k] for k in PRIMARY + EXTRA)
                for m in MODELS
            },
        }

    counts = totals(matrix)
    diffs = gaps(counts)
    samples = {k: [] for k in diffs}
    rng = random.Random(7209)
    for _ in range(10000):
        for k, v in gaps(totals([rng.choice(matrix) for _ in matrix])).items():
            samples[k].append(v / n)
    estimates = {}
    for k, values in samples.items():
        values.sort()
        estimates[k] = {"diff": diffs[k] / n, "ci95": [values[250], values[9749]]}
    timing = {}
    for m in MODELS:

        def cost(r, m=m):
            return r[m]["in"] + r[m]["out"]

        direct = sum(cost(r) for r in data)
        skipped = [r for r in data if r["skip"]]
        saved = sum(cost(r) for r in skipped)
        timing[m] = {
            "direct_tokens": direct,
            "avoided_tokens": saved,
            "fraction": saved / direct,
            "agree_avoided_tokens": sum(cost(r) for r in data if r["agreement"]),
            "direct_ms": sum(r[m]["ms"] for r in data),
            "avoided_ms": sum(r[m]["ms"] for r in skipped),
            "direct_first_ms": data[0][m]["ms"],
            "wins": sum(
                r["choices"][m] != r["gold"] and r["choices"]["embedding"] == r["gold"]
                for r in skipped
            ),
            "losses": sum(
                r["choices"][m] == r["gold"] and r["choices"]["embedding"] != r["gold"]
                for r in skipped
            ),
        }
    return {
        "n": n,
        "correct": counts,
        "paired": estimates,
        "usage": timing,
        "embed": {
            k: sum(r["embed"][k] for r in data) for k in ("tokens", "ms", "load_ms")
        },
        "agreement": sum(r["agreement"] for r in data),
        "skipped": sum(r["skip"] for r in data),
        "skipped_wrong": sum(
            r["skip"] and r["choices"]["embedding"] != r["gold"] for r in data
        ),
        "efficiency_pass": timing["qwen"]["fraction"] >= 0.30
        and estimates["qwen_vs_direct"]["ci95"][0] > -0.05,
        "superiority_pass": estimates["qwen_vs_primary"]["diff"] >= 0.05
        and estimates["qwen_vs_primary"]["ci95"][0] > 0,
    }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument(
        "path", type=Path, help="raw input directory or exported rows.jsonl"
    )
    ap.add_argument("out", type=Path)
    args = ap.parse_args()
    data = (
        list(rows(args.path)) if args.path.is_dir() else list(keyed(args.path).values())
    )
    if len(data) != 160:
        raise ValueError("incomplete run")
    report = summarize(data)
    args.out.mkdir(parents=True, exist_ok=True)
    (args.out / "rows.jsonl").write_text("".join(json.dumps(r) + "\n" for r in data))
    (args.out / "summary.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report))


if __name__ == "__main__":
    main()
