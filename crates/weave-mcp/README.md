# weave-mcp

MCP server for checking, gating, running, and replaying Weave scripts (stdio or
`--http` Streamable HTTP).

## Policy hot-reload (`SIGHUP`)

When started with `--policy PATH`, Unix deployments can roll governance without
restarting or dropping sessions:

```bash
# Atomic replace, then signal
install -m 0644 new-policy.json /config/policy.json.tmp
mv /config/policy.json.tmp /config/policy.json
kill -HUP "$(pidof weave-mcp)"
```

- Reloads use the hardened `O_NONBLOCK` + fd `fstat` reader (1 MiB cap, BOM /
  unknown-field / duplicate rejection) and the same content `policy_digest` as
  `weave policy digest`.
- **Fail closed:** invalid, missing, FIFO, or oversized files leave the previous
  policy active; the process stays up.
- Without `--policy`, `SIGHUP` is a safe no-op (does not terminate).
- Metrics: `weave_mcp_policy_reloads_total{result="ok|error"}` (with `--metrics`).
- Audit: `event: "policy_reload"` with `outcome` + digests (with `--audit-log`;
  chain-safe under `--audit-chain`). Under `--audit-fail-closed`, a failed audit
  write aborts the swap so the live policy never drifts from the audit trail.

## Per-IP connection cap (`--max-connections-per-ip`)

Opt-in alongside the global `MAX_CONCURRENT_CONNECTIONS` (128) ceiling:

```bash
cargo run -p weave-mcp -- --http 127.0.0.1:8080 \
  --max-connections-per-ip 8 --metrics
```

- Keys on the TCP peer IP only (same canonicalization as `--rate-limit-rps`:
  IPv4-mapped → IPv4; IPv6 `/64`). Checked in the accept loop before a worker
  thread is spawned.
- Exceeded → `503` + `Retry-After: 1` + `{"error":"too many concurrent connections"}`
  via a short write timeout (accept loop never blocks on a slow client).
- Counter: `weave_mcp_http_connections_rejected_total` (per-IP **and** global
  connection-cap rejections; not rate-limit `429`s).

See [docs/mcp-http.md](../../docs/mcp-http.md) and
[docs/deployment.md](../../docs/deployment.md).
