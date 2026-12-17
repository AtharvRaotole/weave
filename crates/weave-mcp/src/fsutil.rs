//! Fail-closed regular-file opens for adversarial paths (FIFO / device / dir).
//!
//! Opening a FIFO with a blocking `open(2)` hangs until a peer appears. A
//! TOCTOU swap between `metadata` and `File::open` can therefore hang the
//! process forever. On Unix we open with `O_NONBLOCK`, then `fstat` the
//! resulting fd and require a regular file — never trusting the path's
//! pre-open metadata alone.
//!
//! Matches the battle-tested pattern in `crates/weave-cli/src/fsutil.rs`, plus
//! [`open_regular_file_private`] for create/append audit-log / receipt-ledger
//! paths that must also enforce owner-only (`0600`) permissions.

use std::fs::{File, OpenOptions};
use std::io::Read;
use std::path::Path;

/// Default size cap for JSON config / policy files (`--policy`, `--config`).
pub const MAX_CONFIG_BYTES: u64 = 1024 * 1024;

/// Why [`open_regular_file`] / [`open_regular_file_private`] rejected a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegularFileError {
    Unreadable,
    Directory,
    NotRegular,
}

/// Why [`read_regular_file_bounded`] rejected a path or its contents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoundedReadError {
    Unreadable,
    Directory,
    NotRegular,
    /// File exceeded `max_bytes` (exclusive of any trailing unread content).
    TooLarge,
}

impl From<RegularFileError> for BoundedReadError {
    fn from(err: RegularFileError) -> Self {
        match err {
            RegularFileError::Unreadable => BoundedReadError::Unreadable,
            RegularFileError::Directory => BoundedReadError::Directory,
            RegularFileError::NotRegular => BoundedReadError::NotRegular,
        }
    }
}

/// Open `path` for reading and verify the opened file descriptor is a regular
/// file (not a FIFO, socket, device, or directory).
///
/// On Unix, uses `O_NONBLOCK` so a FIFO/`AF_UNIX` socket cannot block in
/// `open(2)`. On non-Unix platforms, uses `File::open` then `metadata()`.
pub fn open_regular_file(path: &Path) -> Result<File, RegularFileError> {
    #[cfg(unix)]
    {
        open_regular_file_unix(path)
    }
    #[cfg(not(unix))]
    {
        open_regular_file_fallback(path)
    }
}

#[cfg(unix)]
fn open_regular_file_unix(path: &Path) -> Result<File, RegularFileError> {
    use std::os::unix::fs::OpenOptionsExt;

    let file = OpenOptions::new()
        .read(true)
        .custom_flags(o_nonblock())
        .open(path)
        .map_err(|_| RegularFileError::Unreadable)?;
    verify_regular_fd(&file)?;
    // O_NONBLOCK has no effect on regular files on Linux/macOS; leave it set
    // so read/write/`flock` behave identically to a blocking open.
    Ok(file)
}

#[cfg(not(unix))]
fn open_regular_file_fallback(path: &Path) -> Result<File, RegularFileError> {
    let file = File::open(path).map_err(|_| RegularFileError::Unreadable)?;
    verify_regular_fd(&file)?;
    Ok(file)
}

/// Open `path` as a regular file (`O_NONBLOCK` + fd `fstat` on Unix) and read
/// at most `max_bytes` into memory. Fail closed on directories, FIFOs, devices,
/// unreadable paths, and files larger than `max_bytes` (detects overflow by
/// attempting to read one extra byte). Never hangs on a named pipe.
pub fn read_regular_file_bounded(
    path: &Path,
    max_bytes: u64,
) -> Result<Vec<u8>, BoundedReadError> {
    let file = open_regular_file(path)?;
    let mut limited = file.take(max_bytes.saturating_add(1));
    let mut bytes = Vec::new();
    limited
        .read_to_end(&mut bytes)
        .map_err(|_| BoundedReadError::Unreadable)?;
    if bytes.len() as u64 > max_bytes {
        return Err(BoundedReadError::TooLarge);
    }
    Ok(bytes)
}

