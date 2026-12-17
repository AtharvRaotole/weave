import {
  WeaveAuthError,
  WeaveHttpError,
  WeaveProtocolError,
  WeaveSessionError,
  WeaveTimeoutError,
  WeaveToolError,
  redactSecrets,
} from "./errors.js";
import { planFromToolResult, type PlanV1 } from "./plan.js";
import { approvalReceiptToWire, type ApprovalReceipt } from "./receipt.js";
import {
  isJsonRpcFailure,
  MCP_PROTOCOL_VERSION,
  type FetchLike,
  type InitializeResult,
  type JsonRpcRequest,
  type JsonRpcResponse,
  type McpTool,
  type ToolCallResult,
  type WeaveClientOptions,
  type WeaveGateArgs,
  type WeaveGateResult,
  type WeaveReplayArgs,
  type WeaveRunResult,
  type WeaveScriptArgs,
} from "./types.js";

const DEFAULT_TIMEOUT_MS = 30_000;
const DEFAULT_CLIENT_INFO = { name: "@weave-lang/sdk", version: "0.0.0" } as const;

/**
 * Typed MCP Streamable HTTP client for `weave-mcp --http`.
 *
 * Speaks MCP 2025-06-18 over `POST/DELETE /mcp`, manages `Mcp-Session-Id`,
 * and exposes `weave_check` / `weave_plan` / `weave_gate` / `weave_run` /
 * `weave_replay`.
 */
export class WeaveClient {
  readonly url: string;
  private readonly token: string | undefined;
  private readonly timeoutMs: number;
  private readonly extraHeaders: Record<string, string>;
  private readonly fetchImpl: FetchLike;
  private readonly clientInfo: { name: string; version: string };
  private readonly autoInitialize: boolean;
  private readonly autoRecoverSession: boolean;

  private sessionId: string | null = null;
  private initialized = false;
  private initPromise: Promise<InitializeResult> | null = null;
  private nextId = 1;
  private closed = false;

  constructor(options: WeaveClientOptions) {
    if (!options.url || typeof options.url !== "string") {
      throw new WeaveProtocolError("WeaveClient requires a non-empty `url`");
    }
    this.url = options.url.replace(/\/+$/, "");
    this.token = options.token;
    this.timeoutMs = options.timeoutMs ?? DEFAULT_TIMEOUT_MS;
    this.extraHeaders = { ...(options.headers ?? {}) };
    this.fetchImpl = options.fetch ?? globalThis.fetch.bind(globalThis);
    this.clientInfo = {
      name: options.clientInfo?.name ?? DEFAULT_CLIENT_INFO.name,
      version: options.clientInfo?.version ?? DEFAULT_CLIENT_INFO.version,
    };
    this.autoInitialize = options.autoInitialize !== false;
    this.autoRecoverSession = options.autoRecoverSession !== false;
  }

  /** Current `Mcp-Session-Id`, or null before initialize / after close. */
  getSessionId(): string | null {
    return this.sessionId;
  }

  /** Whether `initialize` has completed for this client instance. */
  isInitialized(): boolean {
    return this.initialized;
  }

  /**
   * MCP `initialize` + `notifications/initialized`. Captures `Mcp-Session-Id`
   * from the response headers when present.
   */
  async initialize(): Promise<InitializeResult> {
    this.ensureOpen();
    if (this.initPromise) return this.initPromise;
    this.initPromise = this.doInitialize();
    try {
      return await this.initPromise;
    } finally {
      this.initPromise = null;
    }
  }

  /**
   * Tear down the MCP session with `DELETE /mcp`. Safe to call multiple times.
   * After close, the client cannot be reused.
   */
  async close(): Promise<void> {
    if (this.closed) return;
    this.closed = true;
    const sid = this.sessionId;
    this.sessionId = null;
    this.initialized = false;
    if (!sid) return;

    try {
      const response = await this.rawFetch("DELETE", {
        headers: { "Mcp-Session-Id": sid },
        // DELETE has no body; still send Accept for consistency.
        acceptOnly: true,
      });
      if (response.status === 404) {
        // Already gone — fine.
        return;
      }
      if (response.status === 401 || response.status === 403) {
        throw this.httpError(response.status, await this.readResponseText(response));
      }
      if (!response.ok) {
        throw this.httpError(
          response.status,
          await this.readResponseText(response),
          `Failed to close session (HTTP ${response.status})`,
        );
      }
    } catch (err) {
      if (err instanceof WeaveHttpError || err instanceof WeaveTimeoutError || err instanceof WeaveAuthError) {
        throw err;
      }
      throw new WeaveProtocolError(`Failed to close session: ${stringifyErr(err)}`, {
        cause: err,
        secrets: this.secrets(),
      });
    }
  }

