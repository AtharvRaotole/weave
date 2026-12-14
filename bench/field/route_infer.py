"""Local evaluation of tool names only. Never import or execute any dataset tool."""

from __future__ import annotations

import argparse
import hashlib
import json
import math
from pathlib import Path
from urllib.request import Request, urlopen

from weave.routing import recommend

from .agent import HOST, choose


def records(root):
    data = list(map(json.loads, (root / "live.jsonl").read_text().splitlines()))

    def names(row):
        return tuple(sorted(t["name"] for t in row["function"]))

    seen = {names(data[0])}
    for row in sorted(
        data, key=lambda r: hashlib.sha256(("route72:" + r["id"]).encode()).digest()
    ):
        turns = row["question"][0]
        keys = names(row)
        if keys in seen or len(keys) != len(set(keys)) or not 2 <= len(keys) <= 10:
            continue
        if (
            len(turns) != 1
            or turns[0]["role"] != "user"
            or len(turns[0]["content"]) > 1200
        ):
            continue
        seen.add(keys)
        docs = {}
        for tool in row["function"]:
            name = tool["name"]
            args = ", ".join(tool.get("parameters", {}).get("properties", {}).keys())
            docs[name] = (
                name + "(" + args + ") " + str(tool.get("description", ""))[:240]
            )
        yield row["id"], turns[0]["content"], docs
        if len(seen) == 161:
            return


def embed(query, docs):
    inputs = ["task: search result | query: " + query] + [
        "title: " + k + " | text: " + v for k, v in docs.items()
    ]
    payload = {"model": "embeddinggemma", "input": inputs, "truncate": False}
    request = Request(
        HOST + "/api/embed",
        data=json.dumps(payload).encode(),
        headers={"Content-Type": "application/json"},
    )
    with urlopen(request, timeout=120) as stream:
        raw = json.load(stream)
    q, *others = raw["embeddings"]

    def cosine(a, b):
        return sum(x * y for x, y in zip(a, b)) / math.sqrt(
            sum(x * x for x in a) * sum(y * y for y in b)
        )

    scores = [cosine(q, d) for d in others]
    route = recommend(query, docs, scores)
    return {
        "scores": scores,
        "route": route.__dict__,
        "ms": raw["total_duration"] / 1e6,
        "load_ms": raw.get("load_duration", 0) / 1e6,
        "tokens": raw.get("prompt_eval_count"),
    }


def generate(query, docs, model="qwen3:1.7b"):
    prompt = (
        "Select the single function that best handles the user's request. Return its index in the tool field. "
        "Catalog:\n"
        + "\n".join(f"{i}: {v}" for i, v in enumerate(docs.values()))
        + "\nUser request:\n"
        + query
    )
    calls = []
    try:
        tool = choose(
            model, prompt, {"tool": [str(x) for x in range(len(docs))]}, calls
        )["tool"]
        answer = list(docs)[int(tool)]
    except (ValueError, KeyError):
        answer = None
    return {"choice": answer, "usage": calls}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("root", type=Path)
    ap.add_argument("step", choices=("embed", "generate", "llama"))
    args = ap.parse_args()
    path = args.root / (args.step + ".jsonl")
    seen = (
        set()
        if not path.exists()
        else {r["id"] for r in map(json.loads, path.read_text().splitlines())}
    )
    dataset = list(records(args.root))
    assert len(dataset) == 160
    for i, (key, query, docs) in enumerate(dataset):
        if key in seen:
            continue
        if args.step == "embed":
            out = embed(query, docs)
        else:
            out = generate(
                query, docs, "llama3.2:3b" if args.step == "llama" else "qwen3:1.7b"
            )
        with path.open("a") as stream:
            stream.write(json.dumps(dict(id=key, **out)) + "\n")
        if (i + 1) % 10 == 0:
            print(args.step, i + 1, flush=True)


if __name__ == "__main__":
    main()
