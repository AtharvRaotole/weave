#!/usr/bin/env bash
# Preregistered confirmation runs, sequential, frozen commit fe387cc.
set -uo pipefail
export WEAVE_BENCH_LIVE=1
export PYTHONPATH=/workspace/weave-review/python:/workspace/weave-review
PY=/workspace/bench-earlier/venv/bin/python
BASE="https://atharvraotole-4504-resource.services.ai.azure.com/openai/v1"
OUT=/workspace/research/confirm_runs
cd /workspace/weave-review

HEAD=$(git rev-parse HEAD)
if [ "$HEAD" != "fe387cc057f9f4fb384abd432f55e096319fd75c" ]; then
  echo "ABORT: HEAD is $HEAD, expected fe387cc"; echo "FAILED head mismatch" > /workspace/research/confirm_runs/FAILED; exit 1
fi
if [ -n "$(git status --porcelain)" ]; then
  echo "ABORT: working tree dirty"; git status --porcelain; echo "FAILED dirty tree" > /workspace/research/confirm_runs/FAILED; exit 1
fi
echo "HEAD $HEAD clean, start $(date)"
$PY -c "import weave; print('weave', weave.__version__, weave.__file__)"

COMMON="--allow-live --model gpt-5.4-mini-2026-03-17 --effort none --base-url $BASE --api-key-env AZURE_OPENAI_API_KEY --deployment gpt-5.4-mini --arms weave,native --repeats 1 --workers 4 --reserve-usd 0.05 --cache-key --weave-config compact,learned,trace,typecheck,gatechoice,errkey,recover_v3"

run_one() {
  local label="$1"; shift
  echo "=== $label start $(date) ==="
  $PY -m bench.bfcl.run $COMMON "$@"
  local rc=$?
  echo "=== $label exit=$rc $(date) ==="
  if [ $rc -ne 0 ]; then echo "FAILED $label rc=$rc" > /workspace/research/confirm_runs/FAILED; exit $rc; fi
}

run_one "R15 rep0 seed 2026" --category multi_turn_long_context --tasks @lc100r15 --usd-budget 4.0 --seed 2026 --out "$OUT" --tag=-confirm-r15-rep0
run_one "R15 rep1 seed 2027" --category multi_turn_long_context --tasks @lc100r15 --usd-budget 4.0 --seed 2027 --out "$OUT" --tag=-confirm-r15-rep1
run_one "R16 lc rep0 seed 2026" --category multi_turn_long_context --tasks @lc39r16 --usd-budget 2.0 --seed 2026 --out "$OUT" --tag=-confirm-r16lc-rep0
run_one "R16 lc rep1 seed 2027" --category multi_turn_long_context --tasks @lc39r16 --usd-budget 2.0 --seed 2027 --out "$OUT" --tag=-confirm-r16lc-rep1

echo "ALL FOUR DONE $(date)"
touch /workspace/research/confirm_runs/DONE
