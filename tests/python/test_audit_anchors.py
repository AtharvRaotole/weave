"""Shared audit-anchor golden vectors + verify_audit_chain_lines parity tests."""

from __future__ import annotations

import json
from pathlib import Path

import pytest

from weave.governance import (
    AUDIT_CHAIN_GENESIS_HASH,
    MAX_CHECKPOINT_LINE_BYTES,
    MAX_HEAD_ANCHOR_BYTES,
    AuditAnchor,
    compute_audit_entry_hash,
    format_audit_anchor,
    load_checkpoint_anchor_file,
    parse_checkpoint_anchor_bytes,
    parse_head_anchor_bytes,
    verify_audit_chain_lines,
    verify_audit_log,
)

_FIXTURES = Path(__file__).resolve().parents[1] / "fixtures"
_ANCHOR_VECTORS = _FIXTURES / "audit_anchor_vectors.json"
_CHAIN_VECTORS = _FIXTURES / "audit_chain_vectors.json"


@pytest.fixture(scope="module")
def anchor_vectors():
    doc = json.loads(_ANCHOR_VECTORS.read_text(encoding="utf-8"))
    assert doc.get("parse_cases"), "fixture parse_cases must be non-empty"
    assert doc.get("verify_cases"), "fixture verify_cases must be non-empty"
    return doc


@pytest.fixture(scope="module")
def chain_vectors():
    return json.loads(_CHAIN_VECTORS.read_text(encoding="utf-8"))


def _decode_fixture_bytes(case: dict) -> bytes:
    if "synthesize_exact_line_bytes" in case:
        n = int(case["synthesize_exact_line_bytes"])
        ending = case.get("line_ending", "lf")
        out = bytearray(format_audit_anchor(1, AUDIT_CHAIN_GENESIS_HASH).encode("utf-8"))
        while len(out) < n:
            out.append(ord(" "))
        del out[n:]
        if ending == "crlf":
            out.extend(b"\r\n")
        else:
            out.append(ord("\n"))
        return bytes(out)
    if "synthesize_oversize_line" in case:
        n = int(case["synthesize_oversize_line"])
        prefix = (
            b'{"seq":1,"hash":"sha256:'
            + b"0" * 64
            + b'","pad":"'
        )
        out = bytearray(prefix)
        while len(out) < n:
            out.append(ord("a"))
        out.extend(b'"}\n')
        return bytes(out)
    if "synthesize_oversize" in case:
        n = int(case["synthesize_oversize"])
        prefix = (
            b'{"seq":1,"hash":"sha256:'
            + b"0" * 64
            + b'","pad":"'
        )
        out = bytearray(prefix)
        while len(out) < n:
            out.append(ord("a"))
        out.extend(b'"}')
        return bytes(out)
    if "bytes_hex" in case and "synthesize_oversize" not in case:
        return bytes.fromhex(case["bytes_hex"])
    if "text" in case:
        return case["text"].encode("utf-8")
    if "lines" in case:
        parts = [line.encode("utf-8") for line in case["lines"]]
        out = b"\n".join(parts)
        if case.get("trailing_newline", True) is not False:
            out += b"\n"
        return out
    raise AssertionError(
        "case needs text, bytes_hex, lines, synthesize_oversize, "
        "synthesize_oversize_line, or synthesize_exact_line_bytes"
    )


def test_genesis_matches_fixture(anchor_vectors):
    assert anchor_vectors["genesis"] == AUDIT_CHAIN_GENESIS_HASH


def test_format_audit_anchor_roundtrip():
    body = format_audit_anchor(3, AUDIT_CHAIN_GENESIS_HASH)
    got = parse_head_anchor_bytes(body.encode("utf-8"))
    assert got == AuditAnchor(seq=3, hash=AUDIT_CHAIN_GENESIS_HASH)


@pytest.mark.parametrize(
    "case",
    json.loads(_ANCHOR_VECTORS.read_text(encoding="utf-8"))["parse_cases"],
    ids=lambda c: c["id"],
)
def test_parse_cases(case):
    data = _decode_fixture_bytes(case)
    kind = case["kind"]
    if case.get("valid"):
        if kind == "head":
            got = parse_head_anchor_bytes(data)
            expected = case["expected"]
            assert got.seq == expected["seq"]
            assert got.hash == expected["hash"]
        elif kind == "checkpoint":
            pins = parse_checkpoint_anchor_bytes(data)
            expected = case["expected"]
            assert len(pins) == len(expected)
            for pin, exp in zip(pins, expected):
                assert pin.seq == exp["seq"]
                assert pin.hash == exp["hash"]
        else:
            raise AssertionError(f"unknown kind {kind}")
        return

    with pytest.raises(ValueError) as excinfo:
        if kind == "head":
            parse_head_anchor_bytes(data)
        else:
            parse_checkpoint_anchor_bytes(data)
    msg = str(excinfo.value)
    for sub in case["expect"]["reason_substrings"]:
        assert sub in msg, f"{case['id']}: missing {sub!r} in {msg!r}"
    for forbidden in case.get("must_not_echo") or []:
        assert forbidden not in msg, f"{case['id']} leaked {forbidden!r}: {msg}"


