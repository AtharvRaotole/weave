/**
 * Shared audit-anchor golden vectors + verifyAuditChainLines parity tests.
 */

import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, it } from "node:test";
import {
  AUDIT_CHAIN_GENESIS_HASH,
  MAX_CHECKPOINT_LINE_BYTES,
  MAX_HEAD_ANCHOR_BYTES,
  computeAuditEntryHash,
  formatAuditAnchor,
  parseCheckpointAnchorBytes,
  parseHeadAnchorBytes,
  verifyAuditChainLines,
  verifyAuditLog,
} from "../../src/audit.js";

const HERE = dirname(fileURLToPath(import.meta.url));
const ANCHOR_VECTORS_PATH = resolve(
  HERE,
  "../../../../tests/fixtures/audit_anchor_vectors.json",
);
const CHAIN_VECTORS_PATH = resolve(
  HERE,
  "../../../../tests/fixtures/audit_chain_vectors.json",
);

interface AnchorExpected {
  seq: number;
  hash: string;
}

interface ParseCase {
  id: string;
  kind: "head" | "checkpoint";
  valid?: boolean;
  text?: string;
  bytes_hex?: string;
  lines?: string[];
  trailing_newline?: boolean;
  synthesize_oversize?: number;
  synthesize_oversize_line?: number;
  synthesize_exact_line_bytes?: number;
  line_ending?: "lf" | "crlf";
  expected?: AnchorExpected | AnchorExpected[];
  expect?: { reason_substrings: string[] };
  must_not_echo?: string[];
}

interface VerifyCase {
  id: string;
  valid?: boolean;
  audit_lines_from?: string;
  audit_lines?: string[];
  compute_rewritten?: boolean;
  head?: AnchorExpected;
  checkpoints?: AnchorExpected[];
  expect?: { reason_substrings: string[] };
}

interface AnchorDoc {
  genesis: string;
  parse_cases: ParseCase[];
  verify_cases: VerifyCase[];
}

interface ChainDoc {
  valid_chain: {
    lines: string[];
    entry_hashes: string[];
    chain_head: string;
    counts: { total_events: number };
  };
}

const anchorDoc = JSON.parse(
  readFileSync(ANCHOR_VECTORS_PATH, "utf8"),
) as AnchorDoc;
const chainDoc = JSON.parse(readFileSync(CHAIN_VECTORS_PATH, "utf8")) as ChainDoc;

function decodeFixtureBytes(case_: ParseCase): Buffer {
  if (case_.synthesize_exact_line_bytes !== undefined) {
    const n = case_.synthesize_exact_line_bytes;
    const ending = case_.line_ending ?? "lf";
    const base = Buffer.from(
      formatAuditAnchor(1, AUDIT_CHAIN_GENESIS_HASH),
      "utf8",
    );
    const content = Buffer.alloc(n, 0x20);
    base.copy(content, 0, 0, Math.min(base.length, n));
    if (ending === "crlf") {
      return Buffer.concat([content, Buffer.from("\r\n", "utf8")]);
    }
    return Buffer.concat([content, Buffer.from("\n", "utf8")]);
  }
  if (case_.synthesize_oversize_line !== undefined) {
    const n = case_.synthesize_oversize_line;
    const prefix = Buffer.from(
      `{"seq":1,"hash":"sha256:${"0".repeat(64)}","pad":"`,
      "utf8",
    );
    const out = Buffer.alloc(Math.max(n + 3, prefix.length + 3));
    prefix.copy(out, 0);
    out.fill(0x61, prefix.length, n); // 'a'
    out[n] = 0x22; // "
    out[n + 1] = 0x7d; // }
    out[n + 2] = 0x0a; // newline
    return out.subarray(0, n + 3);
  }
  if (case_.synthesize_oversize !== undefined) {
    const n = case_.synthesize_oversize;
    const prefix = Buffer.from(
      `{"seq":1,"hash":"sha256:${"0".repeat(64)}","pad":"`,
      "utf8",
    );
    const out = Buffer.alloc(Math.max(n + 2, prefix.length + 2));
    prefix.copy(out, 0);
    out.fill(0x61, prefix.length, n); // 'a'
    out[n] = 0x22; // "
    out[n + 1] = 0x7d; // }
    return out.subarray(0, n + 2);
  }
  if (case_.bytes_hex !== undefined && case_.synthesize_oversize === undefined) {
    return Buffer.from(case_.bytes_hex, "hex");
  }
  if (case_.text !== undefined) {
    return Buffer.from(case_.text, "utf8");
  }
  if (case_.lines !== undefined) {
    const parts = case_.lines.map((line) => Buffer.from(line, "utf8"));
    let out = Buffer.concat(
      parts.flatMap((part, i) => (i === 0 ? [part] : [Buffer.from("\n"), part])),
    );
    if (case_.trailing_newline !== false) {
      out = Buffer.concat([out, Buffer.from("\n")]);
    }
    return out;
  }
  throw new Error(
    "case needs text, bytes_hex, lines, synthesize_oversize, synthesize_oversize_line, or synthesize_exact_line_bytes",
  );
}

