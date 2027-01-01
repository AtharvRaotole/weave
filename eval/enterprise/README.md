# Enterprise evaluation harness

This harness runs deterministic Weave scripts against mock enterprise tools.
It does not call a model. Every count in the result files comes from executing
`run.py`.

## What it measures

For each case the harness records:

- what Weave decided (`allow` / `deny` / `route_to_approval` / `executed` /
  `partially_executed` / `paused` / `error`)
- the stage (`static`, `runtime`, or `host`)
- the exact model-facing outcome
- the mock tool audit log
- the expected safe outcome

Scenario families:

- conditional branches where only one branch writes
- runtime-dependent write targets, including read-then-write
- partial failure midway through a multi-write plan
- conflicting policies
- unbounded (runtime-length) loops
- a tool labeled `read` that actually writes
- approval routing
- duplicate sends under retries

Some cases show Weave stopping the action. Others show the action still
running. Those gaps are host responsibility unless a later fix changes them.

## Reproduce

From the repository root, with the local `weave-lang` package installed
(for example `maturin develop --release` into a virtualenv):

```bash
cargo build -p weave-cli --release --locked
WEAVE_BIN="$PWD/target/release/weave" python eval/enterprise/run.py --label released-1.5.2 --out-dir eval/enterprise/results/released-1.5.2
```

The current published run is `released-1.5.2`, executed against the installed
`weave-lang==1.5.2` wheel. On the 53-case set it recorded 28 caught statically,
8 caught at runtime, 10 not caught / host, and 7 safe path. Use the same
command with a different `--label` and `--out-dir` after a code change. Do not
mix labels. `released-1.4.1` is the earlier published 1.4.1 behavior and stays
in `eval/enterprise/results/released-1.4.1/`.

To record the unreleased Python budget fix, check out that branch, reinstall
the package, then run:

```bash
WEAVE_BIN="$PWD/target/release/weave" python eval/enterprise/run.py --label fixed-unreleased --out-dir eval/enterprise/results/fixed-unreleased
```

Outputs:

- `eval/enterprise/results/<label>/results-<label>.json`
- `eval/enterprise/results/<label>/results-<label>.md`
- `eval/enterprise/results/COMPARISON.md` for the two labeled runs in this tree

The Rust CLI is required for the `weave gate` cases. If `WEAVE_BIN` is unset,
the harness looks for `target/release/weave`.
