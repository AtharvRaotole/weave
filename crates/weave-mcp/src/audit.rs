//! Append-only structured JSONL audit log for `weave-mcp`.
//!
//! Privacy: never log raw bearer tokens, HMAC secrets, receipt signatures,
//! script bodies, or tool arguments.
//!
//! Optional `--audit-chain` mode adds a tamper-evident SHA-256 hash chain
//! (`seq` / `prev_hash` / `entry_hash`) using the shared primitives in
//! `weave::governance`. Chain updates use the same Mutex + `File::lock` +
//! `(st_dev, st_ino)` swap guard + under-lock offset refresh + `flush` /
//! `sync_data` discipline as the receipt ledger, so two processes sharing one
//! `--audit-log` never fork or duplicate `seq`.

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value as Json};
use weave::{
    compute_audit_entry_hash, format_audit_anchor, next_audit_seq, parse_checkpoint_anchor_reader,
    parse_head_anchor_bytes, sha256_hex_prefixed, verify_audit_chain_value, AuditAnchor,
    AUDIT_CHAIN_GENESIS_HASH, MAX_HEAD_ANCHOR_BYTES,
};

/// Max bytes per JSONL line (exclusive of trailing newline), matching `weave audit`.
pub const MAX_AUDIT_LINE_BYTES: usize = 1024 * 1024;

/// Transport label written into each audit line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Transport {
    #[default]
    Stdio,
    Http,
}

impl Transport {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stdio => "stdio",
            Self::Http => "http",
        }
    }
}

/// Per-request metadata for audit lines (never includes secrets).
#[derive(Clone, Debug, Default)]
pub struct RequestMeta {
    pub transport: Transport,
    pub session_id: Option<String>,
}

/// Decision recorded for an audited event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuditDecision {
    Allowed,
    Denied,
    Error,
}

impl AuditDecision {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allowed => "allowed",
            Self::Denied => "denied",
            Self::Error => "error",
        }
    }
}

/// One audit event (serialized as a single JSON line).
#[derive(Clone, Debug)]
pub struct AuditEvent {
    pub transport: Transport,
    pub session_id: Option<String>,
    pub event: &'static str,
    pub tool: Option<String>,
    pub plan_hash: Option<String>,
    pub decision: AuditDecision,
    pub approved_by: Option<String>,
    pub violations: Vec<String>,
    pub duration_ms: u64,
    /// Present for `policy_reload` (`"ok"` / `"error"`).
    pub reload_outcome: Option<&'static str>,
    /// Digest active before a `policy_reload` attempt.
    pub previous_policy_digest: Option<String>,
    /// New content digest on successful `policy_reload`.
    pub policy_digest: Option<String>,
}

struct AuditInner {
    file: File,
    /// Next 1-based sequence number when chain mode is enabled.
    next_seq: u64,
    /// Previous entry hash (or genesis) when chain mode is enabled.
    prev_hash: String,
    /// Byte length of the file last known to be fully verified / durably written.
    /// Catch-up and truncation detection compare against live `metadata().len()`.
    last_known_len: u64,
    /// Start byte offset of the most recently verified/written JSONL entry
    /// (inclusive). Together with `last_known_len` this bounds the exact on-disk
    /// bytes of that entry (including its trailing newline).
    last_entry_offset: u64,
    /// SHA-256 (`sha256:<hex>`) of the exact bytes at
    /// `last_entry_offset..last_known_len`. Empty when `last_known_len == 0`.
    last_line_sha256: String,
    /// Physical lines verified through `last_known_len` (blank lines are rejected
    /// in chain mode, so this equals the number of chained entries).
    physical_line_count: u64,
}

/// Mutex-serialized append-only JSONL writer.
#[derive(Debug)]
pub struct AuditLog {
    path: PathBuf,
    chain: bool,
    /// Optional external head-anchor file rewritten after every chained append.
    head_anchor_path: Option<PathBuf>,
    /// Optional checkpoint-anchor JSONL file; a pin is appended every
    /// `checkpoint_every` chained entries (requires `checkpoint_path`).
    checkpoint_path: Option<PathBuf>,
    checkpoint_every: u64,
    inner: Mutex<AuditInner>,
}

impl std::fmt::Debug for AuditInner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuditInner")
            .field("next_seq", &self.next_seq)
            .field("prev_hash", &self.prev_hash)
            .field("last_known_len", &self.last_known_len)
            .field("last_entry_offset", &self.last_entry_offset)
            .field("physical_line_count", &self.physical_line_count)
            .finish_non_exhaustive()
    }
}

impl AuditLog {
    /// Open `path` in append mode (`create(true).append(true)`). Fail closed if
    /// the path is a directory or cannot be opened for append.
    ///
    /// Without chain mode this preserves the historical audit record format
    /// (no `seq` / `prev_hash` / `entry_hash`).
    pub fn open(path: &Path) -> Result<Self, String> {
        Self::open_with_chain(path, false)
    }

    /// Open `path` with optional tamper-evident hash chaining.
    ///
    /// When `chain` is true:
    /// - Rejects directories / non-regular files (FIFO/device) before hanging.
    /// - Streams and verifies every existing line (1 MiB cap, full chain).
    /// - Resumes at `last_seq + 1` / `last_entry_hash`, or genesis if empty.
    pub fn open_with_chain(path: &Path, chain: bool) -> Result<Self, String> {
        Self::open_with_anchors(path, chain, None, None, 1)
    }

    /// Open a chained audit log with optional external head / checkpoint anchors.
    ///
    /// `head_anchor` is atomically rewritten after every durable chained append.
    /// `checkpoint` receives an appended JSONL pin whenever the written `seq` is
    /// a multiple of `checkpoint_every` (`>= 1`). Both require `chain == true`.
    pub fn open_with_anchors(
        path: &Path,
        chain: bool,
        head_anchor: Option<&Path>,
        checkpoint: Option<&Path>,
        checkpoint_every: u64,
    ) -> Result<Self, String> {
        if (head_anchor.is_some() || checkpoint.is_some()) && !chain {
            return Err("--audit-head-anchor / --audit-checkpoint require --audit-chain".into());
        }
        if checkpoint.is_some() && checkpoint_every < 1 {
            return Err("--audit-checkpoint-every must be >= 1".into());
        }
        // Parent must exist before create; missing parent is a clean startup
        // error (never hang probing a FIFO under a missing directory).
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() && !parent.exists() {
                return Err("--audit-log parent directory does not exist".into());
            }
        }

        // O_NONBLOCK + fd fstat + fchmod(0600): FIFOs / devices / dirs fail
        // closed without hanging; new and pre-existing files end owner-only.
        let mut options = OpenOptions::new();
        options.read(true).create(true).append(true);
        let file =
            crate::fsutil::open_regular_file_private(path, options).map_err(|err| match err {
                crate::fsutil::RegularFileError::Directory => {
                    "--audit-log path is a directory".to_string()
                }
                crate::fsutil::RegularFileError::NotRegular => {
                    "--audit-log path is not a regular file".to_string()
                }
                crate::fsutil::RegularFileError::Unreadable => {
                    "--audit-log path is unreadable or not writable".to_string()
                }
            })?;
        let metadata = file
            .metadata()
            .map_err(|_| "--audit-log path is unreadable or not writable".to_string())?;
        if metadata.permissions().readonly() {
            return Err("--audit-log path is unreadable or not writable".into());
        }