  async listTools(): Promise<McpTool[]> {
    const result = await this.request<{ tools?: McpTool[] }>("tools/list", {});
    return Array.isArray(result.tools) ? result.tools : [];
  }

  /**
   * Call `weave_check`. Returns `"ok"` on success; throws {@link WeaveToolError}
   * when the tool reports diagnostics (`isError: true`).
   */
  async check(args: WeaveScriptArgs): Promise<string> {
    const result = await this.callTool("weave_check", scriptArgs(args));
    if (result.isError) throw new WeaveToolError("weave_check", result.text, { secrets: this.secrets() });
    return result.text.trim() || "ok";
  }

  /**
   * Call `weave_plan` and return a typed {@link PlanV1} from
   * `structuredContent` (falling back to the JSON text line).
   */
  async plan(args: WeaveScriptArgs): Promise<PlanV1> {
    const result = await this.callTool("weave_plan", scriptArgs(args));
    if (result.isError) throw new WeaveToolError("weave_plan", result.text, { secrets: this.secrets() });
    try {
      return planFromToolResult(result);
    } catch (err) {
      throw new WeaveProtocolError(
        `Failed to parse weave_plan result: ${err instanceof Error ? err.message : String(err)}`,
        { cause: err, secrets: this.secrets() },
      );
    }
  }

  /** Call `weave_run` and parse the JSON stdout/status payload. */
  async run(args: WeaveScriptArgs): Promise<WeaveRunResult> {
    const extraSecrets = receiptScrubSecrets(args.approvalReceipt);
    const result = await this.callTool("weave_run", scriptArgs(args), extraSecrets);
    if (result.isError) {
      throw new WeaveToolError("weave_run", result.text, {
        secrets: this.secrets(extraSecrets),
      });
    }
    return parseRunResult(result.text);
  }

  /**
   * Call `weave_gate` and return `{ allowed, plan_hash, violations, plan }`.
   * Does not throw when `allowed` is false — inspect the result. Throws
   * {@link WeaveToolError} only when the tool itself errors (e.g. invalid
   * inline policy or check failure).
   */
  async gate(args: WeaveGateArgs): Promise<WeaveGateResult> {
    const extraSecrets = receiptScrubSecrets(args.approvalReceipt);
    const payload: Record<string, unknown> = { script: args.script };
    if (args.policy !== undefined) payload["policy"] = args.policy;
    if (args.tools !== undefined) payload["tools"] = args.tools;
    if (args.approvalReceipt !== undefined) {
      payload["approval_receipt"] = approvalReceiptToWire(args.approvalReceipt);
    }
    const result = await this.callTool("weave_gate", payload, extraSecrets);
    if (result.isError) {
      throw new WeaveToolError("weave_gate", result.text, {
        secrets: this.secrets(extraSecrets),
      });
    }
    return parseGateResult(result);
  }

  /** Call `weave_replay` with a recorded trace. */
  async replay(args: WeaveReplayArgs): Promise<WeaveRunResult> {
    const payload: Record<string, unknown> = {
      source: args.source,
      trace: args.trace,
    };
    if (args.debug !== undefined) payload["debug"] = args.debug;
    const result = await this.callTool("weave_replay", payload);
    if (result.isError) throw new WeaveToolError("weave_replay", result.text, { secrets: this.secrets() });
    return parseRunResult(result.text);
  }

  /**
   * Low-level `tools/call`. Does not throw on `isError: true` — callers inspect
   * the result (typed helpers like {@link check} / {@link plan} do throw).
   */
  async callTool(
    name: string,
    args: Record<string, unknown> = {},
    extraSecrets: readonly string[] = [],
  ): Promise<ToolCallResult> {
    const result = await this.request<Record<string, unknown>>(
      "tools/call",
      { name, arguments: args },
      extraSecrets,
    );
    return normalizeToolResult(result);
  }

