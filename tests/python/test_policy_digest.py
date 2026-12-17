"""Shared policy_digest golden vectors + adversarial parse/load tests."""

from __future__ import annotations

import json
import os
import stat
import sys
from pathlib import Path

import pytest

from weave.governance import (
    MAX_POLICY_BYTES,
    PolicyReport,
    load_policy_file,
    parse_policy_bytes,
    parse_policy_str,
    policy_digest,
)

_FIXTURES = Path(__file__).resolve().parents[1] / "fixtures"
_VECTORS = _FIXTURES / "policy_digest_vectors.json"


@pytest.fixture(scope="module")
def vectors() -> dict:
    return json.loads(_VECTORS.read_text(encoding="utf-8"))


def _case_bytes(case: dict) -> bytes:
    if "input_hex" in case:
        return bytes.fromhex(case["input_hex"])
    return case["input"].encode("utf-8")


def test_valid_fixture_digests(vectors: dict) -> None:
    assert vectors["valid"], "valid vectors must be non-empty"
    for case in vectors["valid"]:
        data = _case_bytes(case)
        report = parse_policy_bytes(data)
        assert isinstance(report, PolicyReport)
        assert report.policy_digest == case["policy_digest"], case["id"]
        assert policy_digest(data) == case["policy_digest"], case["id"]
        assert policy_digest(data.decode("utf-8")) == case["policy_digest"], case["id"]


def test_invalid_fixture_zero_echo(vectors: dict) -> None:
    assert vectors["invalid"], "invalid vectors must be non-empty"
    for case in vectors["invalid"]:
        data = _case_bytes(case)
        with pytest.raises(ValueError) as excinfo:
            parse_policy_bytes(data)
        err = str(excinfo.value)
        for sub in case["error_substrings"]:
            assert sub in err, f"{case['id']}: expected {sub!r} in {err!r}"
        for marker in case.get("must_not_echo") or []:
            assert marker not in err, f"{case['id']}: zero-echo violated ({marker!r})"


def test_exact_bytes_pairs_differ(vectors: dict) -> None:
    by_id = {v["id"]: v for v in vectors["valid"]}
    for pair in vectors.get("exact_bytes_pairs") or []:
        left = by_id[pair["left"]]["policy_digest"]
        right = by_id[pair["right"]]["policy_digest"]
        assert (left == right) is pair["same_digest"], pair["id"]


def test_load_policy_file_round_trip(tmp_path: Path, vectors: dict) -> None:
    case = vectors["valid"][0]
    path = tmp_path / "policy.json"
    path.write_bytes(_case_bytes(case))
    report = load_policy_file(path)
    assert report.policy_digest == case["policy_digest"]


def test_load_policy_file_rejects_directory(tmp_path: Path) -> None:
    with pytest.raises(ValueError, match="directory"):
        load_policy_file(tmp_path)


@pytest.mark.skipif(sys.platform == "win32", reason="FIFO semantics are Unix-specific")
def test_load_policy_file_rejects_fifo(tmp_path: Path) -> None:
    fifo = tmp_path / "policy.fifo"
    os.mkfifo(fifo)
    with pytest.raises(ValueError, match="not a regular file"):
        load_policy_file(fifo)


@pytest.mark.skipif(sys.platform == "win32", reason="symlink edge covered on Unix")
def test_load_policy_file_follows_symlink_to_regular(tmp_path: Path, vectors: dict) -> None:
    case = next(v for v in vectors["valid"] if v["id"] == "forbid-writes-compact")
    target = tmp_path / "real.json"
    target.write_bytes(_case_bytes(case))
    link = tmp_path / "link.json"
    link.symlink_to(target)
    report = load_policy_file(link)
    assert report.policy_digest == case["policy_digest"]
    assert stat.S_ISREG(os.stat(link).st_mode)


def test_oversize_rejected() -> None:
    huge = b"{" + b"\"forbid_writes\":true," * 80_000 + b"\"x\":1}"
    assert len(huge) > MAX_POLICY_BYTES
    with pytest.raises(ValueError, match="1 MiB"):
        parse_policy_bytes(huge)


def test_deeply_nested_json_does_not_recursion_error() -> None:
    # Deep enough to trip Python's recursion limit on naive loads.
    depth = 2_000
    text = '{"a":' * depth + "1" + "}" * depth
    with pytest.raises(ValueError) as excinfo:
        parse_policy_str(text)
    err = str(excinfo.value)
    assert "invalid policy JSON" in err or "unknown field" in err
    assert "RecursionError" not in err


def test_deeply_nested_array_never_raises_recursion_error(tmp_path: Path) -> None:
    """Regression: lone-surrogate walk must be iterative (parity with Rust/TS)."""
    depth = 5_000
    text = '{"deny_tools":' + ("[" * depth) + ("]" * depth) + "}"
    data = text.encode("utf-8")

    with pytest.raises(ValueError, match="invalid policy JSON") as excinfo:
        parse_policy_bytes(data)
    assert type(excinfo.value) is ValueError
    assert "RecursionError" not in repr(excinfo.value)

    path = tmp_path / "deep-array.json"
    path.write_bytes(data)
    with pytest.raises(ValueError, match="invalid policy JSON") as excinfo:
        load_policy_file(path)
    assert type(excinfo.value) is ValueError
    assert "RecursionError" not in repr(excinfo.value)


def test_zero_echo_canary_on_unknown_field() -> None:
    canary = "SUPER_SECRET_CANARY_999"
    with pytest.raises(ValueError) as excinfo:
        parse_policy_str(f'{{ "{canary}": true }}')
    err = str(excinfo.value)
    assert "unknown field" in err
    assert canary not in err