def _audit_lines_for_verify(case: dict, chain_vectors: dict) -> list[str]:
    if case.get("audit_lines_from") == "valid_chain":
        return list(chain_vectors["valid_chain"]["lines"])
    lines = list(case.get("audit_lines") or [])
    if case.get("compute_rewritten"):
        rewritten: list[str] = []
        for line in lines:
            entry = json.loads(line)
            if entry.get("entry_hash") == "REPLACE_ME":
                entry.pop("entry_hash", None)
                entry["entry_hash"] = compute_audit_entry_hash(entry)
            rewritten.append(
                json.dumps(entry, separators=(",", ":"), ensure_ascii=False)
            )
        return rewritten
    return lines


@pytest.mark.parametrize(
    "case",
    json.loads(_ANCHOR_VECTORS.read_text(encoding="utf-8"))["verify_cases"],
    ids=lambda c: c["id"],
)
def test_verify_cases(case, chain_vectors):
    lines = _audit_lines_for_verify(case, chain_vectors)
    kwargs: dict = {}
    if "head" in case:
        h = case["head"]
        kwargs["head_anchor"] = (h["seq"], h["hash"])
    if "checkpoints" in case:
        kwargs["checkpoints"] = [
            (c["seq"], c["hash"]) for c in case["checkpoints"]
        ]
    result = verify_audit_chain_lines(lines, **kwargs)
    if case.get("valid"):
        assert result.valid, f"{case['id']}: {result.failure_reason}"
        return
    assert not result.valid, f"{case['id']} unexpectedly valid"
    reason = result.failure_reason or ""
    for sub in case["expect"]["reason_substrings"]:
        assert sub in reason, f"{case['id']}: missing {sub!r} in {reason!r}"


def test_head_and_checkpoint_paths(tmp_path: Path, chain_vectors):
    valid = chain_vectors["valid_chain"]
    audit = tmp_path / "audit.jsonl"
    audit.write_text("\n".join(valid["lines"]) + "\n", encoding="utf-8")

    head = tmp_path / "head.json"
    head.write_text(
        format_audit_anchor(valid["counts"]["total_events"], valid["chain_head"])
        + "\n",
        encoding="utf-8",
    )
    checkpoint = tmp_path / "checkpoints.jsonl"
    checkpoint.write_text(
        format_audit_anchor(1, valid["entry_hashes"][0])
        + "\n"
        + format_audit_anchor(2, valid["entry_hashes"][1])
        + "\n",
        encoding="utf-8",
    )

    result = verify_audit_log(
        audit,
        head_anchor_path=head,
        checkpoint_path=checkpoint,
    )
    assert result.valid, result.failure_reason
    assert result.anchor_verified is True
    assert result.expected_head_verified is True
    assert result.chain_last_seq == 3


def test_path_parse_failure_zero_echo(tmp_path: Path):
    secret = "PLANTED-ANCHOR-SECRET-leak-zz42"
    head = tmp_path / "bad-head.json"
    head.write_text(
        f'{{"seq":"{secret}","hash":"{AUDIT_CHAIN_GENESIS_HASH}"}}',
        encoding="utf-8",
    )
    audit = tmp_path / "empty.jsonl"
    audit.write_text("", encoding="utf-8")
    result = verify_audit_log(audit, head_anchor_path=head)
    assert not result.valid
    reason = result.failure_reason or ""
    assert "seq" in reason
    assert secret not in reason


def test_size_constants():
    assert MAX_HEAD_ANCHOR_BYTES == 4096
    assert MAX_CHECKPOINT_LINE_BYTES == 64 * 1024


def test_exact_max_checkpoint_line_lf_and_crlf_parity():
    content = bytearray(format_audit_anchor(1, AUDIT_CHAIN_GENESIS_HASH).encode())
    while len(content) < MAX_CHECKPOINT_LINE_BYTES:
        content.append(ord(" "))
    del content[MAX_CHECKPOINT_LINE_BYTES:]
    lf = bytes(content) + b"\n"
    crlf = bytes(content) + b"\r\n"
    assert parse_checkpoint_anchor_bytes(lf) == parse_checkpoint_anchor_bytes(crlf)

    over = bytearray(format_audit_anchor(1, AUDIT_CHAIN_GENESIS_HASH).encode())
    while len(over) < MAX_CHECKPOINT_LINE_BYTES + 1:
        over.append(ord(" "))
    del over[MAX_CHECKPOINT_LINE_BYTES + 1 :]
    with pytest.raises(ValueError, match="size limit"):
        parse_checkpoint_anchor_bytes(bytes(over) + b"\r\n")