        if head_anchor.is_some() || checkpoint.is_some() {
            // With the log open, also detect alternate spellings on
            // case-insensitive filesystems via the file identity.
            check_distinct_paths(path, head_anchor, checkpoint)?;
        }
        if let Some(p) = head_anchor {
            prepare_anchor_parent(p, "--audit-head-anchor")?;
        }
        if let Some(p) = checkpoint {
            prepare_anchor_parent(p, "--audit-checkpoint")?;
        }

        let mut inner = AuditInner {
            file,
            next_seq: 1,
            prev_hash: AUDIT_CHAIN_GENESIS_HASH.to_string(),
            last_known_len: 0,
            last_entry_offset: 0,
            last_line_sha256: String::new(),
            physical_line_count: 0,
        };

        let head_anchor_path = head_anchor.map(|p| p.to_path_buf());
        let checkpoint_path = checkpoint.map(|p| p.to_path_buf());
        let checkpoint_every = checkpoint_every.max(1);

        if chain {
            // Exclusive lock covers chain refresh + existing-anchor verification
            // + optional first-time head/checkpoint initialization so a truncated
            // or rewritten log cannot clobber a good external pin on restart.
            inner
                .file
                .lock()
                .map_err(|err| format!("--audit-log `{}`: lock failed: {err}", path.display()))?;
            let init = init_anchors_locked(&mut inner, path, head_anchor, checkpoint);
            let unlock = inner.file.unlock();
            init?;
            unlock.map_err(|err| format!("audit log unlock failed: {err}"))?;
        }

        Ok(Self {
            path: path.to_path_buf(),
            chain,
            head_anchor_path,
            checkpoint_path,
            checkpoint_every,
            inner: Mutex::new(inner),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn chain_enabled(&self) -> bool {
        self.chain
    }

    /// Append one JSON line and flush. Never logs secrets/signatures/args.
    ///
    /// When chain mode is enabled: exclusive file lock, inode swap guard,
    /// under-lock catch-up of any bytes written by other handles since
    /// `last_known_len`, then `flush` + `sync_data`. In-memory
    /// `(seq, prev_hash, last_known_len)` advance only after a successful
    /// durable write — so a failed `sync_data` after `write_all` is healed on
    /// the next write via catch-up rather than duplicating `seq`.
    pub fn write(&self, event: &AuditEvent) -> Result<(), String> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| "audit log lock poisoned".to_string())?;

        if !self.chain {
            let line = event_json(event);
            let mut text = serde_json::to_string(&line).map_err(|err| err.to_string())?;
            text.push('\n');
            inner
                .file
                .write_all(text.as_bytes())
                .map_err(|err| format!("audit log write: {err}"))?;
            inner
                .file
                .flush()
                .map_err(|err| format!("audit log flush: {err}"))?;
            return Ok(());
        }

        let head_path = self.head_anchor_path.as_deref();
        let checkpoint_path = self.checkpoint_path.as_deref();
        let checkpoint_every = self.checkpoint_every;
        with_file_lock(&mut inner, &self.path, |inner| {
            let mut obj = event_json_map(event);
            obj.insert("seq".into(), json!(inner.next_seq));
            obj.insert("prev_hash".into(), json!(inner.prev_hash));
            let entry_hash = compute_audit_entry_hash(&obj)
                .map_err(|err| format!("audit chain canonicalize: {err}"))?;
            obj.insert("entry_hash".into(), Json::String(entry_hash.clone()));

            let mut text =
                serde_json::to_string(&Json::Object(obj)).map_err(|err| err.to_string())?;
            text.push('\n');
            let written = text.len() as u64;

            inner
                .file
                .write_all(text.as_bytes())
                .map_err(|err| format!("audit log write: {err}"))?;
            inner
                .file
                .flush()
                .map_err(|err| format!("audit log flush: {err}"))?;
            inner
                .file
                .sync_data()
                .map_err(|err| format!("audit log sync: {err}"))?;

            // Advance ONLY after durable write succeeds.
            let line_no = inner.next_seq;
            let entry_start = inner.last_known_len;
            inner.next_seq =
                next_audit_seq(inner.next_seq, line_no).map_err(|err| err.to_string())?;
            inner.prev_hash = entry_hash.clone();
            inner.last_entry_offset = entry_start;
            inner.last_line_sha256 = sha256_hex_prefixed(text.as_bytes());
            inner.last_known_len = entry_start
                .checked_add(written)
                .ok_or_else(|| "audit log length overflow".to_string())?;
            inner.physical_line_count = inner
                .physical_line_count
                .checked_add(1)
                .ok_or_else(|| "audit log line count overflow".to_string())?;

            // External anchors MUST update before releasing the exclusive
            // audit-log lock so concurrent writers cannot interleave
            // checkpoint lines or regress the head tip.
            if let Some(head_path) = head_path {
                write_head_anchor_atomic(head_path, line_no, &entry_hash)?;
            }
            if let Some(checkpoint_path) = checkpoint_path {
                if line_no.is_multiple_of(checkpoint_every) {
                    append_checkpoint_anchor(checkpoint_path, line_no, &entry_hash)?;
                }
            }
            Ok(())
        })
    }
}

/// Check destinations before opening or creating them. A head is replaced on
/// every append, while the log and checkpoint history are append-only.
fn check_distinct_paths(
    log: &Path,
    head: Option<&Path>,
    checkpoint: Option<&Path>,
) -> Result<(), String> {
    const OVERLAP: &str = "audit log, head and checkpoint must be distinct files";
    let mut names = Vec::new();
    #[cfg(unix)]
    let mut identities = Vec::new();
    for path in [Some(log), head, checkpoint].into_iter().flatten() {
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let dir = parent
            .canonicalize()
            .map_err(|_| "cannot resolve audit file parent")?;
        let name = dir.join(path.file_name().ok_or("expected an audit file name")?);
        if names.contains(&name) {
            return Err(OVERLAP.into());
        }
        names.push(name);
        match path.symlink_metadata() {
            Ok(meta) => {
                if meta.is_symlink() {
                    return Err("audit files with external anchors must not be symlinks".into());
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    let id = (meta.dev(), meta.ino());
                    if identities.contains(&id) {
                        return Err(OVERLAP.into());
                    }
                    identities.push(id);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err("cannot check audit file metadata".into()),
        }
    }
    Ok(())
}

fn prepare_anchor_parent(path: &Path, flag: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            return Err(format!("{flag} parent directory does not exist"));
        }
    }
    if path.is_dir() {
        return Err(format!("{flag} path is a directory"));
    }
    Ok(())
}

