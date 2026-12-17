/**
 * Cross-language HMAC-SHA256 approval receipts.
 *
 * Byte-for-byte parity with Rust `crates/weave/src/receipt.rs` and Python
 * `python/weave/governance.py` (`ApprovalReceipt`):
 * canonical sorted-key JSON (no `signature` field; `expires_at` only when set)
 * → HMAC-SHA256 → lowercase hex. Verification is constant-time and fail-closed.
 */

import { createHmac, timingSafeEqual } from "node:crypto";

/** Wire-format receipt (snake_case field names match Rust / Python / MCP). */
export interface ApprovalReceipt {
  plan_hash: string;
  approved_at: string;
  approver?: string | null;
  policy_id?: string | null;
  allowed_writes?: string[];
  signature?: string | null;
  expires_at?: string | null;
}

export interface MintApprovalReceiptOptions {
  planHash: string;
  approvedAt: string;
  secret: string | Uint8Array;
  approver?: string | null;
  policyId?: string | null;
  allowedWrites?: readonly string[];
  expiresAt?: string | null;
}

export interface VerifyApprovalReceiptOptions {
  expectedPlanHash: string;
  secret: string | Uint8Array;
  /** Override wall clock (RFC 3339) for expiry tests. */
  now?: string;
  /**
   * When provided (non-empty; empty/whitespace fail closed), require
   * `receipt.policy_id === expectedPolicyId` (exact match).
   */
  expectedPolicyId?: string;
  /**
   * When `receipt.allowed_writes.length > 0` and this is provided, every tool
   * name must appear in `allowed_writes`. Empty `allowed_writes` is a no-op
   * (backward compatible).
   */
  planWriteTools?: readonly string[];
  /**
   * Positive finite integer `>= 1`. Require `expires_at` and
   * `expiresAtEpochSecs <= nowEpochSecs + maxTtlSecs`. Rejects `<= 0`,
   * `NaN`, `Infinity`, and non-integers fail closed.
   */
  maxTtlSecs?: number;
}

const KNOWN_FIELDS = new Set([
  "plan_hash",
  "approved_at",
  "approver",
  "policy_id",
  "allowed_writes",
  "signature",
  "expires_at",
]);

/** Structural parse error — messages never echo caller values or secrets. */
export class ApprovalReceiptError extends Error {
  readonly code:
    | "MALFORMED"
    | "EMPTY_SECRET"
    | "MISSING_SECRET"
    | "MISSING_SIGNATURE"
    | "INVALID_HEX"
    | "BAD_SIGNATURE"
    | "PLAN_HASH_MISMATCH"
    | "EXPIRED";

  constructor(
    code: ApprovalReceiptError["code"],
    message: string,
  ) {
    super(message);
    this.name = "ApprovalReceiptError";
    this.code = code;
  }
}

/**
 * Parse a JSON-like value into an {@link ApprovalReceipt}.
 * Rejects non-objects, unknown fields, and wrong-typed fields without echoing
 * any caller-supplied values (including `signature`).
 */
export function parseApprovalReceipt(value: unknown): ApprovalReceipt {
  if (value === null || typeof value !== "object" || Array.isArray(value)) {
    throw new ApprovalReceiptError(
      "MALFORMED",
      "approval_receipt must be a JSON object",
    );
  }
  const obj = value as Record<string, unknown>;
  // getOwnPropertyNames catches own `__proto__` / `constructor` that Object.keys may miss.
  for (const key of Object.getOwnPropertyNames(obj)) {
    if (!KNOWN_FIELDS.has(key)) {
      throw new ApprovalReceiptError(
        "MALFORMED",
        "invalid approval_receipt: unknown field",
      );
    }
  }
  const plan_hash = requireString(obj, "plan_hash");
  const approved_at = requireString(obj, "approved_at");
  const approver = optionalString(obj, "approver");
  const policy_id = optionalString(obj, "policy_id");
  const signature = optionalString(obj, "signature");
  const expires_at = optionalString(obj, "expires_at");
  const allowed_writes = parseAllowedWrites(obj);
  return {
    plan_hash,
    approved_at,
    approver,
    policy_id,
    allowed_writes,
    signature,
    expires_at,
  };
}

