"""Run local agents. Save every response, including failures. Resume completed keys."""

import argparse
import json
from pathlib import Path
from urllib.request import urlopen

from .agent import HOST, live
from .fixtures import split


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("data", type=Path)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--mode", choices=["dev", "test"], required=True)
    parser.add_argument("--model", required=True)
    args = parser.parse_args()
    root = args.directory
    root.mkdir(parents=True, exist_ok=True)
    model = next(
        m
        for m in json.load(urlopen(HOST + "/api/tags"))["models"]
        if m["name"] == args.model
    )
    meta = {
        "model": model["name"],
        "digest": model["digest"],
        "mode": args.mode,
        "settings": {"temperature": 0, "seed": 7109},
    }
    run = root / "run.json"
    if run.exists() and json.loads(run.read_text()) != meta:
        raise ValueError("would mix different runs")
    run.write_text(json.dumps(meta, indent=2) + "\n")
    path = root / "calls.jsonl"
    done = (
        {r["task"]["key"] for r in map(json.loads, path.read_text().splitlines())}
        if path.exists()
        else set()
    )
    for task in split(args.data, args.mode):
        if task["key"] in done:
            continue
        try:
            record = live(task, args.data, args.model)
        except (ValueError, KeyError, StopIteration) as exc:
            record = {"task": task, "error": str(exc)[:150]}
        with path.open("a") as stream:
            stream.write(json.dumps(record) + "\n")
        print(task["key"], record.get("error", "completed"), flush=True)


if __name__ == "__main__":
    main()
