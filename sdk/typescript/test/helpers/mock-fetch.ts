import type { FetchLike, JsonRpcRequest } from "../../src/types.js";

export interface MockExchange {
  /** Match request method (HTTP). Default POST. */
  method?: string;
  /** Optional predicate on the JSON-RPC body. */
  match?: (rpc: JsonRpcRequest | null, init: RequestInit) => boolean;
  status?: number;
  body?: string | Record<string, unknown>;
  headers?: Record<string, string>;
  /** Simulate network abort / timeout. */
  abort?: boolean;
  /** Delay before resolving (ms). */
  delayMs?: number;
}

export interface MockFetch {
  fetch: FetchLike;
  calls: Array<{ url: string; init: RequestInit }>;
  remaining: () => number;
}

/** Sequential mock `fetch` that returns scripted responses. */
export function createMockFetch(exchanges: MockExchange[]): MockFetch {
  const queue = [...exchanges];
  const calls: Array<{ url: string; init: RequestInit }> = [];

  const fetch: FetchLike = async (input, init = {}) => {
    const url = String(input);
    calls.push({ url, init });
    const exchange = queue.shift();
    if (!exchange) {
      throw new Error(`Unexpected fetch to ${url}; mock queue empty`);
    }
    if (exchange.method && (init.method ?? "GET") !== exchange.method) {
      throw new Error(`Expected HTTP ${exchange.method}, got ${init.method}`);
    }
    if (exchange.delayMs) {
      await new Promise((r) => setTimeout(r, exchange.delayMs));
    }
    if (exchange.abort) {
      const err = new Error("The operation was aborted due to timeout");
      err.name = "TimeoutError";
      throw err;
    }

    let rpc: JsonRpcRequest | null = null;
    if (typeof init.body === "string" && init.body.length > 0) {
      try {
        rpc = JSON.parse(init.body) as JsonRpcRequest;
      } catch {
        rpc = null;
      }
    }
    if (exchange.match && !exchange.match(rpc, init)) {
      throw new Error(`Mock exchange match failed for ${url}`);
    }

    const status = exchange.status ?? 200;
    const headers = new Headers(exchange.headers ?? {});
    if (!headers.has("content-type")) {
      headers.set("content-type", "application/json");
    }
    const body =
      typeof exchange.body === "string"
        ? exchange.body
        : exchange.body !== undefined
          ? JSON.stringify(exchange.body)
          : "";
    return new Response(body, { status, headers });
  };

  return {
    fetch,
    calls,
    remaining: () => queue.length,
  };
}

export function rpcOk(id: number | string, result: unknown): Record<string, unknown> {
  return { jsonrpc: "2.0", id, result };
}

export function rpcErr(
  id: number | string | null,
  code: number,
  message: string,
  data?: unknown,
): Record<string, unknown> {
  const error: Record<string, unknown> = { code, message };
  if (data !== undefined) error["data"] = data;
  return { jsonrpc: "2.0", id, error };
}

export function toolOk(text: string, structured?: unknown): Record<string, unknown> {
  const result: Record<string, unknown> = {
    content: [{ type: "text", text }],
    isError: false,
  };
  if (structured !== undefined) result["structuredContent"] = structured;
  return result;
}

export function toolErr(text: string): Record<string, unknown> {
  return {
    content: [{ type: "text", text }],
    isError: true,
  };
}

/** Minimal valid plan.v1 fixture. */
export const SAMPLE_PLAN = {
  calls: [
    {
      id: 0,
      line: 1,
      col: 0,
      tool: "close",
      effect: "reversible",
      min_count: 2,
      max_count: 2,
      args: [
        {
          name: null,
          position: 0,
          source: { kind: "literal", values: ["T-1", "T-2"] },
        },
      ],
      data_from: [],
      control_from: [],
      reads: { kind: "all" },
      writes: { kind: "templates", templates: ["ticket:{0}"] },
      stage: 0,
    },
  ],
  min_calls: 2,
  max_calls: 2,
  stages: 1,
  max_effect: "reversible",
  may_write: true,
} as const;
