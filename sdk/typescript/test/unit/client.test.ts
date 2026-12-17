import assert from "node:assert/strict";
import { inspect } from "node:util";
import { describe, it } from "node:test";
import { WeaveClient } from "../../src/client.js";
import {
  WeaveAuthError,
  WeaveHttpError,
  WeaveProtocolError,
  WeaveTimeoutError,
  WeaveToolError,
} from "../../src/errors.js";
import {
  createMockFetch,
  rpcErr,
  rpcOk,
  SAMPLE_PLAN,
  toolErr,
  toolOk,
} from "../helpers/mock-fetch.js";
import type { FetchLike, JsonRpcRequest } from "../../src/types.js";

const TOKEN = "test-bearer-token-do-not-leak";

function assertTokenAbsent(err: Error, token: string): void {
  assert.equal(err.message.includes(token), false);
  if (err.stack) assert.equal(err.stack.includes(token), false);
  assert.equal(JSON.stringify(err).includes(token), false);
  assert.equal(inspect(err, { depth: 12, showHidden: true }).includes(token), false);
  let cause: unknown = (err as Error & { cause?: unknown }).cause;
  const seen = new Set<unknown>();
  while (cause && !seen.has(cause)) {
    seen.add(cause);
    if (cause instanceof Error) {
      assert.equal(cause.message.includes(token), false);
      if (cause.stack) assert.equal(cause.stack.includes(token), false);
      cause = (cause as Error & { cause?: unknown }).cause;
    } else {
      assert.equal(JSON.stringify(cause).includes(token), false);
      break;
    }
  }
}

function initExchange(sessionId = "wmcp-abc-0001") {
  return {
    match: (rpc: JsonRpcRequest | null) => rpc?.method === "initialize",
    status: 200,
    headers: { "Mcp-Session-Id": sessionId },
    body: rpcOk(1, {
      protocolVersion: "2025-06-18",
      capabilities: { tools: { listChanged: false } },
      serverInfo: { name: "weave", version: "0.0.0-test" },
    }),
  };
}

function initializedNotification() {
  return {
    match: (rpc: JsonRpcRequest | null) => rpc?.method === "notifications/initialized",
    status: 202,
    body: "",
  };
}

describe("WeaveClient session lifecycle", () => {
  it("lazy-initializes, captures Mcp-Session-Id, and propagates it", async () => {
    const mock = createMockFetch([
      initExchange("wmcp-sess-1"),
      initializedNotification(),
      {
        match: (rpc, init) => {
          assert.equal(rpc?.method, "tools/list");
          const headers = new Headers(init.headers);
          assert.equal(headers.get("Mcp-Session-Id"), "wmcp-sess-1");
          return true;
        },
        body: rpcOk(2, {
          tools: [{ name: "weave_check" }, { name: "weave_plan" }],
        }),
      },
    ]);

    const client = new WeaveClient({
      url: "http://127.0.0.1:8787/mcp",
      fetch: mock.fetch,
      clientInfo: { name: "test", version: "0" },
    });
    const tools = await client.listTools();
    assert.equal(client.getSessionId(), "wmcp-sess-1");
    assert.equal(client.isInitialized(), true);
    assert.deepEqual(
      tools.map((t) => t.name),
      ["weave_check", "weave_plan"],
    );
    assert.equal(mock.remaining(), 0);
  });

  it("explicit initialize() then close() sends DELETE with session id", async () => {
    const mock = createMockFetch([
      initExchange("wmcp-sess-2"),
      initializedNotification(),
      {
        method: "DELETE",
        match: (_rpc, init) => {
          const headers = new Headers(init.headers);
          assert.equal(headers.get("Mcp-Session-Id"), "wmcp-sess-2");
          return true;
        },
        status: 200,
        body: { status: "closed" },
      },
    ]);

    const client = new WeaveClient({
      url: "http://127.0.0.1:8787/mcp",
      fetch: mock.fetch,
      autoInitialize: false,
    });
    const init = await client.initialize();
    assert.equal(init.sessionId, "wmcp-sess-2");
    await client.close();
    assert.equal(client.getSessionId(), null);
    assert.equal(mock.remaining(), 0);
  });

  it("recovers from expired session 404 by re-initializing once", async () => {
    const mock = createMockFetch([
      initExchange("wmcp-old"),
      initializedNotification(),
      {
        match: (rpc) => rpc?.method === "tools/list",
        status: 404,
        body: { error: "unknown or expired Mcp-Session-Id" },
      },
      initExchange("wmcp-new"),
      initializedNotification(),
      {
        match: (rpc, init) => {
          assert.equal(rpc?.method, "tools/list");
          assert.equal(new Headers(init.headers).get("Mcp-Session-Id"), "wmcp-new");
          return true;
        },
        body: rpcOk(3, { tools: [] }),
      },
    ]);

    const client = new WeaveClient({
      url: "http://127.0.0.1:8787/mcp",
      fetch: mock.fetch,
    });
    const tools = await client.listTools();
    assert.deepEqual(tools, []);
    assert.equal(client.getSessionId(), "wmcp-new");
    assert.equal(mock.remaining(), 0);
  });

  it("exposes sessionExpired on 404 when autoRecoverSession is false", async () => {
    const mock = createMockFetch([
      initExchange(),
      initializedNotification(),
      {
        status: 404,
        body: { error: "unknown or expired Mcp-Session-Id" },
      },
    ]);
    const client = new WeaveClient({
      url: "http://127.0.0.1:8787/mcp",
      fetch: mock.fetch,
      autoRecoverSession: false,
    });
    await assert.rejects(
      () => client.listTools(),
      (err: unknown) => err instanceof WeaveHttpError && err.sessionExpired && err.status === 404,
    );
  });
});

