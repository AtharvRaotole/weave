"""Reproduce published aggregates from the local artifacts without model or network access."""

from __future__ import annotations

import hashlib
import json
import subprocess
import sys
import tempfile
from pathlib import Path

from .route_score import keyed, summarize
from .selector_score import summarize as selector_summary
from .targets import analyze

BASE = Path(__file__).resolve().parents[1] / "results"
FIELD = BASE / "field"
ROUTES = BASE / "field-routing"


def read(path):
    return json.loads(path.read_text())


def compare(expected, actual):
    if read(expected) != actual:
        raise ValueError(f"mismatched aggregate {expected.name}")
    print("matched", expected.relative_to(BASE))


def main():
    for path, digest in read(FIELD / "run.json")["sha256"].items():
        if hashlib.sha256((FIELD / path).read_bytes()).hexdigest() != digest:
            raise ValueError(f"unexpected fixture {path}")
    with tempfile.TemporaryDirectory() as tmp:
        subprocess.run(
            [
                sys.executable,
                "-m",
                "bench.field.score",
                str(FIELD),
                tmp,
                "qtest",
                "ltest",
            ],
            check=True,
        )
        compare(FIELD / "summary.json", read(Path(tmp) / "summary.json"))
        full = list(
            map(json.loads, (Path(tmp) / "rows.jsonl").read_text().splitlines())
        )
        for row in full:
            for outcome in row.values():
                if isinstance(outcome, dict):
                    outcome.pop("paths", None)
        if full != list(
            map(json.loads, (FIELD / "rows.jsonl").read_text().splitlines())
        ):
            raise ValueError("field decisions changed")
        compare(FIELD / "targets.json", analyze(full))
    data = keyed(ROUTES / "rows.jsonl")
    compare(ROUTES / "summary.json", summarize(list(data.values())))
    compare(
        ROUTES / "selector.json",
        selector_summary(data, keyed(ROUTES / "selector.jsonl")),
    )
    from .timing import summarize as timing_summary
    from .transfer import score

    arms = {name: read(ROUTES / (name + ".json")) for name in ("select_qwen", "qwen")}
    compare(ROUTES / "timing.json", timing_summary(arms, data))
    compare(FIELD / "transfer.json", score(FIELD, FIELD / "transfer.jsonl"))


if __name__ == "__main__":
    main()
