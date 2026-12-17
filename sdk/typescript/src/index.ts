/**
 * `@weave-lang/sdk` — zero-runtime-dependency TypeScript client for
 * `weave-mcp --http` (MCP Streamable HTTP, 2025-06-18) and plan.v1.
 */

export { WeaveClient } from "./client.js";

export {
  WeaveError,
  WeaveHttpError,
  WeaveAuthError,
  WeaveTimeoutError,
  WeaveProtocolError,
  WeaveToolError,
  WeavePlanGateError,
  WeaveSessionError,
  redactSecrets,
  redactValue,
  sanitizeCause,
  type WeaveErrorCode,
  type WeaveErrorOptions,
} from "./errors.js";

export {
  parsePlanV1,
  planFromToolResult,
  planJsonFromToolText,
  PlanParseError,
  type Effect,
  type ArgSource,
  type PlannedArg,
  type PlannedFootprint,
  type PlannedCall,
  type PlanV1,
} from "./plan.js";

export {
  evaluatePlan,
  assertPlanAllowed,
  denyIrreversible,
  type PlanGateOptions,
  type PlanGateResult,
} from "./policy.js";

export {
  MAX_POLICY_BYTES,
  PolicyParseError,
  parsePolicyBytes,
  parsePolicyString,
  loadPolicyFile,
  policyDigest,
  type PolicyReport,
} from "./policy_digest.js";

export {
  ApprovalReceiptError,
  parseApprovalReceipt,
  approvalReceiptSigningPayload,
  approvalReceiptToWire,
  mintApprovalReceipt,
  verifyApprovalReceipt,
  canonicalJson,
  constantTimeEqualString,
  parseRfc3339Secs,
  type ApprovalReceipt,
  type MintApprovalReceiptOptions,
  type VerifyApprovalReceiptOptions,
} from "./receipt.js";

export {
  AUDIT_CHAIN_GENESIS_HASH,
  MAX_CHECKPOINT_ANCHOR_BYTES,
  MAX_CHECKPOINT_LINE_BYTES,
  MAX_HEAD_ANCHOR_BYTES,
  computeAuditEntryHash,
  formatAuditAnchor,
  isAuditChainHash,
  parseAnchorObject,
  parseCheckpointAnchorBytes,
  parseHeadAnchorBytes,
  verifyAuditChainLines,
  verifyAuditLog,
  type AuditAnchor,
  type AuditChainAnchor,
  type AuditChainResult,
  type VerifyAuditChainOptions,
} from "./audit.js";

export {
  MCP_PROTOCOL_VERSION,
  isJsonRpcFailure,
  type ClientInfo,
  type FetchLike,
  type WeaveClientOptions,
  type ScriptedToolInput,
  type WeaveScriptArgs,
  type GatePolicy,
  type Policy,
  type WeaveGateArgs,
  type WeaveGateResult,
  type WeaveReplayArgs,
  type McpTool,
  type InitializeResult,
  type TextContent,
  type ToolCallResult,
  type WeaveRunResult,
  type JsonRpcRequest,
  type JsonRpcSuccess,
  type JsonRpcFailure,
  type JsonRpcResponse,
} from "./types.js";
