/**
 * Shared audit-chain golden vectors + adversarial verifyAuditLog tests.
 */

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, it } from "node:test";
import {
  AUDIT_CHAIN_GENESIS_HASH,
  computeAuditEntryHash,
  verifyAuditChainLines,
  verifyAuditLog,
} from "../../src/audit.js";

const HERE = dirname(fileURLToPath(import.meta.url));
const VECTORS_PATH = resolve(
  HERE,
  "../../../../tests/fixtures/audit_chain_vectors.json",
);

interface VectorDoc {
  genesis: string;
  valid_chain: {
    entries: Record<string, unknown>[];
    lines: string[];
    entry_hashes: string[];
    chain_head: string;
    counts: {
      allowed: number;
      denied: number;
      error: number;
      total_events: number;
    };
    secret_marker: string;
  };
  invalid_cases: Array<{
    id: string;
    lines: string[];
    anchor?: { seq: number; hash: string };
    expected_head?: string;
    expect: {
      failure_line: number | null;
      reason_substrings: string[];
    };
    must_not_echo?: string[];
  }>;
}

const doc = JSON.parse(readFileSync(VECTORS_PATH, "utf8")) as VectorDoc;

describe("audit chain golden vectors", () => {
  it("fixture is non-empty", () => {
    assert.ok(doc.valid_chain.entries.length > 0);
    assert.ok(doc.invalid_cases.length > 0);
    assert.equal(doc.genesis, AUDIT_CHAIN_GENESIS_HASH);
  });

  it("valid chain hash parity and verify", () => {
    const valid = doc.valid_chain;
    for (let i = 0; i < valid.entries.length; i++) {
      assert.equal(
        computeAuditEntryHash(valid.entries[i]!),
        valid.entry_hashes[i],
      );
    }
    const result = verifyAuditChainLines(valid.lines, {
      expectedHead: valid.chain_head,
      anchor: { seq: 1, hash: valid.entry_hashes[0]! },
    });
    assert.equal(result.valid, true, result.failureReason ?? undefined);
    assert.equal(result.totalEvents, valid.counts.total_events);
    assert.equal(result.allowed, valid.counts.allowed);
    assert.equal(result.denied, valid.counts.denied);
    assert.equal(result.error, valid.counts.error);
    assert.equal(result.chainHead, valid.chain_head);
    assert.equal(result.chainLastSeq, 3);
    assert.equal(result.anchorVerified, true);
    assert.equal(result.expectedHeadVerified, true);
  });

  it("invalid cases fail closed without echoing secrets", () => {
    for (const case_ of doc.invalid_cases) {
      const opts: {
        expectedHead?: string;
        anchor?: { seq: number; hash: string };
      } = {};
      if (case_.expected_head !== undefined) {
        opts.expectedHead = case_.expected_head;
      }
      if (case_.anchor !== undefined) {
        opts.anchor = case_.anchor;
      }
      const result = verifyAuditChainLines(case_.lines, opts);
      assert.equal(result.valid, false, case_.id);
      assert.equal(result.failureLine, case_.expect.failure_line, case_.id);
      const reason = result.failureReason ?? "";
      for (const sub of case_.expect.reason_substrings) {
        assert.ok(
          reason.includes(sub),
          `${case_.id}: missing ${JSON.stringify(sub)} in ${JSON.stringify(reason)}`,
        );
      }
      for (const forbidden of case_.must_not_echo ?? []) {
        assert.ok(
          !reason.includes(forbidden),
          `${case_.id} leaked ${JSON.stringify(forbidden)}: ${reason}`,
        );
      }
    }
  });
});

