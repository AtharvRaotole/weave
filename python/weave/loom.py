"""Loom: plain-text code channel and speculative runtime for Weave scripts.

Models often mangle Weave scripts when they must put them inside a JSON tool-call
argument (one-line collapse, truncation at quotes, or a tool call that never
finishes). Loom asks the model to write ordinary Python in its reply instead,
extracts fenced or unfenced code, and runs it on Weave's runtime.

Across retries Loom also:
  * memoises completed reads so re-plans never repeat a call,
  * buffers irreversible writes and commits them only when a script finishes
    cleanly (a faulting script leaves the world untouched),
  * returns a short frame pointing at the failing line instead of replaying
    the whole transcript,
  * optionally checks answer provenance against tool result fields named in
    the task text (e.g. answering an id when the task asked for a name).

``WeaveTool`` is unchanged. Loom is opt-in and model-agnostic: any callable that
turns a message list into ``(text, usage_dict_or_None)`` works (OpenAI,
Anthropic, Google, xAI, Ollama, …).
"""

from __future__ import annotations

import ast
import inspect
import json
import re
from dataclasses import dataclass, field
from typing import Any, Callable, Iterable

from weave import ToolError, declare
from weave._native import Engine
from weave.agent_tool import echo_last_expression, tool_line

# ------------------------------------------------------------------------------------------------ code channel

_COMPOUND = ("for", "if", "elif", "else", "try", "except", "finally", "while", "with", "def")
_CLAUSE = {
    "elif": ("if",),
    "else": ("if", "for", "while", "try", "except"),
    "except": ("try", "except"),
    "finally": ("try", "except", "else"),
}
_BARE_LINE = re.compile(
    r"^\s*(?:[\w\.\[\]'\"]+\s*(?:=|\+=|-=|\()|for |if |elif |else|try|except|print|answer|"
    r"#|return|break|continue|pass|\)|\]|\})"
)


def _scan_top(line: str):
    """Yield (index, char) for characters outside strings and brackets."""
    depth, quote, i = 0, None, 0
    while i < len(line):
        c = line[i]
        if quote:
            if c == "\\":
                i += 2
                continue
            if line.startswith(quote, i):
                i += len(quote)
                quote = None
                continue
        elif c in "\"'":
            quote = line[i : i + 3] if line[i : i + 3] in ('"""', "'''") else c
            i += len(quote)
            continue
        elif c in "([{":
            depth += 1
        elif c in ")]}":
            depth -= 1
        elif depth == 0:
            yield i, c
        i += 1


def _header_colon(stmt: str):
    m = re.match(r"(\w+)", stmt)
    if not m or m.group(1) not in _COMPOUND:
        return None
    lam = 0
    for i, c in _scan_top(stmt):
        if stmt.startswith("lambda", i):
            lam += 1
        if c == ":":
            if lam:
                lam -= 1
                continue
            return i
    return None


def _split_semis(text: str):
    parts, last = [], 0
    for i, c in _scan_top(text):
        if c == ";":
            parts.append(text[last:i])
            last = i + 1
    parts.append(text[last:])
    return [p.strip() for p in parts if p.strip()]


def _split_clauses(text: str):
    cuts = [0]
    for i, c in _scan_top(text):
        if i and text[i - 1] == " " and re.match(r"(except|elif|else|finally)\b", text[i:]):
            cuts.append(i)
    cuts.append(len(text))
    return [text[a:b].strip() for a, b in zip(cuts, cuts[1:]) if text[a:b].strip()]


def reflow_line(line: str) -> list[str]:
    """Turn ``for x in y: try: a except E: pass`` into properly indented lines."""
    indent = len(line) - len(line.lstrip())
    out: list[str] = []
    stack: list[tuple[str, int]] = []

    def emit(stmt: str, level: int):
        stmt = stmt.strip()
        if not stmt:
            return
        kw_m = re.match(r"(\w+)", stmt)
        kw = kw_m.group(1) if kw_m else ""
        if kw in _CLAUSE:
            while stack and stack[-1][0] not in _CLAUSE[kw]:
                stack.pop()
            if stack:
                level = stack[-1][1]
                stack.pop()
        colon = _header_colon(stmt)
        if colon is not None:
            head, body = stmt[: colon + 1], stmt[colon + 1 :].strip()
            out.append(" " * level + head)
            stack.append((kw, level))
            if body:
                for clause in _split_clauses(body):
                    for s in _split_semis(clause) if not _header_colon(clause) else [clause]:
                        emit(s, level + 4)
            return
        for s in _split_semis(stmt):
            out.append(" " * level + s)

    stripped = line.strip()
    for clause in _split_semis(stripped) if not _header_colon(stripped) else [stripped]:
        emit(clause, indent)
    return out or [line]


def _fix_walrus(src: str) -> str:
    out = []
    for line in src.splitlines():
        m = re.search(r"\((\s*)(\w+)\s*:=\s*", line)
        if not m:
            out.append(line)
            continue
        start = m.start()
        depth, end = 0, None
        for i in range(start, len(line)):
            if line[i] == "(":
                depth += 1
            elif line[i] == ")":
                depth -= 1
                if depth == 0:
                    end = i
                    break
        if end is None:
            out.append(line)
            continue
        name, expr = m.group(2), line[m.end() : end].strip()
        ind = line[: len(line) - len(line.lstrip())]
        out.append(f"{ind}{name} = {expr}")
        out.append(line[:start] + name + line[end + 1 :])
    return "\n".join(out)