/** Canonical signing payload bytes (matches Python / Rust). */
export function approvalReceiptSigningPayload(receipt: ApprovalReceipt): Buffer {
  const body: Record<string, unknown> = {
    plan_hash: receipt.plan_hash,
    approved_at: receipt.approved_at,
    approver: receipt.approver ?? null,
    policy_id: receipt.policy_id ?? null,
    allowed_writes: receipt.allowed_writes ?? [],
  };
  if (receipt.expires_at != null) {
    body["expires_at"] = receipt.expires_at;
  }
  return Buffer.from(canonicalJson(body), "utf8");
}

/** Mint a receipt and attach a lowercase-hex HMAC-SHA256 signature. */
export function mintApprovalReceipt(options: MintApprovalReceiptOptions): ApprovalReceipt {
  const secret = secretBytes(options.secret);
  if (secret.length === 0) {
    throw new ApprovalReceiptError("EMPTY_SECRET", "signing secret must not be empty");
  }
  const receipt: ApprovalReceipt = {
    plan_hash: options.planHash,
    approved_at: options.approvedAt,
    approver: options.approver ?? null,
    policy_id: options.policyId ?? null,
    allowed_writes: options.allowedWrites ? [...options.allowedWrites] : [],
    signature: null,
    expires_at: options.expiresAt ?? null,
  };
  const payload = approvalReceiptSigningPayload(receipt);
  const signature = hmacSha256Hex(secret, payload);
  return { ...receipt, signature };
}

/**
 * Verify a receipt against `expectedPlanHash` with HMAC secret `secret`.
 * Fail-closed: empty/missing secret, missing/invalid hex signature, plan-hash
 * mismatch, expiry, unknown fields, or bad HMAC → `false`. Never throws with
 * secret/signature contents; always runs strict {@link parseApprovalReceipt}.
 */
export function verifyApprovalReceipt(
  receipt: ApprovalReceipt | unknown,
  options: VerifyApprovalReceiptOptions,
): boolean {
  let parsed: ApprovalReceipt;
  try {
    // Always strict-parse so unknown fields / own `__proto__` / wrong types reject.
    parsed = parseApprovalReceipt(receipt);
  } catch {
    return false;
  }

  if (!constantTimeEqualString(parsed.plan_hash, options.expectedPlanHash)) {
    return false;
  }

  const secret = secretBytes(options.secret);
  if (secret.length === 0) {
    return false;
  }

  const signature = parsed.signature;
  if (signature == null || signature === "") {
    return false;
  }
  if (!isLowercaseHex(signature) || signature.length !== 64) {
    return false;
  }

  const payload = approvalReceiptSigningPayload(parsed);
  const expected = hmacSha256Hex(secret, payload);
  if (!constantTimeEqualString(signature, expected)) {
    return false;
  }

  if (parsed.expires_at != null) {
    const now = options.now ?? nowUtcRfc3339();
    if (!timestampStillValid(parsed.expires_at, now)) {
      return false;
    }
  }

  if (options.expectedPolicyId !== undefined) {
    if (
      typeof options.expectedPolicyId !== "string" ||
      options.expectedPolicyId.trim() === ""
    ) {
      return false;
    }
    if (parsed.policy_id !== options.expectedPolicyId) {
      return false;
    }
  }

  if (options.planWriteTools !== undefined) {
    const allowed = parsed.allowed_writes ?? [];
    // Empty allowed_writes preserves backward compatibility (no extra restriction).
    if (allowed.length > 0) {
      if (!Array.isArray(options.planWriteTools)) {
        return false;
      }
      const allowedSet = new Set(allowed);
      for (const tool of options.planWriteTools) {
        if (typeof tool !== "string" || !allowedSet.has(tool)) {
          return false;
        }
      }
    }
  }

  if (options.maxTtlSecs !== undefined) {
    const maxTtl = options.maxTtlSecs;
    if (
      typeof maxTtl !== "number" ||
      !Number.isFinite(maxTtl) ||
      !Number.isInteger(maxTtl) ||
      maxTtl < 1
    ) {
      return false;
    }
    if (parsed.expires_at == null) {
      return false;
    }
    const now = options.now ?? nowUtcRfc3339();
    const expiresAtEpochSecs = parseRfc3339Secs(parsed.expires_at);
    const nowEpochSecs = parseRfc3339Secs(now);
    if (expiresAtEpochSecs === null || nowEpochSecs === null) {
      return false;
    }
    if (expiresAtEpochSecs > nowEpochSecs + maxTtl) {
      return false;
    }
  }

  return true;
}