/// During the initial chain refresh under exclusive lock, check any existing
/// external anchors against the log tip / entry hashes, then initialize missing
/// files. Never clobber a mismatched pin — fail closed so truncation /
/// rewrite-from-genesis across restarts stays detectable.
///
/// A missing checkpoint file is created only **after** head/checkpoint
/// verification succeeds and **before** the head-anchor write, so a failed
/// checkpoint create cannot leave a newly written head tip. If this startup
/// created the checkpoint and the subsequent head-anchor write fails, that
/// new checkpoint file is removed. A checkpoint that already existed is never
/// deleted.
fn init_anchors_locked(
    inner: &mut AuditInner,
    audit_path: &Path,
    head_path: Option<&Path>,
    checkpoint_path: Option<&Path>,
) -> Result<(), String> {
    let head = head_path.map(try_load_head_anchor).transpose()?.flatten();
    let pins = checkpoint_path
        .map(try_load_checkpoint_anchors)
        .transpose()?
        .flatten();
    let checkpoint_needs_create = checkpoint_path.is_some() && pins.is_none();
    let mut pending = pins.as_deref().unwrap_or_default().iter().peekable();

    // Compare the sorted pins during the normal verification pass. Never
    // copy the log or keep a second index of every verified event in RAM.
    refresh_chain_locked(inner, audit_path, |seq, hash| {
        if let Some(pin) = pending.next_if(|pin| pin.seq == seq) {
            if pin.hash != hash {
                return Err(format!(
                    "existing checkpoint hash mismatch at seq {seq} (refusing to continue)"
                ));
            }
        }
        if head
            .as_ref()
            .is_some_and(|pin| pin.seq == seq && pin.hash != hash)
        {
            return Err("existing head anchor hash mismatch (refusing to overwrite)".into());
        }
        Ok(())
    })?;
    if let Some(pin) = pending.next() {
        return Err(format!(
            "audit log does not reach existing checkpoint seq {} (refusing to continue)",
            pin.seq
        ));
    }
    let tip_seq = inner.next_seq - 1;
    if let Some(pin) = &head {
        if tip_seq == 0 && (pin.seq != 0 || pin.hash != AUDIT_CHAIN_GENESIS_HASH) {
            return Err(
                "empty audit log does not match existing head anchor (refusing to overwrite)"
                    .into(),
            );
        }
        if pin.seq > tip_seq || (pin.seq == 0 && tip_seq != 0) {
            return Err("existing head anchor sequence mismatch (refusing to overwrite)".into());
        }
    }

    // Create a missing checkpoint *before* writing the head anchor so a failed
    // checkpoint create never leaves a newly written tip pin behind.
    let mut created_checkpoint = false;
    if checkpoint_needs_create {
        if let Some(path) = checkpoint_path {
            let mut opts = OpenOptions::new();
            opts.write(true).create_new(true);
            let _ =
                crate::fsutil::open_regular_file_private(path, opts).map_err(|err| match err {
                    crate::fsutil::RegularFileError::Directory => {
                        "--audit-checkpoint path is a directory".to_string()
                    }
                    crate::fsutil::RegularFileError::NotRegular => {
                        "--audit-checkpoint path is not a regular file".to_string()
                    }
                    crate::fsutil::RegularFileError::Unreadable => {
                        "--audit-checkpoint path is unreadable or not writable".to_string()
                    }
                })?;
            created_checkpoint = true;
        }
    }

    if let Some(path) = head_path {
        if head.is_none_or(|pin| pin.seq != tip_seq) {
            if let Err(err) = write_head_anchor_atomic(path, tip_seq, &inner.prev_hash) {
                // Roll back only a checkpoint this startup created. Never delete
                // a pin file that was already on disk before open.
                if created_checkpoint {
                    if let Some(ckpt) = checkpoint_path {
                        let _ = std::fs::remove_file(ckpt);
                    }
                }
                return Err(err);
            }
        }
    }

    Ok(())
}

fn try_load_head_anchor(path: &Path) -> Result<Option<AuditAnchor>, String> {
    if !path
        .try_exists()
        .map_err(|_| "cannot inspect anchor path")?
    {
        return Ok(None);
    }
    let bytes = crate::fsutil::read_regular_file_bounded(path, MAX_HEAD_ANCHOR_BYTES as u64)
        .map_err(|err| match err {
            crate::fsutil::BoundedReadError::Directory => {
                "--audit-head-anchor path is a directory".to_string()
            }
            crate::fsutil::BoundedReadError::NotRegular => {
                "--audit-head-anchor path is not a regular file".to_string()
            }
            crate::fsutil::BoundedReadError::Unreadable => {
                "--audit-head-anchor path is unreadable".to_string()
            }
            crate::fsutil::BoundedReadError::TooLarge => {
                "--audit-head-anchor file exceeds size limit".to_string()
            }
        })?;
    // Existing 0-byte head is corrupt/tampered — fail closed (never overwrite).
    if bytes.is_empty() {
        return Err("--audit-head-anchor: anchor file is empty".into());
    }
    parse_head_anchor_bytes(&bytes)
        .map(Some)
        .map_err(|err| format!("--audit-head-anchor: {err}"))
}

fn try_load_checkpoint_anchors(path: &Path) -> Result<Option<Vec<AuditAnchor>>, String> {
    if !path
        .try_exists()
        .map_err(|_| "cannot inspect anchor path")?
    {
        return Ok(None);
    }
    let mut file = crate::fsutil::open_regular_file(path).map_err(|err| match err {
        crate::fsutil::RegularFileError::Directory => {
            "--audit-checkpoint path is a directory".to_string()
        }
        crate::fsutil::RegularFileError::NotRegular => {
            "--audit-checkpoint path is not a regular file".to_string()
        }
        crate::fsutil::RegularFileError::Unreadable => {
            "--audit-checkpoint path is unreadable".to_string()
        }
    })?;
    // Stream JSONL with a per-line cap (no whole-file size limit).
    // Empty existing file counts as "present but empty pins" (verified as OK).
    let pins = parse_checkpoint_anchor_reader(&mut file)
        .map_err(|err| format!("--audit-checkpoint: {err}"))?;
    Ok(Some(pins))
}

