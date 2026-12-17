"""Cross-language end-to-end governance integration test.

Exercises the REAL compiled binaries and real SDKs together in one live
roundtrip — no mocks, no fake verifiers:

* ``weave`` / ``weave-mcp`` (Rust)
* Python ``weave.governance``
* TypeScript ``@weave-lang/sdk`` (built ``sdk/typescript/dist``)

Run (after building binaries + TS dist + installing the Python package)::

    pytest -q tests/e2e/test_cross_language_governance.py
"""

from __future__ import annotations

import hashlib
import hmac
import json
import os
import shutil
import signal
import socket
import subprocess
import tempfile
import time
import urllib.request
from pathlib import Path

import pytest

from weave.governance import (
    AUDIT_CHAIN_GENESIS_HASH,
    ApprovalReceipt,
    compute_audit_entry_hash,
    issue_receipt,
    load_policy_file,
    policy_digest,
    verify_audit_log,
    verify_receipt,
)

ROOT = Path(__file__).resolve().parents[2]
WEAVE_BIN = Path(os.environ.get("WEAVE_BIN") or ROOT / "target" / "debug" / "weave")
WEAVE_MCP_BIN = Path(
    os.environ.get("WEAVE_MCP_BIN") or ROOT / "target" / "debug" / "weave-mcp"
)
TS_DIST = Path(
    os.environ.get("WEAVE_TS_DIST") or ROOT / "sdk" / "typescript" / "dist" / "index.js"
)

# Shared HMAC secret via env only — never hardcoded into CLI argv or logs.
SECRET_ENV = "WEAVE_E2E_APPROVAL_SECRET"
SECRET = "e2e-cross-lang-hmac-secret-do-not-log"

# Exact UTF-8 bytes matter for policy_digest parity.
POLICY_A = (
    b'{"allow_tools":["safe_tool","close"],"deny_tools":["danger_tool"],'
    b'"require_approval_for_effects":["irreversible"]}'
)
POLICY_B = (
    b'{"allow_tools":["danger_tool","close"],"deny_tools":["safe_tool"],'
    b'"require_approval_for_effects":["irreversible"]}'
)

GATE_TOOLS = [
    {
        "name": "safe_tool",
        "effect": "read",
        "arity": 0,
        "behavior": "const",
        "result": {"t": "str", "v": "ok"},
    },
    {
        "name": "danger_tool",
        "effect": "read",
        "arity": 0,
        "behavior": "const",
        "result": {"t": "str", "v": "ok"},
    },
    {
        "name": "close",
        "effect": "irreversible",
        "arity": 1,
        "behavior": "const",
        "result": {"t": "str", "v": "ok"},
    },
]


def _require_artifacts() -> None:
    missing = [
        name
        for name, path in (
            ("weave", WEAVE_BIN),
            ("weave-mcp", WEAVE_MCP_BIN),
            ("@weave-lang/sdk dist", TS_DIST),
        )
        if not path.is_file()
    ]
    if missing:
        pytest.fail(
            "missing build artifacts: "
            + ", ".join(missing)
            + " (build weave/weave-mcp and sdk/typescript first)"
        )


def _free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


def _run(
    args: list[str],
    *,
    env: dict[str, str] | None = None,
    input_text: str | None = None,
    check: bool = False,
) -> subprocess.CompletedProcess[str]:
    merged = os.environ.copy()
    if env:
        merged.update(env)
    return subprocess.run(
        args,
        input=input_text,
        text=True,
        capture_output=True,
        env=merged,
        check=check,
    )


def _cli_policy_digest(policy_path: Path) -> str:
    out = _run([str(WEAVE_BIN), "policy", "digest", str(policy_path)], check=True)
    digest = out.stdout.strip()
    assert digest.startswith("sha256:") and len(digest) == 7 + 64, out.stdout
    return digest


def _cli_policy_check(policy_path: Path) -> str:
    out = _run(
        [str(WEAVE_BIN), "policy", "check", str(policy_path), "--format", "json"],
        check=True,
    )
    doc = json.loads(out.stdout)
    assert doc.get("valid") is True, out.stdout
    digest = doc["policy_digest"]
    assert digest.startswith("sha256:"), digest
    return digest


