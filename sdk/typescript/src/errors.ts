/**
 * Structured error hierarchy for the Weave TypeScript SDK.
 *
 * Error messages, stacks, `rpcData`, and `cause` chains never include bearer
 * tokens or Authorization header values.
 */

/** Strip secrets that must never appear in thrown messages or logs. */
export function redactSecrets(text: string, secrets: readonly string[] = []): string {
  let out = text;
  for (const secret of secrets) {
    if (!secret) continue;
    out = out.split(secret).join("[REDACTED]");
  }
  // Generic Authorization header redaction even when the token itself was not passed in.
  out = out.replace(/Authorization\s*:\s*Bearer\s+\S+/gi, "Authorization: Bearer [REDACTED]");
  out = out.replace(/Bearer\s+[A-Za-z0-9._~\-+/=]+/g, "Bearer [REDACTED]");
  return out;
}

/**
 * Recursively redact secrets from JSON-like values (strings, arrays, plain
 * objects). Cycle-safe via a `WeakSet`.
 */
export function redactValue(value: unknown, secrets: readonly string[] = [], seen = new WeakSet<object>()): unknown {
  if (typeof value === "string") {
    return redactSecrets(value, secrets);
  }
  if (value === null || typeof value !== "object") {
    return value;
  }
  if (seen.has(value)) {
    return "[Circular]";
  }
  seen.add(value);

  if (Array.isArray(value)) {
    return value.map((item) => redactValue(item, secrets, seen));
  }

  // Prefer plain-data redaction; Error instances belong in sanitizeCause.
  if (value instanceof Error) {
    return sanitizeCause(value, secrets, seen);
  }

  const out: Record<string, unknown> = {};
  for (const [key, child] of Object.entries(value as Record<string, unknown>)) {
    out[redactSecrets(key, secrets)] = redactValue(child, secrets, seen);
  }
  return out;
}

/**
 * Build a sanitized `Error` (or redacted primitive) for `ErrorOptions.cause`
 * so tokens never survive in `err.cause`, nested causes, stacks, or inspect output.
 */
export function sanitizeCause(
  cause: unknown,
  secrets: readonly string[] = [],
  seen = new WeakSet<object>(),
): unknown {
  if (cause === undefined) {
    return undefined;
  }
  if (typeof cause === "string") {
    return redactSecrets(cause, secrets);
  }
  if (cause === null || typeof cause !== "object") {
    return cause;
  }
  if (seen.has(cause)) {
    return undefined;
  }
  seen.add(cause);

  if (cause instanceof Error) {
    const sanitized = new Error(redactSecrets(cause.message, secrets));
    sanitized.name = redactSecrets(cause.name, secrets);
    if (typeof cause.stack === "string") {
      sanitized.stack = redactSecrets(cause.stack, secrets);
    }
    const nested = (cause as Error & { cause?: unknown }).cause;
    if (nested !== undefined) {
      (sanitized as Error & { cause?: unknown }).cause = sanitizeCause(nested, secrets, seen);
    }
    return sanitized;
  }

  return redactValue(cause, secrets, seen);
}

export type WeaveErrorCode =
  | "WEAVE_ERROR"
  | "WEAVE_HTTP_ERROR"
  | "WEAVE_AUTH_ERROR"
  | "WEAVE_TIMEOUT_ERROR"
  | "WEAVE_PROTOCOL_ERROR"
  | "WEAVE_TOOL_ERROR"
  | "WEAVE_PLAN_GATE_ERROR"
  | "WEAVE_SESSION_ERROR";

export interface WeaveErrorOptions {
  cause?: unknown;
  /** Secrets to redact from the message (e.g. bearer token). */
  secrets?: readonly string[];
}

export class WeaveError extends Error {
  readonly code: WeaveErrorCode;