describe("WeaveClient auth", () => {
  it("sends Authorization: Bearer and never echoes the token on 401", async () => {
    const mock = createMockFetch([
      {
        match: (_rpc, init) => {
          const headers = new Headers(init.headers);
          assert.equal(headers.get("Authorization"), `Bearer ${TOKEN}`);
          return true;
        },
        status: 401,
        body: { error: `unauthorized for ${TOKEN}` },
      },
    ]);

    const client = new WeaveClient({
      url: "http://127.0.0.1:8787/mcp",
      token: TOKEN,
      fetch: mock.fetch,
      autoInitialize: false,
    });

    await assert.rejects(
      () => client.initialize(),
      (err: unknown) => {
        assert.ok(err instanceof WeaveAuthError);
        assert.equal(err.status, 401);
        assert.equal(err.message.includes(TOKEN), false);
        assert.equal(err.body.includes(TOKEN), false);
        return true;
      },
    );
  });

  it("maps 403 to WeaveAuthError without leaking secrets", async () => {
    const mock = createMockFetch([
      initExchange(),
      initializedNotification(),
      {
        status: 403,
        body: { error: `origin not allowed; token=${TOKEN}` },
      },
    ]);
    const client = new WeaveClient({
      url: "http://127.0.0.1:8787/mcp",
      token: TOKEN,
      fetch: mock.fetch,
    });
    await assert.rejects(
      () => client.listTools(),
      (err: unknown) => {
        assert.ok(err instanceof WeaveAuthError);
        assert.equal(err.message.includes(TOKEN), false);
        return true;
      },
    );
  });
});

