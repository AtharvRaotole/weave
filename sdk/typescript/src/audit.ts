/**
 * Tamper-evident SHA-256 audit hash-chain verification.
 *
 * Byte-for-byte parity with Rust `weave::governance` / Python
 * `weave.governance` (`AUDIT_CHAIN_GENESIS_HASH`, `compute_audit_entry_hash`,
 * `verify_audit_chain_lines` / `verify_audit_log`). Zero runtime dependencies
 * (`node:crypto`, `node:fs` only). Failure reasons never echo raw line bytes,
 * field values, or secrets.
 */

import { createHash } from "node:crypto";
import fs from "node:fs";
import { canonicalJson, parseRfc3339Secs } from "./receipt.js";

/** Genesis `prev_hash` for the first audit entry (`seq === 1`). */
export const AUDIT_CHAIN_GENESIS_HASH =
  "sha256:0000000000000000000000000000000000000000000000000000000000000000";

const MAX_LINE_BYTES = 1_048_576;
const DECISIONS = new Set(["allowed", "denied", "error"]);

export interface AuditChainAnchor {
  seq: number;
  hash: string;
}

export interface VerifyAuditChainOptions {
  expectedHead?: string;
  anchor?: AuditChainAnchor;
}

export interface AuditChainResult {
  valid: boolean;
  totalEvents: number;
  allowed: number;
  denied: number;
  error: number;
  chainHead: string | null;
  chainLastSeq: number;
  anchorVerified: boolean | null;
  expectedHeadVerified: boolean | null;
  failureLine: number | null;
  failureReason: string | null;
}

/** True when `s` is exactly `sha256:` + 64 lowercase hex digits. */
export function isAuditChainHash(s: unknown): s is string {
  if (typeof s !== "string" || !s.startsWith("sha256:")) return false;
  const hex = s.slice(7);
  if (hex.length !== 64) return false;
  for (let i = 0; i < hex.length; i++) {
    const c = hex.charCodeAt(i);
    const isDigit = c >= 0x30 && c <= 0x39;
    const isLower = c >= 0x61 && c <= 0x66;
    if (!isDigit && !isLower) return false;
  }
  return true;
}

/**
 * Canonical SHA-256 digest of an audit event object, excluding `"entry_hash"`.
 * Format: `"sha256:<64 lowercase hex>"`.
 */
export function computeAuditEntryHash(entry: Record<string, unknown>): string {
  if (entry === null || typeof entry !== "object" || Array.isArray(entry)) {
    throw new Error("entry must be a JSON object");
  }
  const view: Record<string, unknown> = {};
  for (const key of Object.keys(entry)) {
    if (key === "entry_hash") continue;
    view[key] = entry[key];
  }
  const bytes = Buffer.from(canonicalJson(view), "utf8");
  const digest = createHash("sha256").update(bytes).digest("hex");
  return `sha256:${digest}`;
}

function fail(opts: {
  line: number | null;
  reason: string;
  totalEvents?: number;
  allowed?: number;
  denied?: number;
  error?: number;
  chainHead?: string | null;
  chainLastSeq?: number;
  anchorVerified?: boolean | null;
  expectedHeadVerified?: boolean | null;
}): AuditChainResult {
  return {
    valid: false,
    totalEvents: opts.totalEvents ?? 0,
    allowed: opts.allowed ?? 0,
    denied: opts.denied ?? 0,
    error: opts.error ?? 0,
    chainHead: opts.chainHead ?? null,
    chainLastSeq: opts.chainLastSeq ?? 0,
    anchorVerified: opts.anchorVerified ?? null,
    expectedHeadVerified: opts.expectedHeadVerified ?? null,
    failureLine: opts.line,
    failureReason: opts.reason,
  };
}

function ok(opts: {
  totalEvents: number;
  allowed: number;
  denied: number;
  error: number;
  chainHead: string;
  chainLastSeq: number;
  anchorVerified: boolean | null;
  expectedHeadVerified: boolean | null;
}): AuditChainResult {
  return {
    valid: true,
    totalEvents: opts.totalEvents,
    allowed: opts.allowed,
    denied: opts.denied,
    error: opts.error,
    chainHead: opts.chainHead,
    chainLastSeq: opts.chainLastSeq,
    anchorVerified: opts.anchorVerified,
    expectedHeadVerified: opts.expectedHeadVerified,
    failureLine: null,
    failureReason: null,
  };
}

