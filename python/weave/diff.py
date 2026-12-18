"""Explain changes in proposed writes on a complete, bounded input grid.

JSON records can come from any agent. For paired Weave scripts, use only
local recorders. See docs/write-diff.md for the scope of the guarantee.
"""

from __future__ import annotations

import argparse
import inspect
import itertools
import json
import keyword
import sys
from math import copysign
from pathlib import Path
from time import monotonic
from typing import NamedTuple

from .clarify import _check_source, _json, _Limit, _signatures, _simulate

MAX_BYTES = 4 * 1024 * 1024
MAX_ROWS = 256


class _CallSequence(NamedTuple):
    rows: list[dict]
    canonical: str


def _require(condition, message):
    if not condition:
        raise ValueError(message)


def _unique(items):
    obj = dict(items)
    _require(len(obj) == len(items), "duplicate object key")
    return obj


def _grid(axes):
    _require(type(axes) is dict and len(axes) <= 8, "expected up to eight axes")
    size = 1
    for key, values in axes.items():
        _require(type(key) is str and key.strip(), "invalid axis name")
        _require(type(values) is list and values, "each axis needs a list of values")
        size *= len(values)
        _require(size <= MAX_ROWS, "grid exceeds 256 cases")
        _require(len({_json(v) for v in values}) == len(values), "duplicate axis value")
    keys = sorted(axes)
    product = itertools.product(*(axes[k] for k in keys))
    return [dict(zip(keys, values)) for values in product]


def _calls(calls):
    _require(type(calls) is list and len(calls) <= 64, "expected at most 64 writes")
    for item in calls:
        _require(
            type(item) is dict
            and set(item) == {"tool", "args"}
            and type(item["tool"]) is str
            and item["tool"].strip()
            and type(item["args"]) is dict,
            "writes need a tool name and an args object",
        )
    # Detach from the caller, reject lossy JSON and limit the full sequence.
    canonical = _json(calls)
    return _CallSequence(json.loads(canonical), canonical)


def _provider_calls(items, effects):
    """Normalize completed serialized tool proposals. Never call a provider."""
    _require(type(items) is list and len(items) <= 256, "expected up to 256 calls")
    from .callcheck import _proposal

    writes = []
    for item in items:
        _require(type(item) is dict, "expected a tool call object")
        proposal = _proposal(item)
        name = proposal["tool"]
        _json(proposal["args"])
        _require(name in effects, "undeclared tool in recording")
        if effects[name] in ("reversible", "irreversible"):
            writes.append(proposal)
    return _calls(writes)


def _recorded(rows, grid, effects=None):
    _require(type(rows) is list and len(rows) <= MAX_ROWS, "expected up to 256 paired rows")
    index = {}
    for row in rows:
        _require(
            type(row) is dict and set(row) == {"facts", "before", "after"},
            "each row needs facts, before and after",
        )
        key = _json(row["facts"])
        _require(key not in index, "duplicate facts")
        index[key] = row
    expected = [_json(facts) for facts in grid]
    missing = [key for key in expected if key not in index]
    extra = len(index.keys() - set(expected))
    if missing or extra:
        message = f"{len(missing)} missing combinations and {extra} outside the declared grid"
        if missing:
            message += f". Next input to record is {missing[0]}"
        raise ValueError(message)
    for key in expected:
        row = index[key]
        if effects is None:
            yield _calls(row["before"]), _calls(row["after"])
        else:
            yield _provider_calls(row["before"], effects), _provider_calls(row["after"], effects)


def _declaration(name, params):
    """Construct a signature from data without importing or evaluating host code."""
    _require(type(params) is list and len(params) <= 32, "invalid action parameters")
    for key in [name, *params]:
        _require(
            type(key) is str and key.isidentifier() and not keyword.iskeyword(key),
            "invalid action or parameter name",
        )
    _require(len(set(params)) == len(params), "duplicate action parameter")

    def placeholder():
        raise AssertionError("declarations must never be invoked")

    placeholder.__name__ = name
    placeholder.__weave__ = {"effect": "irreversible"}
    placeholder.__signature__ = inspect.Signature(
        inspect.Parameter(p, inspect.Parameter.POSITIONAL_OR_KEYWORD) for p in params
    )
    return placeholder


