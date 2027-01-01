#!/usr/bin/env bash
# Final re-run of every model benchmark in the whitepaper. Sequential, detached.
# R16 seed 2027 dropped: sum of 1.5x caps for all 12 runs is about $23.9 > $16 hard cap.
set -uo pipefail
export WEAVE_BENCH_LIVE=1
export WEAVE_BENCH_NET=1
export PYTHONPATH=/workspace/weave-review
PY=/workspace/bench-current/venv/bin/python
OUT=/workspace/bench-current
BASE="https://atharvraotole-4504-resource.services.ai.azure.com/openai/v1"
CFG="compact,learned,trace,typecheck,gatechoice,errkey,recover_v3"
HARD=16.00
LEDGER=$OUT/spend.md
cd /workspace/weave-review

echo "HEAD $(git rev-parse HEAD) $(date)"
echo "=== VERIFY WEAVE VERSION ==="
$PY -c "import weave, bench.bfcl.run, bench.bfcl.weave_arm; print('weave:', weave.__version__, weave.__file__); print('harness:', bench.bfcl.run.__file__)" || exit 1
$PY -c "import weave, sys; sys.exit(0 if 'site-packages' in weave.__file__ else 1)" || { echo "ABORT wrong weave"; exit 1; }

SPENT=0
N=9
declare -a ROWS=()

ledger() {
  {
    echo "# Benchmark spend ledger"
    echo
    echo "Hard cap for this set: \$16.00 list price. Updated $(date '+%Y-%m-%d %H:%M %Z')."
    echo
    echo "| # | Run | Earlier estimate | Cap | Actual | Cumulative |"
    echo "|---|---|---:|---:|---:|---:|"
    for r in "${ROWS[@]}"; do echo "$r"; done
    echo
    echo "Cumulative actual: \$${SPENT}"
    echo
    echo "Dropped for budget: R16 lc/mp/mf seed 2027 (earlier cost estimate \$0.9504 / \$0.8183 / \$1.1035; 1.5x caps \$1.45 / \$1.25 / \$1.70)."
  } > "$LEDGER"
}

# run_step idx name cap expected outdir_parent tag cmd...
run_step() {
  local idx="$1" name="$2" cap="$3" exp="$4" parent="$5" tag="$6"; shift 6
  echo "=== [$idx/$N] $name ==="
  local remaining
  remaining=$(python3 -c "print(round($HARD - $SPENT, 4))")
  local use
  use=$(python3 -c "print(min($cap, $remaining))")
  if python3 -c "import sys; sys.exit(0 if $remaining < 1.1*$exp else 1)"; then
    echo "SKIP $name: remaining \$$remaining < 1.1 x expected \$$exp"
    ROWS+=("| $idx | $name | $exp | $cap | skipped | $SPENT |")
    ledger
    return
  fi
  if python3 -c "import sys; sys.exit(0 if $use < $cap else 1)"; then
    echo "NOTE $name: cap lowered from \$$cap to \$$use to respect the \$$HARD hard cap"
  fi
  mkdir -p "$parent"
  local before
  before=$(ls -d "$parent"/*/ 2>/dev/null | sort | tr '\n' ' ')
  if [ "$idx" -le 2 ]; then
    "$@"
  else
    "$@" --usd-budget "$use"
  fi
  local rc=$?
  local dir
  dir=$(ls -dt "$parent"/*"$tag"*/ 2>/dev/null | head -1)
  local cost=0 rows=0
  if [ -n "$dir" ]; then
    read cost rows < <(python3 $OUT/spend_of.py "$dir")
  fi
  SPENT=$(python3 -c "print(round($SPENT + $cost, 4))")
  echo "step $name exit=$rc dir=$dir cost=\$$cost rows=$rows cumulative=\$$SPENT $(date)"
  ROWS+=("| $idx | $name | $exp | $use | $cost ($rows rows, rc=$rc) | $SPENT |")
  ledger
}

MINI="--allow-live --model gpt-5.4-mini-2026-03-17 --effort none --base-url $BASE --api-key-env AZURE_OPENAI_API_KEY --deployment gpt-5.4-mini --arms weave,native --repeats 1 --workers 4 --reserve-usd 0.05 --cache-key"

