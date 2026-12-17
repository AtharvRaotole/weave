/**
 * Live end-to-end tests against a real `weave-mcp --http` binary.
 *
 * Skips automatically when the binary cannot be built/found unless
 * `WEAVE_MCP_INTEGRATION=1` is set (CI sets this).
 */

import assert from "node:assert/strict";
import { spawn, type ChildProcess } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import { createServer } from "node:net";
import { dirname, resolve } from "node:path";
import { before, describe, it } from "node:test";
import { fileURLToPath } from "node:url";
import { WeaveClient } from "../../src/client.js";
import { WeaveAuthError, WeaveToolError } from "../../src/errors.js";
import { assertPlanAllowed, evaluatePlan } from "../../src/policy.js";
import { parsePlanV1 } from "../../src/plan.js";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, "../../../..");
const SCHEMA_PATH = resolve(REPO_ROOT, "crates/weave-mcp/schemas/plan.v1.json");
const REQUIRED = process.env["WEAVE_MCP_INTEGRATION"] === "1";

const CLOSE_TOOLS = [
  {
    name: "close",
    effect: "reversible" as const,
    arity: 1,
    behavior: "const" as const,
    result: { t: "str", v: "closed" },
    writes: ["ticket:{0}"],
  },
];

const SCRIPT = 'for t in ["T-1", "T-2"]:\n    close(t)\n';

interface ServerHandle {
  url: string;
  base: string;
  proc: ChildProcess;
  token?: string;
}

async function freePort(): Promise<number> {
  return await new Promise((resolvePort, reject) => {
    const server = createServer();
    server.listen(0, "127.0.0.1", () => {
      const addr = server.address();
      if (!addr || typeof addr === "string") {
        server.close();
        reject(new Error("failed to allocate port"));
        return;
      }
      const port = addr.port;
      server.close((err) => (err ? reject(err) : resolvePort(port)));
    });
  });
}

function findWeaveMcpBinary(): string | null {
  if (process.env["WEAVE_MCP_BIN"]) return process.env["WEAVE_MCP_BIN"];
  const candidates = [
    resolve(REPO_ROOT, "target/debug/weave-mcp"),
    resolve(REPO_ROOT, "target/release/weave-mcp"),
  ];
  for (const path of candidates) {
    if (existsSync(path)) return path;
  }
  return null;
}

async function buildWeaveMcp(): Promise<string> {
  const existing = findWeaveMcpBinary();
  if (existing) return existing;

  await new Promise<void>((resolveBuild, reject) => {
    const child = spawn("cargo", ["build", "-p", "weave-mcp", "--locked"], {
      cwd: REPO_ROOT,
      stdio: ["ignore", "pipe", "pipe"],
    });
    let stderr = "";
    child.stderr.on("data", (chunk: Buffer) => {
      stderr += chunk.toString();
    });
    child.on("error", reject);
    child.on("exit", (code) => {
      if (code === 0) resolveBuild();
      else reject(new Error(`cargo build -p weave-mcp failed (${code}): ${stderr}`));
    });
  });

  const built = findWeaveMcpBinary();
  if (!built) throw new Error("weave-mcp binary not found after cargo build");
  return built;
}

async function waitForHealth(base: string, token?: string, timeoutMs = 15_000): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  const headers: Record<string, string> = {};
  if (token) headers["Authorization"] = `Bearer ${token}`;
  while (Date.now() < deadline) {
    try {
      const res = await fetch(`${base}/healthz`, { headers });
      if (res.ok) return;
    } catch {
      // retry
    }
    await new Promise((r) => setTimeout(r, 50));
  }
  throw new Error(`weave-mcp healthz not ready at ${base}/healthz`);
}

