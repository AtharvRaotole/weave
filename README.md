<p align="center">
  <img src="https://raw.githubusercontent.com/AtharvRaotole/weave/main/assets/weave-mark.svg" alt="" width="72" height="72">
</p>

# Weave

**Review your agent’s tool calls before they run. Turn mistakes into regression tests.**

[![CI](https://github.com/AtharvRaotole/weave/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/AtharvRaotole/weave/actions/workflows/ci.yml)
[![PyPI](https://img.shields.io/pypi/v/weave-lang)](https://pypi.org/project/weave-lang/)
[![MIT license](https://img.shields.io/badge/license-MIT-blue.svg)](https://github.com/AtharvRaotole/weave/blob/main/LICENSE)

**[Try the interactive demo](https://atharvraotole.github.io/weave/demo/)** · [Runtime playground](https://atharvraotole.github.io/weave/#review) · [Python quickstart](#quickstart) · [Integrations](#works-with) · [Benchmarks](https://github.com/AtharvRaotole/weave/blob/main/docs/benchmarks.md)

An agent says “Report queued.” Did it send the private report to the requester or to the whole team? The tool name and final answer can be identical. The recipient argument is what matters.

- **Test an agent you already have.** Compare recorded tool calls with reviewed expectations: the tool, arguments, order and number of calls. Start in CI without changing your model, agent framework or runtime.
- **Review before dispatch.** For tools you run through Weave, its Rust runtime checks an agent’s script, previews the calls and potential writes, and lets your app approve or reject the plan. It can run independent reads concurrently.

## Watch Weave in 20 seconds

See how Weave lets you review a tool call before it runs, then turn a mistake into a regression test. The send is simulated.

<img src="https://raw.githubusercontent.com/AtharvRaotole/weave/main/assets/launch-film.gif" alt="Weave launch film preview" width="800">

Silent preview. [Watch the narrated video](https://github.com/user-attachments/assets/ac64331e-a6ac-4285-b3b8-dc86ebb852c1) · [Try it yourself](https://atharvraotole.github.io/weave/demo/)

## Quickstart

Use the published Python package in a fresh environment with CPython 3.9-3.13. This example calls only a local mock. No model, credentials or Slack connection is needed.

```sh
python -m pip install weave-lang
```

```python
import weave

sent = []

@weave.declare(effect="irreversible", arity=1, writes=["report:{recipient}"])
def send_report(recipient):
    sent.append(recipient)  # Local mock. Nothing is sent over the network.

tool = weave.WeaveTool([send_report], approve=lambda plan: "Private reports need review")
proposal = 'send_report("whole-team")\n'

print(tool.plan(proposal)["text"])
assert sent == []
print(tool.run(proposal))  # [not approved] Nothing ran ...
assert sent == []
```

The preview identifies `send_report` and the proposed recipient. Rejecting the plan prevents the mock from running. [Try the longer example](https://github.com/AtharvRaotole/weave/blob/main/examples/plan_preview.py) to see independent reads run in parallel after you remove a proposed write.

### Install

The package is called `weave-lang` and imports as `weave`. It shares that import name with the unrelated W&B package; keep them in separate environments. Prebuilt wheels cover CPython 3.9-3.14 on Linux (x86_64/aarch64), macOS (Apple Silicon/Intel), and Windows (x64); see [install options](https://github.com/AtharvRaotole/weave/blob/main/docs/getting-started.md#install).

## Turn a bad tool call into a test

[Open the regression demo](https://atharvraotole.github.io/weave/regressions/) or [download the offline example](https://atharvraotole.github.io/weave/regressions/weave-regression.zip). Inside the ZIP, run `python test_report.py`: it fails because the planner sends a private report to the team. Apply the fix shown in `report_agent_fixed.py` and rerun the same test. It passes against the original approved recipient.

### Save failures during an evaluation

With a [source build](https://github.com/AtharvRaotole/weave/blob/main/CONTRIBUTING.md#building-and-testing), wrap an importable offline planner in your evaluation loop. This example uses the [sample planner](https://github.com/AtharvRaotole/weave/blob/main/examples/regression_demo/report_agent.py).

```python
from report_agent import propose
from weave.callcheck import check_agent

check_agent(
    propose,
    {"workspace": "shared", "visibility": "private"},
    [{"name": "send_report", "args": {"recipient": "requester"}}],
    save_to="regressions",
)
```

A wrong recipient raises an assertion and saves a test. Run `python -m pytest -q regressions` after fixing the planner. The test reruns the planner with the original request and reviewed expectation. Keep those files private. Use `await acheck_agent(...)` for async planners. [Run the full example](https://github.com/AtharvRaotole/weave/blob/main/docs/regressions.md) with `weave-lang>=1.4.0`, a checkout, or the offline ZIP.

### Check a batch of recordings

From a checkout, run the standalone checker with the Python standard library:

```sh
python python/weave/callcheck.py --batch examples/recordings/approved.jsonl examples/recordings/candidate.jsonl
```

The bundled data reports **1 matched, 2 changed** (exit code 3). Case IDs match across files; call order and arguments still matter within a case. See [recording formats, CI exit codes and how to export a regression test](https://github.com/AtharvRaotole/weave/blob/main/docs/regressions.md#check-a-batch-of-recordings).

## See the plan before anything runs

Weave checks a restricted Python-like script against tools registered by the host. The plan shows call sites, declared effects, count bounds, dependencies and known write targets. If the recipient depends on a tool result, the plan shows that dependency rather than guessing. A rejected plan runs no tools.

Weave does not verify whether a tool marked as read-only actually writes, and it cannot undo an external side effect. Keep authentication, authorization and idempotency in your host and downstream systems. See the [threat model and deployment checklist](https://github.com/AtharvRaotole/weave/blob/main/docs/production.md).

## Production governance and SDKs

Python governance APIs (`weave-lang` 1.4.0) are published on PyPI; the standalone Rust binaries (`weave`, `weave-mcp`), TypeScript SDK (`@weave-lang/sdk`), and Dockerfile build from this repository.

| Capability | Start here |
| --- | --- |
| Pre-execution policy, HMAC approval receipts, and policy digests | [Governance](https://github.com/AtharvRaotole/weave/blob/main/docs/governance.md) · `weave policy check` / `digest` · `weave receipt sign` / `verify` in [CLI](https://github.com/AtharvRaotole/weave/blob/main/docs/cli.md) |
| Standalone Rust `weave` CLI (SARIF 2.1.0 for CI) | [CLI](https://github.com/AtharvRaotole/weave/blob/main/docs/cli.md) · [composite GitHub Action](https://github.com/AtharvRaotole/weave/blob/main/action.yml) |
| `weave-mcp --http` Streamable HTTP (bearer auth, Origin checks, rate limits, probes, metrics, `SIGHUP` policy reload) | [HTTP MCP](https://github.com/AtharvRaotole/weave/blob/main/docs/mcp-http.md) · [deployment](https://github.com/AtharvRaotole/weave/blob/main/docs/deployment.md) · [Dockerfile](https://github.com/AtharvRaotole/weave/blob/main/Dockerfile) |
| Zero-dependency TypeScript client `@weave-lang/sdk` | [TypeScript SDK](https://github.com/AtharvRaotole/weave/blob/main/sdk/typescript/README.md) (checkout only; **not on npm**) |
| Tamper-evident audit logs and external head/checkpoint anchors | [CLI audit](https://github.com/AtharvRaotole/weave/blob/main/docs/cli.md) · [HTTP MCP audit flags](https://github.com/AtharvRaotole/weave/blob/main/docs/mcp-http.md) · [deployment](https://github.com/AtharvRaotole/weave/blob/main/docs/deployment.md) |

## Works with

| Your stack | Start here |
| --- | --- |
| OpenAI Chat Completions, Responses and Agents SDK | [Python integration recipes](https://github.com/AtharvRaotole/weave/blob/main/docs/getting-started.md) |
| LangChain and LangGraph | [LangGraph review example](https://github.com/AtharvRaotole/weave/blob/main/examples/langgraph_review.py) |
| MCP desktop and IDE clients | [Separate `weave-mcp` binary](https://github.com/AtharvRaotole/weave/blob/main/docs/getting-started.md#recipe-3-an-mcp-client-through-weave-mcp) · [Glama listing](https://glama.ai/mcp/servers/AtharvRaotole/weave) |
| Rust and shell | [Runtime](https://github.com/AtharvRaotole/weave/blob/main/docs/runtime.html) · [CLI](https://github.com/AtharvRaotole/weave/blob/main/docs/cli.md) |
| Anthropic Messages, Pydantic AI and Google ADK | [Anthropic recipe](https://github.com/AtharvRaotole/weave/blob/main/docs/getting-started.md#anthropic-messages) · [Python bridge](https://github.com/AtharvRaotole/weave/blob/main/docs/bridge.md) (source build) |
| TypeScript and other remote MCP clients | [TypeScript SDK](https://github.com/AtharvRaotole/weave/blob/main/sdk/typescript/README.md) · [Streamable HTTP](https://github.com/AtharvRaotole/weave/blob/main/docs/mcp-http.md) (checkout; SDK not on npm) |

### Connect an OpenAI model

[Use the OpenAI integration recipe](https://github.com/AtharvRaotole/weave/blob/main/docs/getting-started.md#recipe-2-give-a-model-one-tool) to connect a model. Unlike the quickstart above, live model calls can incur charges.

Python **v1.4.0** ships plan preview, the `WeaveTool(approve=...)` hook, [plan-level policy and signed approvals](https://github.com/AtharvRaotole/weave/blob/main/docs/governance.md), and [OpenTelemetry tracing](https://github.com/AtharvRaotole/weave/blob/main/docs/observability.md). See [deployment options for the Streamable HTTP listener](https://github.com/AtharvRaotole/weave/blob/main/docs/deployment.md) and the [release notes](https://github.com/AtharvRaotole/weave/releases).

## Results

The BFCL GPT-5.4 mini results below are from live Azure runs of `weave-lang` 1.4.1 (commit `4cc0137`, Weave config `recover_v2`), with zero skipped trials. Every comparison used the same model, tools and settings for Weave and native function calling.

![Tasks passed: Weave vs. native function calling](https://raw.githubusercontent.com/AtharvRaotole/weave/main/assets/readme-results.png)

| Workload | Weave vs. native calls |
| --- | --- |
| Fan-out over real services (40 trials, two models) | **40/40 vs. 27/40** passed; **2.1-2.7 s vs. 4.3 s** per task; **0.45-0.50×** the cost |
| BFCL v4 multi-turn, round 9 (60 trials) | GPT-4.1: **38/60 vs. 35/60**. GPT-5.4 mini: **25/60 (41.7%) vs. 25/60 (41.7%)**, a tie (0.0 pp, 95% CI [-13.3, +13.3]) with **15.4% fewer tokens**. The earlier November run was 18/60 vs. 27/60. |
| BFCL round 16 confirmation (326 trials per arm) | **113/326 (34.7%) vs. 89/326 (27.3%)**, **+7.4 pp** (task-resampled 95% CI [+1.5, +13.2] pp, McNemar p = 0.008); empty turns **64 vs. 76**; **15.2% fewer tokens**. By category: `long_context` 31/78 vs. 17/78, `miss_func` 35/134 vs. 24/134, `miss_param` 47/114 vs. 48/114. The gain is significant but still below the preregistered +10.0 pp bar. The earlier November run was 104/326 vs. 92/326. |

Round 15, the held-out long-context round, improved by **10 percentage points** (103/200 vs. 83/200). See the [round 16 rerun results](https://github.com/AtharvRaotole/weave/blob/main/docs/research/round16-v141-results.md) for the full breakdown.

[Run the benchmarks offline](https://github.com/AtharvRaotole/weave/blob/main/docs/benchmarks.md#run-the-local-benchmarks) with scripted planners. The local suite uses temporary databases, Git repositories and a loopback server. Public PyPI lookups and live models have separate opt-ins.

Start with repeated lookups or chained calls. If most turns are one tool call or require a person to intervene, use native calls unless a test on your workflow shows a benefit. [All benchmark rounds, methods and raw results](https://github.com/AtharvRaotole/weave/blob/main/docs/benchmarks.md) · [Paper](https://github.com/AtharvRaotole/weave/blob/main/docs/paper/weave.md)

## How it compares

Native function calling keeps your existing dispatch model; use Weave’s checker alongside it if replay is all you need. The Weave runtime is useful when you want **one static preview before any registered tool runs**, with independent reads scheduled from script dependencies. Its restricted language is not full Python and does not import libraries. A preview is not runtime authorization or rollback.

## Learn more

[Reference](https://github.com/AtharvRaotole/weave/blob/main/docs/reference.md) · [Architecture](https://github.com/AtharvRaotole/weave/blob/main/docs/architecture.md) · [Roadmap](https://github.com/AtharvRaotole/weave/blob/main/ROADMAP.md) · [Contributing](https://github.com/AtharvRaotole/weave/blob/main/CONTRIBUTING.md) · [Report a vulnerability](https://github.com/AtharvRaotole/weave/blob/main/SECURITY.md) · [Citation](https://github.com/AtharvRaotole/weave/blob/main/CITATION.cff)
