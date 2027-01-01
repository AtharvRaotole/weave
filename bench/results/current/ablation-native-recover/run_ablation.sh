#!/usr/bin/env bash
# Native + RECOVER_V3 fairness ablation. Native arm only; published Weave rows are reused.
set -uo pipefail
export WEAVE_BENCH_LIVE=1
A=/workspace/bench-current/ablation_native_recover
cd $A/src
export PYTHONPATH=$A/src
PY=/workspace/bench-current/venv/bin/python
BASE="https://atharvraotole-4504-resource.services.ai.azure.com/openai/v1"
MINI="--allow-live --model gpt-5.4-mini-2026-03-17 --effort none --base-url $BASE --api-key-env AZURE_OPENAI_API_KEY --deployment gpt-5.4-mini --arms native --repeats 1 --workers 4 --reserve-usd 0.05 --cache-key --native-recover-v3 --capture-requests"
echo "HEAD $(git rev-parse HEAD) $(date)"
case "$1" in
r15rep0)
  $PY -m bench.bfcl.run $MINI --category multi_turn_long_context --tasks @lc100r15 --seed 2026 \
    --usd-budget 3.00 --out $A/r15 --tag=-abl-native-recover-r15-rep0 ;;
r15rep1)
  $PY -m bench.bfcl.run $MINI --category multi_turn_long_context --tasks @lc100r15 --seed 2027 \
    --usd-budget 2.60 --out $A/r15 --tag=-abl-native-recover-r15-rep1 ;;
r9mini)
  $PY -m bench.bfcl.run $MINI --category multi_turn_base --tasks @mtb60r9 --seed 2026 \
    --usd-budget 0.90 --out $A/r9-gpt54mini --tag=-abl-native-recover-r9-mtb60 ;;
r9gpt41)
  $PY -m bench.bfcl.run --allow-live --model gpt-4.1-2025-04-14 --temperature 0.001 \
    --category multi_turn_base --base-url "$BASE" --api-key-env AZURE_OPENAI_API_KEY --deployment gpt-4.1 \
    --tasks @mtb60r9 --arms native --repeats 1 --workers 4 --reserve-usd 0.08 --seed 2026 \
    --cache-key --native-recover-v3 --capture-requests \
    --usd-budget 2.40 --out $A/r9-gpt41 --tag=-abl-native-recover-r9-mtb60 ;;
r16lc)
  $PY -m bench.bfcl.run $MINI --category multi_turn_long_context --tasks @lc39r16 --seed 2026 \
    --usd-budget 1.00 --out $A/r16 --tag=-abl-native-recover-r16-lc ;;
r16mp)
  $PY -m bench.bfcl.run $MINI --category multi_turn_miss_param --tasks @mp57r16 --seed 2026 \
    --usd-budget 0.85 --out $A/r16 --tag=-abl-native-recover-r16-mp ;;
r16mf)
  $PY -m bench.bfcl.run $MINI --category multi_turn_miss_func --tasks @mf67r16 --seed 2026 \
    --usd-budget 1.20 --out $A/r16 --tag=-abl-native-recover-r16-mf ;;
esac
echo "EXIT $? $(date)"
