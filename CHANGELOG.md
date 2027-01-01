# Changelog

## [Unreleased]

## [1.5.5] - 2027-01-01

- Documentation only; no code changes.

## [1.5.4] - 2027-01-01

- Documentation only; no code changes. The docs now mention only the current
  version.

## [1.5.3] - 2027-01-01

- Documentation only; no code changes. The README now shows the BFCL results
  with native function calling given the same `recover_v3` recovery prompt
  that the Weave arm uses.

## [1.5.2] - 2027-01-01

- Large tool results shown back to the model keep their structure: top-level
  fields stay visible, and long lists keep a head, a tail, and a length.
  This applies to compact `print` output and to WriteGate pause reports.
  The aim is to keep useful fields visible when a result is large.
- WriteGate pause text names whether a write used a list choice or a value
  from a result the model has not seen. A failed run lists earlier calls
  that already committed, so those writes are not repeated.
- Compact tool rules say that backend state persists across scripts.
- Reclaiming a failed write-ledger row checks that the tool, plan, and
  arguments still match.

## [1.5.1] - 2026-12-31

- The default write ledger no longer treats a backend error result as a
  committed write. A dict with a non-null `error` value, or a non-null value
  under a declared `error_key`, is stored as failed and is not replayed. The
  next identical call runs against the backend again. `{"error": None}` stays
  a success. A committed write is still replayed and is not executed twice,
  including an irreversible write. A raised exception, timeout, or transport
  failure stays indeterminate, and the next identical call is refused.
  `legacy_defaults=True` is unchanged: it does not install a write ledger.

## [1.5.0] - 2026-12-29

- Safe defaults for `WeaveTool`: write ledger on, deny-overrides policy
  combining, runtime-derived write targets denied unless approval, a write
  gate, or `allow_runtime_write_targets=True` is set. Pass
  `legacy_defaults=True` to restore 1.4.1 behavior.
- Failed `Engine.run` attaches `trace_json` on the exception. Declared
  `compensate=` tools run in reverse commit order after a failure.
- Irreversible tools never retry. A read-labeled tool that records a write
  through `weave.note_write` is halted.
- Rust gate accepts `max_writes` and denies unbounded write counts. It also
  denies runtime write targets unless `allow_runtime_write_targets` is true.
- Python `RulePolicy` `max_writes` / `max_calls` now fail closed when a plan
  count is unbounded (`max_count` or `max_calls` is `None`). Previously those
  unknown counts were treated as 0, so a deny budget could allow a
  runtime-length write loop.
- README results now show the live Azure GPT-5.4 mini reruns on `weave-lang` 1.4.1
  (`recover_v2`): round 9 BFCL base 25/60 vs 25/60, and round 16 confirmation
  113/326 vs 89/326 (+7.4 pp, still below the preregistered +10.0 pp bar). The
  rerun rows are in `bench/results/r16-rerun-live/` and documented in
  `docs/research/round16-rerun-results.md`; the November result files are unchanged.

## [1.4.1] - 2026-12-20

- README images and repository links now use absolute GitHub URLs, so the logo,
  launch preview, results chart and links display correctly on the PyPI project page.

## [1.4.0] - 2026-12-20

- Packaging & release decisions:
  - Set `publish = false` on Rust workspace crates (`weave`, `weave-cli`,
    `weave-mcp`, `weave-py`, `weave-wasm`) because `weave`, `weave-cli`, and
    `weave-mcp` are taken on crates.io by unrelated projects; Rust binaries and
    libraries ship from this repository and GitHub Releases.
  - `@weave-lang/sdk` (npm) and the `weave-mcp` GHCR image remain unpublished
    (source-only in this checkout) pending registry scope/publish setup.

- BFCL benchmark harness parity and `recover_v2` option (`bench/bfcl/weave_arm.py`):
  - Inject BFCL's `DEFAULT_USER_PROMPT_FOR_ADDITIONAL_FUNCTION_FC` on `miss_func`
    holdout turns (matching native `inference_multi_turn_FC` after keeping
    assistant text replies), preserve native tools in `hybrid` mode on holdout
    turns, avoid mutating the caller's `entry["function"]` list, and close
    `shapes.json`/`effects.json` file handles cleanly.
  - Add a separately named `recover_v2` configuration for future preregistered
    rounds (keeping Round 15/16 `recover` unchanged for reproducibility) with
    offline regression tests in `bench/bfcl/test_history.py`. Historical result
    files are unchanged.
  - Fix conflicting dependency pins in `bench/bfcl/requirements-lock.txt`
    (`datamodel-code-generator==0.25.7`, `inflect==5.6.2`, `isort==5.13.2`) so
    the documented `uv pip install -r bench/bfcl/requirements-lock.txt` command
    resolves cleanly on Python 3.12, build `weave-lang` from the current
    checkout via `maturin develop` in `bench/bfcl/README.md`, and use
    `PYTHONPATH=.` so installed `weave` builds are not shadowed.
  - Fix pre-`main()` race in `weave-mcp`'s `sighup_during_startup_does_not_terminate`
    test (where sending `SIGHUP` 1ms after `spawn()` killed the child during
    `execve`/dynamic-linker startup with raw wait status 1 = signal 1 `SIGHUP`,
    `status.code() == None`): wait deterministically for the child to install its
    `SIGHUP` handler (`SigCgt` bit 0 on Linux, `ps -o sigcatch=` on macOS) before
    the HTTP listener binds, and assert on `ExitStatusExt::signal()`.

- Audit-chain / external-anchor edge-case hardening (Rust / Python / TypeScript):
  - `weave audit --checkpoint` requires `--verify-chain` even when the file is empty.
  - Startup creates a missing `--audit-checkpoint` before writing the head anchor,
    and Unix builds `fsync` the parent directory after the atomic head rename.
    If that head write then fails, a checkpoint this startup created is removed;
    a preexisting checkpoint is left untouched.
  - 64 KiB checkpoint line cap treats LF and CRLF content equally; TypeScript
    rejects anchor `seq` above `Number.MAX_SAFE_INTEGER`; unsorted in-memory
    checkpoint lists are rejected with or without a checkpoint file.
  - Operator recovery for a crash-truncated final checkpoint line is documented
    in `docs/deployment.md`. CI runs the large-checkpoint TypeScript verify with
    `WEAVE_REQUIRE_TS_VERIFY=1` in `e2e-cross-language`.

- `weave-mcp --http` request/startup hardening:
  - `--header-timeout-secs` (default 5s, `<=` request timeout) disconnects
    slowloris clients during the request line / headers without shortening the
    body budget for normal requests.
  - Duplicate `Content-Length`, `Transfer-Encoding`, `Origin`, `Authorization`,
    and `Mcp-Session-Id` headers are rejected with `400` (fail closed).
  - `SIGHUP` is caught before startup config I/O so a reload during boot cannot
    terminate the process or be swallowed before the policy reload poller starts.
  - HTTP session IDs use fail-closed OS CSPRNG on Unix and Windows (no
    timestamp/counter fallback, no ignored `/dev/urandom` errors).

- Docs and CI readiness (no package publish):
  - README surfaces checkout governance, `weave` CLI, `weave-mcp --http`,
    `@weave-lang/sdk`, and audit anchors with accurate PyPI 1.3.0 wheel notes
    (CPython 3.9–3.13; no 3.14 wheel yet).
  - [`docs/benchmarks.md`](docs/benchmarks.md) documents rounds 15 and 16 from
    the committed research notes (round 16 did not confirm round 15; round 9
    GPT-5.4 mini 18/60 vs 27/60 stands).
  - [`docs/deployment.md`](docs/deployment.md) drops the placeholder GHCR image
    and documents current hardening / anchor flags plus UID 65532 bind-mount
    permissions. CI `docker` job builds the root Dockerfile and smoke-tests
    `--probe` (no registry push).
  - [`docs/releasing.md`](docs/releasing.md) records crates.io name collisions,
    npm unpublished status, and owner decisions before any tag or publish.
  - BFCL Weave arm now appends a text-reply assistant message to chat history,
    matching BFCL’s native handler. Historical Round 15/16 result files are
    unchanged; [`docs/benchmarks.md`](docs/benchmarks.md) records the harness
    and prompt findings.