def test_unsorted_in_memory_checkpoints_reject_with_or_without_path(tmp_path: Path):
    h = AUDIT_CHAIN_GENESIS_HASH
    audit = tmp_path / "empty.jsonl"
    audit.write_text("", encoding="utf-8")
    unsorted = [(3, h), (2, h)]
    no_path = verify_audit_log(audit, checkpoints=unsorted)
    assert not no_path.valid
    assert "strictly increasing" in (no_path.failure_reason or "")

    ckpt = tmp_path / "ckpt.jsonl"
    ckpt.write_text(format_audit_anchor(1, h) + "\n", encoding="utf-8")
    with_path = verify_audit_log(
        audit, checkpoint_path=ckpt, checkpoints=unsorted
    )
    assert not with_path.valid
    assert "strictly increasing" in (with_path.failure_reason or "")
    assert with_path.failure_reason == no_path.failure_reason


def test_canonical_checkpoints_share_strict_sequence_and_hash_rules():
    h = AUDIT_CHAIN_GENESIS_HASH
    last = 2**64 - 1
    lines = f'{{"hash":"{h}", "seq":1}}\n{format_audit_anchor(last, h)}\r\n'
    assert parse_checkpoint_anchor_bytes(lines.encode()) == [AuditAnchor(1, h), AuditAnchor(last, h)]
    for bad in [
        format_audit_anchor(last + 1, h),
        format_audit_anchor(0, h),
        format_audit_anchor(1, h),
        format_audit_anchor(2, h[:-1] + "A"),
        format_audit_anchor(2, h) + "x",
        format_audit_anchor(2, h).replace(":2,", ":02,"),
    ]:
        data = f"{format_audit_anchor(1, h)}\n{bad}\n".encode()
        with pytest.raises(ValueError, match="checkpoint line 2"):
            parse_checkpoint_anchor_bytes(data)


def test_large_checkpoint_file_streams(tmp_path):
    """Checkpoint files over the former 1 MiB whole-file cap must still parse."""
    h = AUDIT_CHAIN_GENESIS_HASH
    path = tmp_path / "large.ckpt.jsonl"
    n = 12_500
    with path.open("wb") as fh:
        for seq in range(1, n + 1):
            fh.write(format_audit_anchor(seq, h).encode("utf-8"))
            fh.write(b"\n")
    assert path.stat().st_size > 1024 * 1024
    pins = load_checkpoint_anchor_file(path)
    assert len(pins) == n
    assert pins[0].seq == 1
    assert pins[-1].seq == n
    # In-memory parse path must match.
    assert len(parse_checkpoint_anchor_bytes(path.read_bytes())) == n


def test_fifty_thousand_checkpoint_pins_are_linear(tmp_path: Path):
    """50k pins must parse + verify in O(N) time (well under a few seconds)."""
    import time

    n = 50_000
    lines: list[str] = []
    pins: list[tuple[int, str]] = []
    prev = AUDIT_CHAIN_GENESIS_HASH
    for seq in range(1, n + 1):
        entry = {
            "ts": "2024-01-15T12:00:00Z",
            "transport": "http",
            "event": "weave_run",
            "decision": "allowed",
            "duration_ms": 1,
            "violations": [],
            "seq": seq,
            "prev_hash": prev,
        }
        digest = compute_audit_entry_hash(entry)
        entry["entry_hash"] = digest
        lines.append(json.dumps(entry, separators=(",", ":"), ensure_ascii=False))
        pins.append((seq, digest))
        prev = digest

    ckpt_body = "".join(f"{format_audit_anchor(s, h)}\n" for s, h in pins).encode(
        "utf-8"
    )
    t0 = time.perf_counter()
    parsed = parse_checkpoint_anchor_bytes(ckpt_body)
    parse_s = time.perf_counter() - t0
    assert len(parsed) == n
    assert parse_s < 2.0, f"parse 50k pins took {parse_s:.3f}s (expected O(N) < 2s)"

    audit = tmp_path / "audit.jsonl"
    audit.write_text("\n".join(lines) + "\n", encoding="utf-8")
    ckpt = tmp_path / "ckpt.jsonl"
    ckpt.write_bytes(ckpt_body)
    head = tmp_path / "head.json"
    head.write_text(format_audit_anchor(n, pins[-1][1]) + "\n", encoding="utf-8")

    t1 = time.perf_counter()
    result = verify_audit_log(
        audit, head_anchor_path=head, checkpoint_path=ckpt
    )
    verify_s = time.perf_counter() - t1
    assert result.valid, result.failure_reason
    assert result.chain_last_seq == n
    assert verify_s < 5.0, (
        f"verify 50k pins took {verify_s:.3f}s (expected O(N) < 5s)"
    )
