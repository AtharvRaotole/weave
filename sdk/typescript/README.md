# `@weave-lang/sdk`

Zero-runtime-dependency TypeScript / Node client for
[`weave-mcp --http`](../../docs/mcp-http.md) (MCP Streamable HTTP, protocol
`2025-06-18`) and the versioned [`plan.v1`](../../crates/weave-mcp/schemas/plan.v1.json)
schema.

Works anywhere standard Web `fetch` and `AbortSignal.timeout` exist: **Node 20+**,
Bun, Deno, and Cloudflare Workers.

> Not published to npm yet. Install from a Weave checkout (see Quickstart).

## Quickstart

```bash
# Terminal 1 — start weave-mcp Streamable HTTP (loopback needs no token)
cargo run -p weave-mcp -- --http 127.0.0.1:8787

# Terminal 2 — from this package
cd sdk/typescript
npm ci
npm run build
```

```ts
import { WeaveClient, assertPlanAllowed, denyIrreversible } from "@weave-lang/sdk";

const client = new WeaveClient({
  url: "http://127.0.0.1:8787/mcp",
  // token: process.env.WEAVE_MCP_TOKEN, // when weave-mcp --bearer-token is set
});

const tools = await client.listTools();
console.log(tools.map((t) => t.name));
// -> weave_check, weave_plan, weave_gate, weave_run, weave_replay, …

const source = `for t in ["T-1", "T-2"]:
    close(t)
`;
const toolsArg = [
  {
    name: "close",
    effect: "reversible",
    arity: 1,
    behavior: "const",
    result: { t: "str", v: "closed" },
    writes: ["ticket:{0}"],
  },
];

await client.check({ source, tools: toolsArg }); // "ok" or throws WeaveToolError

const plan = await client.plan({ source, tools: toolsArg });
assertPlanAllowed(plan, {
  ...denyIrreversible(),
  maxCalls: 10,
  denyTools: ["shell_exec"],
});

const result = await client.run({ source: "print(1)\n" });
console.log(result.stdout); // "1\n"

await client.close(); // DELETE /mcp — tears down Mcp-Session-Id
```

## API reference

### `WeaveClient`

| Option | Type | Notes |
| --- | --- | --- |
| `url` | `string` | Full MCP endpoint, e.g. `http://127.0.0.1:8787/mcp` |
| `token?` | `string` | Sent as `Authorization: Bearer …` (never echoed in errors) |
| `timeoutMs?` | `number` | Default `30_000` via `AbortSignal.timeout` |
| `headers?` | `Record<string, string>` | Extra headers on every request |
| `fetch?` | `typeof fetch` | Custom transport / test mock |
| `clientInfo?` | `{ name, version }` | Sent in MCP `initialize` |
| `autoInitialize?` | `boolean` | Default `true` (lazy session) |
| `autoRecoverSession?` | `boolean` | Default `true` (re-init once on expired `Mcp-Session-Id`) |

| Method | MCP tool / verb | Returns |
| --- | --- | --- |
| `initialize()` | `initialize` + `notifications/initialized` | `{ protocolVersion, serverInfo, sessionId }` |
| `listTools()` | `tools/list` | `McpTool[]` |
| `check(args)` | `weave_check` | `"ok"` or throws `WeaveToolError` |
| `plan(args)` | `weave_plan` | typed `PlanV1` (`structuredContent`, text fallback) |
| `gate(args)` | `weave_gate` | `{ allowed, plan_hash, violations, plan, approved_by? }` |
| `run(args)` | `weave_run` | `{ stdout, status, raw }` |
| `replay(args)` | `weave_replay` | `{ stdout, status, raw }` |
| `callTool(name, args?)` | `tools/call` | `{ content, text, isError, structuredContent? }` |
| `close()` | `DELETE /mcp` | voids the session |

`run` / `gate` accept optional `approvalReceipt` (wire field `approval_receipt`)
for servers whose policy lists `require_approval_for_effects`. Any receipt
`signature` is scrubbed from thrown errors alongside bearer tokens.