- External audit-chain head / checkpoint anchor file parity (Rust / Python /
  TypeScript):
  - `weave-mcp --audit-head-anchor PATH` atomically rewrites tip
    `{"seq":N,"hash":"sha256:…"}`; `--audit-checkpoint PATH` (+ optional
    `--audit-checkpoint-every N`) appends mid-chain JSONL pins (requires
    `--audit-chain`). Startup verifies any existing head/checkpoint under the
    exclusive audit-log lock and **refuses to overwrite** on truncation /
    rewrite-from-genesis / empty-log mismatch / existing **0-byte head**.
    Missing checkpoint files are created only after verification succeeds.
    Anchor updates run inside that same lock so concurrent writers keep
    checkpoint `seq` monotonic.
  - Checkpoint anchors are **streamed** with a **64 KiB per-line** cap (no
    whole-file 1 MiB limit) so tens of thousands of pins restart and verify
    in O(N) across Rust / Python / TypeScript (single-pass merge; TypeScript
    `parseCheckpointAnchorBytes` walks with an offset cursor). Head anchors
    keep the tight whole-file size cap.
  - `weave audit --head-anchor PATH` / `--checkpoint PATH` verify those files
    (hardened regular-file reads; strict `u64` tokens; BOM / unknown /
    duplicate-key / oversize fail closed; zero-echo errors).
  - Python `weave.governance` and TypeScript `@weave-lang/sdk` gain matching
    `head_anchor_path` / `checkpoint_path` (and in-memory) options on
    `verify_audit_log` / `verifyAuditLog`, plus shared parse helpers.
    `\uXXXX` escapes require exactly 4 ASCII hex digits in all three languages.
  - Shared golden fixture
    [`tests/fixtures/audit_anchor_vectors.json`](tests/fixtures/audit_anchor_vectors.json);
    E2E extends live MCP roundtrip with real anchor files and truncation /
    rewrite-from-genesis / restart-refusal rejection across all three verifiers.

- CI cross-language governance end-to-end job (`e2e-cross-language` in
  `.github/workflows/ci.yml`) plus
  [`tests/e2e/test_cross_language_governance.py`](tests/e2e/test_cross_language_governance.py):
  one live roundtrip across real `weave` / `weave-mcp` binaries, Python
  `weave.governance`, and built `@weave-lang/sdk` — 3-way `policy_digest`
  parity, HMAC `ApprovalReceipt` sign/verify interop, live `--http` MCP
  `weave_gate` allow/deny + receipt acceptance, atomic `SIGHUP` policy
  hot-reload with `/metrics` `policy_reload` ok==1, graceful `SIGTERM`,
  and 3-way audit-chain verify including tamper rejection.

- Python / TypeScript SDK parity for strict `policy.json` validation and
  content `policy_digest` (exact UTF-8 byte SHA-256, same as
  `weave policy digest` / weave-mcp `policy_reload`):
  - Shared golden fixture [`tests/fixtures/policy_digest_vectors.json`](tests/fixtures/policy_digest_vectors.json)
    locked by a Rust `weave-cli` test plus Python/TS suites (valid digests,
    exact-bytes sensitivity pairs, BOM / unknown fields / duplicate keys /
    empty tools / invalid effects / zero-echo canaries).
  - Python `weave.governance`: `parse_policy_bytes` / `parse_policy_str` /
    `load_policy_file` / `policy_digest` / `PolicyReport` / `MAX_POLICY_BYTES`
    (stdlib only; Unix `O_NONBLOCK`+`fstat` regular-file reader; rejects UTF-8
    BOM, duplicate JSON keys, `NaN`/`Infinity`, oversize, deep nesting DoS).
  - TypeScript `@weave-lang/sdk`: matching `parsePolicyBytes` /
    `parsePolicyString` / `loadPolicyFile` / `policyDigest` / `PolicyReport`
    (`node:crypto` / `node:fs` only).

- Opt-in per-client-IP concurrent connection cap for `weave-mcp --http`
  (no new crate deps):
  - `--max-connections-per-ip N` (`1..=128`, same ceiling as the global
    connection cap); requires `--http`; incompatible with `--probe`.
    Invalid / `0` / non-numeric / oversized values fail closed with
    control-char-safe errors.
  - Accept-loop check **before** spawning a worker (same canonical peer key
    as rate limiting: `to_canonical` + IPv6 `/64`, never `X-Forwarded-For`).
    RAII `ConnPermit` decrements and removes zero-count map entries (map
    size always `≤ MAX_CONCURRENT_CONNECTIONS`).
  - Rejected sockets get a short-timeout `503` + `Retry-After: 1` +
    `Cache-Control: no-store` + `{"error":"too many concurrent connections"}`
    so a tiny TCP receive window cannot stall accept (global-cap rejections
    use the same path).
  - Prometheus `weave_mcp_http_connections_rejected_total` counts both
    per-IP and global concurrent-connection `503`s (not rate-limit `429`s).
  - Docs: [mcp-http.md](docs/mcp-http.md), [deployment.md](docs/deployment.md),
    `crates/weave-mcp/README.md`.

- Atomic, fail-closed `SIGHUP` policy hot-reload for `weave-mcp` (no new
  crate deps; Unix only, Windows no-op stub):
  - With `--policy PATH`, `SIGHUP` re-reads the original path via the hardened
    `fsutil` loader, validates, computes `policy_digest` (same
    `sha256:` + UTF-8 bytes as `weave policy digest`), and atomically swaps
    the live policy holder behind `Arc<RwLock<_>>` (poison-safe). Invalid /
    missing / FIFO / oversized files keep the previous policy untouched.
  - Without `--policy`, `SIGHUP` is a safe no-op (does not terminate).
  - Prometheus `weave_mcp_policy_reloads_total{result="ok|error"}`; audit
    `event: "policy_reload"` with `outcome` + digests (chain-safe). Under
    `--audit-fail-closed`, a failed audit write aborts the swap so the chain
    never silently drifts from the live policy.
  - `weave audit` allowlists `outcome` / `previous_policy_digest` /
    `policy_digest` so `--verify-chain` accepts reload lines (Python/TS
    verifiers already tolerate the extra fields). HTTP body reads retry on
    `EINTR` so `SIGHUP` cannot drop an in-flight request.
  - Docs: [mcp-http.md](docs/mcp-http.md), [deployment.md](docs/deployment.md),
    `crates/weave-mcp/README.md`.

- Opt-in per-client-IP HTTP rate limiting for `weave-mcp --http` (no new
  crate deps):
  - `--rate-limit-rps N` (`1..=100000`) and optional `--rate-limit-burst M`
    (`1..=1000000`, defaults to `N`); burst without rps fails closed.
    Requires `--http`. Invalid/non-numeric values fail closed with
    control-char-safe errors.
  - Bounded token bucket keyed on canonical TCP peer `IpAddr` + `Instant`
    (never `X-Forwarded-For`; IPv6 masked to `/64`); table capped at 4096 with
    refill-aware stale/batch eviction that never resets an actively denying
    key (fail closed for newcomers when saturated with denials).
  - Checked immediately after the request line (before headers/body) and
    before bearer auth, except `GET /healthz` / `GET /readyz` (Kubernetes
    probes never `429`). Exceeded → `429` + `Retry-After` +
    `Cache-Control: no-store` + `{"error":"rate limit exceeded"}`.
  - Prometheus `weave_mcp_http_rate_limited_total` when `--metrics` is on.
  - Docs: [mcp-http.md](docs/mcp-http.md), [deployment.md](docs/deployment.md).

- `weave-cli` output-path I/O hardening for `--trace-out` / `--sarif-out` (no
  new runtime deps):
  - Shared `fsutil::write_regular_file` (+ existing `write_regular_file_0600`)
    opens `O_WRONLY|O_CREAT|O_NONBLOCK` **without** `O_TRUNC`, `fstat`s the fd,
    then `set_len(0)` + write so FIFOs / devices / dirs / symlink-to-FIFO fail
    closed in <100ms instead of hanging `open(2)`.
  - `--trace-out` uses owner-only `0600` (traces can carry tool args/outputs);
    `--sarif-out` uses the regular-file writer; `receipt sign --out` keeps
    `0600`. Error paths stay zero-echo / control-char-escaped on stderr.

- `weave policy check|digest` + CLI FIFO/TOCTOU hardening for config reads (no
  new runtime deps):
  - `weave policy check <policy.json|--policy PATH>` validates
    `deny_unknown_fields` policy JSON and prints **`policy_digest`**
    (`sha256:` + SHA-256 of exact UTF-8 file bytes via
    `weave::sha256_hex_prefixed`) for CI drift pinning. Declared JSON
    `policy_id` (if any) is reported separately — that is what
    `weave receipt sign --policy-id` / gate receipt binding use, **not** the
    file digest.
  - `--format text|json`, optional `--expected-digest sha256:…`; `weave
    policy digest` prints only the digest. Malformed `--expected-digest` with
    `--format json` still emits `{ "valid": false, "error", "errors" }`.
  - Fail closed (exit 1, **strict zero-echo**): FIFO/device/directory, UTF-8 BOM,
    invalid UTF-8, malformed JSON, unknown fields, invalid effects,
    empty/whitespace tool names, duplicate tool/effect entries, >1 MiB — never
    interpolate field names, values, tool names, or paths. Text stderr escapes
    control/ANSI (`escape_cli_error`). `weave gate --policy` now also rejects
    empty or duplicate tool entries (shared loader).
  - Shared `fsutil::read_regular_file_bounded` migrates `--policy`,
    `--tools-file`, script/plan, receipt, and trace reads off blocking
    `read_to_string` so named pipes and `/dev/zero` cannot hang or OOM the CLI
    (`-` stdin for scripts still supported).
  - Docs: [cli.md](docs/cli.md) / `cli.html`, README.