async function startServer(opts: { token?: string } = {}): Promise<ServerHandle> {
  const bin = await buildWeaveMcp();
  const port = await freePort();
  const bind = `127.0.0.1:${port}`;
  const args = ["--http", bind];
  if (opts.token) {
    args.push("--bearer-token", opts.token);
  }
  const proc = spawn(bin, args, {
    cwd: REPO_ROOT,
    stdio: ["ignore", "pipe", "pipe"],
    env: { ...process.env },
  });
  let stderr = "";
  proc.stderr.on("data", (c: Buffer) => {
    stderr += c.toString();
  });
  proc.on("exit", (code, signal) => {
    if (code && code !== 0) {
      stderr += `\n[weave-mcp exited code=${code} signal=${signal}]`;
    }
  });

  const base = `http://${bind}`;
  try {
    await waitForHealth(base, opts.token);
  } catch (err) {
    proc.kill("SIGKILL");
    throw new Error(`${String(err)}\nstderr:\n${stderr}`);
  }
  return {
    url: `${base}/mcp`,
    base,
    proc,
    ...(opts.token !== undefined ? { token: opts.token } : {}),
  };
}

async function stopServer(server: ServerHandle): Promise<void> {
  if (server.proc.exitCode !== null) return;
  server.proc.kill("SIGTERM");
  await new Promise<void>((resolveStop) => {
    const timer = setTimeout(() => {
      server.proc.kill("SIGKILL");
      resolveStop();
    }, 2000);
    server.proc.on("exit", () => {
      clearTimeout(timer);
      resolveStop();
    });
  });
}

