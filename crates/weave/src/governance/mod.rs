//! Shared fail-closed policy / plan_hash / receipt / audit-chain helpers
//! (also re-exported at crate root where applicable).

mod audit_anchor;
mod audit_chain;

pub use audit_anchor::{
    format_audit_anchor, parse_anchor_object, parse_checkpoint_anchor_bytes,
    parse_checkpoint_anchor_reader, parse_head_anchor_bytes, AuditAnchor, AuditAnchorError,
    MAX_CHECKPOINT_LINE_BYTES, MAX_HEAD_ANCHOR_BYTES,
};
pub use audit_chain::{
    compute_audit_entry_hash, compute_audit_entry_hash_value, is_audit_chain_hash, next_audit_seq,
    sha256_hex_prefixed, verify_audit_chain_entry, verify_audit_chain_value, AuditChainError,
    AUDIT_CHAIN_GENESIS_HASH,
};
pub use crate::plan_hash::*;
pub use crate::policy::*;
pub use crate::receipt::*;
