"""Use Weave as one `run_weave` tool inside an existing agent stack.

Instead of exposing N tools and paying one model round trip per call, expose
one tool that takes a Weave script. Independent calls in the script run in
parallel, control flow runs locally, and the model sees one result.

    tool = WeaveTool([get_user, rename])          # @weave.declare'd functions
    client.chat.completions.create(..., tools=[tool.chat_tool()])
    messages.append(tool.handle(tool_call))       # chat tool_call -> tool message

    client.responses.create(..., tools=[tool.responses_tool()])
    items.append(tool.handle(function_call_item)) # -> function_call_output

    agent = Agent(..., tools=[tool.agents_tool()])  # OpenAI Agents SDK, optional
    client.messages.create(..., tools=[tool.anthropic_tool()])  # Anthropic Messages API
"""

from __future__ import annotations

import asyncio
import inspect
import json
import threading
from typing import Any, Callable, Iterable, NamedTuple

from weave._native import Engine

def compact_preview(value: Any, max_chars: int = 500) -> str:
    """Structure-aware compact preview for large tool results (dicts, lists, strings).

    Unlike naive string slicing, a single long metadata field or 1,000-item list cannot
    crowd out other top-level dict keys or the tail of a collection.
    """
    if isinstance(value, str):
        # Try JSON so pre-serialized JSON strings get structure-aware formatting too.
        stripped = value.strip()
        if len(value) > max_chars and stripped and stripped[0] in "{[":
            try:
                parsed = json.loads(value)
                if isinstance(parsed, (dict, list)):
                    return compact_preview(parsed, max_chars=max_chars)
            except (ValueError, TypeError):
                pass
        if len(value) <= max_chars:
            return value
        head = max(40, int(max_chars * 0.65))
        tail = max(20, max_chars - head - 24)
        return f"{value[:head]}... ({len(value)} chars) ...{value[-tail:]}"

    try:
        full = json.dumps(value, default=str, ensure_ascii=False)
    except (TypeError, ValueError):
        full = repr(value)
    if len(full) <= max_chars:
        return full

    def _fmt(v: Any, budget: int, depth: int = 0) -> str:
        if budget < 24:
            budget = 24
        try:
            s = json.dumps(v, default=str, ensure_ascii=False)
        except (TypeError, ValueError):
            s = repr(v)
        if len(s) <= budget:
            return s
        if isinstance(v, str):
            head = max(12, int(budget * 0.65))
            tail = max(8, budget - head - 18)
            return json.dumps(f"{v[:head]}...({len(v)}ch)...{v[-tail:]}", ensure_ascii=False)
        if isinstance(v, list):
            n = len(v)
            if depth >= 2 or n == 0:
                return f"[<{n} items>]"
            head_n = min(3, n)
            tail_n = 1 if n > head_n + 1 else 0
            per = max(24, (budget - 30) // max(1, head_n + tail_n))
            parts = [_fmt(x, per, depth + 1) for x in v[:head_n]]
            if n > head_n + tail_n:
                parts.append(f'"... (+{n - head_n - tail_n} more, len={n})"')
            if tail_n:
                parts.append(_fmt(v[-1], per, depth + 1))
            return "[" + ", ".join(parts) + "]"
        if isinstance(v, dict):
            items = list(v.items())
            if depth >= 2:
                return f"{{<{len(items)} keys>}}"
            shown = items[:20]
            # Give short scalar fields their exact size first, then split remaining budget across large fields.
            rendered: dict[int, str] = {}
            large: list[tuple[int, Any, Any]] = []
            used = 2 + 2 * max(0, len(shown) - 1)
            for idx, (k, val) in enumerate(shown):
                ks = json.dumps(str(k), ensure_ascii=False)
                try:
                    vs = json.dumps(val, default=str, ensure_ascii=False)
                except (TypeError, ValueError):
                    vs = repr(val)
                entry = f"{ks}: {vs}"
                if len(entry) <= max(40, budget // max(1, len(shown))):
                    rendered[idx] = entry
                    used += len(entry)
                else:
                    large.append((idx, ks, val))
            rem = max(40, budget - used)
            per_large = max(28, rem // max(1, len(large)))
            for idx, ks, val in large:
                v_budget = max(20, per_large - len(ks) - 2)
                rendered[idx] = f"{ks}: {_fmt(val, v_budget, depth + 1)}"
            parts = [rendered[i] for i in range(len(shown))]
            if len(items) > len(shown):
                parts.append(f'"...": "+{len(items) - len(shown)} more keys"')
            return "{" + ", ".join(parts) + "}"
        return s[: budget - 3] + "..."

    return _fmt(value, max_chars, 0)


def _compact_stdout(text: str, line_limit: int = 1500) -> str:
    """Apply structure-aware compaction to oversized printed lines (e.g. raw 20KB API dicts/lists).

    Short lines pass through unchanged. For lines exceeding line_limit chars, parse JSON or a
    Python literal container so all top-level keys and head/tail elements stay visible without
    flooding the model context with distractor padding.
    """
    if len(text) <= line_limit:
        return text
    import ast as _ast
    out_lines: list[str] = []
    for line in text.splitlines():
        if len(line) <= line_limit:
            out_lines.append(line)
            continue
        stripped = line.strip()
        parsed = None
        if stripped and stripped[0] in "{[":
            try:
                parsed = json.loads(stripped)
            except (ValueError, TypeError):
                try:
                    parsed = _ast.literal_eval(stripped)
                except (ValueError, SyntaxError, TypeError, MemoryError, RecursionError):
                    parsed = None
        if isinstance(parsed, (dict, list)):
            out_lines.append(
                compact_preview(parsed, max_chars=line_limit)
                + f" [compacted from {len(line)} chars; inspect specific fields/slices in Python if needed]"
            )
        else:
            out_lines.append(compact_preview(line, max_chars=line_limit))
    return "\n".join(out_lines)

RULES = (
    "Do the whole task in as few scripts as possible: one script can call many functions, loop over results, "
    "branch on them and aggregate, and each call of this tool costs a model round trip. "
    "Call this tool once per turn: put the reads, the decisions and the writes in that one script instead of "
    "splitting them across parallel calls (scripts do not share variables). "
    "Print only the values you need (the final answer, or what you must see to decide the next step), "
    "not whole intermediate results. "
    "Write a Weave script: a Python subset. No imports, class, while, with, or recursion "
    "(for a loop of unknown length use `for _ in range(100):` with break). "
    "Call functions by their bare names, e.g. `get(x)`, not `functions.get(x)`. Use assignment, calls, if/else, for (with break/continue; over a dict it yields keys), "
    "try/except (Exception, ToolError, KeyError, ...), raise, assert, isinstance, lists, dicts, "
    "list/dict/set comprehensions, generator expressions, `lambda` as `key=` or in map()/filter(), "
    "top-level `def` helpers (they may not change their arguments in place), "
    "f-strings (with format specs), str.format, string/list/dict methods, and builtins (str, int, round, len, range, "
    "sum, min, max, sorted, enumerate, zip, any, all, list, dict, set, map, filter, json.dumps, parse_json). Independent calls on separate lines run "
    "in parallel. `for x in text` loops over characters; use text.splitlines() for lines. "
    "A loop's tool calls run in parallel when their arguments use only the loop variable and values "
    "from before the loop, even if the loop accumulates results, so loop over items freely. "
    "A function's return type follows `->`. "
    "A failing tool raises ToolError. print() the values you need; the tool returns "
    "what the script printed, or the error with a hint so you can fix the script."
)

# `compact=True`: the same rules in fewer tokens. The description is sent with every request, so on short tasks it is
# most of what Weave adds to the bill (round 8, BFCL: about 850 more billed input tokens per request than the native
# tool schemas).
COMPACT_RULES = (
    "Run a Weave script (Python subset) that calls the functions below by bare name. Put a turn's dependent calls in "
    "ONE script; independent calls and loop iterations run in parallel. Variables reset between scripts, but tool "
    "state (working directory, logins, created items) persists across scripts and turns; do not repeat completed state "
    "changes. No imports, classes, while or with; use `for _ in range(N):` + break. Allowed: if/for/try/except, def, "
    "comprehensions, lambda, f-strings, str/list/dict methods, common builtins, parse_json. A failing call raises "
    "ToolError. Tool results may contain large lists or extra fields; filter or extract only the needed fields in "
    "Python before print(). You get the printed text or an error with a hint."
)

REPLY_RULE = (
    " If the printed results fully answer the user, end the script with reply(text), e.g. "
    "reply(f\"Moved {n} files to {dest}.\"): the turn then ends with that text and you will not see the output. "
    "Call reply() only when this script has already done everything the user asked in this turn (every requested "
    "change made, every requested value fetched), never to report partial progress; do not call it when you need to "
    "look at results first."
)

# For hosts where a person replies between turns (support agents, assistants): every script is a model
# round trip the person waits for, so a script should fetch everything the next reply needs. Writes still
# wait for the person's explicit go-ahead, which is the host policy's job to require; these rules only
# keep the script from jumping ahead of it.
CONVERSATION_RULES = (
    "A person is waiting for your reply, so make each script fetch everything that reply needs: chain dependent "
    "lookups in one script (find an id, fetch its record, then fetch the related records you may discuss, e.g. "
    "every order a user has) and print a compact summary of the relevant fields, not whole records. "
    "Never call a function that changes state before the person has explicitly confirmed that exact change; "
    "once they confirm, make the change and print its result in one script."
)


def shape_of(value: Any, depth: int = 0) -> str:
    """A short Python-like type for a sample result, for `__weave_returns__`.

    `shape_of({"id": "W1", "items": [{"price": 9.5}]})` is `{"id": str, "items": list[{"price": float}]}`.
    Pass several samples with `shape_of_samples` so that fields whose keys vary between records (free-form
    options) are not mistaken for fixed fields."""
    return shape_of_samples([value], depth)


def _id_like(key: Any) -> bool:
    return isinstance(key, str) and any(c.isdigit() for c in key)


def shape_of_samples(values: list, depth: int = 0) -> str:
    """One shape covering every sample. Dicts keyed by ids (`{"item_123": {...}}`) become `dict[str, V]`;
    str-valued dicts whose keys differ between samples become `dict[str, str]`; a record field missing from
    some samples is marked `?`."""
    if depth > 5 or not values:
        return "any"
    if all(isinstance(v, dict) for v in values):
        nonempty = [v for v in values if v]
        if not nonempty:
            return "dict"
        if all(_id_like(k) for v in nonempty for k in v) and all(isinstance(x, dict) for v in nonempty for x in v.values()):
            return f"dict[str, {shape_of_samples([x for v in nonempty for x in v.values()][:200], depth + 1)}]"
        keysets = {tuple(v) for v in nonempty}
        if len(keysets) > 1 and all(isinstance(x, str) for v in nonempty for x in v.values()):
            return "dict[str, str]"
        if len(nonempty) == 1 and len(nonempty[0]) > 6 and all(isinstance(x, str) for x in nonempty[0].values()):
            return "dict[str, str]"
        keys = list(dict.fromkeys(k for v in nonempty for k in v))
        fields = []
        for k in keys:
            vals = [v[k] for v in nonempty if k in v]
            fields.append(f"{json.dumps(str(k))}: {shape_of_samples(vals, depth + 1)}" + ("" if len(vals) == len(nonempty) else "?"))
        return "{" + ", ".join(fields) + "}"
    if all(isinstance(v, (list, tuple)) for v in values):
        items = [x for v in values for x in v][:200]
        return f"list[{shape_of_samples(items, depth + 1)}]" if items else "list"
    kinds: list = []
    for v in values:
        if v is None:
            k = "None"
        elif isinstance(v, bool):
            k = "bool"
        elif isinstance(v, int):
            k = "int"
        elif isinstance(v, float):
            k = "float"
        elif isinstance(v, str):
            k = "str"
        elif isinstance(v, (dict, list, tuple)):
            k = shape_of_samples([v], depth)
        else:
            k = type(v).__name__
        if k not in kinds:
            kinds.append(k)
    if kinds == ["int", "float"] or kinds == ["float", "int"]:
        return "float"
    return " | ".join(kinds[:3])


def echo_last_expression(source: str) -> str:
    """Print the value of a script's final bare expression, like a REPL.

    Models often end a script with `get_customer(cid)` and expect to see the result; without this
    the value is discarded and the model guesses (seen live with GPT-4.1). Returns the source
    unchanged when the last statement is not a lone top-level expression."""
    import ast

    try:
        tree = ast.parse(source)
    except SyntaxError:
        return source
    if not tree.body or not isinstance(tree.body[-1], ast.Expr):
        return source
    node = tree.body[-1].value
    if isinstance(node, ast.Constant) or (
        isinstance(node, ast.Call) and isinstance(node.func, ast.Name) and node.func.id in ("print", "reply")
    ):
        return source
    lines = source.splitlines(keepends=True)
    first, last = tree.body[-1].lineno, tree.body[-1].end_lineno
    segment = ast.get_source_segment(source, tree.body[-1])
    if segment is None or "".join(lines[first - 1:last]).strip() != segment.strip():
        return source  # shares a line with another statement
    return "".join(lines[: first - 1]) + f"print({segment})\n" + "".join(lines[last:])


def _annotation(annotation: Any) -> str | None:
    if annotation is inspect.Parameter.empty or annotation is inspect.Signature.empty:
        return None
    if isinstance(annotation, str):
        return annotation
    if annotation is type(None):
        return "None"
    if isinstance(annotation, type) and not getattr(annotation, "__args__", None):
        return annotation.__name__
    return str(annotation).replace("typing.", "")


def schema_type(schema: Any, depth: int = 0) -> str:
    """Render a JSON schema as a short Python-like type, e.g. `{"value": str}`."""
    if not isinstance(schema, dict) or depth > 4:
        return "any"
    if "enum" in schema and isinstance(schema["enum"], list):
        return " | ".join(json.dumps(v) for v in schema["enum"][:8])
    kind = schema.get("type")
    if isinstance(kind, list):
        return " | ".join(schema_type({**schema, "type": k}, depth) for k in kind)
    if kind == "object" or "properties" in schema:
        props = schema.get("properties") or {}
        if not props:
            return "dict"
        required = set(schema.get("required") or ())
        fields = ", ".join(
            f'"{k}": {schema_type(v, depth + 1)}' + ("" if k in required else "?") for k, v in props.items()
        )
        return "{" + fields + "}"
    if kind == "array":
        return f"list[{schema_type(schema.get('items'), depth + 1)}]"
    return {"string": "str", "integer": "int", "number": "float", "boolean": "bool", "null": "None"}.get(kind, "any")


def _returns(func: Callable) -> str | None:
    declared = getattr(func, "__weave_returns__", None)
    if isinstance(declared, dict):
        return schema_type(declared)
    if isinstance(declared, str):
        return declared
    try:
        return _annotation(inspect.signature(func).return_annotation)
    except (TypeError, ValueError):
        return None


def _signature(func: Callable) -> str:
    try:
        params = inspect.signature(func).parameters.values()
    except (TypeError, ValueError):
        return "..."
    out = []
    for p in params:
        if p.kind in (p.VAR_POSITIONAL, p.VAR_KEYWORD) or p.name == "cancel":
            continue
        text = p.name
        hint = _annotation(p.annotation)
        if hint:
            text += f": {hint}"
        if p.default is not inspect.Parameter.empty:
            text += f"={p.default!r}"
        out.append(text)
    return ", ".join(out)


def tool_line(func: Callable) -> str:
    """One listing line: `name(params) -> returns, effect E. First doc line.`

    The return type comes from `func.__weave_returns__` (a JSON schema or a
    string) or the return annotation. A script cannot see a result's shape
    the way a native tool call shows the model each JSON result, so listing
    it avoids a wasted round trip (for example treating a `{"value": str}`
    envelope as a plain string)."""
    meta = getattr(func, "__weave__", None) or {}
    effect = meta.get("effect") or "irreversible"
    doc = (inspect.getdoc(func) or "").split("\n", 1)[0]
    returns = _returns(func)
    arrow = f" -> {returns}" if returns else ""
    return f"{func.__name__}({_signature(func)}){arrow}, effect {effect}. {doc}".rstrip()


def _sentences(text: str) -> list:
    import re

    return [x.strip() for x in re.split(r"(?<=[.!?])\s+", text.strip()) if x.strip()]


def compact_listing(functions: list) -> str:
    """Function lines with shared text factored out, for `compact=True`.

    Tool docs generated from one API often repeat the same sentences in every entry ("This tool belongs to the
    vehicle control system, ...", "Note that the provided function is in Python 3 syntax."). Any sentence of 40+
    characters that appears in 3 or more docs is written once as a note `[A] ...` and each line cites its notes.
    The effect is printed once when every function has the same one."""
    metas = [(getattr(f, "__weave__", None) or {}).get("effect") or "irreversible" for f in functions]
    same_effect = len(set(metas)) == 1
    docs = [_sentences(" ".join((inspect.getdoc(f) or "").split())) for f in functions]
    counts: dict = {}
    for d in docs:
        for sent in dict.fromkeys(d):
            counts[sent] = counts.get(sent, 0) + 1
    shared = [x for x, c in counts.items() if c >= 3 and len(x) >= 40]
    labels = {x: chr(65 + i) if i < 26 else f"N{i}" for i, x in enumerate(shared)}
    lines = []
    if same_effect:
        lines.append(f"Every function has effect {metas[0]}.")
    lines += [f"[{labels[x]}] {x}" for x in shared]
    owns = [" ".join(x for x in d if x not in labels) for d in docs]
    # A label every remaining doc starts with ("Tool description: ...") says nothing; drop it.
    import os as _os

    prefix = _os.path.commonprefix(owns) if len(owns) >= 3 else ""
    prefix = prefix[: prefix.find(":") + 1] if ":" in prefix[:40] else ""
    for f, effect, d, own in zip(functions, metas, docs, owns):
        returns = _returns(f)
        head = f"{f.__name__}({_signature(f)})" + (f" -> {returns}" if returns else "")
        if not same_effect:
            head += f", effect {effect}"
        own = own[len(prefix):].strip() if prefix else own
        refs = "".join(f"[{labels[x]}]" for x in dict.fromkeys(d) if x in labels)
        lines.append(f"{head}. {own} {refs}".rstrip())
    return "\n".join(lines)


def _literal(value: Any, depth: int = 0) -> str | None:
    """Weave source for a plain value, or None when it has no literal form."""
    if depth > 40:
        return None
    if value is None or isinstance(value, bool):
        return repr(value)
    if isinstance(value, (int, str)):
        return repr(value)
    if isinstance(value, float):
        return repr(value) if value == value and value not in (float("inf"), float("-inf")) else None
    if isinstance(value, (list, tuple)):
        items = [_literal(v, depth + 1) for v in value]
        return None if None in items else "[" + ", ".join(items) + "]"
    if isinstance(value, dict):
        pairs = []
        for k, v in value.items():
            kt, vt = _literal(k, depth + 1), _literal(v, depth + 1)
            if kt is None or vt is None:
                return None
            pairs.append(f"{kt}: {vt}")
        return "{" + ", ".join(pairs) + "}"
    return None


def _shift_lines(text: str, prelude: str) -> str:
    """Report positions in the model's own script, not counting the one-line prelude."""
    import re

    if not prelude:
        return text
    return re.sub(r"\bL(\d+):", lambda m: f"L{max(1, int(m.group(1)) - 1)}:", text)



def _shift_plan(plan: dict, prelude: str) -> dict:
    """Line numbers of a plan made with the one-line prelude, in the model's own script."""
    import re

    if not prelude:
        return plan
    for call in plan["calls"]:
        call["line"] = max(1, call["line"] - 1)
    plan["text"] = re.sub(r"\bline (\d+):", lambda m: f"line {max(1, int(m.group(1)) - 1)}:", plan["text"])
    return plan


GATE_RULE = (
    " A write whose arguments were computed from results you have not seen (or that follows a call that failed) is "
    "paused before it runs: the tool returns the results so far, and you send the writes again in the next script."
)

_WRITE_EFFECTS = ("reversible", "irreversible")


def _leaves(value, out: list, depth: int = 0) -> list:
    """Scalar leaves of a value (strings, numbers), for value provenance."""
    if depth > 6 or len(out) > 2000:
        return out
    if isinstance(value, dict):
        for k, v in value.items():
            _leaves(k, out, depth + 1)
            _leaves(v, out, depth + 1)
    elif isinstance(value, (list, tuple, set)):
        for v in value:
            _leaves(v, out, depth + 1)
    elif isinstance(value, (str, int, float)) and not isinstance(value, bool):
        out.append(value)
    return out


def _choice_leaves(value, out: set, depth: int = 0, in_list: bool = False) -> set:
    """Scalar leaves that sit inside a list of two or more items: values a script can *pick* among."""
    if depth > 6 or len(out) > 2000:
        return out
    if isinstance(value, dict):
        for v in value.values():
            _choice_leaves(v, out, depth + 1, in_list)
    elif isinstance(value, (list, tuple, set)):
        many = in_list or len(value) >= 2
        for v in value:
            _choice_leaves(v, out, depth + 1, many)
    elif in_list and isinstance(value, (str, int, float)) and not isinstance(value, bool):
        out.add(repr(value))
    return out


def default_is_error(value) -> bool:
    """A result that reports a failure as a value, e.g. `{"error": "..."}`."""
    return isinstance(value, dict) and "error" in value


class _Outcome(NamedTuple):
    """Keep stdout separate from failure state, even for text like 'error: ...'."""

    text: str
    is_error: bool = False


class WriteGate:
    """Pauses a script before a write the model has not effectively seen the inputs of.

    A script batches calls the model never looks at one by one. That saves round trips, but a write can then act on
    a value the model never saw: an id picked out of a list, a directory name from a listing, or a step that follows
    a call that failed. Native function calling never does this, because the model sees every result before its next
    call. The gate restores that guarantee only where it matters, at writes:

    * **Value provenance (`flow`).** Every argument of a `reversible` or `irreversible` call is split into scalar
      leaves. A leaf is *known* when it appears literally in text the model has seen: its own scripts, what the tool
      returned to it, and anything the host adds with `note_shown` (the user's messages). A write with an unknown
      leaf, made after this script received any result, was computed from data the model has not seen.
    * **Choices (`choice`, the default).** As `flow`, but only for a leaf that the script picked out of a list of
      two or more items it has not seen (which order, which file, which flight). A value read from a single field,
      such as a price or an id looked up by name, passes: the model asked for exactly that value.
    * **Failures (all modes, or `errors` alone).** A write after a host exception, a declared
      `error_key` failure or an error value reported by `is_error` depends on an outcome the
      model has not seen. This includes failures caught by the script.

    The paused write is refused before it runs (its function is never called), every later write of the script is
    refused too, and reads may continue. The tool then returns the printed output plus every call and result of the
    script, which become known, so the same writes go through in the next script. Nothing is undone and nothing runs
    twice: refused writes never started. The refusal is an ordinary tool error, so traces and replay record it like
    any other. Writes wait for all earlier observable calls (effect ordering), so by the time a write reaches the
    gate every result it could depend on has been seen by the gate.

    Matching is by value, not by tracking the interpreter: a computed value that happens to equal known text passes
    (a miss), and short numbers usually appear somewhere, so they pass. It never pauses a write whose arguments
    are all literals in the script.
    """

    def __init__(self, mode: str = "choice", is_error: Callable[[Any], bool] | None = None,
                 read_names: Iterable[str] = ()):
        if mode not in ("flow", "choice", "errors"):
            raise ValueError("write_gate must be 'choice', 'flow', 'errors' or None")
        self.mode = mode
        self.is_error = is_error or default_is_error
        self.read_names = set(read_names)
        self._shown: list[str] = []
        self._lock = threading.Lock()
        self.pauses = 0
        self.begin("")

    def note_shown(self, text: str) -> None:
        if text:
            with self._lock:
                self._shown.append(str(text))

    def begin(self, source: str) -> None:
        with self._lock:
            self._calls: list[tuple[str, str]] = []
            self._results = 0
            self._choices: set = set()
            self._failed: str | None = None
            self._held: str | None = None
            self._reason = ""
        self.note_shown(source)

    def _known(self, leaf) -> bool:
        text = leaf if isinstance(leaf, str) else repr(leaf)
        if isinstance(leaf, str) and len(leaf.strip()) < 2:
            return True
        return any(text in chunk for chunk in self._shown) or (
            isinstance(leaf, str) and any(json.dumps(leaf)[1:-1] in chunk for chunk in self._shown))

    def wrap(self, func: Callable) -> Callable:
        import functools

        from weave.errors import ToolError, describe_exception

        meta = getattr(func, "__weave__", None) or {}
        error_key = meta.get("error_key")
        name = getattr(func, "__name__", "tool")
        is_write = (meta.get("effect") or "irreversible") in _WRITE_EFFECTS and name not in self.read_names
        gate = self

        def reports_error(value):
            # The engine raises *after* this wrapper returns. Record the same
            # failures here even when a script catches them and keeps going.
            if error_key and isinstance(value, dict) and value.get(error_key) is not None:
                return True
            if error_key == "error" and gate.is_error is default_is_error:
                # The declared convention explicitly allows {"error": None}.
                return False
            return gate.is_error(value)

        @functools.wraps(func)
        def gated(*args, **kwargs):
            shown_call = f"{name}({', '.join([repr(a) for a in args] + [f'{k}={v!r}' for k, v in kwargs.items()])})"
            if is_write:
                with gate._lock:
                    if gate._held is None:
                        if gate._failed is not None:
                            gate._held, gate._reason = shown_call, f"it follows {gate._failed}, which failed"
                        elif gate._results and gate.mode != "errors":
                            unknown = [x for x in _leaves([list(args), kwargs], []) if not gate._known(x)]
                            # choice and flow both pause unknown write arguments.
                            # A single-field lookup is still a runtime-derived
                            # target, so choice no longer lets it through.
                            if unknown:
                                gate._held = shown_call
                                if gate.mode == "choice" and unknown[0] in gate._choices:
                                    gate._reason = f"{unknown[0]!r} was picked from a list you have not seen"
                                else:
                                    gate._reason = f"{unknown[0]!r} came from a tool result you have not seen yet"
                    held = gate._held
                if held is not None:
                    raise ToolError(f"paused before {shown_call}: check the results first")
            try:
                value = func(*args, **kwargs)
            except Exception as exc:  # record the failure, then preserve the engine's handling
                detail = describe_exception(exc)
                with gate._lock:
                    gate._calls.append((shown_call, f"error: {detail}"))
                    gate._failed = gate._failed or shown_call
                raise
            with gate._lock:
                gate._results += 1
                try:
                    text = json.dumps(value, default=str)
                except (TypeError, ValueError):
                    text = repr(value)
                gate._calls.append((shown_call, text))
                if gate.mode == "choice":
                    _choice_leaves(value, gate._choices)
                if reports_error(value):
                    gate._failed = gate._failed or shown_call
            return value

        return gated

    def finish(self, out: str) -> str:
        """The text to return for this run: `out`, or the pause report when a write was held."""
        return self._finish(_Outcome(out)).text

    def _finish(self, result: _Outcome) -> _Outcome:
        with self._lock:
            held, reason, calls = self._held, self._reason, list(self._calls)
        if held is not None:
            self.pauses += 1
            lines = [f"{c} -> {compact_preview(r, max_chars=500)}" for c, r in calls[:40]]
            printed = "" if result.is_error else result.text
            out = (f"[paused before {held}: {reason}. It and any later writes did not run; the calls before it did.]\n"
                   + (printed.rstrip("\n") + "\n" if printed.strip() else "")
                   + "[results so far]\n" + "\n".join(lines) +
                   "\n[action required] The request is not finished. This is a routine safety check, not an error. Inspect the results above, then "
                   "call this tool now with ONLY the remaining unexecuted step(s); do not repeat calls that already ran.")
            result = _Outcome(out, is_error=True)
        self.note_shown(result.text)
        return result


class WeaveTool:
    """A single function-calling tool that runs Weave scripts over `functions`."""

    def __init__(
        self,
        functions: Iterable[Callable],
        *,
        name: str = "run_weave",
        engine: Engine | None = None,
        max_output_chars: int = 20_000,
        worker_pool: int | None = None,
        worker_limits: Any = None,
        max_wall_time_ms: int | None = None,
        debug: bool = False,
        conversational: bool = False,
        persist_variables: bool = False,
        compact: bool = False,
        reply: bool = False,
        listing: bool = True,
        write_gate: str | None = None,
        gate_is_error: Callable[[Any], bool] | None = None,
        gate_read_names: Iterable[str] = (),
        approve: Callable[[dict], Any] | None = None,
        policy: Any = None,
        write_ledger: Any = None,
        receipt_secret: Any = None,
        run_id: str | None = None,
        policy_context: dict | None = None,
        legacy_defaults: bool = False,
        allow_runtime_write_targets: bool = False,
        check_effect_labels: bool = True,
        otel: bool = False,
        tracer: Any = None,
        record_args: bool = False,
    ):
        """`worker_pool=N` runs every function in killable worker processes
        (`Engine(worker_pool=N, isolate_all=True)`): a tool timeout or the run
        deadline kills the worker. Functions must then be module-level and
        pickleable; opt one out with `weave.declare(hard_deadline=False)`.
        `max_wall_time_ms` bounds each script run (default 30s).
        `conversational=True` adds `CONVERSATION_RULES` to the description, for hosts where a person
        replies between turns.
        `persist_variables=True` keeps the variables of earlier scripts, like a notebook: a later script
        can use `order` from the script before instead of fetching it again. Values are snapshots taken
        when the earlier script ended; they reach the engine as literal assignments, so effect analysis
        and scheduling see plain constants. Use one instance per conversation. Await each script before
        submitting the next one, or use `run_many` for an ordered batch.
        `compact=True` sends shorter rules and a listing with repeated doc sentences factored out
        (`compact_listing`); the description is part of every request.
        `listing=False` (with `compact=True`) leaves the function list out of the description, for hosts that
        also send every function as its own native tool (a hybrid: one call directly, several in a script).
        `reply=True` adds a `reply(text)` function: a script that succeeds and calls it ends the turn with that
        text, saving the model call that would only restate the output. After `run`, `take_reply()` returns the
        text (or None); the host decides whether to end the turn with it.
        `write_gate="choice"` pauses a script before a write whose arguments were picked from a list the model has not
        seen, or that follows a failed call (`"flow"` checks any argument computed from unseen results,
        `"errors"` checks failures only), and returns those results instead (see `WriteGate`). In addition
        to host exceptions and declared `error_key` failures, `gate_is_error` can flag other results.
        By default the gate checks for an "error" key. `gate_read_names` lists functions the
        gate treats as reads although they are declared writes (e.g. for scheduling). Call `note_shown(text)` with
        other text the model sees, such as the user's messages. Not available with `worker_pool` or an `engine`.
        `approve=fn` shows each script's static plan (`Engine.plan`) to `fn` before anything runs, when the script
        may write. `fn(plan)` returns True to run it; False, None or a string (the reason) stops it, and the model gets
        "[not approved] Nothing ran" with the reason. An exception in `fn` also stops it; the message is redacted
        like host tool errors unless it is a `ToolError` or `debug=True`. Scripts that only read run without asking.
        `policy=` evaluates a plan-level policy before any side effect (see `weave.governance`). `deny` aborts,
        `require_approval` routes through `approve=` (or denies when no handler is configured), and `allow`
        proceeds while still honoring an explicit `approve=` on writing scripts.
        `write_ledger=` deduplicates reversible/irreversible calls by idempotency key (see `WriteLedger`).
        Not available with `worker_pool` or an `engine`. `receipt_secret=` HMAC-signs approval receipts;
        `run_id=` scopes ledger keys; `policy_context=` is passed to the policy evaluator.
        `otel=True` emits OpenTelemetry spans via ``opentelemetry.trace.get_tracer("weave")`` when that
        package is installed (silent no-op otherwise). Pass ``tracer=`` for an explicit tracer.
        Spans never attach raw arguments, return values, secrets or host exception messages unless
        ``record_args=True`` (argument *shape* only; secrets still omitted). See ``weave.otel`` /
        ``docs/observability.md``.
        With `write_gate`, `write_ledger`, `persist_variables`, or `reply`, overlapping `run` / adapter invokes
        on the same instance are rejected so a second call cannot clear gate, ledger or notebook state mid-script."""
        from weave.otel import RunTracing

        self.functions = list(functions)
        self.approve = approve
        self.policy = policy
        self.policy_context = dict(policy_context or {})
        self.receipt_secret = receipt_secret
        self.run_id = run_id
        self.last_receipt = None
        self.last_policy_decision = None
        self.last_trace = None
        self.last_outcomes = None
        self.legacy_defaults = bool(legacy_defaults)
        self.allow_runtime_write_targets = bool(allow_runtime_write_targets)
        self.check_effect_labels = bool(check_effect_labels) and not self.legacy_defaults
        self._tracing = RunTracing.resolve(otel=otel, tracer=tracer, record_args=record_args)
        safe_defaults = (
            not self.legacy_defaults
            and engine is None
            and worker_pool is None
        )
        if safe_defaults and write_ledger is None:
            from weave.governance import MemoryWriteLedger

            write_ledger = MemoryWriteLedger()
        self.gate = WriteGate(write_gate, gate_is_error, gate_read_names) if write_gate else None
        self.ledger_guard = None
        if write_ledger is not None:
            from weave.governance import LedgerGuard

            self.ledger_guard = LedgerGuard(write_ledger, read_names=gate_read_names)
        if self.gate is not None and (engine is not None or worker_pool is not None):
            raise ValueError("write_gate wraps the functions in-process; it cannot be used with engine= or worker_pool=")
        if self.ledger_guard is not None and (engine is not None or worker_pool is not None):
            raise ValueError("write_ledger wraps the functions in-process; it cannot be used with engine= or worker_pool=")
        self.compact = compact
        self.reply = reply
        self.listing = listing
        self._debug = bool(debug)
        # Gated / notebook / reply / ledger instances are not safe for overlapping runs:
        # a second begin() would clear WriteGate or ledger run state mid-flight. Reject overlap
        # instead of holding a lock across tool calls (which can deadlock).
        self._run_lock = threading.Lock()
        self._reply_text = None
        if reply:
            box = self

            def reply_fn(text):
                """End the turn with this text for the user."""
                box._pending_reply = str(text)
                return None

            reply_fn.__name__ = "reply"
            from weave import declare as _declare

            self._reply_fn = _declare(effect="pure", arity=1)(reply_fn)
            self._pending_reply = None
        self.conversational = conversational
        self.persist_variables = persist_variables
        self.variables: dict = {}
        self.name = name
        self.max_output_chars = max_output_chars
        if engine is not None and (worker_pool is not None or worker_limits is not None or debug):
            raise ValueError("pass worker_pool/worker_limits/debug to the Engine you supply, not to WeaveTool")
        if engine is None:
            if worker_pool is not None:
                engine = Engine(worker_pool, isolate_all=True, worker_limits=worker_limits, debug=debug)
            else:
                if worker_limits is not None:
                    raise ValueError("worker_limits needs worker_pool=N")
                engine = Engine(debug=debug)
            installed = list(self.functions)
            if self.check_effect_labels and worker_pool is None:
                from weave.capabilities import wrap_with_capability

                installed = [wrap_with_capability(f) for f in installed]
            if self.ledger_guard is not None:
                installed = [self.ledger_guard.wrap(f) for f in installed]
            if self.gate is not None:
                installed = [self.gate.wrap(f) for f in installed]
            # Outermost so every call (including ledger replays) gets a span and
            # can read weave.otel.ledger_status_var set by LedgerGuard.
            # Skip under worker_pool: wrappers are closures and not pickle-safe.
            if self._tracing.enabled and worker_pool is None:
                installed = [self._tracing.wrap_tool(f) for f in installed]
            engine.install(installed + ([self._reply_fn] if reply else []))
        elif reply:
            engine.install([self._reply_fn])
        self.engine = engine
        if (approve is not None or policy is not None or self.ledger_guard is not None) and not hasattr(engine, "plan"):
            raise ValueError("approve=/policy=/write_ledger= need an engine with plan(source)")
        if max_wall_time_ms is not None:
            self.engine.set_limits(max_wall_time_ms=max_wall_time_ms)

    # ---- tool definitions -------------------------------------------------
    @property
    def description(self) -> str:
        if self.compact:
            rules = COMPACT_RULES + (REPLY_RULE if self.reply else "") + (GATE_RULE if self.gate else "")
            if self.persist_variables:
                rules += " Variables persist between scripts."
            if self.conversational:
                rules = f"{rules} {CONVERSATION_RULES}"
            if not self.listing:
                # Hybrid hosts also send each function as its own tool; the script calls the same functions by name.
                return (rules.replace("the functions below", "the other tools in this request") +
                        " Call a single tool directly; use this tool for two or more calls, loops or dependent calls.")
            return f"{rules}\nFunctions:\n{compact_listing(self.functions)}"
        lines = "\n".join(tool_line(f) for f in self.functions)
        rules = RULES
        if self.reply:
            rules += REPLY_RULE
        if self.gate is not None:
            rules += GATE_RULE
        if self.persist_variables:
            rules = rules.replace("(scripts do not share variables)", "(each script sees the variables earlier scripts set)")
            rules += (" Variables persist between scripts, like a notebook: reuse values you already fetched instead "
                      "of calling again; call again when you need fresh data after a change.")
        if self.conversational:
            rules = f"{rules} {CONVERSATION_RULES}"
        return f"{rules}\nFunctions callable from the script:\n{lines}"

    @property
    def request_options(self) -> dict:
        """Request settings to send with this tool, e.g. ``client.responses.create(...,
        **tool.request_options)``.

        Weave already runs independent calls in parallel inside one script, so the model gains
        nothing from several parallel calls of this tool. Scripts have separate variables by
        default. Measured on the round-4 dev suite (GPT-4.1, temperature 0, first
        turn of a 14-file git task): with parallel tool calls on, 6 of 64 responses sent two
        scripts and then ran away to max_output_tokens with nothing more in the output; with them
        off, 0 of 28 did, and each sent a single script."""
        return {"parallel_tool_calls": False}

    @property
    def parameters(self) -> dict:
        return {
            "type": "object",
            "properties": {"source": {"type": "string", "description": "The Weave script to run."}},
            "required": ["source"],
            "additionalProperties": False,
        }

    def chat_tool(self) -> dict:
        """Tool definition for Chat Completions."""
        return {"type": "function", "function": {"name": self.name, "description": self.description, "parameters": self.parameters}}

    def responses_tool(self) -> dict:
        """Tool definition for the Responses API."""
        return {"type": "function", "name": self.name, "description": self.description, "parameters": self.parameters, "strict": True}

    def anthropic_tool(self) -> dict:
        """Tool definition for the Anthropic Messages API."""
        return {"name": self.name, "description": self.description, "input_schema": self.parameters}

    # ---- running ----------------------------------------------------------
    def note_shown(self, text: str) -> None:
        """Tell the write gate about text the model has seen outside this tool (e.g. the user's message)."""
        if self.gate is not None:
            self.gate.note_shown(text)

    def run(self, source: str, _cancel: dict | None = None) -> str:
        """Check and run a script. Returns text for the model: printed output
        on success, or `error: ...` lines it can repair from."""
        return self._run_result(source, _cancel).text

    def _needs_exclusive_run(self) -> bool:
        return (
            self.gate is not None
            or self.persist_variables
            or self.reply
            or self.policy is not None
            or self.receipt_secret is not None
        )

    def _run_result(self, source: str, _cancel: dict | None = None) -> _Outcome:
        exclusive = self._needs_exclusive_run()
        if exclusive and not self._run_lock.acquire(blocking=False):
            return _Outcome(
                "error: this WeaveTool is already running; await the current script before starting another",
                is_error=True,
            )
        try:
            if self.gate is None:
                return self._run(source, _cancel)
            self.gate.begin(source if isinstance(source, str) else "")
            result = self.gate._finish(self._run(source, _cancel))
            if result.is_error:
                self._reply_text = None
            return result
        finally:
            if exclusive:
                self._run_lock.release()

    def _run(self, source: str, _cancel: dict | None = None) -> _Outcome:
        with self._tracing.run_span() as run_span:
            return self._run_traced(source, _cancel, run_span)

    def _run_traced(self, source: str, _cancel: dict | None, run_span: Any) -> _Outcome:
        self._reply_text = None
        self.last_receipt = None
        self.last_policy_decision = None
        if self.reply:
            self._pending_reply = None
        if not isinstance(source, str):
            self._tracing.set_run_attributes(run_span, **{"weave.run.status": "error"})
            return _Outcome('error: source must be a string', is_error=True)
        try:
            source, prelude = self._prepare_source(source)
            problems = self.engine.check(prelude + source)
        except UnicodeEncodeError:
            self._tracing.set_run_attributes(run_span, **{"weave.run.status": "error"})
            return _Outcome("error: source must be valid UTF-8", is_error=True)
        if problems:
            details = "\n".join(_shift_lines(p, prelude) for p in problems)
            self._tracing.set_run_attributes(run_span, **{"weave.run.status": "error"})
            return _Outcome("error: the script did not pass the static check\n" + details, is_error=True)
        source = prelude + source
        refusal = self._govern(source, prelude, run_span)
        if refusal is not None:
            status = "denied" if refusal.startswith("[policy denied]") else "not_approved"
            if "receipt" in refusal:
                status = "error"
            self._tracing.set_run_attributes(run_span, **{"weave.run.status": status})
            return _Outcome(refusal, is_error=True)
        try:
            if _cancel is not None and hasattr(self.engine, "session"):
                session = self.engine.session()
                handle = session.cancel_handle()
                with _cancel["lock"]:
                    _cancel["handle"] = handle
                    if _cancel["cancelled"]:
                        handle.cancel()
                session.push(source)
                result = session.finish()
            else:
                result = self.engine.run(source)
            trace = getattr(result, "trace_json", None)
            self.last_trace = trace() if callable(trace) else trace
            out = result.stdout
            if self.persist_variables:
                updates = self._snapshots(result.bindings)
                if _cancel is None:
                    self._keep(updates)
                else:
                    # Serialize in the worker, but only the awaiting task can commit.
                    _cancel["updates"] = updates
        except Exception as exc:  # noqa: BLE001 - every Weave failure goes back to the model
            self.last_trace = getattr(exc, "trace_json", None)
            compensation = self._compensate_from_trace(self.last_trace)
            self.last_outcomes = compensation
            self._tracing.set_run_attributes(
                run_span,
                **{"weave.run.status": "error", "exception.type": type(exc).__name__},
            )
            detail = _shift_lines(str(exc), prelude)
            if compensation:
                detail += "\n" + compensation
            if self.last_trace:
                try:
                    _tr = json.loads(self.last_trace) if isinstance(self.last_trace, str) else self.last_trace
                    _committed = [e.get("tool") for e in (_tr.get("events") or []) if e.get("status") == "committed"]
                    if _committed:
                        detail += "\n[partial run] Earlier committed call(s) (" + ", ".join(str(x) for x in _committed[:12]) + ") already ran and their state changes persist; do not repeat them."
                except (ValueError, TypeError, AttributeError):
                    pass
            if "tool `" in detail and "failed:" in detail:
                detail += "\n[next step] Resolve the cause (look up a valid ID/code/path with an available function, check current state, or satisfy the precondition, or skip the step if already satisfied) and call this tool again before answering."
            return _Outcome(f"error: {detail}", is_error=True)
        finally:
            if self.ledger_guard is not None:
                self.ledger_guard.end_run()
        if self.compact and out:
            out = _compact_stdout(out)
        if len(out) > self.max_output_chars:
            out = out[: self.max_output_chars] + f"\n[truncated to {self.max_output_chars} characters]"
        self._tracing.set_run_attributes(run_span, **{"weave.run.status": "ok"})
        if self.reply and self._pending_reply is not None:
            self._reply_text = self._pending_reply
            return _Outcome(out if out.strip() else "(replied)")
        return _Outcome(out if out.strip() else "(the script printed nothing; print the values you need)")

    def _prepare_source(self, source: str) -> tuple[str, str]:
        """Use exactly the same script and persisted inputs for preview and approval."""
        if not source.endswith("\n"):
            source += "\n"
        source = echo_last_expression(source)
        return source, self._prelude(source) if self.persist_variables else ""

    def plan(self, source: str) -> dict:
        """The static plan of a script, without running anything (see `Engine.plan`).

        Lists every tool call site: its effect, how many times it can run, where each argument comes from (a
        literal, or the results of other calls), what it may write, and which calls it waits for. Line numbers
        are the script's own, as in error messages."""
        source, prelude = self._prepare_source(source)
        return _shift_plan(self.engine.plan(prelude + source), prelude)

    def _load_plan(self, source: str, prelude: str) -> tuple[dict | None, str | None]:
        """Return ``(plan, None)`` or ``(None, error_text)``."""
        try:
            return _shift_plan(self.engine.plan(source), prelude), None
        except Exception as exc:  # noqa: BLE001 - a script that cannot be planned does not run
            return None, f"error: {_shift_lines(str(exc), prelude)}"

    def _refusal(self, prefix: str, reason: str, plan: dict) -> str:
        writes = sorted({c["tool"] for c in plan["calls"] if c["effect"] in _WRITE_EFFECTS})
        detail = reason.strip().rstrip(".") if isinstance(reason, str) and reason.strip() else "the plan was declined"
        tools = ", ".join(writes) if writes else "(no writes)"
        return (f"{prefix} Nothing ran, no tool was called. Reason: {detail}. "
                f"The script would call {tools}. Change the script or ask the user how to proceed.")

    def _ask_approval(self, plan: dict, *, required: bool = False) -> str | None:
        """None when the script may run; otherwise the text for the model.

        When ``required`` is False (default), read-only plans skip the handler.
        Policy ``require_approval`` sets ``required=True``.
        """
        if self.approve is None:
            if required:
                return self._refusal("[not approved]", "no approve= handler is configured", plan)
            return None
        if not required and not plan["may_write"]:
            return None
        try:
            verdict = self.approve(plan)
        except Exception as exc:  # noqa: BLE001 - fail closed; redact like host tools
            from weave.errors import describe_exception

            verdict = f"the approval check failed ({describe_exception(exc, debug=self._debug)})"
        if verdict is True:
            return None
        reason = verdict.strip().rstrip(".") if isinstance(verdict, str) and verdict.strip() else "the plan was declined"
        return self._refusal("[not approved]", reason, plan)

    def _govern(self, source: str, prelude: str, run_span: Any = None) -> str | None:
        """Run policy + approval, issue/verify receipts, arm the write ledger."""
        governance = (
            self.policy is not None
            or self.approve is not None
            or self.ledger_guard is not None
            or self.receipt_secret is not None
            or not self.legacy_defaults
        )
        if not hasattr(self.engine, "plan"):
            return None
        if not governance and not self._tracing.enabled:
            return None

        with self._tracing.govern_span() as govern_span:
            return self._govern_traced(source, prelude, run_span, govern_span, governance)

    def _govern_traced(
        self,
        source: str,
        prelude: str,
        run_span: Any,
        govern_span: Any,
        governance: bool,
    ) -> str | None:
        plan, err = self._load_plan(source, prelude)
        if err is not None:
            self._tracing.set_run_attributes(govern_span, **{"weave.approval.status": "error"})
            return err
        assert plan is not None

        from weave.governance import plan_hash

        digest = plan_hash(plan)
        call_count = len(plan.get("calls") or ())
        plan_attrs = {
            "weave.plan.hash": digest,
            "weave.plan.may_write": bool(plan.get("may_write")),
            "weave.plan.call_count": call_count,
        }
        self._tracing.set_run_attributes(run_span, **plan_attrs)
        self._tracing.set_run_attributes(govern_span, **plan_attrs)

        if not governance:
            # Tracing-only: record the static plan, skip receipts / ledger / approve.
            self._tracing.set_run_attributes(
                run_span,
                **{"weave.approval.status": "skipped", "weave.receipt.signed": False},
            )
            self._tracing.set_run_attributes(
                govern_span,
                **{"weave.approval.status": "skipped", "weave.receipt.signed": False},
            )
            return None

        require_approval = False
        approval_status = "skipped"
        if self.policy is not None:
            from weave.governance import evaluate_policy

            decision = evaluate_policy(
                self.policy, plan, self.policy_context, debug=self._debug
            )
            self.last_policy_decision = decision
            policy_attrs = {
                "weave.policy.decision": decision.effect,
                "weave.policy.id": decision.policy_id,
            }
            self._tracing.set_run_attributes(run_span, **policy_attrs)
            self._tracing.set_run_attributes(govern_span, **policy_attrs)
            if decision.effect == "deny":
                self._tracing.set_run_attributes(
                    run_span, **{"weave.approval.status": "skipped"}
                )
                self._tracing.set_run_attributes(
                    govern_span, **{"weave.approval.status": "skipped"}
                )
                return self._refusal("[policy denied]", decision.reason or "denied by policy", plan)
            if decision.effect == "require_approval":
                require_approval = True

        from weave.governance import plan_has_runtime_write_targets

        if (
            not self.legacy_defaults
            and plan_has_runtime_write_targets(plan)
            and not self.allow_runtime_write_targets
            and self.gate is None
        ):
            if self.approve is None:
                return self._refusal(
                    "[policy denied]",
                    "write target is only known at run time",
                    plan,
                )
            require_approval = True

        if self.approve is not None or require_approval:
            refusal = self._ask_approval(plan, required=require_approval)
            if refusal is not None:
                approval_status = "denied"
                self._tracing.set_run_attributes(
                    run_span, **{"weave.approval.status": approval_status}
                )
                self._tracing.set_run_attributes(
                    govern_span, **{"weave.approval.status": approval_status}
                )
                return refusal
            approval_status = "approved"
        self._tracing.set_run_attributes(run_span, **{"weave.approval.status": approval_status})
        self._tracing.set_run_attributes(govern_span, **{"weave.approval.status": approval_status})

        receipt_signed = False
        if plan["may_write"] or self.ledger_guard is not None or self.receipt_secret is not None:
            from weave.governance import issue_receipt, verify_receipt

            if plan["may_write"]:
                policy_id = None
                if self.last_policy_decision is not None:
                    policy_id = self.last_policy_decision.policy_id
                receipt = issue_receipt(
                    plan,
                    approver="approve" if self.approve is not None else "policy",
                    policy_id=policy_id,
                    secret=self.receipt_secret,
                )
                if not verify_receipt(receipt, digest, self.receipt_secret):
                    self._tracing.set_run_attributes(
                        run_span, **{"weave.receipt.signed": False}
                    )
                    self._tracing.set_run_attributes(
                        govern_span, **{"weave.receipt.signed": False}
                    )
                    return self._refusal(
                        "[not approved]",
                        "approval receipt failed verification",
                        plan,
                    )
                # TOCTOU: re-hash the live plan immediately before side effects.
                live = plan_hash(plan)
                if not verify_receipt(receipt, live, self.receipt_secret):
                    self._tracing.set_run_attributes(
                        run_span, **{"weave.receipt.signed": False}
                    )
                    self._tracing.set_run_attributes(
                        govern_span, **{"weave.receipt.signed": False}
                    )
                    return self._refusal(
                        "[not approved]",
                        "approval receipt does not match the live plan",
                        plan,
                    )
                self.last_receipt = receipt
                receipt_signed = receipt.signature is not None
            if self.ledger_guard is not None and plan.get("may_write"):
                self.ledger_guard.begin_run(plan_hash_value=digest, run_id=self.run_id)
        self._tracing.set_run_attributes(run_span, **{"weave.receipt.signed": receipt_signed})
        self._tracing.set_run_attributes(govern_span, **{"weave.receipt.signed": receipt_signed})
        return None

    def _compensate_from_trace(self, trace_json: str | None) -> str | None:
        """Run declared compensations in reverse commit order. Best effort."""
        if not trace_json or self.legacy_defaults:
            return None
        import json

        try:
            trace = json.loads(trace_json)
        except (TypeError, ValueError):
            return "trace unavailable"
        events = list(trace.get("events") or [])
        by_name = {getattr(f, "__name__", ""): f for f in self.functions}
        lines = ["outcomes:"]
        compensated = []
        for event in reversed(events):
            status = event.get("status") or ("failed" if event.get("error") else "committed")
            tool = event.get("tool")
            effect = event.get("effect")
            lines.append(f"  {tool} {status}")
            if status != "committed" or effect not in ("reversible", "irreversible"):
                continue
            meta = getattr(by_name.get(tool), "__weave__", None) or {}
            compensate_name = meta.get("compensate")
            compensate = by_name.get(compensate_name) if compensate_name else None
            if compensate is None:
                lines.append(f"  {tool} uncompensated")
                continue
            args = []
            for arg in event.get("args") or []:
                if isinstance(arg, dict) and "v" in arg:
                    args.append(arg["v"])
                else:
                    args.append(arg)
            try:
                compensate(*args)
                compensated.append(tool)
                lines.append(f"  {tool} compensated by {compensate_name}")
            except Exception as exc:  # noqa: BLE001
                lines.append(f"  {tool} compensation failed ({type(exc).__name__})")
        planned = []
        try:
            planned = [c.get("tool") for c in (self.engine.plan(trace.get("source") or "") or {}).get("calls") or []]
        except Exception:  # noqa: BLE001
            planned = []
        ran = {e.get("tool") for e in events}
        for name in planned:
            if name not in ran:
                lines.append(f"  {name} never ran")
        return "\n".join(lines)

    def take_reply(self) -> str | None:
        """The text the last successful script passed to `reply()`, once; None if it did not reply or failed."""
        text, self._reply_text = self._reply_text, None
        return text

    def _prelude(self, source: str) -> str:
        """Literal assignments for the earlier variables this script reads, on one line."""
        import ast

        if not self.variables:
            return ""
        try:
            tree = ast.parse(source)
        except SyntaxError:
            return ""
        used = {n.id for n in ast.walk(tree) if isinstance(n, ast.Name)}
        parts = [f"{k} = {v}" for k, v in self.variables.items() if k in used]
        return ("; ".join(parts) + "\n") if parts else ""

    @staticmethod
    def _snapshots(bindings: dict) -> dict:
        updates = {}
        for name, value in bindings.items():
            if name.startswith("_") or name in ("ToolError",):
                continue
            text = _literal(value)
            # An unrepresentable replacement must evict the old snapshot.
            updates[name] = text if text is not None and len(text) <= 200_000 else None
        return updates

    def _keep(self, updates: dict) -> None:
        for name, text in updates.items():
            if text is not None:
                self.variables[name] = text
            else:
                self.variables.pop(name, None)

    def run_many(self, sources: list) -> list:
        """Run the scripts of one model turn (parallel tool calls) and return
        their outputs in order. Consecutive scripts that only read run
        concurrently; a script that may write waits for the scripts before
        it and blocks the ones after it, like native parallel tool calls.
        With shared variables, replies or a write gate, scripts instead run
        in input order. Independent reads within a script can still overlap."""
        if (
            self.persist_variables
            or self.reply
            or self.gate is not None
            or self.policy is not None
            or self.receipt_secret is not None
            or len(sources) < 2
        ):
            return [self.run(source) for source in sources]

        from concurrent.futures import ThreadPoolExecutor

        def effect(source):
            try:
                return self.engine.script_effect(source if isinstance(source, str) else "")
            except Exception:  # noqa: BLE001 - a script that does not parse just reports its error
                return "pure"

        outputs: list = [None] * len(sources)
        with ThreadPoolExecutor(max_workers=min(8, len(sources))) as pool:
            group: list = []
            for i, source in enumerate(sources):
                if effect(source) in ("pure", "read"):
                    group.append((i, pool.submit(self.run, source)))
                    continue
                for j, future in group:
                    outputs[j] = future.result()
                group = []
                outputs[i] = self.run(source)
            for j, future in group:
                outputs[j] = future.result()
        return outputs

    def handle_many(self, calls: list) -> list:
        """`handle` for every tool call of one model turn, using `run_many`."""
        get = lambda obj, key: obj.get(key) if isinstance(obj, dict) else getattr(obj, key, None)  # noqa: E731
        sources, shapes = [], []
        for call in calls:
            function = get(call, "function")
            chat = function is not None
            args = (get(function, "arguments") if chat else get(call, "arguments")) or "{}"
            try:
                source = json.loads(args)["source"]
            except (json.JSONDecodeError, KeyError, TypeError):
                source = None
            sources.append(source)
            shapes.append((chat, get(call, "id") if chat else get(call, "call_id")))
        valid = [i for i, src in enumerate(sources) if isinstance(src, str)]
        ran = dict(zip(valid, self.run_many([sources[i] for i in valid])))
        out = []
        for i, (chat, call_id) in enumerate(shapes):
            text = ran.get(i, 'error: call run_weave with JSON arguments {"source": "<script>"}')
            out.append({"role": "tool", "tool_call_id": call_id, "content": text} if chat
                       else {"type": "function_call_output", "call_id": call_id, "output": text})
        return out

    def handle(self, call: Any) -> dict:
        """Run one tool call and return the message to append.

        Accepts a Chat Completions tool call (dict or SDK object with
        `.function.arguments`) or a Responses `function_call` item."""
        get = (lambda obj, key: obj.get(key)) if isinstance(call, dict) else getattr
        function = get(call, "function") if (isinstance(call, dict) and "function" in call) or hasattr(call, "function") else None
        if function is not None:
            args = (function.get("arguments") if isinstance(function, dict) else function.arguments) or "{}"
            output = self._run_arguments(args)
            return {"role": "tool", "tool_call_id": get(call, "id"), "content": output}
        output = self._run_arguments(get(call, "arguments") or "{}")
        return {"type": "function_call_output", "call_id": get(call, "call_id"), "output": output}

    def handle_anthropic(self, tool_use: Any) -> dict:
        """Handle one completed, direct Messages tool_use dict or SDK block.

        Reject unrelated blocks before dispatch. Use the execution outcome for
        is_error so a script can print arbitrary text without causing a retry.
        """
        def field(obj, key):
            return obj.get(key) if isinstance(obj, dict) else getattr(obj, key, None)

        self._reply_text = None
        caller = field(tool_use, "caller")
        if (field(tool_use, "type") != "tool_use" or field(tool_use, "toolset_name") is not None
                or (caller is not None and field(caller, "type") != "direct")):
            raise ValueError("expected a direct Anthropic tool_use block")
        tool_use_id = field(tool_use, "id")
        if not isinstance(tool_use_id, str) or not tool_use_id.strip():
            raise ValueError("Anthropic tool_use block must include a non-empty id")

        arguments = field(tool_use, "input")
        if field(tool_use, "name") != self.name:
            outcome = _Outcome(f"error: expected tool {self.name!r}", is_error=True)
        elif not isinstance(arguments, dict):
            outcome = _Outcome("error: Anthropic tool input must be an object", is_error=True)
        elif set(arguments) != {"source"}:
            outcome = _Outcome("error: expected exactly one input field named source", is_error=True)
        else:
            outcome = self._run_result(arguments["source"])

        result = {"type": "tool_result", "tool_use_id": tool_use_id, "content": outcome.text}
        if outcome.is_error:
            result["is_error"] = True
        return result

    def _run_arguments(self, arguments: str, _cancel: dict | None = None) -> str:
        try:
            source = json.loads(arguments)["source"]
        except (json.JSONDecodeError, KeyError, TypeError):
            return 'error: call run_weave with JSON arguments {"source": "<script>"}'
        return self.run(source, _cancel)

    async def _cancellable(self, arguments: str) -> str:
        state = {"lock": threading.Lock(), "handle": None, "cancelled": False}
        try:
            out = await asyncio.to_thread(self._run_arguments, arguments, state)
        except asyncio.CancelledError:
            # Cancel the session: isolated workers are killed, in-process tools
            # stop being waited on (they may still finish in their thread).
            with state["lock"]:
                state["cancelled"] = True
                if state["handle"] is not None:
                    state["handle"].cancel()
            raise
        if "updates" in state:
            self._keep(state["updates"])
        return out

    async def run_async(self, source: str) -> str:
        """`run` for asyncio hosts. Cancelling the awaiting task cancels the
        script session, which kills isolated worker tools (`worker_pool=N`)."""
        return await self._cancellable(json.dumps({"source": source}))

    def agents_tool(self):
        """A FunctionTool for the OpenAI Agents SDK (`pip install openai-agents`)."""
        from agents import FunctionTool  # imported lazily; the SDK is optional

        async def invoke(_ctx, arguments: str) -> str:
            # Do not block the SDK event loop. Cancelling this coroutine cancels
            # the script session: isolated workers are killed, in-process host
            # work is soft-cancelled and may finish in its thread.
            return await self._cancellable(arguments)

        return FunctionTool(
            name=self.name,
            description=self.description,
            params_json_schema=self.parameters,
            on_invoke_tool=invoke,
            strict_json_schema=True,
        )

    def langchain_tool(self):
        """A LangChain `StructuredTool` (`pip install langchain-core`). Works anywhere LangChain tools do:
        `model.bind_tools([...])`, LangGraph's `ToolNode` and `create_react_agent`. Async invocation
        (`ainvoke`) cancels the script session when the awaiting task is cancelled, like `agents_tool`."""
        from weave.integrations import langchain_tool  # imported lazily; LangChain is optional

        return langchain_tool(self)
