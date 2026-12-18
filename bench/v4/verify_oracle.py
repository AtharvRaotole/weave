"""Fail CI unless every pinned held-out oracle trial passed in both modes."""

import argparse
from collections import Counter
import json
from pathlib import Path

from .tasks import manifest


PINNED_MANIFEST = "c23fb383af6b5ef2"
MODES = ("weave", "native")


def verify(output):
    expected = manifest("held_out")
    if expected["hash"] != PINNED_MANIFEST:
        return ["held-out manifest changed; review the pinned cases before updating the gate"]
    tasks = {task["id"]: task["fingerprint"] for task in expected["tasks"]}
    try:
        runs = sorted(output.glob("*/run.json"))
        if len(runs) != 1:
            return [f"expected exactly one run under {output}, found {len(runs)}"]
        run = runs[0]
        meta = json.loads(run.read_text(encoding="utf-8"))
        config = {
            "kind": "mock_oracle", "provider": "mock", "model": "oracle",
            "suite": "held_out", "manifest": expected, "task_subset": None,
            "modes": list(MODES), "repeats": 1, "latency_ms": [0.0], "seed": 2026,
            "planned_trials": len(tasks) * len(MODES),
        }
        if not isinstance(meta, dict):
            return ["run.json: expected an object"]
        mismatches = [name for name, value in config.items() if name not in meta or meta[name] != value]
        if mismatches:
            return [f"run.json: invalid oracle configuration: {', '.join(mismatches)}"]

        seen = Counter()
        passed = Counter()
        errors = []
        with run.with_name("rows.jsonl").open(encoding="utf-8") as rows:
            for index, raw in enumerate(rows, 1):
                try:
                    row = json.loads(raw)
                except ValueError:
                    errors.append(f"row {index}: invalid JSON")
                    continue
                if not isinstance(row, dict):
                    errors.append(f"row {index}: expected an object")
                    continue
                task, mode = row.get("task"), row.get("mode")
                if not isinstance(task, str) or task not in tasks or mode not in MODES:
                    errors.append(f"row {index}: unexpected task or mode: {task!r}/{mode!r}")
                    continue
                key = (task, mode)
                seen[key] += 1
                label = f"{task}/{mode}"
                if seen[key] != 1:
                    errors.append(f"row {index}: duplicate {label}")
                    continue
                if (type(row.get("repeat")) is not int or row["repeat"] != 0
                        or type(row.get("latency_ms")) not in (int, float) or row["latency_ms"] != 0
                        or row.get("expected_answer_hash") != tasks[task]
                        or row.get("split") != "held_out"):
                    errors.append(f"row {index}: unexpected trial parameters or task fingerprint for {label}")
                    continue
                if (row.get("status") != "answered"
                        or any(row.get(flag) is not True for flag in ("passed", "answer_ok", "state_ok"))):
                    errors.append(f"row {index}: {label} failed "
                                  f"(status={row.get('status')!r}, answer_ok={row.get('answer_ok')!r}, "
                                  f"state_ok={row.get('state_ok')!r})")
                    continue
                passed[mode] += 1
        missing = [f"{task}/{mode}" for task in tasks for mode in MODES if not seen[task, mode]]
        if missing:
            errors.append("missing trials: " + ", ".join(missing))
        print("Held-out oracle: " + ", ".join(f"{mode} {passed[mode]}/{len(tasks)} passed" for mode in MODES))
        return errors
    except (OSError, ValueError) as exc:
        return [f"cannot read oracle results: {exc}"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path, help="fresh output directory passed to bench.v4.run")
    args = parser.parse_args()
    errors = verify(args.output)
    if errors:
        parser.exit(1, "\n".join(f"Oracle gate failed: {error}" for error in errors) + "\n")


if __name__ == "__main__":
    main()