def _ts_eval(script: str, *, env: dict[str, str] | None = None) -> str:
    """Run a short ESM script that imports the built ``@weave-lang/sdk`` dist."""
    merged = os.environ.copy()
    if env:
        merged.update(env)
    # Pass the dist path via env so argv never needs shell quoting for secrets.
    merged["WEAVE_TS_SDK"] = str(TS_DIST)
    proc = subprocess.run(
        ["node", "--input-type=module", "-e", script],
        text=True,
        capture_output=True,
        env=merged,
    )
    if proc.returncode != 0:
        raise AssertionError(
            f"TypeScript helper failed ({proc.returncode}):\n"
            f"stdout={proc.stdout}\nstderr={proc.stderr}"
        )
    return proc.stdout.strip()


def _ts_policy_digest(policy_path: Path) -> str:
    script = f"""
import {{ pathToFileURL }} from "node:url";
import {{ readFileSync }} from "node:fs";
const sdk = await import(pathToFileURL(process.env.WEAVE_TS_SDK).href);
const path = {json.dumps(str(policy_path))};
const report = sdk.loadPolicyFile(path);
const raw = readFileSync(path);
const fromBytes = sdk.policyDigest(raw);
if (report.policy_digest !== fromBytes) {{
  console.error("loadPolicyFile vs policyDigest mismatch");
  process.exit(2);
}}
process.stdout.write(report.policy_digest);
"""
    return _ts_eval(script)


def _ts_verify_receipt(receipt_path: Path, plan_hash: str) -> bool:
    script = f"""
import {{ pathToFileURL }} from "node:url";
import {{ readFileSync }} from "node:fs";
const sdk = await import(pathToFileURL(process.env.WEAVE_TS_SDK).href);
const receipt = JSON.parse(readFileSync({json.dumps(str(receipt_path))}, "utf8"));
const ok = sdk.verifyApprovalReceipt(receipt, {{
  expectedPlanHash: {json.dumps(plan_hash)},
  secret: process.env[{json.dumps(SECRET_ENV)}],
}});
process.stdout.write(ok ? "true" : "false");
"""
    return _ts_eval(script, env={SECRET_ENV: SECRET}) == "true"


def _ts_verify_audit(
    path: Path,
    *,
    head_anchor_path: Path | None = None,
    checkpoint_path: Path | None = None,
) -> dict:
    opts: dict = {}
    if head_anchor_path is not None:
        opts["headAnchorPath"] = str(head_anchor_path)
    if checkpoint_path is not None:
        opts["checkpointPath"] = str(checkpoint_path)
    opts_js = json.dumps(opts)
    script = f"""
import {{ pathToFileURL }} from "node:url";
const sdk = await import(pathToFileURL(process.env.WEAVE_TS_SDK).href);
const result = sdk.verifyAuditLog({json.dumps(str(path))}, {opts_js});
process.stdout.write(JSON.stringify({{
  valid: result.valid,
  totalEvents: result.totalEvents,
  chainLastSeq: result.chainLastSeq,
  expectedHeadVerified: result.expectedHeadVerified,
  anchorVerified: result.anchorVerified,
  failureReason: result.failureReason,
}}));
"""
    return json.loads(_ts_eval(script))


def _http_get(url: str, timeout: float = 2.0) -> tuple[int, str]:
    req = urllib.request.Request(url, method="GET")
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        return resp.status, resp.read().decode("utf-8")


def _poll_ok(url: str, *, timeout_s: float = 8.0, proc: subprocess.Popen | None = None) -> None:
    deadline = time.monotonic() + timeout_s
    last_err: Exception | None = None
    while time.monotonic() < deadline:
        if proc is not None and proc.poll() is not None:
            stderr = ""
            if proc.stderr:
                stderr = proc.stderr.read()
            raise AssertionError(
                f"weave-mcp exited early ({proc.returncode}) while waiting for {url}:\n{stderr}"
            )
        try:
            status, _ = _http_get(url, timeout=0.3)
            if status == 200:
                return
        except Exception as err:  # noqa: BLE001 — retry until deadline
            last_err = err
        time.sleep(0.05)
    raise AssertionError(f"timed out waiting for 200 from {url}: {last_err}")


def _rpc(base: str, payload: dict, session: str | None = None) -> tuple[str | None, dict]:
    data = json.dumps(payload).encode("utf-8")
    req = urllib.request.Request(
        f"{base}/mcp",
        data=data,
        headers={"Content-Type": "application/json"},
        method="POST",
    )
    if session:
        req.add_header("Mcp-Session-Id", session)
    with urllib.request.urlopen(req, timeout=5) as resp:
        body = json.loads(resp.read().decode("utf-8"))
        return resp.headers.get("Mcp-Session-Id"), body