/// Atomically rewrite a head-anchor file as `{"seq":N,"hash":"sha256:…"}`.
fn write_head_anchor_atomic(path: &Path, seq: u64, hash: &str) -> Result<(), String> {
    let body = format!("{}\n", format_audit_anchor(seq, hash));
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    let dir = parent.unwrap_or_else(|| Path::new("."));
    let tmp_name = format!(
        ".{}.tmp.{}-{}",
        path.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("head-anchor"),
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let tmp = dir.join(tmp_name);

    {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        let mut file =
            crate::fsutil::open_regular_file_private(&tmp, opts).map_err(|err| match err {
                crate::fsutil::RegularFileError::Directory => {
                    "--audit-head-anchor path is a directory".to_string()
                }
                crate::fsutil::RegularFileError::NotRegular => {
                    "--audit-head-anchor path is not a regular file".to_string()
                }
                crate::fsutil::RegularFileError::Unreadable => {
                    "--audit-head-anchor path is unreadable or not writable".to_string()
                }
            })?;
        file.write_all(body.as_bytes())
            .map_err(|err| format!("audit head anchor write: {err}"))?;
        file.flush()
            .map_err(|err| format!("audit head anchor flush: {err}"))?;
        file.sync_data()
            .map_err(|err| format!("audit head anchor sync: {err}"))?;
    }

    std::fs::rename(&tmp, path).map_err(|err| {
        let _ = std::fs::remove_file(&tmp);
        format!("audit head anchor rename: {err}")
    })?;
    // Durably record the directory entry that names the new head file.
    // Supported on Unix; best-effort elsewhere (rename already succeeded).
    #[cfg(unix)]
    {
        match File::open(dir) {
            Ok(dir_file) => {
                if let Err(err) = dir_file.sync_all() {
                    return Err(format!("audit head anchor directory sync: {err}"));
                }
            }
            Err(err) => {
                return Err(format!("audit head anchor directory sync: {err}"));
            }
        }
    }
    Ok(())
}

fn append_checkpoint_anchor(path: &Path, seq: u64, hash: &str) -> Result<(), String> {
    let mut line = format_audit_anchor(seq, hash);
    line.push('\n');
    let mut opts = OpenOptions::new();
    opts.write(true).create(true).append(true);
    let mut file =
        crate::fsutil::open_regular_file_private(path, opts).map_err(|err| match err {
            crate::fsutil::RegularFileError::Directory => {
                "--audit-checkpoint path is a directory".to_string()
            }
            crate::fsutil::RegularFileError::NotRegular => {
                "--audit-checkpoint path is not a regular file".to_string()
            }
            crate::fsutil::RegularFileError::Unreadable => {
                "--audit-checkpoint path is unreadable or not writable".to_string()
            }
        })?;
    file.write_all(line.as_bytes())
        .map_err(|err| format!("audit checkpoint write: {err}"))?;
    file.flush()
        .map_err(|err| format!("audit checkpoint flush: {err}"))?;
    file.sync_data()
        .map_err(|err| format!("audit checkpoint sync: {err}"))?;
    Ok(())
}

fn event_json(event: &AuditEvent) -> Json {
    Json::Object(event_json_map(event))
}

fn event_json_map(event: &AuditEvent) -> Map<String, Json> {
    let mut obj = Map::new();
    obj.insert("ts".into(), json!(rfc3339_now()));
    obj.insert("transport".into(), json!(event.transport.as_str()));
    obj.insert("event".into(), json!(event.event));
    obj.insert("decision".into(), json!(event.decision.as_str()));
    obj.insert("duration_ms".into(), json!(event.duration_ms));
    if let Some(session_id) = &event.session_id {
        if !session_id.is_empty() {
            obj.insert("session_id".into(), json!(session_id));
        }
    }
    if let Some(tool) = &event.tool {
        obj.insert("tool".into(), json!(tool));
    }
    if let Some(plan_hash) = &event.plan_hash {
        obj.insert("plan_hash".into(), json!(plan_hash));
    }
    if let Some(approved_by) = &event.approved_by {
        obj.insert("approved_by".into(), json!(approved_by));
    }
    if !event.violations.is_empty() {
        obj.insert("violations".into(), json!(event.violations));
    }
    if let Some(outcome) = event.reload_outcome {
        obj.insert("outcome".into(), json!(outcome));
    }
    if let Some(prev) = &event.previous_policy_digest {
        obj.insert("previous_policy_digest".into(), json!(prev));
    }
    if let Some(digest) = &event.policy_digest {
        obj.insert("policy_digest".into(), json!(digest));
    }
    obj
}

fn with_file_lock<T>(
    inner: &mut AuditInner,
    path: &Path,
    body: impl FnOnce(&mut AuditInner) -> Result<T, String>,
) -> Result<T, String> {
    inner
        .file
        .lock()
        .map_err(|err| format!("audit log lock failed: {err}"))?;
    let result = (|| {
        ensure_same_inode(inner, path)?;
        refresh_chain_locked(inner, path, |_, _| Ok(()))?;
        body(inner)
    })();
    let unlock = inner.file.unlock();
    match (result, unlock) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(err), _) => Err(err),
        (Ok(_), Err(err)) => Err(format!("audit log unlock failed: {err}")),
    }
}

/// Fail closed if the path was unlinked or atomically replaced while we hold
/// an open handle (different `st_dev`/`st_ino`).
#[cfg(unix)]
fn ensure_same_inode(inner: &AuditInner, path: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let path_meta = std::fs::metadata(path)
        .map_err(|_| "audit log file was replaced or removed".to_string())?;
    let file_meta = inner
        .file
        .metadata()
        .map_err(|err| format!("audit log metadata failed: {err}"))?;
    if path_meta.dev() != file_meta.dev() || path_meta.ino() != file_meta.ino() {
        return Err("audit log file was replaced or removed".into());
    }
    Ok(())
}

#[cfg(not(unix))]
fn ensure_same_inode(_inner: &AuditInner, _path: &Path) -> Result<(), String> {
    Ok(())
}

/// Ingest and verify any bytes from `last_known_len` to EOF under the file lock.
///
/// Fail closed on external truncation (`current_len < last_known_len`), last-entry
/// overwrite (tail-anchor SHA-256 mismatch), blank/whitespace-only lines, a
/// truncated trailing line (no final `\n`), oversized lines, or any chain
/// mismatch. On success advances `(next_seq, prev_hash, last_known_len,
/// last_entry_offset, last_line_sha256, physical_line_count)`.
fn refresh_chain_locked(
    inner: &mut AuditInner,
    path: &Path,
    mut verify_pin: impl FnMut(u64, &str) -> Result<(), String>,
) -> Result<(), String> {
    let end = inner
        .file
        .seek(SeekFrom::End(0))
        .map_err(|err| format!("--audit-log `{}`: {err}", path.display()))?;
    if end < inner.last_known_len {
        return Err(format!(
            "--audit-log `{}` shrank unexpectedly (corrupt or truncated)",
            path.display()
        ));
    }

    // Before trusting `last_known_len`, re-read the last verified entry's exact
    // on-disk bytes. Catches truncate-to-0 + blank/junk pad past `last_known_len`
    // and same-length in-place overwrite of the tail (where `end == last_known_len`
    // would otherwise short-circuit catch-up).
    if inner.last_known_len > 0 {
        verify_last_entry_tail(inner, path)?;
    }

    if end == inner.last_known_len {
        let _ = inner.file.seek(SeekFrom::End(0));
        return Ok(());
    }

    let catchup_start = inner.last_known_len;
    inner
        .file
        .seek(SeekFrom::Start(catchup_start))
        .map_err(|err| format!("--audit-log `{}`: {err}", path.display()))?;

    let span = end - catchup_start;
    let mut limited = (&mut inner.file).take(span);
    let mut reader = BufReader::with_capacity(64 * 1024, &mut limited);

    let mut expected_seq = inner.next_seq;
    let mut expected_prev = inner.prev_hash.clone();
    let mut line_no = inner.physical_line_count;
    let mut consumed: u64 = 0;
    let mut last_entry_offset = inner.last_entry_offset;
    let mut last_line_sha256 = inner.last_line_sha256.clone();

    loop {
        let next_line = line_no + 1;
        let (raw, terminated) = match read_line_bounded_buf(&mut reader, MAX_AUDIT_LINE_BYTES)
            .map_err(|err| format!("--audit-log `{}` line {next_line}: {err}", path.display()))?
        {
            None => break,
            Some(pair) => pair,
        };
        // Include the trailing `\n` in consumed when present.
        let line_bytes = raw.len() as u64 + u64::from(terminated);
        let entry_start = catchup_start
            .checked_add(consumed)
            .ok_or_else(|| format!("--audit-log `{}`: length overflow", path.display()))?;
        consumed = consumed
            .checked_add(line_bytes)
            .ok_or_else(|| format!("--audit-log `{}`: length overflow", path.display()))?;
        line_no = next_line;

        if !terminated {
            return Err(format!(
                "--audit-log `{}` has a truncated line",
                path.display()
            ));
        }

        // Exact on-disk bytes for this entry = content + trailing `\n`.
        let mut on_disk = Vec::with_capacity(raw.len() + 1);
        on_disk.extend_from_slice(&raw);
        on_disk.push(b'\n');

        let mut bytes = raw;
        if bytes.last() == Some(&b'\r') {
            bytes.pop();
        }
        // Blank / whitespace-only lines are a chain/format error (fail closed).
        // Skipping them previously allowed truncate-to-0 + blank-pad past
        // `last_known_len` to look like a clean catch-up region.
        if bytes.iter().all(|b| b.is_ascii_whitespace()) {
            return Err(format!(
                "--audit-log `{}` line {line_no}: blank line in chained audit log",
                path.display()
            ));
        }

        let text = std::str::from_utf8(&bytes).map_err(|_| {
            format!(
                "--audit-log `{}` line {line_no}: not valid UTF-8 JSON",
                path.display()
            )
        })?;
        let value: Json = serde_json::from_str(text).map_err(|_| {
            format!(
                "--audit-log `{}` line {line_no}: malformed JSON",
                path.display()
            )
        })?;

        let entry_hash = verify_audit_chain_value(line_no, &value, expected_seq, &expected_prev)
            .map_err(|err| format!("--audit-log `{}`: {err}", path.display()))?;
        verify_pin(expected_seq, &entry_hash)?;
        expected_prev = entry_hash;
        expected_seq = next_audit_seq(expected_seq, line_no)
            .map_err(|err| format!("--audit-log `{}`: {err}", path.display()))?;

        last_entry_offset = entry_start;
        last_line_sha256 = sha256_hex_prefixed(&on_disk);
    }

    if consumed != span {
        // Region ended mid-line without a final newline (Take exhausted).
        return Err(format!(
            "--audit-log `{}` has a truncated line",
            path.display()
        ));
    }
    // Defensive: non-empty catch-up regions must end with `\n`.
    if span > 0 {
        let mut last = [0u8; 1];
        inner
            .file
            .seek(SeekFrom::Start(end - 1))
            .map_err(|err| format!("--audit-log `{}`: {err}", path.display()))?;
        inner
            .file
            .read_exact(&mut last)
            .map_err(|err| format!("--audit-log `{}`: {err}", path.display()))?;
        if last[0] != b'\n' {
            return Err(format!(
                "--audit-log `{}` has a truncated line",
                path.display()
            ));
        }
    }

    inner.next_seq = expected_seq;
    inner.prev_hash = expected_prev;
    inner.last_known_len = end;
    inner.last_entry_offset = last_entry_offset;
    inner.last_line_sha256 = last_line_sha256;
    inner.physical_line_count = line_no;
    let _ = inner.file.seek(SeekFrom::End(0));
    Ok(())
}