/// Open `path` for create/append (or caller-supplied options) as a **private**
/// regular file.
///
/// On Unix:
/// - Adds `O_NONBLOCK` so an existing FIFO / socket cannot hang `open(2)`.
/// - Sets create-mode `0600` (only applies when the file is newly created).
/// - `fstat`s the opened fd and rejects directories / non-regular files.
/// - `fchmod`s the opened fd to `0600` so overwriting an existing `0644` /
///   world-readable file still ends owner-only.
///
/// `O_NONBLOCK` is left set afterward: it has no effect on regular files on
/// Linux/macOS, and `File::lock` / append writes keep working identically.
///
/// Callers supply the base [`OpenOptions`] (typically
/// `read(true).create(true).append(true)` for `--audit-log` /
/// `--receipt-ledger`).
pub fn open_regular_file_private(
    path: &Path,
    options: OpenOptions,
) -> Result<File, RegularFileError> {
    #[cfg(unix)]
    {
        open_regular_file_private_unix(path, options)
    }
    #[cfg(not(unix))]
    {
        open_regular_file_private_fallback(path, options)
    }
}

#[cfg(unix)]
fn open_regular_file_private_unix(
    path: &Path,
    mut options: OpenOptions,
) -> Result<File, RegularFileError> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    // Directories fail `open` with EISDIR under write/create flags before we
    // can fstat; `is_dir()` is metadata-only and never hangs on a FIFO.
    if path.is_dir() {
        return Err(RegularFileError::Directory);
    }

    let file = options
        .mode(0o600)
        .custom_flags(o_nonblock())
        .open(path)
        .map_err(|_| RegularFileError::Unreadable)?;
    verify_regular_fd(&file)?;
    // `.mode(0o600)` only applies when creating; fchmod the opened fd so
    // pre-existing world-readable files are tightened before any writes.
    file.set_permissions(PermissionsExt::from_mode(0o600))
        .map_err(|_| RegularFileError::Unreadable)?;
    Ok(file)
}

#[cfg(not(unix))]
fn open_regular_file_private_fallback(
    path: &Path,
    options: OpenOptions,
) -> Result<File, RegularFileError> {
    if path.is_dir() {
        return Err(RegularFileError::Directory);
    }
    let file = options
        .open(path)
        .map_err(|_| RegularFileError::Unreadable)?;
    verify_regular_fd(&file)?;
    Ok(file)
}

fn verify_regular_fd(file: &File) -> Result<(), RegularFileError> {
    let meta = file
        .metadata()
        .map_err(|_| RegularFileError::Unreadable)?;
    if meta.is_dir() {
        return Err(RegularFileError::Directory);
    }
    if !meta.is_file() {
        return Err(RegularFileError::NotRegular);
    }
    Ok(())
}

