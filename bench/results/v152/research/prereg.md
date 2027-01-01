# Preregistration: Weave Long-Context Multi-Turn BFCL Confirmation

**Date:** 2026-12-31
**Branch:** `research/long-context-bfcl`
**Frozen Commit SHA:** `fe387cc057f9f4fb384abd432f55e096319fd75c`

## 1. Final Product & Harness Configuration
All product changes live in `python/weave/` and are general (zero BFCL-specific hacks, zero task-ID special-casing, zero ground-truth leakage):
1. **Write-ledger soft-error fix** (`python/weave/governance.py`): `LedgerGuard` records declared/default soft-error returns (`error_key` or `{"error": "<non-empty str>"}`) as `failed` rather than `committed`, and `MemoryWriteLedger.begin` / `SqliteWriteLedger.begin` allow retrying a `failed` key (verifying write identity) while committed writes still replay and pending/indeterminate writes still fail closed.
2. **Structure-aware `compact_preview()` & `_compact_stdout()`** (`python/weave/agent_tool.py`): Preserves all top-level dict keys and list head/tail/length when formatting large tool results in `WriteGate` pause reports, `[calls]` traces (`bench/bfcl/weave_arm.py`), and oversized `print()` lines (>1,500 chars) under `compact=True`.
3. **Truthful `WriteGate` pause messaging** (`python/weave/agent_tool.py`): Preserves the exact 1.5.0 pause trigger, distinguishes list-choice vs unseen-result reasons truthfully, and gives a clear non-error resume directive.
4. **State-persistence rule & partial-run recovery guidance** (`python/weave/agent_tool.py`): Documents that tool/backend state persists across scripts and turns; on `ToolError`, lists earlier committed calls that must not be repeated and gives an actionable general recovery step.
5. **Harness deserialization & recovery prompt** (`bench/bfcl/weave_arm.py`): `parse_result` unwraps double-encoded JSON stringified containers; `recover_v3` instructs checking earlier turns and available lookup functions before asking the user, and fetching item details when a lookup returns only IDs.

**Exact CLI flags:**
- `--model gpt-5.4-mini-2026-03-17 --effort none`
- `--base-url https://atharvraotole-4504-resource.services.ai.azure.com/openai/v1 --api-key-env AZURE_OPENAI_API_KEY --deployment gpt-5.4-mini`
- `--arms weave,native --repeats 1 --workers 4 --reserve-usd 0.05 --cache-key`
- `--weave-config compact,learned,trace,typecheck,gatechoice,errkey,recover_v3`

## 2. Exact Confirmation Runs (Strictly Held-Out from `@dev40lc`)
Zero scenario-ID overlap with `@dev40lc` (verified by assertion).
1. **Primary — R15 `multi_turn_long_context` (`@lc100r15`, 100 tasks × 2 seeds = 200 pairs):**
   - Run 1a: `--seed 2026 --usd-budget 4.0 --out /workspace/research/confirm_runs --tag=-confirm-r15-rep0`
   - Run 1b: `--seed 2027 --usd-budget 4.0 --out /workspace/research/confirm_runs --tag=-confirm-r15-rep1`
2. **Secondary — R16 `multi_turn_long_context` (`@lc39r16`, 39 tasks × 2 seeds = 78 pairs):**
   - Run 2a: `--seed 2026 --usd-budget 2.0 --out /workspace/research/confirm_runs --tag=-confirm-r16lc-rep0`
   - Run 2b: `--seed 2027 --usd-budget 2.0 --out /workspace/research/confirm_runs --tag=-confirm-r16lc-rep1`

Estimated total confirmation spend: ~$7.70 (hard confirmation ceiling: $16.00; overall ceiling: $36.00; prior dev spend: $3.40).

## 3. Primary Metric & Decision Rule
- **Primary metric:** Paired pass-rate difference `mean(Weave) - mean(Native)` on R15 `@lc100r15` across all 200 trial pairs (seeds 2026 and 2027).
- **Statistical inference:**
  - Task-clustered bootstrap 95% CI (5,000 resamples over the 100 tasks).
  - Exact two-sided McNemar test per seed (100 pairs each) and two-sided paired sign-flip permutation test (10,000 permutations over the 100 task-level mean differences).
- **Decision rule:**
  - **Confirmed win over Native:** 95% CI lower bound > 0 and paired permutation p < 0.05.
  - **Clears R15 +10 pp bar:** point estimate `diff >= +0.10` (+20 net passes / 200 pairs).
  - **Secondary comparisons:** (a) R16 `@lc39r16` (78 pairs) pass-rate difference, 95% CI, token/USD/wall-time reductions; (b) descriptive paired comparison vs same-day 1.5.0 R15 Weave (`96/200`).
  - All results will be reported verbatim regardless of outcome, with zero post-hoc tuning or reruns.

## Addendum, 2026-12-31 19:25 ET: infrastructure abort of R15 rep0
The first launch of confirmation run 1a (R15 `@lc100r15`, seed 2026) was killed when the agent session ended, after 88 of 200 rows. The partial outcomes were not inspected. `bench/bfcl/run.py` cannot resume into an existing output directory (it always creates a new timestamped directory; `--cache-key` is only a prompt-cache routing hint). The partial directory was moved to `/workspace/research/confirm_runs_aborted/`. Run 1a is rerun from scratch with the same preregistered flags, seed, and budget. The aborted run's cost ($1.1424) counts toward the confirmation budget. No configuration, metric, or decision rule changes.
