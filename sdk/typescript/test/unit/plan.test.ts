import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  PlanParseError,
  parsePlanV1,
  planFromToolResult,
  planJsonFromToolText,
} from "../../src/plan.js";
import { SAMPLE_PLAN } from "../helpers/mock-fetch.js";

describe("parsePlanV1", () => {
  it("accepts a valid plan.v1 object", () => {
    const plan = parsePlanV1(SAMPLE_PLAN);
    assert.equal(plan.may_write, true);
    assert.equal(plan.calls.length, 1);
    assert.equal(plan.calls[0]?.tool, "close");
    assert.equal(plan.calls[0]?.effect, "reversible");
  });

  it("rejects missing required fields", () => {
    assert.throws(() => parsePlanV1({ calls: [] }), PlanParseError);
  });

  it("rejects unexpected properties", () => {
    assert.throws(
      () => parsePlanV1({ ...SAMPLE_PLAN, extra: true }),
      (err: unknown) => err instanceof PlanParseError && /unexpected property/.test(err.message),
    );
  });

  it("rejects invalid effect enums", () => {
    assert.throws(
      () => parsePlanV1({ ...SAMPLE_PLAN, max_effect: "explode" }),
      PlanParseError,
    );
  });
});

describe("planFromToolResult", () => {
  it("prefers structuredContent", () => {
    const plan = planFromToolResult({
      structuredContent: SAMPLE_PLAN,
      content: [{ type: "text", text: "ignored\n{}" }],
    });
    assert.equal(plan.calls[0]?.tool, "close");
  });

  it("falls back to the last JSON line in text content", () => {
    const text = `plan: 2 calls\n${JSON.stringify(SAMPLE_PLAN)}`;
    const plan = planFromToolResult({
      content: [{ type: "text", text }],
    });
    assert.equal(plan.min_calls, 2);
  });
});

describe("planJsonFromToolText", () => {
  it("parses the trailing JSON line", () => {
    const raw = planJsonFromToolText(`summary\n${JSON.stringify(SAMPLE_PLAN)}`);
    assert.deepEqual(raw, SAMPLE_PLAN);
  });

  it("errors when no JSON line is present", () => {
    assert.throws(() => planJsonFromToolText("no plan here"), PlanParseError);
  });
});
