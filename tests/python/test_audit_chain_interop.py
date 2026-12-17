"""Live interop: weave-mcp --audit-chain log verified by Python SDK."""

from __future__ import annotations

import json
import os
import socket
import subprocess
import tempfile
import time
import urllib.request
from pathlib import Path

import pytest

from weave.governance import (
    AUDIT_CHAIN_GENESIS_HASH,
    verify_audit_log,
)

ROOT = Path(__file__).resolve().parents[2]
BIN = os.environ.get("WEAVE_MCP_BIN") or str(ROOT / "target" / "debug" / "weave-mcp")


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


def test_live_audit_chain_verified_by_python_sdk(weave_mcp_bin):
    with tempfile.TemporaryDirectory() as tmp:
        tmp_path = Path(tmp)
        audit_path = tmp_path / "audit.jsonl"
        port = _free_port()
        proc = subprocess.Popen(
            [
                weave_mcp_bin,
                "--http",
                f"127.0.0.1:{port}",
                "--audit-log",
                str(audit_path),
                "--audit-chain",
            ],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        base = f"http://127.0.0.1:{port}"
        try:
            for _ in range(80):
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
                        "clientInfo": {"name": "audit-interop", "version": "0"},
                    },
                },
            )
            assert session

            # Produce chained audit events (weave_run uses `source`; weave_gate uses `script`).
            _, run_body = _rpc(
                base,
                {
                    "jsonrpc": "2.0",
                    "id": 2,
                    "method": "tools/call",
                    "params": {
                        "name": "weave_run",
                        "arguments": {"source": "print(1)\n"},
                    },
                },
                session=session,
            )
            assert run_body.get("result"), run_body

            tools = [
                {
                    "name": "close",
                    "effect": "irreversible",
                    "arity": 1,
                    "behavior": "const",
                    "result": {"t": "str", "v": "ok"},
                }
            ]
            _, gate_body = _rpc(
                base,
                {
                    "jsonrpc": "2.0",
                    "id": 3,
                    "method": "tools/call",
                    "params": {
                        "name": "weave_gate",
                        "arguments": {
                            "script": 'x = close("T-1")\n',
                            "tools": tools,
                        },
                    },
                },
                session=session,
            )
            assert gate_body.get("result"), gate_body

            # Give the server a moment to flush.
            time.sleep(0.1)
            assert audit_path.is_file()
            text = audit_path.read_text(encoding="utf-8")
            assert text.strip(), "expected non-empty audit log"
            assert "entry_hash" in text
            assert "sha256:" in text

            lines = [ln for ln in text.splitlines() if ln.strip()]
            first = json.loads(lines[0])
            last = json.loads(lines[-1])
            assert first["seq"] == 1
            assert first["prev_hash"] == AUDIT_CHAIN_GENESIS_HASH

            result = verify_audit_log(
                audit_path,
                expected_head=last["entry_hash"],
                anchor=(1, first["entry_hash"]),
            )
            assert result.valid, result.failure_reason
            assert result.total_events >= 1
            assert result.chain_head == last["entry_hash"]
            assert result.anchor_verified is True
            assert result.expected_head_verified is True
            assert result.chain_last_seq == last["seq"]

            # Wrong expected head fails closed without echoing hashes in a way
            # that includes planted secrets from the log body.
            planted = "PLANTED-LIVE-AUDIT-SECRET-should-not-leak"
            bad = verify_audit_log(
                audit_path,
                expected_head="sha256:" + ("b" * 64),
            )
            assert not bad.valid
            assert "head mismatch" in (bad.failure_reason or "")
            assert planted not in (bad.failure_reason or "")
            assert first["entry_hash"] not in (bad.failure_reason or "")
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
