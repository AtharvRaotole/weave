//! Policy load / audit-log / receipt-ledger I/O hardening: FIFO fail-closed,
//! BOM / UTF-8 / unknown-field / duplicate zero-echo, and 0600 permission
//! tightening. Scoped to `weave-mcp` binary + library surfaces.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use weave_mcp::{load_server_policy, AuditLog, ReceiptLedger};

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "weave-mcp-io-{label}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn mcp_bin(args: &[&str], envs: &[(&str, &str)]) -> (i32, String, String, Duration) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_weave-mcp"));
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in envs {
        cmd.env(k, v);
    }
    if !envs.iter().any(|(k, _)| *k == "WEAVE_APPROVAL_SECRET") {
        cmd.env_remove("WEAVE_APPROVAL_SECRET");
    }
    let started = Instant::now();
    let output = cmd.output().expect("run weave-mcp");
    (
        output.status.code().unwrap_or(1),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
        started.elapsed(),
    )
}

#[cfg(unix)]
fn mkfifo(path: &Path) {
    use std::ffi::CString;
    let c_path = CString::new(path.to_str().unwrap()).unwrap();
    unsafe extern "C" {
        fn mkfifo(path: *const i8, mode: u32) -> i32;
    }
    let rc = unsafe { mkfifo(c_path.as_ptr(), 0o644) };
    assert_eq!(rc, 0, "mkfifo failed for {}", path.display());
}