def _scripts(spec, grid):
    names = spec["actions"]
    _require(type(names) is dict and 1 <= len(names) <= 32, "declare 1 to 32 actions")
    sigs = _signatures([_declaration(k, v) for k, v in names.items()])
    programs = []
    for side in ("before", "after"):
        lines = spec[side]
        if type(lines) is str:
            lines = [lines]
        _require(
            type(lines) is list and all(type(line) is str for line in lines),
            f"{side} must contain Weave source",
        )
        code = "\n".join(lines)
        _require(code.strip() and len(code) <= 16_384, f"invalid {side} program length")
        try:
            _check_source(code, sigs)
        except (ValueError, SyntaxError, RecursionError):
            raise ValueError(f"unsupported {side} program") from None
        programs.append((side, code))

    deadline = monotonic() + 10
    for index, facts in enumerate(grid):
        results = []
        for side, code in programs:
            remaining = int((deadline - monotonic()) * 1000)
            _require(remaining > 0, "comparison time limit exceeded")
            try:
                calls, _ = _simulate(code, json.loads(_json(facts)), sigs, remaining)
                results.append(_calls([{"tool": c.tool, "args": c.arguments} for c in calls]))
            except Exception:
                raise ValueError(f"{side} failed at case {index + 1}, no verdict") from None
        yield results


def _same_json(left, right):
    """Compare validated JSON structurally, without re-encoding arguments."""
    if left is right:
        return True
    kind = type(left)
    if kind is not type(right):
        return False
    if kind is dict:
        return left.keys() == right.keys() and all(
            _same_json(value, right[key]) for key, value in left.items()
        )
    if kind is list:
        return len(left) == len(right) and all(
            _same_json(a, b) for a, b in zip(left, right)
        )
    if kind is float:
        return left == right and (
            left != 0 or copysign(1, left) == copysign(1, right)
        )
    return left == right


def _first_change(before, after):
    """Ignore unchanged arguments when identifying the same first difference."""
    for slot, (a, b) in enumerate(itertools.zip_longest(before, after)):
        if a is None or b is None or a["tool"] != b["tool"]:
            return {"slot": slot, "before": a, "after": b}
        left, right = a["args"], b["args"]
        fields = [
            key for key in sorted(left.keys() | right.keys())
            if key not in left or key not in right or not _same_json(left[key], right[key])
        ]
        if fields:
            return {
                "slot": slot,
                "tool": a["tool"],
                "before": {k: left[k] for k in fields if k in left},
                "after": {k: right[k] for k in fields if k in right},
            }
    return None


def _indices(bits):
    while bits:
        low = bits & -bits
        yield low.bit_length() - 1
        bits ^= low


def _rules(cases, axes):
    if not any(row["change"] is not None for row in cases):
        return []
    # A bit corresponds to one complete input. Each mask denotes all rows
    # with the same input value or the same first change.
    keys = sorted(axes)
    encoded = [tuple(_json(row["facts"][k]) for k in keys) for row in cases]
    lookup = {key: i for i, key in enumerate(encoded)}
    labels = [_json(row["change"]) for row in cases]
    masks, groups = {}, {}
    for i, values in enumerate(encoded):
        groups[labels[i]] = groups.get(labels[i], 0) | (1 << i)
        for term in enumerate(values):
            masks[term] = masks.get(term, 0) | (1 << i)
    # Prefer fewer fixed fields, then wider coverage, then alphabetical order.
    subsets = []
    for size in range(len(keys) + 1):
        combos = itertools.combinations(range(len(keys)), size)
        subsets.extend(sorted(combos, key=lambda c: _fixed_size(c, keys, axes)))

    rules, known = [], {}
    for i, row in enumerate(cases):
        if row["change"] is None:
            continue
        for subset in subsets:
            matches = (1 << len(cases)) - 1
            for pos in subset:
                matches &= masks[pos, encoded[i][pos]]
            if not matches & ~groups[labels[i]]:
                break
        # The complete assignment always works because the grid is unique.
        terms = tuple((pos, encoded[i][pos]) for pos in subset)
        if terms not in known:
            members = list(_indices(matches))
            witnesses = {}
            for pos in subset:
                # Dropping an essential term admits a different first change.
                # Restore just that term to get a matching control case.
                for other in _indices(((1 << len(cases)) - 1) & ~groups[labels[i]]):
                    values = list(encoded[other])
                    values[pos] = encoded[i][pos]
                    control = lookup[tuple(values)]
                    if matches & (1 << control):
                        witnesses[keys[pos]] = [control, other]
                        break
                else:
                    raise RuntimeError("missing contrast for a necessary field")
            known[terms] = len(rules)
            rules.append({
                "when": {keys[p]: row["facts"][keys[p]] for p in subset},
                "members": members,
                "witnesses": witnesses,
            })
        row["rule"] = known[terms]
    return rules