  constructor(message: string, code: WeaveErrorCode = "WEAVE_ERROR", options: WeaveErrorOptions = {}) {
    const secrets = options.secrets ?? [];
    const init: ErrorOptions = {};
    if (options.cause !== undefined) {
      init.cause = sanitizeCause(options.cause, secrets);
    }
    super(redactSecrets(message, secrets), Object.keys(init).length > 0 ? init : undefined);
    this.name = "WeaveError";
    this.code = code;
  }
}

export class WeaveHttpError extends WeaveError {
  readonly status: number;
  readonly body: string;
  /** True when the server reported an unknown/expired Mcp-Session-Id. */
  readonly sessionExpired: boolean;

  constructor(
    status: number,
    body: string,
    message?: string,
    options: WeaveErrorOptions & { sessionExpired?: boolean; code?: WeaveErrorCode } = {},
  ) {
    const secrets = options.secrets ?? [];
    const safeBody = redactSecrets(body, secrets);
    const detail = message ?? `HTTP ${status}`;
    super(
      `${detail}${safeBody ? `: ${truncate(safeBody, 500)}` : ""}`,
      options.code ?? "WEAVE_HTTP_ERROR",
      options,
    );
    this.name = "WeaveHttpError";
    this.status = status;
    this.body = safeBody;
    this.sessionExpired = options.sessionExpired === true || isSessionExpired(status, body);
  }
}

export class WeaveAuthError extends WeaveHttpError {
  constructor(status: number, body: string, options: WeaveErrorOptions = {}) {
    super(status, body, `Authentication failed (HTTP ${status})`, {
      ...options,
      code: "WEAVE_AUTH_ERROR",
    });
    this.name = "WeaveAuthError";
  }
}

export class WeaveTimeoutError extends WeaveError {
  readonly timeoutMs: number;

  constructor(timeoutMs: number, options: WeaveErrorOptions = {}) {
    super(`Request timed out after ${timeoutMs}ms`, "WEAVE_TIMEOUT_ERROR", options);
    this.name = "WeaveTimeoutError";
    this.timeoutMs = timeoutMs;
  }
}

export class WeaveProtocolError extends WeaveError {
  readonly rpcCode?: number | undefined;
  readonly rpcData?: unknown;

  constructor(
    message: string,
    options: WeaveErrorOptions & { rpcCode?: number; rpcData?: unknown } = {},
  ) {
    super(message, "WEAVE_PROTOCOL_ERROR", options);
    this.name = "WeaveProtocolError";
    this.rpcCode = options.rpcCode;
    this.rpcData =
      options.rpcData !== undefined ? redactValue(options.rpcData, options.secrets ?? []) : undefined;
  }
}

export class WeaveToolError extends WeaveError {
  readonly toolName: string;
  readonly content: string;
  readonly isError: true = true;

  constructor(toolName: string, content: string, options: WeaveErrorOptions = {}) {
    const secrets = options.secrets ?? [];
    const safe = redactSecrets(content, secrets);
    super(`Tool \`${toolName}\` returned an error: ${truncate(safe, 800)}`, "WEAVE_TOOL_ERROR", options);
    this.name = "WeaveToolError";
    this.toolName = toolName;
    this.content = safe;
  }
}

export class WeavePlanGateError extends WeaveError {
  readonly reasons: readonly string[];

  constructor(reasons: readonly string[], options: WeaveErrorOptions = {}) {
    super(`Plan rejected by pre-execution gate: ${reasons.join("; ")}`, "WEAVE_PLAN_GATE_ERROR", options);
    this.name = "WeavePlanGateError";
    this.reasons = reasons;
  }
}

export class WeaveSessionError extends WeaveError {
  constructor(message: string, options: WeaveErrorOptions = {}) {
    super(message, "WEAVE_SESSION_ERROR", options);
    this.name = "WeaveSessionError";
  }
}

function truncate(text: string, max: number): string {
  if (text.length <= max) return text;
  return `${text.slice(0, max)}…`;
}

function isSessionExpired(status: number, body: string): boolean {
  if (status !== 404) return false;
  const lower = body.toLowerCase();
  return lower.includes("mcp-session-id") || lower.includes("expired") || lower.includes("unknown");
}