Session lifecycle matches [docs/mcp-http.md](../../docs/mcp-http.md): capture
`Mcp-Session-Id` from `initialize`, attach it on later calls, treat unknown /
expired session as HTTP `404`, optionally recover, and `DELETE` on `close()`.

### Pre-execution plan gate

```ts
import { evaluatePlan, assertPlanAllowed, denyIrreversible } from "@weave-lang/sdk";

const decision = evaluatePlan(plan, {
  denyEffects: ["irreversible"],
  denyTools: ["refund", "shell_exec"],
  allowTools: ["get_ticket", "close"], // optional allow-list
  // Fail-closed: null (unbounded) max_calls / max_count always reject.
  maxCalls: 20,
  maxFanOut: 8,
  forbidWrites: false,
});

if (!decision.allowed) {
  console.error(decision.reasons);
}

// Or throw WeavePlanGateError:
assertPlanAllowed(plan, denyIrreversible());
```

Inspect `PlanV1` **before** `run()` — the same governance idea as Weave's
Python `approve=` / plan-level policy path.

### HMAC approval receipts

Byte-for-byte parity with Rust `weave::receipt` and Python
`weave.governance.ApprovalReceipt` (canonical sorted-key JSON → HMAC-SHA256 →
lowercase hex). Zero runtime dependencies (`node:crypto` only).

```ts
import {
  mintApprovalReceipt,
  verifyApprovalReceipt,
  WeaveClient,
} from "@weave-lang/sdk";

const secret = process.env.WEAVE_APPROVAL_SECRET!;
const receipt = mintApprovalReceipt({
  planHash: planHashFromGate, // 64-char hex from weave_gate / weave_plan
  approvedAt: "2024-06-01T00:00:00Z",
  approver: "alice",
  policyId: "payments-v1",
  allowedWrites: ["close"],
  expiresAt: "2099-01-01T00:00:00Z",
  secret,
});

verifyApprovalReceipt(receipt, {
  expectedPlanHash: planHashFromGate,
  secret,
  // Optional parity checks (match Rust gate helpers / Python ApprovalReceipt.verify):
  expectedPolicyId: "payments-v1", // empty/whitespace fail closed
  planWriteTools: ["close"], // enforced only when allowed_writes is non-empty
  maxTtlSecs: 3600, // require expires_at within now+SECS; rejects <=0 / NaN / floats
}); // true

const client = new WeaveClient({ url: "http://127.0.0.1:8787/mcp" });
const gated = await client.gate({
  script: source,
  tools: toolsArg,
  approvalReceipt: receipt,
});
// gated.approved_by === "alice" when the server verified the receipt

await client.run({ source, tools: toolsArg, approvalReceipt: receipt });
```

Verification is fail-closed (empty secret, uppercase/non-hex signature, wrong
`plan_hash`, expired `expires_at`, unknown fields, empty `expectedPolicyId`,
invalid `maxTtlSecs`). `expires_at` uses the same strict RFC 3339 grammar as
Rust/Python (`Z` or `±HH:MM`, optional `.d+` fractional seconds; rejects
whitespace, Unicode digits, and malformed offsets). Errors never echo
`signature` or the secret.

### Strict `policy.json` + `policy_digest`

Validate a fail-closed gate `policy.json` (same `deny_unknown_fields` schema as
`weave policy check`) and compute its content `policy_digest`
(`sha256:` + SHA-256 of the **exact UTF-8 bytes** — not canonicalized JSON).
Parity with Rust and Python; errors never echo document bytes or field values.

```ts
import {
  loadPolicyFile,
  parsePolicyString,
  policyDigest,
} from "@weave-lang/sdk";

const report = parsePolicyString(`{"forbid_writes":true,"deny_tools":["charge"]}`);
console.log(report.policy_digest); // sha256:…
console.log(policyDigest(`{"forbid_writes":true}`));

const fromDisk = loadPolicyFile("/etc/weave/policy.json"); // regular file, max 1 MiB
```

### Audit-chain verification

