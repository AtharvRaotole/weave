/**
 * Typed plan.v1 bindings derived from `crates/weave-mcp/schemas/plan.v1.json`.
 *
 * Runtime parsing validates the structural subset of JSON Schema used by that
 * document (type, properties, required, additionalProperties, items, enum,
 * const, oneOf, anyOf, $ref into #/$defs/..., minimum).
 */

export type Effect = "pure" | "read" | "reversible" | "irreversible";

export type ArgSource =
  | { kind: "literal"; values: string[] }
  | { kind: "tools"; calls: number[] }
  | { kind: "computed" };

export interface PlannedArg {
  name: string | null;
  position: number | null;
  source: ArgSource;
}

export type PlannedFootprint =
  | { kind: "all" }
  | { kind: "names"; names: string[] }
  | { kind: "templates"; templates: string[] };

export interface PlannedCall {
  id: number;
  line: number;
  col: number;
  tool: string;
  effect: Effect;
  min_count: number;
  max_count: number | null;
  args: PlannedArg[];
  data_from: number[];
  control_from: number[];
  reads: PlannedFootprint;
  writes: PlannedFootprint | null;
  stage: number | null;
  runtime_target?: boolean;
  compensate?: string | null;
}

/** The versioned plan object returned by `weave_plan` (`structuredContent`). */
export interface PlanV1 {
  calls: PlannedCall[];
  min_calls: number;
  max_calls: number | null;
  stages: number | null;
  max_effect: Effect;
  may_write: boolean;
  runtime_write_targets?: boolean;
  uncompensated_writes?: string[];
}

const EFFECTS: ReadonlySet<string> = new Set(["pure", "read", "reversible", "irreversible"]);

export class PlanParseError extends Error {
  readonly path: string;

  constructor(path: string, message: string) {
    super(`${path}: ${message}`);
    this.name = "PlanParseError";
    this.path = path;
  }
}

/**
 * Parse and structurally validate an unknown value as `PlanV1`.
 * Throws {@link PlanParseError} on mismatch.
 */
export function parsePlanV1(value: unknown): PlanV1 {
  assertObject(value, "$");
  requireKeys(value, ["calls", "min_calls", "max_calls", "stages", "max_effect", "may_write"], "$");
  forbidExtra(value, ["calls", "min_calls", "max_calls", "stages", "max_effect", "may_write", "runtime_write_targets", "uncompensated_writes"], "$");

  const callsRaw = value["calls"];
  if (!Array.isArray(callsRaw)) throw new PlanParseError("$.calls", "expected array");
  const calls = callsRaw.map((item, i) => parsePlannedCall(item, `$.calls[${i}]`));

  const plan: PlanV1 = {
    calls,
    min_calls: assertNonNegInt(value["min_calls"], "$.min_calls"),
    max_calls: assertNullOrNonNegInt(value["max_calls"], "$.max_calls"),
    stages: assertNullOrNonNegInt(value["stages"], "$.stages"),
    max_effect: assertEffect(value["max_effect"], "$.max_effect"),
    may_write: assertBoolean(value["may_write"], "$.may_write"),
  };
  if (typeof value["runtime_write_targets"] === "boolean") {
    plan.runtime_write_targets = value["runtime_write_targets"];
  }
  if (Array.isArray(value["uncompensated_writes"]) && value["uncompensated_writes"].every((item) => typeof item === "string")) {
    plan.uncompensated_writes = value["uncompensated_writes"] as string[];
  }
  return plan;
}

/**
 * Extract a plan from an MCP tool result: prefer `structuredContent`, else
 * parse the last JSON object line from text content (matching the Rust helper
 * `plan_json_from_tool_text`).
 */
export function planFromToolResult(result: {
  structuredContent?: unknown;
  content?: readonly { type?: string; text?: string }[];
}): PlanV1 {
  if (result.structuredContent !== undefined && result.structuredContent !== null) {
    return parsePlanV1(result.structuredContent);
  }
  const text = (result.content ?? [])
    .filter((c) => c.type === "text" && typeof c.text === "string")
    .map((c) => c.text ?? "")
    .join("\n");
  return parsePlanV1(planJsonFromToolText(text));
}

/** Pull the plan JSON object out of weave_plan tool text (summary + JSON line). */
export function planJsonFromToolText(text: string): unknown {
  const lines = text.split(/\r?\n/);
  for (let i = lines.length - 1; i >= 0; i--) {
    const line = lines[i] ?? "";
    if (line.trimStart().startsWith("{")) {
      try {
        return JSON.parse(line) as unknown;
      } catch (err) {
        throw new PlanParseError("$", `plan JSON line: ${err instanceof Error ? err.message : String(err)}`);
      }
    }
  }
  throw new PlanParseError("$", "weave_plan text has no JSON plan line");
}