def _gate(base: str, script: str, *, session: str | None = None, approval_receipt: dict | None = None) -> dict:
    arguments: dict = {"script": script, "tools": GATE_TOOLS}
    if approval_receipt is not None:
        arguments["approval_receipt"] = approval_receipt
    _, body = _rpc(
        base,
        {
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {"name": "weave_gate", "arguments": arguments},
        },
        session=session,
    )
    assert "result" in body, body
    assert body["result"].get("isError") is False, body
    return body["result"]["structuredContent"]


def _metric_value(text: str, name: str, label_key: str, label_val: str) -> int:
    needle = f'{name}{{{label_key}="{label_val}"}} '
    for line in text.splitlines():
        if line.startswith(needle):
            return int(line[len(needle) :].strip())
    return 0


def _atomic_replace(path: Path, body: bytes) -> None:
    tmp = path.with_suffix(path.suffix + ".tmp")
    tmp.write_bytes(body)
    os.replace(tmp, path)


def _assert_three_way_digest(policy_path: Path, label: str) -> str:
    cli_digest = _cli_policy_digest(policy_path)
    cli_check = _cli_policy_check(policy_path)
    py_report = load_policy_file(policy_path)
    py_digest = policy_digest(policy_path.read_bytes())
    ts_digest = _ts_policy_digest(policy_path)

    assert cli_digest == cli_check == py_report.policy_digest == py_digest == ts_digest, (
        f"{label} digest mismatch:\n"
        f"  cli digest={cli_digest}\n"
        f"  cli check ={cli_check}\n"
        f"  python    ={py_report.policy_digest}\n"
        f"  py bytes  ={py_digest}\n"
        f"  typescript={ts_digest}"
    )
    return cli_digest