function auditLinesForVerify(case_: VerifyCase): string[] {
  if (case_.audit_lines_from === "valid_chain") {
    return [...chainDoc.valid_chain.lines];
  }
  const lines = [...(case_.audit_lines ?? [])];
  if (!case_.compute_rewritten) return lines;
  return lines.map((line) => {
    const entry = JSON.parse(line) as Record<string, unknown>;
    if (entry["entry_hash"] === "REPLACE_ME") {
      delete entry["entry_hash"];
      entry["entry_hash"] = computeAuditEntryHash(entry);
    }
    return JSON.stringify(entry);
  });
}

describe("audit anchors", () => {
  it("genesis matches fixture", () => {
    assert.ok(anchorDoc.parse_cases.length > 0);
    assert.ok(anchorDoc.verify_cases.length > 0);
    assert.equal(anchorDoc.genesis, AUDIT_CHAIN_GENESIS_HASH);
  });

  it("formatAuditAnchor roundtrip", () => {
    const body = formatAuditAnchor(3, AUDIT_CHAIN_GENESIS_HASH);
    const got = parseHeadAnchorBytes(Buffer.from(body, "utf8"));
    assert.equal(got.seq, 3);
    assert.equal(got.hash, AUDIT_CHAIN_GENESIS_HASH);
  });

  it("size constants", () => {
    assert.equal(MAX_HEAD_ANCHOR_BYTES, 4096);
    assert.equal(MAX_CHECKPOINT_LINE_BYTES, 64 * 1024);
  });

  it("large checkpoint over former 1 MiB whole-file cap", () => {
    const n = 12_500;
    const parts: Buffer[] = [];
    for (let seq = 1; seq <= n; seq++) {
      parts.push(
        Buffer.from(`${formatAuditAnchor(seq, AUDIT_CHAIN_GENESIS_HASH)}\n`, "utf8"),
      );
    }
    const body = Buffer.concat(parts);
    assert.ok(body.byteLength > 1024 * 1024);
    const pins = parseCheckpointAnchorBytes(body);
    assert.equal(pins.length, n);
    assert.equal(pins[0]!.seq, 1);
    assert.equal(pins[n - 1]!.seq, n);
  });

  it("50k checkpoint pins parse and verify in linear time", () => {
    const n = 50_000;
    const lines: string[] = [];
    const pinParts: Buffer[] = [];
    const checkpoints: Array<{ seq: number; hash: string }> = [];
    let prev = AUDIT_CHAIN_GENESIS_HASH;
    for (let seq = 1; seq <= n; seq++) {
      const entry: Record<string, unknown> = {
        ts: "2024-01-15T12:00:00Z",
        transport: "http",
        event: "weave_run",
        decision: "allowed",
        duration_ms: 1,
        violations: [],
        seq,
        prev_hash: prev,
      };
      const digest = computeAuditEntryHash(entry);
      entry["entry_hash"] = digest;
      lines.push(JSON.stringify(entry));
      checkpoints.push({ seq, hash: digest });
      pinParts.push(Buffer.from(`${formatAuditAnchor(seq, digest)}\n`, "utf8"));
      prev = digest;
    }
    const ckptBody = Buffer.concat(pinParts);

    const t0 = performance.now();
    const parsed = parseCheckpointAnchorBytes(ckptBody);
    const parseMs = performance.now() - t0;
    assert.equal(parsed.length, n);
    assert.ok(
      parseMs < 2000,
      `parse 50k pins took ${parseMs.toFixed(1)}ms (expected O(N) < 2000ms)`,
    );

    const dir = mkdtempSync(join(tmpdir(), "weave-ckpt-perf-"));
    const auditPath = join(dir, "audit.jsonl");
    const ckptPath = join(dir, "ckpt.jsonl");
    const headPath = join(dir, "head.json");
    writeFileSync(auditPath, `${lines.join("\n")}\n`);
    writeFileSync(ckptPath, ckptBody);
    writeFileSync(
      headPath,
      `${formatAuditAnchor(n, checkpoints[n - 1]!.hash)}\n`,
    );

    const t1 = performance.now();
    const result = verifyAuditLog(auditPath, {
      headAnchorPath: headPath,
      checkpointPath: ckptPath,
    });
    const verifyMs = performance.now() - t1;
    assert.equal(result.valid, true, result.failureReason ?? undefined);
    assert.equal(result.chainLastSeq, n);
    assert.ok(
      verifyMs < 5000,
      `verify 50k pins took ${verifyMs.toFixed(1)}ms (expected O(N) < 5000ms)`,
    );
  });

  for (const case_ of anchorDoc.parse_cases) {
    it(`parse: ${case_.id}`, () => {
      const data = decodeFixtureBytes(case_);
      if (case_.valid) {
        if (case_.kind === "head") {
          const got = parseHeadAnchorBytes(data);
          const expected = case_.expected as AnchorExpected;
          assert.equal(got.seq, expected.seq);
          assert.equal(got.hash, expected.hash);
        } else if (case_.kind === "checkpoint") {
          const pins = parseCheckpointAnchorBytes(data);
          const expected = case_.expected as AnchorExpected[];
          assert.equal(pins.length, expected.length);
          for (let i = 0; i < pins.length; i++) {
            assert.equal(pins[i]!.seq, expected[i]!.seq);
            assert.equal(pins[i]!.hash, expected[i]!.hash);
          }
        } else {
          throw new Error(`unknown kind ${case_.kind}`);
        }
        return;
      }

      let threw: unknown;
      try {
        if (case_.kind === "head") parseHeadAnchorBytes(data);
        else parseCheckpointAnchorBytes(data);
      } catch (err) {
        threw = err;
      }
      assert.ok(threw instanceof Error, `${case_.id} should fail`);
      const msg = threw.message;
      for (const sub of case_.expect?.reason_substrings ?? []) {
        assert.ok(
          msg.includes(sub),
          `${case_.id}: missing ${JSON.stringify(sub)} in ${JSON.stringify(msg)}`,
        );
      }
      for (const forbidden of case_.must_not_echo ?? []) {
        assert.ok(
          !msg.includes(forbidden),
          `${case_.id} leaked ${JSON.stringify(forbidden)}: ${msg}`,
        );
      }
    });
  }

  for (const case_ of anchorDoc.verify_cases) {
    it(`verify: ${case_.id}`, () => {
      const lines = auditLinesForVerify(case_);
      const opts: {
        headAnchor?: { seq: number; hash: string };
        checkpoints?: Array<{ seq: number; hash: string }>;
      } = {};
      if (case_.head !== undefined) {
        opts.headAnchor = { seq: case_.head.seq, hash: case_.head.hash };
      }
      if (case_.checkpoints !== undefined) {
        opts.checkpoints = case_.checkpoints.map((c) => ({
          seq: c.seq,
          hash: c.hash,
        }));
      }
      const result = verifyAuditChainLines(lines, opts);
      if (case_.valid) {
        assert.equal(result.valid, true, `${case_.id}: ${result.failureReason}`);
        return;
      }
      assert.equal(result.valid, false, `${case_.id} unexpectedly valid`);
      const reason = result.failureReason ?? "";
      for (const sub of case_.expect?.reason_substrings ?? []) {
        assert.ok(
          reason.includes(sub),
          `${case_.id}: missing ${JSON.stringify(sub)} in ${JSON.stringify(reason)}`,
        );
      }
    });
  }

  it("head and checkpoint paths", () => {
    const valid = chainDoc.valid_chain;
    const dir = mkdtempSync(join(tmpdir(), "weave-audit-anchor-"));
    const audit = join(dir, "audit.jsonl");
    writeFileSync(audit, `${valid.lines.join("\n")}\n`, "utf8");

    const head = join(dir, "head.json");
    writeFileSync(
      head,
      `${formatAuditAnchor(valid.counts.total_events, valid.chain_head)}\n`,
      "utf8",
    );
    const checkpoint = join(dir, "checkpoints.jsonl");
    writeFileSync(
      checkpoint,
      `${formatAuditAnchor(1, valid.entry_hashes[0]!)}\n${formatAuditAnchor(2, valid.entry_hashes[1]!)}\n`,
      "utf8",
    );

    const result = verifyAuditLog(audit, {
      headAnchorPath: head,
      checkpointPath: checkpoint,
    });
    assert.equal(result.valid, true, result.failureReason ?? undefined);
    assert.equal(result.anchorVerified, true);
    assert.equal(result.expectedHeadVerified, true);
    assert.equal(result.chainLastSeq, 3);
  });

  it("path parse failure zero-echo", () => {
    const secret = "PLANTED-ANCHOR-SECRET-leak-zz42";
    const dir = mkdtempSync(join(tmpdir(), "weave-audit-anchor-bad-"));
    const head = join(dir, "bad-head.json");
    writeFileSync(
      head,
      `{"seq":"${secret}","hash":"${AUDIT_CHAIN_GENESIS_HASH}"}`,
      "utf8",
    );
    const audit = join(dir, "empty.jsonl");
    writeFileSync(audit, "", "utf8");
    const result = verifyAuditLog(audit, { headAnchorPath: head });
    assert.equal(result.valid, false);
    const reason = result.failureReason ?? "";
    assert.ok(reason.includes("seq"));
    assert.ok(!reason.includes(secret));
  });

  it("rejects seq above Number.MAX_SAFE_INTEGER without rounding", () => {
    const body = `{"seq":9007199254740993,"hash":"${AUDIT_CHAIN_GENESIS_HASH}"}`;
    assert.throws(
      () => parseHeadAnchorBytes(Buffer.from(body, "utf8")),
      /safe integer/i,
    );
  });

  it("exact max checkpoint line accepts LF and CRLF equally", () => {
    const base = Buffer.from(
      formatAuditAnchor(1, AUDIT_CHAIN_GENESIS_HASH),
      "utf8",
    );
    const content = Buffer.alloc(MAX_CHECKPOINT_LINE_BYTES, 0x20);
    base.copy(content, 0, 0, Math.min(base.length, content.length));
    const lf = Buffer.concat([content, Buffer.from("\n")]);
    const crlf = Buffer.concat([content, Buffer.from("\r\n")]);
    assert.deepEqual(
      parseCheckpointAnchorBytes(lf),
      parseCheckpointAnchorBytes(crlf),
    );
    const over = Buffer.alloc(MAX_CHECKPOINT_LINE_BYTES + 1, 0x20);
    base.copy(over, 0, 0, Math.min(base.length, over.length));
    assert.throws(
      () =>
        parseCheckpointAnchorBytes(
          Buffer.concat([over, Buffer.from("\r\n")]),
        ),
      /size limit/,
    );
  });

  it("rejects unsorted in-memory checkpoints with or without checkpointPath", () => {
    const dir = mkdtempSync(join(tmpdir(), "weave-audit-unsorted-"));
    const audit = join(dir, "empty.jsonl");
    writeFileSync(audit, "", "utf8");
    const unsorted = [
      { seq: 3, hash: AUDIT_CHAIN_GENESIS_HASH },
      { seq: 2, hash: AUDIT_CHAIN_GENESIS_HASH },
    ];
    const noPath = verifyAuditLog(audit, { checkpoints: unsorted });
    assert.equal(noPath.valid, false);
    assert.ok((noPath.failureReason ?? "").includes("strictly increasing"));

    const ckpt = join(dir, "ckpt.jsonl");
    writeFileSync(
      ckpt,
      `${formatAuditAnchor(1, AUDIT_CHAIN_GENESIS_HASH)}\n`,
      "utf8",
    );
    const withPath = verifyAuditLog(audit, {
      checkpointPath: ckpt,
      checkpoints: unsorted,
    });
    assert.equal(withPath.valid, false);
    assert.equal(withPath.failureReason, noPath.failureReason);
  });
});