#[cfg(unix)]
#[test]
fn policy_audit_ledger_reject_fifo_under_100ms() {
    let dir = temp_dir("fifo");
    let fifo_policy = dir.join("policy.fifo");
    let fifo_audit = dir.join("audit.fifo");
    let fifo_ledger = dir.join("ledger.fifo");
    mkfifo(&fifo_policy);
    mkfifo(&fifo_audit);
    mkfifo(&fifo_ledger);

    let (code, _, stderr, elapsed) =
        mcp_bin(&["--policy", fifo_policy.to_str().unwrap()], &[]);
    assert_ne!(code, 0, "{stderr}");
    assert!(
        elapsed < Duration::from_millis(100),
        "policy FIFO hung: {elapsed:?}"
    );
    assert!(
        stderr.contains("not a regular file") || stderr.contains("unreadable"),
        "{stderr}"
    );

    let (code, _, stderr, elapsed) =
        mcp_bin(&["--audit-log", fifo_audit.to_str().unwrap()], &[]);
    assert_ne!(code, 0, "{stderr}");
    assert!(
        elapsed < Duration::from_millis(100),
        "audit-log FIFO hung: {elapsed:?}"
    );
    assert!(
        stderr.contains("not a regular file") || stderr.contains("unreadable"),
        "{stderr}"
    );

    let (code, _, stderr, elapsed) = mcp_bin(
        &[
            "--approval-secret-env",
            "WEAVE_APPROVAL_SECRET",
            "--receipt-ledger",
            fifo_ledger.to_str().unwrap(),
        ],
        &[("WEAVE_APPROVAL_SECRET", "test-secret-for-fifo")],
    );
    assert_ne!(code, 0, "{stderr}");
    assert!(
        elapsed < Duration::from_millis(100),
        "receipt-ledger FIFO hung: {elapsed:?}"
    );
    assert!(
        stderr.contains("not a regular file") || stderr.contains("unreadable"),
        "{stderr}"
    );

    let _ = fs::remove_file(&fifo_policy);
    let _ = fs::remove_file(&fifo_audit);
    let _ = fs::remove_file(&fifo_ledger);
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn policy_rejects_dev_null_dev_zero_and_directory() {
    let dir = temp_dir("devices");
    let (code, _, stderr, elapsed) = mcp_bin(&["--policy", "/dev/null"], &[]);
    assert_ne!(code, 0, "{stderr}");
    assert!(elapsed < Duration::from_millis(100), "{elapsed:?}");
    assert!(
        stderr.contains("not a regular file") || stderr.contains("unreadable"),
        "{stderr}"
    );

    let (code, _, stderr, elapsed) = mcp_bin(&["--policy", "/dev/zero"], &[]);
    assert_ne!(code, 0, "{stderr}");
    assert!(elapsed < Duration::from_millis(100), "{elapsed:?}");
    assert!(
        stderr.contains("not a regular file")
            || stderr.contains("unreadable")
            || stderr.contains("1 MiB"),
        "{stderr}"
    );

    let (code, _, stderr, _) = mcp_bin(&["--policy", dir.to_str().unwrap()], &[]);
    assert_ne!(code, 0, "{stderr}");
    assert!(stderr.contains("directory"), "{stderr}");

    let (code, _, stderr, _) =
        mcp_bin(&["--audit-log", "/dev/null"], &[]);
    assert_ne!(code, 0, "{stderr}");
    assert!(
        stderr.contains("not a regular file") || stderr.contains("unreadable"),
        "{stderr}"
    );

    let (code, _, stderr, _) = mcp_bin(
        &[
            "--approval-secret-env",
            "WEAVE_APPROVAL_SECRET",
            "--receipt-ledger",
            "/dev/null",
        ],
        &[("WEAVE_APPROVAL_SECRET", "test-secret-for-devnull")],
    );
    assert_ne!(code, 0, "{stderr}");
    assert!(
        stderr.contains("not a regular file") || stderr.contains("unreadable"),
        "{stderr}"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn policy_rejects_bom_oversized_invalid_utf8_and_duplicates() {
    let dir = temp_dir("policy-validate");
    const CANARY: &str = "SUPER_SECRET_CANARY_MCP_999";

    let bom = dir.join("bom.json");
    let mut bytes = vec![0xEF, 0xBB, 0xBF];
    bytes.extend_from_slice(br#"{"forbid_writes":true}"#);
    fs::write(&bom, &bytes).unwrap();
    let (code, _, stderr, _) = mcp_bin(&["--policy", bom.to_str().unwrap()], &[]);
    assert_ne!(code, 0, "{stderr}");
    assert!(stderr.contains("BOM"), "{stderr}");

    let invalid_utf8 = dir.join("bad-utf8.json");
    fs::write(&invalid_utf8, [0x80, 0x81, 0x82]).unwrap();
    let (code, _, stderr, _) = mcp_bin(&["--policy", invalid_utf8.to_str().unwrap()], &[]);
    assert_ne!(code, 0, "{stderr}");
    assert!(stderr.contains("UTF-8"), "{stderr}");

    let unknown = dir.join("unknown.json");
    fs::write(
        &unknown,
        format!(r#"{{ "{CANARY}": true }}"#).as_bytes(),
    )
    .unwrap();
    let (code, _, stderr, _) = mcp_bin(&["--policy", unknown.to_str().unwrap()], &[]);
    assert_ne!(code, 0, "{stderr}");
    assert!(stderr.contains("unknown field"), "{stderr}");
    assert!(!stderr.contains(CANARY), "zero-echo violated: {stderr}");

    let empty_tool = dir.join("empty-tool.json");
    fs::write(&empty_tool, br#"{ "deny_tools": ["  "] }"#).unwrap();
    let (code, _, stderr, _) = mcp_bin(&["--policy", empty_tool.to_str().unwrap()], &[]);
    assert_ne!(code, 0, "{stderr}");
    assert!(stderr.contains("empty tool"), "{stderr}");

    let dup_tool = dir.join("dup-tool.json");
    fs::write(
        &dup_tool,
        format!(r#"{{ "deny_tools": ["{CANARY}", "{CANARY}"] }}"#).as_bytes(),
    )
    .unwrap();
    let (code, _, stderr, _) = mcp_bin(&["--policy", dup_tool.to_str().unwrap()], &[]);
    assert_ne!(code, 0, "{stderr}");
    assert!(stderr.contains("duplicate tool"), "{stderr}");
    assert!(!stderr.contains(CANARY), "zero-echo violated: {stderr}");

    let dup_effect = dir.join("dup-effect.json");
    fs::write(
        &dup_effect,
        br#"{ "deny_effects": ["irreversible", "irreversible"] }"#,
    )
    .unwrap();
    let (code, _, stderr, _) = mcp_bin(&["--policy", dup_effect.to_str().unwrap()], &[]);
    assert_ne!(code, 0, "{stderr}");
    assert!(stderr.contains("duplicate effect"), "{stderr}");

    let oversized = dir.join("huge.json");
    let mut huge = Vec::with_capacity(1024 * 1024 + 64);
    huge.extend_from_slice(br#"{"forbid_writes":true,"pad":""#);
    while huge.len() < 1024 * 1024 + 8 {
        huge.push(b'x');
    }
    huge.extend_from_slice(br#""}"#);
    fs::write(&oversized, &huge).unwrap();
    let (code, _, stderr, _) = mcp_bin(&["--policy", oversized.to_str().unwrap()], &[]);
    assert_ne!(code, 0, "{stderr}");
    assert!(stderr.contains("1 MiB"), "{stderr}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn policy_error_escapes_control_and_ansi_on_stderr() {
    let dir = temp_dir("escape");
    // Hostile filename with CSI + canary; policy content also plants a canary.
    const CANARY: &str = "CSI_CANARY_SECRET_42";
    let nasty_name = format!("pol\x1b[31m{CANARY}\x07.json");
    let path = dir.join(&nasty_name);
    fs::write(
        &path,
        format!(r#"{{ "{CANARY}": true }}"#).as_bytes(),
    )
    .unwrap();
    let (code, _, stderr, _) = mcp_bin(&["--policy", path.to_str().unwrap()], &[]);
    assert_ne!(code, 0, "{stderr}");
    assert!(stderr.contains("unknown field"), "{stderr}");
    assert!(!stderr.contains(CANARY), "canary echoed: {stderr}");
    // Raw ESC / BEL must not appear unescaped on stderr.
    assert!(!stderr.as_bytes().contains(&0x1b), "raw ESC on stderr: {stderr:?}");
    assert!(!stderr.as_bytes().contains(&0x07), "raw BEL on stderr: {stderr:?}");

    // Library path: same zero-echo contract.
    let err = load_server_policy(&path).unwrap_err();
    assert!(err.contains("unknown field"), "{err}");
    assert!(!err.contains(CANARY), "{err}");

    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn audit_and_ledger_tighten_existing_0644_to_0600() {
    use std::os::unix::fs::PermissionsExt;

    let dir = temp_dir("mode0600");
    let audit_path = dir.join("audit.jsonl");
    let ledger_path = dir.join("ledger.jsonl");
    fs::write(&audit_path, b"").unwrap();
    fs::write(&ledger_path, b"").unwrap();
    for path in [&audit_path, &ledger_path] {
        let mut perms = fs::metadata(path).unwrap().permissions();
        perms.set_mode(0o644);
        fs::set_permissions(path, perms).unwrap();
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o644
        );
    }

    let _log = AuditLog::open(&audit_path).unwrap();
    assert_eq!(
        fs::metadata(&audit_path).unwrap().permissions().mode() & 0o777,
        0o600,
        "audit-log must fchmod existing 0644 → 0600"
    );

    let _ledger = ReceiptLedger::open(&ledger_path).unwrap();
    assert_eq!(
        fs::metadata(&ledger_path).unwrap().permissions().mode() & 0o777,
        0o600,
        "receipt-ledger must fchmod existing 0644 → 0600"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn new_audit_and_ledger_files_are_0600() {
    use std::os::unix::fs::PermissionsExt;

    let dir = temp_dir("new0600");
    let audit_path = dir.join("audit-new.jsonl");
    let ledger_path = dir.join("ledger-new.jsonl");

    let _log = AuditLog::open(&audit_path).unwrap();
    assert_eq!(
        fs::metadata(&audit_path).unwrap().permissions().mode() & 0o777,
        0o600
    );

    let _ledger = ReceiptLedger::open(&ledger_path).unwrap();
    assert_eq!(
        fs::metadata(&ledger_path).unwrap().permissions().mode() & 0o777,
        0o600
    );

    let _ = fs::remove_dir_all(&dir);
}
