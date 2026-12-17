/**
 * Live interop: weave-mcp --http --audit-log --audit-chain verified by SDK.
 */

import assert from "node:assert/strict";
import { spawn, type ChildProcess } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { createServer } from "node:net";
import { dirname, join, resolve } from "node:path";
import { before, describe, it } from "node:test";
import { fileURLToPath } from "node:url";
import {
  AUDIT_CHAIN_GENESIS_HASH,
  verifyAuditLog,
} from "../../src/audit.js";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, "../../../..");
const REQUIRED = process.env["WEAVE_MCP_INTEGRATION"] === "1";

interface ServerHandle {
  base: string;
  proc: ChildProcess;
  auditPath: string;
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
  for (const path of [
    resolve(REPO_ROOT, "target/debug/weave-mcp"),
    resolve(REPO_ROOT, "target/release/weave-mcp"),
  ]) {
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
      else reject(new Error(`cargo build failed (${code}): ${stderr}`));
    });
  });
  const built = findWeaveMcpBinary();
  if (!built) throw new Error("weave-mcp binary not found after build");
  return built;
}

async function waitForHealth(base: string, timeoutMs = 15_000): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const res = await fetch(`${base}/healthz`);
      if (res.ok) return;
    } catch {
      // retry
    }
    await new Promise((r) => setTimeout(r, 50));
  }
  throw new Error(`healthz not ready at ${base}`);
}

async function startServer(): Promise<ServerHandle> {
  const bin = await buildWeaveMcp();
  const port = await freePort();
  const dir = mkdtempSync(join(tmpdir(), "weave-audit-live-"));
  const auditPath = join(dir, "audit.jsonl");
  const bind = `127.0.0.1:${port}`;
  const proc = spawn(
    bin,
    ["--http", bind, "--audit-log", auditPath, "--audit-chain"],
    { stdio: ["ignore", "pipe", "pipe"] },
  );
  const base = `http://${bind}`;
  try {
    await waitForHealth(base);
  } catch (err) {
    proc.kill("SIGTERM");
    throw err;
  }
  return { base, proc, auditPath };
}

async function rpc(
  base: string,
  payload: unknown,
  session?: string,
): Promise<{ session: string | null; body: unknown }> {
  const headers: Record<string, string> = {
    "Content-Type": "application/json",
  };
  if (session) headers["Mcp-Session-Id"] = session;
  const res = await fetch(`${base}/mcp`, {
    method: "POST",
    headers,
    body: JSON.stringify(payload),
  });
  const body = await res.json();
  return {
    session: res.headers.get("Mcp-Session-Id"),
    body,
  };
}

describe("live audit-chain interop", () => {
  let available = false;

  before(async () => {
    try {
      await buildWeaveMcp();
      available = true;
    } catch (err) {
      if (REQUIRED) throw err;
      available = false;
    }
  });

  it("verifies a real weave-mcp --audit-chain log", async (t) => {
    if (!available) {
      t.skip("weave-mcp binary unavailable (set WEAVE_MCP_INTEGRATION=1 to require)");
      return;
    }
    const server = await startServer();
    try {
      const init = await rpc(server.base, {
        jsonrpc: "2.0",
        id: 1,
        method: "initialize",
        params: {
          protocolVersion: "2025-06-18",
          capabilities: {},
          clientInfo: { name: "audit-ts-interop", version: "0" },
        },
      });
      const session = init.session;
      assert.ok(session);

      await rpc(
        server.base,
        {
          jsonrpc: "2.0",
          id: 2,
          method: "tools/call",
          params: {
            name: "weave_run",
            arguments: { source: "print(1)\n" },
          },
        },
        session ?? undefined,
      );

      await rpc(
        server.base,
        {
          jsonrpc: "2.0",
          id: 3,
          method: "tools/call",
          params: {
            name: "weave_gate",
            arguments: {
              script: 'x = close("T-1")\n',
              tools: [
                {
                  name: "close",
                  effect: "irreversible",
                  arity: 1,
                  behavior: "const",
                  result: { t: "str", v: "ok" },
                },
              ],
            },
          },
        },
        session ?? undefined,
      );

      await new Promise((r) => setTimeout(r, 100));
      assert.ok(existsSync(server.auditPath));
      const text = readFileSync(server.auditPath, "utf8");
      assert.ok(text.trim().length > 0);
      assert.ok(text.includes("entry_hash"));

      const lines = text.split("\n").filter((l) => l.trim().length > 0);
      const first = JSON.parse(lines[0]!) as {
        seq: number;
        prev_hash: string;
        entry_hash: string;
      };
      const last = JSON.parse(lines[lines.length - 1]!) as {
        seq: number;
        entry_hash: string;
      };
      assert.equal(first.seq, 1);
      assert.equal(first.prev_hash, AUDIT_CHAIN_GENESIS_HASH);

      const result = verifyAuditLog(server.auditPath, {
        expectedHead: last.entry_hash,
        anchor: { seq: 1, hash: first.entry_hash },
      });
      assert.equal(result.valid, true, result.failureReason ?? undefined);
      assert.equal(result.anchorVerified, true);
      assert.equal(result.expectedHeadVerified, true);
      assert.equal(result.chainHead, last.entry_hash);
      assert.ok((result.totalEvents ?? 0) >= 1);

      const bad = verifyAuditLog(server.auditPath, {
        expectedHead: `sha256:${"c".repeat(64)}`,
      });
      assert.equal(bad.valid, false);
      assert.ok((bad.failureReason ?? "").includes("head mismatch"));
      assert.ok(!(bad.failureReason ?? "").includes(first.entry_hash));
    } finally {
      server.proc.kill("SIGTERM");
    }
  });
});
