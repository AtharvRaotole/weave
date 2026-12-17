/**
 * Live ApprovalReceipt interop: TypeScript mints → weave-mcp verifies.
 *
 * Requires WEAVE_MCP_INTEGRATION=1 (CI) and a built weave-mcp binary.
 */

import assert from "node:assert/strict";
import { spawn, type ChildProcess } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, writeFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { createServer } from "node:net";
import { dirname, join, resolve } from "node:path";
import { before, describe, it } from "node:test";
import { fileURLToPath } from "node:url";
import { WeaveClient } from "../../src/client.js";
import { WeaveToolError } from "../../src/errors.js";
import { mintApprovalReceipt, type ApprovalReceipt } from "../../src/receipt.js";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, "../../../..");
const REQUIRED = process.env["WEAVE_MCP_INTEGRATION"] === "1";
const SECRET = "PLANTED-HMAC-SECRET-ts-interop-bb22";
const PLANTED_SIG_PREFIX = "deadbeef";

const CLOSE_TOOLS = [
  {
    name: "close",
    effect: "irreversible" as const,
    arity: 1,
    behavior: "const" as const,
    result: { t: "str", v: "ok" },
  },
];
const SOURCE = 'x = close("T-1")\n';

interface ServerHandle {
  url: string;
  base: string;
  proc: ChildProcess;
  auditPath: string;
  tmpDir: string;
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
    child.stderr.on("data", (c: Buffer) => {
      stderr += c.toString();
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

async function startApprovalServer(policy: Record<string, unknown>): Promise<ServerHandle> {
  const bin = await buildWeaveMcp();
  const tmpDir = mkdtempSync(join(tmpdir(), "weave-ts-approval-"));
  const policyPath = join(tmpDir, "policy.json");
  const auditPath = join(tmpDir, "audit.jsonl");
  writeFileSync(policyPath, JSON.stringify(policy));
  writeFileSync(auditPath, "");

  const port = await freePort();
  const bind = `127.0.0.1:${port}`;
  const proc = spawn(
    bin,
    [
      "--policy",
      policyPath,
      "--approval-secret-env",
      "WEAVE_APPROVAL_SECRET",
      "--audit-log",
      auditPath,
      "--http",
      bind,
    ],
    {
      cwd: REPO_ROOT,
      stdio: ["ignore", "pipe", "pipe"],
      env: { ...process.env, WEAVE_APPROVAL_SECRET: SECRET },
    },
  );
  let stderr = "";
  proc.stderr.on("data", (c: Buffer) => {
    stderr += c.toString();
  });

  const base = `http://${bind}`;
  try {
    await waitForHealth(base);
  } catch (err) {
    proc.kill("SIGKILL");
    throw new Error(`${String(err)}\nstderr:\n${stderr}`);
  }
  return { url: `${base}/mcp`, base, proc, auditPath, tmpDir };
}

async function stopServer(server: ServerHandle): Promise<void> {
  if (server.proc.exitCode === null) {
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
  try {
    rmSync(server.tmpDir, { recursive: true, force: true });
  } catch {
    // ignore
  }
}

function assertNoSignatureLeak(text: string, signature: string): void {
  assert.equal(text.includes(signature), false, `signature leaked in: ${text.slice(0, 200)}`);
  assert.equal(text.includes(SECRET), false, `secret leaked`);
}

function mintFor(
  planHash: string,
  overrides: Partial<{
    expiresAt: string;
    planHash: string;
    approver: string;
  }> = {},
): ApprovalReceipt {
  return mintApprovalReceipt({
    planHash: overrides.planHash ?? planHash,
    approvedAt: "2024-06-01T00:00:00Z",
    approver: overrides.approver ?? "alice",
    policyId: "payments-v1",
    allowedWrites: ["close"],
    secret: SECRET,
    expiresAt: overrides.expiresAt ?? "2099-01-01T00:00:00Z",
  });
}

describe("live ApprovalReceipt TS → weave-mcp interop", { timeout: 120_000 }, () => {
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

  it("valid receipt allows gate + run; audit has approved_by; denials leak nothing", async (t) => {
    if (!ready) {
      t.skip(skipReason || "weave-mcp binary unavailable");
      return;
    }

    const server = await startApprovalServer({
      require_approval_for_effects: ["irreversible"],
    });
    const client = new WeaveClient({
      url: server.url,
      clientInfo: { name: "sdk-approval-test", version: "0" },
    });

    try {
      await client.initialize();

      // Missing receipt → denied, 0 upstream.
      const missing = await client.gate({ script: SOURCE, tools: CLOSE_TOOLS });
      assert.equal(missing.allowed, false);
      assert.ok(missing.plan_hash.length === 64);
      const planHash = missing.plan_hash;

      const receipt = mintFor(planHash);
      assert.ok(receipt.signature);
      const signature = receipt.signature!;

      const allowedGate = await client.gate({
        script: SOURCE,
        tools: CLOSE_TOOLS,
        approvalReceipt: receipt,
      });
      assert.equal(allowedGate.allowed, true, JSON.stringify(allowedGate));
      assert.equal(allowedGate.approved_by, "alice");
      assertNoSignatureLeak(JSON.stringify(allowedGate), signature);

      const run = await client.run({
        source: SOURCE,
        tools: CLOSE_TOOLS,
        approvalReceipt: receipt,
      });
      assert.equal(run.status, "ok");

      const audit = readFileSync(server.auditPath, "utf8");
      assert.ok(audit.includes('"approved_by":"alice"') || audit.includes('"approved_by": "alice"'));
      assertNoSignatureLeak(audit, signature);
      // Exactly one successful weave_run (allowed) with upstream work implied by decision.
      const runLines = audit
        .trim()
        .split("\n")
        .filter((line) => line.includes('"event":"weave_run"') || line.includes('"event": "weave_run"'));
      const allowedRuns = runLines.filter(
        (line) => line.includes('"decision":"allowed"') || line.includes('"decision": "allowed"'),
      );
      assert.equal(allowedRuns.length, 1, audit);

      // Tampered signature → denied.
      const tampered: ApprovalReceipt = {
        ...receipt,
        signature: `${PLANTED_SIG_PREFIX}${"ab".repeat(28)}`,
      };
      const badGate = await client.gate({
        script: SOURCE,
        tools: CLOSE_TOOLS,
        approvalReceipt: tampered,
      });
      assert.equal(badGate.allowed, false);
      assertNoSignatureLeak(JSON.stringify(badGate), tampered.signature!);
      assertNoSignatureLeak(JSON.stringify(badGate), signature);

      try {
        await client.run({
          source: SOURCE,
          tools: CLOSE_TOOLS,
          approvalReceipt: tampered,
        });
        assert.fail("expected WeaveToolError for tampered receipt");
      } catch (err) {
        assert.ok(err instanceof WeaveToolError);
        assertNoSignatureLeak(err.message, tampered.signature!);
        assertNoSignatureLeak(err.message, signature);
        if (err.stack) {
          assertNoSignatureLeak(err.stack, tampered.signature!);
        }
      }

      // Expired receipt.
      const expired = mintFor(planHash, { expiresAt: "2020-01-01T00:00:00Z" });
      const expiredGate = await client.gate({
        script: SOURCE,
        tools: CLOSE_TOOLS,
        approvalReceipt: expired,
      });
      assert.equal(expiredGate.allowed, false);
      assertNoSignatureLeak(JSON.stringify(expiredGate), expired.signature!);

      // Wrong plan_hash (valid HMAC for forged hash).
      const forged = mintFor(planHash, { planHash: "0".repeat(64) });
      const wrongHash = await client.gate({
        script: SOURCE,
        tools: CLOSE_TOOLS,
        approvalReceipt: forged,
      });
      assert.equal(wrongHash.allowed, false);
      assertNoSignatureLeak(JSON.stringify(wrongHash), forged.signature!);

      // Final audit must never contain any receipt signature we minted.
      const finalAudit = readFileSync(server.auditPath, "utf8");
      for (const sig of [signature, tampered.signature!, expired.signature!, forged.signature!]) {
        assertNoSignatureLeak(finalAudit, sig);
      }
    } finally {
      await client.close().catch(() => undefined);
      await stopServer(server);
    }
  });

  it("hard deny (forbid_writes) is never bypassed by a valid receipt", async (t) => {
    if (!ready) {
      t.skip(skipReason || "weave-mcp binary unavailable");
      return;
    }

    const server = await startApprovalServer({
      require_approval_for_effects: ["irreversible"],
      forbid_writes: true,
    });
    const client = new WeaveClient({
      url: server.url,
      clientInfo: { name: "sdk-approval-hard-deny", version: "0" },
    });

    try {
      await client.initialize();
      const gated = await client.gate({ script: SOURCE, tools: CLOSE_TOOLS });
      const receipt = mintFor(gated.plan_hash);
      const stillDenied = await client.gate({
        script: SOURCE,
        tools: CLOSE_TOOLS,
        approvalReceipt: receipt,
      });
      assert.equal(stillDenied.allowed, false);
      assert.ok(
        stillDenied.violations.some((v) => v.includes("may_write") || v.includes("forbid")),
        JSON.stringify(stillDenied.violations),
      );
      assertNoSignatureLeak(JSON.stringify(stillDenied), receipt.signature!);

      try {
        await client.run({
          source: SOURCE,
          tools: CLOSE_TOOLS,
          approvalReceipt: receipt,
        });
        assert.fail("expected hard denial");
      } catch (err) {
        assert.ok(err instanceof WeaveToolError);
        assertNoSignatureLeak(err.message, receipt.signature!);
      }

      const audit = readFileSync(server.auditPath, "utf8");
      assertNoSignatureLeak(audit, receipt.signature!);
      // No allowed weave_run.
      assert.equal(
        audit.split("\n").filter((l) => l.includes('"decision":"allowed"') && l.includes("weave_run"))
          .length,
        0,
      );
    } finally {
      await client.close().catch(() => undefined);
      await stopServer(server);
    }
  });
});
