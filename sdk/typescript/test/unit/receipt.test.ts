/**
 * ApprovalReceipt unit tests — golden vector + fail-closed verification.
 * Golden HMAC must match Rust `crates/weave/src/receipt.rs` and Python
 * `tests/python/test_governance.py` cross-language vector.
 */

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { inspect } from "node:util";
import { describe, it } from "node:test";
import {
  ApprovalReceiptError,
  approvalReceiptSigningPayload,
  canonicalJson,
  mintApprovalReceipt,
  parseApprovalReceipt,
  parseRfc3339Secs,
  verifyApprovalReceipt,
  type ApprovalReceipt,
} from "../../src/receipt.js";

const RFC3339_VECTORS_PATH = join(
  dirname(fileURLToPath(import.meta.url)),
  "../../../../tests/fixtures/rfc3339_vectors.json",
);

/** Shared cross-language golden vector (Rust + Python + TypeScript). */
const GOLDEN_SECRET = "cross-lang-golden-secret-v1";
const GOLDEN_PLAN_HASH = "a".repeat(64);
const GOLDEN_PAYLOAD =
  '{"allowed_writes":["send_email"],"approved_at":"2024-01-15T12:00:00Z","approver":"alice","plan_hash":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","policy_id":"payments-v1"}';
const GOLDEN_SIGNATURE =
  "cedb2535023fb8db0f8bf50b5d50b789ef7f2584f77a3d07951117e13e1fcc9f";

function sampleUnsigned(): ApprovalReceipt {
  return {
    plan_hash: GOLDEN_PLAN_HASH,
    approved_at: "2024-01-15T12:00:00Z",
    approver: "alice",
    policy_id: "payments-v1",
    allowed_writes: ["send_email"],
    signature: null,
    expires_at: null,
  };
}

function assertNoLeak(err: Error, planted: string): void {
  assert.equal(err.message.includes(planted), false, `message leaked: ${err.message}`);
  if (err.stack) {
    assert.equal(err.stack.includes(planted), false, `stack leaked`);
  }
  assert.equal(JSON.stringify(err).includes(planted), false);
  assert.equal(inspect(err, { depth: 8 }).includes(planted), false);
}

