//! Room-code validation, zero-dependency RFC 4648 base64 codec, and redacted
//! constant-time relay host tokens.

use crate::CliError;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::fmt;
use uuid::Uuid;

const MIN_RELAY_ROOM_CODE_LEN: usize = 4;
const MAX_RELAY_ROOM_CODE_LEN: usize = 32;

const B64_ENCODE_TABLE: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Validate a relay room code: `4..=32` ASCII `[A-Za-z0-9_-]`, starting and
/// ending with an ASCII alphanumeric character.
pub fn validate_relay_room_code(code: &str) -> Result<(), CliError> {
    let bytes = code.as_bytes();
    if !(MIN_RELAY_ROOM_CODE_LEN..=MAX_RELAY_ROOM_CODE_LEN).contains(&bytes.len()) {
        return Err(CliError::new(
            "invalid_room_code",
            "Relay room code must be 4..=32 ASCII characters",
            json!({
                "minimum": MIN_RELAY_ROOM_CODE_LEN,
                "maximum": MAX_RELAY_ROOM_CODE_LEN,
            }),
        ));
    }
    let valid_chars = bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_');
    let valid_ends =
        bytes[0].is_ascii_alphanumeric() && bytes[bytes.len() - 1].is_ascii_alphanumeric();
    if !valid_chars || !valid_ends {
        return Err(CliError::new(
            "invalid_room_code",
            "Relay room code must use [A-Za-z0-9_-] and start/end with an alphanumeric character",
            json!({}),
        ));
    }
    Ok(())
}

/// Standard RFC 4648 base64 encoder with `=` padding (zero external deps).
pub fn base64_encode(input: &[u8]) -> String {
    if input.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        out.push(B64_ENCODE_TABLE[(b0 >> 2) as usize] as char);
        out.push(B64_ENCODE_TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(B64_ENCODE_TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(B64_ENCODE_TABLE[(b2 & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Strict RFC 4648 base64 decoder rejecting invalid length, characters, padding,
/// or non-zero trailing pad bits.
pub fn base64_decode(input: &str) -> Result<Vec<u8>, CliError> {
    if input.is_empty() {
        return Ok(Vec::new());
    }
    let bytes = input.as_bytes();
    if !bytes.len().is_multiple_of(4) {
        return Err(CliError::new(
            "invalid_base64",
            "Base64 payload length must be a multiple of 4",
            json!({}),
        ));
    }
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
    let last_chunk_start = bytes.len() - 4;
    for (offset, chunk) in bytes.as_chunks::<4>().0.iter().enumerate() {
        let is_last = offset * 4 == last_chunk_start;
        let v0 = b64_val(chunk[0])?;
        let v1 = b64_val(chunk[1])?;
        if chunk[2] == b'=' {
            if !is_last || chunk[3] != b'=' || (v1 & 0x0f) != 0 {
                return Err(CliError::new(
                    "invalid_base64",
                    "Invalid base64 padding",
                    json!({}),
                ));
            }
            out.push((v0 << 2) | (v1 >> 4));
        } else if chunk[3] == b'=' {
            let v2 = b64_val(chunk[2])?;
            if !is_last || (v2 & 0x03) != 0 {
                return Err(CliError::new(
                    "invalid_base64",
                    "Invalid base64 padding",
                    json!({}),
                ));
            }
            out.push((v0 << 2) | (v1 >> 4));
            out.push((v1 << 4) | (v2 >> 2));
        } else {
            let v2 = b64_val(chunk[2])?;
            let v3 = b64_val(chunk[3])?;
            out.push((v0 << 2) | (v1 >> 4));
            out.push((v1 << 4) | (v2 >> 2));
            out.push((v2 << 6) | v3);
        }
    }
    Ok(out)
}

fn b64_val(byte: u8) -> Result<u8, CliError> {
    match byte {
        b'A'..=b'Z' => Ok(byte - b'A'),
        b'a'..=b'z' => Ok(byte - b'a' + 26),
        b'0'..=b'9' => Ok(byte - b'0' + 52),
        b'+' => Ok(62),
        b'/' => Ok(63),
        _ => Err(CliError::new(
            "invalid_base64",
            "Base64 payload contains invalid character",
            json!({}),
        )),
    }
}

#[derive(Clone)]
pub(super) struct RelayHostToken(String);

impl RelayHostToken {
    pub(super) fn from_raw(raw: String) -> Self {
        Self(raw)
    }

    pub(super) fn generate() -> Self {
        Self(format!(
            "{}{}",
            Uuid::new_v4().simple(),
            Uuid::new_v4().simple()
        ))
    }

    pub(super) fn as_str(&self) -> &str {
        &self.0
    }

    pub(super) fn constant_time_eq(&self, candidate: &str) -> bool {
        let expected = self.0.as_bytes();
        let actual = candidate.as_bytes();
        let expected_hash = Sha256::digest(expected);
        let actual_hash = Sha256::digest(actual);
        let hash_diff = expected_hash
            .iter()
            .zip(actual_hash.iter())
            .fold(0u8, |acc, (a, b)| acc | (a ^ b));
        if expected.len() != actual.len() {
            return false;
        }
        let byte_diff = expected
            .iter()
            .zip(actual.iter())
            .fold(0u8, |acc, (a, b)| acc | (a ^ b));
        hash_diff == 0 && byte_diff == 0
    }
}

impl fmt::Debug for RelayHostToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RelayHostToken([REDACTED])")
    }
}

impl fmt::Display for RelayHostToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RelayHostToken([REDACTED])")
    }
}
