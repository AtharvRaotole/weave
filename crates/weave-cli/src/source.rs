//! Load Weave scripts from a path or stdin with a hard size cap.

use std::io::{self, Read};
use std::path::Path;

use crate::fsutil::{self, BoundedReadError};

/// Hostile or accidental oversized stdin must not OOM the process.
pub const MAX_SCRIPT_BYTES: u64 = 4 * 1024 * 1024;

/// Read `path`, or stdin when `path` is `-`. Rejects inputs larger than
/// [`MAX_SCRIPT_BYTES`]. Path reads use `O_NONBLOCK` + fd `fstat` so FIFOs /
/// devices / directories fail closed without hanging.
pub fn read_script(path: &str) -> Result<String, String> {
    if path == "-" {
        read_bounded_stdin()
    } else {
        let bytes =
            fsutil::read_regular_file_bounded(Path::new(path), MAX_SCRIPT_BYTES).map_err(
                |err| match err {
                    BoundedReadError::Directory => format!("{path}: script path is a directory"),
                    BoundedReadError::NotRegular => {
                        format!("{path}: script path is not a regular file")
                    }
                    BoundedReadError::Unreadable => format!("{path}: script file is unreadable"),
                    BoundedReadError::TooLarge => format!(
                        "{path}: script exceeds {MAX_SCRIPT_BYTES} byte limit"
                    ),
                },
            )?;
        String::from_utf8(bytes).map_err(|err| format!("{path}: {err}"))
    }
}

fn read_bounded_stdin() -> Result<String, String> {
    let mut limited = io::stdin().take(MAX_SCRIPT_BYTES + 1);
    let mut buf = Vec::new();
    limited
        .read_to_end(&mut buf)
        .map_err(|err| format!("stdin: {err}"))?;
    if buf.len() as u64 > MAX_SCRIPT_BYTES {
        return Err(format!(
            "stdin: script exceeds {MAX_SCRIPT_BYTES} byte limit"
        ));
    }
    String::from_utf8(buf).map_err(|err| format!("stdin: {err}"))
}
