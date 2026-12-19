"""Check recorded tool proposals without executing them. Standard library only.

Use assert_same_writes in Python or give the CLI two JSON call arrays.
Use --batch for JSON Lines recordings keyed by case ID.
"""

import argparse
import hashlib
import inspect
import json
import keyword
import os
import sys
import tempfile
from collections.abc import Mapping
from contextlib import contextmanager
from pathlib import Path

__all__ = ["writes", "assert_same_writes", "check_agent", "acheck_agent"]

_MAX_BYTES = 4 * 1024 * 1024
_MAX_CALLS = 256


def _unique(pairs):
    obj = dict(pairs)
    if len(obj) != len(pairs):
        raise ValueError("duplicate JSON field")
    return obj


def _invalid_number(_):
    raise ValueError("non-finite number")


def _decode(value):
    return json.loads(value, object_pairs_hook=_unique, parse_constant=_invalid_number)


_ENCODER = json.JSONEncoder(sort_keys=True, ensure_ascii=False, allow_nan=False,
                            separators=(",", ":"))


def _validate_json(item):
    # Avoid coercions like 1 -> "1" in object keys, or tuple -> list.
    if type(item) is dict:
        for key, value in item.items():
            if type(key) is not str:
                raise ValueError("expected string keys")
            _validate_json(value)
    elif type(item) is list:
        for value in item:
            _validate_json(value)
    elif item is not None and type(item) not in (str, int, float, bool):
        raise ValueError("expected JSON data")


def _canonical(data):
    _validate_json(data)
    return _ENCODER.encode(data).encode("utf-8")


def _reader(item):
    # Resolve the access strategy once per record, including nested SDK objects.
    if type(item) is dict or isinstance(item, Mapping):
        return item.get
    return lambda key: getattr(item, key, None)


def _proposal(item):
    """Read one completed local function proposal, never a message or delta."""
    get = _reader(item)
    kind = get("type")
    method = get("method")
    if (get("status") not in (None, "completed")
            or get("invalid") or get("error")
            or get("namespace") or get("toolset_name")
            or get("providerExecuted") or get("partial_args")
            or get("will_continue")):
        raise ValueError("unresolved or nonlocal call")
    # A Chat delta can contain a complete-looking JSON string before the
    # turn ends. Refuse indexed fragments even if those arguments parse.
    if kind == "function" and get("index") is not None:
        raise ValueError("assemble the completed call before comparing")
    if method is not None:
        if (kind is not None or method != "tools/call"
                or get("jsonrpc") != "2.0"):
            raise ValueError("expected one MCP tools/call request")
        params = get("params")
        if type(params) is not dict or set(params) - {"name", "arguments"}:
            raise ValueError("resolve MCP metadata before comparing")
        name, args = params.get("name"), params.get("arguments", {})
    elif kind in ("function", "function_call"):
        body = _reader(get("function")) if kind == "function" else get
        name, encoded = body("name"), body("arguments")
        if type(encoded) is not str or len(encoded) > _MAX_BYTES:
            raise ValueError("expected JSON-encoded arguments")
        args = _decode(encoded)
    elif kind == "tool_use":
        caller = get("caller")
        if caller is not None and _reader(caller)("type") != "direct":
            raise ValueError("expected a direct tool call")
        name, args = get("name"), get("input")
    elif kind == "tool-call":
        name, args = get("toolName"), get("input")
    elif kind in (None, "tool_call") and isinstance(item, Mapping):
        name, args = get("name"), get("args")
    else:
        raise ValueError("unsupported call format")
    if type(name) is not str or not name.strip() or type(args) is not dict:
        raise ValueError("expected a tool name and argument object")
    return {"tool": name, "args": args}


def _reads(names):
    if not isinstance(names, (list, tuple, set, frozenset)) or any(
        type(n) is not str or not n.strip() for n in names
    ):
        raise ValueError("reads must be a collection of exact tool names")
    return frozenset(names)


def writes(calls, *, reads=()):
    """Return ordered, detached tool/args rows. Values may be private.

    Treat every call as a possible write except for the named reads. Reject
    invalid entries even for reads. Never silently drop an unsupported call.
    """
    return [_decode(row) for _, row in _encoded(calls, _reads(reads))]


