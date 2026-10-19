//! Bounded process output shared by Cargo and application-service supervisors.

use serde::Serialize;
use std::collections::VecDeque;
use std::io::Read;

pub(super) fn capture_stream(mut reader: impl Read, limit: usize) -> CapturedOutput {
    let mut capture = CaptureBuffer::new(limit);
    let mut chunk = [0u8; 8192];
    let error = loop {
        match reader.read(&mut chunk) {
            Ok(0) => break None,
            Ok(count) => capture.push(&chunk[..count]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => break Some(error.to_string()),
        }
    };
    capture.finish(error)
}

/// Text is a diagnostic rendering of the retained tail, never an implicit claim
/// that a complete or valid UTF-8 protocol message was received.
#[derive(Debug, Default, Serialize)]
pub(super) struct CapturedOutput {
    pub text: String,
    pub total_bytes: u64,
    pub retained_bytes: usize,
    pub truncated: bool,
    pub invalid_utf8: bool,
    pub read_error: Option<String>,
}

/// Compact stream accounting for successful operations and status polling.
#[derive(Debug, Serialize)]
pub(super) struct CaptureMetadata<'a> {
    pub total_bytes: u64,
    pub retained_bytes: usize,
    pub truncated: bool,
    pub invalid_utf8: bool,
    pub read_error: Option<&'a str>,
}

impl CapturedOutput {
    pub(super) fn metadata(&self) -> CaptureMetadata<'_> {
        CaptureMetadata {
            total_bytes: self.total_bytes,
            retained_bytes: self.retained_bytes,
            truncated: self.truncated,
            invalid_utf8: self.invalid_utf8,
            read_error: self.read_error.as_deref(),
        }
    }
}

/// Retain the end of a stream because final assertions and exit explanations
/// usually follow compiler progress. The stream must still be drained in full.
pub(super) struct CaptureBuffer {
    bytes: VecDeque<u8>,
    limit: usize,
    total_bytes: u64,
}

impl CaptureBuffer {
    pub(super) fn new(limit: usize) -> Self {
        Self {
            bytes: VecDeque::new(),
            limit,
            total_bytes: 0,
        }
    }

    pub(super) fn push(&mut self, bytes: &[u8]) {
        self.total_bytes = self.total_bytes.saturating_add(bytes.len() as u64);
        if bytes.len() >= self.limit {
            self.bytes.clear();
            self.bytes.extend(&bytes[bytes.len() - self.limit..]);
        } else {
            let discard = (self.bytes.len() + bytes.len()).saturating_sub(self.limit);
            self.bytes.drain(..discard);
            self.bytes.extend(bytes);
        }
    }

    pub(super) fn finish(self, read_error: Option<String>) -> CapturedOutput {
        let bytes: Vec<_> = self.bytes.into_iter().collect();
        let retained_bytes = bytes.len();
        let invalid_utf8 = std::str::from_utf8(&bytes).is_err();
        CapturedOutput {
            text: String::from_utf8_lossy(&bytes).into_owned(),
            total_bytes: self.total_bytes,
            retained_bytes,
            truncated: self.total_bytes > retained_bytes as u64,
            // A truncated tail can start inside a valid original codepoint.
            // Consumers may decode a protocol envelope only when the capture
            // is complete, valid UTF-8, and has no read error.
            invalid_utf8,
            read_error: read_error.map(|error| bounded_error(&error)),
        }
    }
}

fn bounded_error(error: &str) -> String {
    const LIMIT: usize = 4096;
    if error.len() <= LIMIT {
        return error.into();
    }
    let mut end = LIMIT;
    while !error.is_char_boundary(end) {
        end -= 1;
    }
    format!("{} [error text truncated]", &error[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noisy_process_retains_final_failure_and_accounts_for_discarded_bytes() {
        let mut capture = CaptureBuffer::new(64);
        for _ in 0..10_000 {
            capture.push(b"compiler progress\n");
        }
        capture.push(b"assertion failed: expected 2, got 1\n");
        let output = capture.finish(None);
        assert!(
            output
                .text
                .ends_with("assertion failed: expected 2, got 1\n")
        );
        assert_eq!(output.retained_bytes, 64);
        assert_eq!(output.total_bytes, 180_036);
        assert!(output.truncated);
        assert!(!output.invalid_utf8);
    }

    #[test]
    fn split_utf8_and_malformed_protocol_bytes_remain_distinguishable() {
        let mut capture = CaptureBuffer::new(16);
        capture.push(&[0xe2, 0x82]);
        capture.push(&[0xac]);
        let output = capture.finish(None);
        assert_eq!(output.text, "€");
        assert!(!output.invalid_utf8);
        assert!(!output.truncated);

        let mut capture = CaptureBuffer::new(16);
        capture.push(b"{\"error\":\"\xff\"}");
        let output = capture.finish(None);
        assert!(output.invalid_utf8);
        assert!(!output.truncated);
    }

    #[test]
    fn zero_budget_still_counts_and_reports_read_failure() {
        let mut capture = CaptureBuffer::new(0);
        capture.push(b"not retained");
        let output = capture.finish(Some("pipe failed".into()));
        assert_eq!(output.total_bytes, 12);
        assert_eq!(output.retained_bytes, 0);
        assert!(output.truncated);
        assert_eq!(output.read_error.as_deref(), Some("pipe failed"));
    }
}
