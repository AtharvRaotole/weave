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