def _encoded(calls, ignore):
    # Compare validated bytes directly. Only callers that need detached
    # Python records pay for another JSON parse. Validate both lists in full.
    if type(calls) not in (list, tuple) or len(calls) > _MAX_CALLS:
        raise ValueError("expected an array of up to 256 completed calls")
    rows = []
    remaining = _MAX_BYTES
    for position, entry in enumerate(calls, 1):
        try:
            row = _proposal(entry)
            encoded = _canonical(row)
            remaining -= len(encoded)
            if remaining < 0:
                raise ValueError("recording too large")
        except (ValueError, TypeError, RecursionError, OverflowError):
            raise ValueError(
                f"cannot compare call {position}. Check format, completeness and size"
            ) from None
        if row["tool"] not in ignore:
            rows.append((row["tool"], encoded))
    return rows


def assert_same_writes(before, after, *, reads=()):
    """Fail at the first changed, added, removed or repeated proposed write.

    Returns None on equality. Uses an explicit raise even with python -O.
    The exception message includes no call names or argument values.
    """
    __tracebackhide__ = True
    ignore = _reads(reads)
    _check_rows(_encoded(before, ignore), _encoded(after, ignore))


def _check_rows(left, right):
    __tracebackhide__ = True
    for index, (a, b) in enumerate(zip(left, right), 1):
        if a != b:
            reason = "tool changed" if a[0] != b[0] else "arguments changed"
            raise AssertionError(f"proposal {index} differs ({reason})")
    if len(left) != len(right):
        position = min(len(left), len(right)) + 1
        reason = "additional" if len(left) < len(right) else "missing"
        raise AssertionError(f"{reason} proposal at position {position}")


def _read_text(path):
    with Path(path).open("rb") as stream:
        data = stream.read(_MAX_BYTES + 1)
    if len(data) > _MAX_BYTES:
        raise ValueError("input too large")
    return data.decode("utf-8")


def _load(path):
    return _decode(_read_text(path))


class _InvalidBatchRow(ValueError):
    """Report the location without quoting an ID, payload or JSON parser error."""


def _load_batch(path, ignore, label):
    # JSON strings can contain Unicode line separators. Only LF delimits rows.
    text = _read_text(path).removesuffix("\n")
    cases = {}
    for number, line in enumerate(text.split("\n"), 1):
        try:
            entry = _decode(line)
            if type(entry) is not dict or set(entry) != {"id", "calls"}:
                raise ValueError
            key = entry["id"]
            if type(key) is not str or not key.strip() or key in cases:
                raise ValueError
            key.encode("utf-8")  # Reject unpaired surrogates even without export.
            cases[key] = _encoded(entry["calls"], ignore)
        except (ValueError, RecursionError, OverflowError):
            raise _InvalidBatchRow(f"invalid {label} line {number}") from None
    return cases


def _batch_result(approved, candidate):
    """Compare complete sets by ID. Only positions and counts leave the checker."""
    __tracebackhide__ = True
    counts = dict(matched=0, changed=0, missing=0, unexpected=0)
    first = None
    for line, (key, rows) in enumerate(approved.items(), 1):
        if key not in candidate:
            counts["missing"] += 1
            first = first or f"approved line {line} is missing from the candidate"
            continue
        try:
            _check_rows(rows, candidate[key])
        except AssertionError as exc:
            counts["changed"] += 1
            first = first or f"approved line {line}, {exc}"
        else:
            counts["matched"] += 1
    for line, key in enumerate(candidate, 1):
        if key not in approved:
            counts["unexpected"] += 1
            first = first or f"unexpected case at candidate line {line}"
    return dict(counts, first_difference=first)


def _batch_command(args, ignore):
    try:
        approved = _load_batch(args.before, ignore, "approved")
        candidate = _load_batch(args.after, ignore, "candidate")
    except _InvalidBatchRow as exc:
        print(f"No verdict, {exc}. Check unique IDs and completed calls.", file=sys.stderr)
        return 2
    summary = _batch_result(approved, candidate)
    if summary["first_difference"] and args.pytest:
        # Store an ordered list so line numbers survive canonical JSON key sorting.
        expected = [[key, [_decode(row) for _, row in rows]] for key, rows in approved.items()]
        data = _case(expected, ignore, batch=True, candidate=Path(args.after).name)
        _publish(args.pytest, _test_source(data))
        print("Saved private regression test.", file=sys.stderr)
    print(json.dumps(summary))
    return 3 if summary["first_difference"] else 0


