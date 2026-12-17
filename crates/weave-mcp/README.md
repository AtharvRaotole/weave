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

See [docs/mcp-http.md](../../docs/mcp-http.md) and
[docs/deployment.md](../../docs/deployment.md).
