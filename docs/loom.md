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

### Loom3.1c (opt-in)

Defaults are unchanged. Enabling these flags (bench arm `loom4c`) adds the
mechanisms measured on the locked CLEAN4 set:

| Flag | Default | Behaviour |
| --- | --- | --- |
| `shape_check` | `False` | Block answers whose comma arity does not match `Answer exactly as '<a>,<b>'`. |
| `typed_budget` | `0` | `0` keeps one-shot provenance. `2` allows that many typed challenges per task, then accepts. |
| `lineage_hints` | `False` | Challenge frame quotes the script's last matching read (and bound dict fields). |
| `coerce` | `False` | After the first typed challenge, replace a wrong-field part with the wanted field of the same entity when exactly one candidate exists. |
| `stdlib_hints` | `False` | On unknown names like `Counter`, append a dict-idiom hint in the static-error frame. |

```python
loom = weave.Loom(
    [get_customer],
    shape_check=True,
    typed_budget=2,
    lineage_hints=True,
    coerce=True,
    stdlib_hints=True,
)
```

Counterfactual retirement (sensitivity checks over the memo before commit) was
measured in research and did **not** improve pass rate on the CLEAN suites; it is
not shipped.

## Ablations

`bench/v4` modes (see `bench/v4/loom_arm.py`):

| mode | meaning |
| --- | --- |
| `loom` | full product path (defaults) |
| `loom4c` | Loom3.1c flags above |
| `loom_bare` | Weave runtime + plain-text channel only (no repair, fold, buffer, grounding, provenance) |
| `loom_norepair` / `loom_nofold` / `loom_nobuffer` / `loom_noground` / `loom_noprovenance` | one feature off |

Research takeaway: on CLEAN3 (11 local models) the plain-text channel is the
main win — `loom_bare` ties `loom` on most models, and native tool calling is
near zero. Loom3.1c (`loom4c`) is the first locked-set gain over that harness,
on CLEAN4 with three local models; no frontier runs yet.

## Reproduce (local Ollama)

Suites `clean` … `clean4` are frozen Loom eval sets (21 tasks each: 7 families ×
3 seeds). Manifest hashes:

| suite | hash | seeds | notes |
| --- | --- | --- | --- |
| **clean** | `7d659f4b16950a3a` | 901–903 | primary held-out for Loom |
| clean2 | `33858eb798b0eeda` | 911–913 | fresh seeds |
| clean3 | `58db57313f76f04a` | 921–923 | doubled sizes |
| **clean4** | `7ec26e1164794015` | 931–933 | doubled sizes; Loom3.1c locked set |

```bash
# install + build
pip install -e .
# Ollama with an OpenAI-compatible endpoint on :11434
ollama pull qwen2.5:7b   # or any chat model you want to measure
export OLLAMA_KEY=ollama
export WEAVE_BENCH_LIVE=1

python -m bench.v4.run --allow-live --provider ollama --model qwen2.5:7b \
  --suite clean4 --modes loom4c,loom,loom_bare,native,weave \
  --repeats 1 --latency-ms 0 --max-tokens 1200 --temperature 0 \
  --workers 1 --out bench/results/loom
```

Offline oracle check (no model):

```bash
python -m bench.v4.run --mock --suite clean4 --modes loom,loom_bare,loom4c --repeats 1 --latency-ms 0
```

Do not paste pass rates into the README unless they come from a committed file
under `bench/results/`. Cite the run directory.

## Measured in this tree

### CLEAN4 locked set (3 local models)

Directory: `bench/results/loom/pro-clean4` (suite hash `7ec26e1164794015`).

| model | loom4c | loom3 | loom_bare |
| --- | ---: | ---: | ---: |
| qwen2.5:7b | **21/21** | 19/21 | 16/21 |
| llama3.1:8b | **21/21** | 18/21 | 18/21 |
| gemma3:12b | **21/21** | 19/21 | 17/21 |

Wilson CIs and McNemar (exact, two-sided) are in that directory's README.
Discordant counts are small (n=21); point estimates favour `loom4c`.

### CLEAN3 (11 open models)

Directory: `bench/results/loom/pro-clean3`. `loom_bare` ties `loom` on most
models. Native / `WeaveTool` stay near 0. Gemma3 `native` and `weave` are
HTTP 400 on every trial (no Ollama tool calling) and must not be scored as 0.

### Earlier 1.5B CPU smoke

Run directory: `bench/results/loom/20261201T041143Z-clean-ollama-qwen2.5_1.5b`
(suite `clean` hash `7d659f4b16950a3a`): Loom 8/21, native 0/21, WeaveTool 0/21.
