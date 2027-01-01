# Native + RECOVER_V3 ablation spend ledger (list price)

Harness source: local branch ablation-native-recover-v3, commit 5ab417e273f416077200ffcd546ad61421cb4252 (on 59526c0). Not pushed.

| Run | Seed | Trials | Cost |
|---|---:|---:|---:|
| smoke/20270101T064155Z-bfcl-multi_turn_long_context-dev-gpt-5.4-mini-2026-03-17-smoke-native-recover | 2026 | 1 | 0.0151 USD |
| smoke/20270101T064230Z-bfcl-multi_turn_long_context-dev-gpt-5.4-mini-2026-03-17-smoke-weave | 2026 | 1 | 0.0116 USD |
| r15/20270101T064259Z-bfcl-multi_turn_long_context-evidence-gpt-5.4-mini-2026-03-17-abl-native-recover-r15-rep0 | 2026 | 100 | 1.9106 USD |
| r15/20270101T070120Z-bfcl-multi_turn_long_context-evidence-gpt-5.4-mini-2026-03-17-abl-native-recover-r15-rep1 | 2027 | 100 | 1.7150 USD |
| r9-gpt54mini/20270101T072001Z-bfcl-multi_turn_base-evidence-gpt-5.4-mini-2026-03-17-abl-native-recover-r9-mtb60 | 2026 | 60 | 0.4446 USD |
| r9-gpt41/20270101T072535Z-bfcl-multi_turn_base-evidence-gpt-4.1-2025-04-14-abl-native-recover-r9-mtb60 | 2026 | 60 | 1.5194 USD |
| r16/20270101T073138Z-bfcl-multi_turn_long_context-evidence-gpt-5.4-mini-2026-03-17-abl-native-recover-r16-lc | 2026 | 39 | 0.6293 USD |
| r16/20270101T073714Z-bfcl-multi_turn_miss_param-evidence-gpt-5.4-mini-2026-03-17-abl-native-recover-r16-mp | 2026 | 57 | 0.4679 USD |
| r16/20270101T074243Z-bfcl-multi_turn_miss_func-evidence-gpt-5.4-mini-2026-03-17-abl-native-recover-r16-mf | 2026 | 67 | 0.6949 USD |
| r16/20270101T075011Z-bfcl-multi_turn_long_context-evidence-gpt-5.4-mini-2026-03-17-abl-native-recover-r16-lc-rep1-2027 | 2027 | 39 | 0.5357 USD |
| r16/20270101T075540Z-bfcl-multi_turn_miss_param-evidence-gpt-5.4-mini-2026-03-17-abl-native-recover-r16-mp-rep1-2027 | 2027 | 57 | 0.4223 USD |
| r16/20270101T080024Z-bfcl-multi_turn_miss_func-evidence-gpt-5.4-mini-2026-03-17-abl-native-recover-r16-mf-rep1-2027 | 2027 | 67 | 0.5787 USD |

R15 + R9 subtotal, including smoke tests (cap 8.00 USD): 5.6163 USD
R16 seed 2026 subtotal (cap 3.50 USD): 1.7921 USD
R16 seed 2027 subtotal (cap 2.60 USD): 1.5366 USD
R16 both seeds: 3.3287 USD
Total ablation spend: 8.9451 USD

Trials skipped for budget across all runs: 0.