def _fixed_size(subset, keys, axes):
    # The product of fixed cardinalities is inversely proportional to support.
    size = 1
    for position in subset:
        size *= len(axes[keys[position]])
    return size


def compare(spec: dict) -> dict:
    """Compare ordered proposals on every declared combination or raise.

    The returned report contains private input and action values. A condition
    describes the first differing write in this finite grid only.
    """
    _require(type(spec) is dict and "axes" in spec, "expected an object with axes")
    try:
        axes = json.loads(_json(spec["axes"]))
        grid = _grid(axes)
        if set(spec) == {"axes", "rows"}:
            pairs = _recorded(spec["rows"], grid)
        elif set(spec) == {"axes", "rows", "effects"}:
            effects = spec["effects"]
            _require(
                type(effects) is dict and effects and all(
                    type(k) is str and k.strip()
                    and v in ("read", "pure", "reversible", "irreversible")
                    for k, v in effects.items()
                ),
                "expected a tool effect for every recorded function",
            )
            pairs = _recorded(spec["rows"], grid, effects)
        elif set(spec) == {"axes", "actions", "before", "after"}:
            pairs = _scripts(spec, grid)
        else:
            raise ValueError("expected axes and either paired rows or two scripts with actions")
        cases = []
        for facts, (before, after) in zip(grid, pairs):
            # Both sequences have already been independently validated. Exact
            # JSON equality preserves type and signed-zero distinctions.
            change = (None if before.canonical == after.canonical
                      else _first_change(before.rows, after.rows))
            cases.append({
                "facts": facts, "before": before.rows, "after": after.rows,
                "change": change, "rule": None,
            })
        _require(len(cases) == len(grid), "incomplete comparison")
        rules = _rules(cases, axes)
        report = {
            "total": len(cases),
            "changed": sum(c["change"] is not None for c in cases),
            "cases": cases,
            "rules": rules,
        }
        _require(len(json.dumps(report)) <= MAX_BYTES, "report exceeds 4 MiB")
        return report
    except (_Limit, RecursionError, OverflowError):
        raise ValueError("input or proposal limit exceeded") from None


def compare_file(path) -> dict:
    with Path(path).open("rb") as stream:
        data = stream.read(MAX_BYTES + 1)
    _require(len(data) <= MAX_BYTES, "input exceeds 4 MiB")
    try:
        spec = json.loads(data, object_pairs_hook=_unique)
    except (UnicodeError, json.JSONDecodeError, RecursionError):
        raise ValueError("malformed comparison JSON") from None
    return compare(spec)