  /** JSON-RPC request with session lifecycle. Notifications use {@link notify}. */
  async request<T = unknown>(
    method: string,
    params?: unknown,
    extraSecrets: readonly string[] = [],
  ): Promise<T> {
    await this.ensureInitialized();
    return this.rpc<T>(method, params, { retryOnExpiredSession: true, extraSecrets });
  }

  /** JSON-RPC notification (no response body expected; HTTP 202). */
  async notify(method: string, params?: unknown): Promise<void> {
    await this.ensureInitialized();
    await this.rpcNotification(method, params);
  }

  // ---------------------------------------------------------------------------
  // Internals
  // ---------------------------------------------------------------------------

  private async doInitialize(): Promise<InitializeResult> {
    this.ensureOpen();
    // Fresh initialize must not send a stale session id.
    this.sessionId = null;
    this.initialized = false;

    const result = await this.rpcRaw<Record<string, unknown>>(
      {
        jsonrpc: "2.0",
        id: this.allocId(),
        method: "initialize",
        params: {
          protocolVersion: MCP_PROTOCOL_VERSION,
          capabilities: {},
          clientInfo: this.clientInfo,
        },
      },
      { requireSession: false, captureSession: true },
    );

    await this.rpcNotification("notifications/initialized");
    this.initialized = true;

    const serverInfo = (result["serverInfo"] ?? {}) as Record<string, unknown>;
    return {
      protocolVersion: String(result["protocolVersion"] ?? ""),
      capabilities: (result["capabilities"] ?? {}) as Record<string, unknown>,
      serverInfo: {
        name: String(serverInfo["name"] ?? "weave"),
        version: String(serverInfo["version"] ?? ""),
        ...serverInfo,
      },
      sessionId: this.sessionId,
    };
  }

  private async ensureInitialized(): Promise<void> {
    this.ensureOpen();
    if (this.initialized) return;
    if (!this.autoInitialize) {
      throw new WeaveSessionError("Client is not initialized; call initialize() first");
    }
    await this.initialize();
  }

  private ensureOpen(): void {
    if (this.closed) {
      throw new WeaveSessionError("WeaveClient is closed");
    }
  }

  private async rpc<T>(
    method: string,
    params: unknown,
    options: { retryOnExpiredSession: boolean; extraSecrets?: readonly string[] },
  ): Promise<T> {
    const extraSecrets = options.extraSecrets ?? [];
    try {
      return await this.rpcRaw<T>(
        {
          jsonrpc: "2.0",
          id: this.allocId(),
          method,
          params,
        },
        { requireSession: true, captureSession: false, extraSecrets },
      );
    } catch (err) {
      if (
        options.retryOnExpiredSession &&
        this.autoRecoverSession &&
        err instanceof WeaveHttpError &&
        err.sessionExpired
      ) {
        this.sessionId = null;
        this.initialized = false;
        await this.initialize();
        return this.rpcRaw<T>(
          {
            jsonrpc: "2.0",
            id: this.allocId(),
            method,
            params,
          },
          { requireSession: true, captureSession: false, extraSecrets },
        );
      }
      throw err;
    }
  }

  private async rpcNotification(method: string, params?: unknown): Promise<void> {
    const request: JsonRpcRequest = {
      jsonrpc: "2.0",
      method,
    };
    if (params !== undefined) request.params = params;

    const response = await this.rawFetch("POST", {
      body: JSON.stringify(request),
      headers: this.sessionHeaders(),
    });

    if (response.status === 401 || response.status === 403) {
      throw this.httpError(response.status, await this.readResponseText(response));
    }
    if (response.status === 404) {
      throw this.httpError(response.status, await this.readResponseText(response));
    }
    // Notifications: 202 Accepted (empty) or 200 with empty/ignored body.
    if (response.status === 202 || response.status === 200 || response.status === 204) {
      return;
    }
    throw this.httpError(
      response.status,
      await this.readResponseText(response),
      `Notification \`${method}\` failed`,
    );
  }

