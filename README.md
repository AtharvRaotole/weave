<div align="center">

# Weave

**Review an agent’s tool calls before they run. Turn mistakes into regression tests.**

[![CI](https://github.com/AtharvRaotole/weave/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/AtharvRaotole/weave/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/AtharvRaotole/weave)](https://github.com/AtharvRaotole/weave/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](https://github.com/AtharvRaotole/weave/blob/main/LICENSE)
[![AtharvRaotole/weave MCP server](https://glama.ai/mcp/servers/AtharvRaotole/weave/badges/score.svg)](https://glama.ai/mcp/servers/AtharvRaotole/weave)

**[Review a plan](https://atharvraotole.github.io/weave/#review)** · **[Fix a failing test](https://atharvraotole.github.io/weave/regressions/)** · [Python quickstart](#quickstart) · [Integrations](#works-with) · [Results](#results)

</div>

Your agent says **“Report queued.”** Did it send the private report to the
requester or to the whole team? The reply and tool name can be identical
in both cases. The difference is one argument.

Weave lets you check the proposed recipient before dispatch and keep the
mistake as a test. If you also run scripts with Weave, its Rust runtime can
show the plan, ask your app for approval and run independent reads in parallel.

**On `main` for production hosts:** [pre-execution governance](docs/governance.md)
(plan-level policy for Rule / OPA / Cedar, HMAC approval receipts, crash-safe
idempotent write ledger), optional [OpenTelemetry tracing](docs/observability.md)
with privacy-first span attributes, and the security hardening from recent
releases (sandbox budgets, MCP/WeaveTool redaction, supply-chain pins).

| Start with | Try this | What you need |
| --- | --- | --- |
| A failing agent decision | [Fix a wrong recipient and download the test](https://atharvraotole.github.io/weave/regressions/) | A browser |
| Existing tool recordings | [Compare a batch](#check-a-batch-of-recordings) from any language | Python 3.9+ and the standalone file |
| An agent that may write | [Reject a post before any tool runs](https://atharvraotole.github.io/weave/#review) | A browser |
| A script that fails a check | [Look up the message and try a fix](https://atharvraotole.github.io/weave/docs/language.html#diagnostics) | A browser |
| Python tools in your app | [Preview a script](#quickstart) or [register a catalog](docs/bridge.md) | A Python wheel |

The examples below run offline. No API key or connected service is required.

## Turn a bad tool call into a test

[Download the example](https://atharvraotole.github.io/weave/regressions/weave-regression.zip),
unzip it and enter the folder. Run the generated test with Python.

```sh
python test_report.py
```

It fails with `proposal 1 differs (arguments changed)`. In `report_agent.py`,
replace the condition with the one in `report_agent_fixed.py`. Run the same
test again. It passes because the planner now sends private reports to the
requester. The test still expects the original approved recipient.

To capture failures in your own evaluation loop, use an importable offline
planner and an independently reviewed expectation. This example runs inside
the unzipped folder with the original bug present.

```python
from callcheck import check_agent
from report_agent import propose

check_agent(
    propose,
    {"workspace": "shared", "visibility": "private"},
    [{"name": "send_report", "args": {"recipient": "requester"}}],
    save_to="regressions",
)
```

A failure raises an assertion and saves a Python test. A match saves nothing.
The test reruns your planner. Use local fakes and keep the request and
expected writes private. [Capture async failures and exceptions](docs/regressions.md)
or [find which inputs change a write](docs/write-diff.md).

## Check a batch of recordings

The [standalone checker](python/weave/callcheck.py) accepts six tool-call formats.
Run this from a checkout with the Python standard library. The example has
three cases. A private report goes to the team, a shared report is sent
twice and a draft stays untouched.

```sh
demo=$(mktemp -d)
cp python/weave/callcheck.py examples/recordings/*.jsonl "$demo/"
cd "$demo"
python callcheck.py --batch approved.jsonl candidate.jsonl --show-values --pytest test_calls.py
```

Expect **1 matched, 2 changed** and exit code 3. Compare cases by ID even
when the files are ordered differently. Within a case the order, arguments
and number of writes matter. Try the repaired recording in the same folder.

```sh
cp repaired.jsonl candidate.jsonl
python test_calls.py
```

The test pins the approved cases. Changing the baseline cannot hide a
regression. [See the JSON Lines format and CI exit codes](docs/regressions.md#check-a-batch-of-recordings).
Use `python callcheck.py approved.json candidate.json` for two JSON arrays
of calls. The standalone and browser examples work today. The packaged checker,
bridge and write comparison require a [build from source](CONTRIBUTING.md#building-and-testing)
until the next package release.

## Quickstart

Install [`weave-lang`](https://pypi.org/project/weave-lang/) in a fresh environment.
Published **v1.3.0** wheels cover standard CPython **3.9–3.13**. CPython **3.14** is
in the release matrix and works from a checkout build today; use
[build from source](docs/reference.md#install) until a published wheel set includes it.
The unrelated W&B package also imports as `weave`.

```bash
python -m pip install weave-lang  # v1.3.0: CPython 3.9–3.13 wheels
```

Paste this into Python. It works offline with the published 1.3.0 wheel.

```python
import weave

calls = []

@weave.declare(effect="read", arity=1)
def issue_count(repo):
    calls.append(repo)
    return {"api": 3, "web": 4, "cli": 2}[repo]

@weave.declare(effect="irreversible", arity=2)
def post_slack(channel, text):
    calls.append(channel)  # mock only

tool = weave.WeaveTool([issue_count, post_slack], approve=lambda plan: "Draft only")
draft = 'total = sum(issue_count(r) for r in ["api", "web", "cli"])\nprint(total)\n'
proposal = draft + 'post_slack("#general", str(total))\n'

print(tool.plan(proposal)["text"])
print(tool.run(proposal))  # [not approved] Nothing ran ...
assert calls == []
print(tool.run(draft))     # 9
assert sorted(calls) == ["api", "cli", "web"]
```

**Try your own tool.** Replace `issue_count` with one read-only function from your app.
Keep the write simulated. Compare the plan and the actual calls before connecting real writes.
The host must declare effects accurately and enforce permissions. The plan can flag a future
write even when its exact contents will only be known at run time.

- [Standalone Python starter](https://github.com/AtharvRaotole/weave/blob/main/python/weave/demo.py) matches the browser task. With a build from this branch, `weave demo` runs it and `weave demo --source` prints the editable file. The 1.3.0 wheel predates these CLI commands.
- [LangGraph with a review step](https://github.com/AtharvRaotole/weave/blob/main/examples/langgraph_review.py) pauses before the first read, then resumes on approval or rejection.
- [Agent integrations](#works-with) · [Install options](#install) · [Report a workflow](https://github.com/AtharvRaotole/weave/issues/new?template=workflow.yml)

## See the plan before anything runs

Because the script is plain data flow over declared tools, Weave can tell you what it will do without running
it. `tool.plan(source)` (or `weave plan` on the CLI, or `weave_plan` over MCP) lists every tool call, how many
times it can run, where each argument comes from, and what it may write. Say the model sends this:

```python
tickets = [get_ticket(t) for t in ["T-1", "T-2", "T-3"]]
for t in tickets:
    if t["stale"]:
        refund(t["order"])
```

The plan, before a single call:

```text
plan: 3 to 6 tool calls, 2 dependent stages, strongest effect irreversible
  #1 line 1: get_ticket('T-1' | 'T-2' | 'T-3') read x3 stage 1
  #2 line 4: refund(<#1>) irreversible x0-3 stage 2, writes payment:{0|order_id} (filled at run time)
```

So you know up front: three reads in parallel, then up to three refunds whose order ids come from `get_ticket`
results. Pass `approve=` and Weave asks you once per script, before anything runs:

```python
def approve(plan):
    if any(c["effect"] == "irreversible" for c in plan["calls"]):
        return "refunds need a person"   # the model gets "[not approved] Nothing ran ..." with this reason
    return True

tool = weave.WeaveTool([get_ticket, close_ticket, refund], approve=approve)
```

<img src="https://raw.githubusercontent.com/AtharvRaotole/weave/main/assets/plan.gif" alt="Terminal recording of python examples/plan_preview.py: a script that closes two known tickets is planned, approved and run; a script that would refund orders picked from tool results is planned and refused, and no tool is called" width="760">

Read-only scripts run without asking. When the targets are literals, the plan resolves them
(`close_ticket('T-1' | 'T-3') ... writes ticket:T-1, ticket:T-3`). The counts and sources are upper bounds checked
against real runs on tens of thousands of random scripts; anything it can't know statically shows up as unknown,
never guessed. Full example: [`examples/plan_preview.py`](https://github.com/AtharvRaotole/weave/blob/main/examples/plan_preview.py),
details in the [reference](https://github.com/AtharvRaotole/weave/blob/main/docs/reference.md#see-the-plan-before-it-runs).

Weave also checks tool names, keywords, required arguments and supported MCP schema constraints
before running a script. The development branch adds [declared result checks](https://github.com/AtharvRaotole/weave/blob/main/docs/reference.md#declared-results-wrong-keys-caught-before-anything-runs)
and `error_key=`. Both require a newer build than 1.3.0.

## Results

**What if one lookup fails and another takes three seconds?** In a
[12-lookup offline test](docs/benchmarks.md#twelve-lookups-with-one-slow-result-and-one-failure),
Weave and native parallel calls both kept all 11 successful results and
finished in about three seconds. With loop pipelining disabled, Weave took
3.52 seconds. [Download the 15 trial rows](docs/research/slow-failure.csv).

<img src="https://raw.githubusercontent.com/AtharvRaotole/weave/main/assets/results.png" alt="Round 9 results: tasks passed and cost per task, Weave vs native, on a real-services fan-out suite and on BFCL multi-turn" width="860">

Pre-registered, on fresh tasks, against native function calling with the same model, tools and settings
([paper §5.17–5.19](https://github.com/AtharvRaotole/weave/blob/main/docs/paper/weave.md), [all rounds](https://github.com/AtharvRaotole/weave/blob/main/docs/benchmarks.md)):

- **Fan-out on real services** (SQLite, git, files, HTTP, PyPI): **40/40 vs 27/40** trials passed (10 tasks × 2 repeats × 2 models, [raw summary](https://github.com/AtharvRaotole/weave/blob/main/bench/results/v12/confirm9-summary.json)), **2.1–2.7 s vs 4.3 s** per
  task, at **0.45–0.50× the cost** (GPT-4.1 and GPT-5.4 mini).
- **BFCL v4 multi-turn** (round 9, public tasks and grader): **0.86× the cost** and 25 % fewer tokens. Success: **+3 tasks with
  GPT-4.1 (38 vs 35 of 60), but −9 with GPT-5.4 mini (18 vs 27), a significant loss.**
- **BFCL multi-turn, fresh confirmation with the write gate** (round 11; 63 unused scenarios × base, miss_param,
  miss_func): **159/378 vs 140/378** passed (p = 0.07, not significant) at **0.91× the cost**. GPT-4.1 92 vs 81 and
  GPT-5.4 mini 67 vs 59, each not significant on its own; run on Azure deployments of the same model versions.
- **BFCL miss_param / miss_func with the write gate** (round 10, `write_gate="choice"`): GPT-5.4 mini **30/105 vs
  24/105** (not significant) at **equal cost**; GPT-4.1 **3/16 vs 5/16, a loss** (5/20 vs 7/20 with the pairs
  completed on Azure).
- **BFCL multi-turn long context, held out** (round 15, pre-registered, GPT-5.4 mini on Azure, 100 tasks x 2 repeats):
  **0.515 vs 0.415** passed, difference +0.10 (95% CI +0.005 to +0.20), at about 0.77x the cost. It meets our headline
  rule only barely, one repeat is not significant alone, and the round 9 loss above still stands.
  [Full write-up](https://github.com/AtharvRaotole/weave/blob/main/docs/research/round15-results.md).
- **BFCL fresh confirmation across leftover categories** (round 16, pre-registered, GPT-5.4 mini on Azure, 163 tasks x 2 repeats):
  **0.319 vs 0.282** passed, difference +0.037 (95% CI -0.025 to +0.098). The headline rule (at least +0.10 and CI excludes 0)
  is not met, so the round 15 long-context result is not confirmed. The round 9 loss above still stands.
  [Full write-up](https://github.com/AtharvRaotole/weave/blob/main/docs/research/round16-results.md).
- **tau-bench retail** (a conversation, one confirmation per write): a draw.

Round 9 used `WeaveTool(compact=True)`; rounds 10–11 added `write_gate="choice"`. Both ship in 1.1.0. The chart shows round 9.

Use Weave for fan-out (the same lookup over many items), chains of dependent lookups, and filtering results before
the model sees them. Skip it when each step waits for a person, or when a small model must think after every result.

## How it compares

Letting the model write code instead of one JSON call at a time is not new, and Weave builds on that work.
What's different is where the code runs and what you know **before** any side effect runs.

| | the model writes | runs where | parallel calls | planning, policy, and replay |
|---|---|---|---|---|
| Native function calling | one JSON call per tool | your app | several per turn if the model asks | this round's calls, one round at a time |
| [LLMCompiler](https://arxiv.org/abs/2312.04511) | a DAG of calls | your app | yes, from the DAG | the DAG (no loops or branches) |
| [CodeAct](https://arxiv.org/abs/2402.01030), [smolagents](https://github.com/huggingface/smolagents) | full Python | a Python executor or a sandbox | if the code does it | the code; bad tool calls fail at run time |
| [Anthropic programmatic tool calling](https://platform.claude.com/docs/en/agents-and-tools/tool-use/programmatic-tool-calling) | Python | Anthropic's code execution container | if the code uses async | the code |
| [OpenAI programmatic tool calling](https://developers.openai.com/api/docs/guides/tools-programmatic-tool-calling) | JavaScript | OpenAI's hosted V8 | if the code uses promises | their docs suggest direct calls for writes and support MCP approval during execution |
| [Cloudflare Code Mode](https://developers.cloudflare.com/agents/tools/codemode/how-it-works/) | TypeScript | isolated executor | if the code uses promises | **runtime** pause / approval and replay of the executor; not a static pre-execution plan of every call and write |
| [λ-Tool](https://github.com/matchcase/lambda-tool) | an effect-typed IR | your interpreter | if the IR schedules it | compile-time effect / Result / linearity checks; no plan-hash receipts or crash-safe write ledger |
| [Pydantic AI Code Mode](https://pydantic.dev/docs/ai/harness/code-mode/) | Python | Monty sandbox | explicit in the script | tools requiring approval stay native |
| **Weave** | a Python subset | a Rust runtime in your process | automatic, from data flow and declared effects | **static pre-execution plan** (calls, effects, writes) + [plan-level policy / HMAC receipts / idempotent ledger](docs/governance.md) + optional [OpenTelemetry](docs/observability.md); tool names, arguments, schemas and declared result keys checked before run |

Weave’s moat is that combination: a **static plan before any tool runs**, host policy and
cryptographic approval receipts bound to that plan hash, a crash-safe write ledger for
idempotent replay, and privacy-first tracing — not only runtime pause/replay (Code Mode) or
effect typing alone (λ-Tool).

When to pick something else: the hosted options need no runtime on your side, and full Python can import
libraries, which Weave's subset can't. And if a small model has to think after every single result, plain
function calling can do better (that's our GPT-5.4 mini loss above).

## Install

```bash
pip install weave-lang
# or a GitHub release wheel:  curl -fsSL https://raw.githubusercontent.com/AtharvRaotole/weave/main/scripts/install.sh | sh
# or from source (needs Rust):  pip install "git+https://github.com/AtharvRaotole/weave@v1.3.0"
```

The package is `weave-lang` (import `weave`). Published v1.3.0 wheels cover
standard CPython 3.9–3.13 on Linux, macOS and Windows. CPython 3.14 is supported
from source (`python -m pip install .` with Rust installed) and in the release
wheel matrix; install from a checkout until PyPI ships those wheels.
More options: [getting started](https://github.com/AtharvRaotole/weave/blob/main/docs/getting-started.md).

## Connect an OpenAI model

Install `openai` and set `OPENAI_API_KEY` for this example. It makes paid model calls.

```python
import weave
from openai import OpenAI

@weave.declare(effect="read", arity=1)
def order_total(order_id: str) -> int:
    """Return an order's total in dollars."""
    return {"o1": 12, "o2": 30, "o3": 7}[order_id]

tool = weave.WeaveTool([order_total])   # one tool: run_weave(source)
client = OpenAI()
messages = [{"role": "user", "content": "What do orders o1, o2 and o3 add up to?"}]
while True:
    msg = client.chat.completions.create(model="gpt-4.1", messages=messages,
                                         tools=[tool.chat_tool()], **tool.request_options).choices[0].message
    messages.append(msg)
    if not msg.tool_calls:
        break
    messages += [tool.handle(call) for call in msg.tool_calls]
print(msg.content)
```

From a repository checkout, `python examples/demo.py`, `python examples/quickstart.py` and `python examples/plan_preview.py` run offline.

## When should an agent ask a question?

An express order always goes to the priority queue. A standard order needs a
region. Neither needs the customer to repeat the color. The experimental
[`weave.clarify`](docs/clarify.md) module derives that question order from
the writes a script would propose across the host's possible inputs. The
real actions never run. From a checkout with the branch wheel installed,
try `python examples/clarify_order.py --interactive`. With `max_cost=2`, it
looks for the most cases it can resolve within two unit-cost questions and
stops when a proposed write is still ambiguous. See the
[agent trials and limitations](docs/research/field-results.md).

## Works with

| stack | how |
|---|---|
| OpenAI Chat Completions / Responses | [Chat loop](#connect-an-openai-model), `tool.chat_tool()`, `tool.responses_tool()` |
| OpenAI Agents SDK | `Agent(tools=[tool.agents_tool()])` |
| Anthropic Messages API | [Handle direct tool calls](docs/getting-started.md#anthropic-messages) with `anthropic_tool()` and `handle_anthropic(block)`. Available from source. |
| LangChain / LangGraph | `tool.langchain_tool()` |
| Pydantic AI, Google ADK, MCP Python SDK | [Register one typed function](docs/bridge.md) with preview or execution selected by the host. Available from source. |
| Claude Desktop, Cursor, VS Code, Claude Code | [Install the separate `weave-mcp` binary](https://github.com/AtharvRaotole/weave/blob/main/docs/getting-started.md#recipe-3-an-mcp-client-through-weave-mcp) and configure your client |
| TypeScript / Node (Streamable HTTP) | Zero-dependency [`@weave-lang/sdk`](sdk/typescript) client for [`weave-mcp --http`](docs/mcp-http.md) and typed `plan.v1` (checkout install; not on npm yet) |
| Rust hosts, the `weave` CLI | [runtime reference](https://github.com/AtharvRaotole/weave/blob/main/docs/runtime.html), [CLI governance guide](docs/cli.md), [CLI HTML](https://github.com/AtharvRaotole/weave/blob/main/docs/cli.html) |

## Learn more

- [Getting started](https://github.com/AtharvRaotole/weave/blob/main/docs/getting-started.md): recipes for each stack, chat assistants, MCP servers.
- [TypeScript SDK](sdk/typescript/README.md) and [Streamable HTTP transport](docs/mcp-http.md): typed `WeaveClient` for `weave-mcp --http` (MCP 2025-06-18), plan gates, and ApprovalReceipt helpers aligned with Rust/Python.
- [Pre-execution governance](https://github.com/AtharvRaotole/weave/blob/main/docs/governance.md): plan-level Rule / OPA / Cedar policy, approval receipts, write ledger.
- [Rust CLI (`docs/cli.md`)](docs/cli.md): `check` / `plan` / `gate` / `run` / `replay` / `trace` / `diff` / `audit` / `receipt sign|verify` / `policy check|digest`, `--tools-file`, stdin piping, SARIF 2.1.0 (`--format sarif` / `--sarif-out`), gate receipts (`--approval-receipt`, `--approval-secret-env`, `--receipt-max-ttl-secs`), CLI receipt mint/verify (`--secret-env`, `--plan-hash`, `--ttl-secs` / `--expires-at`), policy file `policy_digest` pinning (`--expected-digest`; distinct from receipt `--policy-id`), and the reusable [`action.yml`](action.yml) composite action.
- [OpenTelemetry tracing](https://github.com/AtharvRaotole/weave/blob/main/docs/observability.md): optional spans, attributes, privacy guarantees.
- [Running in production](https://github.com/AtharvRaotole/weave/blob/main/docs/production.md): guarantees with their tests, isolation, budgets, privacy.
- [Deploying weave-mcp](docs/deployment.md) / [MCP HTTP](docs/mcp-http.md): `--http`, `--policy`, `--audit-log`, `--audit-fail-closed`, `--approval-secret-env`, `--receipt-max-ttl-secs`, `--receipt-ledger`, `--metrics`, `--shutdown-grace-secs`, `--rate-limit-rps` / `--rate-limit-burst`, built-in `--probe`, non-root Dockerfile, Kubernetes checklist.
- [Benchmarks](https://github.com/AtharvRaotole/weave/blob/main/docs/benchmarks.md) and the [paper](https://github.com/AtharvRaotole/weave/blob/main/docs/paper/weave.md): every round, every loss, pre-registrations.
- [Full reference](https://github.com/AtharvRaotole/weave/blob/main/docs/reference.md): the long-form guide. [Architecture](https://github.com/AtharvRaotole/weave/blob/main/docs/architecture.md), [roadmap](https://github.com/AtharvRaotole/weave/blob/main/ROADMAP.md),
  [contributing](https://github.com/AtharvRaotole/weave/blob/main/CONTRIBUTING.md), [security](https://github.com/AtharvRaotole/weave/blob/main/SECURITY.md), [citation](https://github.com/AtharvRaotole/weave/blob/main/CITATION.cff).
- Want to help? Start with issues labeled [`good first issue`](https://github.com/AtharvRaotole/weave/issues?q=is%3Aissue+is%3Aopen+label%3A%22good+first+issue%22).

[MIT](https://github.com/AtharvRaotole/weave/blob/main/LICENSE). The speculative cache draws on Nichols et al.,
[Optimizing Agentic Language Model Inference via Speculative Tool Calls](https://arxiv.org/abs/2512.15834).