def _case(expected, reads, **source):
    # Snapshot before invoking the adapter, including mutable arguments.
    data = _canonical(dict(expected=expected, reads=sorted(_reads(reads)), **source))
    if len(data) > _MAX_BYTES:
        raise ValueError("regression case exceeds 4 MiB")
    return data


def _replay(data, *, propose=None, directory=None):
    """Run one private case. Never dispatch a proposal or learn from a failure."""
    __tracebackhide__ = True
    case = _decode(data)
    if propose is None:
        try:
            if case.get("batch"):
                current = _load_batch(directory / case["candidate"], _reads(case["reads"]), "candidate")
                pinned = {key: _expected_rows(rows) for key, rows in case["expected"]}
                difference = _batch_result(pinned, current)["first_difference"]
                if difference:
                    raise AssertionError(difference)
                return
            calls = _load(directory / case["candidate"])
        except (OSError, ValueError, RecursionError, OverflowError):
            raise AssertionError("candidate recording missing or invalid") from None
    else:
        try:
            calls = propose(case["request"])
        except Exception:
            raise AssertionError("offline agent raised an exception") from None
    _verify(case, calls)


async def _replay_async(data, *, propose):
    __tracebackhide__ = True
    case = _decode(data)
    try:
        calls = await propose(case["request"])
    except Exception:
        raise AssertionError("offline agent raised an exception") from None
    _verify(case, calls)


def _expected_rows(rows):
    return [(r["tool"], _canonical(r)) for r in rows]


def _verify(case, calls):
    __tracebackhide__ = True
    try:
        observed = _encoded(calls, _reads(case["reads"]))
    except (TypeError, ValueError):
        raise AssertionError("agent returned invalid or incomplete proposals") from None
    _check_rows(_expected_rows(case["expected"]), observed)


def _test_source(data):
    # Only a byte literal contains user data. Import targets come from the
    # host's function, never from a tool name, request or response.
    case = _decode(data)
    library = "weave.callcheck" if __package__ else "callcheck"
    if "candidate" in case:
        dependency = "from pathlib import Path"
        argument = "directory=Path(__file__).parent"
    else:
        dependency = f"from {case['module']} import {case['function']} as _propose"
        argument = "propose=_propose"
    runner = "_replay"
    if case.get("asynchronous"):
        dependency = "import asyncio\n" + dependency
        runner = "_replay_async"
    call = f"{runner}(_CASE, {argument})"
    if case.get("asynchronous"):
        call = f"asyncio.run({call})"
    return (
        '"""Private Weave regression. Review before sharing."""\n'
        f"{dependency}\nfrom {library} import {runner}\n\n"
        f"_CASE = {data!r}\n\n\n"
        "def test_agent_writes():\n"
        f"    {call}\n\n\n"
        'if __name__ == "__main__":\n'
        '    test_agent_writes()\n'
        '    print("Proposed writes match.")\n'
    ).encode("utf-8")


def _publish(path, source, *, deduplicate=False):
    # Publish only a complete file. Concurrent captures of the same failure
    # must never replace an edited test or follow an existing symlink.
    stream = tempfile.NamedTemporaryFile(dir=path.parent, delete=False)
    temporary = Path(stream.name)
    try:
        with stream:
            stream.write(source)
        try:
            os.link(temporary, path)
        except FileExistsError:
            if not deduplicate or path.is_symlink() or not path.is_file():
                raise
            with path.open("rb") as previous:
                if previous.read(len(source) + 1) != source:
                    raise FileExistsError("existing regression differs") from None
    finally:
        temporary.unlink()


def check_agent(propose, request, expected, *, save_to, reads=()):
    """Check a trusted synchronous offline planner and save a pytest on failure.

    Pass an importable module-level function taking one JSON request and
    returning completed calls. It will be invoked once now and on each replay.
    Supply independent, approved calls as expected. The private test stores
    the request and retained expectations, never the agent's failed output.
    """
    __tracebackhide__ = True
    with _capture(propose, request, expected, save_to, reads, asynchronous=False) as data:
        _replay(data, propose=propose)


async def acheck_agent(propose, request, expected, *, save_to, reads=()):
    """Check an async offline planner. Generated tests need no async plugin."""
    __tracebackhide__ = True
    with _capture(propose, request, expected, save_to, reads, asynchronous=True) as data:
        await _replay_async(data, propose=propose)


