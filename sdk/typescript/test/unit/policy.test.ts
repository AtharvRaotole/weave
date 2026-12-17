import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { WeavePlanGateError } from "../../src/errors.js";
import { parsePlanV1 } from "../../src/plan.js";
import { assertPlanAllowed, denyIrreversible, evaluatePlan } from "../../src/policy.js";
import { SAMPLE_PLAN } from "../helpers/mock-fetch.js";

describe("evaluatePlan / assertPlanAllowed", () => {
  const plan = parsePlanV1(SAMPLE_PLAN);

  it("allows a plan that passes the policy", () => {
    const result = evaluatePlan(plan, {
      denyEffects: ["irreversible"],
      maxCalls: 10,
      maxFanOut: 5,
    });
    assert.equal(result.allowed, true);
    assert.deepEqual(result.reasons, []);
  });

  it("rejects irreversible effects via denyIrreversible()", () => {
    const irreversible = parsePlanV1({
      ...SAMPLE_PLAN,
      max_effect: "irreversible",
      calls: [{ ...SAMPLE_PLAN.calls[0], effect: "irreversible" }],
    });
    const result = evaluatePlan(irreversible, denyIrreversible());
    assert.equal(result.allowed, false);
    assert.ok(result.reasons.some((r) => r.includes("irreversible")));
  });

  it("rejects denied tools", () => {
    const result = evaluatePlan(plan, { denyTools: ["close"] });
    assert.equal(result.allowed, false);
    assert.ok(result.reasons.some((r) => r.includes("`close`")));
  });

  it("enforces allow-lists", () => {
    const result = evaluatePlan(plan, { allowTools: ["open"] });
    assert.equal(result.allowed, false);
  });

  it("enforces maxCalls and maxFanOut", () => {
    assert.equal(evaluatePlan(plan, { maxCalls: 1 }).allowed, false);
    assert.equal(evaluatePlan(plan, { maxFanOut: 1 }).allowed, false);
  });

  it("fail-closed: rejects unbounded max_calls when maxCalls is set", () => {
    const unbounded = parsePlanV1({
      ...SAMPLE_PLAN,
      min_calls: 1,
      max_calls: null,
      calls: [
        {
          ...SAMPLE_PLAN.calls[0],
          tool: "get",
          effect: "read",
          min_count: 1,
          max_count: 1,
          writes: null,
        },
        {
          ...SAMPLE_PLAN.calls[0],
          id: 1,
          tool: "charge",
          effect: "irreversible",
          min_count: 0,
          max_count: null,
        },
      ],
      max_effect: "irreversible",
    });
    const byCalls = evaluatePlan(unbounded, { maxCalls: 3 });
    assert.equal(byCalls.allowed, false);
    assert.ok(
      byCalls.reasons.some((r) => r === "plan call count is unbounded"),
      `expected unbounded call-count reason, got ${JSON.stringify(byCalls.reasons)}`,
    );
  });

  it("fail-closed: rejects unbounded max_count when maxFanOut is set", () => {
    const unbounded = parsePlanV1({
      ...SAMPLE_PLAN,
      min_calls: 1,
      max_calls: null,
      calls: [
        {
          ...SAMPLE_PLAN.calls[0],
          tool: "get",
          effect: "read",
          min_count: 1,
          max_count: 1,
          writes: null,
        },
        {
          ...SAMPLE_PLAN.calls[0],
          id: 1,
          tool: "charge",
          effect: "irreversible",
          min_count: 0,
          max_count: null,
        },
      ],
      max_effect: "irreversible",
    });
    // Even with a high maxCalls omitted, fan-out must fail closed on null.
    const byFanOut = evaluatePlan(unbounded, { maxFanOut: 2 });
    assert.equal(byFanOut.allowed, false);
    assert.ok(
      byFanOut.reasons.some((r) => r === "tool `charge` fan-out is unbounded"),
      `expected unbounded fan-out reason, got ${JSON.stringify(byFanOut.reasons)}`,
    );
    // The adversarial case: BOTH limits set, BOTH must reject (not allow).
    const both = evaluatePlan(unbounded, { maxCalls: 3, maxFanOut: 2 });
    assert.equal(both.allowed, false);
    assert.ok(both.reasons.some((r) => r.includes("unbounded")));
  });

  it("enforces forbidWrites", () => {
    const result = evaluatePlan(plan, { forbidWrites: true });
    assert.equal(result.allowed, false);
  });

  it("assertPlanAllowed throws WeavePlanGateError", () => {
    assert.throws(
      () => assertPlanAllowed(plan, { denyTools: ["close"] }),
      WeavePlanGateError,
    );
  });

  it("supports custom predicates", () => {
    const result = evaluatePlan(plan, {
      custom: [(p) => (p.stages && p.stages > 0 ? "too many stages" : null)],
    });
    assert.equal(result.allowed, false);
    assert.deepEqual(result.reasons, ["too many stages"]);
  });
});
