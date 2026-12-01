# Loom

Loom is an opt-in agent layer on top of Weave's runtime. The model writes a Weave
script as **plain text** in its reply (a fenced ` ```python ` block, or unfenced
code that calls your tools). Loom extracts it, runs it on Weave, and — across
retries — memoises reads, buffers irreversible writes until a clean finish, and
returns a short frame that points at the failing line.

`WeaveTool` is unchanged. Use Loom when the host model is weak at putting a whole
script inside a JSON tool-call argument (common with small / open weights via
Ollama). Strong models that already emit clean `run_weave` calls can keep using
`WeaveTool`.

## Quick use

```python
import weave

@weave.declare(effect="read", arity=1)
def get_stock(sku: str) -> dict:
    """On-hand units."""
    return {"sku": sku, "on_hand": 10}

loom = weave.Loom([get_stock])

def complete(messages, hot=False):
    # Any OpenAI-compatible / Anthropic / Gemini / Ollama client works.
    # Return (assistant_text, usage_dict_or_None).
    ...

result = loom.solve("How many units of SKU-1?", complete=complete)
print(result.answer, result.tokens, len(result.attempts))
```

Or pass an OpenAI-compatible SDK client:

```python
result = loom.solve(task, client=openai_client, model="gpt-4.1-mini")
```

`loom.as_tool()` returns a `WeaveTool` whose functions share Loom's read memo and
store buffer, for hosts that still want a JSON tool schema.

## What it does

| Piece | Behaviour |
| --- | --- |
| Plain-text channel | No tool schema in the request. Extract fenced code, unterminated fences, or (lenient) unfenced Python that calls a tool / `answer`. |
| Repair | Optional: reflow one-line compounds, drop imports, rewrite `while`, split `:=`, initialise accumulators, check-driven fixes from Weave's static check. |
| Read memo | `(tool, canonical args) → result`. Re-plans never repeat a completed read. |
| Store buffer | Irreversible writes are acknowledged during the script and committed in order only after a clean `answer(...)`. A fault leaves the world untouched; identical writes across re-plans run once. |
| Precise frames | Next prompt is system + task + last script + frame (faulting line, short error, what already ran). Context stays O(script + frame). |
| Provenance typing | If the task text names a schema field (`name`, …) and an answer part equals a different field from the memo (e.g. an id), retirement is blocked with that fact. |

Counterfactual retirement (sensitivity checks over the memo before commit) was
measured in research and did **not** improve pass rate on the CLEAN suites; it is
not shipped.

## Ablations

`bench/v4` modes (see `bench/v4/loom_arm.py`):

| mode | meaning |
| --- | --- |
| `loom` | full path |
| `loom_bare` | Weave runtime + plain-text channel only (no repair, fold, buffer, grounding, provenance) |
| `loom_norepair` / `loom_nofold` / `loom_nobuffer` / `loom_noground` / `loom_noprovenance` | one feature off |

Research hypothesis to falsify: most of the gain vs native/`WeaveTool` on small
open models is the plain-text channel (`loom_bare` ≈ `loom`). Runtime guarantees
and provenance help on specific failure modes (duplicate writes, id-vs-name).

## Reproduce (local Ollama)

Suites `clean`, `clean2`, `clean3` are frozen Loom eval sets (21 tasks each: 7
families × 3 seeds). Manifest hashes:

| suite | hash | seeds | notes |
| --- | --- | --- | --- |
| **clean** | `7d659f4b16950a3a` | 901–903 | primary held-out for Loom |
| clean2 | `33858eb798b0eeda` | 911–913 | fresh seeds |
| clean3 | `58db57313f76f04a` | 921–923 | doubled sizes |

```bash
# install + build
pip install -e .
# Ollama with an OpenAI-compatible endpoint on :11434
ollama pull qwen2.5:7b   # or any chat model you want to measure
export OLLAMA_KEY=ollama
export WEAVE_BENCH_LIVE=1

python -m bench.v4.run --allow-live --provider ollama --model qwen2.5:7b \
  --suite clean --modes loom,loom_bare,native,weave \
  --repeats 1 --latency-ms 0 --max-tokens 1200 --temperature 0 \
  --workers 1 --out bench/results/loom
```

Offline oracle check (no model):

```bash
python -m bench.v4.run --mock --suite clean --modes loom,loom_bare --repeats 1 --latency-ms 0
```

Do not paste pass rates into the README unless they come from a committed file
under `bench/results/`. Cite the run directory.

## Measured in this tree (CPU Ollama)

Run directory: `bench/results/loom/20261201T041143Z-clean-ollama-qwen2.5_1.5b`
(commit `6cfbaba`, suite `clean` hash `7d659f4b16950a3a`, temperature 0, max_tokens 1200,
latency 0, one repeat, local Ollama `qwen2.5:1.5b` on CPU).

| arm | passed | mean turns | mean tokens |
| --- | ---: | ---: | ---: |
| loom | **8/21** | 6.00 | 7070 |
| native | 0/21 | 1.67 | 1711 |
| weave (`WeaveTool`) | 0/21 | 1.00 | 1060 |

Loom-only wins vs native: 8; native-only: 0. Loom passed every `fanout_sum` and
`partial_failure` trial (3/3 each); `chain` / `triage` / `notify_gold` stayed at 0/3
on this 1.5B model. Larger models (e.g. Qwen2.5 7B) are expected to do better; re-run
the command above with `--model qwen2.5:7b` and commit the new `bench/results/` tree
before citing those numbers.
