/**
 * Pre-execution plan gate helpers.
 *
 * Mirror Weave's core value prop: inspect a `PlanV1` and reject disallowed
 * effects / tools / fan-out *before* calling `run()`.
 */

import { WeavePlanGateError } from "./errors.js";
import type { Effect, PlanV1 } from "./plan.js";

export interface PlanGateOptions {
  /** Reject the plan if any call (or max_effect) uses one of these effects. */
  denyEffects?: readonly Effect[];
  /** Reject if any planned call uses one of these tool names. */
  denyTools?: readonly string[];
  /** If set, every planned tool must be in this allow-list. */
  allowTools?: readonly string[];
  /**
   * Reject when the plan's upper call bound exceeds this.
   * Fail-closed: `plan.max_calls === null` (unbounded) is always a violation.
   */
  maxCalls?: number;
  /**
   * Reject when any single call's upper bound (`max_count`) exceeds this.
   * Fail-closed: `call.max_count === null` (unbounded fan-out) is always a violation.
   */
  maxFanOut?: number;
  /** Reject when the plan may perform writes (`may_write === true`). */
  forbidWrites?: boolean;
  /** Reject when the plan is read-only (`may_write === false`). */
  requireWrites?: boolean;
  /** Custom predicates; return a reason string to reject, or null/undefined to allow. */
  custom?: readonly ((plan: PlanV1) => string | null | undefined)[];
}

export interface PlanGateResult {
  allowed: boolean;
  reasons: string[];
}

/** Evaluate a plan against a policy without throwing. */
export function evaluatePlan(plan: PlanV1, options: PlanGateOptions = {}): PlanGateResult {
  const reasons: string[] = [];

  if (options.denyEffects && options.denyEffects.length > 0) {
    const denied = new Set(options.denyEffects);
    if (denied.has(plan.max_effect)) {
      reasons.push(`max_effect \`${plan.max_effect}\` is denied`);
    }
    for (const call of plan.calls) {
      if (denied.has(call.effect)) {
        reasons.push(`call #${call.id} tool \`${call.tool}\` has denied effect \`${call.effect}\``);
      }
    }
  }

  if (options.denyTools && options.denyTools.length > 0) {
    const denied = new Set(options.denyTools);
    for (const call of plan.calls) {
      if (denied.has(call.tool)) {
        reasons.push(`tool \`${call.tool}\` is denied`);
      }
    }
  }

  if (options.allowTools) {
    const allowed = new Set(options.allowTools);
    for (const call of plan.calls) {
      if (!allowed.has(call.tool)) {
        reasons.push(`tool \`${call.tool}\` is not in the allow-list`);
      }
    }
  }

  if (options.maxCalls !== undefined) {
    if (plan.max_calls === null) {
      reasons.push("plan call count is unbounded");
    } else if (plan.max_calls > options.maxCalls) {
      reasons.push(`plan may perform up to ${plan.max_calls} calls (limit ${options.maxCalls})`);
    } else if (plan.min_calls > options.maxCalls) {
      reasons.push(`plan requires at least ${plan.min_calls} calls (limit ${options.maxCalls})`);
    }
  }

  if (options.maxFanOut !== undefined) {
    for (const call of plan.calls) {
      if (call.max_count === null) {
        reasons.push(`tool \`${call.tool}\` fan-out is unbounded`);
      } else if (call.max_count > options.maxFanOut) {
        reasons.push(
          `call #${call.id} tool \`${call.tool}\` fan-out ${call.max_count} exceeds limit ${options.maxFanOut}`,
        );
      }
    }
  }

  if (options.forbidWrites === true && plan.may_write) {
    reasons.push("plan may_write is true (writes forbidden)");
  }

  if (options.requireWrites === true && !plan.may_write) {
    reasons.push("plan may_write is false (writes required)");
  }

  if (options.custom) {
    for (const check of options.custom) {
      const reason = check(plan);
      if (reason) reasons.push(reason);
    }
  }

  return { allowed: reasons.length === 0, reasons };
}

/** Throw {@link WeavePlanGateError} when the plan violates the policy. */
export function assertPlanAllowed(plan: PlanV1, options: PlanGateOptions = {}): void {
  const result = evaluatePlan(plan, options);
  if (!result.allowed) {
    throw new WeavePlanGateError(result.reasons);
  }
}

/** Convenience: reject any plan whose strongest effect is irreversible. */
export function denyIrreversible(): PlanGateOptions {
  return { denyEffects: ["irreversible"] };
}
