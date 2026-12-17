import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { describe, it } from "node:test";
import {
  MAX_POLICY_BYTES,
  PolicyParseError,
  loadPolicyFile,
  parsePolicyBytes,
  parsePolicyString,
  policyDigest,
} from "../../src/policy_digest.js";

const here = path.dirname(fileURLToPath(import.meta.url));
const vectorsPath = path.resolve(
  here,
  "../../../../tests/fixtures/policy_digest_vectors.json",
);

type VectorDoc = {
  valid: Array<{
    id: string;
    input?: string;
    input_hex?: string;
    policy_digest: string;
  }>;
  invalid: Array<{
    id: string;
    input?: string;
    input_hex?: string;
    error_substrings: string[];
    must_not_echo?: string[];
  }>;
  exact_bytes_pairs?: Array<{
    id: string;
    left: string;
    right: string;
    same_digest: boolean;
  }>;
};

function caseBytes(caseRow: { input?: string; input_hex?: string }): Uint8Array {
  if (caseRow.input_hex) {
    return Buffer.from(caseRow.input_hex, "hex");
  }
  return Buffer.from(caseRow.input ?? "", "utf8");
}

const vectors = JSON.parse(fs.readFileSync(vectorsPath, "utf8")) as VectorDoc;

describe("policy_digest shared golden vectors", () => {
  it("matches Rust digests for valid vectors", () => {
    assert.ok(vectors.valid.length > 0);
    for (const caseRow of vectors.valid) {
      const data = caseBytes(caseRow);
      const report = parsePolicyBytes(data);
      assert.equal(report.policy_digest, caseRow.policy_digest, caseRow.id);
      assert.equal(policyDigest(data), caseRow.policy_digest, caseRow.id);
      assert.equal(
        policyDigest(Buffer.from(data).toString("utf8")),
        caseRow.policy_digest,
        caseRow.id,
      );
    }
  });

  it("rejects invalid vectors with zero-echo errors", () => {
    assert.ok(vectors.invalid.length > 0);
    for (const caseRow of vectors.invalid) {
      const data = caseBytes(caseRow);
      assert.throws(
        () => parsePolicyBytes(data),
        (err: unknown) => {
          assert.ok(err instanceof PolicyParseError, caseRow.id);
          const msg = err.message;
          for (const sub of caseRow.error_substrings) {
            assert.ok(msg.includes(sub), `${caseRow.id}: expected ${sub} in ${msg}`);
          }
          for (const marker of caseRow.must_not_echo ?? []) {
            assert.ok(!msg.includes(marker), `${caseRow.id}: echoed ${marker}`);
          }
          return true;
        },
      );
    }
  });

  it("locks exact-bytes sensitivity pairs", () => {
    const byId = new Map(vectors.valid.map((v) => [v.id, v]));
    for (const pair of vectors.exact_bytes_pairs ?? []) {
      const left = byId.get(pair.left)?.policy_digest;
      const right = byId.get(pair.right)?.policy_digest;
      assert.ok(left && right, pair.id);
      assert.equal(left === right, pair.same_digest, pair.id);
    }
  });
});

describe("policy_digest file / adversarial edges", () => {
  it("loadPolicyFile round-trips a regular file", () => {
    const caseRow = vectors.valid[0];
    assert.ok(caseRow, "valid vectors must be non-empty");
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "weave-policy-"));
    const file = path.join(dir, "policy.json");
    fs.writeFileSync(file, caseBytes(caseRow));
    const report = loadPolicyFile(file);
    assert.equal(report.policy_digest, caseRow.policy_digest);
    fs.rmSync(dir, { recursive: true, force: true });
  });

  it("loadPolicyFile rejects directories", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "weave-policy-dir-"));
    assert.throws(() => loadPolicyFile(dir), /directory/);
    fs.rmSync(dir, { recursive: true, force: true });
  });

  it("loadPolicyFile rejects FIFOs on Unix", { skip: process.platform === "win32" }, () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "weave-policy-fifo-"));
    const fifo = path.join(dir, "policy.fifo");
    execFileSync("mkfifo", [fifo]);
    assert.throws(() => loadPolicyFile(fifo), /not a regular file/);
    fs.rmSync(dir, { recursive: true, force: true });
  });

  it("rejects oversize input", () => {
    const huge = Buffer.alloc(MAX_POLICY_BYTES + 8, 0x61);
    assert.throws(() => parsePolicyBytes(huge), /1 MiB/);
  });

  it("rejects deeply nested JSON without crashing", () => {
    const depth = 2000;
    const text = `${'{"a":'.repeat(depth)}1${"}".repeat(depth)}`;
    assert.throws(() => parsePolicyString(text), (err: unknown) => {
      assert.ok(err instanceof PolicyParseError);
      assert.ok(
        err.message.includes("invalid policy JSON") ||
          err.message.includes("unknown field"),
      );
      return true;
    });
  });

  it("zero-echo on unknown field canary", () => {
    const canary = "SUPER_SECRET_CANARY_999";
    assert.throws(
      () => parsePolicyString(`{ "${canary}": true }`),
      (err: unknown) => {
        assert.ok(err instanceof PolicyParseError);
        assert.ok(err.message.includes("unknown field"));
        assert.ok(!err.message.includes(canary));
        return true;
      },
    );
  });

  it("rejects lone UTF-16 surrogates", () => {
    const lone = `{"policy_id":"ok\uD800"}`;
    assert.throws(() => parsePolicyString(lone), /invalid policy JSON/);
  });

  it("rejects duplicate JSON object keys", () => {
    assert.throws(
      () => parsePolicyString('{"forbid_writes":true,"forbid_writes":false}'),
      /invalid policy JSON/,
    );
  });
});