describe("WeaveClient HTTP / protocol errors", () => {
  for (const status of [408, 413, 429, 503] as const) {
    it(`surfaces HTTP ${status} as WeaveHttpError`, async () => {
      const mock = createMockFetch([
        initExchange(),
        initializedNotification(),
        { status, body: { error: `status ${status}` } },
      ]);
      const client = new WeaveClient({
        url: "http://127.0.0.1:8787/mcp",
        fetch: mock.fetch,
      });
      await assert.rejects(
        () => client.listTools(),
        (err: unknown) => err instanceof WeaveHttpError && err.status === status,
      );
    });
  }

  it("surfaces JSON-RPC errors as WeaveProtocolError", async () => {
    const mock = createMockFetch([
      initExchange(),
      initializedNotification(),
      {
        body: rpcErr(2, -32601, "unknown method `nope`"),
      },
    ]);
    const client = new WeaveClient({
      url: "http://127.0.0.1:8787/mcp",
      fetch: mock.fetch,
    });
    await assert.rejects(
      () => client.request("nope"),
      (err: unknown) =>
        err instanceof WeaveProtocolError && err.rpcCode === -32601 && /unknown method/.test(err.message),
    );
  });

  it("maps abort/timeout to WeaveTimeoutError", async () => {
    const mock = createMockFetch([{ abort: true }]);
    const client = new WeaveClient({
      url: "http://127.0.0.1:8787/mcp",
      fetch: mock.fetch,
      timeoutMs: 50,
      autoInitialize: false,
    });
    await assert.rejects(
      () => client.initialize(),
      (err: unknown) => err instanceof WeaveTimeoutError && err.timeoutMs === 50,
    );
  });

  it("maps a stalled response body to WeaveTimeoutError", async () => {
    let call = 0;
    const fetch: FetchLike = async () => {
      call += 1;
      if (call === 1) {
        return new Response(
          JSON.stringify(
            rpcOk(1, {
              protocolVersion: "2025-06-18",
              capabilities: {},
              serverInfo: { name: "weave", version: "0" },
            }),
          ),
          {
            status: 200,
            headers: {
              "content-type": "application/json",
              "Mcp-Session-Id": "wmcp-stall",
            },
          },
        );
      }
      if (call === 2) {
        return new Response("", { status: 202 });
      }
      // Headers OK; body read throws TimeoutError (server stalled after headers).
      return {
        ok: true,
        status: 200,
        headers: new Headers({ "content-type": "application/json" }),
        async text() {
          const err = new Error(`The operation was aborted; Authorization: Bearer ${TOKEN}`);
          err.name = "TimeoutError";
          throw err;
        },
      } as unknown as Response;
    };

    const client = new WeaveClient({
      url: "http://127.0.0.1:8787/mcp",
      token: TOKEN,
      fetch,
      timeoutMs: 25,
    });
    await assert.rejects(
      () => client.listTools(),
      (err: unknown) => {
        assert.ok(err instanceof WeaveTimeoutError);
        assertTokenAbsent(err, TOKEN);
        return true;
      },
    );
  });

  it("redacts bearer tokens from JSON-RPC error data and cause chains", async () => {
    const mock = createMockFetch([
      initExchange(),
      initializedNotification(),
      {
        body: {
          jsonrpc: "2.0",
          id: 2,
          error: {
            code: -32000,
            message: `denied for Bearer ${TOKEN}`,
            data: {
              authorization: `Bearer ${TOKEN}`,
              nested: { token: TOKEN, list: [TOKEN] },
            },
          },
        },
      },
    ]);
    const client = new WeaveClient({
      url: "http://127.0.0.1:8787/mcp",
      token: TOKEN,
      fetch: mock.fetch,
    });
    await assert.rejects(
      () => client.listTools(),
      (err: unknown) => {
        assert.ok(err instanceof WeaveProtocolError);
        assertTokenAbsent(err, TOKEN);
        assert.equal(JSON.stringify(err.rpcData).includes(TOKEN), false);
        return true;
      },
    );
  });
});

describe("WeaveClient tools", () => {
  it("plan() returns typed PlanV1 from structuredContent", async () => {
    const mock = createMockFetch([
      initExchange(),
      initializedNotification(),
      {
        match: (rpc) => {
          const params = rpc?.params as { name?: string };
          return rpc?.method === "tools/call" && params?.name === "weave_plan";
        },
        body: rpcOk(2, toolOk(`summary\n${JSON.stringify(SAMPLE_PLAN)}`, SAMPLE_PLAN)),
      },
    ]);
    const client = new WeaveClient({
      url: "http://127.0.0.1:8787/mcp",
      fetch: mock.fetch,
    });
    const plan = await client.plan({
      source: 'for t in ["T-1", "T-2"]:\n    close(t)\n',
      tools: [{ name: "close", effect: "reversible", arity: 1, behavior: "const", result: { t: "str", v: "closed" } }],
    });
    assert.equal(plan.may_write, true);
    assert.equal(plan.calls[0]?.tool, "close");
  });

  it("check() throws WeaveToolError on isError", async () => {
    const mock = createMockFetch([
      initExchange(),
      initializedNotification(),
      {
        body: rpcOk(2, toolErr("1:1: unknown tool `nope`")),
      },
    ]);
    const client = new WeaveClient({
      url: "http://127.0.0.1:8787/mcp",
      fetch: mock.fetch,
    });
    await assert.rejects(
      () => client.check({ source: "nope(1)\n" }),
      WeaveToolError,
    );
  });

  it("run() parses stdout/status JSON", async () => {
    const mock = createMockFetch([
      initExchange(),
      initializedNotification(),
      {
        body: rpcOk(2, toolOk(JSON.stringify({ stdout: "1\n", status: "ok" }))),
      },
    ]);
    const client = new WeaveClient({
      url: "http://127.0.0.1:8787/mcp",
      fetch: mock.fetch,
    });
    const result = await client.run({ source: "print(1)\n" });
    assert.equal(result.status, "ok");
    assert.equal(result.stdout, "1\n");
  });

  it("callTool() returns isError without throwing", async () => {
    const mock = createMockFetch([
      initExchange(),
      initializedNotification(),
      {
        body: rpcOk(2, toolErr("boom")),
      },
    ]);
    const client = new WeaveClient({
      url: "http://127.0.0.1:8787/mcp",
      fetch: mock.fetch,
    });
    const result = await client.callTool("weave_check", { source: "bad" });
    assert.equal(result.isError, true);
    assert.match(result.text, /boom/);
  });
});

