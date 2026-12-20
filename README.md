<p align="center">
  <img src="assets/weave-mark.svg" alt="" width="72" height="72">
</p>

# Weave

**Review your agent’s tool calls before they run. Turn mistakes into regression tests.**

[![CI](https://github.com/AtharvRaotole/weave/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/AtharvRaotole/weave/actions/workflows/ci.yml)
[![PyPI](https://img.shields.io/pypi/v/weave-lang)](https://pypi.org/project/weave-lang/)
[![MIT license](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

**[Try the interactive demo](https://atharvraotole.github.io/weave/demo/)** · [Runtime playground](https://atharvraotole.github.io/weave/#review) · [Python quickstart](#quickstart) · [Integrations](#works-with) · [Benchmarks](docs/benchmarks.md)

An agent says “Report queued.” Did it send the private report to the requester or to the whole team? The tool name and final answer can be identical. The recipient argument is what matters.

- **Test an agent you already have.** Compare recorded tool calls with reviewed expectations: the tool, arguments, order and number of calls. Start in CI without changing your model, agent framework or runtime.
- **Review before dispatch.** For tools you run through Weave, its Rust runtime checks an agent’s script, previews the calls and potential writes, and lets your app approve or reject the plan. It can run independent reads concurrently.

## Watch Weave in 20 seconds

See how Weave lets you review a tool call before it runs, then turn a mistake into a regression test. The send is simulated.

<img src="assets/launch-film.gif" alt="Silent animated preview of the Weave launch film: a private report is proposed for the whole team instead of the requester, the plan preview shows the proposed recipient before anything runs, the write is denied, and the mistake becomes a regression test" width="800">

The animation above plays silently in the README. [Watch the narrated video with sound](https://github.com/user-attachments/assets/ac64331e-a6ac-4285-b3b8-dc86ebb852c1) · [Try it yourself](https://atharvraotole.github.io/weave/demo/)

## Quickstart

Use the published Python package in a fresh environment with CPython 3.9–3.13. This example calls only a local mock. No model, credentials or Slack connection is needed.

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

The preview identifies `send_report` and the proposed recipient. Rejecting the plan prevents the mock from running. [Try the longer example](examples/plan_preview.py) to see independent reads run in parallel after you remove a proposed write.

### Install

The package is called `weave-lang` and imports as `weave`. It shares that import name with the unrelated W&B package; keep them in separate environments. Prebuilt wheels cover CPython 3.9–3.14 on Linux (x86_64/aarch64), macOS (Apple Silicon/Intel), and Windows (x64); see [install options](docs/getting-started.md#install).

## Turn a bad tool call into a test

[Open the regression demo](https://atharvraotole.github.io/weave/regressions/) or [download the offline example](https://atharvraotole.github.io/weave/regressions/weave-regression.zip). Inside the ZIP, run `python test_report.py`: it fails because the planner sends a private report to the team. Apply the fix shown in `report_agent_fixed.py` and rerun the same test. It passes against the original approved recipient.

### Save failures during an evaluation

With a [source build](CONTRIBUTING.md#building-and-testing), wrap an importable offline planner in your evaluation loop. This example uses the [sample planner](examples/regression_demo/report_agent.py).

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

A wrong recipient raises an assertion and saves a test. Run `python -m pytest -q regressions` after fixing the planner. The test reruns the planner with the original request and reviewed expectation. Keep those files private. Use `await acheck_agent(...)` for async planners. [Run the full example](docs/regressions.md) with `weave-lang>=1.4.0`, a checkout, or the offline ZIP.

### Check a batch of recordings

From a checkout, run the standalone checker with the Python standard library:

```sh
python python/weave/callcheck.py --batch examples/recordings/approved.jsonl examples/recordings/candidate.jsonl
```

The bundled data reports **1 matched, 2 changed** (exit code 3). Case IDs match across files; call order and arguments still matter within a case. See [recording formats, CI exit codes and how to export a regression test](docs/regressions.md#check-a-batch-of-recordings).

## See the plan before anything runs

Weave checks a restricted Python-like script against tools registered by the host. The plan shows call sites, declared effects, count bounds, dependencies and known write targets. If the recipient depends on a tool result, the plan shows that dependency rather than guessing. A rejected plan runs no tools.

Weave does not verify whether a tool marked as read-only actually writes, and it cannot undo an external side effect. Keep authentication, authorization and idempotency in your host and downstream systems. See the [threat model and deployment checklist](docs/production.md).

## Production governance and SDKs

Python governance APIs (`weave-lang` 1.4.0) are published on PyPI; the standalone Rust binaries (`weave`, `weave-mcp`), TypeScript SDK (`@weave-lang/sdk`), and Dockerfile build from this repository.

| Capability | Start here |
| --- | --- |
| Pre-execution policy, HMAC approval receipts, and policy digests | [Governance](docs/governance.md) · `weave policy check` / `digest` · `weave receipt sign` / `verify` in [CLI](docs/cli.md) |
| Standalone Rust `weave` CLI (SARIF 2.1.0 for CI) | [CLI](docs/cli.md) · [composite GitHub Action](action.yml) |
| `weave-mcp --http` Streamable HTTP (bearer auth, Origin checks, rate limits, probes, metrics, `SIGHUP` policy reload) | [HTTP MCP](docs/mcp-http.md) · [deployment](docs/deployment.md) · [Dockerfile](Dockerfile) |
| Zero-dependency TypeScript client `@weave-lang/sdk` | [TypeScript SDK](sdk/typescript/README.md) (checkout only; **not on npm**) |
| Tamper-evident audit logs and external head/checkpoint anchors | [CLI audit](docs/cli.md) · [HTTP MCP audit flags](docs/mcp-http.md) · [deployment](docs/deployment.md) |

## Works with

| Your stack | Start here |
| --- | --- |
| OpenAI Chat Completions, Responses and Agents SDK | [Python integration recipes](docs/getting-started.md) |
| LangChain and LangGraph | [LangGraph review example](examples/langgraph_review.py) |
| MCP desktop and IDE clients | [Separate `weave-mcp` binary](docs/getting-started.md#recipe-3-an-mcp-client-through-weave-mcp) · [Glama listing](https://glama.ai/mcp/servers/AtharvRaotole/weave) |
| Rust and shell | [Runtime](docs/runtime.html) · [CLI](docs/cli.md) |
| Anthropic Messages, Pydantic AI and Google ADK | [Anthropic recipe](docs/getting-started.md#anthropic-messages) · [Python bridge](docs/bridge.md) (source build) |
| TypeScript and other remote MCP clients | [TypeScript SDK](sdk/typescript/README.md) · [Streamable HTTP](docs/mcp-http.md) (checkout; SDK not on npm) |

### Connect an OpenAI model

[Use the OpenAI integration recipe](docs/getting-started.md#recipe-2-give-a-model-one-tool) to connect a model. Unlike the quickstart above, live model calls can incur charges.

Python **v1.4.0** ships plan preview, the `WeaveTool(approve=...)` hook, [plan-level policy and signed approvals](docs/governance.md), and [OpenTelemetry tracing](docs/observability.md). See [deployment options for the Streamable HTTP listener](docs/deployment.md) and the [release notes](https://github.com/AtharvRaotole/weave/releases).

## Results

Prior preregistered comparisons used the same models, tools and settings for Weave and native function calling. They are not measurements of the current checkout.

![Bar chart of tasks passed in prior preregistered comparisons, Weave vs. native function calling. Fan-out over real services, round 9, two models: Weave 40/40 (100.0%), native 27/40 (67.5%). BFCL v4 multi-turn, round 9, GPT-4.1: Weave 38/60 (63.3%), native 35/60 (58.3%). BFCL v4 multi-turn, round 9, GPT-5.4 mini: Weave 18/60 (30.0%), native 27/60 (45.0%), fewer with Weave. BFCL held-out long context, round 15, GPT-5.4 mini: Weave 103/200 (51.5%), native 83/200 (41.5%). BFCL fresh confirmation, round 16, GPT-5.4 mini: Weave 104/326 (31.9%), native 92/326 (28.2%); round 16 did not confirm round 15. These are earlier runs, not measurements of the current checkout.](assets/readme-results.png)

| Workload | Weave vs. native calls |
| --- | --- |
| Fan-out over real services (40 trials, two models) | **40/40 vs. 27/40** passed; **2.1–2.7 s vs. 4.3 s** per task; **0.45–0.50×** the cost |
| BFCL v4 multi-turn, round 9 | GPT-4.1: **38/60 vs. 35/60**. GPT-5.4 mini: **18/60 vs. 27/60**, a significant decline. |
| BFCL held-out long context, then fresh confirmation | Round 15 improved by **10 percentage points**; round 16 **did not confirm** the improvement. Committed traces also show Weave harness and prompt issues; their effect on those scores has not been remeasured. |

[Run the benchmarks offline](docs/benchmarks.md#run-the-local-benchmarks) with scripted planners. The local suite uses temporary databases, Git repositories and a loopback server. Public PyPI lookups and live models have separate opt-ins.

Start with repeated lookups or chained calls. If most turns are one tool call or require a person to intervene, use native calls unless a test on your workflow shows a benefit. [All benchmark rounds, methods and raw results](docs/benchmarks.md) · [Paper](docs/paper/weave.md)

## How it compares

Native function calling keeps your existing dispatch model; use Weave’s checker alongside it if replay is all you need. The Weave runtime is useful when you want **one static preview before any registered tool runs**, with independent reads scheduled from script dependencies. Its restricted language is not full Python and does not import libraries. A preview is not runtime authorization or rollback.

## Learn more

[Reference](docs/reference.md) · [Architecture](docs/architecture.md) · [Roadmap](ROADMAP.md) · [Contributing](CONTRIBUTING.md) · [Report a vulnerability](SECURITY.md) · [Citation](CITATION.cff)
