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

/** Max bytes for a head-anchor file (parity with Rust `MAX_HEAD_ANCHOR_BYTES`). */
export const MAX_HEAD_ANCHOR_BYTES = 4096;

/**
 * Max bytes per checkpoint JSONL line (exclusive of trailing newline).
 * Checkpoint files are streamed with this per-line bound only — there is no
 * whole-file size cap.
 */
export const MAX_CHECKPOINT_LINE_BYTES = 64 * 1024;

const MAX_LINE_BYTES = 1_048_576;
const DECISIONS = new Set(["allowed", "denied", "error"]);
const U64_MAX = 18446744073709551615n;
const U64_TOKEN_RE = /^(?:0|[1-9][0-9]*)$/;
const UTF8_BOM = [0xef, 0xbb, 0xbf] as const;
// ignoreBOM: true keeps a leading EF BB BF in the decoded string so BOM-prefixed
// inputs fail closed (parity with Rust/Python). Callers must reject BOM bytes first.
const UTF8_FATAL = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });

export interface AuditChainAnchor {
  seq: number;
  hash: string;
}

/** One external anchor pin: chain `seq` + verified `entry_hash` / head. */
export type AuditAnchor = AuditChainAnchor;

export interface VerifyAuditChainOptions {
  expectedHead?: string;
  /** Legacy single mid-chain pin (`seq >= 1`). */
  anchor?: AuditChainAnchor;
  /** Path to a head-anchor JSON file (loaded via hardened bounded reads). */
  headAnchorPath?: string;
  /** Path to a checkpoint-anchor JSONL file. */
  checkpointPath?: string;
  /** In-memory head pin; `seq` may be `0` (empty-log / genesis). */
  headAnchor?: AuditChainAnchor;
  /** In-memory checkpoint pins (`seq >= 1`, strictly increasing). */
  checkpoints?: AuditChainAnchor[];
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

/** True when `s` contains a lone UTF-16 surrogate (not a valid pair). */
function containsLoneSurrogate(s: string): boolean {
  for (let i = 0; i < s.length; i++) {
    const c = s.charCodeAt(i);
    if (c >= 0xd800 && c <= 0xdbff) {
      if (i + 1 >= s.length) return true;
      const next = s.charCodeAt(i + 1);
      if (next < 0xdc00 || next > 0xdfff) return true;
      i += 1;
    } else if (c >= 0xdc00 && c <= 0xdfff) {
      return true;
    }
  }
  return false;
}

/** Reject lone surrogates in string keys/values (parity with Rust/Python UTF-8). */
function assertNoLoneSurrogates(value: unknown): void {
  if (typeof value === "string") {
    if (containsLoneSurrogate(value)) {
      throw new Error("lone UTF-16 surrogate");
    }
    return;
  }
  if (Array.isArray(value)) {
    for (const item of value) assertNoLoneSurrogates(item);
    return;
  }
  if (value !== null && typeof value === "object") {
    for (const key of Object.keys(value as Record<string, unknown>)) {
      if (containsLoneSurrogate(key)) {
        throw new Error("lone UTF-16 surrogate");
      }
      assertNoLoneSurrogates((value as Record<string, unknown>)[key]);
    }
  }
}

/** Skip JSON whitespace; return next index. */
function skipJsonWs(s: string, i: number): number {
  while (i < s.length) {
    const c = s.charCodeAt(i);
    if (c === 0x20 || c === 0x09 || c === 0x0a || c === 0x0d) {
      i += 1;
      continue;
    }
    break;
  }
  return i;
}

/**
 * Read a JSON string literal starting at `i` (must be `"`). Returns end index
 * exclusive and the raw quoted token (including quotes).
 */
function readJsonStringToken(
  s: string,
  i: number,
): { end: number; raw: string } | null {
  if (s.charCodeAt(i) !== 0x22) return null;
  let j = i + 1;
  while (j < s.length) {
    const c = s.charCodeAt(j);
    if (c === 0x5c) {
      // Escape: skip backslash + next code unit (sufficient for scanning).
      j += 2;
      continue;
    }
    if (c === 0x22) {
      j += 1;
      return { end: j, raw: s.slice(i, j) };
    }
    j += 1;
  }
  return null;
}

/**
 * Skip one JSON value starting at `i`. Returns end index exclusive, or null.
 * Tracks nesting so nested `"seq"` keys are ignored by the top-level walker.
 */
function skipJsonValue(s: string, i: number): number | null {
  i = skipJsonWs(s, i);
  if (i >= s.length) return null;
  const c = s.charCodeAt(i);
  if (c === 0x22) {
    // string
    const tok = readJsonStringToken(s, i);
    return tok ? tok.end : null;
  }
  if (c === 0x7b) {
    // object `{`
    let depth = 1;
    let j = i + 1;
    while (j < s.length && depth > 0) {
      const ch = s.charCodeAt(j);
      if (ch === 0x22) {
        const tok = readJsonStringToken(s, j);
        if (!tok) return null;
        j = tok.end;
        continue;
      }
      if (ch === 0x7b) depth += 1;
      else if (ch === 0x7d) depth -= 1;
      j += 1;
    }
    return depth === 0 ? j : null;
  }
  if (c === 0x5b) {
    // array `[`
    let depth = 1;
    let j = i + 1;
    while (j < s.length && depth > 0) {
      const ch = s.charCodeAt(j);
      if (ch === 0x22) {
        const tok = readJsonStringToken(s, j);
        if (!tok) return null;
        j = tok.end;
        continue;
      }
      if (ch === 0x5b) depth += 1;
      else if (ch === 0x5d) depth -= 1;
      j += 1;
    }
    return depth === 0 ? j : null;
  }
  // number / true / false / null — consume until structural delimiter
  let j = i;
  while (j < s.length) {
    const ch = s.charCodeAt(j);
    if (
      ch === 0x2c || // ,
      ch === 0x7d || // }
      ch === 0x5d || // ]
      ch === 0x20 ||
      ch === 0x09 ||
      ch === 0x0a ||
      ch === 0x0d
    ) {
      break;
    }
    j += 1;
  }
  return j > i ? j : null;
}

/**
 * Extract the raw value token of the last top-level `"seq"` key (JSON.parse
 * last-wins semantics). Decodes unicode-escaped keys via `JSON.parse`.
 * Returns null when no top-level seq key is present or the line is not an object.
 */
function lastTopLevelSeqRawToken(line: string): string | null {
  let i = skipJsonWs(line, 0);
  if (line.charCodeAt(i) !== 0x7b) return null;
  i += 1;
  let lastSeq: string | null = null;
  i = skipJsonWs(line, i);
  if (line.charCodeAt(i) === 0x7d) return null;

  while (i < line.length) {
    i = skipJsonWs(line, i);
    if (line.charCodeAt(i) === 0x7d) break;
    const keyTok = readJsonStringToken(line, i);
    if (!keyTok) return null;
    let key: string;
    try {
      key = JSON.parse(keyTok.raw) as string;
    } catch {
      return null;
    }
    i = skipJsonWs(line, keyTok.end);
    if (line.charCodeAt(i) !== 0x3a) return null; // :
    i += 1;
    i = skipJsonWs(line, i);
    const valueStart = i;
    const valueEnd = skipJsonValue(line, i);
    if (valueEnd === null) return null;
    if (key === "seq") {
      lastSeq = line.slice(valueStart, valueEnd).trim();
    }
    i = skipJsonWs(line, valueEnd);
    if (line.charCodeAt(i) === 0x2c) {
      i += 1;
      continue;
    }
    if (line.charCodeAt(i) === 0x7d) break;
    // Unexpected token
    return null;
  }
  return lastSeq;
}

/**
 * True when the raw JSON line encodes top-level `"seq"` as a strict integer
 * token (`0` or `[1-9][0-9]*`). Rejects `1.0` / `1e0` / negatives which
 * `JSON.parse` would coerce in JavaScript.
 */
function rawSeqIsStrictInteger(line: string): boolean {
  const token = lastTopLevelSeqRawToken(line);
  if (token === null) return false;
  return /^(?:0|[1-9][0-9]*)$/.test(token);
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
  assertNoLoneSurrogates(view);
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

function hasOwn(obj: object, key: string): boolean {
  return Object.prototype.hasOwnProperty.call(obj, key);
}

function isSafeSeqInteger(value: unknown, min: number): value is number {
  return (
    typeof value === "number" &&
    Number.isInteger(value) &&
    Number.isSafeInteger(value) &&
    value >= min
  );
}

function isAsciiWhitespaceOnly(text: string): boolean {
  for (let i = 0; i < text.length; i++) {
    const c = text.charCodeAt(i);
    // ASCII whitespace: space, tab, LF, VT, FF, CR
    if (!(c === 0x20 || (c >= 0x09 && c <= 0x0d))) return false;
  }
  return true;
}

function anchorFail(message: string): never {
  throw new Error(message);
}

/** Serialize one anchor record as compact JSON (canonical writer form). */
export function formatAuditAnchor(seq: number, hash: string): string {
  return `{"seq":${seq},"hash":"${hash}"}`;
}

function skipAnchorWs(bytes: Uint8Array, i: number): number {
  while (i < bytes.length) {
    const b = bytes[i]!;
    if (b === 0x20 || b === 0x09 || b === 0x0a || b === 0x0d) {
      i += 1;
      continue;
    }
    break;
  }
  return i;
}

function readAnchorJsonString(
  bytes: Uint8Array,
  i: number,
): { value: string; end: number } {
  if (i >= bytes.length || bytes[i] !== 0x22) {
    anchorFail("malformed anchor JSON");
  }
  let j = i + 1;
  let out = "";
  while (j < bytes.length) {
    const b = bytes[j]!;
    if (b === 0x5c) {
      j += 1;
      if (j >= bytes.length) anchorFail("malformed anchor JSON");
      const esc = bytes[j]!;
      if (esc === 0x22 || esc === 0x5c || esc === 0x2f) {
        out += String.fromCharCode(esc);
      } else if (esc === 0x62) {
        out += "\b";
      } else if (esc === 0x66) {
        out += "\f";
      } else if (esc === 0x6e) {
        out += "\n";
      } else if (esc === 0x72) {
        out += "\r";
      } else if (esc === 0x74) {
        out += "\t";
      } else if (esc === 0x75) {
        if (j + 4 >= bytes.length) anchorFail("malformed anchor JSON");
        const hex = String.fromCharCode(
          bytes[j + 1]!,
          bytes[j + 2]!,
          bytes[j + 3]!,
          bytes[j + 4]!,
        );
        if (!/^[0-9a-fA-F]{4}$/.test(hex)) anchorFail("malformed anchor JSON");
        const code = Number.parseInt(hex, 16);
        // Reject lone surrogates (parity with Rust `char::from_u32`).
        if (code >= 0xd800 && code <= 0xdfff) {
          anchorFail("malformed anchor JSON");
        }
        out += String.fromCharCode(code);
        j += 4;
      } else {
        anchorFail("malformed anchor JSON");
      }
      j += 1;
      continue;
    }
    if (b === 0x22) {
      return { value: out, end: j + 1 };
    }
    if (b < 0x20) anchorFail("malformed anchor JSON");
    // Consume one UTF-8 scalar from the remaining bytes.
    const rest = bytes.subarray(j);
    let ch: string;
    try {
      ch = UTF8_FATAL.decode(rest);
    } catch {
      anchorFail("anchor file is not valid UTF-8");
    }
    if (ch.length === 0) anchorFail("anchor file is not valid UTF-8");
    // Take only the first code point (may be multi-byte UTF-8).
    const first = ch.codePointAt(0);
    if (first === undefined) anchorFail("anchor file is not valid UTF-8");
    const scalar = String.fromCodePoint(first);
    out += scalar;
    j += Buffer.byteLength(scalar, "utf8");
  }
  return anchorFail("malformed anchor JSON");
}

function readU64Token(
  bytes: Uint8Array,
  i: number,
): { value: number; end: number } {
  const malformed =
    "malformed anchor seq (expected unsigned decimal integer with no leading zeros)";
  if (i >= bytes.length) anchorFail(malformed);
  const start = i;
  let j = i;
  while (j < bytes.length) {
    const b = bytes[j]!;
    if (b < 0x30 || b > 0x39) break;
    j += 1;
  }
  if (j === start) anchorFail(malformed);
  if (j < bytes.length) {
    const next = bytes[j]!;
    if (
      next === 0x2e || // .
      next === 0x65 || // e
      next === 0x45 || // E
      next === 0x2b || // +
      next === 0x2d // -
    ) {
      anchorFail(malformed);
    }
  }
  let token: string;
  try {
    token = Buffer.from(bytes.subarray(start, j)).toString("ascii");
  } catch {
    anchorFail(malformed);
  }
  if (!U64_TOKEN_RE.test(token)) anchorFail(malformed);
  let value: bigint;
  try {
    value = BigInt(token);
  } catch {
    anchorFail(malformed);
  }
  if (value > U64_MAX) anchorFail(malformed);
  // Fail closed above Number.MAX_SAFE_INTEGER — never silently round.
  if (value > BigInt(Number.MAX_SAFE_INTEGER)) {
    anchorFail(
      "malformed anchor seq (exceeds JavaScript safe integer range)",
    );
  }
  return { value: Number(value), end: j };
}

/** Parse one `{"seq":…,"hash":…}` object (optional surrounding WS). */
export function parseAnchorObject(text: string): AuditAnchor {
  const bytes = Buffer.from(text, "utf8");
  let i = skipAnchorWs(bytes, 0);
  if (i >= bytes.length || bytes[i] !== 0x7b) {
    anchorFail("malformed anchor JSON");
  }
  i += 1;

  let seq: number | undefined;
  let hash: string | undefined;

  i = skipAnchorWs(bytes, i);
  if (i < bytes.length && bytes[i] === 0x7d) {
    anchorFail("anchor missing seq");
  }

  for (;;) {
    i = skipAnchorWs(bytes, i);
    const keyTok = readAnchorJsonString(bytes, i);
    i = skipAnchorWs(bytes, keyTok.end);
    if (i >= bytes.length || bytes[i] !== 0x3a) {
      anchorFail("malformed anchor JSON");
    }
    i = skipAnchorWs(bytes, i + 1);

    if (keyTok.value === "seq") {
      if (seq !== undefined) anchorFail("anchor has duplicate field");
      const tok = readU64Token(bytes, i);
      seq = tok.value;
      i = tok.end;
    } else if (keyTok.value === "hash") {
      if (hash !== undefined) anchorFail("anchor has duplicate field");
      const tok = readAnchorJsonString(bytes, i);
      if (!isAuditChainHash(tok.value)) {
        anchorFail(
          "malformed anchor hash (expected sha256: followed by 64 lowercase hex digits)",
        );
      }
      hash = tok.value;
      i = tok.end;
    } else {
      anchorFail("anchor has unknown field");
    }

    i = skipAnchorWs(bytes, i);
    if (i >= bytes.length) anchorFail("malformed anchor JSON");
    if (bytes[i] === 0x7d) {
      i += 1;
      break;
    }
    if (bytes[i] !== 0x2c) anchorFail("malformed anchor JSON");
    i += 1;
  }

  i = skipAnchorWs(bytes, i);
  if (i !== bytes.length) anchorFail("anchor has trailing garbage");
  if (seq === undefined) anchorFail("anchor missing seq");
  if (hash === undefined) anchorFail("anchor missing hash");
  return { seq, hash };
}

/**
 * Parse a head-anchor file body (single JSON object). Empty input fails.
 * `seq` may be `0` (empty-log / genesis pin).
 */
export function parseHeadAnchorBytes(data: Uint8Array): AuditAnchor {
  if (!(data instanceof Uint8Array)) anchorFail("malformed anchor JSON");
  if (data.byteLength > MAX_HEAD_ANCHOR_BYTES) {
    anchorFail("anchor file exceeds size limit");
  }
  if (data.byteLength === 0) anchorFail("anchor file is empty");
  if (
    data.byteLength >= 3 &&
    data[0] === UTF8_BOM[0] &&
    data[1] === UTF8_BOM[1] &&
    data[2] === UTF8_BOM[2]
  ) {
    anchorFail("anchor file must not begin with a UTF-8 BOM");
  }
  let text: string;
  try {
    text = UTF8_FATAL.decode(data);
  } catch {
    anchorFail("anchor file is not valid UTF-8");
  }
  if (containsLoneSurrogate(text)) anchorFail("malformed anchor JSON");
  return parseAnchorObject(text);
}

type CheckpointLine = { raw: Buffer; terminated: boolean };

type CheckpointBufState = { pending: Buffer; start: number };

function compactCheckpointBuf(state: CheckpointBufState): void {
  if (state.start > 0 && state.start * 2 >= state.pending.length) {
    state.pending = Buffer.from(state.pending.subarray(state.start));
    state.start = 0;
  }
}

/**
 * Pull one JSONL line from `pending`, refilling via `readChunk` as needed.
 * Uses a numeric `start` cursor so consuming a line is O(1) (no remainder copy).
 * Returns `null` at clean EOF, `"oversize"` when a line exceeds the per-line cap.
 */
function readCheckpointLineCapped(
  state: CheckpointBufState,
  readChunk: () => Buffer | null,
  maxBytes: number,
): CheckpointLine | null | "oversize" {
  for (;;) {
    const nl = state.pending.indexOf(0x0a, state.start);
    if (nl >= 0) {
      const length = nl - state.start;
      if (length > maxBytes) return "oversize";
      const raw = Buffer.from(state.pending.subarray(state.start, nl));
      state.start = nl + 1;
      if (state.start > 64 * 1024) compactCheckpointBuf(state);
      return { raw, terminated: true };
    }
    const live = state.pending.length - state.start;
    if (live > maxBytes) return "oversize";
    const chunk = readChunk();
    if (!chunk || chunk.length === 0) {
      if (live === 0) return null;
      if (live > maxBytes) return "oversize";
      const raw = Buffer.from(state.pending.subarray(state.start));
      state.pending = Buffer.alloc(0);
      state.start = 0;
      return { raw, terminated: false };
    }
    compactCheckpointBuf(state);
    state.pending = Buffer.concat([state.pending, chunk]);
  }
}

function consumeCheckpointLine(
  rawIn: Buffer,
  lineNo: number,
  lastSeq: number | undefined,
): AuditAnchor {
  let raw = rawIn;
  if (raw.length > 0 && raw[raw.length - 1] === 0x0d) {
    raw = raw.subarray(0, raw.length - 1);
  }
  if (raw.length > MAX_CHECKPOINT_LINE_BYTES) {
    anchorFail(`checkpoint line ${lineNo}: line exceeds size limit`);
  }
  let text: string;
  try {
    text = UTF8_FATAL.decode(raw);
  } catch {
    anchorFail(`checkpoint line ${lineNo}: anchor file is not valid UTF-8`);
  }
  if (containsLoneSurrogate(text)) {
    anchorFail(`checkpoint line ${lineNo}: malformed anchor JSON`);
  }
  if (isAsciiWhitespaceOnly(text)) {
    anchorFail(`checkpoint line ${lineNo}: blank line`);
  }
  let anchor: AuditAnchor;
  try {
    anchor = parseAnchorObject(text);
  } catch (err) {
    const msg = err instanceof Error ? err.message : "malformed anchor JSON";
    anchorFail(`checkpoint line ${lineNo}: ${msg}`);
  }
  if (anchor.seq < 1) {
    anchorFail(
      `checkpoint line ${lineNo}: malformed anchor seq (checkpoint seq must be >= 1)`,
    );
  }
  if (lastSeq !== undefined && anchor.seq <= lastSeq) {
    anchorFail(`checkpoint line ${lineNo}: seq not strictly increasing`);
  }
  return anchor;
}

function parseCheckpointStream(readChunk: () => Buffer | null): AuditAnchor[] {
  const state: CheckpointBufState = { pending: Buffer.alloc(0), start: 0 };
  // Peek BOM from the first chunk(s).
  {
    const first = readChunk();
    if (first && first.length > 0) {
      state.pending = Buffer.from(first);
    }
    while (state.pending.length - state.start < 3) {
      const more = readChunk();
      if (!more || more.length === 0) break;
      state.pending = Buffer.concat([state.pending, more]);
    }
    if (
      state.pending.length - state.start >= 3 &&
      state.pending[state.start] === UTF8_BOM[0] &&
      state.pending[state.start + 1] === UTF8_BOM[1] &&
      state.pending[state.start + 2] === UTF8_BOM[2]
    ) {
      anchorFail("anchor file must not begin with a UTF-8 BOM");
    }
  }

  const out: AuditAnchor[] = [];
  let lastSeq: number | undefined;
  let lineNo = 0;
  let sawContent = false;
  let lastByteWasNewline = true;

  for (;;) {
    // Allow one extra byte so a trailing CR in CRLF is not charged against the
    // per-line content cap before stripping (LF / CRLF parity).
    const got = readCheckpointLineCapped(
      state,
      readChunk,
      MAX_CHECKPOINT_LINE_BYTES + 1,
    );
    if (got === null) break;
    lineNo += 1;
    if (got === "oversize") {
      anchorFail(`checkpoint line ${lineNo}: line exceeds size limit`);
    }
    const { raw, terminated } = got;
    sawContent = true;
    lastByteWasNewline = terminated;
    const anchor = consumeCheckpointLine(raw, lineNo, lastSeq);
    lastSeq = anchor.seq;
    out.push(anchor);
  }

  if (sawContent && !lastByteWasNewline) {
    anchorFail(`checkpoint line ${lineNo}: truncated line`);
  }
  return out;
}

/**
 * Parse a checkpoint-anchor JSONL body into ordered pins (`seq >= 1`, strict ↑).
 * An empty file yields an empty list (no checkpoints to enforce). No whole-file
 * size cap — only {@link MAX_CHECKPOINT_LINE_BYTES} per line.
 *
 * Walks the buffer with a numeric offset via `indexOf(0x0a, offset)` — O(N)
 * with no per-line remainder copies.
 */
export function parseCheckpointAnchorBytes(data: Uint8Array): AuditAnchor[] {
  if (!(data instanceof Uint8Array)) anchorFail("malformed anchor JSON");
  const buf =
    Buffer.isBuffer(data)
      ? data
      : Buffer.from(data.buffer, data.byteOffset, data.byteLength);
  if (
    buf.length >= 3 &&
    buf[0] === UTF8_BOM[0] &&
    buf[1] === UTF8_BOM[1] &&
    buf[2] === UTF8_BOM[2]
  ) {
    anchorFail("anchor file must not begin with a UTF-8 BOM");
  }
  if (buf.length === 0) return [];

  const out: AuditAnchor[] = [];
  let lastSeq: number | undefined;
  let lineNo = 0;
  let offset = 0;
  // Allow one extra byte so a trailing CR in CRLF is not charged against the
  // per-line content cap before stripping (LF / CRLF parity).
  const lineCap = MAX_CHECKPOINT_LINE_BYTES + 1;
  while (offset < buf.length) {
    const nl = buf.indexOf(0x0a, offset);
    lineNo += 1;
    if (nl < 0) {
      const length = buf.length - offset;
      if (length > lineCap) {
        anchorFail(`checkpoint line ${lineNo}: line exceeds size limit`);
      }
      // Validate content then reject as truncated (parity with stream parser).
      consumeCheckpointLine(buf.subarray(offset), lineNo, lastSeq);
      anchorFail(`checkpoint line ${lineNo}: truncated line`);
    }
    const length = nl - offset;
    if (length > lineCap) {
      anchorFail(`checkpoint line ${lineNo}: line exceeds size limit`);
    }
    const piece = buf.subarray(offset, nl);
    offset = nl + 1;
    const anchor = consumeCheckpointLine(piece, lineNo, lastSeq);
    lastSeq = anchor.seq;
    out.push(anchor);
  }
  return out;
}

function openRegularAnchorFile(path: string, label: string): number {
  const flags =
    fs.constants.O_RDONLY |
    (fs.constants.O_NONBLOCK !== undefined ? fs.constants.O_NONBLOCK : 0);
  let fd: number;
  try {
    fd = fs.openSync(path, flags);
  } catch {
    return anchorFail(`${label} is unreadable`);
  }
  try {
    const st = fs.fstatSync(fd);
    if (st.isDirectory()) {
      fs.closeSync(fd);
      return anchorFail(`${label} is a directory`);
    }
    if (!st.isFile()) {
      fs.closeSync(fd);
      return anchorFail(`${label} is not a regular file`);
    }
    return fd;
  } catch (err) {
    try {
      fs.closeSync(fd);
    } catch {
      // ignore
    }
    if (err instanceof Error && err.message.startsWith(label)) throw err;
    if (err instanceof Error && err.message.startsWith("anchor ")) throw err;
    if (err instanceof Error && err.message.startsWith("checkpoint ")) throw err;
    return anchorFail(`${label} is unreadable`);
  }
}

function readAnchorFdBounded(fd: number, maxBytes: number): Buffer {
  const chunks: Buffer[] = [];
  let total = 0;
  const scratch = Buffer.alloc(64 * 1024);
  for (;;) {
    const n = fs.readSync(fd, scratch, 0, scratch.length, null);
    if (n === 0) break;
    total += n;
    if (total > maxBytes) anchorFail("anchor file exceeds size limit");
    chunks.push(Buffer.from(scratch.subarray(0, n)));
  }
  return Buffer.concat(chunks, total);
}

function loadAnchorFileBytes(
  path: string,
  maxBytes: number,
  label: string,
): Buffer {
  const fd = openRegularAnchorFile(path, label);
  try {
    try {
      const size = fs.fstatSync(fd).size;
      if (size > maxBytes) return anchorFail("anchor file exceeds size limit");
    } catch (err) {
      if (err instanceof Error && err.message.includes("size limit")) throw err;
      // ignore fstat size races; bounded read still enforces the cap
    }
    try {
      return readAnchorFdBounded(fd, maxBytes);
    } catch (err) {
      if (err instanceof Error && err.message.startsWith("anchor ")) throw err;
      if (err instanceof Error && err.message.startsWith("checkpoint ")) throw err;
      return anchorFail(`${label} is unreadable`);
    }
  } finally {
    try {
      fs.closeSync(fd);
    } catch {
      // ignore
    }
  }
}

function loadHeadAnchorFile(path: string): AuditAnchor {
  const data = loadAnchorFileBytes(path, MAX_HEAD_ANCHOR_BYTES, "head anchor");
  return parseHeadAnchorBytes(data);
}

function loadCheckpointAnchorFile(path: string): AuditAnchor[] {
  const fd = openRegularAnchorFile(path, "checkpoint anchor");
  try {
    const scratch = Buffer.alloc(64 * 1024);
    return parseCheckpointStream(() => {
      const n = fs.readSync(fd, scratch, 0, scratch.length, null);
      if (n === 0) return null;
      return Buffer.from(scratch.subarray(0, n));
    });
  } catch (err) {
    if (err instanceof Error && err.message.startsWith("anchor ")) throw err;
    if (err instanceof Error && err.message.startsWith("checkpoint ")) throw err;
    return anchorFail("checkpoint anchor is unreadable");
  } finally {
    try {
      fs.closeSync(fd);
    } catch {
      // ignore
    }
  }
}

type PinOrFail = AuditChainAnchor | AuditChainResult;

function normalizePinObject(
  pin: unknown,
  opts: { allowZero: boolean; label: string },
): PinOrFail {
  if (pin === null || typeof pin !== "object" || Array.isArray(pin)) {
    return fail({
      line: null,
      reason: `malformed ${opts.label} (expected { seq, hash } object)`,
    });
  }
  const obj = pin as Record<string, unknown>;
  if (!hasOwn(obj, "seq") || !hasOwn(obj, "hash")) {
    return fail({
      line: null,
      reason: `malformed ${opts.label} (expected { seq, hash } object)`,
    });
  }
  const seq = obj["seq"];
  const hash = obj["hash"];
  const min = opts.allowZero ? 0 : 1;
  if (!isSafeSeqInteger(seq, min)) {
    return fail({
      line: null,
      reason: `malformed ${opts.label} seq (expected safe integer >= ${min})`,
    });
  }
  if (!isAuditChainHash(hash)) {
    return fail({
      line: null,
      reason: `malformed ${opts.label} hash (expected sha256: followed by 64 lowercase hex digits)`,
    });
  }
  return { seq, hash };
}

function isFailResult(value: PinOrFail): value is AuditChainResult {
  return (
    typeof value === "object" &&
    value !== null &&
    hasOwn(value, "valid") &&
    (value as AuditChainResult).valid === false &&
    hasOwn(value, "failureReason")
  );
}

function resolveExternalAnchors(options: VerifyAuditChainOptions): {
  expectedHead: string | undefined;
  resolvedHead: AuditChainAnchor | undefined;
  checkpointPins: AuditChainAnchor[];
  hadLegacyAnchor: boolean;
  early: AuditChainResult | undefined;
} {
  const expectedHead = hasOwn(options, "expectedHead")
    ? options.expectedHead
    : undefined;
  if (expectedHead !== undefined && !isAuditChainHash(expectedHead)) {
    return {
      expectedHead: undefined,
      resolvedHead: undefined,
      checkpointPins: [],
      hadLegacyAnchor: false,
      early: fail({
        line: null,
        reason:
          "malformed expectedHead (expected sha256: followed by 64 lowercase hex digits)",
      }),
    };
  }

  let resolvedHead: AuditChainAnchor | undefined;
  if (hasOwn(options, "headAnchorPath") && options.headAnchorPath !== undefined) {
    try {
      resolvedHead = loadHeadAnchorFile(options.headAnchorPath);
    } catch (err) {
      const msg =
        err instanceof Error ? err.message : "head anchor is unreadable";
      return {
        expectedHead: undefined,
        resolvedHead: undefined,
        checkpointPins: [],
        hadLegacyAnchor: false,
        early: fail({ line: null, reason: msg }),
      };
    }
  }

  if (hasOwn(options, "headAnchor") && options.headAnchor !== undefined) {
    const normalized = normalizePinObject(options.headAnchor, {
      allowZero: true,
      label: "headAnchor",
    });
    if (isFailResult(normalized)) {
      return {
        expectedHead: undefined,
        resolvedHead: undefined,
        checkpointPins: [],
        hadLegacyAnchor: false,
        early: normalized,
      };
    }
    if (
      resolvedHead !== undefined &&
      (resolvedHead.seq !== normalized.seq ||
        resolvedHead.hash !== normalized.hash)
    ) {
      return {
        expectedHead: undefined,
        resolvedHead: undefined,
        checkpointPins: [],
        hadLegacyAnchor: false,
        early: fail({
          line: null,
          reason: "conflicting headAnchor and headAnchorPath",
        }),
      };
    }
    resolvedHead = normalized;
  }

  if (
    expectedHead !== undefined &&
    resolvedHead !== undefined &&
    expectedHead !== resolvedHead.hash
  ) {
    return {
      expectedHead: undefined,
      resolvedHead: undefined,
      checkpointPins: [],
      hadLegacyAnchor: false,
      early: fail({
        line: null,
        reason: "conflicting expectedHead and headAnchor hash",
      }),
    };
  }

  const checkpointPins: AuditChainAnchor[] = [];
  if (
    hasOwn(options, "checkpointPath") &&
    options.checkpointPath !== undefined
  ) {
    try {
      const loaded = loadCheckpointAnchorFile(options.checkpointPath);
      for (const pin of loaded) checkpointPins.push(pin);
    } catch (err) {
      const msg =
        err instanceof Error ? err.message : "checkpoint anchor is unreadable";
      return {
        expectedHead: undefined,
        resolvedHead: undefined,
        checkpointPins: [],
        hadLegacyAnchor: false,
        early: fail({ line: null, reason: msg }),
      };
    }
  }

  if (hasOwn(options, "checkpoints") && options.checkpoints !== undefined) {
    if (!Array.isArray(options.checkpoints)) {
      return {
        expectedHead: undefined,
        resolvedHead: undefined,
        checkpointPins: [],
        hadLegacyAnchor: false,
        early: fail({
          line: null,
          reason: "malformed checkpoints (expected array of { seq, hash })",
        }),
      };
    }
    // Reject unsorted in-memory lists up front so behavior matches with or
    // without checkpointPath (never silently sort caller-supplied order).
    const normalizedMem: AuditChainAnchor[] = [];
    for (const pin of options.checkpoints) {
      const normalized = normalizePinObject(pin, {
        allowZero: false,
        label: "checkpoint",
      });
      if (isFailResult(normalized)) {
        return {
          expectedHead: undefined,
          resolvedHead: undefined,
          checkpointPins: [],
          hadLegacyAnchor: false,
          early: normalized,
        };
      }
      if (
        normalizedMem.length > 0 &&
        normalized.seq <= normalizedMem[normalizedMem.length - 1]!.seq
      ) {
        return {
          expectedHead: undefined,
          resolvedHead: undefined,
          checkpointPins: [],
          hadLegacyAnchor: false,
          early: fail({
            line: null,
            reason: "checkpoint seq not strictly increasing",
          }),
        };
      }
      normalizedMem.push(normalized);
    }

    // O(N) merge via Map (never linear-scan the growing pin list).
    const hadPathPins = checkpointPins.length > 0;
    const bySeq = new Map<number, string>(
      checkpointPins.map((p) => [p.seq, p.hash]),
    );
    const merged: AuditChainAnchor[] = [];
    for (const normalized of normalizedMem) {
      const existing = bySeq.get(normalized.seq);
      if (existing !== undefined) {
        if (existing !== normalized.hash) {
          return {
            expectedHead: undefined,
            resolvedHead: undefined,
            checkpointPins: [],
            hadLegacyAnchor: false,
            early: fail({
              line: null,
              reason: `conflicting checkpoint pin at seq ${normalized.seq}`,
            }),
          };
        }
        continue;
      }
      bySeq.set(normalized.seq, normalized.hash);
      merged.push(normalized);
    }
    if (!hadPathPins) {
      checkpointPins.length = 0;
      for (const pin of merged) checkpointPins.push(pin);
    } else if (merged.length > 0) {
      // Path pins + sorted extras: merge by seq (memory already monotonic).
      checkpointPins.length = 0;
      const seqs = [...bySeq.keys()].sort((a, b) => a - b);
      for (const seq of seqs) {
        checkpointPins.push({ seq, hash: bySeq.get(seq)! });
      }
    }
  }

  const hadLegacyAnchor =
    hasOwn(options, "anchor") && options.anchor !== undefined;
  if (hadLegacyAnchor) {
    const normalized = normalizePinObject(options.anchor, {
      allowZero: false,
      label: "anchor",
    });
    if (isFailResult(normalized)) {
      return {
        expectedHead: undefined,
        resolvedHead: undefined,
        checkpointPins: [],
        hadLegacyAnchor: false,
        early: normalized,
      };
    }
    const bySeq = new Map<number, string>(
      checkpointPins.map((p) => [p.seq, p.hash]),
    );
    const existing = bySeq.get(normalized.seq);
    if (existing !== undefined) {
      if (existing !== normalized.hash) {
        return {
          expectedHead: undefined,
          resolvedHead: undefined,
          checkpointPins: [],
          hadLegacyAnchor: false,
          early: fail({
            line: null,
            reason: `conflicting anchor / checkpoint pin at seq ${normalized.seq}`,
          }),
        };
      }
    } else {
      let insertAt = checkpointPins.length;
      for (let i = 0; i < checkpointPins.length; i++) {
        if (checkpointPins[i]!.seq > normalized.seq) {
          insertAt = i;
          break;
        }
      }
      checkpointPins.splice(insertAt, 0, normalized);
    }
  }

  for (let i = 1; i < checkpointPins.length; i++) {
    if (checkpointPins[i]!.seq <= checkpointPins[i - 1]!.seq) {
      return {
        expectedHead: undefined,
        resolvedHead: undefined,
        checkpointPins: [],
        hadLegacyAnchor: false,
        early: fail({
          line: null,
          reason: "checkpoint seq not strictly increasing",
        }),
      };
    }
  }

  return {
    expectedHead,
    resolvedHead,
    checkpointPins,
    hadLegacyAnchor,
    early: undefined,
  };
}

/**
 * Single-pass chain verify against already-resolved external pins (O(N)).
 */
function verifyAuditChainLinesResolved(
  lines: Iterable<string>,
  resolved: {
    expectedHead: string | undefined;
    resolvedHead: AuditChainAnchor | undefined;
    checkpointPins: AuditChainAnchor[];
    hadLegacyAnchor: boolean;
  },
): AuditChainResult {
  const expectedHead = resolved.expectedHead;
  const resolvedHead = resolved.resolvedHead;
  const checkpointPins = resolved.checkpointPins;
  const hadLegacyAnchor = resolved.hadLegacyAnchor;
  const hadCheckpointPins = checkpointPins.length > 0;
  const hadExpectedHead =
    expectedHead !== undefined || resolvedHead !== undefined;

  let expectedSeq = 1;
  let expectedPrev = AUDIT_CHAIN_GENESIS_HASH;
  let totalEvents = 0;
  let allowed = 0;
  let denied = 0;
  let error = 0;
  let lastSeq = 0;
  let chainHead = AUDIT_CHAIN_GENESIS_HASH;
  let checkpointIdx = 0;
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
      !Number.isSafeInteger(seq) ||
      !rawSeqIsStrictInteger(text)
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

    while (
      checkpointIdx < checkpointPins.length &&
      checkpointPins[checkpointIdx]!.seq === expectedSeq
    ) {
      const pin = checkpointPins[checkpointIdx]!;
      if (entryHash !== pin.hash) {
        return fail({
          line: lineNo,
          reason: `audit chain line ${lineNo}: anchor hash mismatch at seq ${pin.seq}`,
          totalEvents,
          allowed,
          denied,
          error,
          chainHead: totalEvents ? chainHead : null,
          chainLastSeq: lastSeq,
        });
      }
      checkpointIdx += 1;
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

  if (checkpointIdx < checkpointPins.length) {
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

  let anchorVerified: boolean | null = null;
  if (hadCheckpointPins || hadLegacyAnchor) {
    anchorVerified = true;
  }

  if (resolvedHead !== undefined) {
    if (lastSeq !== resolvedHead.seq || chainHead !== resolvedHead.hash) {
      return fail({
        line: null,
        reason: "audit chain head mismatch",
        totalEvents,
        allowed,
        denied,
        error,
        chainHead,
        chainLastSeq: lastSeq,
        anchorVerified,
        expectedHeadVerified: false,
      });
    }
  } else if (expectedHead !== undefined && chainHead !== expectedHead) {
    return fail({
      line: null,
      reason: "audit chain head mismatch",
      totalEvents,
      allowed,
      denied,
      error,
      chainHead,
      chainLastSeq: lastSeq,
      anchorVerified,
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
    anchorVerified,
    expectedHeadVerified: hadExpectedHead ? true : null,
  });
}

/**
 * Verify a SHA-256 hash-chained weave-mcp audit JSONL sequence.
 * Failure reasons never echo raw contents.
 */
export function verifyAuditChainLines(
  lines: Iterable<string>,
  options: VerifyAuditChainOptions = {},
): AuditChainResult {
  const resolved = resolveExternalAnchors(options);
  if (resolved.early !== undefined) return resolved.early;
  return verifyAuditChainLinesResolved(lines, {
    expectedHead: resolved.expectedHead,
    resolvedHead: resolved.resolvedHead,
    checkpointPins: resolved.checkpointPins,
    hadLegacyAnchor: resolved.hadLegacyAnchor,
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
function decodeUtf8Line(line: Buffer, lineNo: number): string {
  try {
    return UTF8_FATAL.decode(line);
  } catch {
    throw new Error(`audit chain line ${lineNo}: not valid UTF-8 JSON`);
  }
}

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
        yield decodeUtf8Line(line, lineNo);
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
 * Path anchors are loaded first so structural failures never depend on audit IO.
 */
export function verifyAuditLog(
  path: string,
  options: VerifyAuditChainOptions = {},
): AuditChainResult {
  // Parse external anchor files once, then single-pass verify (no second merge).
  const resolved = resolveExternalAnchors(options);
  if (resolved.early !== undefined) return resolved.early;

  let fd: number;
  try {
    fd = openRegularAuditFile(path);
  } catch (err) {
    const msg = err instanceof Error ? err.message : "audit log is unreadable";
    return fail({ line: null, reason: msg });
  }
  try {
    try {
      return verifyAuditChainLinesResolved(readBoundedLines(fd), {
        expectedHead: resolved.expectedHead,
        resolvedHead: resolved.resolvedHead,
        checkpointPins: resolved.checkpointPins,
        hadLegacyAnchor: resolved.hadLegacyAnchor,
      });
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
