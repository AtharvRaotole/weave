import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  WeaveAuthError,
  WeaveHttpError,
  WeaveToolError,
  redactSecrets,
} from "../../src/errors.js";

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
    const token = "tok_LIVE_should_never_leak";
    const err = new WeaveHttpError(
      401,
      `unauthorized token was ${token}`,
      "Authentication failed",
      { secrets: [token] },
    );
    assert.equal(err.message.includes(token), false);
    assert.equal(err.body.includes(token), false);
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
    const token = "secret-from-tool";
    const err = new WeaveToolError("weave_run", `boom ${token}`, { secrets: [token] });
    assert.equal(err.message.includes(token), false);
    assert.equal(err.content.includes(token), false);
  });
});
