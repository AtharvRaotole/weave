import assert from "node:assert/strict";
import { inspect } from "node:util";
import { describe, it } from "node:test";
import {
  WeaveAuthError,
  WeaveHttpError,
  WeaveProtocolError,
  WeaveTimeoutError,
  WeaveToolError,
  redactSecrets,
  redactValue,
  sanitizeCause,
} from "../../src/errors.js";

const TOKEN = "tok_LIVE_should_never_leak_anywhere";

/** Assert `needle` is absent from every common serialization of `err`. */
function assertSecretAbsent(err: Error, needle: string): void {
  assert.equal(err.message.includes(needle), false, `message leaked: ${err.message}`);
  if (err.stack) {
    assert.equal(err.stack.includes(needle), false, `stack leaked: ${err.stack}`);
  }
  assert.equal(JSON.stringify(err).includes(needle), false, `JSON.stringify leaked`);
  assert.equal(inspect(err, { depth: 10, showHidden: true }).includes(needle), false, `util.inspect leaked`);

  let cause: unknown = (err as Error & { cause?: unknown }).cause;
  const seen = new Set<unknown>();
  while (cause !== undefined && cause !== null && !seen.has(cause)) {
    seen.add(cause);
    if (typeof cause === "string") {
      assert.equal(cause.includes(needle), false, `string cause leaked`);
      break;
    }
    if (cause instanceof Error) {
      assert.equal(cause.message.includes(needle), false, `cause.message leaked`);
      if (cause.stack) {
        assert.equal(cause.stack.includes(needle), false, `cause.stack leaked`);
      }
      assert.equal(inspect(cause, { depth: 10 }).includes(needle), false, `cause inspect leaked`);
      cause = (cause as Error & { cause?: unknown }).cause;
      continue;
    }
    assert.equal(JSON.stringify(cause).includes(needle), false, `object cause leaked`);
    break;
  }
}

describe("redactSecrets", () => {
  it("redacts an explicit secret and Authorization headers", () => {
    const secret = "super-secret-token-value";
    const text = `Authorization: Bearer ${secret}; also Bearer ${secret} in body`;
    const out = redactSecrets(text, [secret]);
    assert.equal(out.includes(secret), false);
    assert.match(out, /\[REDACTED\]/);
  });

  it("redacts Bearer tokens even without an explicit secrets list", () => {
    const out = redactSecrets("got Bearer abc.def-ghi_jkl");
    assert.equal(out.includes("abc.def-ghi_jkl"), false);
  });
});

describe("redactValue / sanitizeCause", () => {
  it("redacts nested rpcData and handles cycles", () => {
    const cycle: Record<string, unknown> = { token: TOKEN, nested: { auth: `Bearer ${TOKEN}` } };
    cycle["self"] = cycle;
    const redacted = redactValue(cycle, [TOKEN]) as Record<string, unknown>;
    assert.equal(JSON.stringify(redacted).includes(TOKEN), false);
    assert.equal(redacted["self"], "[Circular]");
    assert.equal(redacted["token"], "[REDACTED]");
  });

  it("sanitizes nested Error cause chains", () => {
    const inner = new Error(`inner boom with ${TOKEN}`);
    inner.name = `Name-${TOKEN}`;
    const mid = new Error(`mid ${TOKEN}`);
    (mid as Error & { cause?: unknown }).cause = inner;
    const outer = sanitizeCause(mid, [TOKEN]) as Error;
    assert.equal(outer.message.includes(TOKEN), false);
    assert.equal((outer.cause as Error).message.includes(TOKEN), false);
    assert.equal((outer.cause as Error).name.includes(TOKEN), false);
  });
});

describe("WeaveHttpError", () => {
  it("marks unknown Mcp-Session-Id 404 as sessionExpired", () => {
    const err = new WeaveHttpError(404, '{"error":"unknown or expired Mcp-Session-Id"}');
    assert.equal(err.sessionExpired, true);
    assert.equal(err.status, 404);
  });

  it("does not mark unrelated 404 as sessionExpired", () => {
    const err = new WeaveHttpError(404, '{"error":"not found"}');
    assert.equal(err.sessionExpired, false);
  });

  it("never echoes the bearer token in the message", () => {
    const err = new WeaveHttpError(
      401,
      `unauthorized token was ${TOKEN}`,
      "Authentication failed",
      { secrets: [TOKEN] },
    );
    assertSecretAbsent(err, TOKEN);
    assert.equal(err.body.includes(TOKEN), false);
  });
});

describe("WeaveAuthError", () => {
  it("uses WEAVE_AUTH_ERROR code", () => {
    const err = new WeaveAuthError(401, '{"error":"unauthorized"}');
    assert.equal(err.code, "WEAVE_AUTH_ERROR");
    assert.equal(err.status, 401);
  });
});

describe("WeaveToolError", () => {
  it("redacts secrets from tool content", () => {
    const err = new WeaveToolError("weave_run", `boom ${TOKEN}`, { secrets: [TOKEN] });
    assertSecretAbsent(err, TOKEN);
    assert.equal(err.content.includes(TOKEN), false);
  });
});

describe("WeaveProtocolError secret hygiene", () => {
  it("redacts bearer tokens from rpcData", () => {
    const err = new WeaveProtocolError(`rpc failed with ${TOKEN}`, {
      rpcCode: -32000,
      rpcData: {
        hint: `retry with Authorization: Bearer ${TOKEN}`,
        nested: [{ token: TOKEN }, TOKEN],
      },
      secrets: [TOKEN],
    });
    assertSecretAbsent(err, TOKEN);
    assert.equal(JSON.stringify(err.rpcData).includes(TOKEN), false);
    assert.deepEqual(err.rpcData, {
      hint: "retry with Authorization: Bearer [REDACTED]",
      nested: [{ token: "[REDACTED]" }, "[REDACTED]"],
    });
  });

  it("sanitizes cause chains so tokens never survive inspect/JSON", () => {
    const deep = new Error(`deep cause ${TOKEN}`);
    const mid = new Error(`mid cause Bearer ${TOKEN}`);
    (mid as Error & { cause?: unknown }).cause = deep;
    const err = new WeaveTimeoutError(50, { cause: mid, secrets: [TOKEN] });
    assertSecretAbsent(err, TOKEN);
    const cause = err.cause as Error;
    assert.ok(cause instanceof Error);
    assert.equal(cause.message.includes(TOKEN), false);
    assert.equal((cause.cause as Error).message.includes(TOKEN), false);
  });
});
