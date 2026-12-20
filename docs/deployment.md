# Deploying `weave-mcp` (HTTP)

This page is the production ops pack for `weave-mcp --http`: container image,
Kubernetes probes, Prometheus scrape, and the security checklist. Pair it with
[mcp-http.md](mcp-http.md) for the protocol and flag reference.

## Container image

The repo root [`Dockerfile`](../Dockerfile) is a multi-stage build:

1. **Builder** — `rust:1.99.1-bookworm`, `cargo build --release --locked -p weave-mcp -p weave-cli`
2. **Runtime** — `debian:bookworm-slim` + `ca-certificates`, non-root `USER 65532:65532`,
   `EXPOSE 8080`, `ENTRYPOINT ["/usr/local/bin/weave-mcp"]`

**No published container image yet.** Build from this repository. Do not assume
a `ghcr.io/...` tag exists until a release explicitly publishes one.

```bash
docker build -t weave-mcp:local .
docker run --rm --read-only \
  --user 65532:65532 \
  --tmpfs /tmp:rw,size=16m \
  -e WEAVE_MCP_TOKEN=change-me \
  -e WEAVE_APPROVAL_SECRET=change-me-too \
  -p 8080:8080 \
  -v "$PWD/config:/config:ro" \
  -v "$PWD/data:/data" \
  weave-mcp:local \
  --http 0.0.0.0:8080 \
  --auth-token-env WEAVE_MCP_TOKEN \
  --approval-secret-env WEAVE_APPROVAL_SECRET \
  --policy /config/policy.json \
  --audit-log /data/audit.jsonl \
  --audit-fail-closed \
  --audit-chain \
  --audit-head-anchor /data/head.json \
  --audit-checkpoint /data/checkpoints.jsonl \
  --receipt-ledger /data/receipts.jsonl \
  --receipt-max-ttl-secs 3600 \
  --header-timeout-secs 5 \
  --rate-limit-rps 20 \
  --rate-limit-burst 40 \
  --max-connections-per-ip 8 \
  --metrics \
  --shutdown-grace-secs 30
```

Mount `/config` (policy) and `/data` (audit, anchors, ledger) as volumes. The
image is compatible with a read-only root filesystem when those paths are
writable mounts. Bind mounts keep host ownership: `/data` must be writable by
UID/GID `65532`, and `/config/policy.json` must be readable by that user.
Kubernetes `fsGroup: 65532` on the data volume covers that for the sample
Deployment below. CI builds and smoke-tests this image on pull requests (see
the `docker` job in [`.github/workflows/ci.yml`](../.github/workflows/ci.yml));
it does not push to a registry.

Probe from inside the same container (no `curl` in the slim image):

```bash
docker exec <container> \
  /usr/local/bin/weave-mcp --probe http://127.0.0.1:8080/healthz \
  --auth-token-env WEAVE_MCP_TOKEN
```

## Kubernetes

Copy-pasteable `Deployment` + `Service`. Adjust image, secrets, and storage class.