- `weave receipt sign|verify` CLI subcommands (no new runtime deps):
  - Mint and verify canonical HMAC-SHA256 `ApprovalReceipt` files from the
    zero-dependency `weave` CLI using the same `weave::governance` signing
    payload / constant-time verify as `weave gate`, `weave-mcp`, Python, and
    TypeScript (`sign_approval_receipt` + strict input validation).
  - `sign`: `<plan.wv|->` or `--plan-hash sha256:HEX` (exactly one);
    `--approved-by` + `--secret-env` (secret never on argv); optional
    `--ttl-secs` / `--expires-at`, `--policy-id`, repeatable `--allow-write`,
    `--tools-file` / `--tool`, `--out` (mode `0600`, reject FIFO/device).
  - `verify`: exit `0` valid / `2` check failed / `1` usage·IO·malformed;
    optional `--policy-id`, `--max-ttl-secs`, `--format text|json`; zero-echo
    of secret and `signature` on every error path; control-char escape in text.
  - Docs: [cli.md](docs/cli.md) / `cli.html`, README.

- Audit-chain external anchors + blank-line / tail-anchor hardening (no new
  runtime deps):
  - `weave audit --expected-head sha256:…` and `--anchor SEQ:sha256:…` (both
    require `--verify-chain`): pin the verified final head and/or a checkpoint
    `entry_hash` during constant-memory streaming verify; fail closed on
    mismatch, malformed digests/seq, empty/truncated logs below the anchor, or
    flags used without `--verify-chain`. JSON adds `chain_last_seq` plus
    `anchor_verified` / `expected_head_verified` when those flags are used.
  - Chained logs reject blank/whitespace-only lines in both
    `weave audit --verify-chain` and `weave-mcp --audit-chain` (startup +
    under-lock catch-up). Unchained audit logs stay blank-tolerant.
  - `weave-mcp --audit-chain` now fingerprints the last verified entry's exact
    on-disk bytes (`last_entry_offset` + `last_line_sha256`) and re-checks them
    under `File::lock` before trusting `last_known_len`, so truncate-to-0 +
    blank/junk pad past the old length (and same-length tail overwrite) fail
    closed without appending.
  - Docs: [cli.md](docs/cli.md) / `cli.html`, [mcp-http.md](docs/mcp-http.md),
    [deployment.md](docs/deployment.md).

- Tamper-evident SHA-256 hash-chained audit logs (no new runtime deps):
  - Shared primitives in `weave::governance` (`AUDIT_CHAIN_GENESIS_HASH`,
    `compute_audit_entry_hash`, `verify_audit_chain_entry`) reuse canonical JSON
    + SHA-256 so `weave-mcp` and `weave audit` compute identical digests.
  - `weave-mcp --audit-chain` (requires `--audit-log`): emit `seq` /
    `prev_hash` / `entry_hash` on every JSONL line; fully verify existing logs
    at startup (fail closed); `File::lock` + inode swap guard + under-lock
    offset catch-up (`last_known_len`) + `sync_data`; in-memory chain state
    advances only after durable write so multi-process shares and failed syncs
    never duplicate `seq`. Without the flag, the historical audit format is
    unchanged.
  - `weave audit --verify-chain`: stream-verify the full raw hash chain
    (independent of `--filter-decision`); text/JSON report chain status;
    empty logs verify cleanly; failures name the 1-based line with zero-echo.
    Anchor `chain_head` externally to detect silent tail truncation.
  - Docs: [cli.md](docs/cli.md) / `cli.html`, [mcp-http.md](docs/mcp-http.md),
    [deployment.md](docs/deployment.md).

- Strict 3-language RFC 3339 parsing parity + Unix `O_NONBLOCK` arch coverage
  (no new runtime deps):
  - Rust (`weave::governance` / `receipt.rs`), Python (`parse_rfc3339_utc`), and
    TypeScript (`parseRfc3339Secs`) now share one grammar: fixed-width ASCII
    digits only (`YYYY-MM-DDTHH:MM:SS[.d+](Z|±HH:MM)`), year `0001..=9999`,
    Gregorian leap days, uppercase `T`/`Z`, leap-second `:60`, reject
    whitespace / leading `+/-` year / Unicode digits / empty fractional seconds.
  - Shared golden fixture [`tests/fixtures/rfc3339_vectors.json`](tests/fixtures/rfc3339_vectors.json)
    executed by Rust, Python, and TypeScript tests (exact UTC epoch agreement).
  - `fsutil::o_nonblock`: Linux `alpha` (`0x4`), Linux `hppa` (`0x20000`),
    illumos/solaris (`0x80`); existing x86_64/aarch64/mips/sparc/BSD values
    unchanged.
  - Docs: README / `docs/index.html` / MCP HTTP link `audit`, `gate`, and
    weave-mcp flag names (`--http`, `--policy`, `--audit-log`, `--probe`, …).

- Adversarial hardening for `weave audit` / gate receipts (no new runtime deps):
  - Unix `O_NONBLOCK` + post-open `fstat` regular-file open helper closes
    FIFO/symlink TOCTOU hang races in `weave audit` and
    `weave gate --approval-receipt`.
  - `weave audit` requires strict RFC 3339 `ts` (via `weave::governance`) and
    escapes control/ANSI characters in `--format text` output.
  - Python `ApprovalReceipt.verify` catches `max_ttl_secs` overflow
    (`False`, never raises) and parses `expires_at`/`now` with strict RFC 3339
    parity to Rust/TypeScript.
  - `tests/python/test_isolation.py` uses the standard `tmp_path` fixture.

- Cross-language receipt verification parity + `weave audit` CLI (no new
  runtime deps — `Cargo.toml` / `Cargo.lock` and TypeScript `dependencies`
  unchanged):
  - Python `ApprovalReceipt.verify` / `verify_receipt` accept optional
    `expected_policy_id`, `plan_write_tools`, and `max_ttl_secs` (fail closed on
    empty/whitespace policy id, `bool`/`<=0` TTL, missing/`expires_at` beyond
    `now+TTL`; empty `allowed_writes` stays backward compatible).
  - TypeScript `VerifyApprovalReceiptOptions` adds `expectedPolicyId`,
    `planWriteTools`, and `maxTtlSecs` with the same semantics (rejects
    non-finite / non-integer TTL).
  - New `weave audit LOG_PATH` in `weave-cli`: validates weave-mcp JSONL audit
    schema (`ts` / `transport` / `event` / `decision` / `duration_ms` +
    optionals), rejects directories/FIFOs/devices and >1 MiB lines without hanging
    or echoing raw contents, supports `--format text|json`,
    `--filter-decision`, and `--fail-on-denied` (exit 2).
  - Docs: [cli.md](docs/cli.md) / `cli.html`,
    [sdk/typescript/README.md](sdk/typescript/README.md).

- Ops probe + polish for `weave-mcp` (no new crate deps):
  - Built-in `weave-mcp --probe <URL>` (optional `--auth-token-env VAR`) for
    Kubernetes exec liveness/readiness without `curl`/`wget` and without
    bearer tokens on `argv`. Exit `0` iff HTTP `200`; fail closed on bad URLs
    / incompatible server flags.
  - `--shutdown-grace-secs` capped to `1..=86400`, requires `--http`, uses
    `Instant::checked_add` (no overflow panic).
  - `weave_mcp_approvals_total` gains `outcome="error"` for ledger integrity /
    I/O failures (inode swap, write errors); clean single-use denials stay
    `outcome="replayed"`.
  - Sample K8s manifest in [docs/deployment.md](docs/deployment.md) uses
    `--probe`, `replicas: 1` with `ReadWriteOnce` PVC, and documents RWX for
    multi-replica. `.dockerignore` excludes `.env*` / key material.

- Enterprise production ops pack for `weave-mcp --http` (no new crate deps):
  - Opt-in Prometheus `GET /metrics` (`--metrics`, requires `--http`):
    low-cardinality counters/gauges, same constant-time Bearer auth as `/mcp`
    when `--auth-token-env` / `--bearer-token` / `WEAVE_MCP_TOKEN` is set.
  - `GET /readyz` readiness (`200 ready` / `503 draining`) beside `/healthz`
    liveness; graceful `SIGTERM`/`SIGINT` drain with `--shutdown-grace-secs`
    (default `10`, `>= 1`).
  - `--receipt-ledger` Unix inode guard: fail closed if the ledger path is
    unlinked or atomically replaced while the server holds an open handle.
  - Hardened multi-stage non-root `Dockerfile` (UID `65532`), `.dockerignore`,
    and [docs/deployment.md](docs/deployment.md) (Kubernetes + Prometheus +
    checklist). Linked from README and [mcp-http](docs/mcp-http.md).

