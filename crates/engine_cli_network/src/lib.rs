#![forbid(unsafe_code)]
//! Multiplayer loopback/native/UDP/WebSocket hosting, HTTPS reverse-proxy verification,
//! secret-hygienic ticket loading, and cloud progress sync extracted from `engine_cli`.

pub use engine_cli_core::{CliError, MAX_DOCUMENT_BYTES, serialization_error};

pub mod store {
    pub use engine_cli_core::{MAX_DOCUMENT_BYTES, atomic_write, read_bounded};
}

pub mod cloud_progress;
pub mod collab;
pub mod network;
pub mod network_native;
pub mod network_proxy;

use serde_json::json;
use std::io::Read;
use tiny_http::Request;

pub fn read_body(request: &mut Request, maximum: u64) -> Result<Vec<u8>, CliError> {
    let length = request.body_length().ok_or_else(|| {
        CliError::new(
            "length_required",
            "Request bodies require Content-Length",
            json!({}),
        )
    })?;
    if length as u64 > maximum {
        return Err(CliError::new(
            "size_limit",
            "Request body exceeds its limit",
            json!({"maximum": maximum}),
        ));
    }
    let mut bytes = Vec::with_capacity(length.min(maximum as usize));
    request
        .as_reader()
        .take(maximum + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| CliError::new("request_body", e.to_string(), json!({})))?;
    if bytes.len() != length || bytes.len() as u64 > maximum {
        return Err(CliError::new(
            "request_body",
            "Request body length is incomplete or exceeds its bound",
            json!({}),
        ));
    }
    Ok(bytes)
}

pub fn read_json_bounded<T: serde::de::DeserializeOwned>(
    request: &mut Request,
    maximum: u64,
) -> Result<T, CliError> {
    let content_type = request
        .headers()
        .iter()
        .find(|h| h.field.equiv("Content-Type"))
        .map(|h| h.value.as_str())
        .unwrap_or("");
    if content_type.split(';').next() != Some("application/json") {
        return Err(CliError::new(
            "invalid_content_type",
            "JSON requests require application/json",
            json!({}),
        ));
    }
    let bytes = read_body(request, maximum)?;
    let source = std::str::from_utf8(&bytes)
        .map_err(|e| CliError::new("invalid_request", e.to_string(), json!({})))?;
    let value = engine_model::parse_unique_json(source, maximum as usize)
        .map_err(|e| CliError::new("invalid_request", e, json!({})))?;
    serde_json::from_value(value)
        .map_err(|e| CliError::new("invalid_request", e.to_string(), json!({})))
}