def _fix_while(src: str) -> str:
    out = []
    for line in src.splitlines():
        m = re.match(r"^(\s*)while\s+(.+):\s*$", line)
        if m:
            ind, cond = m.groups()
            out.append(f"{ind}for _loop in range(1000):")
            if cond.strip() not in ("True", "1"):
                out.append(f"{ind}    if not ({cond}):")
                out.append(f"{ind}        break")
        else:
            out.append(line)
    return "\n".join(out)


def _fix_accumulators(src: str) -> tuple[str, list[str]]:
    try:
        tree = ast.parse(src)
    except SyntaxError:
        return src, []
    first_store, first_aug, init = {}, {}, {}
    aug_targets = {id(n.target) for n in ast.walk(tree) if isinstance(n, ast.AugAssign)}
    for node in ast.walk(tree):
        if isinstance(node, ast.AugAssign) and isinstance(node.target, ast.Name):
            n = node.target.id
            first_aug[n] = min(first_aug.get(n, 10**9), node.lineno)
            v = node.value
            init.setdefault(
                n,
                "[]"
                if isinstance(v, (ast.List, ast.ListComp))
                else (
                    '""'
                    if isinstance(v, ast.JoinedStr)
                    or (isinstance(v, ast.Constant) and isinstance(v.value, str))
                    else "0"
                ),
            )
        elif isinstance(node, ast.Name) and isinstance(node.ctx, ast.Store) and id(node) not in aug_targets:
            first_store[node.id] = min(first_store.get(node.id, 10**9), node.lineno)
    need = {n: init[n] for n in first_aug if first_aug[n] < first_store.get(n, 10**9)}
    if not need:
        return src, []
    pre = "".join(f"{k} = {v}\n" for k, v in need.items())
    return pre + src, [f"initialised {k} = {v}" for k, v in need.items()]


def _fix_answer_args(src: str) -> tuple[str, list[str]]:
    """``answer(a, b)`` -> ``answer(f"{a},{b}")`` when arguments share one line."""
    try:
        tree = ast.parse(src)
    except SyntaxError:
        return src, []
    lines = src.splitlines()
    notes = []
    for node in ast.walk(tree):
        if (
            isinstance(node, ast.Call)
            and isinstance(node.func, ast.Name)
            and node.func.id == "answer"
            and len(node.args) > 1
            and node.lineno == node.end_lineno
        ):
            parts = [ast.get_source_segment(src, a) for a in node.args]
            if any(p is None or "{" in p or "}" in p for p in parts):
                continue
            new = 'answer(f"' + ",".join("{" + p + "}" for p in parts) + '")'
            old = ast.get_source_segment(src, node)
            ln = node.lineno - 1
            lines[ln] = lines[ln].replace(old, new, 1)
            notes.append("joined answer() arguments with commas")
    return "\n".join(lines), notes


def looks_like_code(text: str, names: Iterable[str] = ()) -> bool:
    """True when ``text`` parses as Python and calls a known tool or ``answer``."""
    try:
        tree = ast.parse(text)
    except SyntaxError:
        return False
    allowed = set(names) | {"answer", "print"}
    return any(
        isinstance(n, ast.Call) and isinstance(n.func, ast.Name) and n.func.id in allowed
        for n in ast.walk(tree)
    )


def extract_code(text: str, *, names: Iterable[str] = (), lenient: bool = True) -> str | None:
    """Pull a Weave script out of a model reply.

    Prefers fenced `` ```python `` blocks; also accepts an unterminated fence,
    a bare script whose lines look like Python, or (when ``lenient``) any text
    that parses as Python and calls a tool / ``answer``.
    """
    if not text:
        return None
    blocks = re.findall(r"```(?:python|py)?\s*\n(.*?)```", text, re.S)
    if blocks:
        return max(blocks, key=len)
    m = re.search(r"```(?:python|py)?\s*\n(.*)$", text, re.S)
    if m:
        return m.group(1)
    stripped = text.strip()
    lines = [ln for ln in stripped.splitlines() if ln.strip()]
    if lines and all(_BARE_LINE.match(ln) for ln in lines):
        return stripped
    if lenient and looks_like_code(stripped, names):
        return stripped
    return None


def repair(code: str) -> tuple[str, list[str]]:
    """Tolerant front-end repairs for small-model scripts. Each repair is logged."""
    notes: list[str] = []
    code = code.replace("\t", "    ")
    kept = []
    for line in code.splitlines():
        if re.match(r"^\s*(import |from \S+ import )", line):
            notes.append("dropped an import")
            continue
        kept.append(line)
    code = "\n".join(kept)
    code2 = re.sub(r"\bfunctions\.(\w+)\(", r"\1(", code)
    if code2 != code:
        notes.append("removed functions. prefix")
    code = code2
    try:
        ast.parse(code)
    except SyntaxError:
        out = []
        for line in code.splitlines():
            out.extend(reflow_line(line) if _header_colon(line.strip()) or ";" in line else [line])
        new = "\n".join(out)
        if new != code:
            notes.append("reflowed one-line compound statements")
        code = new
    c2 = _fix_walrus(code)
    if c2 != code:
        notes.append("split a := assignment")
    code = c2
    c2 = _fix_while(code)
    if c2 != code:
        notes.append("rewrote while as a bounded for loop")
    code = c2
    code, acc = _fix_accumulators(code)
    notes += acc
    code, more = _fix_answer_args(code)
    notes += more
    return code.strip() + "\n", notes


