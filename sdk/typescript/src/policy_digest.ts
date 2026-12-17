/**
 * Strict `policy.json` validation + content `policy_digest`.
 *
 * Byte-for-byte parity with Rust `weave policy check|digest` /
 * `weave-mcp` policy reload and Python `weave.governance` (`parse_policy_*`,
 * `policy_digest`). Digest is `sha256:` + SHA-256 of the exact UTF-8 document
 * bytes (not canonicalized JSON). Zero runtime dependencies (`node:crypto`,
 * `node:fs`). Errors never echo raw document bytes, field names, or values.
 */

import { createHash } from "node:crypto";
import fs from "node:fs";
import type { Effect } from "./plan.js";
import type { GatePolicy } from "./types.js";

/** Hard cap matching Rust `MAX_POLICY_BYTES` / `MAX_CONFIG_BYTES` (1 MiB). */
export const MAX_POLICY_BYTES = 1_048_576;

const U64_MAX = 18446744073709551615n;
const U64_TOKEN_RE = /^(0|[1-9][0-9]*)$/;
const U64_FIELDS = new Set(["max_calls", "max_fan_out", "max_stages"]);

const KNOWN_FIELDS = new Set([
  "policy_id",
  "forbid_writes",
  "deny_effects",
  "deny_tools",
  "allow_tools",
  "max_calls",
  "max_fan_out",
  "max_stages",
  "require_approval_for_effects",
]);

const KNOWN_EFFECTS = new Set<string>(["pure", "read", "reversible", "irreversible"]);

/** Unicode White_Space — parity with Rust `char::is_whitespace`. */
const RUST_WHITESPACE = new Set<number>([
  0x0009, 0x000a, 0x000b, 0x000c, 0x000d, 0x0020, 0x0085, 0x00a0, 0x1680, 0x2000,
  0x2001, 0x2002, 0x2003, 0x2004, 0x2005, 0x2006, 0x2007, 0x2008, 0x2009, 0x200a,
  0x2028, 0x2029, 0x202f, 0x205f, 0x3000,
]);

const UTF8_FATAL = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });

export interface PolicyReport extends GatePolicy {
  /** `sha256:` + 64 lowercase hex of the exact UTF-8 document bytes. */
  policy_digest: string;
}

export class PolicyParseError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "PolicyParseError";
  }
}

function fail(message: string): never {
  throw new PolicyParseError(message);
}

function hasOwn(obj: object, key: string): boolean {
  return Object.prototype.hasOwnProperty.call(obj, key);
}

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

function assertNoLoneSurrogatesInValue(value: unknown): void {
  if (typeof value === "string") {
    if (containsLoneSurrogate(value)) fail("invalid policy JSON");
    return;
  }
  if (Array.isArray(value)) {
    for (const item of value) assertNoLoneSurrogatesInValue(item);
    return;
  }
  if (value !== null && typeof value === "object") {
    for (const key of Object.keys(value as Record<string, unknown>)) {
      if (containsLoneSurrogate(key)) fail("invalid policy JSON");
      assertNoLoneSurrogatesInValue((value as Record<string, unknown>)[key]);
    }
  }
}

function isBlankLikeRust(text: string): boolean {
  for (let i = 0; i < text.length; i++) {
    const cp = text.codePointAt(i);
    if (cp === undefined || !RUST_WHITESPACE.has(cp)) return false;
    if (cp > 0xffff) i += 1;
  }
  return true;
}