```yaml
apiVersion: v1
kind: Namespace
metadata:
  name: weave
---
apiVersion: v1
kind: Secret
metadata:
  name: weave-mcp-secrets
  namespace: weave
type: Opaque
stringData:
  WEAVE_MCP_TOKEN: "replace-with-long-random-token"
  WEAVE_APPROVAL_SECRET: "replace-with-long-random-hmac-secret"
---
apiVersion: v1
kind: ConfigMap
metadata:
  name: weave-mcp-policy
  namespace: weave
data:
  policy.json: |
    {
      "policy_id": "prod-v1",
      "forbid_writes": false,
      "require_approval_for_effects": ["irreversible"]
    }
---
apiVersion: v1
kind: PersistentVolumeClaim
metadata:
  name: weave-mcp-data
  namespace: weave
spec:
  accessModes: ["ReadWriteOnce"]
  resources:
    requests:
      storage: 5Gi
---
apiVersion: apps/v1
kind: Deployment
metadata:
  name: weave-mcp
  namespace: weave
spec:
  # ReadWriteOnce PVC below: keep replicas at 1. For multi-replica, use a
  # ReadWriteMany volume (or per-replica PVCs) for --audit-log / --receipt-ledger.
  replicas: 1
  selector:
    matchLabels:
      app: weave-mcp
  template:
    metadata:
      labels:
        app: weave-mcp
      annotations:
        prometheus.io/scrape: "true"
        prometheus.io/port: "8080"
        prometheus.io/path: "/metrics"
    spec:
      terminationGracePeriodSeconds: 40
      securityContext:
        runAsNonRoot: true
        runAsUser: 65532
        runAsGroup: 65532
        fsGroup: 65532
        seccompProfile:
          type: RuntimeDefault
      containers:
        - name: weave-mcp
          # Build locally (`docker build -t weave-mcp:local .`) or pin your own
          # registry tag after you publish one. There is no official GHCR image yet.
          image: weave-mcp:local
          imagePullPolicy: IfNotPresent
          args:
            - --http
            - 0.0.0.0:8080
            - --auth-token-env
            - WEAVE_MCP_TOKEN
            - --approval-secret-env
            - WEAVE_APPROVAL_SECRET
            - --policy
            - /config/policy.json
            - --audit-log
            - /data/audit.jsonl
            - --audit-fail-closed
            - --audit-chain
            - --audit-head-anchor
            - /data/head.json
            - --audit-checkpoint
            - /data/checkpoints.jsonl
            - --receipt-ledger
            - /data/receipts.jsonl
            - --receipt-max-ttl-secs
            - "3600"
            - --header-timeout-secs
            - "5"
            - --rate-limit-rps
            - "20"
            - --rate-limit-burst
            - "40"
            - --max-connections-per-ip
            - "8"
            - --metrics
            - --shutdown-grace-secs
            - "30"
          ports:
            - name: http
              containerPort: 8080
          envFrom:
            - secretRef:
                name: weave-mcp-secrets
          volumeMounts:
            - name: policy
              mountPath: /config
              readOnly: true
            - name: data
              mountPath: /data
          securityContext:
            allowPrivilegeEscalation: false
            readOnlyRootFilesystem: true
            capabilities:
              drop: ["ALL"]
          # Bearer auth applies to every path (including probes). Kubernetes
          # httpGet headers cannot expand Secret env vars, so use the built-in
          # `weave-mcp --probe` (no curl/wget; token stays in env, not argv).
          livenessProbe:
            exec:
              command:
                - /usr/local/bin/weave-mcp
                - --probe
                - http://127.0.0.1:8080/healthz
                - --auth-token-env
                - WEAVE_MCP_TOKEN
            initialDelaySeconds: 5
            periodSeconds: 10
          readinessProbe:
            exec:
              command:
                - /usr/local/bin/weave-mcp
                - --probe
                - http://127.0.0.1:8080/readyz
                - --auth-token-env
                - WEAVE_MCP_TOKEN
            initialDelaySeconds: 3
            periodSeconds: 5
          resources:
            requests:
              cpu: 100m
              memory: 128Mi
            limits:
              cpu: "1"
              memory: 512Mi
      volumes:
        - name: policy
          configMap:
            name: weave-mcp-policy
        - name: data
          persistentVolumeClaim:
            claimName: weave-mcp-data
---
apiVersion: v1
kind: Service
metadata:
  name: weave-mcp
  namespace: weave
spec:
  selector:
    app: weave-mcp
  ports:
    - name: http
      port: 8080
      targetPort: http
```

Notes:

- `terminationGracePeriodSeconds` should exceed `--shutdown-grace-secs` so the
  process can drain in-flight `/mcp` work after `SIGTERM` (Kubernetes sends
  SIGTERM, then SIGKILL when the grace period elapses). `--shutdown-grace-secs`
  is capped to `1..=86400` and requires `--http`.
- `/healthz` is liveness (always `200` while the process is up). `/readyz`
  returns `503 {"status":"draining"}` once shutdown is signaled.
- Exec probes use `weave-mcp --probe http://127.0.0.1:8080/... --auth-token-env
  WEAVE_MCP_TOKEN` so the slim image works without `curl`/`wget` and without
  putting the bearer token on process `argv`.
- The sample PVC is `ReadWriteOnce` with `replicas: 1`. Multi-replica
  deployments need a `ReadWriteMany` volume (or per-replica PVCs) for shared
  `--audit-log` / `--receipt-ledger` paths. With `--audit-chain`, processes
  sharing one audit file catch up under `File::lock` before each append
  (blank lines rejected; last-entry tail bytes re-hashed so truncate-and-pad
  cannot resume the old chain). Still pin `chain_head` externally with
  `weave audit --verify-chain --expected-head …` (and optional `--anchor
  SEQ:sha256:…` checkpoints) to detect silent tail truncation between runs.

## Prometheus scrape

`GET /metrics` is opt-in (`--metrics`) and uses the same Bearer check as `/mcp`
when `--auth-token-env` / `--bearer-token` / `WEAVE_MCP_TOKEN` is configured.

```yaml
scrape_configs:
  - job_name: weave-mcp
    metrics_path: /metrics
    scheme: http
    authorization:
      type: Bearer
      credentials_file: /etc/prometheus/weave-mcp-token
    static_configs:
      - targets: ["weave-mcp.weave.svc.cluster.local:8080"]
```

