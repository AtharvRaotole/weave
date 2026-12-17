"""Cross-language ApprovalReceipt interop: Python mints, weave-mcp verifies."""

from __future__ import annotations

import hashlib
import hmac
import json
import os
import socket
import subprocess
import tempfile
import time
import urllib.request
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[2]
SECRET = "PLANTED-HMAC-SECRET-interop-aa11"
BIN = os.environ.get("WEAVE_MCP_BIN") or str(ROOT / "target" / "debug" / "weave-mcp")

from weave.governance import ApprovalReceipt, issue_receipt, verify_receipt  # noqa: E402


def _free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def _rpc(base: str, payload: dict, session: str | None = None) -> tuple[str | None, dict]:
    data = json.dumps(payload).encode()
    req = urllib.request.Request(
        f"{base}/mcp",
        data=data,
        headers={"Content-Type": "application/json"},
        method="POST",
    )
    if session:
        req.add_header("Mcp-Session-Id", session)
    with urllib.request.urlopen(req, timeout=5) as resp:
        body = json.loads(resp.read().decode())
        return resp.headers.get("Mcp-Session-Id"), body


def _resign(receipt, *, plan_hash: str):
    """Copy a receipt with a new plan_hash and re-HMAC with SECRET."""
    rebuilt = ApprovalReceipt(
        plan_hash=plan_hash,
        approved_at=receipt.approved_at,
        approver=receipt.approver,
        policy_id=receipt.policy_id,
        allowed_writes=receipt.allowed_writes,
        signature=None,
        expires_at=receipt.expires_at,
    )
    signature = hmac.new(SECRET.encode(), rebuilt.signing_payload(), hashlib.sha256).hexdigest()
    return ApprovalReceipt(
        plan_hash=rebuilt.plan_hash,
        approved_at=rebuilt.approved_at,
        approver=rebuilt.approver,
        policy_id=rebuilt.policy_id,
        allowed_writes=rebuilt.allowed_writes,
        signature=signature,
        expires_at=rebuilt.expires_at,
    )


@pytest.fixture(scope="module")
def weave_mcp_bin():
    if not Path(BIN).exists():
        subprocess.run(
            ["cargo", "build", "-p", "weave-mcp", "--locked"],
            cwd=ROOT,
            check=True,
        )
    assert Path(BIN).exists(), f"missing {BIN}"
    return BIN


def test_python_receipt_accepted_and_tampered_rejected(weave_mcp_bin):
    with tempfile.TemporaryDirectory() as tmp:
        tmp_path = Path(tmp)
        policy = tmp_path / "policy.json"
        policy.write_text(
            json.dumps({"require_approval_for_effects": ["irreversible"]}),
            encoding="utf-8",
        )
        port = _free_port()
        env = os.environ.copy()
        env["WEAVE_APPROVAL_SECRET"] = SECRET
        proc = subprocess.Popen(
            [
                weave_mcp_bin,
                "--policy",
                str(policy),
                "--approval-secret-env",
                "WEAVE_APPROVAL_SECRET",
                "--http",
                f"127.0.0.1:{port}",
            ],
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        base = f"http://127.0.0.1:{port}"
        try:
            for _ in range(50):
                try:
                    with urllib.request.urlopen(f"{base}/healthz", timeout=0.2) as resp:
                        if resp.status == 200:
                            break
                except Exception:  # noqa: BLE001
                    time.sleep(0.05)
            else:
                stderr = proc.stderr.read() if proc.stderr else ""
                raise AssertionError(f"server did not start: {stderr}")

            session, _ = _rpc(
                base,
                {
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "initialize",
                    "params": {
                        "protocolVersion": "2025-06-18",
                        "capabilities": {},
                        "clientInfo": {"name": "interop", "version": "0"},
                    },
                },
            )
            tools = [
                {
                    "name": "close",
                    "effect": "irreversible",
                    "arity": 1,
                    "behavior": "const",
                    "result": {"t": "str", "v": "ok"},
                }
            ]
            _, gate = _rpc(
                base,
                {
                    "jsonrpc": "2.0",
                    "id": 2,
                    "method": "tools/call",
                    "params": {
                        "name": "weave_gate",
                        "arguments": {"script": 'x = close("T-1")\n', "tools": tools},
                    },
                },
                session,
            )
            # weave_gate returns isError=false with allowed=false in structuredContent.
            assert gate["result"]["isError"] is False
            gated = gate["result"]["structuredContent"]
            assert gated["allowed"] is False
            plan_hash = gated["plan_hash"]
            plan = gated["plan"]
            source = 'x = close("T-1")\n'

            receipt = issue_receipt(
                plan,
                approver="alice",
                policy_id="interop",
                secret=SECRET,
                expires_at="2099-01-01T00:00:00Z",
            )
            assert verify_receipt(receipt, plan_hash, SECRET)
            assert receipt.plan_hash == plan_hash

            _, allowed = _rpc(
                base,
                {
                    "jsonrpc": "2.0",
                    "id": 3,
                    "method": "tools/call",
                    "params": {
                        "name": "weave_run",
                        "arguments": {
                            "source": source,
                            "tools": tools,
                            "approval_receipt": receipt.to_dict(),
                        },
                    },
                },
                session,
            )
            assert allowed["result"]["isError"] is False, allowed

            # Tampered signature → denied (0 upstream calls).
            bad = receipt.to_dict()
            bad["signature"] = "ab" * 32
            _, denied = _rpc(
                base,
                {
                    "jsonrpc": "2.0",
                    "id": 4,
                    "method": "tools/call",
                    "params": {
                        "name": "weave_run",
                        "arguments": {
                            "source": source,
                            "tools": tools,
                            "approval_receipt": bad,
                        },
                    },
                },
                session,
            )
            assert denied["result"]["isError"] is True
            assert denied["result"]["structuredContent"]["allowed"] is False

            # Wrong plan_hash (valid HMAC for the forged hash) → denied.
            forged = _resign(receipt, plan_hash="0" * 64)
            _, wrong_hash = _rpc(
                base,
                {
                    "jsonrpc": "2.0",
                    "id": 5,
                    "method": "tools/call",
                    "params": {
                        "name": "weave_run",
                        "arguments": {
                            "source": source,
                            "tools": tools,
                            "approval_receipt": forged.to_dict(),
                        },
                    },
                },
                session,
            )
            assert wrong_hash["result"]["isError"] is True

            # Expired receipt → denied.
            expired = issue_receipt(
                plan,
                approver="alice",
                secret=SECRET,
                expires_at="2020-01-01T00:00:00Z",
            )
            assert not verify_receipt(expired, plan_hash, SECRET)
            _, expired_resp = _rpc(
                base,
                {
                    "jsonrpc": "2.0",
                    "id": 6,
                    "method": "tools/call",
                    "params": {
                        "name": "weave_run",
                        "arguments": {
                            "source": source,
                            "tools": tools,
                            "approval_receipt": expired.to_dict(),
                        },
                    },
                },
                session,
            )
            assert expired_resp["result"]["isError"] is True
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                proc.kill()