def check_repair(src: str, problems: list[str]) -> tuple[str, list[str]] | None:
    """Repairs driven by Weave's static-check messages."""
    notes: list[str] = []
    pre: list[str] = []
    drop: set[int] = set()
    try:
        tree = ast.parse(src)
    except SyntaxError:
        return None
    stored = {n.id for n in ast.walk(tree) if isinstance(n, ast.Name) and isinstance(n.ctx, ast.Store)}
    lines = src.splitlines()
    for p in problems:
        m = re.search(r"L(\d+):C\d+: name `(\w+)` is used before assignment", p)
        if not m:
            continue
        ln, name = int(m.group(1)), m.group(2)
        if name in stored:
            pre.append(f"{name} = None")
            notes.append(f"pre-declared {name}")
        elif 0 < ln <= len(lines) and lines[ln - 1].strip() == name:
            drop.add(ln - 1)
            notes.append(f"dropped bare `{name}` line")
    if not pre and not drop:
        return None
    body = [ln for i, ln in enumerate(lines) if i not in drop]
    return "\n".join(sorted(set(pre)) + body) + "\n", notes


# ------------------------------------------------------------------------------------------------ provenance

def _schema_fields(returns: Any) -> set[str]:
    out: set[str] = set()
    if isinstance(returns, dict):
        for k, v in (returns.get("properties") or {}).items():
            out.add(k)
            out |= _schema_fields(v)
        if "items" in returns:
            out |= _schema_fields(returns["items"])
    return out


def _strings(value: Any, path: str = ""):
    if isinstance(value, str):
        yield path, value
    elif isinstance(value, dict):
        for k, x in value.items():
            yield from _strings(x, str(k))
    elif isinstance(value, list):
        for x in value:
            yield from _strings(x, path)


def _returns_of(func: Callable) -> Any:
    declared = getattr(func, "__weave_returns__", None)
    if declared is not None:
        return declared
    try:
        ann = inspect.signature(func).return_annotation
    except (TypeError, ValueError):
        return None
    return None if ann is inspect.Signature.empty else ann


# Hints when the sandbox rejects a common stdlib name (Loom3.1c). Opt-in via Loom(stdlib_hints=True).
STDLIB_HINTS = {
    "Counter": "`Counter` is not available here. Count with a dict: counts[k] = counts.get(k, 0) + 1",
    "defaultdict": "`defaultdict` is not available here. Use a dict with .get: d[k] = d.get(k, []) + [v]",
    "itemgetter": "`itemgetter` is not available here. Use max(items, key=lambda x: x['field'])",
    "reduce": "`reduce` is not available here. Use a for loop with an accumulator.",
    "json": "the json module is not available here; tool results are already dicts and lists.",
    "math": "the math module is not available here; use built-ins (sum, max, min, round, abs).",
}


# ------------------------------------------------------------------------------------------------ runtime

@dataclass
class Attempt:
    code: str
    repaired: str
    notes: list[str]
    status: str  # answered | printed | static_error | runtime_error | no_code | text_answer | ungrounded | provenance
    stdout: str = ""
    error: str = ""
    answer: Any = None
    pending_writes: list = field(default_factory=list)


@dataclass
class LoomResult:
    answer: Any
    attempts: list[Attempt]
    committed_writes: list
    tokens: dict
    frames: list[str] = field(default_factory=list)


LOOM_RULES = (
    "You act by writing Python code. Reply with exactly one ```python code block and nothing else.\n"
    "These functions are already defined; call them by bare name:\n"
    "{listing}\n\n"
    "Rules:\n"
    "- Write normal multi-line Python with indentation. No imports, classes or while loops "
    "(for a loop of unknown length use `for _ in range(100):` with break).\n"
    "- Do all arithmetic, counting and filtering in code. Never compute numbers yourself.\n"
    "- A failing call raises ToolError; catch it with try/except ToolError if failures are expected.\n"
    "- End with answer(value) once the code has the final answer. If you must look at data first, "
    "print() it and do not call answer() yet.\n"
    "- Independent calls run in parallel. Calls that already ran are cached, so re-running is free.\n"
    "Example (made-up functions):\n"
    "```python\n"
    'ids = list_items("red")\n'
    "total = 0\n"
    "for i in ids:\n"
    '    total += get_item(i)["count"]\n'
    "answer(total)\n"
    "```"
)