function isBlank(text: string): boolean {
  for (let i = 0; i < text.length; i++) {
    const c = text.charCodeAt(i);
    if (!(c === 0x20 || (c >= 0x09 && c <= 0x0d))) return false;
  }
  return true;
}

function isSafeSeqInteger(value: unknown): value is number {
  return (
    typeof value === "number" &&
    Number.isInteger(value) &&
    Number.isSafeInteger(value) &&
    value >= 1
  );
}

/**
 * Verify a SHA-256 hash-chained weave-mcp audit JSONL sequence.
 * Failure reasons never echo raw contents.
 */
export function verifyAuditChainLines(
  lines: Iterable<string>,
  options: VerifyAuditChainOptions = {},
): AuditChainResult {
  const expectedHead = options.expectedHead;
  if (expectedHead !== undefined && !isAuditChainHash(expectedHead)) {
    return fail({
      line: null,
      reason:
        "malformed expectedHead (expected sha256: followed by 64 lowercase hex digits)",
    });
  }

  let anchorSeq: number | undefined;
  let anchorHash: string | undefined;
  if (options.anchor !== undefined) {
    const { seq, hash } = options.anchor;
    if (!isSafeSeqInteger(seq)) {
      return fail({
        line: null,
        reason: "malformed anchor seq (expected safe integer >= 1)",
      });
    }
    if (!isAuditChainHash(hash)) {
      return fail({
        line: null,
        reason:
          "malformed anchor hash (expected sha256: followed by 64 lowercase hex digits)",
      });
    }
    anchorSeq = seq;
    anchorHash = hash;
  }

  let expectedSeq = 1;
  let expectedPrev = AUDIT_CHAIN_GENESIS_HASH;
  let totalEvents = 0;
  let allowed = 0;
  let denied = 0;
  let error = 0;
  let lastSeq = 0;
  let chainHead = AUDIT_CHAIN_GENESIS_HASH;
  let anchorSeen = false;
  let lineNo = 0;

  for (const raw of lines) {
    lineNo += 1;
    if (typeof raw !== "string") {
      return fail({
        line: lineNo,
        reason: `audit chain line ${lineNo}: expected string line`,
        totalEvents,
        allowed,
        denied,
        error,
        chainHead: totalEvents ? chainHead : null,
        chainLastSeq: lastSeq,
      });
    }
    let text = raw;
    if (text.endsWith("\n")) text = text.slice(0, -1);
    if (text.endsWith("\r")) text = text.slice(0, -1);

    if (isBlank(text)) {
      return fail({
        line: lineNo,
        reason: `audit chain line ${lineNo}: blank line in chained audit log`,
        totalEvents,
        allowed,
        denied,
        error,
        chainHead: totalEvents ? chainHead : null,
        chainLastSeq: lastSeq,
      });
    }

    let value: unknown;
    try {
      value = JSON.parse(text);
    } catch {
      return fail({
        line: lineNo,
        reason: `audit chain line ${lineNo}: malformed JSON`,
        totalEvents,
        allowed,
        denied,
        error,
        chainHead: totalEvents ? chainHead : null,
        chainLastSeq: lastSeq,
      });
    }
    if (
      value === null ||
      typeof value !== "object" ||
      Array.isArray(value)
    ) {
      return fail({
        line: lineNo,
        reason: `audit chain line ${lineNo}: expected a JSON object`,
        totalEvents,
        allowed,
        denied,
        error,
        chainHead: totalEvents ? chainHead : null,
        chainLastSeq: lastSeq,
      });
    }
    const obj = value as Record<string, unknown>;

    const ts = obj["ts"];
    if (typeof ts !== "string" || parseRfc3339Secs(ts) === null) {
      return fail({
        line: lineNo,
        reason: `audit chain line ${lineNo}: invalid ts timestamp`,
        totalEvents,
        allowed,
        denied,
        error,
        chainHead: totalEvents ? chainHead : null,
        chainLastSeq: lastSeq,
      });
    }

    const decision = obj["decision"];
    if (typeof decision !== "string" || !DECISIONS.has(decision)) {
      return fail({
        line: lineNo,
        reason: `audit chain line ${lineNo}: invalid decision`,
        totalEvents,
        allowed,
        denied,
        error,
        chainHead: totalEvents ? chainHead : null,
        chainLastSeq: lastSeq,
      });
    }

    const seq = obj["seq"];
    if (
      typeof seq !== "number" ||
      !Number.isInteger(seq) ||
      !Number.isSafeInteger(seq)
    ) {
      return fail({
        line: lineNo,
        reason: `audit chain line ${lineNo}: missing or wrong-typed seq`,
        totalEvents,
        allowed,
        denied,
        error,
        chainHead: totalEvents ? chainHead : null,
        chainLastSeq: lastSeq,
      });
    }
    if (seq !== expectedSeq) {
      return fail({
        line: lineNo,
        reason: `audit chain line ${lineNo}: seq mismatch`,
        totalEvents,
        allowed,
        denied,
        error,
        chainHead: totalEvents ? chainHead : null,
        chainLastSeq: lastSeq,
      });
    }

    const prevHash = obj["prev_hash"];
    if (typeof prevHash !== "string") {
      return fail({
        line: lineNo,
        reason: `audit chain line ${lineNo}: missing or wrong-typed prev_hash`,
        totalEvents,
        allowed,
        denied,
        error,
        chainHead: totalEvents ? chainHead : null,
        chainLastSeq: lastSeq,
      });
    }
    if (!isAuditChainHash(prevHash)) {
      return fail({
        line: lineNo,
        reason: `audit chain line ${lineNo}: malformed sha256 hash format`,
        totalEvents,
        allowed,
        denied,
        error,
        chainHead: totalEvents ? chainHead : null,
        chainLastSeq: lastSeq,
      });
    }
    if (prevHash !== expectedPrev) {
      return fail({
        line: lineNo,
        reason: `audit chain line ${lineNo}: prev_hash mismatch`,
        totalEvents,
        allowed,
        denied,
        error,
        chainHead: totalEvents ? chainHead : null,
        chainLastSeq: lastSeq,
      });
    }

    const entryHash = obj["entry_hash"];
    if (typeof entryHash !== "string") {
      return fail({
        line: lineNo,
        reason: `audit chain line ${lineNo}: missing or wrong-typed entry_hash`,
        totalEvents,
        allowed,
        denied,
        error,
        chainHead: totalEvents ? chainHead : null,
        chainLastSeq: lastSeq,
      });
    }
    if (!isAuditChainHash(entryHash)) {
      return fail({
        line: lineNo,
        reason: `audit chain line ${lineNo}: malformed sha256 hash format`,
        totalEvents,
        allowed,
        denied,
        error,
        chainHead: totalEvents ? chainHead : null,
        chainLastSeq: lastSeq,
      });
    }

    let computed: string;
    try {
      computed = computeAuditEntryHash(obj);
    } catch {
      return fail({
        line: lineNo,
        reason: `audit chain line ${lineNo}: failed to canonicalize entry`,
        totalEvents,
        allowed,
        denied,
        error,
        chainHead: totalEvents ? chainHead : null,
        chainLastSeq: lastSeq,
      });
    }
    if (computed !== entryHash) {
      return fail({
        line: lineNo,
        reason: `audit chain line ${lineNo}: entry_hash mismatch`,
        totalEvents,
        allowed,
        denied,
        error,
        chainHead: totalEvents ? chainHead : null,
        chainLastSeq: lastSeq,
      });
    }

    if (anchorSeq !== undefined && expectedSeq === anchorSeq) {
      if (entryHash !== anchorHash) {
        return fail({
          line: lineNo,
          reason: `audit chain line ${lineNo}: anchor hash mismatch`,
          totalEvents,
          allowed,
          denied,
          error,
          chainHead: totalEvents ? chainHead : null,
          chainLastSeq: lastSeq,
        });
      }
      anchorSeen = true;
    }

    totalEvents += 1;
    if (decision === "allowed") allowed += 1;
    else if (decision === "denied") denied += 1;
    else error += 1;

    lastSeq = expectedSeq;
    chainHead = entryHash;
    expectedPrev = entryHash;
    if (expectedSeq >= Number.MAX_SAFE_INTEGER) {
      return fail({
        line: lineNo,
        reason: `audit chain line ${lineNo}: seq overflow`,
        totalEvents,
        allowed,
        denied,
        error,
        chainHead,
        chainLastSeq: lastSeq,
      });
    }
    expectedSeq += 1;
  }

  if (anchorSeq !== undefined && !anchorSeen) {
    return fail({
      line: null,
      reason: "audit log does not reach anchor seq",
      totalEvents,
      allowed,
      denied,
      error,
      chainHead: totalEvents ? chainHead : AUDIT_CHAIN_GENESIS_HASH,
      chainLastSeq: lastSeq,
      anchorVerified: false,
    });
  }

  if (expectedHead !== undefined && chainHead !== expectedHead) {
    return fail({
      line: null,
      reason: "audit chain head mismatch",
      totalEvents,
      allowed,
      denied,
      error,
      chainHead,
      chainLastSeq: lastSeq,
      anchorVerified: anchorSeq !== undefined ? true : null,
      expectedHeadVerified: false,
    });
  }

  return ok({
    totalEvents,
    allowed,
    denied,
    error,
    chainHead,
    chainLastSeq: lastSeq,
    anchorVerified: anchorSeq !== undefined ? true : null,
    expectedHeadVerified: expectedHead !== undefined ? true : null,
  });
}