Exposed series (low cardinality only):

| Metric | Type | Labels |
| --- | --- | --- |
| `weave_mcp_http_requests_total` | counter | `status="2xx\|4xx\|5xx"` |
| `weave_mcp_policy_decisions_total` | counter | `decision="allowed\|denied\|error"` |
| `weave_mcp_approvals_total` | counter | `outcome="accepted\|rejected\|replayed\|error"` |
| `weave_mcp_audit_write_errors_total` | counter | — |
| `weave_mcp_http_rate_limited_total` | counter | — |
| `weave_mcp_http_connections_rejected_total` | counter | — |
| `weave_mcp_policy_reloads_total` | counter | `result="ok\|error"` |
| `weave_mcp_inflight_requests` | gauge | — |

No tool names, args, session IDs, approver PII, secrets, or signatures appear in
label values or metric text.

## Recovering an incomplete checkpoint line

`--audit-checkpoint` appends one JSONL pin per interval and `fsync`s the file.
If the process crashes mid-write, the last line may lack a trailing newline.
On the next start Weave fails closed and does **not** silently discard the
incomplete bytes (that would hide tampering). The exact error depends on where
the write stopped: a complete JSON object without a trailing newline is
reported as `truncated line`; a crash that cuts the line in the middle of the
JSON is reported as `malformed anchor JSON`.

Safe operator recovery:

1. Stop writers that use the same `--audit-log` / `--audit-checkpoint` paths.
2. Verify the audit log against known-good external pins that were already
   durable before the crash, for example:
   ```bash
   weave audit /data/audit.jsonl --verify-chain \
     --head-anchor /data/head.anchor.json
   ```
   If you keep an out-of-band copy of earlier checkpoint lines (or a backup of
   the checkpoint file from before the crash), verify against that copy too.
3. Back up the damaged checkpoint file before editing:
   ```bash
   cp -a /data/ckpt.anchor.jsonl /data/ckpt.anchor.jsonl.crash.bak
   ```
4. Inspect the final incomplete line (no trailing newline). Confirm it is a
   partial write — not a forged complete record — then remove **only** that
   incomplete trailing fragment, leaving every prior complete `\n`-terminated
   pin untouched. Prefer a reviewed edit or restore from the pre-crash backup
   over automated truncation scripts.
5. Re-verify the audit log with the repaired checkpoint file, then restart
   `weave-mcp` with the same `--audit-chain` / `--audit-head-anchor` /
   `--audit-checkpoint` flags.

If step 2 fails, treat the log or anchors as compromised: restore from backup
rather than trimming pins until verification passes.

## Security checklist

- [ ] `--auth-token-env WEAVE_MCP_TOKEN` (or `--bearer-token` / env) on every
      non-loopback bind; never commit the token
- [ ] `--policy` fail-closed at startup; treat missing/invalid policy as deploy failure
- [ ] Prefer `SIGHUP` (atomic rename of policy file) over pod restart for policy
      rolls; confirm `weave_mcp_policy_reloads_total` and audit `policy_reload`
- [ ] `--audit-log` on a durable volume **and** `--audit-fail-closed`
      (optional `--audit-chain` with `--audit-head-anchor` /
      `--audit-checkpoint`; verify with `weave audit --verify-chain
      --expected-head …` / `--anchor …` / `--head-anchor` / `--checkpoint`, so
      tail truncation and rollbacks are detectable — in-log
      edits/deletes/reorders/blank-pads are caught by the chain alone)
- [ ] `--approval-secret-env WEAVE_APPROVAL_SECRET` (HMAC); never pass the secret on argv
- [ ] `--receipt-max-ttl-secs` sized to your approval workflow
- [ ] `--receipt-ledger` on a durable volume (single-use digests; inode-swap fail-closed)
- [ ] `--metrics` only when scraped over authenticated paths
- [ ] `--header-timeout-secs` at the default 5s (or a value you sized; must be
      `>= 1` and `<=` the 30s request timeout) so slow header drips time out
      without shortening the body budget
- [ ] Optional `--rate-limit-rps` / `--rate-limit-burst` sized to your clients
      (`/healthz` + `/readyz` stay exempt; peer IP only)
- [ ] Optional `--max-connections-per-ip` to stop one IP from filling the
      global connection cap with slow/idle sockets (peer IP only)
- [ ] Non-root UID `65532`, `readOnlyRootFilesystem: true`, dropped capabilities
- [ ] `/healthz` liveness + `/readyz` readiness; `terminationGracePeriodSeconds` > `--shutdown-grace-secs`

Related: [mcp-http.md](mcp-http.md), [production.md](production.md),
[observability.md](observability.md), [SECURITY.md](../SECURITY.md).