describe("live weave-mcp --http integration", { timeout: 120_000 }, () => {
  let ready = false;
  let skipReason = "";

  before(async () => {
    try {
      await buildWeaveMcp();
      ready = true;
    } catch (err) {
      skipReason = err instanceof Error ? err.message : String(err);
      if (REQUIRED) throw err;
    }
  });

  it("initialize, listTools, check, plan, run, replay, close (no auth)", async (t) => {
    if (!ready) {
      t.skip(skipReason || "weave-mcp binary unavailable");
      return;
    }

    const server = await startServer();
    const client = new WeaveClient({
      url: server.url,
      clientInfo: { name: "sdk-live-test", version: "0" },
    });

    try {
      const init = await client.initialize();
      assert.ok(init.protocolVersion);
      assert.equal(init.serverInfo.name, "weave");
      assert.ok(client.getSessionId());

      const tools = await client.listTools();
      const names = tools.map((t) => t.name);
      assert.ok(names.includes("weave_check"));
      assert.ok(names.includes("weave_plan"));
      assert.ok(names.includes("weave_run"));
      assert.ok(names.includes("weave_replay"));

      const check = await client.check({ source: SCRIPT, tools: CLOSE_TOOLS });
      assert.equal(check, "ok");

      const plan = await client.plan({ source: SCRIPT, tools: CLOSE_TOOLS });
      parsePlanV1(plan); // round-trip validate against SDK PlanV1 rules
      const schema = JSON.parse(readFileSync(SCHEMA_PATH, "utf8")) as {
        required?: string[];
        $id?: string;
      };
      assert.equal(schema.$id, "weave://schemas/plan.v1.json");
      for (const key of schema.required ?? []) {
        assert.ok(key in plan, `live plan() missing schema key ${key}`);
      }
      assert.equal(plan.may_write, true);
      assert.ok(plan.calls.some((c) => c.tool === "close"));
      const gate = evaluatePlan(plan, { denyEffects: ["irreversible"], maxFanOut: 10 });
      assert.equal(gate.allowed, true);
      assertPlanAllowed(plan, { denyEffects: ["irreversible"] });

      const run = await client.run({ source: "print(1)\n" });
      assert.equal(run.status, "ok");
      assert.match(run.stdout, /1/);

      // Replay with a debug run that includes a trace when available; otherwise
      // exercise invalid-script error handling below.
      const debugRun = await client.callTool("weave_run", {
        source: "print(1)\n",
        debug: true,
      });
      assert.equal(debugRun.isError, false);
      let trace: Record<string, unknown> | null = null;
      try {
        const parsed = JSON.parse(debugRun.text) as { trace?: Record<string, unknown> };
        if (parsed.trace && typeof parsed.trace === "object") {
          trace = parsed.trace;
        }
      } catch {
        trace = null;
      }
      if (trace) {
        const replayed = await client.replay({ source: "print(1)\n", trace });
        assert.equal(replayed.status, "ok");
      }

      await assert.rejects(
        () => client.check({ source: "nope(1)\n" }),
        WeaveToolError,
      );

      await client.close();
      assert.equal(client.getSessionId(), null);
    } finally {
      await stopServer(server);
    }
  });

  it("fail-closed plan gate rejects unbounded loop plans", async (t) => {
    if (!ready) {
      t.skip(skipReason || "weave-mcp binary unavailable");
      return;
    }

    const server = await startServer();
    const client = new WeaveClient({
      url: server.url,
      clientInfo: { name: "sdk-live-unbounded", version: "0" },
    });

    try {
      // Real plan.v1 shape: for-loop over a read yields null upper bounds.
      const source = 'for x in get("a"):\n    charge(x)\n';
      const tools = [
        { name: "get", effect: "read" as const, arity: 1, behavior: "echo" as const },
        {
          name: "charge",
          effect: "irreversible" as const,
          arity: 1,
          behavior: "const" as const,
          result: { t: "str", v: "ok" },
        },
      ];
      const plan = await client.plan({ source, tools });
      assert.equal(plan.max_calls, null, `expected unbounded max_calls, got ${plan.max_calls}`);
      const charge = plan.calls.find((c) => c.tool === "charge");
      assert.ok(charge, "expected a charge call in the plan");
      assert.equal(charge.max_count, null, `expected unbounded charge fan-out, got ${charge.max_count}`);

      const byCalls = evaluatePlan(plan, { maxCalls: 3 });
      assert.equal(byCalls.allowed, false);
      assert.ok(byCalls.reasons.some((r) => r === "plan call count is unbounded"));

      const byFanOut = evaluatePlan(plan, { maxFanOut: 2 });
      assert.equal(byFanOut.allowed, false);
      assert.ok(byFanOut.reasons.some((r) => r === "tool `charge` fan-out is unbounded"));

      const both = evaluatePlan(plan, { maxCalls: 3, maxFanOut: 2 });
      assert.equal(both.allowed, false);

      assert.throws(
        () => assertPlanAllowed(plan, { maxCalls: 3 }),
        (err: unknown) => err instanceof Error && /unbounded/.test(err.message),
      );
    } finally {
      await client.close().catch(() => undefined);
      await stopServer(server);
    }
  });

  it("bearer auth accepts the token and rejects missing/wrong tokens with 401", async (t) => {
    if (!ready) {
      t.skip(skipReason || "weave-mcp binary unavailable");
      return;
    }

    const token = "live-integration-secret-token";
    const server = await startServer({ token });

    try {
      const good = new WeaveClient({
        url: server.url,
        token,
        clientInfo: { name: "sdk-live-auth", version: "0" },
      });
      await good.initialize();
      const tools = await good.listTools();
      assert.ok(tools.length >= 4);
      await good.close();

      const missing = new WeaveClient({
        url: server.url,
        clientInfo: { name: "sdk-live-auth-missing", version: "0" },
      });
      await assert.rejects(() => missing.initialize(), WeaveAuthError);

      const wrong = new WeaveClient({
        url: server.url,
        token: "wrong-token",
        clientInfo: { name: "sdk-live-auth-wrong", version: "0" },
      });
      await assert.rejects(
        () => wrong.initialize(),
        (err: unknown) => {
          assert.ok(err instanceof WeaveAuthError);
          assert.equal(err.status, 401);
          assert.equal(err.message.includes(token), false);
          assert.equal(err.message.includes("wrong-token"), false);
          return true;
        },
      );
    } finally {
      await stopServer(server);
    }
  });
});
