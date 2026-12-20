# weave-mcp Streamable HTTP

`weave-mcp` still defaults to **stdio** MCP. Pass `--http` to serve the same
tools over [MCP Streamable HTTP](https://modelcontextprotocol.io/specification/2025-06-18/basic/transports#streamable-http)
so TypeScript, Go, Java, or any remote/sidecar client can call the Rust
check/plan/run/replay engine without FFI.

## Run

```bash
# Loopback (no auth required)
cargo run -p weave-mcp -- --http 127.0.0.1:8080

# Fail-closed server policy (stdio or HTTP). Missing/invalid policy exits non-zero.
cargo run -p weave-mcp -- --policy policies/ci.json --http 127.0.0.1:8080

# HMAC approval receipts + append-only JSONL audit log (stdio or HTTP)
WEAVE_APPROVAL_SECRET=... cargo run -p weave-mcp -- \
  --policy policies/ci.json \
  --approval-secret-env WEAVE_APPROVAL_SECRET \
  --audit-log /var/log/weave-mcp.jsonl \
  --audit-fail-closed \
  --receipt-max-ttl-secs 3600 \
  --receipt-ledger /var/lib/weave/receipts.jsonl \
  --http 127.0.0.1:8080

# Non-loopback requires a bearer token (fail-closed)
WEAVE_MCP_TOKEN=secret cargo run -p weave-mcp -- \
  --http 0.0.0.0:8080 --auth-token-env WEAVE_MCP_TOKEN --metrics

# Allow a non-loopback browser Origin (exact match)
cargo run -p weave-mcp -- --http 127.0.0.1:8080 \
  --allowed-origin https://app.example

# Optional body budget (default 1 MiB)
cargo run -p weave-mcp -- --http 127.0.0.1:8080 --max-body-bytes 1048576

# Opt-in per-client-IP rate limit (token bucket; peer IP only)
cargo run -p weave-mcp -- --http 127.0.0.1:8080 \
  --rate-limit-rps 20 --rate-limit-burst 40 --metrics

# Opt-in per-client-IP concurrent connection cap (accept-loop; peer IP only)
cargo run -p weave-mcp -- --http 127.0.0.1:8080 \
  --max-connections-per-ip 8 --metrics
```

Endpoints:

| Method | Path | Purpose |
| --- | --- | --- |
| `POST` | `/mcp` | JSON-RPC requests and notifications |
| `DELETE` | `/mcp` | Close `Mcp-Session-Id` |
| `GET` | `/mcp` | `405 Method Not Allowed` (`Allow: POST, DELETE`; no SSE) |
| `GET` | `/healthz` | Liveness (`{"status":"ok",...}`) |
| `GET` | `/readyz` | Readiness (`200 {"status":"ready"}` / `503 {"status":"draining"}`) |
| `GET` | `/metrics` | Prometheus text (opt-in `--metrics`; same Bearer auth as `/mcp`) |

Production packaging (Dockerfile, Kubernetes probes, scrape config, checklist):
[deployment.md](deployment.md).

Security defaults:

- Non-loopback binds without a token are **rejected** at startup unless you pass
  `--allow-unauthenticated-non-loopback` (insecure).
- When a token is configured (`--auth-token-env`, `--bearer-token`, or
  `WEAVE_MCP_TOKEN`), every request — including `/metrics` — needs
  `Authorization: Bearer <token>` (constant-time compare). Missing/wrong token →
  `401` with `WWW-Authenticate: Bearer`.
- `--metrics` requires `--http` (stdio has no HTTP endpoint); fail-closed exit 1.
- `SIGTERM` / `SIGINT` drain in-flight requests up to `--shutdown-grace-secs`
  (default `10`, must be `1..=86400`, requires `--http`) then exit `0`.
  Non-numeric / `0` / `>86400` values fail closed at startup.
- **`SIGHUP` policy hot-reload** (Unix; Windows no-op): with `--policy PATH`,
  reloads the same path atomically without dropping HTTP/stdio sessions.
  Invalid / missing / FIFO / oversized files **fail closed** (previous policy
  stays active). Without `--policy`, `SIGHUP` is a safe no-op. The handler is
  installed before startup config I/O so a reload during boot cannot terminate
  the process or be lost. Emits `weave_mcp_policy_reloads_total{result="ok|error"}`
  and an audit `policy_reload` line when `--audit-log` is set. Under
  `--audit-fail-closed`, a failed audit write aborts the swap.
- **`--header-timeout-secs SECS`** (default `5`, requires `--http`): wall-clock
  budget for the HTTP request line and headers (`>= 1`, `<=` the 30s request
  timeout). Body reads still use the full request timeout. Slowloris clients
  that drip the request line get `408 Request Timeout` at this deadline.
- Duplicate `Content-Length`, `Transfer-Encoding`, `Origin`, `Authorization`,
  or `Mcp-Session-Id` headers are rejected with `400` (fail closed; no silent
  first/last-wins).
- **`--rate-limit-rps N`** (opt-in, requires `--http`): per-client-IP token
  bucket at sustained `N` req/s (`1..=100000`). **`--rate-limit-burst M`**
  sets burst capacity (`1..=1000000`; defaults to `N`). Burst without rps
  fails closed at startup. Keys on the TCP peer `IpAddr` only (never
  `X-Forwarded-For`; IPv6 is keyed by `/64`). Rate limiting runs **immediately
  after the request line** (before headers/body) and before bearer auth on
  every path except `GET /healthz` and `GET /readyz` (query string ignored), so
  probe traffic never gets `429` while already-limited floods cannot pin a
  worker on a declared large body. Exceeded → `429 Too Many Requests` with
  `Retry-After` (≥ 1), `Cache-Control: no-store`, and
  `{"error":"rate limit exceeded"}` (no client IP echo). Counter
  `weave_mcp_http_rate_limited_total` increments on each `429` when
  `--metrics` is enabled. The IP table is capped (4096); actively denying
  buckets are never evicted (fail closed for new keys when saturated).
- **`--max-connections-per-ip N`** (opt-in, requires `--http`): max concurrent
  TCP connections per canonical client IP (`1..=128`, same ceiling as the
  global connection cap). Same peer-IP keying as rate limiting (never
  `X-Forwarded-For`; IPv6 `/64`). Checked in the accept loop **before**
  spawning a worker. Exceeded → `503 Service Unavailable` with
  `Retry-After: 1`, `Cache-Control: no-store`, and
  `{"error":"too many concurrent connections"}` written under a short
  timeout so a stalled TCP window cannot block accept. Counter
  `weave_mcp_http_connections_rejected_total` counts per-IP **and** global
  connection-cap `503`s (not rate-limit `429`s) when `--metrics` is on.
- **`--probe URL`**: one-shot HTTP/1.1 `GET` for Kubernetes exec probes (no
  `curl`/`wget`). Accepts `http://host:port/path` only (IPv6 as
  `http://[::1]:8080/readyz`). Optional `--auth-token-env VAR` sends
  `Authorization: Bearer` (token never logged or printed). Exit `0` iff the
  status line is `200`; otherwise exit `1`. Incompatible with server flags
  (`--http`, `--config`, `--policy`, `--audit-log`, `--metrics`,
  `--receipt-ledger`, …).
- **Origin (DNS rebinding):** if a browser sends `Origin`, it must be a loopback
  origin (`http(s)://localhost`, `127.0.0.1`, `[::1]`, any port) or an exact
  `--allowed-origin`. Other Origins → `403`. Requests without `Origin` (curl,
  Go, Node) are allowed.
- Bodies larger than `--max-body-bytes` → `413` and the connection is closed
  immediately (no drain of the declared length).
- `Transfer-Encoding: chunked` is decoded with the same body budget; other
  encodings → `501`. Oversized chunks → `413`.
- Request/header lines are capped; oversized request line → `414`, oversized
  header line / header block → `431`. Concurrent connections are capped
  globally (and optionally per IP via `--max-connections-per-ip`);
  each request has a wall-clock read deadline (slowloris-resistant).
- `POST /mcp` requires `Content-Type: application/json`.
- Unknown or expired `Mcp-Session-Id` → `404` (not `400`).

`initialize` returns an `Mcp-Session-Id` response header. Send it on later
requests. One-shot clients may omit it.

## Tools and plan schema

Same tools as stdio: `weave_check`, `weave_plan`, `weave_gate`, `weave_run`,
`weave_replay`, plus configured scripted/upstream tools.

`weave_plan` returns text (summary + JSON line) **and** `structuredContent`
holding the plan.v1 object. Clients can generate typed bindings from:

- `outputSchema` on `weave_plan` in `tools/list`
- MCP resource `weave://schemas/plan.v1.json` (`resources/list` / `resources/read`)
- Checked-in file `crates/weave-mcp/schemas/plan.v1.json`
- Rust helper `weave_mcp::plan_output_schema()`

### `--policy` and `weave_gate`

`--policy PATH` loads a fail-closed policy JSON at startup (same schema as
`weave gate --policy`: `deny_unknown_fields`, strict `deny_effects` /
`require_approval_for_effects`). Missing, unreadable, malformed, unknown-key,
or invalid-effect policies make `weave-mcp` exit non-zero immediately — it
never serves without the requested policy.

On Unix, send `SIGHUP` to reload `PATH` live (write temp + `rename`, then
`kill -HUP <pid>`). Reloads use the same hardened reader + `policy_digest` as
`weave policy digest`. Failures keep the previous policy; sessions and
`/healthz` stay up.

Policy fields:

| Field | Semantics |
| --- | --- |
| `policy_id` | Optional stable id. Empty/whitespace rejected at parse. When set, verified receipts must carry the same `policy_id` |
| `forbid_writes` | Deny when `plan.may_write` |
| `deny_effects` | Deny listed effects (`pure`/`read`/`reversible`/`irreversible`) |
| `require_approval_for_effects` | Require a valid HMAC `ApprovalReceipt` when the plan includes any listed effect |
| `deny_tools` / `allow_tools` | Deny listed names / require allow-list. **Use the prefixed tool names** clients see in `tools/list` (for example `github_create_issue`), not bare upstream names |
| `max_calls` / `max_fan_out` / `max_stages` | Upper bounds; unbounded plans fail closed |

When a server policy is active, it is enforced on **both**:

1. **`weave_run`** — the script is statically planned and evaluated **before any
   tool call**.
2. **Direct `tools/call` forwarding** — each exposed upstream or scripted tool
   is checked (via a one-call plan / `Policy::evaluate_direct_call`) **before**
   the call is forwarded or executed.

A denial returns `isError: true` with `structuredContent`
`{ allowed, plan_hash, violations, plan }` and executes **zero**
upstream/scripted tool invocations.

### `--approval-secret-env` and `approval_receipt`

`--approval-secret-env VAR` reads the HMAC-SHA256 secret from environment
variable `VAR` (never pass secrets as CLI flags — `ps` can see them). Unset or
empty `VAR` exits non-zero at startup.

When the policy lists `require_approval_for_effects`, `weave_run` / `weave_gate`
accept an optional `approval_receipt` argument. Receipts match Python
`weave.governance.ApprovalReceipt`, Rust `weave::receipt::ApprovalReceipt`, and
TypeScript `@weave-lang/sdk` `mintApprovalReceipt` /
`verifyApprovalReceipt` (canonical sorted-key JSON signing payload, lowercase hex
HMAC, optional `expires_at`, `deny_unknown_fields`). Verification is
constant-time and fail-closed (missing/empty secret, invalid hex, wrong
signature, plan-hash mismatch, expired `expires_at <= now`). `expires_at` accepts
strict RFC 3339 with `Z` or numeric offsets (e.g. `+05:30`); offsets are converted to
UTC. Invalid offsets fail closed. The same receipts work with
`weave gate --approval-receipt` (see [cli.md](cli.md)).

Without `--receipt-ledger`, receipts remain reusable for the same `plan_hash`
until `expires_at`. Operators should set a short `expires_at` (and optionally
`--receipt-max-ttl-secs`) so a stolen receipt cannot approve the same plan
indefinitely.

A verified receipt **only** satisfies `require_approval_for_effects`. It never
overrides hard denials (`forbid_writes`, `deny_effects`, `deny_tools`,
`allow_tools`, `max_calls`, `max_fan_out`, `max_stages`). When the active policy
sets `policy_id`, the receipt must carry the same id. When
`receipt.allowed_writes` is non-empty, every `reversible` / `irreversible` tool
in the plan must be listed (empty `allowed_writes` stays backward-compatible).
If the policy requires approval and `--approval-secret-env` was not set,
`weave_run` still fails closed (cannot verify → deny, zero upstream calls).
Error messages and audit lines never echo the secret or signature.

### `--receipt-max-ttl-secs` and `--receipt-ledger`

`--receipt-max-ttl-secs SECS` (positive `u64`, `>= 1`) rejects any receipt that
omits `expires_at` or whose `expires_at` is greater than `now + SECS`. Requires
`--approval-secret-env` (else exit 1 at startup). Non-numeric / `0` values also
exit 1.

`--receipt-ledger PATH` enables **single-use** replay protection:

- Requires `--approval-secret-env` (else exit 1).
- Rejects directories and non-regular files via `fs::metadata` before open (FIFOs
  never hang). Creates the file if missing; unwritable paths exit 1.
- Stores **only** the lowercase hex SHA-256 digest of `receipt.signature` (JSONL
  with `receipt_digest` + `consumed_at`). Never the raw HMAC signature or secret.
- Loads previously consumed digests on startup so protection survives restarts.
  **Any non-empty truncated/corrupt/unparseable ledger line fails closed at
  startup** (exit 1) — never silently skipped.
- An in-process `Mutex` plus an exclusive OS file lock (`File::lock`) serialize
  refresh + check + append across threads **and** processes sharing the same
  path, so concurrent `weave-mcp` replicas admit **at most one** success; the
  loser is denied with **zero** upstream calls. Each append uses `flush` +
  `sync_data` for crash durability. Ledger write/sync failures also fail closed.
- **Consumption happens only on `weave_run`**, never on dry-run `weave_gate`.
  `weave_gate` performs a **read-only** `is_consumed` check (refreshing new
  bytes under the lock, never appending):
  - unused valid receipt → `allowed: true` and **not** consumed, so
    `gate()` → `run()` still succeeds once;
  - already-consumed receipt → `allowed: false` (violation: already used);
  - after a successful `run()`, a second `gate()` / `run()` with the same
    receipt is denied.

### `--audit-log`, `--audit-fail-closed`, and `--audit-chain`

`--audit-log PATH` opens `PATH` in append mode (`create(true).append(true)`). A
directory or unwritable path exits non-zero at startup. Each `weave_run`,
`weave_gate`, and direct upstream/scripted `tools/call` appends one JSON line
(mutex-serialized for concurrent `--http` requests, flushed after write):

| Field | Notes |
| --- | --- |
| `ts` | RFC 3339 UTC |
| `transport` | `"stdio"` or `"http"` |
| `session_id` | Present for HTTP sessions |
| `event` | `"weave_run"` / `"weave_gate"` / `"direct_tool_call"` |
| `tool` | Direct call tool name |
| `plan_hash` | When a plan was computed |
| `decision` | `"allowed"` / `"denied"` / `"error"` |
| `approved_by` | Approver from a verified receipt (never the signature) |
| `violations` | String array when denied |
| `duration_ms` | Wall-clock duration |
| `seq` / `prev_hash` / `entry_hash` | Present only with `--audit-chain` |

Privacy: the audit log never records raw bearer tokens, HMAC secrets, receipt
signatures, script bodies, or tool arguments. Write errors never echo secrets.

`--audit-fail-closed` (stdio and `--http`) requires `--audit-log` at startup.
When set, the authorization / intent audit record is written and flushed
**before** any upstream tool invocation; a write/flush failure aborts the
request with an error and **zero** upstream calls. Without the flag, write
errors are logged to stderr and execution continues (historical behavior).

`--audit-chain` requires `--audit-log`. Every emitted line includes a
tamper-evident SHA-256 hash chain (`seq` starting at 1, `prev_hash`,
`entry_hash` over canonical JSON excluding `entry_hash`). Existing non-empty
logs are fully verified at startup (fail closed on tamper, truncation, blank
lines, or gaps). Chain updates use exclusive `File::lock`, a Unix
`(st_dev, st_ino)` swap guard, last-entry tail-byte re-hash before catch-up,
and `flush` + `sync_data`; in-memory chain state advances only after a durable
write. Verify offline with `weave audit LOG --verify-chain` (optional
`--expected-head` / `--anchor` / `--head-anchor PATH` / `--checkpoint PATH`
for external checkpoints). Optional `--audit-head-anchor PATH` atomically
rewrites a tip pin `{"seq":N,"hash":"sha256:…"}` after every durable append;
`--audit-checkpoint PATH` (with optional `--audit-checkpoint-every N`,
default 1) appends mid-chain JSONL pins. Without `--audit-chain`, the
historical audit record format is unchanged.

Use three distinct regular files in trusted directories. When external anchors
are enabled the writer rejects symbolic links for these files. Protect the pins
separately from the log. If someone can rewrite all three, verification cannot
establish an independent history. Startup verifies pins in the normal log scan
and retains the checkpoint list in memory. Use a larger checkpoint interval to
keep that list smaller. An error updating a pin can occur after a log record has
been durably appended. Inspect the files before retrying.

`weave_gate` evaluates without running:

| Argument | Required | Notes |
| --- | --- | --- |
| `script` | yes | Weave source to gate |
| `policy` | no | Inline policy object; malformed / unknown keys → tool error |
| `approval_receipt` | no | Optional HMAC receipt; use to test validity before `weave_run` |
| `tools` | no | Same scripted tool overrides as `weave_plan` / `weave_run` |

If the server has `--policy`, `weave_gate` uses it by default. An inline
`policy` is evaluated **in addition**; it can only add restrictions and cannot
weaken or bypass the server policy. With neither a server `--policy` nor an
inline `policy`, `weave_gate` evaluates an empty policy (always allowed aside
from check/plan errors). The result is JSON text plus `structuredContent` with
`allowed`, `plan_hash` (Python `plan_hash` parity), `violations`, optional
`approved_by`, and `plan` (plan.v1). The shared Rust evaluator lives in
`weave::governance` so `weave-cli` and `weave-mcp` cannot drift.

## Kubernetes exec probes (`--probe`)

Slim/distroless images often lack `curl`. Use the built-in probe binary mode
(same process image, no extra packages; bearer token stays in the environment):

```bash
weave-mcp --probe http://127.0.0.1:8080/healthz --auth-token-env WEAVE_MCP_TOKEN
weave-mcp --probe http://127.0.0.1:8080/readyz --auth-token-env WEAVE_MCP_TOKEN
# IPv6 loopback:
weave-mcp --probe 'http://[::1]:8080/readyz' --auth-token-env WEAVE_MCP_TOKEN
```

Exit `0` only when the response status line is HTTP `200`. Non-`http://` URLs,
missing host/port, CR/LF injection, and incompatible server flags fail closed
with exit `1`. See [deployment.md](deployment.md) for the sample manifest.

Prometheus `weave_mcp_approvals_total` outcomes: `accepted`, `rejected`,
`replayed` (clean single-use denial), and `error` (ledger integrity / I/O
failure such as an inode swap). Opt-in rate limiting also exports
`weave_mcp_http_rate_limited_total` (count of HTTP `429` responses).
Connection-cap rejections (global or `--max-connections-per-ip`) export
`weave_mcp_http_connections_rejected_total` (count of accept-loop HTTP `503`s).

## curl

```bash
# Health
curl -s http://127.0.0.1:8080/healthz

# Initialize (capture session id)
curl -sD - http://127.0.0.1:8080/mcp \
  -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"curl","version":"0"}}}'

# Plan a script (replace SESSION)
curl -s http://127.0.0.1:8080/mcp \
  -H 'Content-Type: application/json' \
  -H 'Mcp-Session-Id: SESSION' \
  -d '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"weave_plan","arguments":{"source":"print(1)\n"}}}'

# With bearer auth
curl -s http://127.0.0.1:8080/mcp \
  -H 'Authorization: Bearer secret' \
  -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"ping"}'

# GET /mcp is not an SSE endpoint
curl -sI http://127.0.0.1:8080/mcp
# -> HTTP/1.1 405 Method Not Allowed
```

## TypeScript (`fetch`)

```ts
const base = "http://127.0.0.1:8080";
const headers: Record<string, string> = {
  "Content-Type": "application/json",
  // Authorization: "Bearer secret",
};

async function rpc(method: string, params: unknown, id = 1, session?: string) {
  const res = await fetch(`${base}/mcp`, {
    method: "POST",
    headers: session ? { ...headers, "Mcp-Session-Id": session } : headers,
    body: JSON.stringify({ jsonrpc: "2.0", id, method, params }),
  });
  if (!res.ok) throw new Error(`${res.status} ${await res.text()}`);
  const nextSession = res.headers.get("Mcp-Session-Id") ?? session;
  return { session: nextSession, body: await res.json() };
}

const init = await rpc("initialize", {
  protocolVersion: "2025-06-18",
  capabilities: {},
  clientInfo: { name: "ts", version: "0" },
});
const session = init.session!;

const plan = await rpc(
  "tools/call",
  {
    name: "weave_plan",
    arguments: {
      source: 'for t in ["T-1", "T-2"]:\n    close(t)\n',
      tools: [
        {
          name: "close",
          effect: "reversible",
          arity: 1,
          behavior: "const",
          result: { t: "str", v: "closed" },
          writes: ["ticket:{0}"],
        },
      ],
    },
  },
  2,
  session,
);

const structured = plan.body.result.structuredContent;
console.log(structured.may_write, structured.calls.length);
```

Official MCP TypeScript clients that speak Streamable HTTP can point at
`http://127.0.0.1:8080/mcp` the same way. If the client runs in a browser on a
non-loopback origin, list that origin with `--allowed-origin`.

## Go

```go
package main

import (
	"bytes"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
)

func rpc(client *http.Client, url, session, token string, id int, method string, params any) (string, map[string]any, error) {
	payload, _ := json.Marshal(map[string]any{
		"jsonrpc": "2.0", "id": id, "method": method, "params": params,
	})
	req, _ := http.NewRequest(http.MethodPost, url, bytes.NewReader(payload))
	req.Header.Set("Content-Type", "application/json")
	if token != "" {
		req.Header.Set("Authorization", "Bearer "+token)
	}
	if session != "" {
		req.Header.Set("Mcp-Session-Id", session)
	}
	res, err := client.Do(req)
	if err != nil {
		return "", nil, err
	}
	defer res.Body.Close()
	body, _ := io.ReadAll(res.Body)
	if res.StatusCode != 200 {
		return "", nil, fmt.Errorf("status %d: %s", res.StatusCode, body)
	}
	var parsed map[string]any
	if err := json.Unmarshal(body, &parsed); err != nil {
		return "", nil, err
	}
	return res.Header.Get("Mcp-Session-Id"), parsed, nil
}

func main() {
	client := &http.Client{}
	url := "http://127.0.0.1:8080/mcp"
	session, init, err := rpc(client, url, "", "", 1, "initialize", map[string]any{
		"protocolVersion": "2025-06-18",
		"capabilities":    map[string]any{},
		"clientInfo":      map[string]any{"name": "go", "version": "0"},
	})
	if err != nil {
		panic(err)
	}
	fmt.Println("server", init["result"])

	_, plan, err := rpc(client, url, session, "", 2, "tools/call", map[string]any{
		"name": "weave_plan",
		"arguments": map[string]any{
			"source": "print(1)\n",
		},
	})
	if err != nil {
		panic(err)
	}
	fmt.Println(plan["result"])
}
```

## Stdio unchanged

Omit `--http` and `weave-mcp` speaks newline-delimited (or Content-Length)
JSON-RPC on stdin/stdout exactly as before.
