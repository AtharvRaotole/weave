//! Load Weave scripts from a path or stdin with a hard size cap.

use std::fs;
use std::io::{self, Read};

/// Hostile or accidental oversized stdin must not OOM the process.
pub const MAX_SCRIPT_BYTES: u64 = 4 * 1024 * 1024;

/// Read `path`, or stdin when `path` is `-`. Rejects inputs larger than
/// [`MAX_SCRIPT_BYTES`].
pub fn read_script(path: &str) -> Result<String, String> {
    if path == "-" {
        read_bounded_stdin()
    } else {
        let meta = fs::metadata(path).map_err(|err| format!("{path}: {err}"))?;
        if meta.len() > MAX_SCRIPT_BYTES {
            return Err(format!(
                "{path}: script exceeds {MAX_SCRIPT_BYTES} byte limit ({} bytes)",
                meta.len()
            ));
        }
        fs::read_to_string(path).map_err(|err| format!("{path}: {err}"))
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
