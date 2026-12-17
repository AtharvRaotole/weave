import type { Effect } from "./plan.js";
import type { ApprovalReceipt } from "./receipt.js";

/** MCP protocol version negotiated with weave-mcp. */
export const MCP_PROTOCOL_VERSION = "2025-06-18" as const;

export type { ApprovalReceipt };

export interface ClientInfo {
  name: string;
  version: string;
}

export type FetchLike = (
  input: string | URL | Request,
  init?: RequestInit,
) => Promise<Response>;

export interface WeaveClientOptions {
  /** Full MCP endpoint URL, e.g. `http://127.0.0.1:8787/mcp`. */
  url: string;
  /** Optional bearer token (`Authorization: Bearer …`). Never echoed in errors. */
  token?: string;
  /** Per-request timeout in milliseconds (uses `AbortSignal.timeout`). Default 30_000. */
  timeoutMs?: number;
  /** Extra headers merged into every request (cannot override Content-Type / Authorization when token is set). */
  headers?: Record<string, string>;
  /** Custom fetch implementation for tests or non-standard runtimes. */
  fetch?: FetchLike;
  /** Client identity sent during `initialize`. */
  clientInfo?: ClientInfo;
  /**
   * When true (default), the first RPC lazily runs `initialize` +
   * `notifications/initialized`. Set false to require an explicit `initialize()`.
   */
  autoInitialize?: boolean;
  /**
   * When true (default), a 404 unknown/expired session triggers one
   * re-initialize + retry of the failed request.
   */
  autoRecoverSession?: boolean;
}

/** Scripted tool descriptor accepted by weave_check / weave_plan / weave_run. */
export interface ScriptedToolInput {
  name: string;
  effect?: Effect;
  arity?: number;
  behavior?: "echo" | "const";
  result?: Record<string, unknown>;
  delay_ms?: number;
  inputSchema?: Record<string, unknown>;
  reads?: unknown;
  writes?: unknown;
}

export interface WeaveScriptArgs {
  source: string;
  tools?: ScriptedToolInput[];
  debug?: boolean;
  /**
   * Optional HMAC approval receipt (wire field `approval_receipt`).
   * Required by servers whose policy lists `require_approval_for_effects`.
   * The receipt `signature` is scrubbed from thrown errors.
   */
  approvalReceipt?: ApprovalReceipt;
}

/**
 * Server / inline gate policy (`deny_unknown_fields` on the Rust side).
 * Mirrors `weave::governance::Policy` / MCP `--policy` JSON.
 */
export interface GatePolicy {
  /** When set, verified receipts must carry the same `policy_id`. */
  policy_id?: string;
  forbid_writes?: boolean;
  deny_effects?: Effect[];
  deny_tools?: string[];
  allow_tools?: string[];
  max_calls?: number;
  max_fan_out?: number;
  max_stages?: number;
  require_approval_for_effects?: Effect[];
}

/** Arguments for MCP `weave_gate` (server and/or inline policy). */
export interface WeaveGateArgs {
  /** Weave script source (`script` field on the wire). */
  script: string;
  /** Optional inline policy object; cannot weaken a server `--policy`. */
  policy?: GatePolicy | Record<string, unknown>;
  tools?: ScriptedToolInput[];
  /**
   * Optional HMAC approval receipt (wire field `approval_receipt`).
   * The receipt `signature` is scrubbed from thrown errors.
   */
  approvalReceipt?: ApprovalReceipt;
}

/** Structured result from MCP `weave_gate` / denied `weave_run`. */
export interface WeaveGateResult {
  allowed: boolean;
  plan_hash: string;
  violations: string[];
  plan: unknown;
  /** Approver from a verified receipt (never the HMAC signature). */
  approved_by?: string;
}

/** @deprecated Prefer {@link GatePolicy}. */
export type Policy = GatePolicy;

export interface WeaveReplayArgs {
  source: string;
  trace: Record<string, unknown> | string;
  debug?: boolean;
}

export interface McpTool {
  name: string;
  description?: string;
  inputSchema?: Record<string, unknown>;
  outputSchema?: Record<string, unknown>;
  annotations?: Record<string, unknown>;
  title?: string;
  [key: string]: unknown;
}

export interface InitializeResult {
  protocolVersion: string;
  capabilities: Record<string, unknown>;
  serverInfo: { name: string; version: string; [key: string]: unknown };
  sessionId: string | null;
}

export interface TextContent {
  type: string;
  text?: string;
  [key: string]: unknown;
}

export interface ToolCallResult {
  content: TextContent[];
  isError: boolean;
  structuredContent?: unknown;
  /** Concatenated text content parts. */
  text: string;
}

export interface WeaveRunResult {
  stdout: string;
  status: string;
  /** Present when `debug: true` or the server returned a richer payload. */
  raw: unknown;
}

export interface JsonRpcRequest {
  jsonrpc: "2.0";
  id?: number | string;
  method: string;
  params?: unknown;
}

export interface JsonRpcSuccess {
  jsonrpc: "2.0";
  id: number | string | null;
  result: unknown;
}

export interface JsonRpcFailure {
  jsonrpc: "2.0";
  id: number | string | null;
  error: {
    code: number;
    message: string;
    data?: unknown;
  };
}

export type JsonRpcResponse = JsonRpcSuccess | JsonRpcFailure;

export function isJsonRpcFailure(value: JsonRpcResponse): value is JsonRpcFailure {
  return "error" in value && value.error !== undefined;
}
