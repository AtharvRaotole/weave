"""Offline registration, preview, read and refusal through optional SDKs."""

import asyncio
import json

import pytest

import weave
from weave.bridge import as_function, batch


def exercise(invoke):
    """Run the same decision through each framework with local callbacks."""
    calls = []

    def price(sku: str) -> int:
        """Look up a public product price."""
        calls.append(sku)
        return 17

    @weave.declare(effect="irreversible", arity=1)
    def notify(to: str):
        """Simulate a notification."""
        calls.append(to)

    read = {"source": 'print(price("book"))'}
    plan = invoke(batch(reads=[price], preview=True), read)
    assert json.loads(plan)["executed"] is False and calls == []
    assert invoke(batch(reads=[price]), read).strip() == "17"
    assert calls == ["book"]
    guarded = weave.WeaveTool([notify], approve=lambda plan: "review required")
    assert "review required" in invoke(as_function(guarded), {"source": 'notify("team")'})
    assert calls == ["book"]


def schema(fn, name, properties):
    assert name == fn.__name__
    assert set(properties) == {"source"}


def test_langchain():
    tools = pytest.importorskip("langchain_core.tools")

    def invoke(fn, args):
        wrapped = tools.tool(fn)
        schema(fn, wrapped.name, wrapped.args)
        return wrapped.invoke(args)

    exercise(invoke)


def test_agents_sdk():
    agents = pytest.importorskip("agents")
    from agents.tool_context import ToolContext

    def invoke(fn, args):
        wrapped = agents.function_tool(fn)
        schema(fn, wrapped.name, wrapped.params_json_schema["properties"])
        ctx = ToolContext(context=None, tool_name=wrapped.name, tool_call_id="offline",
                          tool_arguments=json.dumps(args))
        return asyncio.run(wrapped.on_invoke_tool(ctx, json.dumps(args)))

    exercise(invoke)


def test_pydantic_ai():
    ai = pytest.importorskip("pydantic_ai")

    def invoke(fn, args):
        wrapped = ai.Tool(fn, takes_ctx=False)
        spec = wrapped.function_schema
        schema(fn, wrapped.name, spec.json_schema["properties"])
        return asyncio.run(spec.call(spec.validator.validate_python(args), None))

    exercise(invoke)


def test_adk():
    adk = pytest.importorskip("google.adk.agents.llm_agent")
    tools = pytest.importorskip("google.adk.tools")

    def invoke(fn, args):
        agent = adk.Agent(name="weave_example", tools=[fn])
        wrapped = tools.FunctionTool(func=agent.tools[0])
        declaration = wrapped._get_declaration()
        params = declaration.parameters_json_schema
        fields = params["properties"] if params else declaration.parameters.properties
        schema(fn, declaration.name, fields)
        return asyncio.run(wrapped.run_async(args=args, tool_context=None))

    exercise(invoke)


def test_mcp():
    server = pytest.importorskip("mcp.server")
    if hasattr(server, "MCPServer"):
        Server = server.MCPServer
    else:
        from mcp.server.fastmcp import FastMCP as Server

    async def local_call(fn, args):
        app = Server("weave-example")
        app.tool()(fn)
        tool, = await app.list_tools()
        params = tool.input_schema if hasattr(tool, "input_schema") else tool.inputSchema
        schema(fn, tool.name, params["properties"])
        result = await app.call_tool(fn.__name__, args)
        if isinstance(result, tuple):
            result = result[0]
        content = getattr(result, "content", result)
        return content[0].text

    exercise(lambda fn, args: asyncio.run(local_call(fn, args)))