describe("verifyAuditLog adversarial", () => {
  it("empty log matches genesis expectedHead", () => {
    const dir = mkdtempSync(join(tmpdir(), "weave-audit-"));
    const path = join(dir, "empty.jsonl");
    writeFileSync(path, "");
    const ok = verifyAuditLog(path, {
      expectedHead: AUDIT_CHAIN_GENESIS_HASH,
    });
    assert.equal(ok.valid, true);
    assert.equal(ok.chainHead, AUDIT_CHAIN_GENESIS_HASH);
    assert.equal(ok.chainLastSeq, 0);

    const bad = verifyAuditLog(path, {
      expectedHead: `sha256:${"a".repeat(64)}`,
    });
    assert.equal(bad.valid, false);
    assert.ok((bad.failureReason ?? "").includes("head mismatch"));
  });

  it("file round-trip with anchor + expectedHead", () => {
    const dir = mkdtempSync(join(tmpdir(), "weave-audit-"));
    const path = join(dir, "chain.jsonl");
    writeFileSync(path, doc.valid_chain.lines.join("\n") + "\n");
    const result = verifyAuditLog(path, {
      expectedHead: doc.valid_chain.chain_head,
      anchor: { seq: 2, hash: doc.valid_chain.entry_hashes[1]! },
    });
    assert.equal(result.valid, true, result.failureReason ?? undefined);
    assert.equal(result.anchorVerified, true);
  });

  it("rejects FIFO without hanging", () => {
    if (process.platform === "win32") return;
    const dir = mkdtempSync(join(tmpdir(), "weave-audit-"));
    const fifo = join(dir, "audit.fifo");
    execFileSync("mkfifo", [fifo]);
    const result = verifyAuditLog(fifo);
    assert.equal(result.valid, false);
    const reason = result.failureReason ?? "";
    assert.ok(
      reason.includes("not a regular file") || reason.includes("unreadable"),
      reason,
    );
  });

  it("rejects directory", () => {
    const dir = mkdtempSync(join(tmpdir(), "weave-audit-"));
    const result = verifyAuditLog(dir);
    assert.equal(result.valid, false);
    assert.ok((result.failureReason ?? "").includes("directory"));
  });

  it("zero-echo on tampered secret field", () => {
    const secret = doc.valid_chain.secret_marker;
    const case_ = doc.invalid_cases.find((c) => c.id === "tampered-field")!;
    const dir = mkdtempSync(join(tmpdir(), "weave-audit-"));
    const path = join(dir, "tamper.jsonl");
    writeFileSync(path, case_.lines.join("\n") + "\n");
    const result = verifyAuditLog(path);
    assert.equal(result.valid, false);
    const reason = result.failureReason ?? "";
    assert.ok(!reason.includes(secret));
    assert.ok(!reason.includes("PLANTED"));
    assert.ok(!reason.includes("{"));
  });

  it("rejects truncated trailing line", () => {
    const dir = mkdtempSync(join(tmpdir(), "weave-audit-"));
    const path = join(dir, "trunc.jsonl");
    writeFileSync(path, doc.valid_chain.lines[0]!); // no trailing newline
    const result = verifyAuditLog(path);
    assert.equal(result.valid, false);
    assert.ok((result.failureReason ?? "").includes("truncated"));
  });

  it("rejects non-integer seq", () => {
    const line = JSON.stringify({
      ts: "2024-01-15T12:00:00Z",
      decision: "allowed",
      seq: 1.5,
      prev_hash: AUDIT_CHAIN_GENESIS_HASH,
      entry_hash: `sha256:${"a".repeat(64)}`,
    });
    const result = verifyAuditChainLines([line]);
    assert.equal(result.valid, false);
    assert.ok((result.failureReason ?? "").includes("seq"));
  });

  it("rejects seq encoded as 1.0 or 1e0 (Rust/Python parity)", () => {
    for (const seqToken of ["1.0", "1e0", "1E0", "1.00"]) {
      const line =
        `{"ts":"2024-01-15T12:00:00Z","decision":"allowed","seq":${seqToken},` +
        `"prev_hash":"${AUDIT_CHAIN_GENESIS_HASH}","entry_hash":"sha256:${"a".repeat(64)}"}`;
      const result = verifyAuditChainLines([line]);
      assert.equal(result.valid, false, seqToken);
      assert.ok(
        (result.failureReason ?? "").includes("seq"),
        `${seqToken}: ${result.failureReason}`,
      );
    }
  });

  it("rejects lone UTF-16 surrogate in JSON string", () => {
    const line =
      '{"ts":"2024-01-15T12:00:00Z","decision":"allowed","seq":1,' +
      `"prev_hash":"${AUDIT_CHAIN_GENESIS_HASH}","entry_hash":"sha256:${"a".repeat(64)}",` +
      '"note":"\\ud800"}';
    const result = verifyAuditChainLines([line]);
    assert.equal(result.valid, false);
    const reason = result.failureReason ?? "";
    assert.ok(
      reason.includes("canonicalize") || reason.includes("malformed"),
      reason,
    );
    assert.ok(!reason.includes("\ud800"));
  });

  it("rejects invalid UTF-8 bytes in file lines", () => {
    const dir = mkdtempSync(join(tmpdir(), "weave-audit-"));
    const path = join(dir, "bad-utf8.jsonl");
    // 0xff is never valid UTF-8; must fail closed (not replace with U+FFFD).
    writeFileSync(path, Buffer.from([0xff, 0x0a]));
    const result = verifyAuditLog(path);
    assert.equal(result.valid, false);
    assert.ok((result.failureReason ?? "").includes("UTF-8"), result.failureReason ?? "");
  });

  it("rejects null anchor without throwing", () => {
    const result = verifyAuditChainLines([], {
      // Callers may pass null at runtime despite the type.
      anchor: null as unknown as { seq: number; hash: string },
    });
    assert.equal(result.valid, false);
    assert.ok((result.failureReason ?? "").includes("anchor"));
  });
});
