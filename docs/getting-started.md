# Getting started with Weave

Weave gives an agent **one tool that runs a small script** instead of many
single-call tools. The script can call your functions or MCP tools, branch,
loop, catch tool errors and combine results. Weave runs independent reads
concurrently, orders writes by their declared effect, and records a trace you
can replay without touching live systems.

If you only want to test an agent’s existing tool calls, start with the
[standalone regression checker](regressions.md). It does not change the
agent’s runtime.

Weave is a runtime for **fan-out and chained tool work**. Use it when an agent
routinely needs several dependent or fan-out tool calls per answer and you want
those calls to happen in your runtime, not in extra model turns.

Do not expect it to beat native tool calling on every task:

- **One-call tasks:** it adds nothing.
- **Conversational tasks that wait on a person at every step:** on tau-bench retail, our pre-registered rounds 6
  and 7 found no significant difference in success, time, tokens or cost. In round 6, GPT-4.1 needed fewer model
  calls; round 7 did not replicate that.

See [benchmarks](benchmarks.md) for what has and has not been measured.

## Where you can use it

| You have | Use | Support |
| --- | --- | --- |
| A Python app calling any function-calling model API (OpenAI Chat Completions or Responses, or anything that takes a JSON-schema tool) | `weave.WeaveTool` | Supported |
| Anthropic Messages | [Direct client tools](#anthropic-messages) | Available from source |
| The OpenAI Agents SDK | `WeaveTool.agents_tool()` (`pip install openai-agents`) | Supported; tested in CI |
| A desktop or IDE client that launches stdio servers | The `weave-mcp` binary, optionally proxying other stdio servers | Stdio |
| An HTTP client connecting to a running server | [`weave-mcp --http`](mcp-http.md) | Streamable HTTP, from a checkout |
| A script you want to run, check or replay from a shell | the `weave` CLI | Supported |
| A Rust host | the `weave` crate (`crates/weave`) | Supported; not published to crates.io |

The HTTP listener serves clients connecting to Weave. Weave still launches
upstream MCP servers over stdio; it does not proxy remote upstream HTTP/SSE
servers. See [production](production.md) for other limitations.

## Install

The distribution is **`weave-lang`**. Use `import weave` in Python.
Weave targets standard CPython 3.9–3.14 (cp39–cp314). On 3.14,
[build the checkout with Rust](reference.md#install) until the next wheel
release. On 3.9 through 3.13, install the published package directly.

```bash
pip install weave-lang
```

Or from the latest GitHub release's wheels:

```bash
curl -fsSL https://raw.githubusercontent.com/AtharvRaotole/weave/main/scripts/install.sh | sh
```

Other paths that work today for anyone with access to the repository and releases:

```bash
# 1) A prebuilt wheel from the v1.3.0 GitHub release (no Rust needed).
#    Pick a v1.3.0 wheel for your interpreter and platform, then:
python -m pip install ./weave_lang-1.3.0-cp312-cp312-manylinux2014_x86_64.manylinux_2_17_x86_64.whl
#    With the GitHub CLI:
gh release download v1.3.0 -R AtharvRaotole/weave -p 'weave_lang-1.3.0-cp312-*manylinux*x86_64*' -p SHA256SUMS.txt
sha256sum --ignore-missing -c SHA256SUMS.txt

# 2) From the tagged source (needs Rust >= 1.97 via rustup):
pip install "git+https://github.com/AtharvRaotole/weave@v1.3.0"
#    or the release sdist: pip install ./weave_lang-1.3.0.tar.gz
```

Do not install `weave` (Weights & Biases Weave) in the same environment; it
uses the same import name.

The MCP proxy is a separate Rust binary:

```bash
git clone https://github.com/AtharvRaotole/weave && cd weave
cargo build --release --locked -p weave-mcp   # -> target/release/weave-mcp
```

Check the install:

```bash
python -c "import weave; print(weave.__version__)"   # 1.3.0
python -c 'import weave; print(weave.Engine().run("print(40 + 9)\n").stdout.strip())'  # 49
```

## Review a draft before anything runs

[Try the browser example](https://atharvraotole.github.io/weave/#review). The agent proposes a
Slack post after gathering issues. Reject it and choose **Run draft only**. The three reads
run together and the post is gone. Every service in the demo is simulated.

To try it locally, choose **Python starter** in the playground and run `python weave_demo.py`.
From a checkout, run [`python python/weave/demo.py`](../python/weave/demo.py). It uses the real Weave runtime with mock functions and works on 1.3.0.
With a wheel built from this branch, you can also run the following from any directory.

```bash
weave demo
weave demo --source > my_weave_demo.py
python my_weave_demo.py
```

Choose a new filename for the redirect. The CLI demo, declared result schemas (`returns=`)
and error dictionaries (`error_key=`) are newer than PyPI 1.3.0. Commands that start with
`python examples/` assume a repository checkout.

## Recipe 1: a one-file script (no model, no key)

[`examples/quickstart.py`](../examples/quickstart.py):

```python
import weave

@weave.declare(effect="read", arity=1)
def list_orders(customer_id):
    """List order ids for a customer."""
    return {"c9": ["o1", "o2", "o3"]}.get(customer_id, [])

@weave.declare(effect="read", arity=1)
def order_total(order_id):
    """Integer total of one order."""
    return {"o1": 12, "o2": 30, "o3": 7}[order_id]

engine = weave.Engine()
engine.install([list_orders, order_total])
result = engine.run("""
total = 0
for order in list_orders("c9"):
    total += order_total(order)
print(total)
""")
print(result.stdout)  # 49
```

`effect` is how Weave schedules a call: `pure` and `read` calls can overlap;
`reversible` and `irreversible` (the default) are ordered and never retried
unless you mark them `retry_safe`. Effects are declarations, not permissions.

## Recipe 2: give a model one tool

```python
tool = weave.WeaveTool([list_orders, order_total], worker_pool=2)

tools = [tool.chat_tool()]          # OpenAI Chat Completions
# tools = [tool.responses_tool()]   # OpenAI Responses API
# Agent(..., tools=[tool.agents_tool()])  # OpenAI Agents SDK

# In your loop, for each tool call the model returns:
messages.append(tool.handle(call))  # runs the script, returns printed output or a repairable error
# Or, for all the calls of one model turn at once (read-only scripts run concurrently):
messages.extend(tool.handle_many(calls))
```

A script's last bare expression is printed, as in a REPL, so `get_customer(cid)` on its own line shows its
value.

The tool description teaches the model the language rules and lists your
functions with their effects. [`examples/run_weave_tool.py`](../examples/run_weave_tool.py)
is a complete Chat Completions loop: with `OPENAI_API_KEY` set it asks a real
model; without it, it replays a canned call so it runs offline.

`worker_pool=N` runs every function in a killable worker process, which is what
makes deadlines hard. Functions must then be module-level and picklable.

### Anthropic Messages

[Build from source](reference.md#install) for this adapter. Try a complete
client tool block offline without the SDK or credentials.

```python
import weave

@weave.declare(effect="read")
def stock(sku):
    return {"pens": 12, "pads": 3}[sku]

tool = weave.WeaveTool([stock])
tools = [tool.anthropic_tool()]
block = {"type": "tool_use", "id": "toolu_example", "name": tool.name,
         "input": {"source": 'print(stock("pens") + stock("pads"))'}}
result = tool.handle_anthropic(block)
assert result == {"type": "tool_result", "tool_use_id": "toolu_example", "content": "15\n"}
```

In a host using the optional Anthropic SDK, pass `tools` to the Messages
API. For a completed response with only Weave as a direct client tool,
append the assistant content once. Keep all results together in the next user
message, as described in [Anthropic’s tool handling guide](https://platform.claude.com/docs/en/agents-and-tools/tool-use/handle-tool-calls).

```python
if response.stop_reason == "tool_use":
    messages.append({"role": "assistant", "content": response.content})
    results = [tool.handle_anthropic(b) for b in response.content if b.type == "tool_use"]
    messages.append({"role": "user", "content": results})
```

Pass only complete direct calls. Route other tools separately and never
execute partial streaming input. A missing ID, unrelated block or indirect
caller raises `ValueError`. A malformed input, failed script, refused plan
or paused write sets `is_error`. Successful output can begin with `error:`.
Inspect results before retrying since earlier calls may already have run.
For writes, configure [approval](#review-a-draft-before-anything-runs).

### A support or chat assistant (a person replies between turns)

```python
from weave.agent_tool import shape_of_samples

# Tell the model what each lookup returns. Without output schemas, derive it from a few real results:
get_order.__weave_returns__ = shape_of_samples([get_order(o) for o in some_order_ids])
# Or declare it with weave.declare(returns=...) so the check also rejects wrong keys before anything runs
# (see the reference, "Declared results").

tool = weave.WeaveTool([find_user, get_user, get_order, cancel_order],
                       conversational=True,      # fetch everything the next reply needs in one script;
                                                 # no state change before the person confirms it
                       persist_variables=True)   # later scripts can reuse `order` from an earlier one
```

`conversational=True` adds two rules to the tool description: chain dependent lookups in one script (find the id,
fetch the record, fetch its related records) and print a compact summary, and never call a function that changes
state before the person has confirmed that exact change. Your own policy still decides what needs confirmation.

`persist_variables=True` works like a notebook: each script sees the variables the earlier ones set, as snapshots
taken when those scripts ended. They reach the engine as literal assignments, so effects, scheduling and limits are
unchanged, and error positions still refer to the model's own script.

`shape_of_samples` merges several results into one short type, e.g.
`{"order_id": str, "items": list[{"item_id": str, "price": float, "options": dict[str, str]}]}`. Fields whose keys
differ between records (free-form options) become `dict[str, str]` instead of one sample's keys, which misled
GPT-4.1 in a round-6 dev run.

## Recipe 3: an MCP client, through weave-mcp

`weave-mcp` exposes `weave_check`, `weave_plan`, `weave_gate`, `weave_run` and `weave_replay`, plus the
tools of any stdio MCP servers you list as upstreams. Save `upstreams.json`:

```json
{
  "upstreams": [
    {
      "name": "filesystem",
      "command": "npx",
      "args": ["-y", "@modelcontextprotocol/server-filesystem", "/absolute/path/to/data"],
      "prefix": "fs_",
      "results": {"list_directory": "lines"}
    }
  ]
}
```

Then point your MCP client at the binary (absolute paths):

```json
{
  "mcpServers": {
    "weave": {
      "command": "/absolute/path/to/weave/target/release/weave-mcp",
      "args": ["--config", "/absolute/path/to/upstreams.json"]
    }
  }
}
```

Use `weave mcp-config --client NAME --config upstreams.json --write` to merge the entry into a client's
JSON file and keep a `.bak`. Existing configuration files must use standard JSON. Weave finds
`weave-mcp` on your `PATH`, or you can pass `--binary`.
Omit `--write` to print the entry for manual configuration.

| `NAME` | Configuration |
| --- | --- |
| `claude` | Claude Desktop's user configuration |
| `cursor` | Cursor's `~/.cursor/mcp.json` |
| `vscode` | VS Code's default user-profile `mcp.json`, using the `servers` key. For another VS Code profile or a native GitHub Copilot configuration, see the [VS Code MCP reference](https://code.visualstudio.com/docs/agents/reference/mcp-configuration). |
| `claude-code` | `.mcp.json` in the current directory. Run the command from your project root and approve the server when prompted. The entry uses local absolute paths. Review them before sharing the file. See the [Claude Code MCP guide](https://code.claude.com/docs/en/mcp). |

A script sent to `weave_run` can now call `fs_read_text_file(...)`,
`fs_list_directory(...)` and so on. CI runs `weave-mcp` against the official
filesystem, git and memory reference servers with real writes.
`python examples/real_mcp_upstream.py` is a local smoke test with temporary
data. Upstreams get an allowlisted environment, and their stderr and error
payloads are withheld from scripts by default ([privacy](privacy.md)).

## Recipe 3b: LangGraph and the OpenAI Agents SDK

```python
tool = weave.WeaveTool([list_orders, order_total])

# LangChain / LangGraph: a StructuredTool with one `source` argument
from langgraph.prebuilt import ToolNode
node = ToolNode([tool.langchain_tool()])          # or llm.bind_tools([tool.langchain_tool()])

# OpenAI Agents SDK: a FunctionTool
from agents import Agent
agent = Agent(name="orders", tools=[tool.agents_tool()])
```

Full offline-runnable versions: `examples/langgraph_agent.py` and `examples/agents_sdk_agent.py` (add `--live` to
use a real model).

### Approve a batch in LangGraph

[The standalone example](../examples/langgraph_review.py) runs with `uv run examples/langgraph_review.py`
from the checkout, or install `langgraph==1.2.22` and `langchain-core==1.8.1` alongside Weave
in a Python 3.10–3.13 environment and run it with Python. No key or model is needed.

1. Pass a proposed script as `source`. A preview node saves the source and plan in the graph state.
2. A second node calls [LangGraph interrupt](https://docs.langchain.com/oss/python/langgraph/interrupts)
   for scripts that may write. The graph pauses before any read. Put the interrupt outside
   `approve=`, which treats an exception as a refusal.
3. Resume the same thread with a trusted reviewer's decision. The example checks the plan again.
   Rejection runs zero tools. Approval permits three reads and one simulated post.
   A read-only script proceeds without a review.

The example uses an in-memory checkpointer and scripted decisions. For a service, use durable
storage, authorize who can resume each thread and protect checkpoint data. A plan can show a
target or payload as unknown. If the reviewer needs the final text, run a separate read-only
draft first. Enforce permissions in the tool and make writes idempotent where possible.
A retried node can call a tool again.

## Recipe 4: hard deadlines and cancelling a run

[`examples/cancel_run.py`](../examples/cancel_run.py) starts a slow tool in a
worker, cancels the awaiting asyncio task, and checks that the tool stopped:

```python
tool = weave.WeaveTool([slow_report], worker_pool=1)
task = asyncio.create_task(tool.run_async("print(slow_report())\n"))
...
task.cancel()   # cancels the script session; the worker process is killed
```

[`examples/hard_deadline.py`](../examples/hard_deadline.py) shows a per-tool
`timeout_ms` killing a non-cooperative tool. In-process tools (no worker pool)
and MCP upstream calls only get cooperative cancellation.

**When one call in a fan-out fails or hangs.** A failed or timed-out call is a `ToolError` at
that call only; the other calls keep running. Catch it per item and the rest of the results still
come back, in about the time of the slowest call or the timeout:

```python
def check(name):
    try:
        return status(name)          # registered with timeout_ms=500
    except ToolError as e:
        return "error: " + str(e)

results = {s: check(s) for s in services}
```

[`examples/failing_branch.py`](../examples/failing_branch.py) runs 12 status checks where one
service raises and one never answers: 10 come back `ok`, the two failures come back as error
strings, and the whole run takes about 0.5 s (the timeout) where the same calls one after another
add up to 2.5 s. Without the `try`, the first failure ends the script with that error. Read tools
can also retry with `retries=N`.

## Recipe 5: check, run and replay from a shell

```bash
weave check examples/hello.weave --tool name=weather,effect=read,arity=1
weave run examples/hello.weave --tool name=weather,effect=read,behavior=echo,arity=1 --trace-out /tmp/t.json
weave replay examples/hello.weave --trace /tmp/t.json --tool name=weather,effect=read,behavior=echo,arity=1
```

## Before you put it in front of users

Read [Running Weave in production](production.md). In short:

- Weave is supported in production when the host owns its tools, runs tools
  whose runtime matters in worker processes with deadlines, and treats
  anything a tool returns or prints as visible to the model.
- There is no rollback and no exactly-once: a timed-out write may have happened.
- Worker processes are not a security sandbox; they share the host user,
  network, filesystem and credentials. Windows cannot kill grandchild
  processes and has no `WorkerLimits`; macOS has no memory limit.
- Traces contain tool arguments and results; store them like logs with user data.

Found a bug? Open an issue with a small script and the tool declarations
(check traces for sensitive data first). Security issues: see
[SECURITY.md](../SECURITY.md).