  private async rpcRaw<T>(
    request: JsonRpcRequest,
    options: {
      requireSession: boolean;
      captureSession: boolean;
      extraSecrets?: readonly string[];
    },
  ): Promise<T> {
    const extraSecrets = options.extraSecrets ?? [];
    const headers: Record<string, string> = {};
    if (options.requireSession && this.sessionId) {
      headers["Mcp-Session-Id"] = this.sessionId;
    }

    const response = await this.rawFetch("POST", {
      body: JSON.stringify(request),
      headers,
      extraSecrets,
    });

    const sessionHeader = response.headers.get("Mcp-Session-Id");
    if (options.captureSession && sessionHeader) {
      this.sessionId = sessionHeader;
    } else if (sessionHeader && !this.sessionId) {
      this.sessionId = sessionHeader;
    }

    const text = await this.readResponseText(response, extraSecrets);

    if (response.status === 401 || response.status === 403) {
      throw this.httpError(response.status, text, undefined, extraSecrets);
    }
    if (response.status === 404) {
      throw this.httpError(response.status, text, undefined, extraSecrets);
    }
    if (response.status === 408 || response.status === 413 || response.status === 429 || response.status === 503) {
      throw this.httpError(response.status, text, undefined, extraSecrets);
    }
    if (!response.ok) {
      throw this.httpError(response.status, text, undefined, extraSecrets);
    }

    if (!text.trim()) {
      throw new WeaveProtocolError(`Empty JSON-RPC response for \`${request.method}\``, {
        secrets: this.secrets(extraSecrets),
      });
    }

    let parsed: unknown;
    try {
      parsed = JSON.parse(text) as unknown;
    } catch (err) {
      throw new WeaveProtocolError(`Invalid JSON response: ${stringifyErr(err)}`, {
        cause: err,
        secrets: this.secrets(extraSecrets),
      });
    }

    // Batch responses are not used by this client; reject unexpected shapes.
    if (Array.isArray(parsed)) {
      throw new WeaveProtocolError("Unexpected JSON-RPC batch response", {
        secrets: this.secrets(extraSecrets),
      });
    }

    const rpc = parsed as JsonRpcResponse;
    if (isJsonRpcFailure(rpc)) {
      const secrets = this.secrets(extraSecrets);
      throw new WeaveProtocolError(redactSecrets(rpc.error.message, secrets), {
        rpcCode: rpc.error.code,
        rpcData: rpc.error.data,
        secrets,
      });
    }
    if (!("result" in rpc)) {
      throw new WeaveProtocolError("JSON-RPC response missing result", {
        secrets: this.secrets(extraSecrets),
      });
    }
    return rpc.result as T;
  }

  private async rawFetch(
    method: "POST" | "DELETE",
    options: {
      body?: string;
      headers?: Record<string, string>;
      acceptOnly?: boolean;
      extraSecrets?: readonly string[];
    },
  ): Promise<Response> {
    const extraSecrets = options.extraSecrets ?? [];
    const headers: Record<string, string> = {
      Accept: "application/json",
      ...this.extraHeaders,
      ...(options.headers ?? {}),
    };
    if (!options.acceptOnly) {
      headers["Content-Type"] = "application/json";
    }
    if (this.token) {
      headers["Authorization"] = `Bearer ${this.token}`;
    }

    let signal: AbortSignal | undefined;
    try {
      signal = AbortSignal.timeout(this.timeoutMs);
    } catch {
      // Extremely old runtimes without AbortSignal.timeout — proceed without.
      signal = undefined;
    }

    const init: RequestInit = { method, headers };
    if (options.body !== undefined) init.body = options.body;
    if (signal !== undefined) init.signal = signal;

    try {
      return await this.fetchImpl(this.url, init);
    } catch (err) {
      if (isAbortError(err)) {
        throw new WeaveTimeoutError(this.timeoutMs, {
          cause: err,
          secrets: this.secrets(extraSecrets),
        });
      }
      throw new WeaveProtocolError(`Network error: ${stringifyErr(err)}`, {
        cause: err,
        secrets: this.secrets(extraSecrets),
      });
    }
  }

  /**
   * Read the response body under the same abort/timeout mapping as {@link rawFetch}.
   * A server that returns headers promptly but stalls the body must still yield
   * {@link WeaveTimeoutError}, never a raw `DOMException` / `TimeoutError`.
   */
  private async readResponseText(
    response: Response,
    extraSecrets: readonly string[] = [],
  ): Promise<string> {
    try {
      return await response.text();
    } catch (err) {
      if (isAbortError(err)) {
        throw new WeaveTimeoutError(this.timeoutMs, {
          cause: err,
          secrets: this.secrets(extraSecrets),
        });
      }
      throw new WeaveProtocolError(`Failed to read response body: ${stringifyErr(err)}`, {
        cause: err,
        secrets: this.secrets(extraSecrets),
      });
    }
  }