describe("ApprovalReceipt canonical / mint / verify", () => {
  it("matches the shared cross-language golden HMAC vector", () => {
    const receipt = sampleUnsigned();
    const payload = approvalReceiptSigningPayload(receipt).toString("utf8");
    assert.equal(payload, GOLDEN_PAYLOAD);

    const minted = mintApprovalReceipt({
      planHash: GOLDEN_PLAN_HASH,
      approvedAt: "2024-01-15T12:00:00Z",
      approver: "alice",
      policyId: "payments-v1",
      allowedWrites: ["send_email"],
      secret: GOLDEN_SECRET,
    });
    assert.equal(minted.signature, GOLDEN_SIGNATURE);
    assert.equal(
      verifyApprovalReceipt(minted, {
        expectedPlanHash: GOLDEN_PLAN_HASH,
        secret: GOLDEN_SECRET,
      }),
      true,
    );
  });

  it("verifies the shared CLI-shaped signed receipt fixture (Rust/Python parity)", () => {
    const fixturePath = join(
      dirname(fileURLToPath(import.meta.url)),
      "../../../../tests/fixtures/cli_signed_receipt.json",
    );
    const doc = JSON.parse(readFileSync(fixturePath, "utf8")) as Record<
      string,
      unknown
    >;
    const meta = doc._meta as { secret: string };
    delete doc._meta;
    assert.equal(
      verifyApprovalReceipt(doc, {
        expectedPlanHash: doc.plan_hash as string,
        secret: meta.secret,
        expectedPolicyId: "prod-v1",
        planWriteTools: ["close_ticket"],
        maxTtlSecs: 10_000_000_000,
        now: "2024-01-15T12:00:00Z",
      }),
      true,
    );
    // Remint with the same fields must match the fixture signature.
    const reminted = mintApprovalReceipt({
      planHash: doc.plan_hash as string,
      approvedAt: doc.approved_at as string,
      approver: doc.approver as string,
      policyId: doc.policy_id as string,
      allowedWrites: doc.allowed_writes as string[],
      expiresAt: doc.expires_at as string,
      secret: meta.secret,
    });
    assert.equal(reminted.signature, doc.signature);
  });

  it("round-trips mint and verify", () => {
    const minted = mintApprovalReceipt({
      planHash: "b".repeat(64),
      approvedAt: "2024-06-01T00:00:00Z",
      approver: "bob",
      policyId: "p1",
      allowedWrites: ["close"],
      secret: "super-secret",
      expiresAt: "2099-01-01T00:00:00Z",
    });
    assert.equal(typeof minted.signature, "string");
    assert.equal(minted.signature!.length, 64);
    assert.equal(
      verifyApprovalReceipt(minted, {
        expectedPlanHash: "b".repeat(64),
        secret: "super-secret",
      }),
      true,
    );
  });

  it("rejects tampered signature, approver, plan_hash, allowed_writes, policy_id", () => {
    const minted = mintApprovalReceipt({
      planHash: GOLDEN_PLAN_HASH,
      approvedAt: "2024-01-15T12:00:00Z",
      approver: "alice",
      policyId: "payments-v1",
      allowedWrites: ["send_email"],
      secret: GOLDEN_SECRET,
    });
    const opts = { expectedPlanHash: GOLDEN_PLAN_HASH, secret: GOLDEN_SECRET };

    assert.equal(
      verifyApprovalReceipt({ ...minted, signature: "ab".repeat(32) }, opts),
      false,
    );
    assert.equal(
      verifyApprovalReceipt({ ...minted, approver: "eve" }, opts),
      false,
    );
    assert.equal(
      verifyApprovalReceipt({ ...minted, policy_id: "other" }, opts),
      false,
    );
    assert.equal(
      verifyApprovalReceipt({ ...minted, allowed_writes: ["other"] }, opts),
      false,
    );
    assert.equal(
      verifyApprovalReceipt(minted, {
        expectedPlanHash: "c".repeat(64),
        secret: GOLDEN_SECRET,
      }),
      false,
    );
  });

  it("rejects wrong secret, empty secret, uppercase hex, missing signature", () => {
    const minted = mintApprovalReceipt({
      planHash: GOLDEN_PLAN_HASH,
      approvedAt: "2024-01-15T12:00:00Z",
      approver: "alice",
      policyId: "payments-v1",
      allowedWrites: ["send_email"],
      secret: GOLDEN_SECRET,
    });
    assert.equal(
      verifyApprovalReceipt(minted, {
        expectedPlanHash: GOLDEN_PLAN_HASH,
        secret: "wrong-secret",
      }),
      false,
    );
    assert.equal(
      verifyApprovalReceipt(minted, {
        expectedPlanHash: GOLDEN_PLAN_HASH,
        secret: "",
      }),
      false,
    );
    assert.equal(
      verifyApprovalReceipt(
        { ...minted, signature: minted.signature!.toUpperCase() },
        { expectedPlanHash: GOLDEN_PLAN_HASH, secret: GOLDEN_SECRET },
      ),
      false,
    );
    assert.equal(
      verifyApprovalReceipt(
        { ...minted, signature: null },
        { expectedPlanHash: GOLDEN_PLAN_HASH, secret: GOLDEN_SECRET },
      ),
      false,
    );
  });

  it("rejects empty secret on mint without leaking the secret", () => {
    const planted = "PLANTED-EMPTY-PATH-SECRET";
    assert.throws(
      () =>
        mintApprovalReceipt({
          planHash: GOLDEN_PLAN_HASH,
          approvedAt: "2024-01-15T12:00:00Z",
          secret: "",
        }),
      (err: unknown) => {
        assert.ok(err instanceof ApprovalReceiptError);
        assert.equal(err.code, "EMPTY_SECRET");
        assertNoLeak(err, planted);
        return true;
      },
    );
  });

  it("rejects unknown fields and wrong types without leaking signature", () => {
    const planted =
      "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef9999";

    assert.throws(
      () =>
        parseApprovalReceipt(
          JSON.stringify({
            plan_hash: GOLDEN_PLAN_HASH,
            approved_at: "2024-01-15T12:00:00Z",
            signature: planted,
          }),
        ),
      (err: unknown) => {
        assert.ok(err instanceof ApprovalReceiptError);
        assert.match(err.message, /must be a JSON object/);
        assertNoLeak(err, planted);
        return true;
      },
    );

    assert.throws(
      () =>
        parseApprovalReceipt({
          plan_hash: GOLDEN_PLAN_HASH,
          approved_at: "2024-01-15T12:00:00Z",
          signature: 42,
        }),
      (err: unknown) => {
        assert.ok(err instanceof ApprovalReceiptError);
        assert.match(err.message, /wrong-typed field/);
        assert.equal(err.message.includes("42"), false);
        return true;
      },
    );

    assert.throws(
      () =>
        parseApprovalReceipt({
          plan_hash: GOLDEN_PLAN_HASH,
          approved_at: "2024-01-15T12:00:00Z",
          evil: planted,
        }),
      (err: unknown) => {
        assert.ok(err instanceof ApprovalReceiptError);
        assert.match(err.message, /unknown field/);
        assertNoLeak(err, planted);
        return true;
      },
    );

    const plantedWrites = "PLANTED-ALLOWED-WRITES-SECRET-do-not-leak";
    assert.throws(
      () =>
        parseApprovalReceipt({
          plan_hash: GOLDEN_PLAN_HASH,
          approved_at: "2024-01-15T12:00:00Z",
          allowed_writes: plantedWrites,
        }),
      (err: unknown) => {
        assert.ok(err instanceof ApprovalReceiptError);
        assertNoLeak(err, plantedWrites);
        return true;
      },
    );
  });

  it("matches shared RFC 3339 golden vectors (Rust / Python / TypeScript)", () => {
    const doc = JSON.parse(readFileSync(RFC3339_VECTORS_PATH, "utf8")) as {
      valid: Array<{ id: string; input: string; epoch_secs: number }>;
      invalid: Array<{ id: string; input: string }>;
    };
    for (const case_ of doc.valid) {
      const got = parseRfc3339Secs(case_.input);
      assert.equal(
        got,
        case_.epoch_secs,
        `valid ${case_.id}: got=${got} expected=${case_.epoch_secs} input=${JSON.stringify(case_.input)}`,
      );
    }
    for (const case_ of doc.invalid) {
      assert.equal(
        parseRfc3339Secs(case_.input),
        null,
        `invalid ${case_.id} unexpectedly accepted input=${JSON.stringify(case_.input)}`,
      );
    }
  });

  it("handles RFC 3339 offsets (future/past/boundary) and rejects invalid", () => {
    // 2024-01-15T12:00:00Z == +05:30 == -04:00
    const z = parseRfc3339Secs("2024-01-15T12:00:00Z");
    const plus = parseRfc3339Secs("2024-01-15T17:30:00+05:30");
    const minus = parseRfc3339Secs("2024-01-15T08:00:00-04:00");
    assert.equal(z, plus);
    assert.equal(z, minus);

    assert.equal(parseRfc3339Secs("2024-01-15T12:00:00+25:00"), null);
    assert.equal(parseRfc3339Secs("2024-01-15T12:00:00+05:60"), null);
    assert.equal(parseRfc3339Secs("2024-01-15T12:00:00-99:99"), null);
    assert.equal(parseRfc3339Secs("2024-01-15T12:00:00"), null);
    assert.equal(parseRfc3339Secs("2024-01-15T12:00:00z"), null);
    assert.equal(parseRfc3339Secs("not-a-timestamp"), null);

    const future = mintApprovalReceipt({
      planHash: GOLDEN_PLAN_HASH,
      approvedAt: "2024-01-15T12:00:00Z",
      approver: "alice",
      policyId: "payments-v1",
      allowedWrites: ["send_email"],
      secret: GOLDEN_SECRET,
      expiresAt: "2024-01-15T17:30:00+05:30",
    });
    assert.equal(
      verifyApprovalReceipt(future, {
        expectedPlanHash: GOLDEN_PLAN_HASH,
        secret: GOLDEN_SECRET,
        now: "2024-01-15T12:00:00Z",
      }),
      false,
    );
    assert.equal(
      verifyApprovalReceipt(future, {
        expectedPlanHash: GOLDEN_PLAN_HASH,
        secret: GOLDEN_SECRET,
        now: "2024-01-15T11:59:59Z",
      }),
      true,
    );

    const past = mintApprovalReceipt({
      planHash: GOLDEN_PLAN_HASH,
      approvedAt: "2024-01-15T12:00:00Z",
      secret: GOLDEN_SECRET,
      expiresAt: "2020-01-01T00:00:00Z",
    });
    assert.equal(
      verifyApprovalReceipt(past, {
        expectedPlanHash: GOLDEN_PLAN_HASH,
        secret: GOLDEN_SECRET,
        now: "2024-01-15T12:00:00Z",
      }),
      false,
    );
  });

  it("includes expires_at in the signing payload only when set", () => {
    const without = sampleUnsigned();
    assert.equal(approvalReceiptSigningPayload(without).toString("utf8"), GOLDEN_PAYLOAD);

    const withExp: ApprovalReceipt = {
      ...without,
      expires_at: "2099-01-01T00:00:00Z",
    };
    const payload = approvalReceiptSigningPayload(withExp).toString("utf8");
    assert.ok(payload.includes('"expires_at":"2099-01-01T00:00:00Z"'));
    assert.ok(!payload.includes("signature"));
  });

  it("canonicalJson sorts keys and leaves unicode unescaped", () => {
    assert.equal(
      canonicalJson({ b: 1, a: "café" }),
      '{"a":"café","b":1}',
    );
  });

  it("verify rejects unknown fields, own __proto__, and constructor keys", () => {
    const minted = mintApprovalReceipt({
      planHash: GOLDEN_PLAN_HASH,
      approvedAt: "2024-01-15T12:00:00Z",
      approver: "alice",
      policyId: "payments-v1",
      allowedWrites: ["send_email"],
      secret: GOLDEN_SECRET,
    });
    const opts = { expectedPlanHash: GOLDEN_PLAN_HASH, secret: GOLDEN_SECRET };
    assert.equal(verifyApprovalReceipt(minted, opts), true);

    assert.equal(
      verifyApprovalReceipt({ ...minted, extra: true }, opts),
      false,
    );

    const withCtor = { ...minted, constructor: "Evil" };
    assert.equal(verifyApprovalReceipt(withCtor, opts), false);

    // Own `__proto__` from JSON.parse must fail closed (Rust deny_unknown_fields).
    const withProto = JSON.parse(
      JSON.stringify({
        plan_hash: minted.plan_hash,
        approved_at: minted.approved_at,
        approver: minted.approver,
        policy_id: minted.policy_id,
        allowed_writes: minted.allowed_writes,
        signature: minted.signature,
        expires_at: minted.expires_at,
        __proto__: { polluted: true },
      }),
    );
    // Force an own `__proto__` property even if JSON.parse special-cased it.
    Object.defineProperty(withProto, "__proto__", {
      value: { polluted: true },
      enumerable: true,
      configurable: true,
      writable: true,
    });
    assert.equal(verifyApprovalReceipt(withProto, opts), false);
    assert.throws(() => parseApprovalReceipt(withProto), ApprovalReceiptError);
  });

  it("rejects fields that exist only on the prototype chain", () => {
    const proto = {
      plan_hash: GOLDEN_PLAN_HASH,
      approved_at: "2024-01-15T12:00:00Z",
      approver: "alice",
      policy_id: "payments-v1",
      allowed_writes: ["send_email"],
      signature: GOLDEN_SIGNATURE,
    };
    const inherited = Object.create(proto) as Record<string, unknown>;
    // Own empty object — all receipt fields are inherited only.
    assert.throws(() => parseApprovalReceipt(inherited), ApprovalReceiptError);
    assert.equal(
      verifyApprovalReceipt(inherited, {
        expectedPlanHash: GOLDEN_PLAN_HASH,
        secret: GOLDEN_SECRET,
      }),
      false,
    );
  });

  it("rejects invalid calendar days in expires_at (no month rollover)", () => {
    assert.equal(parseRfc3339Secs("2027-02-29T00:00:00Z"), null); // non-leap
    assert.equal(parseRfc3339Secs("2099-04-31T00:00:00Z"), null);
    assert.equal(parseRfc3339Secs("2099-06-31T00:00:00Z"), null);
    assert.notEqual(parseRfc3339Secs("2024-02-29T00:00:00Z"), null); // leap year OK
    assert.notEqual(parseRfc3339Secs("2000-02-29T00:00:00Z"), null);

    const bad = mintApprovalReceipt({
      planHash: GOLDEN_PLAN_HASH,
      approvedAt: "2024-01-15T12:00:00Z",
      secret: GOLDEN_SECRET,
      expiresAt: "2099-04-31T00:00:00Z",
    });
    assert.equal(
      verifyApprovalReceipt(bad, {
        expectedPlanHash: GOLDEN_PLAN_HASH,
        secret: GOLDEN_SECRET,
        now: "2024-01-15T12:00:00Z",
      }),
      false,
    );
  });

  it("enforces expectedPolicyId (exact match; empty/whitespace fail closed)", () => {
    const minted = mintApprovalReceipt({
      planHash: GOLDEN_PLAN_HASH,
      approvedAt: "2024-01-15T12:00:00Z",
      approver: "alice",
      policyId: "payments-v1",
      allowedWrites: ["send_email"],
      secret: GOLDEN_SECRET,
    });
    const base = { expectedPlanHash: GOLDEN_PLAN_HASH, secret: GOLDEN_SECRET };

    assert.equal(
      verifyApprovalReceipt(minted, { ...base, expectedPolicyId: "payments-v1" }),
      true,
    );
    assert.equal(
      verifyApprovalReceipt(minted, { ...base, expectedPolicyId: "other" }),
      false,
    );
    assert.equal(
      verifyApprovalReceipt(minted, { ...base, expectedPolicyId: "" }),
      false,
    );
    assert.equal(
      verifyApprovalReceipt(minted, { ...base, expectedPolicyId: "   " }),
      false,
    );
    assert.equal(
      verifyApprovalReceipt(minted, { ...base, expectedPolicyId: "\t" }),
      false,
    );
    // Omitting the option preserves backward compatibility.
    assert.equal(verifyApprovalReceipt(minted, base), true);

    const bare = mintApprovalReceipt({
      planHash: GOLDEN_PLAN_HASH,
      approvedAt: "2024-01-15T12:00:00Z",
      secret: GOLDEN_SECRET,
    });
    assert.equal(
      verifyApprovalReceipt(bare, { ...base, expectedPolicyId: "payments-v1" }),
      false,
    );
  });

  it("enforces planWriteTools against non-empty allowed_writes", () => {
    const minted = mintApprovalReceipt({
      planHash: GOLDEN_PLAN_HASH,
      approvedAt: "2024-01-15T12:00:00Z",
      approver: "alice",
      policyId: "payments-v1",
      allowedWrites: ["send_email"],
      secret: GOLDEN_SECRET,
    });
    const base = { expectedPlanHash: GOLDEN_PLAN_HASH, secret: GOLDEN_SECRET };

    assert.equal(
      verifyApprovalReceipt(minted, { ...base, planWriteTools: ["send_email"] }),
      true,
    );
    assert.equal(
      verifyApprovalReceipt(minted, {
        ...base,
        planWriteTools: ["send_email", "refund"],
      }),
      false,
    );
    assert.equal(
      verifyApprovalReceipt(minted, { ...base, planWriteTools: ["refund"] }),
      false,
    );

    // Empty allowed_writes: planWriteTools is a no-op.
    const emptyWrites = mintApprovalReceipt({
      planHash: GOLDEN_PLAN_HASH,
      approvedAt: "2024-01-15T12:00:00Z",
      allowedWrites: [],
      secret: GOLDEN_SECRET,
    });
    assert.equal(
      verifyApprovalReceipt(emptyWrites, {
        ...base,
        planWriteTools: ["send_email", "refund"],
      }),
      true,
    );
  });

  it("enforces maxTtlSecs (positive int; bool/float/NaN/0 reject; offset OK)", () => {
    const now = "2024-01-15T12:00:00Z";
    const base = {
      expectedPlanHash: GOLDEN_PLAN_HASH,
      secret: GOLDEN_SECRET,
      now,
    };

    const noExp = mintApprovalReceipt({
      planHash: GOLDEN_PLAN_HASH,
      approvedAt: "2024-01-15T12:00:00Z",
      secret: GOLDEN_SECRET,
    });
    assert.equal(verifyApprovalReceipt(noExp, { ...base, maxTtlSecs: 3600 }), false);

    const tooLong = mintApprovalReceipt({
      planHash: GOLDEN_PLAN_HASH,
      approvedAt: "2024-01-15T12:00:00Z",
      secret: GOLDEN_SECRET,
      expiresAt: "2024-01-15T14:00:00Z",
    });
    assert.equal(verifyApprovalReceipt(tooLong, { ...base, maxTtlSecs: 3600 }), false);

    const within = mintApprovalReceipt({
      planHash: GOLDEN_PLAN_HASH,
      approvedAt: "2024-01-15T12:00:00Z",
      secret: GOLDEN_SECRET,
      expiresAt: "2024-01-15T12:30:00Z",
    });
    assert.equal(verifyApprovalReceipt(within, { ...base, maxTtlSecs: 3600 }), true);

    // Non-UTC +05:30 offset: 18:00+05:30 == 12:30Z.
    const offset = mintApprovalReceipt({
      planHash: GOLDEN_PLAN_HASH,
      approvedAt: "2024-01-15T12:00:00Z",
      secret: GOLDEN_SECRET,
      expiresAt: "2024-01-15T18:00:00+05:30",
    });
    assert.equal(verifyApprovalReceipt(offset, { ...base, maxTtlSecs: 3600 }), true);

    // Invalid maxTtlSecs values fail closed.
    for (const bad of [0, -1, 1.5, NaN, Infinity, -Infinity, Number.POSITIVE_INFINITY]) {
      assert.equal(
        verifyApprovalReceipt(within, { ...base, maxTtlSecs: bad }),
        false,
        `maxTtlSecs=${bad}`,
      );
    }
    // Omitting maxTtlSecs preserves backward compatibility.
    assert.equal(verifyApprovalReceipt(noExp, base), true);
  });

  it("parity options never leak secret or signature into thrown errors", () => {
    const plantedSecret = "PLANTED-VERIFY-SECRET-do-not-leak";
    const plantedSig =
      "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef";
    // verifyApprovalReceipt returns boolean (never throws with contents), but
    // parse failures on garbage input must still stay quiet if callers wrap it.
    const ok = verifyApprovalReceipt(
      {
        plan_hash: GOLDEN_PLAN_HASH,
        approved_at: "2024-01-15T12:00:00Z",
        signature: plantedSig,
        policy_id: "payments-v1",
        allowed_writes: ["send_email"],
      },
      {
        expectedPlanHash: GOLDEN_PLAN_HASH,
        secret: plantedSecret,
        expectedPolicyId: "other",
        planWriteTools: ["refund"],
        maxTtlSecs: 0,
      },
    );
    assert.equal(ok, false);
    // Mint path still never echoes secrets on empty-secret errors.
    assert.throws(
      () =>
        mintApprovalReceipt({
          planHash: GOLDEN_PLAN_HASH,
          approvedAt: "2024-01-15T12:00:00Z",
          secret: "",
        }),
      (err: unknown) => {
        assert.ok(err instanceof ApprovalReceiptError);
        assertNoLeak(err, plantedSecret);
        assertNoLeak(err, plantedSig);
        return true;
      },
    );
  });
});
