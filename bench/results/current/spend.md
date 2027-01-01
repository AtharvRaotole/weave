# Benchmark spend ledger

Hard cap for this set: $16.00 list price. Updated 2027-01-01 00:18 EST.

| # | Run | Earlier estimate | Cap | Actual | Cumulative |
|---|---|---:|---:|---:|---:|
| 1 | confirm9 GPT-4.1 workers=4 | 0.2738 | 0.45 | 0.2798 (40 rows, rc=0) | 0.2798 |
| 2 | confirm9 GPT-5.4 mini workers=4 | 0.1567 | 0.3 | 0.1517 (40 rows, rc=0) | 0.4315 |
| 3 | BFCL R9 GPT-4.1 (mtb60r9) | 2.6455 | 4.0 | 2.8453 (120 rows, rc=0) | 3.2768 |
| 4 | BFCL R9 GPT-5.4 mini (mtb60r9) | 0.9025 | 1.4 | 0.9312 (120 rows, rc=0) | 4.208 |
| 5 | BFCL R15 rep0 (lc100r15, seed 2026) | 3.0596 | 4.6 | 2.6073 (200 rows, rc=0) | 6.8153 |
| 6 | BFCL R15 rep1 (lc100r15, seed 2027) | 2.9328 | 4.4 | 2.2106 (200 rows, rc=0) | 9.0259 |
| 7 | BFCL R16 lc rep0 (lc39r16, seed 2026) | 1.0081 | 1.55 | 0.8753 (78 rows, rc=0) | 9.9012 |
| 8 | BFCL R16 mp rep0 (mp57r16, seed 2026) | 0.8623 | 1.3 | 0.8690 (114 rows, rc=0) | 10.7702 |
| 9 | BFCL R16 mf rep0 (mf67r16, seed 2026) | 1.1925 | 1.8 | 1.2585 (134 rows, rc=0) | 12.0287 |

Cumulative actual: $12.0287

Dropped for budget: R16 lc/mp/mf seed 2027 (earlier cost estimate $0.9504 / $0.8183 / $1.1035; 1.5x caps $1.45 / $1.25 / $1.70).