/** Serialize a receipt for MCP `approval_receipt` (includes null optionals). */
export function approvalReceiptToWire(receipt: ApprovalReceipt): Record<string, unknown> {
  return {
    plan_hash: receipt.plan_hash,
    approved_at: receipt.approved_at,
    approver: receipt.approver ?? null,
    policy_id: receipt.policy_id ?? null,
    allowed_writes: receipt.allowed_writes ?? [],
    signature: receipt.signature ?? null,
    expires_at: receipt.expires_at ?? null,
  };
}

// ---------------------------------------------------------------------------
// Canonical JSON (Python json.dumps sort_keys / ensure_ascii=False / compact)
// ---------------------------------------------------------------------------

export function canonicalJson(value: unknown): string {
  return writeCanonical(value);
}

function writeCanonical(value: unknown): string {
  if (value === null) return "null";
  if (value === true) return "true";
  if (value === false) return "false";
  if (typeof value === "number") {
    if (!Number.isFinite(value)) {
      throw new ApprovalReceiptError("MALFORMED", "expected JSON data");
    }
    // Match JSON / Python: no trailing .0 for integers that fit.
    return Number.isInteger(value) ? String(value) : JSON.stringify(value);
  }
  if (typeof value === "string") {
    return writeJsonString(value);
  }
  if (Array.isArray(value)) {
    return `[${value.map((item) => writeCanonical(item)).join(",")}]`;
  }
  if (typeof value === "object") {
    const keys = Object.keys(value as Record<string, unknown>).sort();
    const parts: string[] = [];
    for (const key of keys) {
      parts.push(
        `${writeJsonString(key)}:${writeCanonical((value as Record<string, unknown>)[key])}`,
      );
    }
    return `{${parts.join(",")}}`;
  }
  throw new ApprovalReceiptError("MALFORMED", "expected JSON data");
}

function writeJsonString(s: string): string {
  let out = '"';
  for (const ch of s) {
    const code = ch.codePointAt(0)!;
    switch (ch) {
      case '"':
        out += '\\"';
        break;
      case "\\":
        out += "\\\\";
        break;
      case "\b":
        out += "\\b";
        break;
      case "\f":
        out += "\\f";
        break;
      case "\n":
        out += "\\n";
        break;
      case "\r":
        out += "\\r";
        break;
      case "\t":
        out += "\\t";
        break;
      default:
        if (code < 0x20) {
          out += `\\u${code.toString(16).padStart(4, "0")}`;
        } else {
          out += ch;
        }
    }
  }
  return `${out}"`;
}

// ---------------------------------------------------------------------------
// HMAC / constant-time / RFC 3339
// ---------------------------------------------------------------------------

function hmacSha256Hex(secret: Buffer, payload: Buffer): string {
  return createHmac("sha256", secret).update(payload).digest("hex");
}

function secretBytes(secret: string | Uint8Array): Buffer {
  if (typeof secret === "string") return Buffer.from(secret, "utf8");
  return Buffer.from(secret);
}

function isLowercaseHex(s: string): boolean {
  if (s.length === 0) return false;
  for (let i = 0; i < s.length; i++) {
    const c = s.charCodeAt(i);
    const isDigit = c >= 48 && c <= 57;
    const isLower = c >= 97 && c <= 102;
    if (!isDigit && !isLower) return false;
  }
  return true;
}

/** Constant-time string equality; length mismatch returns false without throwing. */
export function constantTimeEqualString(a: string, b: string): boolean {
  const ba = Buffer.from(a, "utf8");
  const bb = Buffer.from(b, "utf8");
  if (ba.length !== bb.length) {
    // Walk the longer buffer against itself so the early-exit path still does work.
    const longer = ba.length >= bb.length ? ba : bb;
    try {
      timingSafeEqual(longer, longer);
    } catch {
      // ignore
    }
    return false;
  }
  return timingSafeEqual(ba, bb);
}

function timestampStillValid(expiresAt: string, now: string): boolean {
  const exp = parseRfc3339Secs(expiresAt);
  const nowSecs = parseRfc3339Secs(now);
  if (exp === null || nowSecs === null) return false;
  return exp > nowSecs;
}

