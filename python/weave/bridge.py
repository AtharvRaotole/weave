"""Register a Weave catalog as one typed function, with no framework imports."""

import asyncio
import functools
import inspect
import json
import keyword
from collections.abc import Mapping
from typing import Callable, Iterable

from . import WeaveTool, declare

__all__ = ["as_function", "batch"]


def as_function(tool: WeaveTool, *, preview: bool = False, offload: bool = False) -> Callable:
    """Expose an existing WeaveTool with its approvals and cancellation behavior.

    Only the host can select preview. It plans the script without invoking tools.
    Set offload=True to register an async function on an asyncio host.
    """
    if not isinstance(tool, WeaveTool):
        raise TypeError("expected a WeaveTool")
    if type(preview) is not bool or type(offload) is not bool:
        raise TypeError("preview and offload must be booleans")
    name = "plan_weave" if preview else tool.name
    if not isinstance(name, str) or not name.isidentifier() or keyword.iskeyword(name):
        raise ValueError("use a valid Python function name for the tool")

    def validate(source):
        if type(source) is not str or not source.strip():
            raise ValueError("provide a nonempty Weave script")

    def invoke(source: str) -> str:
        validate(source)
        if preview:
            return json.dumps({"executed": False, "plan": tool.plan(source)}, allow_nan=False)
        return tool.run(source)

    async def invoke_async(source: str) -> str:
        if preview:
            return await asyncio.to_thread(invoke, source)
        validate(source)
        return await tool.run_async(source)

    fn = invoke_async if offload else invoke
    fn.__name__ = fn.__qualname__ = name
    fn.__doc__ = tool.description
    if preview:
        fn.__doc__ = ("Only preview the script. No tools will run. "
                      "The following describes the execution tool.\n\n" + fn.__doc__)
    return fn


def _read_copy(fn):
    if not (inspect.isfunction(fn) or inspect.ismethod(fn)):
        raise TypeError("reads must contain Python functions or bound methods, not SDK tools")
    name = fn.__name__
    if not name.isidentifier() or keyword.iskeyword(name):
        raise ValueError("use a named Python function for each read")

    def check_layer(target):
        if (inspect.iscoroutinefunction(target) or inspect.isgeneratorfunction(target)
                or inspect.isasyncgenfunction(target)):
            raise TypeError("batch needs synchronous, non-streaming reads")
        metadata = getattr(target, "__weave__", None)
        if metadata is not None:
            raise ValueError("use as_function on a WeaveTool for already declared tools")
        return False  # Continue unwrapping until the original function.

    # Include intermediate decorators that may carry an effect declaration.
    original = inspect.unwrap(fn, stop=check_layer)
    check_layer(original)
    signature = inspect.signature(fn)
    if any(p.kind in (p.VAR_POSITIONAL, p.VAR_KEYWORD)
           for p in signature.parameters.values()):
        raise TypeError("give each read an explicit parameter list")

    # Never attach Weave metadata to a function the host is already using.
    @functools.wraps(fn, updated=())
    def forward(*args, **kwargs):
        return fn(*args, **kwargs)

    forward.__signature__ = signature
    return forward


def _refuse_write(plan):
    # WeaveTool asks for approval only if the plan may write.
    return "This bridge accepts only explicitly registered reads."


def batch(*, reads: Iterable[Callable], preview: bool = False, offload: bool = False) -> Callable:
    """Group trusted, synchronous, parallel-safe Python reads into one tool.

    This is an explicit effect declaration. The host must authorize access
    inside the functions and must not include any functions that write.
    """
    if isinstance(reads, (str, bytes, Mapping, set, frozenset)):
        raise TypeError("pass an ordered collection of read functions")
    copies = [_read_copy(fn) for fn in reads]
    if not copies:
        raise ValueError("register at least one read")
    if len({fn.__name__ for fn in copies}) != len(copies):
        raise ValueError("each read needs a unique name")
    registered = [declare(effect="read")(fn) for fn in copies]
    return as_function(WeaveTool(registered, approve=_refuse_write),
                       preview=preview, offload=offload)