function skipWs(s: string, i: number): number {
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

function readStringToken(s: string, i: number): { end: number; raw: string } | null {
  if (s.charCodeAt(i) !== 0x22) return null;
  let j = i + 1;
  while (j < s.length) {
    const c = s.charCodeAt(j);
    if (c === 0x5c) {
      j += 2;
      continue;
    }
    if (c === 0x22) {
      j += 1;
      return { end: j, raw: s.slice(i, j) };
    }
    if (c < 0x20) return null;
    j += 1;
  }
  return null;
}

function skipValue(s: string, i: number, depth: number): number | null {
  if (depth > 128) return null;
  i = skipWs(s, i);
  if (i >= s.length) return null;
  const c = s.charCodeAt(i);
  if (c === 0x22) {
    const tok = readStringToken(s, i);
    return tok ? tok.end : null;
  }
  if (c === 0x7b) return null;
  if (c === 0x5b) {
    i += 1;
    i = skipWs(s, i);
    if (i < s.length && s.charCodeAt(i) === 0x5d) return i + 1;
    for (;;) {
      const end = parseValueEnd(s, i, depth + 1);
      if (end === null) return null;
      i = skipWs(s, end);
      if (i >= s.length) return null;
      const ch = s.charCodeAt(i);
      if (ch === 0x5d) return i + 1;
      if (ch !== 0x2c) return null;
      i = skipWs(s, i + 1);
    }
  }
  if (c === 0x74 && s.startsWith("true", i)) return i + 4;
  if (c === 0x66 && s.startsWith("false", i)) return i + 5;
  if (c === 0x6e && s.startsWith("null", i)) return i + 4;
  if (c === 0x2d || (c >= 0x30 && c <= 0x39)) {
    let j = i + 1;
    while (j < s.length) {
      const ch = s.charCodeAt(j);
      if (
        (ch >= 0x30 && ch <= 0x39) ||
        ch === 0x2e ||
        ch === 0x65 ||
        ch === 0x45 ||
        ch === 0x2b ||
        ch === 0x2d
      ) {
        j += 1;
        continue;
      }
      break;
    }
    return j > i ? j : null;
  }
  return null;
}

function parseValueEnd(s: string, i: number, depth: number): number | null {
  i = skipWs(s, i);
  if (i >= s.length) return null;
  if (s.charCodeAt(i) === 0x7b) {
    const obj = parseObjectScan(s, i, depth);
    return obj ? obj.end : null;
  }
  return skipValue(s, i, depth);
}

function parseObjectScan(
  s: string,
  i: number,
  depth: number,
): { end: number } | null {
  if (depth > 128) return null;
  if (s.charCodeAt(i) !== 0x7b) return null;
  i += 1;
  i = skipWs(s, i);
  if (i < s.length && s.charCodeAt(i) === 0x7d) return { end: i + 1 };
  const seen = new Set<string>();
  for (;;) {
    const keyTok = readStringToken(s, i);
    if (!keyTok) return null;
    let key: string;
    try {
      key = JSON.parse(keyTok.raw) as string;
    } catch {
      return null;
    }
    if (seen.has(key)) fail("invalid policy JSON");
    seen.add(key);
    i = skipWs(s, keyTok.end);
    if (i >= s.length || s.charCodeAt(i) !== 0x3a) return null;
    i = skipWs(s, i + 1);
    if (i < s.length && s.charCodeAt(i) === 0x7b) {
      const nested = parseObjectScan(s, i, depth + 1);
      if (!nested) return null;
      i = nested.end;
    } else {
      const end = skipValue(s, i, depth + 1);
      if (end === null) return null;
      i = end;
    }
    i = skipWs(s, i);
    if (i >= s.length) return null;
    const ch = s.charCodeAt(i);
    if (ch === 0x7d) return { end: i + 1 };
    if (ch !== 0x2c) return null;
    i = skipWs(s, i + 1);
  }
}

function assertNoDuplicateKeys(text: string): void {
  const start = skipWs(text, 0);
  if (start >= text.length || text.charCodeAt(start) !== 0x7b) {
    const end = parseValueEnd(text, start, 0);
    if (end === null) fail("invalid policy JSON");
    if (skipWs(text, end) !== text.length) fail("invalid policy JSON");
    return;
  }
  const scanned = parseObjectScan(text, start, 0);
  if (!scanned) fail("invalid policy JSON");
  if (skipWs(text, scanned.end) !== text.length) fail("invalid policy JSON");
}

function validateU64RawToken(token: string): bigint {
  if (!U64_TOKEN_RE.test(token)) fail("invalid policy JSON");
  let value: bigint;
  try {
    value = BigInt(token);
  } catch {
    fail("invalid policy JSON");
  }
  if (value > U64_MAX) fail("invalid policy JSON");
  return value;
}

function assertU64FieldTokens(text: string): Map<string, bigint | null> {
  const found = new Map<string, bigint | null>();
  let i = skipWs(text, 0);
  if (i >= text.length || text.charCodeAt(i) !== 0x7b) return found;
  i += 1;
  i = skipWs(text, i);
  if (i < text.length && text.charCodeAt(i) === 0x7d) return found;
  for (;;) {
    const keyTok = readStringToken(text, i);
    if (!keyTok) fail("invalid policy JSON");
    let key: string;
    try {
      key = JSON.parse(keyTok.raw) as string;
    } catch {
      fail("invalid policy JSON");
    }
    i = skipWs(text, keyTok.end);
    if (i >= text.length || text.charCodeAt(i) !== 0x3a) fail("invalid policy JSON");
    const valueStart = skipWs(text, i + 1);
    const valueEnd = parseValueEnd(text, valueStart, 0);
    if (valueEnd === null) fail("invalid policy JSON");
    if (U64_FIELDS.has(key)) {
      const raw = text.slice(valueStart, valueEnd);
      if (raw === "null") {
        found.set(key, null);
      } else {
        found.set(key, validateU64RawToken(raw));
      }
    }
    i = skipWs(text, valueEnd);
    if (i >= text.length) fail("invalid policy JSON");
    const ch = text.charCodeAt(i);
    if (ch === 0x7d) return found;
    if (ch !== 0x2c) fail("invalid policy JSON");
    i = skipWs(text, i + 1);
  }
}

function parsePolicyJson(text: string): unknown {
  assertNoDuplicateKeys(text);
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch {
    fail("invalid policy JSON");
  }
  return value;
}

function parseOptionalBool(value: unknown): boolean | null | undefined {
  if (value === undefined) return undefined;
  if (value === null) return null;
  if (typeof value === "boolean") return value;
  fail("invalid policy JSON");
}

function parseOptionalStringList(value: unknown): string[] | null | undefined {
  if (value === undefined) return undefined;
  if (value === null) return null;
  if (!Array.isArray(value)) fail("invalid policy JSON");
  const out: string[] = [];
  for (const item of value) {
    if (typeof item !== "string") fail("invalid policy JSON");
    out.push(item);
  }
  return out;
}

function validateEffectList(effects: string[] | null | undefined): void {
  if (!effects) return;
  for (const effect of effects) {
    if (!KNOWN_EFFECTS.has(effect)) {
      fail("policy contains an invalid effect value");
    }
  }
}

function validateToolNameList(tools: string[] | null | undefined): void {
  if (!tools) return;
  const seen = new Set<string>();
  for (const name of tools) {
    if (isBlankLikeRust(name)) fail("policy contains an empty tool entry");
    if (seen.has(name)) fail("policy contains a duplicate tool entry");
    seen.add(name);
  }
}

function validateNoDuplicateEffects(effects: string[] | null | undefined): void {
  if (!effects) return;
  const seen = new Set<string>();
  for (const effect of effects) {
    if (seen.has(effect)) fail("policy contains a duplicate effect entry");
    seen.add(effect);
  }
}

function sha256HexPrefixed(bytes: Uint8Array): string {
  const digest = createHash("sha256").update(bytes).digest("hex");
  return `sha256:${digest}`;
}

function bigintToNumber(value: bigint): number {
  // Values above Number.MAX_SAFE_INTEGER lose precision in JS numbers; validation
  // already enforced the exact u64 token. Prefer exact values when safe.
  if (value <= BigInt(Number.MAX_SAFE_INTEGER)) return Number(value);
  return Number(value);
}

function buildReport(
  text: string,
  raw: Record<string, unknown>,
  u64Fields: Map<string, bigint | null>,
): PolicyReport {
  for (const key of Object.keys(raw)) {
    if (containsLoneSurrogate(key) || !KNOWN_FIELDS.has(key)) {
      fail("policy contains an unknown field");
    }
  }

  let policy_id: string | undefined;
  if (hasOwn(raw, "policy_id")) {
    const v = raw.policy_id;
    if (v === null) {
      policy_id = undefined;
    } else if (typeof v === "string") {
      if (containsLoneSurrogate(v)) fail("invalid policy JSON");
      if (isBlankLikeRust(v)) fail("policy contains an invalid policy_id");
      policy_id = v;
    } else {
      fail("invalid policy JSON");
    }
  }

  const forbid_writes = hasOwn(raw, "forbid_writes")
    ? parseOptionalBool(raw.forbid_writes)
    : undefined;
  const deny_effects = hasOwn(raw, "deny_effects")
    ? parseOptionalStringList(raw.deny_effects)
    : undefined;
  const deny_tools = hasOwn(raw, "deny_tools")
    ? parseOptionalStringList(raw.deny_tools)
    : undefined;
  const allow_tools = hasOwn(raw, "allow_tools")
    ? parseOptionalStringList(raw.allow_tools)
    : undefined;
  const require_approval_for_effects = hasOwn(raw, "require_approval_for_effects")
    ? parseOptionalStringList(raw.require_approval_for_effects)
    : undefined;

  const max_calls = u64Fields.has("max_calls") ? u64Fields.get("max_calls")! : undefined;
  const max_fan_out = u64Fields.has("max_fan_out")
    ? u64Fields.get("max_fan_out")!
    : undefined;
  const max_stages = u64Fields.has("max_stages")
    ? u64Fields.get("max_stages")!
    : undefined;

  validateEffectList(deny_effects ?? undefined);
  validateEffectList(require_approval_for_effects ?? undefined);
  validateToolNameList(deny_tools ?? undefined);
  validateToolNameList(allow_tools ?? undefined);
  validateNoDuplicateEffects(deny_effects ?? undefined);
  validateNoDuplicateEffects(require_approval_for_effects ?? undefined);

  const bytes = Buffer.from(text, "utf8");
  const report: PolicyReport = {
    policy_digest: sha256HexPrefixed(bytes),
  };
  if (policy_id !== undefined) report.policy_id = policy_id;
  if (forbid_writes !== undefined && forbid_writes !== null) {
    report.forbid_writes = forbid_writes;
  }
  if (deny_effects) report.deny_effects = deny_effects as Effect[];
  if (deny_tools) report.deny_tools = deny_tools;
  if (allow_tools) report.allow_tools = allow_tools;
  if (max_calls !== undefined && max_calls !== null) {
    report.max_calls = bigintToNumber(max_calls);
  }
  if (max_fan_out !== undefined && max_fan_out !== null) {
    report.max_fan_out = bigintToNumber(max_fan_out);
  }
  if (max_stages !== undefined && max_stages !== null) {
    report.max_stages = bigintToNumber(max_stages);
  }
  if (require_approval_for_effects) {
    report.require_approval_for_effects = require_approval_for_effects as Effect[];
  }
  return report;
}

/** Parse and strictly validate a `policy.json` document string. */
export function parsePolicyString(text: string): PolicyReport {
  if (typeof text !== "string") fail("invalid policy JSON");
  if (text.charCodeAt(0) === 0xfeff) {
    fail("policy file must not begin with a UTF-8 BOM");
  }
  if (containsLoneSurrogate(text)) fail("invalid policy JSON");
  const byteLen = Buffer.byteLength(text, "utf8");
  if (byteLen > MAX_POLICY_BYTES) fail("policy file exceeds 1 MiB limit");
  const value = parsePolicyJson(text);
  if (value === null || typeof value !== "object" || Array.isArray(value)) {
    fail("invalid policy JSON");
  }
  const raw = value as Record<string, unknown>;
  assertNoLoneSurrogatesInValue(raw);
  const u64Fields = assertU64FieldTokens(text);
  return buildReport(text, raw, u64Fields);
}

/** Parse and strictly validate `policy.json` bytes (BOM / UTF-8 / 1 MiB). */
export function parsePolicyBytes(data: Uint8Array): PolicyReport {
  if (!(data instanceof Uint8Array)) fail("invalid policy JSON");
  if (data.byteLength > MAX_POLICY_BYTES) fail("policy file exceeds 1 MiB limit");
  if (
    data.byteLength >= 3 &&
    data[0] === 0xef &&
    data[1] === 0xbb &&
    data[2] === 0xbf
  ) {
    fail("policy file must not begin with a UTF-8 BOM");
  }
  let text: string;
  try {
    text = UTF8_FATAL.decode(data);
  } catch {
    fail("policy file is not valid UTF-8");
  }
  return parsePolicyString(text);
}

/** Validate strictly, then return the canonical `sha256:…` content digest. */
export function policyDigest(data: Uint8Array | string): string {
  if (typeof data === "string") return parsePolicyString(data).policy_digest;
  if (data instanceof Uint8Array) return parsePolicyBytes(data).policy_digest;
  fail("invalid policy JSON");
}

function openRegularPolicyFile(path: string): number {
  const flags =
    fs.constants.O_RDONLY |
    (fs.constants.O_NONBLOCK !== undefined ? fs.constants.O_NONBLOCK : 0);
  let fd: number;
  try {
    fd = fs.openSync(path, flags);
  } catch {
    return fail("policy file is unreadable");
  }
  try {
    const st = fs.fstatSync(fd);
    if (st.isDirectory()) {
      fs.closeSync(fd);
      return fail("policy path is a directory");
    }
    if (!st.isFile()) {
      fs.closeSync(fd);
      return fail("policy path is not a regular file");
    }
    if (st.size > MAX_POLICY_BYTES) {
      fs.closeSync(fd);
      return fail("policy file exceeds 1 MiB limit");
    }
    return fd;
  } catch (err) {
    try {
      fs.closeSync(fd);
    } catch {
      // ignore
    }
    if (err instanceof PolicyParseError) throw err;
    return fail("policy file is unreadable");
  }
}

/** Load and strictly validate a `policy.json` file (regular file + 1 MiB). */
export function loadPolicyFile(filePath: string): PolicyReport {
  const fd = openRegularPolicyFile(filePath);
  try {
    // Read bounded chunks to EOF (do not trust a single st.size snapshot).
    const chunks: Buffer[] = [];
    let total = 0;
    const scratch = Buffer.alloc(64 * 1024);
    for (;;) {
      const n = fs.readSync(fd, scratch, 0, scratch.length, null);
      if (n === 0) break;
      total += n;
      if (total > MAX_POLICY_BYTES) return fail("policy file exceeds 1 MiB limit");
      chunks.push(Buffer.from(scratch.subarray(0, n)));
    }
    return parsePolicyBytes(Buffer.concat(chunks, total));
  } catch (err) {
    if (err instanceof PolicyParseError) throw err;
    return fail("policy file is unreadable");
  } finally {
    try {
      fs.closeSync(fd);
    } catch {
      // ignore
    }
  }
}