function openRegularAuditFile(path: string): number {
  const flags =
    fs.constants.O_RDONLY |
    (fs.constants.O_NONBLOCK !== undefined ? fs.constants.O_NONBLOCK : 0);
  let fd: number;
  try {
    fd = fs.openSync(path, flags);
  } catch {
    throw new Error("audit log is unreadable");
  }
  try {
    const st = fs.fstatSync(fd);
    if (st.isDirectory()) {
      fs.closeSync(fd);
      throw new Error("audit log is a directory");
    }
    if (!st.isFile()) {
      fs.closeSync(fd);
      throw new Error("audit log is not a regular file");
    }
    return fd;
  } catch (err) {
    try {
      fs.closeSync(fd);
    } catch {
      // ignore
    }
    throw err;
  }
}

/**
 * Read JSONL lines with a 1 MiB per-line cap. Rejects truncated trailing
 * content (no final newline). Yields line bytes without the trailing `\n`.
 */
function* readBoundedLines(fd: number): Generator<string, void, unknown> {
  const bufChunks: Buffer[] = [];
  let bufLen = 0;
  let lineNo = 0;
  const scratch = Buffer.alloc(64 * 1024);

  for (;;) {
    const n = fs.readSync(fd, scratch, 0, scratch.length, null);
    if (n === 0) break;
    let start = 0;
    for (let i = 0; i < n; i++) {
      if (scratch[i] === 0x0a) {
        lineNo += 1;
        const piece = scratch.subarray(start, i);
        let line: Buffer;
        if (bufLen === 0) {
          line = Buffer.from(piece);
        } else {
          line = Buffer.concat([...bufChunks, piece], bufLen + piece.length);
          bufChunks.length = 0;
          bufLen = 0;
        }
        if (line.length > MAX_LINE_BYTES) {
          throw new Error(
            `audit chain line ${lineNo}: line exceeds ${MAX_LINE_BYTES} byte limit`,
          );
        }
        yield line.toString("utf8");
        start = i + 1;
      }
    }
    const rem = scratch.subarray(start, n);
    if (rem.length > 0) {
      if (bufLen + rem.length > MAX_LINE_BYTES) {
        lineNo += 1;
        throw new Error(
          `audit chain line ${lineNo}: line exceeds ${MAX_LINE_BYTES} byte limit`,
        );
      }
      bufChunks.push(Buffer.from(rem));
      bufLen += rem.length;
    }
  }

  if (bufLen > 0) {
    lineNo += 1;
    if (bufLen > MAX_LINE_BYTES) {
      throw new Error(
        `audit chain line ${lineNo}: line exceeds ${MAX_LINE_BYTES} byte limit`,
      );
    }
    throw new Error(`audit chain line ${lineNo}: truncated line`);
  }
}

/**
 * Stream-verify a weave-mcp audit JSONL file (constant memory, 1 MiB/line).
 * Rejects non-regular files safely on Unix (`O_RDONLY|O_NONBLOCK` + `isFile()`).
 */
export function verifyAuditLog(
  path: string,
  options: VerifyAuditChainOptions = {},
): AuditChainResult {
  let fd: number;
  try {
    fd = openRegularAuditFile(path);
  } catch (err) {
    const msg = err instanceof Error ? err.message : "audit log is unreadable";
    return fail({ line: null, reason: msg });
  }
  try {
    try {
      return verifyAuditChainLines(readBoundedLines(fd), options);
    } catch (err) {
      const msg =
        err instanceof Error ? err.message : "audit log read error";
      if (msg.startsWith("audit chain line ")) {
        return fail({ line: null, reason: msg });
      }
      return fail({ line: null, reason: "audit log read error" });
    }
  } finally {
    try {
      fs.closeSync(fd);
    } catch {
      // ignore
    }
  }
}
