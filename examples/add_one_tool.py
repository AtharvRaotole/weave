"""A small catalog, with no agent SDK, model, credentials, or network calls."""

import json

from weave.bridge import batch
from weave.callcheck import assert_same_writes


def price(sku: str) -> int:
    """Return the listed price of a product, in dollars."""
    return {"book": 12, "lamp": 23}[sku]


def main():
    # This is the only new tool to register in your agent's tool list.
    tool = batch(reads=[price])
    preview = batch(reads=[price], preview=True)
    source = 'print(price("book") + price("lamp"))'
    assert json.loads(preview(source))["executed"] is False
    print("Registered tool", tool.__name__)
    print("Combined price", tool(source))

    # This check works with existing native call records as well.
    old = [{"type": "tool_call", "name": "notify", "args": {"to": "owner"}}]
    new = [{"type": "tool_use", "name": "notify", "input": {"to": "team"}}]
    try:
        assert_same_writes(old, new)
    except AssertionError as error:
        print("Review needed", error)
    else:
        raise RuntimeError("recipient change went undetected")


if __name__ == "__main__":
    main()