- Enterprise audit / receipt hardening (no new crate deps):
  - `weave-mcp --audit-fail-closed` (stdio + `--http`): requires `--audit-log`;
    writes+flushes the authorization audit record **before** upstream tool
    calls; write failures abort with zero upstream invocations. Secrets /
    signatures never appear in audit errors.
  - Policy `policy_id` binding and non-empty receipt `allowed_writes`
    enforcement in shared `weave::governance` verification (used by
    `weave-mcp` and `weave gate`). Empty/whitespace `policy_id` rejected at
    policy parse.
  - `--receipt-max-ttl-secs SECS` on `weave-mcp` and `weave gate` (reject
    missing/`expires_at` beyond `now+SECS`; startup fail-closed pairing).
  - `weave-mcp --receipt-ledger PATH`: single-use SHA-256 signature digests
    only; restart-safe; corrupt/truncated lines fail closed at startup;
    `flush`+`sync_data`; exclusive `File::lock` so cross-process replicas
    admit at most one consume; consumed on `weave_run` only; `weave_gate`
    read-only `is_consumed` so `gate()` → `run()` works once and post-consume
    `gate()` denies honestly.
  - GitHub Action inputs `approval-receipt`, `approval-secret-env`,
    `receipt-max-ttl-secs` wired through `scripts/ci/weave-action.sh`.
  - Docs: [mcp-http](docs/mcp-http.md), [cli](docs/cli.md) / `cli.html`;
    TypeScript `GatePolicy` / `Policy` types include `policy_id`.

- Cross-language `ApprovalReceipt` parity for TypeScript and `weave-cli`:
  `@weave-lang/sdk` exports `mintApprovalReceipt` / `verifyApprovalReceipt`
  (zero runtime deps, `node:crypto` only) with byte-for-byte canonical HMAC
  payload matching Rust `weave::receipt` and Python `weave.governance`, plus
  `approvalReceipt` on `client.run` / `client.gate` (wire `approval_receipt`)
  and signature scrubbing in thrown errors. `weave gate` accepts
  `--approval-receipt PATH` + `--approval-secret-env VAR` (fail closed on
  directories / unreadable / >1 MiB / invalid JSON / missing empty secret; never
  echoes signatures). Shared golden HMAC vector covered in Rust, Python, and
  TypeScript tests; live TS→`weave-mcp` interop in `sdk/typescript` integration
  tests. Docs: [sdk/typescript/README.md](sdk/typescript/README.md),
  [cli.md](docs/cli.md), [mcp-http](docs/mcp-http.md).

- `weave-mcp` append-only JSONL `--audit-log PATH` (stdio + `--http`) and
  cross-language HMAC-SHA256 approval receipts via `--approval-secret-env VAR`
  + optional `approval_receipt` on `weave_run` / `weave_gate`. New policy field
  `require_approval_for_effects` (strict effect names like `deny_effects`); a
  verified receipt satisfies that requirement only and never overrides hard
  denials. Receipts match Python `weave.governance.ApprovalReceipt` (optional
  signed `expires_at`, constant-time compare, `deny_unknown_fields`). Startup
  fails closed on unset/empty secret env, directory/unwritable audit path, or
  misspelled effect lists. Audit lines never record secrets, signatures, bearer
  tokens, scripts, or tool arguments. Docs: [mcp-http](docs/mcp-http.md).

- `weave-mcp` server-side `--policy PATH` (stdio and `--http`): fail-closed at
  startup on missing/unreadable/malformed/unknown-key/invalid `deny_effects`
  policy files; `weave_run` **and** direct upstream/scripted `tools/call`
  forwarding gate before any invocation (`Policy::evaluate_direct_call` /
  one-call plan) and return `isError` + structured
  `{ allowed, plan_hash, violations, plan }` with zero upstream invocations on
  deny. New `weave_gate` MCP tool accepts `{ script, policy? }` and evaluates
  server + optional inline policy (inline cannot weaken `--policy`; neither
  present → empty policy). Shared Rust evaluator/`plan_hash` lives in
  `weave::governance` (used by `weave-cli` and `weave-mcp`). Docs:
  [mcp-http](docs/mcp-http.md); CLI action example SHA pinned to
  `7e47b5f3597c1ff9facd055eb27cf7503698f549`.

