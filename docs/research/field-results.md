# When to ask the model, when to ask the user

We tested two separate decisions. First, can a script choose better follow-up
questions than a model? Second, when can a host skip model-based tool selection?
These experiments used local models and isolated actions. We have evidence of
faster **batch selection** and fewer unnecessary questions. We have no evidence
that Weave beats the strongest accuracy baseline across tasks.

## Selecting one tool from a real request

On 160 distinct tool sets sampled from [BFCL v4 live multiple](https://github.com/ShishirPatil/gorilla/tree/main/berkeley-function-call-leaderboard/bfcl_eval/data),
the best direct model chose the correct function 147 times. The
[selective router](../routing.md) matched that total with 38 generative calls.
It accepted a suggestion only when BM25 and EmbeddingGemma had the same unique
winner and its cosine lead was at least 0.02. It deferred to the specified
selector otherwise. Six of the 122 shortcuts were wrong. Relative to direct
Qwen, the shortcuts corrected three choices and spoiled three others.

| Method | Right name out of 160 | Generative selections |
| --- | ---: | ---: |
| BM25 | 123 | 0 |
| EmbeddingGemma alone | 142 | 0 |
| Reciprocal rank fusion | 132 | 0 |
| Llama 3.2 3B | 120 | 160 |
| Agreement only, then Llama | 143 | 32 |
| Weave, then Llama | 145 | 38 |
| Qwen3 1.7B | 147 | 160 |
| Agreement only, then Qwen | 143 | 32 |
| Weave, then Qwen | 147 | 38 |
| LangChain selector with Qwen | 111 | 160 |
| Weave, then LangChain selector | 139 | 38 |

The [primary comparison](route-protocol.md) passed its efficiency threshold.
Weave with Qwen saved 76.9% of generative input and output tokens, with a
paired accuracy difference of 0.0 percentage points and 95% bootstrap interval
from −3.1 to +3.1. It missed the accuracy superiority threshold. With the
[additional controls](route-transfer-protocol.md) the gain over direct Llama
was +15.6 points (95% interval +10.0 to +21.9). Llama with the router was
still two choices behind direct Qwen. See the [numerical records](../../bench/results/field-routing/rows.jsonl)
and [paired analysis](../../bench/results/field-routing/summary.json).

The [middleware comparison](selector-protocol.md) ran the real
[LangChain LLMToolSelectorMiddleware](https://reference.langchain.com/python/langchain/agents/middleware/tool_selection/LLMToolSelectorMiddleware)
1.6.0 with `max_tools=1`. Its default prompt asks for a list of names and
its structured output schema carries tool descriptions. Our direct prompt
places descriptions in the text and constrains the answer to one index.
How the backend presents the schema can affect what the model sees.
Comparing the two prompts mixes those effects. Keeping LangChain as the
fallback isolates the change more closely. The paired replay improved by
17.5 points over the standalone selector (95% interval +10.6 to +24.4).
The gap from Weave with Qwen to the best expanded control was zero
(−3.1 to +1.9). See [selector measurements](../../bench/results/field-routing/selector.json).
This comparison says nothing about LangChain agent quality in general.

### Timed repeat

We repeated both Qwen arms from unloaded models on an Apple M3 with 8 GB.
The clock included HTTP, model loading, embedding each query and its tool
descriptions, lexical scoring and all model calls. We finished the embedding
pass before starting generation. Each arm reproduced all 160 of its original
choices. This is one fixed-order local batch, with shared host caches possible.
It does not measure interactive latency, energy or provider billing.

| [Measured batch](../../bench/results/field-routing/timing.json) | Seconds | Generative tokens | Embedding tokens | Correct |
| --- | ---: | ---: | ---: | ---: |
| Weave with Qwen | 38.10 | 9,363 | 37,515 | 147 |
| Direct Qwen | 103.33 | 40,599 | 0 | 147 |

The batch finished in 63.1% less time. Embedding adds real work and the
two tokenizers are different. Do not read the generative savings as a
reduction in all tokens. See the [timing protocol](route-timing-protocol.md).

This is a custom **function name only** task on single-message requests
with one ground-truth function and 2–10 candidates. No BFCL tools were
called. We did not score arguments, refusal, multi-step execution or the
official leaderboard. We did not publish public users' messages.
The paired analyses resample 160 whole tool sets. Results share templates
and models, and pretraining exposure is unknown.

## Choosing questions under a limit

Two local LangGraph agents each ran 57 workflows, with 429 model calls.
The agents looked up a catalog, chose a policy and asked up to two questions
about a preselected target. We then replayed each chosen plan over all
possible targets. The 3,204 paths are related branches of 114 runs.
We authored six request templates and scripted the answers. The data came
from 39 [Sierra retail catalogs](https://github.com/sierra-research/tau-bench)
and 18 public releases from the [PyPI JSON API](https://docs.pypi.org/api/json/).
The package task looks for published wheels grouped by ABI, OS family and
architecture. It does not infer [installation compatibility](https://packaging.python.org/en/latest/specifications/platform-compatibility-tags/).
This is a new workload, separate from the official tau-bench tasks.

| [All paths](../../bench/results/field/summary.json) | Mean workflow resolution | Questions across branches |
| --- | ---: | ---: |
| Bounded Weave | 35.79% | 5,104 |
| Prior exact tree cut off at two | 35.79% | 5,504 |
| Greedy EC² | 33.93% | 5,075 |
| Action entropy | 34.11% | 5,042 |
| Immediate resolution | 34.07% | 5,040 |

The [primary test](field-protocol.md) missed its five-point threshold.
Both exact approaches got the same resolution fraction on every workflow.
The bounded tree asked 400 fewer questions. Mean resolution was 38.80% for
Qwen and 32.78% for Llama, 36.40% for retail and 34.46% for PyPI. The
scorer checked the bounded optimum by independent enumeration.

On the [single target per agent run](../../bench/results/field/targets.json),
the bounded tree resolved 45/114, compared with 28/114 when models asked
their own questions. That is 17 gains and no losses, +14.9 points.
A secondary paired interval resampling workflows within domains was +8.8
to +21.9 points. Qwen improved from 15 to 23, Llama from 13 to 22.
The prior exact tree also resolved 45. The model questions consumed
82,722 additional generative tokens. Deterministic follow-ups need no
model call once the plan and candidate records are available.

**A wrong plan can still produce a unanimous proposal.** The agents selected
113 correct catalogs but only 61 correct policies. Just 60 runs got both.
The bounded solver produced 380 wrong action proposals across branches.
An evaluator with access to the reference intent blocked these and also
held invalid plans with coincidentally correct actions. We observed 1,105
correct SQLite inserts for this solver and zero wrong inserts. This is
evidence about a test harness with a reference guard. Real hosts need
their own independent validation. No external writes took place.

### Combining the changes

In an [exploratory replay](field-transfer-protocol.md) we kept each agent's
catalog selection and used the same fixed router to choose among the three
workflow descriptions, rebuilding each bounded tree. On the original hidden
targets the router improved 45 to 59 correct resolutions, with 16 gains and
two losses. BM25 alone resolved 49 and embedding alone resolved **77**.
The simplest semantic choice worked best here. These six known templates
are too narrow to select a production policy. See [both models](../../bench/results/field/transfer.json).

## What to try next

Keep both features opt-in. Evaluate each catalog in shadow mode against
a simple embedding baseline and the host's current selector. Before any
rollout, evaluate new domains, requests with no matching tool, multi-tool
requests and full argument correctness, including the exact write target.
Track changes from right to wrong separately and require the usual approval
for every write. A useful next test would hold out entire tool families,
use independently authored requests and measure actual interactive latency.

[Reproduction instructions](../../bench/field/README.md) include an offline
verifier, the local inference commands and the source snapshots. Read the
[field run](../../bench/results/field/run.json) and
[routing run](../../bench/results/field-routing/run.json) for versions and digests.
