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

The results below are live Azure AI Foundry runs of `weave-lang` 1.5.2. Models are `gpt-4.1-2025-04-14` and `gpt-5.4-mini-2026-03-17`. BFCL Weave arms used `recover_v3`. Every comparison used the same model, tools and settings for Weave and native function calling. The BFCL Weave arm also carries a short recovery prompt (`recover_v3`) in its tool description, while the published native arm used BFCL's default prompt. A follow-up ablation gave native function calling the same recovery prompt, as one system message. Raw rows are in `bench/results/v152/` and `bench/results/v152/ablation-native-recover/`.

![Tasks passed: Weave, native function calling, and native function calling with the recovery prompt](https://raw.githubusercontent.com/AtharvRaotole/weave/main/assets/readme-results.png)

| Workload | Weave | Native | Native with the recovery prompt |
| --- | ---: | ---: | ---: |
| Fan-out over real services (40 trials, two models) | **39/40** | 30/40 | not tested |
| BFCL v4 multi-turn, round 9, GPT-4.1 (60 trials) | **47/60** | 33/60 | 42/60 |
| BFCL v4 multi-turn, round 9, GPT-5.4 mini (60 trials) | 37/60 | 24/60 | **40/60** |
| BFCL round 15 long context (200 trials) | **117/200** | 89/200 | 114/200 |
| BFCL round 16 confirmation (326 trials per arm) | 118/326 | 91/326 | **136/326** |
| Enterprise harness (53 cases) | 28 caught statically, 8 caught at runtime, 10 not caught / host, 7 safe path | | |

On BFCL, giving native function calling the same recovery prompt closes most of the published gap. Against native with the prompt, Weave is +8.3 pp on round 9 GPT-4.1, -5.0 pp on round 9 GPT-5.4 mini and +1.5 pp on round 15, and none of these differences is significant. On round 16, native with the prompt is ahead: Weave is -5.5 pp (95% CI -11.3 to +0.3 pp, McNemar p = 0.044), mostly from the missing-function tasks (35/134 vs. 50/134). The prompt alone raises native by 12.5 to 26.7 pp. So these runs do not show Weave passing more BFCL tasks than native function calling with the same prompt.

What holds on BFCL is efficiency on long conversations. On round 15, Weave matches native with the prompt (117/200 vs. 114/200) while using 0.37x the tokens and 0.47x the cost. On the round 16 long-context tasks, Weave passed 36/78 against 33/78 with 0.43x the tokens. The fan-out result and the enterprise evaluation did not use this prompt and are unchanged.

Older rounds stay in the history section of the benchmarks page.

[Run the benchmarks offline](https://github.com/AtharvRaotole/weave/blob/main/docs/benchmarks.md#run-the-local-benchmarks) with scripted planners. The local suite uses temporary databases, Git repositories and a loopback server. Public PyPI lookups and live models have separate opt-ins.

Start with repeated lookups or chained calls. If most turns are one tool call or require a person to intervene, use native calls unless a test on your workflow shows a benefit. [All benchmark rounds, methods and raw results](https://github.com/AtharvRaotole/weave/blob/main/docs/benchmarks.md) · [Paper](https://github.com/AtharvRaotole/weave/blob/main/docs/paper/weave.md)

## How it compares

Native function calling keeps your existing dispatch model; use Weave’s checker alongside it if replay is all you need. The Weave runtime is useful when you want **one static preview before any registered tool runs**, with independent reads scheduled from script dependencies. Its restricted language is not full Python and does not import libraries. A preview is not runtime authorization or rollback.

## Learn more

[Reference](https://github.com/AtharvRaotole/weave/blob/main/docs/reference.md) · [Architecture](https://github.com/AtharvRaotole/weave/blob/main/docs/architecture.md) · [Roadmap](https://github.com/AtharvRaotole/weave/blob/main/ROADMAP.md) · [Contributing](https://github.com/AtharvRaotole/weave/blob/main/CONTRIBUTING.md) · [Report a vulnerability](https://github.com/AtharvRaotole/weave/blob/main/SECURITY.md) · [Citation](https://github.com/AtharvRaotole/weave/blob/main/CITATION.cff)
