/**
 * Schema-conformance: load the checked-in plan.v1.json and verify that a real
 * `weave_plan` result (mocked structuredContent shaped like Engine::plan) plus
 * the SDK parser stay aligned with the schema document.
 *
 * The live integration test additionally validates against a real weave-mcp
 * binary; this file catches drift without requiring a Rust build.
 */

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { describe, it } from "node:test";
import { fileURLToPath } from "node:url";
import { parsePlanV1, type PlanV1 } from "../src/plan.js";
import { SAMPLE_PLAN } from "./helpers/mock-fetch.js";

const HERE = dirname(fileURLToPath(import.meta.url));
const SCHEMA_PATH = resolve(HERE, "../../../crates/weave-mcp/schemas/plan.v1.json");

interface JsonSchema {
  $id?: string;
  title?: string;
  required?: string[];
  properties?: Record<string, unknown>;
  $defs?: Record<string, unknown>;
  additionalProperties?: boolean;
}

describe("plan.v1 schema conformance", () => {
  const schema = JSON.parse(readFileSync(SCHEMA_PATH, "utf8")) as JsonSchema;

  it("loads the checked-in schema document", () => {
    assert.equal(schema.$id, "weave://schemas/plan.v1.json");
    assert.equal(schema.title, "Weave plan v1");
    assert.ok(schema.$defs && "plannedCall" in schema.$defs);
    assert.deepEqual(schema.required, [
      "calls",
      "min_calls",
      "max_calls",
      "stages",
      "max_effect",
      "may_write",
    ]);
    assert.equal(schema.additionalProperties, false);
  });

  it("SDK PlanV1 required keys match the schema required array", () => {
    const plan: PlanV1 = parsePlanV1(SAMPLE_PLAN);
    for (const key of schema.required ?? []) {
      assert.ok(key in plan, `PlanV1 missing schema-required key ${key}`);
    }
  });

  it("schema effect enum matches SDK Effect", () => {
    const maxEffect = schema.properties?.["max_effect"] as { enum?: string[] } | undefined;
    assert.deepEqual(maxEffect?.enum, ["pure", "read", "reversible", "irreversible"]);
  });

  it("plannedCall required fields are present on parsed calls", () => {
    const plannedCall = schema.$defs?.["plannedCall"] as { required?: string[] };
    const required = plannedCall.required ?? [];
    const call = parsePlanV1(SAMPLE_PLAN).calls[0];
    assert.ok(call);
    for (const key of required) {
      assert.ok(key in call, `PlannedCall missing ${key}`);
    }
  });

  it("rejects a plan that would fail additionalProperties: false", () => {
    assert.throws(() => parsePlanV1({ ...SAMPLE_PLAN, undocumented: 1 }));
  });
});
