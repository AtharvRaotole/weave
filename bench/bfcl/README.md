# BFCL multi-turn: Weave arm vs BFCL's own OpenAI handler

[BFCL](https://github.com/ShishirPatil/gorilla/tree/main/berkeley-function-call-leaderboard) (Apache-2.0)
`multi_turn_base`: 200 tasks of several user turns each against stateful backends. The tasks, function docs,
backends and grader come from `bfcl-eval` unmodified; see `run.py` and `weave_arm.py` for exactly what each arm does.

```bash
uv venv -p 3.12 .bfcl && VIRTUAL_ENV=.bfcl uv pip install -r bench/bfcl/requirements-lock.txt
VIRTUAL_ENV=.bfcl .bfcl/bin/maturin develop --manifest-path crates/weave-py/Cargo.toml
PYTHONPATH=. .bfcl/bin/python bench/bfcl/test_offline.py            # offline: oracle passes, no-op fails
WEAVE_BENCH_LIVE=1 PYTHONPATH=. .bfcl/bin/python -m bench.bfcl.run --allow-live \
    --model gpt-4.1-2025-04-14 --tasks @dev6 --usd-budget 0.5             # spends money
```

`bfcl-eval` pins Python packages that do not build on 3.13 (`tree_sitter==0.21.3`), hence Python 3.12. Build `weave-lang`
from the current checkout (using the `maturin` installed by the lock file) because the harness uses post-1.3.0 features
such as `error_key`. `requirements-lock.txt` pins 121 core packages (including `bfcl-eval==2026.3.23`) and leaves
`bfcl-eval`'s transitive ML/platform wheels (`sentence-transformers`, `faiss-cpu`, `torch`, `transformers`, plus CUDA
runtime packages on Linux or CPU/MPS wheels on macOS) unpinned so the same lock file resolves on both Linux and macOS;
multi-turn grading itself does not use those local-model packages.