/// Re-read and fingerprint the last verified entry's on-disk bytes.
fn verify_last_entry_tail(inner: &mut AuditInner, path: &Path) -> Result<(), String> {
    if inner.last_known_len <= inner.last_entry_offset {
        return Err(format!(
            "--audit-log `{}` last entry bounds are corrupt",
            path.display()
        ));
    }
    let span = inner.last_known_len - inner.last_entry_offset;
    let max = (MAX_AUDIT_LINE_BYTES as u64).saturating_add(1);
    if span > max {
        return Err(format!(
            "--audit-log `{}` last entry exceeds line size limit",
            path.display()
        ));
    }
    let mut buf = vec![0u8; span as usize];
    inner
        .file
        .seek(SeekFrom::Start(inner.last_entry_offset))
        .map_err(|err| format!("--audit-log `{}`: {err}", path.display()))?;
    inner.file.read_exact(&mut buf).map_err(|_| {
        format!(
            "--audit-log `{}` last entry was modified or truncated",
            path.display()
        )
    })?;
    let digest = sha256_hex_prefixed(&buf);
    if digest != inner.last_line_sha256 {
        return Err(format!(
            "--audit-log `{}` last entry was modified",
            path.display()
        ));
    }
    Ok(())
}

/// Read one line via buffered IO, capped at `max` content bytes (excluding `\n`).
///
/// Returns `Ok(None)` on EOF with no buffered bytes. The bool is `true` when
/// the line was newline-terminated.
fn read_line_bounded_buf<R: BufRead>(
    reader: &mut R,
    max: usize,
) -> Result<Option<(Vec<u8>, bool)>, String> {
    let mut capped = reader.take(max as u64 + 1);
    let mut buf = Vec::new();
    let n = capped
        .read_until(b'\n', &mut buf)
        .map_err(|err| format!("read error: {err}"))?;
    if n == 0 {
        return Ok(None);
    }
    let terminated = buf.last() == Some(&b'\n');
    if terminated {
        buf.pop();
    }
    // `take(max+1)`: more than `max` content bytes without a newline → oversized.
    if !terminated && buf.len() > max {
        return Err(format!("line exceeds {max} byte limit"));
    }
    if terminated && buf.len() > max {
        return Err(format!("line exceeds {max} byte limit"));
    }
    Ok(Some((buf, terminated)))
}