function parsePlannedCall(value: unknown, path: string): PlannedCall {
  assertObject(value, path);
  const required = [
    "id",
    "line",
    "col",
    "tool",
    "effect",
    "min_count",
    "max_count",
    "args",
    "data_from",
    "control_from",
    "reads",
    "writes",
    "stage",
  ] as const;
  requireKeys(value, required, path);
  forbidExtra(value, [...required, "runtime_target", "compensate"], path);

  const argsRaw = value["args"];
  if (!Array.isArray(argsRaw)) throw new PlanParseError(`${path}.args`, "expected array");

  const call: PlannedCall = {
    id: assertNonNegInt(value["id"], `${path}.id`),
    line: assertNonNegInt(value["line"], `${path}.line`),
    col: assertNonNegInt(value["col"], `${path}.col`),
    tool: assertString(value["tool"], `${path}.tool`),
    effect: assertEffect(value["effect"], `${path}.effect`),
    min_count: assertNonNegInt(value["min_count"], `${path}.min_count`),
    max_count: assertNullOrNonNegInt(value["max_count"], `${path}.max_count`),
    args: argsRaw.map((item, i) => parsePlannedArg(item, `${path}.args[${i}]`)),
    data_from: assertIntArray(value["data_from"], `${path}.data_from`),
    control_from: assertIntArray(value["control_from"], `${path}.control_from`),
    reads: parseFootprint(value["reads"], `${path}.reads`),
    writes: value["writes"] === null ? null : parseFootprint(value["writes"], `${path}.writes`),
    stage: assertNullOrNonNegInt(value["stage"], `${path}.stage`),
  };
  if (typeof value["runtime_target"] === "boolean") {
    call.runtime_target = value["runtime_target"];
  }
  if (typeof value["compensate"] === "string" || value["compensate"] === null) {
    call.compensate = value["compensate"] as string | null;
  }
  return call;
}

function parsePlannedArg(value: unknown, path: string): PlannedArg {
  assertObject(value, path);
  requireKeys(value, ["name", "position", "source"], path);
  forbidExtra(value, ["name", "position", "source"], path);
  const name = value["name"];
  if (name !== null && typeof name !== "string") {
    throw new PlanParseError(`${path}.name`, "expected string or null");
  }
  return {
    name,
    position: assertNullOrNonNegInt(value["position"], `${path}.position`),
    source: parseArgSource(value["source"], `${path}.source`),
  };
}

function parseArgSource(value: unknown, path: string): ArgSource {
  assertObject(value, path);
  const kind = value["kind"];
  if (kind === "literal") {
    forbidExtra(value, ["kind", "values"], path);
    const values = value["values"];
    if (!Array.isArray(values) || !values.every((v) => typeof v === "string")) {
      throw new PlanParseError(`${path}.values`, "expected string[]");
    }
    return { kind: "literal", values };
  }
  if (kind === "tools") {
    forbidExtra(value, ["kind", "calls"], path);
    return { kind: "tools", calls: assertIntArray(value["calls"], `${path}.calls`) };
  }
  if (kind === "computed") {
    forbidExtra(value, ["kind"], path);
    return { kind: "computed" };
  }
  throw new PlanParseError(`${path}.kind`, `unknown arg source kind ${String(kind)}`);
}

function parseFootprint(value: unknown, path: string): PlannedFootprint {
  assertObject(value, path);
  const kind = value["kind"];
  if (kind === "all") {
    forbidExtra(value, ["kind"], path);
    return { kind: "all" };
  }
  if (kind === "names") {
    forbidExtra(value, ["kind", "names"], path);
    const names = value["names"];
    if (!Array.isArray(names) || !names.every((v) => typeof v === "string")) {
      throw new PlanParseError(`${path}.names`, "expected string[]");
    }
    return { kind: "names", names };
  }
  if (kind === "templates") {
    forbidExtra(value, ["kind", "templates"], path);
    const templates = value["templates"];
    if (!Array.isArray(templates) || !templates.every((v) => typeof v === "string")) {
      throw new PlanParseError(`${path}.templates`, "expected string[]");
    }
    return { kind: "templates", templates };
  }
  throw new PlanParseError(`${path}.kind`, `unknown footprint kind ${String(kind)}`);
}

function assertObject(value: unknown, path: string): asserts value is Record<string, unknown> {
  if (value === null || typeof value !== "object" || Array.isArray(value)) {
    throw new PlanParseError(path, "expected object");
  }
}

function requireKeys(obj: Record<string, unknown>, keys: readonly string[], path: string): void {
  for (const key of keys) {
    if (!(key in obj)) throw new PlanParseError(path, `missing required property \`${key}\``);
  }
}

function forbidExtra(obj: Record<string, unknown>, allowed: readonly string[], path: string): void {
  const set = new Set(allowed);
  for (const key of Object.keys(obj)) {
    if (!set.has(key)) throw new PlanParseError(path, `unexpected property \`${key}\``);
  }
}

function assertEffect(value: unknown, path: string): Effect {
  if (typeof value !== "string" || !EFFECTS.has(value)) {
    throw new PlanParseError(path, `expected effect enum, got ${JSON.stringify(value)}`);
  }
  return value as Effect;
}

function assertString(value: unknown, path: string): string {
  if (typeof value !== "string") throw new PlanParseError(path, "expected string");
  return value;
}

function assertBoolean(value: unknown, path: string): boolean {
  if (typeof value !== "boolean") throw new PlanParseError(path, "expected boolean");
  return value;
}

function assertNonNegInt(value: unknown, path: string): number {
  if (typeof value !== "number" || !Number.isInteger(value) || value < 0) {
    throw new PlanParseError(path, "expected non-negative integer");
  }
  return value;
}

function assertNullOrNonNegInt(value: unknown, path: string): number | null {
  if (value === null) return null;
  return assertNonNegInt(value, path);
}

function assertIntArray(value: unknown, path: string): number[] {
  if (!Array.isArray(value)) throw new PlanParseError(path, "expected array");
  return value.map((item, i) => assertNonNegInt(item, `${path}[${i}]`));
}