/// `O_NONBLOCK` without depending on the `libc` crate.
///
/// `alpha` / `hppa` are historical Linux ABIs; rustc's current target list
/// omits them, so the lint is allowed so the correct constants stay wired.
#[cfg(unix)]
#[allow(unexpected_cfgs)]
const fn o_nonblock() -> i32 {
    // BSD / macOS / iOS family.
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly",
    ))]
    {
        0x0004
    }
    // Linux / Android / Fuchsia: asm-generic value on common arches;
    // arch-specific overrides for ABIs that diverge.
    #[cfg(any(target_os = "linux", target_os = "android", target_os = "fuchsia"))]
    {
        #[cfg(any(
            target_arch = "mips",
            target_arch = "mips32r6",
            target_arch = "mips64",
            target_arch = "mips64r6",
        ))]
        {
            0x80
        }
        #[cfg(any(target_arch = "sparc", target_arch = "sparc64"))]
        {
            0x4000
        }
        #[cfg(target_arch = "alpha")]
        {
            0x4
        }
        #[cfg(target_arch = "hppa")]
        {
            0x20000
        }
        #[cfg(not(any(
            target_arch = "mips",
            target_arch = "mips32r6",
            target_arch = "mips64",
            target_arch = "mips64r6",
            target_arch = "sparc",
            target_arch = "sparc64",
            target_arch = "alpha",
            target_arch = "hppa",
        )))]
        {
            0x0800 // 0o4000 — x86_64 / aarch64 / asm-generic
        }
    }
    // illumos / Solaris use 0x80 (same numeric value as Linux mips).
    #[cfg(any(target_os = "illumos", target_os = "solaris"))]
    {
        0x80
    }
    // Other Unix: BSD-family value as a safe default.
    #[cfg(not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly",
        target_os = "linux",
        target_os = "android",
        target_os = "fuchsia",
        target_os = "illumos",
        target_os = "solaris",
    )))]
    {
        0x0004
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Write;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    fn temp_path(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "weave-mcp-fsutil-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir.join(name)
    }

    #[test]
    fn opens_regular_file() {
        let path = temp_path("ok.txt");
        fs::write(&path, b"hello").unwrap();
        let mut file = open_regular_file(&path).unwrap();
        let mut buf = String::new();
        std::io::Read::read_to_string(&mut file, &mut buf).unwrap();
        assert_eq!(buf, "hello");
    }

    #[test]
    fn read_bounded_ok_and_too_large() {
        let path = temp_path("bounded.txt");
        fs::write(&path, b"abcdef").unwrap();
        assert_eq!(read_regular_file_bounded(&path, 6).unwrap(), b"abcdef");
        assert_eq!(
            read_regular_file_bounded(&path, 5).unwrap_err(),
            BoundedReadError::TooLarge
        );
    }

    #[test]
    fn rejects_directory() {
        let path = temp_path("dir-marker");
        let parent = path.parent().unwrap().to_path_buf();
        assert_eq!(
            open_regular_file(&parent).unwrap_err(),
            RegularFileError::Directory
        );
    }

    #[cfg(unix)]
    #[test]
    fn private_open_tightens_mode_on_existing_0644() {
        use std::os::unix::fs::PermissionsExt;

        let path = temp_path("audit.jsonl");
        fs::write(&path, b"").unwrap();
        let mut perms = fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o644);
        fs::set_permissions(&path, perms).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o644
        );

        let mut options = OpenOptions::new();
        options.read(true).create(true).append(true);
        let file = open_regular_file_private(&path, options).unwrap();
        drop(file);
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600,
            "existing 0644 must be fchmod'd to 0600"
        );
        let _ = fs::remove_file(&path);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_fifo_without_hanging() {
        let path = temp_path("pipe.fifo");
        mkfifo(&path);
        let started = Instant::now();
        let err = open_regular_file(&path).unwrap_err();
        assert!(
            started.elapsed() < Duration::from_millis(100),
            "FIFO open hung: {:?}",
            started.elapsed()
        );
        assert!(
            matches!(
                err,
                RegularFileError::NotRegular | RegularFileError::Unreadable
            ),
            "{err:?}"
        );

        let started = Instant::now();
        let mut options = OpenOptions::new();
        options.read(true).create(true).append(true);
        let err = open_regular_file_private(&path, options).unwrap_err();
        assert!(
            started.elapsed() < Duration::from_millis(100),
            "FIFO private open hung: {:?}",
            started.elapsed()
        );
        assert!(
            matches!(
                err,
                RegularFileError::NotRegular | RegularFileError::Unreadable
            ),
            "{err:?}"
        );
        let _ = fs::remove_file(&path);
    }

    #[cfg(unix)]
    #[test]
    fn rapid_regular_fifo_swap_never_hangs() {
        let path = temp_path("swap.target");
        let stop = Arc::new(AtomicBool::new(false));
        let path_swap = path.clone();
        let stop_swap = Arc::clone(&stop);
        let swapper = std::thread::spawn(move || {
            let mut make_fifo = false;
            while !stop_swap.load(Ordering::SeqCst) {
                let _ = fs::remove_file(&path_swap);
                if make_fifo {
                    mkfifo(&path_swap);
                } else {
                    let mut f = fs::File::create(&path_swap).unwrap();
                    let _ = f.write_all(b"x");
                }
                make_fifo = !make_fifo;
                std::thread::yield_now();
            }
        });

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut attempts = 0usize;
        while Instant::now() < deadline {
            let started = Instant::now();
            let _ = open_regular_file(&path);
            assert!(
                started.elapsed() < Duration::from_secs(1),
                "open hung under swap after {attempts} attempts"
            );
            attempts += 1;
        }
        stop.store(true, Ordering::SeqCst);
        swapper.join().unwrap();
        let _ = fs::remove_file(&path);
        assert!(attempts > 10, "expected many open attempts, got {attempts}");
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
}