/** Parse exactly `len` ASCII digits (`0..=9`). Rejects Unicode digits. */
function asciiDigits(s: string, len: number): number | null {
  if (s.length !== len) return null;
  for (let i = 0; i < s.length; i++) {
    const c = s.charCodeAt(i);
    if (c < 0x30 || c > 0x39) return null;
  }
  return Number(s);
}

/**
 * Parse strict RFC 3339 (`YYYY-MM-DDTHH:MM:SS[.d+](Z|±HH:MM)`) to UTC epoch
 * seconds. ASCII digits only, fixed widths, uppercase `T`/`Z`, year
 * `0001..=9999`, Gregorian calendar, leap-second `:60`. Rejects whitespace,
 * leading `+/-` on the year, Unicode digits, empty/non-digit fractional
 * seconds, missing timezone, lowercase `t`/`z`, and malformed offsets.
 */
export function parseRfc3339Secs(s: string): number | null {
  if (typeof s !== "string" || s.length === 0) return null;
  for (let i = 0; i < s.length; i++) {
    const c = s.charCodeAt(i);
    // Reject ASCII whitespace (space/tab/CR/LF/…).
    if (c === 0x20 || (c >= 0x09 && c <= 0x0d)) return null;
  }
  const split = splitRfc3339Offset(s);
  if (!split) return null;
  let { datetime, offsetSecs } = split;
  const dot = datetime.indexOf(".");
  if (dot >= 0) {
    const frac = datetime.slice(dot + 1);
    if (frac.length === 0 || asciiDigits(frac, frac.length) === null) return null;
    datetime = datetime.slice(0, dot);
  }
  const tPos = datetime.indexOf("T");
  if (tPos < 0) return null;
  const date = datetime.slice(0, tPos);
  const time = datetime.slice(tPos + 1);
  const dParts = date.split("-");
  if (dParts.length !== 3) return null;
  const [yStr, moStr, dStr] = dParts as [string, string, string];
  const year = asciiDigits(yStr, 4);
  const month = asciiDigits(moStr, 2);
  const day = asciiDigits(dStr, 2);
  const tParts = time.split(":");
  if (tParts.length !== 3) return null;
  const [hStr, miStr, sStr] = tParts as [string, string, string];
  const hour = asciiDigits(hStr, 2);
  const minute = asciiDigits(miStr, 2);
  const second = asciiDigits(sStr, 2);
  if (
    year === null ||
    month === null ||
    day === null ||
    hour === null ||
    minute === null ||
    second === null
  ) {
    return null;
  }
  if (year < 1 || year > 9999) return null;
  if (month < 1 || month > 12) return null;
  const dim = daysInMonth(year, month);
  if (day < 1 || day > dim) return null;
  if (hour < 0 || hour > 23 || minute < 0 || minute > 59 || second < 0 || second > 60) {
    return null;
  }
  const local = daysFromCivil(year, month, day);
  if (local === null) return null;
  return local * 86_400 + hour * 3600 + minute * 60 + second - offsetSecs;
}

function isLeapYear(year: number): boolean {
  return (year % 4 === 0 && year % 100 !== 0) || year % 400 === 0;
}

function daysInMonth(year: number, month: number): number {
  switch (month) {
    case 1:
    case 3:
    case 5:
    case 7:
    case 8:
    case 10:
    case 12:
      return 31;
    case 4:
    case 6:
    case 9:
    case 11:
      return 30;
    case 2:
      return isLeapYear(year) ? 29 : 28;
    default:
      return 0;
  }
}

function splitRfc3339Offset(
  s: string,
): { datetime: string; offsetSecs: number } | null {
  if (s.endsWith("Z")) {
    return { datetime: s.slice(0, -1), offsetSecs: 0 };
  }
  // Reject lowercase z and other timezone suffixes without a numeric offset.
  // Uppercase `T` only — lowercase `t` / missing separator fail closed.
  const tPos = s.indexOf("T");
  if (tPos < 0) return null;
  const afterT = s.slice(tPos + 1);
  let rel = -1;
  for (let i = afterT.length - 1; i >= 0; i--) {
    const ch = afterT[i];
    if (ch === "+" || ch === "-") {
      rel = i;
      break;
    }
  }
  if (rel < 0) return null;
  const absIdx = tPos + 1 + rel;
  const signCh = s[absIdx];
  const sign = signCh === "+" ? 1 : signCh === "-" ? -1 : 0;
  if (sign === 0) return null;
  const datetime = s.slice(0, absIdx);
  const offset = s.slice(absIdx + 1);
  const colon = offset.indexOf(":");
  if (colon < 0) return null;
  const oh = asciiDigits(offset.slice(0, colon), 2);
  const om = asciiDigits(offset.slice(colon + 1), 2);
  if (oh === null || om === null) return null;
  if (oh < 0 || oh > 23 || om < 0 || om > 59) return null;
  return { datetime, offsetSecs: sign * (oh * 3600 + om * 60) };
}

