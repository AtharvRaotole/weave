"""Cold batch comparison. Use only with a dedicated local Ollama instance."""

from __future__ import annotations

import argparse
import json
import time
from pathlib import Path
from urllib.request import Request, urlopen

from .agent import HOST
from .route_infer import embed, generate, records
from .route_score import keyed, verify_inputs


def unload_test_models():
    with urlopen(HOST + "/api/ps", timeout=30) as stream:
        active = json.load(stream)["models"]
    for model in active:
        if model["name"] not in {"qwen3:1.7b", "embeddinggemma:latest", "llama3.2:3b"}:
            raise RuntimeError("use an isolated server")
    for model in active:
        payload = {"model": model["name"], "keep_alive": 0}
        request = Request(
            HOST + "/api/generate",
            data=json.dumps(payload).encode(),
            headers={"Content-Type": "application/json"},
        )
        with urlopen(request, timeout=60) as stream:
            stream.read()
    for _ in range(60):
        with urlopen(HOST + "/api/ps", timeout=30) as stream:
            if not json.load(stream)["models"]:
                return
        time.sleep(0.5)
    raise RuntimeError("models still loaded")


def run(data, selective):
    unload_test_models()
    rows = {}
    start = time.monotonic()
    for key, query, docs in data:
        result = embed(query, docs) if selective else None
        name = result["route"]["suggestion"] if result else None
        rows[key] = {
            "index": list(docs).index(name) if name is not None else -1,
            "embed_tokens": result["tokens"] if result else 0,
            "usage": [],
        }
    for key, query, docs in data:
        row = rows[key]
        if row["index"] >= 0:
            continue
        g = generate(query, docs)
        row["index"] = list(docs).index(g["choice"]) if g["choice"] in docs else -1
        row["usage"] = [{k: c[k] for k in ("in", "out", "ms")} for c in g["usage"]]
    elapsed = time.monotonic() - start
    return {"seconds": elapsed, "rows": rows}


def summarize(arms, reference):
    totals = {}
    for arm, results in arms.items():
        rows = results["rows"]
        if set(rows) != set(reference) or len(rows) != 160:
            raise ValueError("mismatched records")
        totals[arm] = {
            "seconds": results["seconds"],
            "correct": sum(
                row["index"] == reference[k]["gold"] for k, row in rows.items()
            ),
            "unchanged": sum(
                row["index"] == reference[k]["choices"][arm] for k, row in rows.items()
            ),
            "gen_calls": sum(len(r["usage"]) for r in rows.values()),
            "gen_tokens": sum(
                c["in"] + c["out"] for r in rows.values() for c in r["usage"]
            ),
            "embed_tokens": sum(r["embed_tokens"] for r in rows.values()),
        }
    return totals


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("root", type=Path)
    parser.add_argument("reference", type=Path)
    parser.add_argument("out", type=Path)
    parser.add_argument("--dedicated-server", action="store_true", required=True)
    args = parser.parse_args()
    verify_inputs(args.root)
    data = list(records(args.root))
    args.out.mkdir(exist_ok=True, parents=True)
    arms = {}
    for arm in ("select_qwen", "qwen"):
        path = args.out / (arm + ".json")
        if path.exists():
            raise FileExistsError(path)
        arms[arm] = run(data, arm == "select_qwen")
        path.write_text(json.dumps(arms[arm]) + "\n")
        print(arm, arms[arm]["seconds"], flush=True)
    result = summarize(arms, keyed(args.reference))
    (args.out / "timing.json").write_text(json.dumps(result, indent=2) + "\n")
    print(result)


if __name__ == "__main__":
    main()
