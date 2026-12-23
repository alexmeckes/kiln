//! Minimal parent-watched stdio framing for slim `engine-feedback-worker` builds.
use crate::CliError;
use serde_json::json;

pub mod types {
    pub const MAX_SESSION_BYTES: u64 = 128 * 1024 * 1024;
}

pub fn error(code: &str, message: impl Into<String>) -> CliError {
    CliError::new(code, message, json!({}))
}

pub mod worker {
    use super::types::MAX_SESSION_BYTES;
    use crate::CliError;
    use std::io::Read;

    /// Read one framed request and arm process-lifetime supervision before callbacks.
    pub(crate) fn read_parent_watched_input() -> Result<Vec<u8>, CliError> {
        let mut input = std::io::stdin();
        let bytes = read_parent_watched_frame(&mut input)?;
        std::thread::Builder::new()
            .name("debug-parent-watch".into())
            .spawn(move || {
                let _ = input.read_exact(&mut [0u8; 1]);
                std::process::exit(74);
            })
            .map_err(|cause| super::error("debug_input", cause.to_string()))?;
        Ok(bytes)
    }

    pub(crate) fn read_parent_watched_frame(input: &mut impl Read) -> Result<Vec<u8>, CliError> {
        let mut header = [0u8; 8];
        input
            .read_exact(&mut header)
            .map_err(|cause| super::error("debug_input", cause.to_string()))?;
        let length = u64::from_le_bytes(header);
        if length > MAX_SESSION_BYTES {
            return Err(super::error("debug_limit", "Worker input exceeds 128 MiB"));
        }
        let mut bytes = Vec::new();
        input
            .take(length)
            .read_to_end(&mut bytes)
            .map_err(|cause| super::error("debug_input", cause.to_string()))?;
        if bytes.len() as u64 != length {
            return Err(super::error(
                "debug_input",
                "Worker request frame was truncated",
            ));
        }
        Ok(bytes)
    }
}