/** Howard Hinnant civil → days since 1970-01-01. */
function daysFromCivil(year: number, month: number, day: number): number | null {
  let y = month <= 2 ? year - 1 : year;
  const era = Math.floor(y / 400);
  const yoe = y - era * 400;
  const mp = month > 2 ? month - 3 : month + 9;
  const doy = Math.floor((153 * mp + 2) / 5) + day - 1;
  if (doy < 0 || doy > 365) return null;
  const doe = yoe * 365 + Math.floor(yoe / 4) - Math.floor(yoe / 100) + doy;
  return era * 146_097 + doe - 719_468;
}

function nowUtcRfc3339(): string {
  const secs = Math.floor(Date.now() / 1000);
  return formatRfc3339Z(secs);
}

function formatRfc3339Z(unixSecs: number): string {
  const days = Math.floor(unixSecs / 86_400);
  const tod = ((unixSecs % 86_400) + 86_400) % 86_400;
  const { y, m, d } = civilFromDays(days);
  const hour = Math.floor(tod / 3600);
  const minute = Math.floor((tod % 3600) / 60);
  const second = tod % 60;
  const pad = (n: number, w = 2) => String(n).padStart(w, "0");
  return `${pad(y, 4)}-${pad(m)}-${pad(d)}T${pad(hour)}:${pad(minute)}:${pad(second)}Z`;
}

function civilFromDays(z: number): { y: number; m: number; d: number } {
  z = z + 719_468;
  const era = Math.floor(z / 146_097);
  const doe = z - era * 146_097;
  const yoe = Math.floor((doe - Math.floor(doe / 1460) + Math.floor(doe / 36524) - Math.floor(doe / 146_096)) / 365);
  let y = yoe + era * 400;
  const doy = doe - (365 * yoe + Math.floor(yoe / 4) - Math.floor(yoe / 100));
  const mp = Math.floor((5 * doy + 2) / 153);
  const d = doy - Math.floor((153 * mp + 2) / 5) + 1;
  const m = mp < 10 ? mp + 3 : mp - 9;
  if (m <= 2) y += 1;
  return { y, m, d };
}

function hasOwn(obj: object, key: string): boolean {
  return Object.prototype.hasOwnProperty.call(obj, key);
}

function requireString(obj: Record<string, unknown>, key: string): string {
  // Own properties only — inherited prototype fields are rejected as missing.
  if (!hasOwn(obj, key)) {
    throw new ApprovalReceiptError(
      "MALFORMED",
      "invalid approval_receipt: missing or wrong-typed field",
    );
  }
  const v = obj[key];
  if (typeof v !== "string") {
    throw new ApprovalReceiptError(
      "MALFORMED",
      "invalid approval_receipt: missing or wrong-typed field",
    );
  }
  return v;
}

function optionalString(obj: Record<string, unknown>, key: string): string | null {
  if (!hasOwn(obj, key) || obj[key] === null || obj[key] === undefined) return null;
  const v = obj[key];
  if (typeof v !== "string") {
    throw new ApprovalReceiptError(
      "MALFORMED",
      "invalid approval_receipt: missing or wrong-typed field",
    );
  }
  return v;
}

function parseAllowedWrites(obj: Record<string, unknown>): string[] {
  if (!hasOwn(obj, "allowed_writes") || obj["allowed_writes"] === null || obj["allowed_writes"] === undefined) {
    return [];
  }
  const v = obj["allowed_writes"];
  if (!Array.isArray(v)) {
    throw new ApprovalReceiptError(
      "MALFORMED",
      "invalid approval_receipt: missing or wrong-typed field",
    );
  }
  const out: string[] = [];
  for (const item of v) {
    if (typeof item !== "string") {
      throw new ApprovalReceiptError(
        "MALFORMED",
        "invalid approval_receipt: missing or wrong-typed field",
      );
    }
    out.push(item);
  }
  return out;
}