  private sessionHeaders(): Record<string, string> {
    return this.sessionId ? { "Mcp-Session-Id": this.sessionId } : {};
  }

  private httpError(
    status: number,
    body: string,
    message?: string,
    extraSecrets: readonly string[] = [],
  ): WeaveHttpError {
    const secrets = this.secrets(extraSecrets);
    if (status === 401 || status === 403) {
      return new WeaveAuthError(status, body, { secrets });
    }
    return new WeaveHttpError(status, body, message, { secrets });
  }

  /** Bearer token plus any per-call extras (e.g. receipt signatures). Isolated per call. */
  private secrets(extraSecrets: readonly string[] = []): string[] {
    const out: string[] = [];
    if (this.token) out.push(this.token);
    for (const secret of extraSecrets) {
      if (secret && !out.includes(secret)) out.push(secret);
    }
    return out;
  }

  private allocId(): number {
    const id = this.nextId;
    this.nextId += 1;
    return id;
  }
}

/** Per-call scrub list derived from an optional approval receipt (never shared state). */
function receiptScrubSecrets(receipt: ApprovalReceipt | undefined): string[] {
  const sig = receipt?.signature;
  return typeof sig === "string" && sig.length > 0 ? [sig] : [];
}

function scriptArgs(args: WeaveScriptArgs): Record<string, unknown> {
  const out: Record<string, unknown> = { source: args.source };
  if (args.tools !== undefined) out["tools"] = args.tools;
  if (args.debug !== undefined) out["debug"] = args.debug;
  if (args.approvalReceipt !== undefined) {
    out["approval_receipt"] = approvalReceiptToWire(args.approvalReceipt);
  }
  return out;
}

function normalizeToolResult(result: Record<string, unknown>): ToolCallResult {
  const contentRaw = result["content"];
  const content = Array.isArray(contentRaw)
    ? (contentRaw as ToolCallResult["content"])
    : [];
  const text = content
    .filter((c) => c && c.type === "text" && typeof c.text === "string")
    .map((c) => c.text ?? "")
    .join("\n");
  const isError = result["isError"] === true;
  const out: ToolCallResult = { content, isError, text };
  if ("structuredContent" in result) {
    out.structuredContent = result["structuredContent"];
  }
  return out;
}

function parseRunResult(text: string): WeaveRunResult {
  const trimmed = text.trim();
  try {
    const raw = JSON.parse(trimmed) as unknown;
    if (raw && typeof raw === "object" && !Array.isArray(raw)) {
      const obj = raw as Record<string, unknown>;
      return {
        stdout: typeof obj["stdout"] === "string" ? obj["stdout"] : "",
        status: typeof obj["status"] === "string" ? obj["status"] : "ok",
        raw,
      };
    }
    return { stdout: trimmed, status: "ok", raw };
  } catch {
    return { stdout: trimmed, status: "ok", raw: trimmed };
  }
}

function parseGateResult(result: ToolCallResult): WeaveGateResult {
  const raw =
    result.structuredContent !== undefined
      ? result.structuredContent
      : (() => {
          try {
            return JSON.parse(result.text.trim()) as unknown;
          } catch (err) {
            throw new WeaveProtocolError(
              `Failed to parse weave_gate result: ${err instanceof Error ? err.message : String(err)}`,
              { cause: err },
            );
          }
        })();
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    throw new WeaveProtocolError("weave_gate result must be an object");
  }
  const obj = raw as Record<string, unknown>;
  const violations = Array.isArray(obj["violations"])
    ? obj["violations"].map((v) => String(v))
    : [];
  const gate: WeaveGateResult = {
    allowed: obj["allowed"] === true,
    plan_hash: typeof obj["plan_hash"] === "string" ? obj["plan_hash"] : "",
    violations,
    plan: obj["plan"],
  };
  if (typeof obj["approved_by"] === "string") {
    gate.approved_by = obj["approved_by"];
  }
  return gate;
}

function isAbortError(err: unknown): boolean {
  if (!err || typeof err !== "object") return false;
  const name = (err as { name?: string }).name;
  return name === "TimeoutError" || name === "AbortError";
}

function stringifyErr(err: unknown): string {
  if (err instanceof Error) return err.message;
  return String(err);
}
