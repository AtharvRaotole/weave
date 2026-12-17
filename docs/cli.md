# Weave CLI (`weave-cli`)

The Rust `weave` binary is a **standalone Rust binary** (no Python or Node
runtime required) for CI/CD and DevSecOps pre-execution governance. It checks,
plans, gates, runs, replays, and compares Weave scripts using scripted `echo` /
`const` tools. Real host functions stay in Python (`@weave.declare` /
`Engine.tool`).

Build it with:

```bash
cargo build -p weave-cli --release
# binary: target/release/weave
```

## Commands

| Command | Purpose |
| --- | --- |
| `weave check FILE` | Static check only |
| `weave plan FILE [--json]` | Static plan (`plan.v1` when `--json`) |
| `weave gate FILE --policy POLICY.json` | Fail-closed pre-execution policy |
| `weave run FILE [--trace-out PATH]` | Execute with scripted tools |
| `weave replay FILE --trace PATH` | Replay from a recorded trace |
| `weave trace PATH` | Print a trace as a table |
| `weave diff TRACE_A TRACE_B` | Compare two traces |

`FILE` may be `-` to read the Weave script from **stdin** (hard-capped at
**4 MiB** so hostile input cannot OOM the process).

### Tool catalog

Declare tools with repeated `--tool` flags and/or a manifest:

```bash
weave check script.weave --tools-file tools.json
weave plan script.weave --tools-file tools.json --tool name=extra,effect=read,arity=1
```

`--tools-file` accepts either a JSON array or `{ "tools": [...] }`. Each tool
object supports:

- `name` (required)
- `effect`: `pure` | `read` | `reversible` | `irreversible` (default `irreversible`)
- optional `arity`, `reads`, `writes`, `behavior` (`echo`|`const`), `result`

`reads` / `writes` may be a string or an array of footprint templates.
Duplicate tool names across the file and `--tool` flags fail with exit code 1.
Malformed JSON, unknown effects, or unknown tool object keys (e.g. `"efect"`)
also exit 1.

`--tool` flag fields (comma-separated `key=value`):

```
name, effect, arity, behavior (echo|const), result (required for const),
reads and writes (templates separated by `;`, e.g. writes=ticket:{0})
```

`echo` returns its single positional argument. `const` returns the `result`
string.

## `plan.v1`

`weave plan FILE --json` emits the same `plan.v1` object as `Engine::plan` /
`weave_plan` (schema: [`crates/weave-mcp/schemas/plan.v1.json`](../crates/weave-mcp/schemas/plan.v1.json)):

required fields include `calls`, `min_calls`, `max_calls`, `stages`,
`max_effect`, and `may_write`. Bounds may be JSON `null` when a loop bound is
only known at run time.

## `gate` — pre-execution policy

```bash
weave gate FILE --policy policy.json [--tools-file PATH] [--tool ...] [--json]
```

Policy JSON (`deny_unknown_fields` — typos fail loudly):

| Field | Semantics |
| --- | --- |
| `forbid_writes` | Deny when `plan.may_write` |
| `deny_effects` | Deny listed effects; every entry must be exactly `pure`/`read`/`reversible`/`irreversible` (typos / wrong case → exit 1) |
| `deny_tools` | Deny listed tool names |
| `allow_tools` | If present, every planned tool must be listed |
| `max_calls` | Deny when `plan.max_calls` exceeds the limit; **fail closed** if `max_calls` is unbounded (`null`) |
| `max_fan_out` | Deny when any `call.max_count` exceeds the limit; **fail closed** if any `max_count` is unbounded |
| `max_stages` | Deny when `plan.stages` exceeds the limit; **fail closed** if stage depth is unbounded |

`--json` prints `{ "allowed", "plan_hash", "violations", "plan" }` where
`plan_hash` matches Python `weave.governance.plan_hash` (canonical sorted-key
JSON + SHA-256).

## `diff` — trace comparison

```bash
weave diff TRACE_A TRACE_B [--json]
```

Compares two Weave `Trace` JSON files for added/removed calls and argument,
result, effect/status, and related field differences.

## Exit codes

| Code | Meaning |
| --- | --- |
| `0` | Success: check/plan/run ok; `gate` allowed; `diff` identical |
| `2` | `gate` denied (check passed); `diff` diverged |
| `1` | Usage, IO, invalid policy/tools JSON, script check/plan error, malformed trace |

## GitHub Actions snippet

Pin the CLI into a workflow as a static gate before any side effects:

```yaml
name: weave-gate
on: [push, pull_request]
permissions:
  contents: read
jobs:
  gate:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@stable
      - name: Build weave CLI
        run: cargo build -p weave-cli --release
      - name: Pre-execution policy gate
        run: |
          ./target/release/weave gate scripts/agent.weave \
            --policy policies/ci.json \
            --tools-file tools/catalog.json \
            --json
```

Example `policies/ci.json`:

```json
{
  "forbid_writes": true,
  "deny_effects": ["irreversible"],
  "max_calls": 32,
  "max_fan_out": 16,
  "max_stages": 8
}
```

Related: [governance](governance.md), [MCP HTTP](mcp-http.md),
[TypeScript SDK policy helpers](../sdk/typescript/README.md).
