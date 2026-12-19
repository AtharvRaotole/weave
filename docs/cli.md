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
| `weave audit LOG_PATH` | Validate + summarize a weave-mcp JSONL audit log |
| `weave receipt sign …` | Mint a canonical HMAC-SHA256 `ApprovalReceipt` |
| `weave receipt verify …` | Verify an `ApprovalReceipt` (exit 2 on check failure) |
| `weave policy check PATH` | Validate `policy.json` and print `policy_digest` (+ declared `policy_id`) |
| `weave policy digest PATH` | Print only the content `policy_digest` (`sha256:…`) |

The Python CLI reads script and trace files and writes traces as UTF-8,
independent of the machine locale. Convert legacy files saved in another
encoding before replay. Console encoding is unchanged.

`FILE` may be `-` to read the Weave script from **stdin** (hard-capped at
**4 MiB** so hostile input cannot OOM the process). Script, `--policy`,
`--tools-file`, plan, receipt, and trace paths use Unix `O_NONBLOCK` + fd
`fstat` regular-file checks (JSON configs capped at **1 MiB**) so FIFOs,
devices, and directories fail closed without hanging.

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

## Output formats (`check` / `gate`)

```bash
weave check FILE [--format text|json|sarif] [--json] [--sarif-out PATH]
weave gate FILE --policy POLICY.json [--format text|json|sarif] [--json] [--sarif-out PATH]
```