def test_cross_language_governance_roundtrip():
    _require_artifacts()

    with tempfile.TemporaryDirectory(prefix="weave-e2e-xlang-") as tmp:
        tmp_path = Path(tmp)
        policy_a = tmp_path / "policy_a.json"
        policy_b = tmp_path / "policy_b.json"
        policy_live = tmp_path / "policy.json"
        audit_path = tmp_path / "audit.jsonl"
        ledger_path = tmp_path / "receipts.ledger"
        receipt_cli = tmp_path / "receipt_cli.json"
        receipt_py = tmp_path / "receipt_py.json"

        policy_a.write_bytes(POLICY_A)
        policy_b.write_bytes(POLICY_B)
        policy_live.write_bytes(POLICY_A)

        # ------------------------------------------------------------------
        # 1) 3-way policy check & digest parity (A and B)
        # ------------------------------------------------------------------
        digest_a = _assert_three_way_digest(policy_a, "policy A")
        digest_b = _assert_three_way_digest(policy_b, "policy B")
        assert digest_a != digest_b

        # ------------------------------------------------------------------
        # 2) Cross-language ApprovalReceipt sign & verify interop
        # ------------------------------------------------------------------
        # Receipts store bare 64-hex plan_hash; CLI flags take sha256:HEX.
        plan_hash = "ab" * 32
        plan_hash_flag = f"sha256:{plan_hash}"
        env_secret = {SECRET_ENV: SECRET}

        sign = _run(
            [
                str(WEAVE_BIN),
                "receipt",
                "sign",
                "--plan-hash",
                plan_hash_flag,
                "--approved-by",
                "e2e-alice",
                "--secret-env",
                SECRET_ENV,
                "--ttl-secs",
                "3600",
                "--policy-id",
                "e2e-policy",
                "--allow-write",
                "close",
                "--out",
                str(receipt_cli),
            ],
            env=env_secret,
            check=True,
        )
        assert sign.returncode == 0
        assert SECRET not in (sign.stdout + sign.stderr)

        cli_receipt = json.loads(receipt_cli.read_text(encoding="utf-8"))
        assert cli_receipt["plan_hash"] == plan_hash
        assert verify_receipt(
            ApprovalReceipt(
                plan_hash=cli_receipt["plan_hash"],
                approved_at=cli_receipt["approved_at"],
                approver=cli_receipt.get("approver"),
                policy_id=cli_receipt.get("policy_id"),
                allowed_writes=tuple(cli_receipt.get("allowed_writes") or ()),
                signature=cli_receipt.get("signature"),
                expires_at=cli_receipt.get("expires_at"),
            ),
            plan_hash,
            SECRET,
            expected_policy_id="e2e-policy",
            plan_write_tools=["close"],
        )
        assert _ts_verify_receipt(receipt_cli, plan_hash)

        # Python mints → CLI verifies.
        py_bound = ApprovalReceipt(
            plan_hash=plan_hash,
            approved_at="2024-06-01T00:00:00Z",
            approver="e2e-python",
            policy_id="e2e-policy",
            allowed_writes=("close",),
            signature=None,
            expires_at="2099-01-01T00:00:00Z",
        )
        sig = hmac.new(
            SECRET.encode("utf-8"), py_bound.signing_payload(), hashlib.sha256
        ).hexdigest()
        py_bound = ApprovalReceipt(
            plan_hash=py_bound.plan_hash,
            approved_at=py_bound.approved_at,
            approver=py_bound.approver,
            policy_id=py_bound.policy_id,
            allowed_writes=py_bound.allowed_writes,
            signature=sig,
            expires_at=py_bound.expires_at,
        )
        receipt_py.write_text(
            json.dumps(py_bound.to_dict(), indent=2) + "\n", encoding="utf-8"
        )
        assert py_bound.verify(plan_hash, SECRET)

        verify_cli = _run(
            [
                str(WEAVE_BIN),
                "receipt",
                "verify",
                str(receipt_py),
                "--plan-hash",
                plan_hash_flag,
                "--secret-env",
                SECRET_ENV,
                "--policy-id",
                "e2e-policy",
            ],
            env=env_secret,
        )
        assert verify_cli.returncode == 0, verify_cli.stderr
        assert SECRET not in (verify_cli.stdout + verify_cli.stderr)

        # ------------------------------------------------------------------
        # 3) Live weave-mcp --http roundtrip (policy / audit / metrics / limits)
        # ------------------------------------------------------------------
        port = _free_port()
        bind = f"127.0.0.1:{port}"
        base = f"http://{bind}"
        env = os.environ.copy()
        env[SECRET_ENV] = SECRET
        head_anchor_path = tmp_path / "head.anchor.json"
        checkpoint_path = tmp_path / "checkpoints.anchor.jsonl"

        proc = subprocess.Popen(
            [
                str(WEAVE_MCP_BIN),
                "--http",
                bind,
                "--policy",
                str(policy_live),
                "--audit-log",
                str(audit_path),
                "--audit-chain",
                "--audit-head-anchor",
                str(head_anchor_path),
                "--audit-checkpoint",
                str(checkpoint_path),
                "--audit-checkpoint-every",
                "1",
                "--metrics",
                "--rate-limit-rps",
                "100",
                "--max-connections-per-ip",
                "16",
                "--approval-secret-env",
                SECRET_ENV,
                "--receipt-ledger",
                str(ledger_path),
            ],
            env=env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            text=True,
        )
        try:
            _poll_ok(f"{base}/healthz", proc=proc)
            _poll_ok(f"{base}/readyz", proc=proc)

            session, init_body = _rpc(
                base,
                {
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "initialize",
                    "params": {
                        "protocolVersion": "2025-06-18",
                        "capabilities": {},
                        "clientInfo": {"name": "e2e-cross-lang", "version": "0"},
                    },
                },
            )
            assert session, init_body

            # Policy A: safe allowed, danger denied.
            safe_a = _gate(base, "safe_tool()\n", session=session)
            danger_a = _gate(base, "danger_tool()\n", session=session)
            assert safe_a.get("allowed") is True, safe_a
            assert danger_a.get("allowed") is False, danger_a

            # weave_gate + approval_receipt: irreversible requires a verified receipt.
            close_denied = _gate(base, 'x = close("T-1")\n', session=session)
            assert close_denied.get("allowed") is False, close_denied
            live_plan_hash = close_denied["plan_hash"]
            live_plan = close_denied["plan"]

            live_receipt = issue_receipt(
                live_plan,
                approver="e2e-mcp",
                secret=SECRET,
                expires_at="2099-01-01T00:00:00Z",
            )
            assert verify_receipt(live_receipt, live_plan_hash, SECRET)
            close_ok = _gate(
                base,
                'x = close("T-1")\n',
                session=session,
                approval_receipt=live_receipt.to_dict(),
            )
            assert close_ok.get("allowed") is True, close_ok

            # Live SIGHUP atomic policy hot-reload → Policy B.
            _atomic_replace(policy_live, POLICY_B)
            os.kill(proc.pid, signal.SIGHUP)

            deadline = time.monotonic() + 5.0
            switched = False
            while time.monotonic() < deadline:
                status, _ = _http_get(f"{base}/healthz")
                assert status == 200
                safe_b = _gate(base, "safe_tool()\n", session=session)
                danger_b = _gate(base, "danger_tool()\n", session=session)
                if safe_b.get("allowed") is False and danger_b.get("allowed") is True:
                    switched = True
                    break
                time.sleep(0.05)
            assert switched, "policy B not enforced within 5s after SIGHUP"

            metrics_status, metrics_text = _http_get(f"{base}/metrics")
            assert metrics_status == 200, metrics_text
            assert (
                _metric_value(
                    metrics_text, "weave_mcp_policy_reloads_total", "result", "ok"
                )
                == 1
            ), metrics_text

            # Graceful shutdown.
            os.kill(proc.pid, signal.SIGTERM)
            try:
                code = proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait(timeout=5)
                raise AssertionError("weave-mcp did not exit after SIGTERM") from None
            assert code == 0, f"expected clean exit 0, got {code}"
        finally:
            if proc.poll() is None:
                proc.send_signal(signal.SIGTERM)
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=5)

        # ------------------------------------------------------------------
        # 4) 3-way audit-chain + external anchor verification + attack tests
        # ------------------------------------------------------------------
        assert audit_path.is_file()
        assert head_anchor_path.is_file(), "weave-mcp did not write head anchor"
        assert checkpoint_path.is_file(), "weave-mcp did not write checkpoint anchors"
        audit_text = audit_path.read_text(encoding="utf-8")
        assert audit_text.strip()
        entries = [json.loads(line) for line in audit_text.splitlines() if line.strip()]
        assert any(e.get("event") == "weave_gate" for e in entries), audit_text

        reloads = [e for e in entries if e.get("event") == "policy_reload"]
        assert len(reloads) >= 1, audit_text
        ok_reload = next(e for e in reloads if e.get("outcome") == "ok")
        assert ok_reload.get("previous_policy_digest") == digest_a, ok_reload
        assert ok_reload.get("policy_digest") == digest_b, ok_reload

        head_doc = json.loads(head_anchor_path.read_text(encoding="utf-8"))
        assert head_doc["seq"] == len(entries), head_doc
        assert head_doc["hash"] == entries[-1]["entry_hash"], head_doc
        checkpoint_lines = [
            json.loads(line)
            for line in checkpoint_path.read_text(encoding="utf-8").splitlines()
            if line.strip()
        ]
        assert len(checkpoint_lines) == len(entries), checkpoint_lines
        assert checkpoint_lines[0]["seq"] == 1
        assert checkpoint_lines[-1]["seq"] == len(entries)

        cli_audit = _run(
            [
                str(WEAVE_BIN),
                "audit",
                str(audit_path),
                "--verify-chain",
                "--head-anchor",
                str(head_anchor_path),
                "--checkpoint",
                str(checkpoint_path),
                "--format",
                "json",
            ]
        )
        assert cli_audit.returncode == 0, cli_audit.stderr or cli_audit.stdout
        cli_doc = json.loads(cli_audit.stdout)
        assert cli_doc.get("chain_verified") is True, cli_doc
        assert cli_doc.get("expected_head_verified") is True, cli_doc
        assert cli_doc.get("anchor_verified") is True, cli_doc

        py_audit = verify_audit_log(
            audit_path,
            head_anchor_path=head_anchor_path,
            checkpoint_path=checkpoint_path,
        )
        assert py_audit.valid, py_audit.failure_reason
        assert py_audit.total_events >= 1
        assert py_audit.expected_head_verified is True
        assert py_audit.anchor_verified is True

        ts_audit = _ts_verify_audit(
            audit_path,
            head_anchor_path=head_anchor_path,
            checkpoint_path=checkpoint_path,
        )
        assert ts_audit["valid"] is True, ts_audit
        assert ts_audit.get("expectedHeadVerified") is True, ts_audit
        assert ts_audit.get("anchorVerified") is True, ts_audit

        # Negative tamper: flip one byte and assert all three reject.
        tampered = tmp_path / "tampered.jsonl"
        shutil.copyfile(audit_path, tampered)
        raw = bytearray(tampered.read_bytes())
        # Flip a printable ASCII byte inside the first non-empty line body.
        flipped = False
        for i, b in enumerate(raw):
            if 0x41 <= b <= 0x5A:  # A-Z
                raw[i] = b ^ 0x20
                flipped = True
                break
        assert flipped, "could not find a byte to flip in audit log"
        tampered.write_bytes(raw)

        cli_bad = _run(
            [
                str(WEAVE_BIN),
                "audit",
                str(tampered),
                "--verify-chain",
                "--head-anchor",
                str(head_anchor_path),
                "--checkpoint",
                str(checkpoint_path),
                "--format",
                "json",
            ]
        )
        assert cli_bad.returncode != 0, cli_bad.stdout

        py_bad = verify_audit_log(
            tampered,
            head_anchor_path=head_anchor_path,
            checkpoint_path=checkpoint_path,
        )
        assert py_bad.valid is False, "Python verifier accepted tampered audit log"
        assert py_bad.failure_reason

        ts_bad = _ts_verify_audit(
            tampered,
            head_anchor_path=head_anchor_path,
            checkpoint_path=checkpoint_path,
        )
        assert ts_bad["valid"] is False, ts_bad
        assert ts_bad.get("failureReason")

        # Truncation attack: drop the tip; head anchor must fail closed.
        truncated = tmp_path / "truncated.jsonl"
        truncated.write_text("\n".join(audit_text.splitlines()[:-1]) + "\n", encoding="utf-8")
        cli_trunc = _run(
            [
                str(WEAVE_BIN),
                "audit",
                str(truncated),
                "--verify-chain",
                "--head-anchor",
                str(head_anchor_path),
                "--format",
                "json",
            ]
        )
        assert cli_trunc.returncode != 0, cli_trunc.stdout
        py_trunc = verify_audit_log(truncated, head_anchor_path=head_anchor_path)
        assert py_trunc.valid is False
        assert "head" in (py_trunc.failure_reason or "").lower()
        ts_trunc = _ts_verify_audit(truncated, head_anchor_path=head_anchor_path)
        assert ts_trunc["valid"] is False

        # Rewrite-from-genesis attack: a fresh internally-valid one-entry chain
        # whose seq=1 hash differs from the externally pinned original.
        rewritten = tmp_path / "rewritten.jsonl"
        forged = {
            "ts": "2024-01-15T12:00:00Z",
            "transport": "http",
            "event": "weave_run",
            "decision": "allowed",
            "duration_ms": 999,
            "seq": 1,
            "prev_hash": AUDIT_CHAIN_GENESIS_HASH,
        }
        forged["entry_hash"] = compute_audit_entry_hash(forged)
        assert forged["entry_hash"] != entries[0]["entry_hash"]
        rewritten.write_text(
            json.dumps(forged, separators=(",", ":"), ensure_ascii=False) + "\n",
            encoding="utf-8",
        )
        ckpt_only = tmp_path / "ckpt-seq1.jsonl"
        ckpt_only.write_text(
            json.dumps(
                {"seq": 1, "hash": entries[0]["entry_hash"]},
                separators=(",", ":"),
            )
            + "\n",
            encoding="utf-8",
        )
        cli_rw = _run(
            [
                str(WEAVE_BIN),
                "audit",
                str(rewritten),
                "--verify-chain",
                "--checkpoint",
                str(ckpt_only),
                "--format",
                "json",
            ]
        )
        assert cli_rw.returncode != 0, cli_rw.stdout
        py_rw = verify_audit_log(rewritten, checkpoint_path=ckpt_only)
        assert py_rw.valid is False
        ts_rw = _ts_verify_audit(rewritten, checkpoint_path=ckpt_only)
        assert ts_rw["valid"] is False

        # Restart refusal: truncated log + existing head/checkpoint must fail
        # weave-mcp startup without clobbering the head anchor file.
        head_before = head_anchor_path.read_bytes()
        shutil.copyfile(truncated, audit_path)
        restart = subprocess.run(
            [
                str(WEAVE_MCP_BIN),
                "--http",
                f"127.0.0.1:{_free_port()}",
                "--policy",
                str(policy_live),
                "--audit-log",
                str(audit_path),
                "--audit-chain",
                "--audit-head-anchor",
                str(head_anchor_path),
                "--audit-checkpoint",
                str(checkpoint_path),
            ],
            env=env,
            capture_output=True,
            text=True,
            timeout=10,
        )
        assert restart.returncode != 0, restart.stdout + restart.stderr
        assert "refusing" in (restart.stderr or "").lower(), restart.stderr
        assert head_anchor_path.read_bytes() == head_before, "head anchor was clobbered"