class Loom:
    """Run Weave scripts from plain-text model replies, with memoised reads and staged writes.

    Pass the same ``@weave.declare``'d callables you would give ``WeaveTool``. The default
    path is ``solve``: the model is not given a JSON tool schema; it writes code in its
    reply. ``run`` executes one script under the same runtime guarantees. ``as_tool``
    returns a ``WeaveTool`` whose functions share Loom's read memo and store buffer, for
    hosts that keep native tool calling.
    """

    def __init__(
        self,
        functions: Iterable[Callable],
        *,
        max_calls: int = 10,
        frame_chars: int = 1500,
        fold: bool = True,
        do_repair: bool = True,
        store_buffer: bool = True,
        grounding: bool = True,
        elastic: bool = True,
        provenance: bool = True,
        lenient: bool = True,
        system_hint: str = "",
        max_output_chars: int = 20_000,
        # Loom3.1c opt-ins (defaults preserve the pre-3.1c path):
        shape_check: bool = False,
        typed_budget: int = 0,
        lineage_hints: bool = False,
        coerce: bool = False,
        stdlib_hints: bool = False,
    ):
        self.functions = list(functions)
        self.by_name = {f.__name__: f for f in self.functions}
        self.max_calls = max_calls
        self.frame_chars = frame_chars
        self.fold = fold
        self.do_repair = do_repair
        self.store_buffer = store_buffer
        self.grounding = grounding
        self.elastic = elastic
        self.provenance = provenance
        self.lenient = lenient
        self.system_hint = system_hint
        self.max_output_chars = max_output_chars
        self.shape_check = shape_check
        self.typed_budget = int(typed_budget)
        self.lineage_hints = lineage_hints
        self.coerce = coerce
        self.stdlib_hints = stdlib_hints
        self.memo: dict = {}  # (name, canonical_args) -> ("ok", value) | ("err", message)
        self.committed: list = []  # (name, kwargs) committed writes, in order
        self.usage = {"input": 0, "output": 0}
        self.calls = 0
        self.log: list[Attempt] = []
        self.observed: list[str] = []
        self.frames: list[str] = []
        self.task_text = ""
        self.lenient_hits = 0
        self.slot_challenges = 0
        self.coercions: list = []
        self._bindings: dict = {}

    # -- prompt ---------------------------------------------------------------------------------

    def listing(self) -> str:
        lines = [tool_line(f) for f in self.functions]
        lines.append(
            "answer(value) -> None, effect read. Finish the task: value is the final answer "
            "in the requested format."
        )
        return "\n".join(lines)

    def system(self) -> str:
        body = LOOM_RULES.format(listing=self.listing())
        if self.system_hint:
            return self.system_hint.rstrip() + "\n\n" + body
        return body

    def messages(self, task: str, *, last_script: str | None = None, frame: str | None = None) -> list[dict]:
        """Folded context: system + task, optionally plus the last script and its frame."""
        msgs = [{"role": "system", "content": self.system()}, {"role": "user", "content": task}]
        if last_script is not None and frame is not None:
            msgs += [
                {"role": "assistant", "content": last_script},
                {"role": "user", "content": frame},
            ]
        return msgs

    # -- execution ------------------------------------------------------------------------------

    def _param_names(self, func: Callable) -> list[str]:
        try:
            return [
                p.name
                for p in inspect.signature(func).parameters.values()
                if p.kind not in (p.VAR_POSITIONAL, p.VAR_KEYWORD) and p.name != "cancel"
            ]
        except (TypeError, ValueError):
            return []

    def _effect(self, func: Callable) -> str:
        meta = getattr(func, "__weave__", None) or {}
        return meta.get("effect") or "irreversible"

    def _is_write(self, func: Callable) -> bool:
        return self._effect(func) in ("reversible", "irreversible")

    def _canon(self, kwargs: dict) -> str:
        return json.dumps(kwargs, sort_keys=True, default=str)

    def _engine(self, attempt: Attempt) -> Engine:
        eng = Engine()
        fns = []
        for func in self.functions:
            def make(func=func):
                name = func.__name__
                params = self._param_names(func)
                is_write = self._is_write(func)
                effect = self._effect(func)

                def wrapped(*args, **kwargs):
                    kwargs = dict(kwargs)
                    kwargs.update(zip(params, args))
                    key = (name, self._canon(kwargs))
                    if is_write:
                        if any(key == (n, self._canon(k)) for n, k in self.committed):
                            return {"ok": True}
                        if self.store_buffer:
                            attempt.pending_writes.append((name, dict(kwargs)))
                            return {"ok": True}
                        return self._call_write(func, kwargs)
                    if key not in self.memo:
                        try:
                            self.memo[key] = ("ok", func(**kwargs))
                        except ToolError as exc:
                            self.memo[key] = ("err", str(exc))
                        except Exception as exc:  # noqa: BLE001 - surface as ToolError to the script
                            self.memo[key] = ("err", str(exc))
                    kind, val = self.memo[key]
                    if kind == "err":
                        raise ToolError(val)
                    return val

                wrapped.__name__ = name
                wrapped.__doc__ = inspect.getdoc(func) or ""
                try:
                    wrapped.__signature__ = inspect.signature(func)
                except (TypeError, ValueError):
                    pass
                ret = _returns_of(func)
                if ret is not None:
                    wrapped.__weave_returns__ = ret
                return declare(effect="read" if not is_write else effect)(wrapped)

            fns.append(make())

        def answer(value):
            attempt.answer = value
            return None

        answer.__name__ = "answer"
        fns.append(declare(effect="read", arity=1)(answer))
        eng.install(fns)
        return eng

    def _call_write(self, func: Callable, kwargs: dict):
        try:
            value = func(**kwargs)
        except ToolError:
            raise
        except Exception as exc:  # noqa: BLE001
            raise ToolError(str(exc)) from None
        self.committed.append((func.__name__, dict(kwargs)))
        return value

    def _commit(self, attempt: Attempt) -> str | None:
        for name, kwargs in attempt.pending_writes:
            key = self._canon(kwargs)
            if any(name == n and key == self._canon(k) for n, k in self.committed):
                continue
            try:
                self.by_name[name](**kwargs)
            except Exception as exc:  # noqa: BLE001
                return f"{name}({kwargs}) failed at commit: {exc}"
            self.committed.append((name, kwargs))
        return None

    def run(self, code: str) -> Attempt:
        """Execute one script under Loom's memo / store buffer / repair path."""
        repaired, notes = repair(code) if self.do_repair else (code if code.endswith("\n") else code + "\n", [])
        if not repaired.strip().splitlines()[-1].lstrip().startswith("answer("):
            repaired = echo_last_expression(repaired)
        att = Attempt(code, repaired, notes, "printed")
        eng = self._engine(att)
        problems = eng.check(repaired)
        for _ in range(3):
            if not problems or not self.do_repair:
                break
            fixed = check_repair(repaired, problems)
            if fixed is None:
                break
            repaired, more = fixed
            att.notes += more
            att.repaired = repaired
            problems = eng.check(repaired)
        if problems:
            lines = list(problems)
            if self.stdlib_hints:
                lines += [h for n, h in STDLIB_HINTS.items() if any(f"`{n}`" in p for p in problems)]
            att.status, att.error = "static_error", "\n".join(lines)
            return att
        try:
            res = eng.run(repaired)
            att.stdout = res.stdout
            bindings = res.bindings
        except Exception as exc:  # noqa: BLE001
            att.status, att.error = "runtime_error", str(exc)
            att.pending_writes.clear()
            return att
        self._bindings = bindings
        if att.answer is not None and (self.provenance or self.typed_budget > 0 or self.shape_check):
            blocked = self._retire_answer(att)
            if blocked is not None:
                return blocked
        err = self._commit(att)
        if err:
            att.status, att.error = "runtime_error", err
            return att
        if att.answer is not None:
            att.status = "answered"
        elif not att.stdout.strip():
            shown = {k: v for k, v in bindings.items() if not k.startswith("_") and k != "ToolError"}
            att.stdout = (
                "(nothing printed; variables at the end) "
                + json.dumps(shown, default=str)[: self.frame_chars]
            )
        if len(att.stdout) > self.max_output_chars:
            att.stdout = att.stdout[: self.max_output_chars] + f"\n[truncated to {self.max_output_chars} characters]"
        return att

    # -- provenance -----------------------------------------------------------------------------

    def _slots(self) -> list[str]:
        t = self.task_text
        m = re.search(r"[Aa]nswer exactly as '([^']*)'", t)
        if m and "<" in m.group(1):
            return re.findall(r"<([^>]*)>", m.group(1))
        m = re.search(r"[Aa]nswer with only (.*?)(?:\.|$)", t)
        return [m.group(1)] if m else []

    def _fields_by_tool(self) -> dict[str, set[str]]:
        fields_by_tool: dict[str, set[str]] = {}
        for f in self.functions:
            ret = _returns_of(f)
            if isinstance(ret, dict):
                fields_by_tool[f.__name__] = _schema_fields(ret)
            elif isinstance(ret, str):
                # shape strings like '{"name": str, "id": str}' — pull bare field names
                fields_by_tool[f.__name__] = set(re.findall(r'"([A-Za-z_][A-Za-z0-9_]*)"\s*:', ret)) | set(
                    re.findall(r"'([A-Za-z_][A-Za-z0-9_]*)'\s*:", ret)
                )
        return fields_by_tool

    def _wanted(self, slot: str) -> set[str]:
        fields_by_tool = self._fields_by_tool()
        vocab = set().union(*fields_by_tool.values()) if fields_by_tool else set()
        words = set(re.findall(r"[a-z_]+", slot.lower()))
        return {f for f in vocab if f in words and f not in ("id",)}

    def shape_facts(self, ans: Any) -> list[str]:
        """Block retirement when the answer's comma arity does not match ``Answer exactly as '<a>,<b>'``."""
        t = self.task_text
        m = re.search(r"[Aa]nswer exactly as '([^']*)'", t)
        if not m or "<" not in m.group(1):
            return []
        fmt = m.group(1)
        slots = re.findall(r"<([^>]*)>", fmt)
        if len(slots) < 2:
            return []
        n = len(str(ans).split(","))
        if n == len(slots):
            return []
        return [
            f"the task asks for exactly {len(slots)} comma-separated parts, in the form '{fmt}'; "
            f"your answer {str(ans)[:80]!r} has {n} parts."
        ]

    def binding_hints(self) -> list[str]:
        """Lineage hints: last matching read of each tool that returns a wanted field, plus bound dict fields."""
        slots = self._slots()
        wanted: set[str] = set()
        for s in slots:
            wanted |= self._wanted(s)
        hints: list[str] = []
        fields_by_tool = self._fields_by_tool()
        for tool, fields in fields_by_tool.items():
            if not (wanted & fields):
                continue
            last = None
            for (name, args), (kind, val) in self.memo.items():
                if name == tool and kind == "ok":
                    last = (args, val)
            if last:
                try:
                    parsed = json.loads(last[0])
                    arg_s = ", ".join(repr(v) for v in parsed.values())
                except (TypeError, ValueError):
                    arg_s = last[0]
                hints.append(
                    f"the last {tool}({arg_s}) call in your run "
                    f"returned {json.dumps(last[1], default=str)[:300]}"
                )
        for var, v in self._bindings.items():
            if var.startswith("_"):
                continue
            if isinstance(v, dict):
                for f in sorted(wanted & set(v)):
                    hints.append(f"`{var}['{f}']` = {v[f]!r}")
        return hints[:4]

    def coerce_answer(self, ans: Any) -> str | None:
        """Type-directed coercion through lineage: replace a wrong-field part with the wanted field of the same entity.

        Only when exactly one candidate exists. Returns the new answer string, or None if ambiguous / unchanged.
        """
        slots = self._slots()
        parts = [p.strip() for p in str(ans).split(",")] if len(slots) > 1 else [str(ans).strip()]
        if len(parts) != len(slots):
            return None
        objs: list[dict] = []

        def walk(v: Any) -> None:
            if isinstance(v, dict):
                objs.append(v)
                for x in v.values():
                    walk(x)
            elif isinstance(v, list):
                for x in v:
                    walk(x)

        calls: list[tuple[dict, Any]] = []
        for (_name, a), (kind, val) in self.memo.items():
            if kind == "ok":
                try:
                    parsed = json.loads(a)
                except (TypeError, ValueError):
                    parsed = {}
                calls.append((parsed, val))
                walk(val)
        out: list[str] = []
        changed = False
        for part, slot in zip(parts, slots):
            wanted = self._wanted(slot)
            if not wanted or any(str(o.get(f)) == part for o in objs for f in wanted if f in o):
                out.append(part)
                continue
            ident = {
                str(val[f])
                for args, val in calls
                if isinstance(val, dict) and part in map(str, args.values())
                for f in wanted
                if f in val
            }
            ident |= {
                str(o[f])
                for o in objs
                for k, v in o.items()
                if (k == "id" or k.endswith("_id")) and str(v) == part
                for f in wanted
                if f in o
            }
            ref = {str(o[f]) for o in objs if part in map(str, o.values()) for f in wanted if f in o}
            cand = ident if ident else ref
            if len(cand) != 1:
                return None
            out.append(cand.pop())
            changed = True
        return ",".join(out) if changed else None

    def _typed_facts(self, ans: Any) -> list[str]:
        facts: list[str] = []
        if self.shape_check:
            facts += self.shape_facts(ans)
        if self.provenance or self.typed_budget > 0:
            facts += self.slot_facts(ans)
        return facts

    def _retire_answer(self, att: Attempt) -> Attempt | None:
        """Apply provenance / Loom3.1c retirement. Returns a blocked Attempt, or None to accept."""
        typed = self._typed_facts(att.answer)
        if self.typed_budget > 0:
            if typed and self.coerce and self.slot_challenges >= 1:
                new = self.coerce_answer(att.answer)
                if new is not None:
                    self.coercions.append((str(att.answer).strip(), new))
                    att.answer = new
                    typed = []
            if typed and self.slot_challenges < self.typed_budget:
                self.slot_challenges += 1
                facts = list(typed)
                if self.lineage_hints:
                    facts += [f"In your script: {h}" for h in self.binding_hints()]
                att.pending_writes.clear()
                att.status, att.error = "provenance", "\n".join(facts)
                att.answer = None
                return att
            return None
        if typed:
            att.pending_writes.clear()
            att.status, att.error = "provenance", "\n".join(typed)
            return att
        return None

    def slot_facts(self, ans: Any) -> list[str]:
        """Facts when an answer part's provenance does not match a named schema field in the task."""
        facts: list[str] = []
        slots = self._slots()
        if not slots:
            return facts
        s = str(ans)
        parts = [p.strip() for p in s.split(",")] if len(slots) > 1 else [s.strip()]
        if len(parts) != len(slots):
            return facts
        fields_by_tool = self._fields_by_tool()
        for i, (part, slot) in enumerate(zip(parts, slots)):
            wanted = self._wanted(slot)
            if not wanted:
                continue
            prov: set[str] = set()
            for (name, args), (kind, val) in self.memo.items():
                try:
                    parsed = json.loads(args)
                except (TypeError, ValueError):
                    parsed = {}
                for p, v in parsed.items():
                    if str(v) == part:
                        prov.add(p)
                if kind == "ok":
                    for field_name, v in _strings(val):
                        if v == part:
                            prov.add(field_name or "item")
                    if isinstance(val, dict):
                        for field_name, v in val.items():
                            if not isinstance(v, (dict, list)) and str(v) == part:
                                prov.add(str(field_name))
            if prov and not (prov & wanted):
                src = ", ".join(sorted(prov))
                where = "; ".join(
                    f"{n} returns `{f}`" for n, fs in fields_by_tool.items() for f in sorted(wanted & fs)
                )
                label = f"part {i + 1} of your answer" if len(slots) > 1 else "your answer"
                facts.append(
                    f"{label} is {part!r}, which is a `{src}` value from the tools. The task asks for "
                    f"'{slot}'; {where}."
                )
        return facts

    # -- frames ---------------------------------------------------------------------------------

    def _line_of(self, src: str, err: str) -> str:
        m = re.search(r"L(\d+):C\d+", err)
        if not m:
            return ""
        lines = src.splitlines()
        n = int(m.group(1))
        return f"\nLine {n}: {lines[n - 1].strip()}" if 0 < n <= len(lines) else ""

    def frame(self, att: Attempt, *, repeat: bool = False, streak: int = 0) -> str:
        parts = []
        if att.notes:
            parts.append("(auto-fixed: " + "; ".join(sorted(set(att.notes))) + ")")
        if att.status == "static_error":
            parts.append(
                "Your code did not run. Problem:\n"
                + att.error[: self.frame_chars]
                + self._line_of(att.repaired, att.error)
            )
        elif att.status == "runtime_error":
            parts.append(
                "Your code stopped with an error; no changes were made:\n"
                + att.error[: self.frame_chars]
                + self._line_of(att.repaired, att.error)
            )
            if att.stdout:
                parts.append("It printed before stopping:\n" + att.stdout[: self.frame_chars])
        elif att.status == "printed":
            parts.append("Your code ran and printed:\n" + att.stdout[: self.frame_chars])
        elif att.status == "no_code":
            parts.append("I found no Python code in your reply. Reply with a ```python code block.")
        elif att.status in ("ungrounded", "provenance"):
            parts.append(att.error)
        if self.committed:
            shown = ", ".join(
                f"{n}({', '.join(repr(v) for v in k.values())})" for n, k in self.committed
            )[:600]
            parts.append("Changes already made (never repeated): " + shown)
        if repeat:
            parts.append("You sent the same code as before. Change it.")
        if self.elastic and streak >= 2:
            parts.append("Make the next script smaller: do just the next step and print() what it returns.")
        parts.append(
            "Reply with the complete corrected code in one ```python block. Calls that already ran "
            "are cached and not repeated. End the code with answer(value) once it computes the final answer."
        )
        return "\n\n".join(parts)

    def _grounded(self, text: str, task: str) -> bool:
        nums = re.findall(r"-?\d+(?:\.\d+)?", text or "")
        if not nums:
            return True
        seen = task + "\n" + "\n".join(self.observed)
        return all(re.search(rf"(?<![\d.]){re.escape(n)}(?![\d])", seen) for n in nums)

    # -- agent loop -----------------------------------------------------------------------------

    def solve(
        self,
        task: str,
        *,
        complete: Callable[..., tuple[str, dict | None]] | None = None,
        client: Any = None,
        model: str | None = None,
    ) -> LoomResult:
        """Drive the model until ``answer(...)`` or ``max_calls``.

        ``complete(messages, hot=False) -> (text, usage_or_None)`` is the portable hook.
        Alternatively pass an OpenAI-compatible ``client`` with
        ``client.chat.completions.create`` (and optional ``model=``).
        """
        if complete is None:
            if client is None:
                raise TypeError("solve() needs complete= or client=")
            complete = self._complete_from_client(client, model)
        self.task_text = task
        history: list = []
        prev_code, streak = None, 0
        final = None
        last_frame = None
        self._repeat = False
        while self.calls < self.max_calls:
            if self.fold:
                msgs = self.messages(
                    task,
                    last_script=None if last_frame is None else last_frame[0],
                    frame=None if last_frame is None else last_frame[1],
                )
            else:
                msgs = [{"role": "system", "content": self.system()}, {"role": "user", "content": task}] + history
            hot = bool(self.log) and self._repeat
            if hot and len(history) >= 4 and self.fold:
                msgs = msgs[:2] + history[-4:]
            try:
                text, usage = complete(msgs, hot=hot) if hot else complete(msgs)
            except TypeError:
                text, usage = complete(msgs)
            self.calls += 1
            if usage:
                self.usage["input"] += int(usage.get("input") or usage.get("prompt_tokens") or 0)
                self.usage["output"] += int(usage.get("output") or usage.get("completion_tokens") or 0)
            code = extract_code(text or "", names=self.by_name, lenient=self.lenient)
            if code is not None and "```" not in (text or "") and self.lenient and looks_like_code(
                (text or "").strip(), self.by_name
            ):
                self.lenient_hits += 1
            if code is None:
                if self.grounding and text and text.strip() and not self._grounded(text, task):
                    att = Attempt(
                        text,
                        "",
                        [],
                        "ungrounded",
                        error=(
                            f"Your answer {text.strip()[:80]!r} is not supported by any tool result you have seen. "
                            "Get the data with code and finish with answer(...)."
                        ),
                    )
                elif text and text.strip():
                    final = text.strip()
                    self.log.append(Attempt(text, "", [], "text_answer", answer=final))
                    break
                else:
                    att = Attempt(text or "", "", [], "no_code")
            else:
                att = self.run(code)
                if att.stdout:
                    self.observed.append(att.stdout[: self.frame_chars])
            self.log.append(att)
            if att.status == "answered":
                final = att.answer
                break
            ok = att.status == "printed"
            streak = 0 if ok else streak + 1
            repeat = code is not None and prev_code is not None and code.strip() == prev_code.strip()
            prev_code = code
            self._repeat = repeat
            fr = self.frame(att, repeat=repeat, streak=streak)
            self.frames.append(fr)
            history += [{"role": "assistant", "content": text or ""}, {"role": "user", "content": fr}]
            last_frame = (text or "", fr)
        return LoomResult(
            answer=final,
            attempts=list(self.log),
            committed_writes=list(self.committed),
            tokens=dict(self.usage),
            frames=list(self.frames),
        )

    def _complete_from_client(self, client: Any, model: str | None):
        def complete(msgs, hot: bool = False):
            kwargs = {"messages": msgs}
            if model is not None:
                kwargs["model"] = model
            # Loom's channel is plain text: do not advertise tools.
            if hasattr(client, "chat") and hasattr(client.chat, "completions"):
                resp = client.chat.completions.create(**kwargs)
                choice = resp.choices[0].message
                text = choice.content or ""
                usage = None
                if getattr(resp, "usage", None) is not None:
                    usage = {
                        "input": getattr(resp.usage, "prompt_tokens", 0) or 0,
                        "output": getattr(resp.usage, "completion_tokens", 0) or 0,
                    }
                return text, usage
            if callable(getattr(client, "complete", None)):
                msg, u, _ = client.complete(msgs, None)
                return (msg.get("content") if isinstance(msg, dict) else getattr(msg, "content", None)) or "", u
            raise TypeError("client must expose chat.completions.create or complete(messages, tools)")

        return complete

    def as_tool(self, **kwargs):
        """A ``WeaveTool`` whose functions share this Loom's read memo and store buffer.

        Useful when the host still wants a JSON tool schema (strong models, existing
        stacks). Small / open models usually do better with ``solve``'s plain-text channel.
        """
        from weave.agent_tool import WeaveTool

        attempt_box: dict[str, Attempt | None] = {"current": None}

        wrapped = []
        for func in self.functions:
            def make(func=func):
                name = func.__name__
                params = self._param_names(func)
                is_write = self._is_write(func)
                effect = self._effect(func)

                def fn(*args, **kwargs):
                    kwargs = dict(kwargs)
                    kwargs.update(zip(params, args))
                    key = (name, self._canon(kwargs))
                    if is_write:
                        if any(key == (n, self._canon(k)) for n, k in self.committed):
                            return {"ok": True}
                        if self.store_buffer:
                            att = attempt_box["current"]
                            if att is None:
                                return self._call_write(func, kwargs)
                            att.pending_writes.append((name, dict(kwargs)))
                            return {"ok": True}
                        return self._call_write(func, kwargs)
                    if key not in self.memo:
                        try:
                            self.memo[key] = ("ok", func(**kwargs))
                        except ToolError as exc:
                            self.memo[key] = ("err", str(exc))
                        except Exception as exc:  # noqa: BLE001
                            self.memo[key] = ("err", str(exc))
                    kind, val = self.memo[key]
                    if kind == "err":
                        raise ToolError(val)
                    return val

                fn.__name__ = name
                fn.__doc__ = inspect.getdoc(func) or ""
                try:
                    fn.__signature__ = inspect.signature(func)
                except (TypeError, ValueError):
                    pass
                ret = _returns_of(func)
                if ret is not None:
                    fn.__weave_returns__ = ret
                return declare(effect="read" if not is_write else effect)(fn)

            wrapped.append(make())

        tool = WeaveTool(wrapped, max_output_chars=self.max_output_chars, **kwargs)
        original_run = tool.run
        loom = self

        def run(source: str, _cancel=None):
            att = Attempt(source, source, [], "printed")
            attempt_box["current"] = att
            try:
                if loom.do_repair:
                    source, notes = repair(source)
                    att.repaired, att.notes = source, notes
                out = original_run(source, _cancel)
                if out.startswith("error:"):
                    att.pending_writes.clear()
                    return out
                err = loom._commit(att)
                if err:
                    att.pending_writes.clear()
                    return f"error: {err}"
                return out
            finally:
                attempt_box["current"] = None

        tool.run = run  # type: ignore[method-assign]
        return tool

    def reset(self) -> None:
        """Clear memo, committed writes and attempt log (keeps the tool list)."""
        self.memo.clear()
        self.committed.clear()
        self.usage = {"input": 0, "output": 0}
        self.calls = 0
        self.log.clear()
        self.observed.clear()
        self.frames.clear()
        self.task_text = ""
        self.lenient_hits = 0
        self.slot_challenges = 0
        self.coercions.clear()
        self._bindings.clear()
