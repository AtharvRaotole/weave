# Register one function with an agent SDK

Start with a preview. You can see the proposed calls in your existing agent
before giving it access to the functions. The bridge is experimental and
available in a [wheel built from this checkout](../CONTRIBUTING.md#building-and-testing).
The published 1.3.0 package predates it.

```python
import json
from weave.bridge import batch

def price(sku: str) -> int:
    """Return a public price in dollars."""
    return {"book": 12, "lamp": 23}[sku]

catalog = batch(reads=[price], preview=True)
script = 'price("book") + price("lamp")'
preview = json.loads(catalog(script))
assert preview["executed"] is False
print(preview["plan"])
```

The host chooses between preview and execution at registration. The agent
can supply only a string named `source`. The preview tool, `plan_weave`,
never invokes a lookup. The returned plan can contain private literals and
tool names. Keep the plan in an authorized context.

## Add the tool to your existing agent

| Python host | Registration |
| --- | --- |
| LangChain or LangGraph | Import `tool` from `langchain_core.tools` and add `tool(catalog)` to your tools |
| OpenAI Agents SDK | Import `function_tool` from `agents` and use `tools=[function_tool(catalog)]` |
| Pydantic AI | Register `agent.tool_plain(catalog)` once |
| Google ADK | Pass `tools=[catalog]` to the agent |
| MCP Python SDK | Register `mcp.tool()(catalog)` on your server before startup |

The [SDK tests](../tests/python/test_bridge_sdks.py) check the generated
schema, preview, one local read and a refused write in each framework. Test
your version with `python -m pytest -q -rs tests/python/test_bridge_sdks.py`.
Missing SDKs are skipped. Weave imports no SDK to build the function.

To run the lookups, replace the preview at registration.

```python
catalog = batch(reads=[price])
assert catalog(script) == "35\n"
```

This function is named `run_weave`. Check for duplicate names and update
the host's allowlist deliberately. Try the [local example](../examples/add_one_tool.py)
with `python examples/add_one_tool.py`. To remove the bridge, restore the
original tool list.

## Keep existing approvals and cancellation

For functions with existing Weave declarations or a write policy, adapt
the configured `WeaveTool` directly.

```python
from weave.bridge import as_function

registered = as_function(configured_weave_tool, offload=True)
```

The sync function uses `run`. With `offload=True` the async function awaits
`run_async` so task cancellation reaches the script session. In-process
callbacks can still finish after cancellation. A framework may retry a call.
Keep your retry and authorization policies in the host. For an existing tool
you can also select `preview=True` to expose only the static plan.

## Before connecting a real agent

- Only put trusted, synchronous, parallel-safe reads with explicit parameters
  into `reads`. This declares their effect. The bridge cannot detect writes
  inside an ordinary function. Use JSON-compatible inputs and results.
- The SDK sees one outer tool. Individual lookups do not pass through their
  former SDK middleware. Enforce authorization and validation inside each
  callback. Keep caller-specific data out of the schema and use a separate
  catalog per caller. Serialize access to stateful tools per conversation.
- Keep remote tools or SDK-managed callbacks in their original host if
  they rely on injected arguments or per-call checks. You can still
  [compare recordings and save regression tests](regressions.md) offline.
