"""Offline snapshot round trips using structured outputs from the retail traces.

Run with `python tests/audit/test_snapshots.py` after installing the current wheel.
Only data is reused. The two scripts below are fixed and no recorded code runs.
This checks adapter consistency, not model accuracy or task completion.
"""

import ast
import asyncio
import json
from pathlib import Path

import weave


def payloads():
    results = Path(__file__).resolve().parents[2] / "bench" / "results"
    seen = set()
    for version in ("v8", "v9", "v10"):
        for path in sorted((results / version).glob("*tau-retail*/traces.jsonl")):
            with path.open(encoding="utf-8") as stream:
                for trace in map(json.loads, stream):
                    if trace.get("arm") != "weave":
                        continue
                    for message in trace["messages"]:
                        if message.get("role") != "tool":
                            continue
                        try:
                            value = ast.literal_eval((message.get("content") or "").strip())
                            if not isinstance(value, (dict, list)) or not value:
                                continue
                            key = json.dumps(value, sort_keys=True, allow_nan=False)
                        except (ValueError, SyntaxError, TypeError):
                            continue
                        if key not in seen and json.loads(key) == value:
                            seen.add(key)
                            yield value


async def main():
    total = passed = reads = 0
    for value in payloads():
        total += 1

        @weave.declare(effect="read", arity=0)
        def fetch():
            nonlocal reads
            reads += 1
            return value

        tool = weave.WeaveTool([fetch], persist_variables=True)
        first = await tool.run_async("saved = fetch()\nprint(len(saved))")
        second = await tool.run_async("print(json.dumps(saved))")
        if first == f"{len(value)}\n" and not second.startswith("error:") and json.loads(second) == value:
            passed += 1

    print(f"{passed}/{total} distinct retail payloads round-tripped, {reads} reads")
    assert total > 0 and passed == reads == total


if __name__ == "__main__":
    asyncio.run(main())
