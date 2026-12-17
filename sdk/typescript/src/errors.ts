/**
 * Structured error hierarchy for the Weave TypeScript SDK.
 *
 * Error messages never include bearer tokens or Authorization header values.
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
    super(redactSecrets(message, options.secrets), options.cause !== undefined ? { cause: options.cause } : undefined);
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
    this.rpcData = options.rpcData;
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