describe("WeaveClient concurrent receipt signature scrubbing", () => {
  it("keeps per-call receipt signatures isolated across overlapping gate/run", async () => {
    const SIG_A = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const SIG_B = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    let initDone = false;
    const fetch: FetchLike = async (_input, init = {}) => {
      const body = typeof init.body === "string" ? init.body : "";
      let rpc: JsonRpcRequest | null = null;
      try {
        rpc = body ? (JSON.parse(body) as JsonRpcRequest) : null;
      } catch {
        rpc = null;
      }

      if (rpc?.method === "initialize") {
        return new Response(
          JSON.stringify(
            rpcOk(rpc.id ?? 1, {
              protocolVersion: "2025-06-18",
              capabilities: {},
              serverInfo: { name: "weave", version: "0" },
            }),
          ),
          {
            status: 200,
            headers: {
              "content-type": "application/json",
              "Mcp-Session-Id": "wmcp-concurrent-1",
            },
          },
        );
      }
      if (rpc?.method === "notifications/initialized") {
        initDone = true;
        return new Response("", { status: 202 });
      }

      assert.equal(initDone, true);
      assert.equal(rpc?.method, "tools/call");
      const params = (rpc?.params ?? {}) as {
        name?: string;
        arguments?: { approval_receipt?: { signature?: string } };
      };
      const sig = params.arguments?.approval_receipt?.signature;

      if (sig === SIG_A) {
        // Fast success for call A.
        return new Response(
          JSON.stringify(
            rpcOk(rpc!.id ?? 2, {
              content: [{ type: "text", text: JSON.stringify({
                allowed: true,
                plan_hash: "a".repeat(64),
                violations: [],
                plan: {},
                approved_by: "alice",
              }) }],
              isError: false,
              structuredContent: {
                allowed: true,
                plan_hash: "a".repeat(64),
                violations: [],
                plan: {},
                approved_by: "alice",
              },
            }),
          ),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }

      if (sig === SIG_B) {
        // Slow failure for call B — RPC error echoes B's signature.
        await new Promise((r) => setTimeout(r, 40));
        return new Response(
          JSON.stringify(
            rpcErr(rpc!.id ?? 3, -32000, `denied: signature ${SIG_B} invalid`, {
              detail: `planted ${SIG_B}`,
            }),
          ),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }

      throw new Error(`unexpected tools/call signature=${sig}`);
    };

    const client = new WeaveClient({
      url: "http://127.0.0.1:8787/mcp",
      fetch,
      autoInitialize: true,
    });

    const receiptA = {
      plan_hash: "a".repeat(64),
      approved_at: "2024-01-15T12:00:00Z",
      signature: SIG_A,
    };
    const receiptB = {
      plan_hash: "b".repeat(64),
      approved_at: "2024-01-15T12:00:00Z",
      signature: SIG_B,
    };

    // Overlap: start both; A finishes quickly while B is still in flight.
    const promiseA = client.gate({ script: "print(1)\n", approvalReceipt: receiptA });
    const promiseB = client.gate({ script: "print(2)\n", approvalReceipt: receiptB });

    const a = await promiseA;
    assert.equal(a.allowed, true);

    let bErr: unknown;
    try {
      await promiseB;
      assert.fail("expected promiseB to reject");
    } catch (err) {
      bErr = err;
    }

    assert.ok(bErr instanceof WeaveProtocolError);
    assertTokenAbsent(bErr, SIG_B);
    assert.equal(
      JSON.stringify(bErr.rpcData ?? null).includes(SIG_B),
      false,
      "rpcData leaked SIG_B",
    );
    // A's signature must not be required for B's scrubbing — and B must still be redacted.
    assert.equal(bErr.message.includes(SIG_A), false);
  });
});