Verify a `weave-mcp --audit-chain` JSONL log (or an in-memory line sequence)
with byte-for-byte SHA-256 parity against Rust / Python. Zero runtime
dependencies (`node:crypto`, `node:fs`). Failure reasons never echo raw line
bytes or field values.

```ts
import {
  AUDIT_CHAIN_GENESIS_HASH,
  computeAuditEntryHash,
  verifyAuditChainLines,
  verifyAuditLog,
} from "@weave-lang/sdk";

const result = verifyAuditLog("/var/log/weave-audit.jsonl", {
  // Optional pins (strict `sha256:` + 64 lowercase hex):
  expectedHead: process.env.WEAVE_AUDIT_HEAD,
  anchor: { seq: 1, hash: process.env.WEAVE_AUDIT_ANCHOR_HASH! },
});

if (!result.valid) {
  console.error(result.failureLine, result.failureReason);
} else {
  console.log(result.chainHead, result.totalEvents, result.denied);
}

// Or verify already-split lines (e.g. tests / golden vectors):
const lines = ["{...}\n", "{...}\n"];
verifyAuditChainLines(lines, { expectedHead: AUDIT_CHAIN_GENESIS_HASH });

const hash = computeAuditEntryHash({
  ts: "2024-01-15T12:00:00Z",
  decision: "allowed",
  seq: 1,
  prev_hash: AUDIT_CHAIN_GENESIS_HASH,
});
```

`verifyAuditLog` rejects non-regular files safely on Unix (`O_RDONLY|O_NONBLOCK`
+ `fstat`) so FIFOs / devices cannot hang the caller, and caps each line at
1 MiB.

### Errors

All extend `WeaveError`. Auth tokens are redacted from messages.

| Class | When |
| --- | --- |
| `WeaveHttpError` | Non-OK HTTP (`408` / `413` / `429` / `503` / `404` …); `sessionExpired` on expired session |
| `WeaveAuthError` | HTTP `401` / `403` |
| `WeaveTimeoutError` | `AbortSignal.timeout` fired |
| `WeaveProtocolError` | Bad JSON / JSON-RPC `error` object |
| `WeaveToolError` | Tool result with `isError: true` |
| `WeavePlanGateError` | `assertPlanAllowed` rejection |
| `WeaveSessionError` | Closed client / missing explicit `initialize` |

## Node snippet

```ts
import { WeaveClient, assertPlanAllowed } from "@weave-lang/sdk";

const client = new WeaveClient({
  url: process.env.WEAVE_MCP_URL ?? "http://127.0.0.1:8787/mcp",
  token: process.env.WEAVE_MCP_TOKEN,
});

try {
  const plan = await client.plan({ source: process.argv[2] ?? "print(1)\n" });
  assertPlanAllowed(plan, { denyEffects: ["irreversible"] });
  console.log(await client.run({ source: process.argv[2] ?? "print(1)\n" }));
} finally {
  await client.close();
}
```

## Vercel AI SDK–style integration

Use Weave as a pre-execution gate around tool-calling loops. The SDK has **no**
dependency on the AI SDK; wire it in your tool executor:

```ts
import { WeaveClient, assertPlanAllowed, denyIrreversible } from "@weave-lang/sdk";

const weave = new WeaveClient({ url: "http://127.0.0.1:8787/mcp" });

/** Drop this into a tool-call step before side effects run. */
export async function governAndRun(source: string) {
  const plan = await weave.plan({ source });
  assertPlanAllowed(plan, {
    ...denyIrreversible(),
    maxCalls: 32,
  });
  return weave.run({ source });
}
```

Point any MCP Streamable HTTP client at the same `http://HOST:PORT/mcp` URL;
this package is the typed, zero-dependency option for Node / edge runtimes.

## Development

```bash
npm ci
npm run typecheck    # tsc --noEmit
npm run build
npm test             # unit + schema conformance
# Live e2e (builds weave-mcp if needed):
WEAVE_MCP_INTEGRATION=1 npm run test:integration
```

Schema source of truth: `crates/weave-mcp/schemas/plan.v1.json` (also exposed as
MCP resource `weave://schemas/plan.v1.json`).