run_step 1 "confirm9 GPT-4.1 workers=4" 0.45 0.2738 "$OUT/confirm9" "current-azure" \
  $PY $OUT/run_v4_azure.py --allow-live --provider openai --model gpt-4.1-2025-04-14 \
  --temperature 0.0 --max-tokens 4096 --suite confirm9 --modes weave_compact,native \
  --repeats 2 --latency-ms 0.0 --workers 4 --token-budget 600000 --seed 2026 \
  --out "$OUT/confirm9" --tag=-current-azure

run_step 2 "confirm9 GPT-5.4 mini workers=4" 0.30 0.1567 "$OUT/confirm9" "current-azure-w4" \
  $PY $OUT/run_v4_azure.py --allow-live --provider openai --model gpt-5.4-mini-2026-03-17 \
  --effort low --max-tokens 4096 --suite confirm9 --modes weave_compact,native \
  --repeats 2 --latency-ms 0.0 --workers 4 --token-budget 600000 --seed 2026 \
  --out "$OUT/confirm9" --tag=-current-azure-w4

run_step 3 "BFCL R9 GPT-4.1 (mtb60r9)" 4.00 2.6455 "$OUT/r9-gpt41" "current-r9-mtb60" \
  $PY -m bench.bfcl.run --allow-live --model gpt-4.1-2025-04-14 --temperature 0.001 \
  --category multi_turn_base --base-url "$BASE" --api-key-env AZURE_OPENAI_API_KEY --deployment gpt-4.1 \
  --tasks @mtb60r9 --arms weave,native --repeats 1 --workers 4 --reserve-usd 0.08 --seed 2026 \
  --weave-config "$CFG" --cache-key --out "$OUT/r9-gpt41" --tag=-current-r9-mtb60

run_step 4 "BFCL R9 GPT-5.4 mini (mtb60r9)" 1.40 0.9025 "$OUT/r9-gpt54mini" "current-r9-mtb60" \
  $PY -m bench.bfcl.run $MINI --category multi_turn_base --tasks @mtb60r9 --seed 2026 \
  --weave-config "$CFG" --out "$OUT/r9-gpt54mini" --tag=-current-r9-mtb60

run_step 5 "BFCL R15 rep0 (lc100r15, seed 2026)" 4.60 3.0596 "$OUT/r15" "current-r15-rep0" \
  $PY -m bench.bfcl.run $MINI --category multi_turn_long_context --tasks @lc100r15 --seed 2026 \
  --weave-config "$CFG" --out "$OUT/r15" --tag=-current-r15-rep0

run_step 6 "BFCL R15 rep1 (lc100r15, seed 2027)" 4.40 2.9328 "$OUT/r15" "current-r15-rep1" \
  $PY -m bench.bfcl.run $MINI --category multi_turn_long_context --tasks @lc100r15 --seed 2027 \
  --weave-config "$CFG" --out "$OUT/r15" --tag=-current-r15-rep1

run_step 7 "BFCL R16 lc rep0 (lc39r16, seed 2026)" 1.55 1.0081 "$OUT/r16" "current-r16-lc-rep0" \
  $PY -m bench.bfcl.run $MINI --category multi_turn_long_context --tasks @lc39r16 --seed 2026 \
  --weave-config "$CFG" --out "$OUT/r16" --tag=-current-r16-lc-rep0

run_step 8 "BFCL R16 mp rep0 (mp57r16, seed 2026)" 1.30 0.8623 "$OUT/r16" "current-r16-mp-rep0" \
  $PY -m bench.bfcl.run $MINI --category multi_turn_miss_param --tasks @mp57r16 --seed 2026 \
  --weave-config "$CFG" --out "$OUT/r16" --tag=-current-r16-mp-rep0

run_step 9 "BFCL R16 mf rep0 (mf67r16, seed 2026)" 1.80 1.1925 "$OUT/r16" "current-r16-mf-rep0" \
  $PY -m bench.bfcl.run $MINI --category multi_turn_miss_func --tasks @mf67r16 --seed 2026 \
  --weave-config "$CFG" --out "$OUT/r16" --tag=-current-r16-mf-rep0

echo "ALL DONE $(date) cumulative=\$$SPENT"