| Flag | Meaning |
| --- | --- |
| `--format text` | Human-readable stdout (default) |
| `--format json` | Machine-readable JSON on stdout |
| `--format sarif` | [SARIF 2.1.0](https://docs.oasis-open.org/sarif/sarif/v2.1.0/sarif-v2.1.0.html) JSON on stdout |
| `--json` | Shorthand for `--format json` (identical output) |
| `--sarif-out PATH` | Also write SARIF 2.1.0 to `PATH` while keeping the selected stdout format |

Conflicting combinations such as `--json --format sarif`, or an unknown
`--format` value, exit `1`. Parent-directory / IO failures for `--sarif-out`
also exit `1`.

SARIF documents set `"$schema": "https://json.schemastore.org/sarif-2.1.0.json"`,
`"version": "2.1.0"`, and `runs[0].tool.driver` with `name: "weave"`,
`version` from the CLI crate, and
`informationUri: "https://github.com/AtharvRaotole/weave"`. Stable rule IDs
include:

- `weave/check/diagnostic`
- `weave/gate/forbid-writes`
- `weave/gate/deny-effect`
- `weave/gate/deny-tool`
- `weave/gate/allow-tools`
- `weave/gate/max-calls`
- `weave/gate/max-fan-out`
- `weave/gate/max-stages`
- `weave/gate/require-approval`

Each result uses `level: "error"`, `message.text`, and
`locations[0].physicalLocation.artifactLocation.uri` (a normalized relative
path, or `"stdin"` when reading `-`). Path segments are percent-encoded per
RFC 3986 (spaces, `#`, `%`, `?`, non-ASCII, etc.). When a diagnostic has
line/column spans, SARIF also emits `region.startLine` / `startColumn`.

## `plan.v1`

`weave plan FILE --json` emits the same `plan.v1` object as `Engine::plan` /
`weave_plan` (schema: [`crates/weave-mcp/schemas/plan.v1.json`](../crates/weave-mcp/schemas/plan.v1.json)):

required fields include `calls`, `min_calls`, `max_calls`, `stages`,
`max_effect`, and `may_write`. Bounds may be JSON `null` when a loop bound is
only known at run time.

## `policy` — validate and fingerprint `policy.json`

```bash
weave policy check <policy.json | --policy PATH> [--format text|json] \
  [--expected-digest sha256:HEX]
weave policy digest <policy.json | --policy PATH>
```

Fail-closed validation of the same `deny_unknown_fields` policy document used by
`weave gate --policy` and `weave-mcp --policy`. On success, prints a content
**`policy_digest`** of `sha256:` + SHA-256 of the **exact UTF-8 file bytes**
(via `weave::sha256_hex_prefixed`). Pin that digest with `--expected-digest` in
CI so the policy file cannot drift unnoticed.

The optional declared **`policy_id`** field inside `policy.json` is a separate
stable string. That is what `weave receipt sign --policy-id` / `weave gate`
receipt binding verify against — **not** the SHA-256 file digest. Do not pass
`policy_digest` to `--policy-id`.

| Flag | Notes |
| --- | --- |
| `--format text\|json` | Default `text`. `--json` is shorthand for `--format json` |
| `--expected-digest` | Strict `sha256:` + 64 lowercase hex. Mismatch / malformed exits **1** (JSON format still emits `{ "valid": false, … }`) |
| positional / `--policy` | Exactly one policy path (regular file, max **1 MiB**) |

Rejects (exit **1**, **zero-echo** — never interpolate field names, values, tool
names, or paths): missing path, directory, FIFO / device, UTF-8 BOM, invalid
UTF-8, malformed JSON, unknown fields, empty / whitespace tool names, duplicate
tool or effect entries, and oversized files. Text stderr escapes control/ANSI
bytes; declared `policy_id` in success output is also escaped.

`--format text` reports `valid`, `policy_digest`, optional declared `policy_id`,
and summary counts (`forbid_writes`, `deny_effects`, `deny_tools`, `allow_tools`,
`require_approval_for_effects`, `max_calls`, `max_fan_out`, `max_stages`).
`--format json` emits `{ "valid", "policy_digest", "summary" }` (plus
`policy_id` when declared) on success or `{ "valid": false, "error", "errors" }`
on failure.

## `gate` — pre-execution policy

```bash
weave gate FILE --policy policy.json [--tools-file PATH] [--tool ...] [--json] \
  [--approval-receipt receipt.json] [--approval-secret-env VAR] \
  [--receipt-max-ttl-secs SECS]
```

Policy JSON (`deny_unknown_fields` — typos fail loudly). `--policy` uses the same
hardened reader and extras validation as `weave policy check` (empty/duplicate
tool entries and duplicate effect entries fail closed):

| Field | Semantics |
| --- | --- |
| `policy_id` | Optional stable id for receipt binding (empty/whitespace rejected). When set, verified receipts must carry the same `policy_id` — this is **not** the file `policy_digest` |
| `forbid_writes` | Deny when `plan.may_write` |
| `deny_effects` | Deny listed effects; every entry must be exactly `pure`/`read`/`reversible`/`irreversible` (typos / wrong case → exit 1) |
| `require_approval_for_effects` | Require a verified HMAC `ApprovalReceipt` when the plan includes any listed effect (same strict effect names as `deny_effects`). Supply `--approval-receipt` + `--approval-secret-env`, or use `weave-mcp` / `@weave-lang/sdk` |
| `deny_tools` | Deny listed tool names (use prefixed MCP names when gating upstream tools) |
| `allow_tools` | If present, every planned tool must be listed (use prefixed MCP names when gating upstream tools) |
| `max_calls` | Deny when `plan.max_calls` exceeds the limit; **fail closed** if `max_calls` is unbounded (`null`) |
| `max_fan_out` | Deny when any `call.max_count` exceeds the limit; **fail closed** if any `max_count` is unbounded |
| `max_stages` | Deny when `plan.stages` exceeds the limit; **fail closed** if stage depth is unbounded |

### Approval receipts (`--approval-receipt`)

`--approval-receipt PATH` loads a JSON `ApprovalReceipt` (max 1 MiB; regular
files only — directories, FIFOs, and devices are rejected). Unreadable files,
oversized files, and invalid JSON fail closed with exit 1 and **never** echo
receipt contents or the HMAC signature. `--approval-receipt` and
`--approval-secret-env VAR` must be passed together; `VAR` must name a
non-empty environment variable holding the HMAC-SHA256 secret (either flag
alone, or unset/empty secret → exit 1).

Verification reuses `weave::receipt` (same canonical payload and constant-time
compare as `weave-mcp` and Python `weave.governance.ApprovalReceipt`). A valid,
non-expired receipt matching the live `plan_hash` satisfies
`require_approval_for_effects` only — it never bypasses hard denials
(`forbid_writes`, `deny_effects`, `deny_tools`, `allow_tools`, `max_calls`,
`max_fan_out`, `max_stages`). When the policy sets `policy_id`, the receipt must
match. When `receipt.allowed_writes` is non-empty, every write-effect tool in
the plan must be listed.

`--receipt-max-ttl-secs SECS` (positive `u64`, `>= 1`) rejects receipts that omit
`expires_at` or whose `expires_at` exceeds `now + SECS`. Requires
`--approval-receipt` (else exit 1). Non-numeric / `0` values exit 1.

`--json` prints `{ "allowed", "plan_hash", "violations", "plan" }` (and
`approved_by` when a verified receipt satisfied the approval requirement) where
`plan_hash` matches Python `weave.governance.plan_hash` (canonical sorted-key
JSON + SHA-256). Text, JSON, and SARIF output never include the receipt
`signature` or the secret.

## `receipt` — mint and verify approval receipts

```bash
weave receipt sign <plan.wv | -> | --plan-hash sha256:HEX \
  --approved-by alice --secret-env WEAVE_APPROVAL_SECRET \
  [--ttl-secs 300 | --expires-at 2099-01-01T00:00:00Z] \
  [--policy-id prod-v1] [--allow-write close_ticket]... \
  [--tools-file tools.json] [--tool ...] [--out receipt.json]

weave receipt verify receipt.json \
  (--plan <plan.wv | -> | --plan-hash sha256:HEX) \
  --secret-env WEAVE_APPROVAL_SECRET \
  [--policy-id prod-v1] [--max-ttl-secs 3600] \
  [--tools-file tools.json] [--tool ...] [--format text|json]
```

Mints and verifies the same canonical HMAC-SHA256 `ApprovalReceipt` wire format
used by `weave gate`, `weave-mcp`, Python `weave.governance`, and
`@weave-lang/sdk` (sorted-key JSON signing payload → lowercase hex). Compiling
`<plan.wv>` with `--tools-file` / `--tool` produces the same `plan_hash` as
`weave gate`.

| Flag | Notes |
| --- | --- |
| `--approved-by` | Required for `sign`. Non-empty, no leading/trailing whitespace, no control chars (stored as receipt `approver`) |
| `--secret-env VAR` | Required. Reads the HMAC secret **only** from the environment (never as a CLI flag). Missing/empty → exit 1 |
| `--ttl-secs N` / `--expires-at` | Mutually exclusive. `N` must be `1..=315360000` (10 years). Omitting both mints a receipt with no expiry |
| `--policy-id` | Optional on sign; on verify, require an exact match |
| `--allow-write TOOL` | Repeatable. Deduped + sorted into `allowed_writes` |
| `--plan-hash sha256:HEX` | Alternative to `<plan.wv>` / `--plan` (exactly one required; fail closed otherwise) |
| `--out PATH` | Write pretty JSON with mode `0600` on Unix (create **and** overwrite via `fchmod` on the opened fd); rejects FIFO/device/`--out` targets. Without `--out`, prints JSON to stdout |
| `--max-ttl-secs N` | Verify only (`>= 1`): require `expires_at` within `now + N` |
| `--format text\|json` | Verify only (default `text`). Never includes `signature` |

`weave receipt verify --plan-hash` checks the cryptographic signature, expiry,
`policy_id`, and `max_ttl_secs` without evaluating `allowed_writes` (there is
no live plan). Pass `--plan <plan.wv>` with `--tools-file` / `--tool`, or use
`weave gate`, to enforce `allowed_writes` against the plan's write tools.

Fail-closed file safety matches `--approval-receipt`: plan and receipt paths use
Unix `O_NONBLOCK` + fd `fstat` regular-file checks (directories / FIFOs /
devices / symlink-to-FIFO exit 1 without hanging). Receipts are capped at
**1 MiB**.

Exit codes for `receipt verify`:

| Code | Meaning |
| --- | --- |
| `0` | Cryptographically valid and all checks pass |
| `2` | Receipt parsed, but verification failed (bad signature, wrong plan hash, expired, policy mismatch, write tool not allowed, TTL exceeded) |
| `1` | Usage, missing/empty secret, IO/FIFO, invalid plan, or malformed receipt JSON |

Secrets and receipt `signature` values are **never** echoed on error or
verification-failure paths. Text output escapes control characters in
`approved_by` / `policy_id`.

## `diff` — trace comparison

```bash
weave diff TRACE_A TRACE_B [--json]
```

Compares two Weave `Trace` JSON files for added/removed calls and argument,
result, effect/status, and related field differences.

## `audit` — weave-mcp JSONL audit log verifier

```bash
weave audit LOG_PATH [--format text|json] [--filter-decision allowed|denied|error]
            [--fail-on-denied] [--verify-chain]
            [--expected-head sha256:HEX] [--anchor SEQ:sha256:HEX]
            [--head-anchor PATH] [--checkpoint PATH]
```

Validates and summarizes a JSONL audit log written by `weave-mcp --audit-log`
(schema: `ts`, `transport`, `event`, `decision` ∈ `allowed|denied|error`,
`duration_ms`, plus optional `session_id` / `tool` / `plan_hash` / `approved_by` /
`violations`, and optional hash-chain fields `seq` / `prev_hash` / `entry_hash`
from `weave-mcp --audit-chain`). Every non-empty line must be a valid event
object; malformed, truncated, unknown-field, or invalid-`decision` lines exit
**1** with the **1-based line number** and **never echo raw line contents**.
With `--verify-chain`, blank/whitespace-only lines also fail closed (unchained
logs still skip blanks for backwards compatibility).

Fail-closed file safety (same spirit as `--approval-receipt`):

- Pre-open `metadata.is_file()` and post-open re-check so directories, FIFOs, and
  devices (e.g. `/dev/zero`) exit 1 immediately without hanging on `open(2)`.
- Max **1 MiB** per line (exclusive of newline).

Flags:

| Flag | Notes |
| --- | --- |
| `--format text\|json` | Default `text`. Unknown formats exit 1. `--json` is shorthand for `--format json`. |
| `--filter-decision allowed\|denied\|error` | Optional; unknown values exit 1. Summary counters apply to the matching set; `total_events` stays unfiltered. |
| `--fail-on-denied` | After successful validation, exit **2** when the matching set contains ≥1 `denied` event (same convention as `weave gate` policy denial); otherwise exit 0. |
| `--verify-chain` | Verify the full SHA-256 hash chain (`seq` / `prev_hash` / `entry_hash`) across **every** JSONL line (independent of `--filter-decision`). Empty logs verify as an empty chain whose `chain_head` is the genesis sentinel. Failures name the 1-based line and never echo raw contents. |
| `--expected-head sha256:HEX` | Requires `--verify-chain`. After a successful chain verify, require the final `chain_head` equal this digest (strict `sha256:` + 64 lowercase hex). Empty logs match only the genesis sentinel. Mismatch exits 1 naming expected vs actual. |
| `--anchor SEQ:sha256:HEX` | Requires `--verify-chain`. During streaming verify, require entry `SEQ` (`u64 >= 1`, no leading zeros) to have this `entry_hash`. If the log never reaches `SEQ` (truncated/rolled back/empty), exit 1. May be combined with `--expected-head`. |
| `--head-anchor PATH` | Requires `--verify-chain`. Load a weave-mcp head-anchor file (`{"seq":N,"hash":"sha256:…"}`, max 4 KiB, regular file only) and require the verified tip `(chain_last_seq, chain_head)` to match. `seq == 0` pins an empty log to the genesis head. |
| `--checkpoint PATH` | Requires `--verify-chain`. Load a weave-mcp checkpoint-anchor JSONL file (strictly increasing `seq >= 1`, streamed with a per-line cap; no whole-file size limit) and require each pin's `entry_hash` during streaming verify. Empty checkpoint files are a no-op. |

Examples:

```bash
# Pin the final head (detects silent tail truncation between runs).
weave audit /var/log/weave/audit.jsonl --verify-chain \
  --expected-head sha256:0123...cdef

# Pin a checkpoint mid-chain while the log continues to grow.
weave audit /var/log/weave/audit.jsonl --verify-chain \
  --anchor 42:sha256:abcd...ef01 --format json

# Verify against weave-mcp --audit-head-anchor / --audit-checkpoint files.
weave audit /var/log/weave/audit.jsonl --verify-chain \
  --head-anchor /var/log/weave/head.anchor.json \
  --checkpoint /var/log/weave/checkpoints.anchor.jsonl
```

Summary (text and JSON) includes total events (and filtered count when filtered),
breakdown by `decision`, breakdown by `approved_by` (sorted by approver name),
top denial `violations` (count desc, then reason asc), and first/last `ts`
(`null` when the log is empty). Empty logs exit 0. With `--verify-chain`, text
reports `chain: verified (N entries, last_seq K, head sha256:...)` and JSON adds
`chain_verified` / `chain_entries` / `chain_head` / `chain_last_seq` (plus
`anchor_verified` / `expected_head_verified` when those flags were used; chain
keys are omitted when `--verify-chain` is not passed so existing JSON consumers
stay compatible). `--verify-chain` detects in-log edits, deletions, reordering,
and blank-line padding; `--expected-head` / `--anchor` detect silent tail
truncation and rollbacks against an external checkpoint.

## Exit codes

| Code | Meaning |
| --- | --- |
| `0` | Success: check/plan/run ok; `gate` allowed; `diff` identical; `audit` clean; `policy check` valid |
| `2` | `gate` denied (check passed); `diff` diverged; `audit --fail-on-denied` with denied events |
| `1` | Usage, IO, invalid policy/tools JSON, script check/plan error, malformed trace/audit line, `policy check` mismatch |

With `--format sarif`:

- `weave check --format sarif` exits `0` when clean (`results: []`) and `1` when
  diagnostics fail, still writing valid SARIF to stdout so CI can upload it.
- `weave gate --format sarif` exits `0` when allowed (`results: []`), `2` when
  policy denies (valid SARIF with every violation in `results`), and `1` on
  usage / IO / invalid-policy / check errors.

## Reusable GitHub Action

This repository ships a composite action at the root [`action.yml`](../action.yml)
so any repo can gate Weave scripts before side effects:

```yaml
name: weave-gate
on: [push, pull_request]
permissions:
  contents: read
  # needed only when uploading SARIF to code scanning:
  # security-events: write
jobs:
  gate:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@11d5960a326750d5838078e36cf38b85af677262 # v4
      # Pin to a full 40-character commit SHA (do not use a mutable tag):
      - uses: AtharvRaotole/weave@7e47b5f3597c1ff9facd055eb27cf7503698f549
        id: weave
        with:
          files: scripts/*.weave
          command: gate
          policy: policies/ci.json
          tools-file: tools/catalog.json
          sarif-file: weave.sarif
          fail-on-violation: true
      # Optional: upload SARIF for GitHub code scanning
      - if: always() && steps.weave.outputs.sarif-file != ''
        uses: github/codeql-action/upload-sarif@107d1bed955603d0450c957e04541fd3660ec063 # v3.39.7
        with:
          sarif_file: ${{ steps.weave.outputs.sarif-file }}
```

### Action inputs / outputs

| Input | Default | Notes |
| --- | --- | --- |
| `files` | (required) | Whitespace/newline-separated paths or globs |
| `command` | `gate` | `gate` or `check` |
| `policy` | | Required for `gate` |
| `tools-file` | | Optional tools JSON |
| `sarif-file` | | Optional merged SARIF 2.1.0 path |
| `fail-on-violation` | `true` | Exact `true` or `false` only (typos exit 1). When `false`, still sets outputs but exits 0 |
| `weave-bin` | | Pre-built binary; otherwise builds `weave-cli` |
| `approval-receipt` | | Optional receipt JSON path (`gate` only); must pair with `approval-secret-env` |
| `approval-secret-env` | | Env **name** holding the HMAC secret (never the value); paired with `approval-receipt` |
| `receipt-max-ttl-secs` | | Optional positive TTL; requires `approval-receipt` |

| Output | Meaning |
| --- | --- |
| `passed` | `true` / `false` |
| `sarif-file` | Written SARIF path (empty when omitted) |
| `violations-count` | Number of SARIF results |

Untrusted inputs are passed only through `env:` into a `bash` script that quotes
every variable (`"$INPUT_POLICY"`, …). Third-party actions used inside
`action.yml` are pinned to full 40-character commit SHAs (same pins as
[`.github/workflows/ci.yml`](../.github/workflows/ci.yml)).

## Manual GitHub Actions snippet

Pin the CLI into a workflow without the composite action:

```yaml
name: weave-gate
on: [push, pull_request]
permissions:
  contents: read
jobs:
  gate:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@11d5960a326750d5838078e36cf38b85af677262 # v4
      - uses: dtolnay/rust-toolchain@d7828c2ed39c218db364800868e9ed9d0a58324c # 1.99.1
      - name: Build weave CLI
        run: cargo build -p weave-cli --release --locked
      - name: Pre-execution policy gate
        run: |
          ./target/release/weave gate scripts/agent.weave \
            --policy policies/ci.json \
            --tools-file tools/catalog.json \
            --format sarif \
            --sarif-out weave.sarif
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