@contextmanager
def _capture(propose, request, expected, save_to, reads, *, asynchronous):
    __tracebackhide__ = True
    if (not inspect.isfunction(propose) or inspect.iscoroutinefunction(propose) != asynchronous
            or inspect.isgeneratorfunction(propose) or inspect.isasyncgenfunction(propose)):
        raise TypeError("use check_agent for sync functions or acheck_agent for async functions")
    module, name = propose.__module__, propose.__name__
    if (not module or module == "__main__" or propose.__qualname__ != name
            or getattr(sys.modules.get(module), name, None) is not propose
            or not all(part.isidentifier() and not keyword.iskeyword(part)
                       for part in [*module.split("."), name])):
        raise ValueError("provide an importable module-level function")
    target = Path(save_to)
    data = _case(writes(expected, reads=reads), reads, request=request,
                 module=module, function=name, asynchronous=asynchronous)
    try:
        yield data
    except AssertionError as failure:
        path = target / ("test_weave_" + hashlib.sha256(data).hexdigest()[:24] + ".py")
        try:
            target.mkdir(mode=0o700, parents=True, exist_ok=True)
            _publish(path, _test_source(data), deduplicate=True)
        except OSError:
            raise AssertionError(f"{failure}. Could not save private regression") from None
        raise


def _demo():
    # These are synthetic proposals. There is no send function in this file.
    original = [{"type": "function", "function": {
        "name": "send", "arguments": '{"recipient":"owner"}',
    }}]
    for recipient in ("owner", "team"):
        candidate = [{"type": "tool_use", "name": "send", "input": {"recipient": recipient}}]
        try:
            assert_same_writes(original, candidate)
        except AssertionError as exc:
            print(f"owner -> {recipient}: {exc}")
        else:
            print(f"owner -> {recipient}: matching proposals")
    print("Synthetic example complete. No tool was called.")
    return 0


def main(argv=None):
    parser = argparse.ArgumentParser(
        description="Compare ordered proposals in two private JSON call arrays."
    )
    parser.add_argument("before", nargs="?")
    parser.add_argument("after", nargs="?")
    parser.add_argument("--batch", action="store_true",
                        help="match JSON Lines by id, compare ordered calls and print counts as JSON")
    parser.add_argument("--demo", action="store_true",
                        help="show a synthetic cross-provider comparison without files")
    parser.add_argument("--read", action="append", default=[], metavar="NAME",
                        help="ignore this exact tool name after validating it (repeatable)")
    parser.add_argument("--pytest", type=Path, metavar="PATH",
                        help="on mismatch, save a private test beside the candidate")
    parser.add_argument("--show-values", action="store_true",
                        help="allow private expected values in the exported test")
    args = parser.parse_args(argv)
    if args.demo:
        if (args.before is not None or args.after is not None or args.batch
                or args.read or args.pytest or args.show_values):
            parser.error("--demo cannot be combined with other options or inputs")
        return _demo()
    if args.before is None or args.after is None:
        parser.error("provide two recording files or use --demo")
    try:
        if args.pytest:
            path = args.pytest
            if (not args.show_values or path.suffix != ".py" or not path.stem.isidentifier()
                    or not path.name.startswith("test_")
                    or path.parent.resolve() != Path(args.after).parent.resolve()):
                raise ValueError("invalid test destination")
        ignore = _reads(args.read)
        if args.batch:
            return _batch_command(args, ignore)
        left = _encoded(_load(args.before), ignore)
        right = _encoded(_load(args.after), ignore)
        try:
            _check_rows(left, right)
        except AssertionError as exc:
            if args.pytest:
                data = _case([_decode(row) for _, row in left], ignore,
                             candidate=Path(args.after).name)
                _publish(path, _test_source(data))
                print("Saved private regression test.", file=sys.stderr)
            print(str(exc), file=sys.stderr)
            return 3
    except (OSError, ValueError, RecursionError, OverflowError):
        print("No verdict. Check input files, formats, sizes, read names and private export options.",
              file=sys.stderr)
        return 2
    if left:
        print(f"Matching ordered proposals after excluding declared reads: {len(left)}")
    else:
        print("Both sides have zero proposals after excluding declared reads.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