fn rfc3339_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    // Match Python `_utc_now_iso` style (second resolution, trailing Z).
    let days = secs.div_euclid(86_400);
    let tod = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let hour = tod / 3600;
    let minute = (tod % 3600) / 60;
    let second = tod % 60;
    format!("{y:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::Arc;
    use std::thread;
    use weave::parse_checkpoint_anchor_bytes;

    fn tmp(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "weave-audit-{label}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample_event(decision: AuditDecision) -> AuditEvent {
        AuditEvent {
            transport: Transport::Stdio,
            session_id: None,
            event: "weave_run",
            tool: None,
            plan_hash: Some("abc".into()),
            decision,
            approved_by: Some("alice".into()),
            violations: Vec::new(),
            duration_ms: 12,
            reload_outcome: None,
            previous_policy_digest: None,
            policy_digest: None,
        }
    }

    fn verify_file_chain(path: &Path) -> Result<usize, String> {
        let text = fs::read_to_string(path).map_err(|e| e.to_string())?;
        let mut expected_seq = 1u64;
        let mut expected_prev = AUDIT_CHAIN_GENESIS_HASH.to_string();
        let mut n = 0usize;
        for (idx, line) in text.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let value: Json =
                serde_json::from_str(line).map_err(|_| "malformed JSON".to_string())?;
            let hash =
                verify_audit_chain_value((idx + 1) as u64, &value, expected_seq, &expected_prev)
                    .map_err(|e| e.to_string())?;
            expected_prev = hash;
            expected_seq =
                next_audit_seq(expected_seq, (idx + 1) as u64).map_err(|e| e.to_string())?;
            n += 1;
        }
        Ok(n)
    }

    #[test]
    fn opens_appends_and_rejects_directory() {
        let dir = tmp("basic");
        assert!(AuditLog::open(&dir).unwrap_err().contains("directory"));

        let path = dir.join("audit.jsonl");
        let log = AuditLog::open(&path).unwrap();
        log.write(&sample_event(AuditDecision::Allowed)).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        let line: Json = serde_json::from_str(text.lines().next().unwrap()).unwrap();
        assert_eq!(line["event"], "weave_run");
        assert_eq!(line["decision"], "allowed");
        assert_eq!(line["approved_by"], "alice");
        assert_eq!(line["plan_hash"], "abc");
        assert_eq!(line["transport"], "stdio");
        assert!(line.get("seq").is_none());
        assert!(line.get("entry_hash").is_none());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn chain_mode_writes_seq_and_resumes() {
        let dir = tmp("chain");
        let path = dir.join("audit.jsonl");
        {
            let log = AuditLog::open_with_chain(&path, true).unwrap();
            log.write(&sample_event(AuditDecision::Allowed)).unwrap();
            log.write(&sample_event(AuditDecision::Denied)).unwrap();
        }
        let text = fs::read_to_string(&path).unwrap();
        let lines: Vec<Json> = text
            .lines()
            .filter(|l| !l.is_empty())
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["seq"], 1);
        assert_eq!(lines[0]["prev_hash"], AUDIT_CHAIN_GENESIS_HASH);
        assert_eq!(lines[1]["seq"], 2);
        assert_eq!(lines[1]["prev_hash"], lines[0]["entry_hash"]);

        let log2 = AuditLog::open_with_chain(&path, true).unwrap();
        log2.write(&sample_event(AuditDecision::Error)).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        let lines: Vec<Json> = text
            .lines()
            .filter(|l| !l.is_empty())
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[2]["seq"], 3);
        assert_eq!(lines[2]["prev_hash"], lines[1]["entry_hash"]);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn chain_mode_fails_closed_on_tampered_existing_log() {
        let dir = tmp("tamper");
        let path = dir.join("audit.jsonl");
        {
            let log = AuditLog::open_with_chain(&path, true).unwrap();
            log.write(&sample_event(AuditDecision::Denied)).unwrap();
        }
        let mut text = fs::read_to_string(&path).unwrap();
        text = text.replace("\"denied\"", "\"allowed\"");
        fs::write(&path, text).unwrap();
        let err = AuditLog::open_with_chain(&path, true).unwrap_err();
        assert!(
            err.contains("entry_hash") || err.contains("mismatch") || err.contains("line 1"),
            "{err}"
        );
        assert!(!err.contains("allowed"), "{err}");
        assert!(!err.contains("denied"), "{err}");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn chain_mode_fails_closed_on_truncated_line() {
        let dir = tmp("trunc");
        let path = dir.join("audit.jsonl");
        fs::write(&path, "{\"ts\":\"2024-01-15T12:00:00Z\"").unwrap();
        let err = AuditLog::open_with_chain(&path, true).unwrap_err();
        assert!(
            err.contains("truncated") || err.contains("malformed"),
            "{err}"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn chain_cross_handle_concurrent_writes_verify() {
        let dir = tmp("cross-handle");
        let path = dir.join("audit.jsonl");
        let a = Arc::new(AuditLog::open_with_chain(&path, true).unwrap());
        let b = Arc::new(AuditLog::open_with_chain(&path, true).unwrap());

        let mut handles = Vec::new();
        for (i, log) in [a, b].into_iter().enumerate() {
            for j in 0..8 {
                let log = Arc::clone(&log);
                handles.push(thread::spawn(move || {
                    log.write(&AuditEvent {
                        transport: Transport::Http,
                        session_id: Some(format!("s-{i}-{j}")),
                        event: "weave_run",
                        tool: None,
                        plan_hash: None,
                        decision: AuditDecision::Allowed,
                        approved_by: None,
                        violations: Vec::new(),
                        duration_ms: 1,
                        reload_outcome: None,
                        previous_policy_digest: None,
                        policy_digest: None,
                    })
                }));
            }
        }
        for h in handles {
            h.join().unwrap().expect("chained write");
        }

        let n = verify_file_chain(&path).expect("chain must verify");
        assert_eq!(n, 16);
        let text = fs::read_to_string(&path).unwrap();
        let seqs: Vec<u64> = text
            .lines()
            .filter(|l| !l.is_empty())
            .map(|l| {
                let v: Json = serde_json::from_str(l).unwrap();
                v["seq"].as_u64().unwrap()
            })
            .collect();
        let mut sorted = seqs.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, (1..=16).collect::<Vec<_>>());
        assert_eq!(
            seqs, sorted,
            "seq must be assigned under the lock in order of durable append"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn chain_external_truncation_fails_closed() {
        let dir = tmp("ext-trunc");
        let path = dir.join("audit.jsonl");
        let log = AuditLog::open_with_chain(&path, true).unwrap();
        log.write(&sample_event(AuditDecision::Allowed)).unwrap();
        log.write(&sample_event(AuditDecision::Denied)).unwrap();

        // Externally truncate after durable writes — next write must fail closed.
        let meta_len = fs::metadata(&path).unwrap().len();
        assert!(meta_len > 0);
        OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(0)
            .unwrap();

        let err = log.write(&sample_event(AuditDecision::Error)).unwrap_err();
        assert!(err.contains("shrank") || err.contains("truncated"), "{err}");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn chain_truncate_blank_pad_fails_closed() {
        let dir = tmp("blank-pad");
        let path = dir.join("audit.jsonl");
        let log = AuditLog::open_with_chain(&path, true).unwrap();
        log.write(&sample_event(AuditDecision::Allowed)).unwrap();
        log.write(&sample_event(AuditDecision::Denied)).unwrap();
        let meta_len = fs::metadata(&path).unwrap().len();
        assert!(meta_len > 0);

        // Truncate to 0, then pad with blank lines past last_known_len.
        // Without the tail-anchor + blank rejection, catch-up would skip blanks
        // and append seq N with the stale prev_hash.
        OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(0)
            .unwrap();
        let pad = "\n".repeat((meta_len as usize) + 64);
        fs::write(&path, pad.as_bytes()).unwrap();
        assert!(fs::metadata(&path).unwrap().len() > meta_len);

        let before = fs::read(&path).unwrap();
        let err = log.write(&sample_event(AuditDecision::Error)).unwrap_err();
        assert!(
            err.contains("modified")
                || err.contains("blank")
                || err.contains("shrank")
                || err.contains("corrupt"),
            "{err}"
        );
        let after = fs::read(&path).unwrap();
        assert_eq!(before, after, "must not append after truncate+blank-pad");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn chain_truncate_junk_pad_fails_closed() {
        let dir = tmp("junk-pad");
        let path = dir.join("audit.jsonl");
        let log = AuditLog::open_with_chain(&path, true).unwrap();
        log.write(&sample_event(AuditDecision::Allowed)).unwrap();
        let meta_len = fs::metadata(&path).unwrap().len();

        OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(0)
            .unwrap();
        let mut pad = vec![b' '; meta_len as usize + 32];
        for (i, b) in pad.iter_mut().enumerate() {
            if i % 17 == 16 {
                *b = b'\n';
            } else {
                *b = b'x';
            }
        }
        if pad.last() != Some(&b'\n') {
            pad.push(b'\n');
        }
        fs::write(&path, &pad).unwrap();

        let before = fs::read(&path).unwrap();
        let err = log.write(&sample_event(AuditDecision::Denied)).unwrap_err();
        assert!(
            err.contains("modified")
                || err.contains("blank")
                || err.contains("malformed")
                || err.contains("UTF-8")
                || err.contains("mismatch")
                || err.contains("corrupt"),
            "{err}"
        );
        let after = fs::read(&path).unwrap();
        assert_eq!(before, after, "must not append after truncate+junk-pad");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn chain_startup_rejects_blank_lines() {
        let dir = tmp("startup-blank");
        let path = dir.join("audit.jsonl");
        fs::write(&path, "\n\n").unwrap();
        let err = AuditLog::open_with_chain(&path, true).unwrap_err();
        assert!(err.contains("blank"), "{err}");

        // Unchained open still tolerates blank lines.
        let log = AuditLog::open(&path).unwrap();
        log.write(&sample_event(AuditDecision::Allowed)).unwrap();
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn chain_same_length_tail_overwrite_fails_closed() {
        let dir = tmp("tail-overwrite");
        let path = dir.join("audit.jsonl");
        let log = AuditLog::open_with_chain(&path, true).unwrap();
        log.write(&sample_event(AuditDecision::Allowed)).unwrap();
        let original = fs::read(&path).unwrap();
        assert!(!original.is_empty());

        // Overwrite the entire file in place with same-length junk (no length change).
        let mut junk = vec![b'A'; original.len()];
        junk[original.len() - 1] = b'\n';
        fs::write(&path, &junk).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().len(), original.len() as u64);

        let before = fs::read(&path).unwrap();
        let err = log.write(&sample_event(AuditDecision::Denied)).unwrap_err();
        assert!(err.contains("modified"), "{err}");
        let after = fs::read(&path).unwrap();
        assert_eq!(before, after, "must not append after same-length overwrite");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn chain_catchup_heals_after_unsynced_peer_write() {
        // Two handles: A writes+syncs, B's next write must catch up under lock
        // and continue the chain (never reuse seq).
        let dir = tmp("catchup");
        let path = dir.join("audit.jsonl");
        let a = AuditLog::open_with_chain(&path, true).unwrap();
        let b = AuditLog::open_with_chain(&path, true).unwrap();
        a.write(&sample_event(AuditDecision::Allowed)).unwrap();
        b.write(&sample_event(AuditDecision::Denied)).unwrap();
        a.write(&sample_event(AuditDecision::Error)).unwrap();
        assert_eq!(verify_file_chain(&path).unwrap(), 3);
        let text = fs::read_to_string(&path).unwrap();
        let seqs: Vec<u64> = text
            .lines()
            .filter(|l| !l.is_empty())
            .map(|l| {
                let v: Json = serde_json::from_str(l).unwrap();
                v["seq"].as_u64().unwrap()
            })
            .collect();
        assert_eq!(seqs, vec![1, 2, 3]);
        let _ = fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn chain_inode_swap_fails_closed() {
        let dir = tmp("inode");
        let path = dir.join("audit.jsonl");
        let log = AuditLog::open_with_chain(&path, true).unwrap();
        log.write(&sample_event(AuditDecision::Allowed)).unwrap();

        let replacement = dir.join("replacement.jsonl");
        fs::write(&replacement, "").unwrap();
        fs::rename(&replacement, &path).unwrap();

        let err = log
            .write(&sample_event(AuditDecision::Allowed))
            .unwrap_err();
        assert!(err.contains("replaced or removed"), "{err}");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn anchor_files_cannot_alias_the_log_or_each_other() {
        let dir = tmp("anchor-paths");
        let path = dir.join("audit.jsonl");
        let head = dir.join("head.json");
        let alias = dir.join(".").join("head.json");
        assert!(AuditLog::open_with_anchors(&path, true, Some(&head), Some(&alias), 1).is_err());
        assert!(!head.exists());
        assert!(AuditLog::open_with_anchors(&path, true, None, Some(&path), 1).is_err());
        assert!(AuditLog::open_with_anchors(&path, true, Some(&path), None, 1).is_err());
        #[cfg(unix)]
        {
            fs::write(&path, "").unwrap();
            fs::hard_link(&path, &head).unwrap();
            assert!(AuditLog::open_with_anchors(&path, true, None, Some(&head), 1).is_err());
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn restart_verifies_older_pins_before_advancing_the_head() {
        let dir = tmp("anchor-prefix");
        let path = dir.join("audit.jsonl");
        let head = dir.join("head.json");
        let checkpoint = dir.join("checkpoint.jsonl");
        let open = || AuditLog::open_with_anchors(&path, true, Some(&head), Some(&checkpoint), 1);
        let log = open().unwrap();
        log.write(&sample_event(AuditDecision::Allowed)).unwrap();
        drop(log);
        let saved = fs::read(&head).unwrap();
        let log = AuditLog::open_with_chain(&path, true).unwrap();
        log.write(&sample_event(AuditDecision::Denied)).unwrap();
        drop(log);
        let wrong = format!("{}\n", format_audit_anchor(1, AUDIT_CHAIN_GENESIS_HASH));
        fs::write(&checkpoint, &wrong).unwrap();
        assert!(open().is_err());
        assert_eq!(fs::read(&head).unwrap(), saved);
        fs::write(&checkpoint, &saved).unwrap();
        fs::write(&head, &wrong).unwrap();
        assert!(open().is_err());
        fs::write(&head, saved).unwrap();
        drop(open().unwrap());
        assert_eq!(
            parse_head_anchor_bytes(&fs::read(&head).unwrap())
                .unwrap()
                .seq,
            2
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn restart_after_truncation_preserves_head_anchor() {
        let dir = tmp("head-trunc");
        let path = dir.join("audit.jsonl");
        let head = dir.join("head.anchor.json");
        let checkpoint = dir.join("ckpt.anchor.jsonl");
        {
            let log = AuditLog::open_with_anchors(&path, true, Some(&head), Some(&checkpoint), 1)
                .unwrap();
            for _ in 0..5 {
                log.write(&sample_event(AuditDecision::Allowed)).unwrap();
            }
        }
        let head_before = fs::read_to_string(&head).unwrap();
        let head_parsed = parse_head_anchor_bytes(head_before.trim().as_bytes()).unwrap();
        assert_eq!(head_parsed.seq, 5);

        // Truncate the log to 2 entries (silent rollback).
        let text = fs::read_to_string(&path).unwrap();
        let kept: String = text.lines().take(2).map(|l| format!("{l}\n")).collect();
        fs::write(&path, &kept).unwrap();

        let err = AuditLog::open_with_anchors(&path, true, Some(&head), Some(&checkpoint), 1)
            .unwrap_err();
        assert!(
            err.contains("refusing to overwrite") || err.contains("refusing to continue"),
            "{err}"
        );
        // Head anchor must be untouched.
        assert_eq!(fs::read_to_string(&head).unwrap(), head_before);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn restart_after_rewrite_from_genesis_preserves_head_anchor() {
        let dir = tmp("head-rewrite");
        let path = dir.join("audit.jsonl");
        let head = dir.join("head.anchor.json");
        {
            let log = AuditLog::open_with_anchors(&path, true, Some(&head), None, 1).unwrap();
            log.write(&sample_event(AuditDecision::Allowed)).unwrap();
            log.write(&sample_event(AuditDecision::Denied)).unwrap();
        }
        let head_before = fs::read_to_string(&head).unwrap();

        // Rewrite from genesis with a different first entry.
        fs::write(&path, "").unwrap();
        {
            let log = AuditLog::open_with_chain(&path, true).unwrap();
            let mut ev = sample_event(AuditDecision::Allowed);
            ev.duration_ms = 999;
            log.write(&ev).unwrap();
        }

        let err = AuditLog::open_with_anchors(&path, true, Some(&head), None, 1).unwrap_err();
        assert!(err.contains("refusing to overwrite"), "{err}");
        assert_eq!(fs::read_to_string(&head).unwrap(), head_before);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn empty_log_with_existing_nonempty_head_fails_startup() {
        let dir = tmp("empty-vs-head");
        let path = dir.join("audit.jsonl");
        let head = dir.join("head.anchor.json");
        {
            let log = AuditLog::open_with_anchors(&path, true, Some(&head), None, 1).unwrap();
            log.write(&sample_event(AuditDecision::Allowed)).unwrap();
        }
        let head_before = fs::read_to_string(&head).unwrap();
        fs::write(&path, "").unwrap();
        let err = AuditLog::open_with_anchors(&path, true, Some(&head), None, 1).unwrap_err();
        assert!(err.contains("empty audit log"), "{err}");
        assert_eq!(fs::read_to_string(&head).unwrap(), head_before);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn empty_head_anchor_file_fails_startup() {
        let dir = tmp("empty-head");
        let path = dir.join("audit.jsonl");
        let head = dir.join("head.anchor.json");
        fs::write(&head, b"").unwrap();
        let err = AuditLog::open_with_anchors(&path, true, Some(&head), None, 1).unwrap_err();
        assert!(err.contains("empty"), "{err}");
        assert_eq!(
            fs::metadata(&head).unwrap().len(),
            0,
            "must not overwrite empty head"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn failed_checkpoint_create_does_not_leave_new_head_anchor() {
        let dir = tmp("ckpt-create-no-head");
        let path = dir.join("audit.jsonl");
        let head = dir.join("head.anchor.json");
        let ro = dir.join("ro");
        fs::create_dir_all(&ro).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&ro, fs::Permissions::from_mode(0o500)).unwrap();
        }
        #[cfg(not(unix))]
        {
            let mut perms = fs::metadata(&ro).unwrap().permissions();
            perms.set_readonly(true);
            fs::set_permissions(&ro, perms).unwrap();
        }
        let checkpoint = ro.join("ckpt.anchor.jsonl");
        let err = AuditLog::open_with_anchors(&path, true, Some(&head), Some(&checkpoint), 1)
            .unwrap_err();
        assert!(
            err.contains("unreadable or not writable") || err.contains("audit-checkpoint"),
            "{err}"
        );
        assert!(
            !head.exists(),
            "failed checkpoint create must not leave a new head anchor"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&ro, fs::Permissions::from_mode(0o700));
        }
        #[cfg(not(unix))]
        {
            let mut perms = fs::metadata(&ro).unwrap().permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            {
                perms.set_readonly(false);
            }
            let _ = fs::set_permissions(&ro, perms);
        }
        let _ = fs::remove_dir_all(dir);
    }

    fn set_dir_readonly(path: &Path, readonly: bool) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = if readonly { 0o500 } else { 0o700 };
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        }
        #[cfg(not(unix))]
        {
            let mut perms = fs::metadata(path).unwrap().permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            {
                perms.set_readonly(readonly);
            }
            fs::set_permissions(path, perms).unwrap();
        }
    }

    #[test]
    fn failed_head_write_removes_checkpoint_created_by_this_startup() {
        let dir = tmp("ckpt-rollback-new");
        let path = dir.join("audit.jsonl");
        let head_dir = dir.join("head-ro");
        fs::create_dir_all(&head_dir).unwrap();
        let head = head_dir.join("head.anchor.json");
        let checkpoint = dir.join("ckpt.anchor.jsonl");
        set_dir_readonly(&head_dir, true);

        let err = AuditLog::open_with_anchors(&path, true, Some(&head), Some(&checkpoint), 1)
            .unwrap_err();
        assert!(
            err.contains("unreadable or not writable")
                || err.contains("audit-head-anchor")
                || err.contains("head anchor"),
            "{err}"
        );
        assert!(
            !checkpoint.exists(),
            "failed head write must remove a checkpoint this startup created"
        );
        assert!(!head.exists(), "failed head write must not leave a new head tip");

        set_dir_readonly(&head_dir, false);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn failed_head_write_keeps_preexisting_checkpoint() {
        let dir = tmp("ckpt-rollback-keep");
        let path = dir.join("audit.jsonl");
        let head_dir = dir.join("head-ro");
        fs::create_dir_all(&head_dir).unwrap();
        let head = head_dir.join("head.anchor.json");
        let checkpoint = dir.join("ckpt.anchor.jsonl");
        fs::write(&checkpoint, b"").unwrap();
        let before = fs::read(&checkpoint).unwrap();
        set_dir_readonly(&head_dir, true);

        let err = AuditLog::open_with_anchors(&path, true, Some(&head), Some(&checkpoint), 1)
            .unwrap_err();
        assert!(
            err.contains("unreadable or not writable")
                || err.contains("audit-head-anchor")
                || err.contains("head anchor"),
            "{err}"
        );
        assert!(
            checkpoint.exists(),
            "preexisting checkpoint must not be deleted after a failed head write"
        );
        assert_eq!(fs::read(&checkpoint).unwrap(), before);

        set_dir_readonly(&head_dir, false);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn failed_startup_does_not_create_checkpoint() {
        let dir = tmp("no-ckpt-on-fail");
        let path = dir.join("audit.jsonl");
        let head = dir.join("head.anchor.json");
        let checkpoint = dir.join("ckpt.anchor.jsonl");
        // Corrupt existing head so startup verification fails.
        fs::write(
            &head,
            format!("{}\n", format_audit_anchor(1, AUDIT_CHAIN_GENESIS_HASH)),
        )
        .unwrap();
        // Empty log cannot match seq=1 head.
        let err = AuditLog::open_with_anchors(&path, true, Some(&head), Some(&checkpoint), 1)
            .unwrap_err();
        assert!(
            err.contains("refusing") || err.contains("empty audit log"),
            "{err}"
        );
        assert!(
            !checkpoint.exists(),
            "failed startup must not create checkpoint file"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn concurrent_writers_ordered_checkpoints_and_head() {
        let dir = tmp("anchor-concurrent");
        let path = dir.join("audit.jsonl");
        let head = dir.join("head.anchor.json");
        let checkpoint = dir.join("ckpt.anchor.jsonl");
        // Seed empty anchors via first open.
        let seed =
            AuditLog::open_with_anchors(&path, true, Some(&head), Some(&checkpoint), 1).unwrap();
        drop(seed);

        let a = Arc::new(
            AuditLog::open_with_anchors(&path, true, Some(&head), Some(&checkpoint), 1).unwrap(),
        );
        let b = Arc::new(
            AuditLog::open_with_anchors(&path, true, Some(&head), Some(&checkpoint), 1).unwrap(),
        );
        let mut handles = Vec::new();
        for log in [a, b] {
            for _ in 0..15 {
                let log = Arc::clone(&log);
                handles.push(thread::spawn(move || {
                    log.write(&sample_event(AuditDecision::Allowed))
                }));
            }
        }
        for h in handles {
            h.join().unwrap().expect("write");
        }

        let text = fs::read_to_string(&path).unwrap();
        let entries: Vec<Json> = text
            .lines()
            .filter(|l| !l.is_empty())
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(entries.len(), 30);
        let seqs: Vec<u64> = entries.iter().map(|e| e["seq"].as_u64().unwrap()).collect();
        assert_eq!(seqs, (1..=30).collect::<Vec<_>>());

        let ckpt = parse_checkpoint_anchor_bytes(&fs::read(&checkpoint).unwrap()).unwrap();
        assert_eq!(ckpt.len(), 30);
        let ckpt_seqs: Vec<u64> = ckpt.iter().map(|a| a.seq).collect();
        assert_eq!(ckpt_seqs, (1..=30).collect::<Vec<_>>());
        for (entry, pin) in entries.iter().zip(ckpt.iter()) {
            assert_eq!(entry["seq"].as_u64().unwrap(), pin.seq);
            assert_eq!(entry["entry_hash"].as_str().unwrap(), pin.hash);
        }

        let head_pin =
            parse_head_anchor_bytes(fs::read_to_string(&head).unwrap().trim().as_bytes()).unwrap();
        assert_eq!(head_pin.seq, 30);
        assert_eq!(
            head_pin.hash,
            entries.last().unwrap()["entry_hash"].as_str().unwrap()
        );
        let _ = fs::remove_dir_all(dir);
    }
}