def _test_source(filename, report):
    # Freeze baseline writes independently of future edits to either side.
    # The only interpolated fragments are escaped Python string literals.
    lines = [
        '"""Regression cases saved by weave diff. Treat this file as private."""',
        "import json",
        "from pathlib import Path",
        "",
        "from weave.diff import compare_file",
        "",
        f"SPEC = Path(__file__).with_name({ascii(filename)})",
        "EXPECTED = {",
    ]
    for case in report["cases"]:
        if case["change"] is not None:
            lines.append(f"    {_json(case['facts'])!r}: {_json(case['before'])!r},")
    lines.extend([
        "}",
        "",
        "",
        "def canonical(value):",
        '    return json.dumps(value, sort_keys=True, allow_nan=False, separators=(",", ":"))',
        "",
        "",
        "def test_candidate_preserves_pinned_writes():",
        '    rows = compare_file(SPEC)["cases"]',
        '    actual = {canonical(r["facts"]): canonical(r["after"]) for r in rows}',
        "    for facts, writes in EXPECTED.items():",
        "        if facts not in actual:",
        '            raise AssertionError("pinned input disappeared")',
        "        if actual[facts] != writes:",
        '            raise AssertionError("candidate still changes a pinned write")',
        "",
        "",
        'if __name__ == "__main__":',
        "    test_candidate_preserves_pinned_writes()",
        '    print("Pinned writes match.")',
        "",
    ])
    return "\n".join(lines)


def _text(report, show):
    summary = f'{report["changed"]} of {report["total"]} cases changed proposed writes.'
    if not show:
        return summary + (" Use --show-values for private details." if report["changed"] else "")
    lines = [summary]
    for rule in report["rules"]:
        row = report["cases"][rule["members"][0]]
        change = row["change"]
        lines.append(f'When {_json(rule["when"])} ({len(rule["members"])} matching cases)')
        lines.append(f'  First difference at write {change["slot"] + 1}')
        if "tool" in change:
            lines.append(f'  Changed arguments of {_json(change["tool"])}')
        lines.append(f'  - {_json(change["before"])}')
        lines.append(f'  + {_json(change["after"])}')
        for field, (a, b) in rule["witnesses"].items():
            lines.append(f"  Vary only {_json(field)} in cases {a + 1} and {b + 1}")
    return "\n".join(lines)


def _export(path, text):
    # Never overwrite a user's file. The report and tests contain private data.
    import os

    def private(name, flags):
        return os.open(name, flags, 0o600)

    with open(path, "x", encoding="utf-8", opener=private) as stream:
        stream.write(text)


def main(argv=None):
    parser = argparse.ArgumentParser(
        prog="weave diff",
        description="Compare ordered writes on a complete grid. No live tools are installed.",
    )
    parser.add_argument("file", type=Path, help="JSON manifest with paired scripts or records")
    parser.add_argument("--json", action="store_true", help="print machine-readable results")
    parser.add_argument("--show-values", action="store_true", help="include private inputs and calls")
    parser.add_argument("--html", type=Path, help="write a local interactive report")
    parser.add_argument("--pytest", type=Path, help="pin prior writes in a test beside the manifest")
    args = parser.parse_args(argv)
    try:
        outputs = [p for p in (args.html, args.pytest) if p is not None]
        if outputs:
            _require(args.show_values, "exports contain private data and require --show-values")
            _require(len({p.resolve() for p in outputs}) == len(outputs), "use different output paths")
            _require(not any(p.exists() for p in outputs), "output already exists")
        if args.pytest:
            _require(
                args.pytest.parent.resolve() == args.file.parent.resolve()
                and args.pytest.suffix == ".py"
                and args.pytest.name.startswith("test_"),
                "choose test_*.py beside the input manifest",
            )
        report = compare_file(args.file)
        if args.pytest:
            _require(report["changed"], "no differences to pin")
            _export(args.pytest, _test_source(args.file.name, report))
        if args.html:
            from ._diff_view import render

            _export(args.html, render(report))
        if args.json:
            public = {k: report[k] for k in ("total", "changed")}
            print(json.dumps(report if args.show_values else public))
        else:
            print(_text(report, args.show_values))
        return 3 if report["changed"] else 0
    except OSError:
        print("weave diff could not read input or create output", file=sys.stderr)
    except (ValueError, TypeError, RuntimeError, OverflowError, RecursionError) as exc:
        # User-supplied program and argument text may be in exception details.
        detail = str(exc) if args.show_values else "check the manifest or use --show-values privately"
        print(f"weave diff could not finish. {detail}", file=sys.stderr)
    return 2
