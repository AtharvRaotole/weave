"""Registration uses only local functions and the standard Weave runtime."""

import asyncio
import functools
import inspect
import json

import pytest

import weave
from weave.bridge import as_function, batch


@pytest.mark.parametrize("offload", [False, True])
def test_preview_is_fixed_at_registration(offload):
    calls = []

    def lookup(key: str):
        """Find one item."""
        calls.append(key)
        return key

    fn = batch(reads=[lookup], preview=True, offload=offload)
    assert inspect.iscoroutinefunction(fn) == offload
    assert fn.__name__ == "plan_weave" and "lookup" in fn.__doc__
    sig = inspect.signature(fn)
    assert list(sig.parameters) == ["source"]
    assert sig.parameters["source"].annotation is str and sig.return_annotation is str
    code = 'lookup("Café")'
    result = asyncio.run(fn(code)) if offload else fn(code)
    body = json.loads(result)
    assert body["executed"] is False and body["plan"]["calls"][0]["tool"] == "lookup"
    with pytest.raises(TypeError):
        fn(code, preview=False)
    assert not calls


def test_async_execution_uses_cancellable_session_once():
    tool = weave.WeaveTool([], name="catalog")
    calls = []

    async def cancelled(source):
        calls.append(source)
        raise asyncio.CancelledError

    tool.run_async = cancelled
    fn = as_function(tool, offload=True)
    assert fn.__name__ == "catalog"
    with pytest.raises(asyncio.CancelledError):
        asyncio.run(fn("print(2)"))
    assert calls == ["print(2)"]


def test_invalid_inputs_fail_before_dispatch():
    tool = weave.WeaveTool([])
    for flags in ({"preview": "false"}, {"offload": 1}):
        with pytest.raises(TypeError):
            as_function(tool, **flags)
    for source in ("  ", None, b"print(1)"):
        with pytest.raises(ValueError):
            as_function(tool)(source)
    with pytest.raises(TypeError):
        as_function(object())


def test_wrapping_declared_writes_does_not_reclassify_them():
    def wrap(fn):
        @functools.wraps(fn, updated=())
        def wrapper(key):
            return fn(key)
        return wrapper

    def notify(key):
        return key

    declared = weave.declare(effect="irreversible")(wrap(notify))
    with pytest.raises(ValueError, match="already declared"):
        batch(reads=[wrap(declared)])


def test_branch_wheel_plan_and_dispatch_preserve_original_function():
    visits = []

    def cost(sku: str) -> int:
        """Find the price for one product."""
        visits.append(sku)
        return 17

    before = vars(cost).copy()
    plan = batch(reads=[cost], preview=True)
    run = batch(reads=[cost])
    assert vars(cost) == before and "cost" in run.__doc__
    code = 'print(cost("item-4"))'
    assert json.loads(plan(code))["executed"] is False
    assert not visits
    assert run(code).strip() == "17"
    assert visits == ["item-4"] and vars(cost) == before


@pytest.mark.parametrize("offload", [False, True])
def test_existing_weave_tool_keeps_its_approval_hook(offload):
    attempts = []
    decisions = []

    @weave.declare(effect="irreversible", arity=1)
    def notify(target: str) -> str:
        """Record an attempted notification in a local list."""
        attempts.append(target)
        return "queued"

    def deny(plan):
        decisions.append(plan)
        return "human approval required"

    fn = as_function(weave.WeaveTool([notify], approve=deny), offload=offload)
    code = 'print(notify("owner"))'
    result = asyncio.run(fn(code)) if offload else fn(code)
    assert "human approval required" in result
    assert len(decisions) == 1 and not attempts
    with pytest.raises(ValueError):
        batch(reads=[notify])


def test_bound_read_keeps_keywords_and_defaults_in_async_host():
    class Catalog:
        def price(self, sku: str, quantity: int = 1) -> int:
            return {"book": 12}[sku] * quantity

    fn = batch(reads=[Catalog().price], offload=True)
    code = 'price("book") + price(sku="book", quantity=2)'
    assert asyncio.run(fn(code)) == "36\n"


def test_invalid_registration_cannot_modify_originals():
    def read(key: str) -> str:
        return key

    async def async_read(key):
        return key

    def stream(key):
        yield key

    def unknown(*args):
        return args

    for invalid in ([], [read, read], {"tool": read}, [async_read], [unknown],
                    [lambda item: item], [stream], [object()]):
        with pytest.raises((TypeError, ValueError)):
            batch(reads=invalid)
    assert not hasattr(read, "__weave__")