- `weave-cli` `check` / `gate` emit [SARIF 2.1.0](docs/cli.md#output-formats-check--gate)
  via `--format sarif` (and optional `--sarif-out PATH`). `--json` remains shorthand
  for `--format json`; conflicting or unknown formats exit 1. Policy denials keep
  exit code 2 while still writing uploadable SARIF to stdout. Artifact URIs
  percent-encode path segments (RFC 3986); stdin is reported as `stdin`.
- Reusable composite GitHub Action at root [`action.yml`](action.yml) for PR/CI
  policy gating (`files`, `command`, `policy`, `tools-file`, `sarif-file`,
  `fail-on-violation`, `weave-bin`) with env-quoted inputs and SHA-pinned
  toolchain. `fail-on-violation` accepts only exact `true`/`false` (typos exit 1);
  `sarif-file` rejects directories. Docs in [`docs/cli.md`](docs/cli.md) /
  [`docs/cli.html`](docs/cli.html) cover `gate`, `diff`, `--tools-file`, stdin `-`,
  and SARIF.

- Upgrade `weave-cli` into a standalone Rust CI/CD pre-execution governance CLI
  (no Python or Node runtime required): `--tools-file` + stdin (`-`, 4 MiB cap),
  `plan --json` as exact `plan.v1`, new `gate` (fail-closed on unbounded bounds;
  unknown `deny_effects` values exit 1) and `diff` (trace compare) subcommands
  with exit codes 0/1/2, and [docs/cli.md](docs/cli.md).
- Add a zero-runtime-dependency TypeScript SDK at [`sdk/typescript`](sdk/typescript)
  (`@weave-lang/sdk`) for `weave-mcp --http` (MCP Streamable HTTP 2025-06-18):
  typed `WeaveClient`, `PlanV1` parsing against `plan.v1.json`, pre-execution plan
  gate helpers, unit + live integration tests, and a `typescript-sdk` CI job.
  Plan gates fail closed on unbounded `max_calls` / `max_count`; errors recursively
  redact bearer tokens from `rpcData` and `cause` chains; stalled response bodies
  map to `WeaveTimeoutError`. Intended for the upcoming **v1.4.0** line; **not
  published to npm yet** — install from a repository checkout.
- `weave-mcp --http` Streamable HTTP transport (see [docs/mcp-http.md](docs/mcp-http.md)):
  `POST`/`DELETE /mcp`, `GET /healthz`, bearer auth, Origin checks, `Mcp-Session-Id`,
  and `weave_plan` `structuredContent` / `plan.v1` schema resource.

- Optional OpenTelemetry tracing for `WeaveTool` (`otel=True` or `tracer=...`):
  `weave.run` / `weave.govern` / `weave.tool` spans with plan, policy, approval,
  receipt and ledger attributes. Zero mandatory dependency (`opentelemetry-api`
  via the `otel` extra); privacy-first by default (no raw args, returns, secrets
  or host exception messages). Spans start with `record_exception=False` /
  `set_status_on_exception=False`, and `weave.tool` spans attach to the captured
  `weave.run` context across Rust worker threads. See [observability](docs/observability.md).

- Pre-execution governance (PR #99): plan-level `policy=` (Rule / OPA / Cedar),
  HMAC `receipt_secret=` approval receipts, and crash-safe `write_ledger=`
  (`MemoryWriteLedger` / `SqliteWriteLedger`) with `run_id=` retry scope and
  identity checks. See [governance](docs/governance.md).
- Harden sandbox budgets: `*` / `replace` / `join` refuse work above
  `max_value_size` before allocating; empty strings count toward value size;
  parallel `for` loops use the same 64-iteration window as pipelined loops
  while preserving Python last-assignment-wins across windows.
- Harden `weave-mcp`: cap scripted `delay_ms`, bound header-line allocation,
  keep string vs number JSON-RPC ids distinct for cancel matching, and validate
  direct upstream calls against `inputSchema` when `check_args` is on.
- Harden `WeaveTool`: redact `approve=` exceptions like host tools; reject
  overlapping gated / notebook / reply runs so a second invoke cannot clear
  WriteGate state mid-script.
- Supply-chain: bump `serde_json` (RUSTSEC-2026-0649/0650/0659) and yanked
  `serde` / `pin-project-lite`; pin GitHub Actions by commit SHA; add
  Dependabot for cargo, pip, npm (`tests/compat`), and Actions; set
  top-level `permissions: contents: read` on CI.
- Docs: align CPython 3.14 install notes; refresh `SECURITY.md` and `ROADMAP.md`;
  README comparison adds Cloudflare Code Mode and λ-Tool; link governance and
  observability docs.

- Add an [Anthropic Messages adapter](docs/getting-started.md#anthropic-messages).
  `WeaveTool.handle_anthropic()` checks direct calls and reports errors independently
  of printed text. The SDK is optional.
- Build standard CPython 3.9–3.14 wheels on all five release targets. Native
  Linux, macOS and Windows builds run the isolation suite on 3.14.

- Keep one-line `if` and `try` bodies with their following clauses across
  streaming chunks, including scripts with no final newline.
- `weave.bridge.batch` exposes existing Python reads as one typed function.
  [Register it with an agent SDK](docs/bridge.md) or adapt a configured
  `WeaveTool` with `as_function` to keep its approval policy.
- The [regression lab](https://atharvraotole.github.io/weave/regressions/)
  demonstrates a recipient error and offers a downloadable, offline Python test.
- `weave callcheck --batch` compares [JSON Lines recordings](docs/regressions.md#check-a-batch-of-recordings)
  by case ID and can save one regression test for the full reviewed set.
- `weave callcheck` compares ordered tool proposals across six recording formats.
  [Capture failures](docs/regressions.md) from synchronous and asynchronous
  offline planners as runnable tests. The checker also works standalone.
- `weave diff` finds small input conditions behind changed writes on a complete
  grid and can export a private HTML report and pinned regression tests.
- The [offline write benchmark](docs/benchmarks.md#duplicate-notifications)
  checks for duplicate sends even when the agent gives the right answer.
- [One slow lookup and one failure](docs/benchmarks.md#twelve-lookups-with-one-slow-result-and-one-failure)
  compares 12 simulated reads in Weave, native calls and a sequential control.

- The browser playground waits for explicit approval before simulated writes. The new
  draft example offers a read-only retry and a downloadable Python starter.
- `weave demo` runs the same example offline from the installed Python package.
  `weave demo --source` prints its runnable source.
- `examples/langgraph_review.py` demonstrates how to pause and resume a plan in LangGraph.

`WeaveTool.plan()` now applies the same final-expression echo as `run()`, so a preview
and the plan passed to `approve=` agree even on the final call's column.

`weave-mcp` now prints a final standalone expression like `WeaveTool`. Assign
the result to a variable to keep it out of stdout. Plans and checks use the
same script, and replay preserves the output of older, silent recordings.

Declared error convention: `weave.declare(error_key="error")`, `Engine.tool(error_key=...)`,
`Engine.declare(error_key=...)` and Rust `ToolSpec::with_error_key`. For tools that report failure as a
value (`{"error": "..."}`) instead of raising, a dict result with that key (and a value other than `None`)
raises `ToolError` at the call, so `except ToolError`, retries, replay and the stop before later calls
work as for a raising tool. Other results, and tools without it, are unchanged.
`bench/bfcl/replay_error_key.py` replays 5,130 recorded BFCL scripts against their recorded results: 640
got an error dict; 487 of the 494 that had finished without an error now fail at that call (7 handle it in
`try`), 145 of 146 that failed later now name the failed call, 39 state-changing calls in 25 scripts no
longer run, and the 4,490 without an error dict are unchanged.

The optional `WeaveTool` write gate now honors declared error keys and pauses writes
after caught host exceptions. A successful `{"error": None}` result on a tool declaring
`error_key="error"` no longer causes an unnecessary pause.

Declared results: `weave.declare(returns=...)`, `Engine.tool(returns=...)` and Rust
`ToolSpec::with_returns` take a JSON Schema or a shape string (`{"id": str, "items": list[{"sku": str}],
"note": str?}`, `...` for open objects; `weave::schema_from_shape` in Rust). The pre-run check follows
each declared result through the script and rejects lookups that cannot work under the declaration: a
key a closed object does not have (with "did you mean"), or a string key on a list, str, number, bool or
`None`. Lookups in `try` bodies, in branches chosen by a key test, on keys the script tests with `in` or
`.get`, and on union types are not reported. `__weave_returns__` alone stays display-only. A property test
checks on random programs and conforming results that every reported lookup fails when it runs and every
certain failure is reported. `bench/bfcl/replay_returns.py` replays recorded BFCL scripts through the check
(no model calls). The playground's mock tools declare their results and the failing-check preset shows one.

The experimental Python module `weave.clarify` previews a script against a finite
set of inputs, groups identical proposed writes, and chooses questions for the
remaining differences. It installs local recorders and never executes the real
actions. Optional `max_cost` maximizes resolved cases within the host's question
budget. The experimental `weave.routing.recommend` checks a host's semantic
tool scores against a lexical match and can defer to the usual selector.
Both are opt-in previews. See [Clarification before a write](docs/clarify.md).

Playground, for first-time visitors: the top of the page now says what Weave is and who it's for, with
`pip install weave-lang` and the GitHub link up front, then three numbered steps (pick an example, read the
check and plan, hit Run). Each pane has a line saying what it shows, each example states the task it
solves, and after every run a short note explains what happened: how many calls overlapped, where the
writes went, and what failed or was caught. The new default example fetches four things at once and then
posts one Slack message, so the plan shows the write before it runs. `playground/tests/e2e.py` replaces
the smoke test: 29 named checks covering every example, plan, run, errors, edits, share and copy links,
fonts, the WebAssembly load, mobile layout and console errors, run in CI and usable against the live site.

`WeaveTool(persist_variables=True)` now keeps successful async results across calls, including
LangChain and OpenAI Agents SDK calls. Cancelled awaits discard late snapshots. `run_many` and
`handle_many` respect input order for shared variables, replies and write gates. Stateless
read batches still run concurrently, and a single script skips the thread pool.

The v4 warehouse fixture now queues a full batch of concurrent reads on its
local HTTP server to avoid connection resets during offline tests.

- Skip redundant comparisons for identical validated write traces, without
  changing the reported differences, and honor reproducible benchmark seeds.
- Limit installer wheel resolution to the selected source.
- Refresh the onboarding and production guides around existing agent stacks.

## [1.3.0] - 2026-11-27

Plan preview: see what a script will do before any tool runs. `Engine.plan(source)` and
`WeaveTool.plan(source)` (Python), `Engine::plan` (Rust), `weave plan FILE [--json]` (both CLIs) and
the new `weave_plan` MCP tool return the script's static plan: every tool call site with its effect,
how many times it can run (`min_count` / `max_count`), where each argument comes from (literal values,
the call sites whose results reach it, or computed), what it may write (declared `writes=` templates
filled with literal arguments where possible), which calls it waits for, and the number of dependent
stages. Unknown values are reported as unknown, never guessed. New property tests compare plans with
real runs of random scripts: every call belongs to a planned site, counts stay within the bounds, and
data only flows along planned edges.

The playground shows the plan under a passing check, with the calls that may write highlighted.

`WeaveTool(approve=fn)`: for a script that may write, `fn(plan)` decides before anything runs. `True`
runs it; `False`, `None` or a reason string stops it, and the model gets "[not approved] Nothing ran"
with the reason. Exceptions fail closed. Read-only scripts skip it. New offline example
`examples/plan_preview.py`.

`--tool` on the CLIs accepts `reads=` and `writes=` footprints (templates separated by `;`).
README: a plan preview section and a comparison with related approaches.

## [1.2.1] - 2026-11-25

Packaging: the v1.2.0 tag was cut, but the Linux wheel jobs failed because `ubuntu-latest`
is now Ubuntu 26.04, which has no CPython 3.9. This release pins those jobs to `ubuntu-24.04`.
The code is the same as 1.2.0.

## [1.2.0] - 2026-11-25

Tool arguments are checked before a script runs. With a tool's parameters known, the static check
rejects a keyword the tool doesn't have (with a "did you mean"), a missing required argument, the
same argument twice and too many positional arguments. Python tools get their parameters from the
function signature; MCP upstream tools from `inputSchema`, where literal argument values are also
checked against a subset of JSON Schema and computed values are checked again just before each call
is sent (a mismatch is a catchable `ToolError`). Opt out with `check_args=False` in Python or
`"check_args": false` on an upstream. Scripted `weave-mcp` tools accept an optional `inputSchema`.
Rust hosts can use `ToolSpec::with_params` and `weave::Params`. A script that used to fail at run
time with a Python `TypeError` for a bad call now fails the static check before any tool runs.

Fix: a Python process could abort at exit ("PyGILState_Release: thread state must be current",
exit code 134 or 139) when an in-process tool that had timed out or been cancelled was still
finishing on its thread. An `atexit` hook now waits up to 3 s, with the GIL released, for those
threads to return. New offline example `examples/failing_branch.py`: a 12-way fan-out where one
call raises and one hangs past its timeout, and the other ten results still come back.

String `startswith` and `endswith` accept a list of strings as well as one string.
Empty lists return false; non-string elements produce a runtime error.

`weave mcp-config` can print and install entries for VS Code and Claude Code.
An empty `APPDATA` falls back to the default Windows profile path; an existing `.bak` is left in place
on re-run; and a non-object `servers` / `mcpServers` value is a clear error. README and reference docs
list the new clients.

`startswith` / `endswith` mention start/end slices only when extra arguments are passed, and the
language docs note that every list element is type-checked before matching.

Docs: contributing guide now points at the good-first-issue and help-wanted labels, and the roadmap
links the open newcomer issues (dropping `key=` and nested comprehensions, which already shipped).

## [1.1.2] - 2026-11-16

Docs: absolute image and documentation URLs in the README so the demo GIF and results chart render on PyPI. No code changes.

## [1.1.1] - 2026-11-16

Packaging: first PyPI release; wheels limited to tested CPython 3.9–3.13; no code changes.

## [1.1.0] - 2026-11-16

Compact tool listings, a write gate that pauses before a write computed from unseen results,
conversational mode, LangChain and MCP integrations, and an OpenAI-compatible benchmark
endpoint (Azure AI Foundry). The package is still **not on PyPI**.

Measured against native function calling with the same model, tools and settings
(full tables: `docs/benchmarks.md`):

- Fan-out on real services (round 9 `confirm9`): **40/40 vs 27/40** at **0.45–0.50× the cost**.
- BFCL v4 multi-turn (round 9): **0.86× cost** pooled; GPT-4.1 **38/60 vs 35/60**;
  **GPT-5.4 mini 18/60 vs 27/60, a significant loss**.
- BFCL miss_param / miss_func with `write_gate="choice"` (round 10): GPT-5.4 mini **30/105 vs 24/105**
  (not significant) at equal cost; **GPT-4.1 3/16 vs 5/16, a loss** (5/20 vs 7/20 once the remaining
  pairs were completed on Azure).
- BFCL fresh confirmation with the write gate (round 11, Azure, 63 unused scenarios × base,
  miss_param, miss_func): **159/378 vs 140/378** (p = 0.07, not significant) at **0.91× the cost**;
  GPT-4.1 92 vs 81, GPT-5.4 mini 67 vs 59.
- tau-bench retail (rounds 6–7): a draw.

### Benchmarks (round 11)
- `bench/bfcl/run.py --base-url/--deployment/--api-key-env`: any OpenAI-compatible endpoint (Azure AI Foundry), the
  same client for both arms; rows record the endpoint and the served model version.
- Addendum 11 results (Azure): `bench/results/v14/`, `bench/bfcl/report_r11.py`. Fresh confirmation: 159/378 vs
  140/378 (p = 0.07) at 0.91× the cost.

### Agent tool (round 10)
- `WeaveTool(write_gate="choice" | "flow" | "errors")` and `weave.agent_tool.WriteGate`: pause a script before a
  write whose argument was picked from a list the model has not seen (`choice`), or computed from any unseen
  result (`flow`), or that follows a failed call (all modes). Refused writes never run, and the model gets the results
  so far. `note_shown(text)` adds user text to what counts as seen; `gate_is_error` and `gate_read_names` adjust
  the gate. It works in-process only (not with `worker_pool` or `engine=`).

### Benchmarks (round 10)
- BFCL adapter: `--category` (miss_param, miss_func, long_context), `missed_function` handling, the long-context
  flag, read/write classes learned by differential execution (`learn_effects.py`, `effects.json`), and the configs
  `gate`, `gatechoice` and `gateerrors`.
- Round 10 results (Addendum 10): `bench/results/v13/`, `bench/bfcl/report_r10.py`.

### Agent tool (round 9)
- `WeaveTool(compact=True)`: shorter rules and a listing that prints doc sentences repeated in 3+ functions once, as
  lettered notes, and a shared effect once (BFCL dev: 3,259 → 2,057 description tokens).
- `WeaveTool(reply=True)`: a pure `reply(text)` function; a successful script that calls it returns `(replied)` and
  `take_reply()` gives the text, so a host can end the turn without a restating model call. Opt-in; it hurt GPT-4.1
  on BFCL dev (turns ended before the requested change).
- `WeaveTool(compact=True, listing=False)`: the description without the function list, for hosts that also send
  native schemas.
- A script's last bare `reply(...)` is no longer echoed.

### Benchmarks (round 9)
- BFCL adapter: Python-literal results parsed, result shapes learned from train executions (`bench/bfcl/learn_shapes.py`,
  `shapes.json`), call trace, checked arguments, `--weave-config`, `--cache-key` (both arms), subsets `mtb60r9`,
  `dev40r9`; `bench/bfcl/diagnose.py`; `bench/v4` mode `weave_compact` and suite `confirm9`.
- Round 9 results (Addendum 9): `bench/results/v12/`, `bench/bfcl/report.py --round9`, `bench/v4/report_r9.py`,
  `assets/benchmark-v12-bfcl.*`, `assets/results.*`. BFCL: 0.86× cost pooled; GPT-4.1 38/60 vs 35/60; **GPT-5.4 mini
  18/60 vs 27/60 (a significant loss)**. Fan-out `confirm9`: 40/40 vs 27/40 at 0.45–0.50× cost.

### Docs (round 9)
- README rewritten short; the previous long README is `docs/reference.md`. Research notes:
  `docs/research/round9-notes.md`; paper §5.17.

### Adoption (round 8)
- `WeaveTool.langchain_tool()` (and `weave.integrations.langchain_tool`): a LangChain `StructuredTool` for LangChain
  and LangGraph (`ToolNode`, `bind_tools`, `create_react_agent`); async calls cancel the script session.
- `weave mcp-config [--client claude|cursor] [--config FILE] [--binary PATH] [--name NAME] [--write]`: prints or
  merges the `weave-mcp` entry into Claude Desktop's or Cursor's MCP config (absolute paths, `.bak` kept).
- `scripts/install.sh`: one-command install from a GitHub release's prebuilt wheels (`--mcp` also builds weave-mcp).
- Examples: `examples/langgraph_agent.py`, `examples/agents_sdk_agent.py` (offline scripted models, `--live`), demo
  apps `examples/apps/dep_audit.py` (PyPI + OSV.dev; offline synthetic fixtures) and `examples/apps/repo_scan.py`
  (many git repos in one script). CI runs all of them offline, plus `tests/python/test_integrations.py`.

### Benchmarks (round 8)
- `bench/bfcl/`: a Weave arm for BFCL v4 `multi_turn_base` (`bfcl-eval==2026.3.23`) next to BFCL's own OpenAI FC
  handler, graded by BFCL's unchanged multi-turn checker; offline oracle test; `$` guard with in-flight reserve.
- Round 8 results (`mtb40`, Addendum 8): `bench/results/v11/`, `bench/bfcl/report.py`, `assets/benchmark-v11-bfcl.*`.
  Equal success within noise, −0.59 model calls per task pooled, 1.22× tokens and 1.36× list-price cost (a loss).

### Benchmarks (round 7)
- tau-bench runner: the in-flight budget guard now waits for running trials instead of skipping a trial that does
  not fit (it skips only when nothing is running) and lists skipped trials in `run.json`.
- tau tables report the input/cached/output token split, list-price dollars (with a Weave/native ratio CI) and host
  time per arm.
- Round 7 results (`retail_test12r7`, Addendum 7): `bench/results/v10/`, `assets/benchmark-v10-tau.*`.

### Agent tool and benchmarks (round 6)
- `WeaveTool(conversational=True)` adds rules for hosts where a person replies between turns: fetch everything the
  next reply needs in one script, and change no state before the person confirms that exact change.
- `WeaveTool(persist_variables=True)`: later scripts see the variables earlier scripts set (snapshots, passed as
  literal assignments; error line numbers still refer to the model's script).
- `weave.agent_tool.shape_of_samples`: one return shape from several real results. Id-keyed dicts become
  `dict[str, V]`, free-form string maps become `dict[str, str]`, and fields missing from some samples are marked `?`.
- The static check no longer rejects a name assigned in one branch (or a `try`) when the other branch or handler ends
  in `continue`, `break`, `return` or `raise`.
- tau-bench adapter: return shapes sampled with `Tool.invoke` on a copy of the data (never `env.step`) and cached. In
  the round-6 evidence run they were not cached, which cost about 2.2 s per Weave trial.
- Round 6 tau-bench retail results (`retail_test10r6`, Addendum 6): `bench/results/v9/`, `assets/benchmark-v9-tau.*`.

### Language (round 6)
- Iterating a dict yields its keys (`for k in d`, `sorted(d)`, `min(d)`, `enumerate(d)`, comprehensions); strings
  iterate as characters in those builtins too.
- `except Exception`, `except BaseException`, builtin classes (`KeyError`, `IndexError`, `LookupError`, `TypeError`,
  `ValueError`, `AttributeError`, `ZeroDivisionError`, `ArithmeticError`, `RuntimeError`, `AssertionError`) and tuples
  of them. Each catches only its kind; `except Exception` also catches tool failures.
- `raise SomeError(msg)` and `assert cond, msg`; an irreversible call after a raise is never issued.
- `isinstance(x, T)` over builtin types, `round` (half to even), `dict(...)`, `tuple(...)`, `json.dumps`/`json.loads`
  without an import.
- f-string format specs (`{x:.2f}`, `{n:,}`, `{s:>8}`, `{p:.1%}`), `str.format` with positional fields, printf-style
  `%` formatting.
- `d.update(...)`, `d.pop(k[, default])` and `xs.pop([i])` as statements.
- Indexing a str or list with a key names the value it actually got (it was `string index must be int`).
- Fixes found by the new CPython differential suite (`tests/audit/test_python_idioms.py`, 63 fixtures + 600
  generated programs, batch/stream/replay): `//` and `%` now follow Python's sign rules for negative operands (they
  used Euclidean division), and floats print in scientific notation below 1e-4 and from 1e16, as `repr` does.

### Benchmarks (round 5)
- `bench/taubench/`: a Weave arm for tau-bench (sierra-research/tau-bench, MIT, pinned `59a200c`) next to its own
  `ToolCallingAgent`, with a metering wrapper that applies the same request settings to both arms.
- `weave_ptc` and `native_noptc` arms for a symmetric `parallel_tool_calls` ablation; `confirm5` suite.
- Both runners reserve tokens for every trial in flight before starting one (`--reserve-per-trial`); round 5 overspent
  without it.

### Agent tool
- `WeaveTool.request_options` returns `{"parallel_tool_calls": False}` for hosts to pass with the tool, and the tool
  rules say to call it once per turn (scripts do not share variables). GPT-4.1 otherwise split tasks across two
  parallel scripts and sometimes ran away to `max_output_tokens` (`bench/results/v7/diag-turn1/NOTES.md`).
- `examples/demo.py`: the offline README demo (13 tool calls in 4 overlapping waves, measured); run in CI.

### Benchmark harness
- An `incomplete` Responses result (billed in full) now adds its provider-reported usage to the trial
  (`billed_on_error`) with an output excerpt (`partial_output`); every attempt logs its usage. Previously 0.
- `confirm4` suite (Addendum 4) and the dev-only `real_dev_git` suite.

### Language
- List, dict and set comprehensions and generator expressions (nested `for`/`if`), lowered to ordinary pipelined
  loops: `[get(k) for k in keys]` issues its calls in parallel. `any`/`all` over a generator stop at the first
  decisive item, as in Python.
- `key=` (a one-argument `lambda`, a tool, builtin, helper, `str.lower`, or a bound method like `counts.get`),
  `reverse=` and `default=` on `sorted`, `min`, `max` and `xs.sort()`; stable, first extreme wins, as in CPython.
  `map(f, xs)`, `filter(f, xs)`, `xs.reverse()`.
- Top-level `def` helpers with positional, keyword and literal-default parameters and `return` anywhere. Each call
  is inlined with renamed locals, so effects, scheduling, replay and limits see the inlined code. Recursion, nested
  `def`, `*args`, non-literal defaults, use before `def`, and changing an argument in place are rejected with hints.
- Sets as duplicate-free lists: `{a, b}`, `set(xs)`, set comprehensions, `s.add(v)`.
- `tests/audit/test_python_sugar.py`: generated programs vs CPython (batch, streamed, replayed); the Rust
  differential fuzzer generates comprehensions, a helper with an early return and a write, `key=` lambdas and
  short-circuit `any`.

### Runtime
- Footprint-aware ordering: a read waits only for earlier writes whose declared footprint overlaps its own
  (`declare(reads=[...], writes=[...])`, templates such as `"ticket:{ticket_id}"`, positional or keyword). `if`/`for`
  blocks that may write carry a footprint computed from their arguments, or from what they actually wrote. Undeclared
  tools keep the old order.
- Loops whose bodies write are pipelined too. Calls behind a condition or `break` are still never issued early.
- Footprint templates accept `{index|name}` alternatives, so declarations from Python resolve for positional and
  keyword calls.
- Read-only `for` loops are pipelined (windows of 64 iterations), including accumulators, dict fills and
  appends; `break` and guarded calls are never issued early; replay stays exact. `Limits::with_pipeline_loops`.
- `total += tool()` polls both sides concurrently.
- Fixed: `d[k] = v` inside a parallel loop dropped every key.
- Names assigned in a loop are defined after it; an unbound name is a runtime error, not empty output.
- Lists compare lexicographically.
- Errors a model can repair from: value descriptions ("dict with keys 'value'"), missing-key lists, `bad call:
  ...; call it as f(p=...)`, `functions.f` → `f`, `while`, `lambda` and `key=` hints.
- `Engine.script_effect(source)`.

### Agent tool
- Listings show return types (`name(params) -> type, effect E`), from annotations or `__weave_returns__`.
- `WeaveTool.handle_many` / `run_many`: the read-only scripts of one turn run concurrently.
- A script's final bare expression is printed.
- Rules ask for few scripts and printing only what is needed.

### Benchmarks
- Benchmark v4 (`bench/v4`, `make bench-mock`, `make bench-live`), pre-registered held-out results on three
  OpenAI models, scaling, ablation, confirm suite, partial Gemini run, and a protocol-v3 rerun. Paper in
  `docs/paper/`.
- Round 2: `confirm2` and real-services (`real`: SQLite, git, filesystem, local HTTP, PyPI) suites, pre-registered in
  Addendum 2; `weave_nofp` arm; `--min-interval-s` request pacing. Results in `bench/results/v5/`.

### Benchmarks
- First live protocol-v3 comparison (2026-11-09): `gpt-5.5-2026-04-23`,
  `gpt-5.4-mini-2026-03-17` and `gpt-4.1-2025-04-14`, ten frozen
  file/git/memory tasks over the real `weave-mcp` binary, 60 trials per model.
  Success is on par with native tool calling; no speedup is claimed. Results,
  ledgers and charts: `docs/benchmarks.md`, `bench/results/protocol-v3-live/`,
  `assets/benchmark-v3.png`.
- `bench/protocol_v3/live.py` (opt-in live runner), `live_tasks.py` (frozen
  task set), `report.py` (tables) and `bench/make_v3_charts.py` (figures).
- Responses adapter: several `run_weave` calls in one turn run in order with
  their own outputs; unsent generation fields; configurable request timeout.

### Documentation and examples
- `docs/getting-started.md`: where Weave runs, install paths that work today,
  and recipes for scripts, model tools, MCP clients, cancellation and the CLI.
- `examples/quickstart.py` and `examples/cancel_run.py`, run in CI.
- README: benchmark section replaced with the live protocol-v3 results; the
  older unequal-endpoint numbers moved to the history section of
  `docs/benchmarks.md`.

## [1.0.0] - 2026-11-09

First release built with the independent-audit fixes and production hardening.
Guarantees, non-guarantees and the threat model: `docs/production.md`.
v0.1.0 stays published unchanged as a historic experimental release.

### Breaking changes from 0.1.0
- Python distribution renamed to `weave-lang` (import name stays `weave`);
  `weave.__version__` reads the `weave-lang` metadata.
- Host exception text no longer reaches scripts: raise `weave.ToolError` for a
  model-visible message, or use `debug=True`.
- `weave-mcp` upstreams start with an allowlisted environment and discarded
  stderr (`env`, `inherit_env`, `stderr` to opt in); upstream error payloads
  are withheld unless the upstream sets `debug`.
- `weave_run` / `weave_replay` return stdout/status only unless `debug: true`.
- Trace v1 is rejected; exact replay needs trace v2 with identical source and
  tool declarations.
- Write retries are off unless a tool is declared `retry_safe=True`.

### Release, packaging and documentation
- `docs/production.md`: supported production posture, threat model, each
  guarantee with the test that holds it, and inherent non-guarantees.
- CI `python-cross` job runs the isolation, privacy and bounded-phase suites on
  macOS and Windows; release builds run the isolation suite on each OS.
- README, SECURITY.md (supported versions) and the audit ledger updated.

### Cancellation propagation
- `Session.cancel_handle()` returns a thread-safe `SessionCancel`.
- `WeaveTool.run_async()` and the Agents SDK tool cancel the script session when
  the awaiting task is cancelled, so isolated workers are killed instead of
  running on after the agent gave up.
- Fixed quadratic run and replay cost in call-heavy loops: the write-gating
  dependency list is folded logarithmically and replay matches calls through
  an index instead of rescanning the trace (6000 tool calls in one loop: run
  ~6.3 s -> ~0.3 s, replay ~5.1 s -> ~0.1 s, release build, one Linux box).
  `test_bounded_phases.py` fails if growth stops being linear.
- `tests/python/test_bounded_phases.py` bounds the phases cancellation cannot
  interrupt (parse, check, replay) by the input budgets.

### MCP schema forwarding and reference-server compatibility
- `weave-mcp` forwards upstream `outputSchema`, `title` and `annotations`
  (with `readOnlyHint` set from the effect Weave enforces); the `weave_run`
  listing shows the declared return type. `serverInfo.version` is the crate version.
- CI job `reference-mcp` runs `weave-mcp` against the official filesystem,
  memory (npm, lockfile) and git (PyPI, hash-pinned) reference servers: real
  file writes, a real commit and a real memory graph through one `weave_run`,
  checked on disk; forwarded output schemas and `structuredContent` verified.
- The benchmark fixture now checks discovered output schemas against its pins.
- Structured results are not validated against `outputSchema` by Weave.

### Privacy hardening
- **Behavior change:** Python host exceptions (in-process, cooperative and
  worker tools) reach scripts as the exception type only. Raise
  `weave.ToolError("...")` for model-visible messages, or use `debug=True`.
- **Behavior change:** `weave-mcp` discards upstream stderr by default
  (`"stderr": "inherit" | {"file": path}` to keep it) and passes upstreams an
  allowlisted environment plus explicit `"env"` (`"inherit_env": true` restores
  the old behavior).
- Upstream `isError` text, JSON-RPC error payloads and failed example samples
  are withheld unless the upstream sets `"debug": true`.
- Planted-secret tests for every channel; see docs/privacy.md.

### Process isolation
- `Engine(worker_pool=N, isolate_all=True)` and `WeaveTool(..., worker_pool=N)`
  run every host tool in a killable worker; tools opt out only with an explicit
  `hard_deadline=False`. `engine.isolation()` reports what is enforced.
- POSIX workers lead their own process group; timeouts, run deadlines and
  cancellation `SIGKILL` the group, including subprocesses a tool started.
- `weave.WorkerLimits` (memory/CPU/open files/file size via `setrlimit`) fail
  closed where the OS cannot enforce them; worker results are capped at 16 MiB.
- Worker exceptions cross as the exception type only unless they are
  `weave.ToolError` or `debug=True` (**behavior change**).
- Unpickleable tools are rejected at registration when isolation is requested.
- See docs/isolation.md for exact guarantees and non-guarantees.

### Finite protocol-v3 adapter stage
- Connect shipped WeaveTool/MCP execution and native Responses wire format to
  synthetic loopback HTTP and real disposable filesystem/git/memory MCP fixtures.
- Pin actual artifacts, enforce equal backend concurrency/call controls, and retain
  append-only durable trial/attempt/HTTP accounting with explicit missing usage.
- Keep remote spending disabled by default with dual explicit opt-in; no live runs,
  unseen evaluation, releases or model-performance claims.

### Benchmark protocol remediation
- Add deterministic offline controlled-comparison tests for endpoints, full-context
  parity, native parallel reads/equal backend caps, real state/write validation,
  configuration pins and retry-inclusive failure/usage accounting.
- Separate public development/candidate-held-out tasks without independence claims;
  retire the legacy v2 real-tools live CLI. Corrected live runs remain pending.

### Safety follow-up
- Responsive MCP request-ID cancellation with best-effort upstream forwarding,
  EOF cleanup, bounded admission and duplicate active-ID rejection.
- Reversible/irreversible retries require explicit host idempotency opt-in;
  cancellations report uncertainty rather than successful completion.
- Omit replay argument values and wholesale upstream script errors from diagnostics;
  document still-open host/debug/direct-envelope/stderr privacy gaps.

All notable changes to Weave. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/).

### Audit remediation and safety follow-ups

#### Aggregate budget follow-up
- Add configurable aggregate UTF-8 source/stdout and compact-JSON trace budgets.
- Bound proxy and upstream MCP frames and headers before unbounded buffering.
- Breaches are fatal, not silently truncated; these are not process memory caps.

#### Audit follow-up
- W13: preserve completed bindings through failing nested branches, loops and
  handlers; add independent CPython differential exception/write-log coverage.

#### Audit remediation (experimental source only)
- Preserve PR10 README improvements; remove unequal-endpoint speedup framing.
- Gate writes on prior computation success; execute exception regions in order.
- Trace v2 exact identity/source/declaration replay, with v1 rejection.
- Check literal, tool, speculative and replay value ingress; cap Python conversion depth.
- Make process-worker queues cancellation-aware; preserve slots after pickle failures.
- Reject MCP final-name collisions; paginate discovery; alias invalid script names;
  preserve structured results and compact successful model output by default.
- Repair Python keyword support, malformed source errors, SDK event-loop blocking,
  CLI typo exits and Unicode find indexes.
- Benchmark v2 uses final-model-answer endpoints for both modes and bounded native
  parallel reads; no new live API measurements. Legacy mock LLM harness is labelled unequal.
- See `docs/audit-status.md` for all 17 findings and remaining/deferred limitations,
  especially partial nested exception binding state, aggregate resource budgets,
  script cancellation forwarding, and idempotency-aware write retry policy.
- No rebuilt release downloads or PyPI publication.

#### Documentation
- Reorganize the README around installation, a runnable workflow, agent and MCP
  integration, and execution boundaries. Clarify package naming, release wheels,
  benchmark completion boundaries, and known v0.1.0 limitations.

## [0.1.0] - 2026-11-08

First public version, released on GitHub with prebuilt wheels. It is not on
PyPI. `v0.1.0-rc1` and `v0.1.0-rc2` were release-candidate tags used to check
the wheel builds.

### Language
- A Python subset parsed with `ruff_python_parser`: assignment (including
  unpacking and augmented assignment), calls with keyword arguments,
  `if`/`elif`/`else`, conditional expressions, `for` with `break` and
  `continue`, `try`/`except ToolError` and a bare `except`, lists, dicts,
  f-strings, comparisons, boolean operators and arithmetic.
- String, list and dict methods, including `split`/`rsplit` with `sep` and
  `maxsplit` (positional or keyword), `splitlines`, `strip`/`lstrip`/`rstrip`
  with an optional character set, and the `is*` predicates (`isdigit`,
  `isalpha`, `isalnum`, `isspace`, `isupper`, `islower`).
- Builtins: `len`, `range`, `sum`, `min`, `max`, `sorted`, `reversed`,
  `enumerate`, `zip`, `any`, `all`, `list`, `str`, `int`, and `parse_json`.
- Unsupported constructs (`import`, `def`, `class`, `while`, `with`, `lambda`,
  comprehensions, `await`) get a one-line static error with a fix hint.

### Runtime
- Dataflow scheduler. Independent `pure` and `read` calls run together;
  `reversible` calls wait for conflicting reads and writes; `irreversible`
  calls wait until the script is complete.
- Loops with no carried assignment and no writes run their iterations in
  parallel. A loop that uses `break` or `continue` runs in order.
- Per-tool timeouts and retries, cancellation, sandbox limits (steps, value
  size, nesting depth), and streaming sessions that run each completed
  statement while the rest of the script arrives.
- JSON traces with tagged values. Replay reproduces prints and bindings
  without calling tools and reports divergence.
- Speculative pre-execution of reads, with invalidation when a write could
  change their result.

### Bindings and tools
- Python package (PyO3, built with maturin): `Engine`, `Session`, `Run`,
  `CancelToken`, `Speculation`, `declare`, and `WeaveTool`, a single
  function-calling tool for Chat Completions, Responses, and the Agents SDK.
  `weave.__version__`.
- `weave` CLI: `check`, `run`, `replay`, `trace`, and `--version`.
- `weave-mcp`, an MCP server with `weave_check`, `weave_run`, and
  `weave_replay`. It reads newline-delimited JSON and `Content-Length`
  framing, and it accepts `--version`.
  - It proxies upstream MCP servers (`upstreams`), with per-tool `effects`,
    `results` shapes (`lines`, `json`), and startup `examples` that show a
    sample output in the tool listing.
  - Structured parameters appear in the listing as compact types.

### Fixed before release
- A parallel `for` loop dropped a conditional assignment when a later
  iteration skipped it; the value now comes from the last iteration that
  assigned it, as in Python. The differential fuzzer now generates this case.
- An error inside an `if` or loop nested in `try` could rarely escape the
  handler (2 of 5000 runs of one script), because nested statements were
  also tracked as top-level roots. They no longer are.

### Testing and measurement
- A differential fuzzer compares an independent oracle with sequential,
  jittered parallel, streamed, speculative, and replayed runs.
- `bench/real_tools_eval.py`: 16 tasks against the real filesystem, fetch,
  git, and memory MCP servers, with write tasks checked on real state, run in
  Weave and native function-calling modes. Every measured run is in
  `bench/results/` and in `docs/benchmarks.md`.
- Release workflow: wheels for Linux x86_64/aarch64, macOS arm64/x86_64, and
  Windows x64 on CPython 3.9–3.13, plus an sdist. An opt-in PyPI
  trusted-publishing job stays off unless `PYPI_PUBLISH` is set.

### Documentation
- README rewritten around a measured benchmark chart and a how-it-works
  diagram, with the long eval write-up in `docs/benchmarks.md`.
- `CONTRIBUTING.md`, `SECURITY.md`, and `docs/releasing.md`.
