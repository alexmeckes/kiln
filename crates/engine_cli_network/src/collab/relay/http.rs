//! HTTP request parsing and JSON/forwarded response builders for `CollabRelayServer`.

use crate::CliError;
use serde_json::{Value, json};
use std::io::Read;
use tiny_http::{Header, Request, Response, StatusCode};

pub(super) struct DecodedRelayResponse {
    pub(super) status: u16,
    pub(super) content_type: String,
    pub(super) body: Vec<u8>,
}

pub(super) fn build_forwarded_response(
    resp: DecodedRelayResponse,
) -> Response<std::io::Cursor<Vec<u8>>> {
    let mut response = Response::from_data(resp.body)
        .with_status_code(StatusCode(resp.status))
        .with_header(relay_header("Cache-Control", "no-store"))
        .with_header(relay_header("X-Content-Type-Options", "nosniff"));
    if let Ok(ct) = Header::from_bytes(b"Content-Type", resp.content_type.as_bytes()) {
        response = response.with_header(ct);
    }
    response
}

pub(super) fn single_header<'a>(request: &'a Request, name: &'static str) -> Option<&'a str> {
    let mut matching = request.headers().iter().filter(|h| h.field.equiv(name));
    let first = matching.next().map(|h| h.value.as_str());
    if matching.next().is_some() {
        return None;
    }
    first
}

pub(super) fn optional_unique_header<'a>(
    request: &'a Request,
    name: &'static str,
) -> Result<Option<&'a str>, CliError> {
    let mut matching = request.headers().iter().filter(|h| h.field.equiv(name));
    let first = matching.next().map(|h| h.value.as_str());
    if matching.next().is_some() {
        return Err(CliError::new(
            "invalid_header",
            format!("Duplicate `{name}` header is not allowed"),
            json!({}),
        ));
    }
    Ok(first)
}

pub(super) fn parse_wait_ms(raw_query: &str) -> Result<u64, CliError> {
    if raw_query.is_empty() {
        return Ok(0);
    }
    for pair in raw_query.split('&') {
        if let Some((key, value)) = pair.split_once('=')
            && key == "wait_ms"
        {
            return value.parse::<u64>().map_err(|_| {
                CliError::new(
                    "invalid_request",
                    "Query parameter `wait_ms` must be an unsigned integer",
                    json!({ "wait_ms": value }),
                )
            });
        }
    }
    Ok(0)
}

pub(super) fn read_request_body_bounded(
    request: &mut Request,
    maximum: u64,
) -> Result<Vec<u8>, CliError> {
    if let Some(length) = request.body_length() {
        if length as u64 > maximum {
            return Err(CliError::new(
                "size_limit",
                "Request body exceeds relay byte limit",
                json!({ "maximum": maximum }),
            ));
        }
        let mut bytes = Vec::with_capacity(length.min(maximum as usize));
        request
            .as_reader()
            .take(maximum.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|error| CliError::new("request_body", error.to_string(), json!({})))?;
        if bytes.len() != length || bytes.len() as u64 > maximum {
            return Err(CliError::new(
                "request_body",
                "Request body length is incomplete or exceeds its bound",
                json!({}),
            ));
        }
        return Ok(bytes);
    }

    let mut bytes = Vec::new();
    request
        .as_reader()
        .take(maximum.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| CliError::new("request_body", error.to_string(), json!({})))?;
    if bytes.len() as u64 > maximum {
        return Err(CliError::new(
            "size_limit",
            "Request body exceeds relay byte limit",
            json!({ "maximum": maximum }),
        ));
    }
    Ok(bytes)
}

pub(super) fn relay_ok_response(result: &Value) -> Response<std::io::Cursor<Vec<u8>>> {
    relay_raw_json_response(200, &json!({ "ok": true, "result": result }))
}

pub(super) fn relay_error_response(
    status: u16,
    code: &str,
    message: &str,
) -> Response<std::io::Cursor<Vec<u8>>> {
    relay_raw_json_response(
        status,
        &json!({
            "ok": false,
            "error": {
                "code": code,
                "message": message,
                "details": {},
            }
        }),
    )
}

pub(super) fn relay_cli_error_response(error: &CliError) -> Response<std::io::Cursor<Vec<u8>>> {
    let status = match error.code.as_str() {
        "unauthorized" => 401,
        "not_found" | "room_not_found" | "request_not_found" => 404,
        "method_not_allowed" => 405,
        "room_already_registered" => 409,
        "size_limit" => 413,
        "relay_queue_full" => 429,
        "relay_shutting_down" | "relay_capacity_exceeded" | "relay_room_unavailable" => 503,
        "relay_host_timeout" => 504,
        _ => 400,
    };
    relay_raw_json_response(
        status,
        &json!({
            "ok": false,
            "error": {
                "code": error.code,
                "message": error.message,
                "details": error.details,
            }
        }),
    )
}

pub(super) fn relay_raw_json_response(
    status: u16,
    body: &Value,
) -> Response<std::io::Cursor<Vec<u8>>> {
    let bytes = serde_json::to_vec(body).expect("relay JSON encodes");
    Response::from_data(bytes)
        .with_status_code(StatusCode(status))
        .with_header(relay_header("Content-Type", "application/json"))
        .with_header(relay_header("Cache-Control", "no-store"))
        .with_header(relay_header("X-Content-Type-Options", "nosniff"))
}

fn relay_header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("valid static relay header")
}
