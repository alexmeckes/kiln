use crate::CliError;
use crate::store::MAX_DOCUMENT_BYTES;
use serde_json::{Value, json};
use std::io::Read;
use std::net::SocketAddr;
use std::path::Path;
use tiny_http::{Header, Request};

pub(crate) fn validate_loopback_origin(
    request: &Request,
    address: SocketAddr,
) -> Result<(), CliError> {
    let port = address.port();
    let mut host: Option<&str> = None;
    let mut origin: Option<&str> = None;
    for header in request.headers() {
        if header.field.equiv("Host") {
            if host.is_some() {
                return Err(CliError::new(
                    "forbidden_host",
                    "Host must identify this loopback service",
                    json!({}),
                ));
            }
            host = Some(header.value.as_str());
        } else if header.field.equiv("Origin") {
            if origin.is_some() {
                return Err(CliError::new(
                    "forbidden_origin",
                    "Browser requests must come from this service's exact origin",
                    json!({}),
                ));
            }
            origin = Some(header.value.as_str());
        }
    }
    let Some(host) = host else {
        return Err(CliError::new(
            "forbidden_host",
            "Host must identify this loopback service",
            json!({}),
        ));
    };
    let valid_host = host
        .strip_prefix("127.0.0.1:")
        .or_else(|| host.strip_prefix("localhost:"))
        .is_some_and(|p| {
            (port == 0 && p == "0")
                || (!p.starts_with('0')
                    && !p.starts_with('+')
                    && p.parse::<u16>().ok() == Some(port))
        });
    if !valid_host {
        return Err(CliError::new(
            "forbidden_host",
            "Host must identify this loopback service",
            json!({}),
        ));
    }
    if origin.is_some_and(|value| value.strip_prefix("http://") != Some(host)) {
        return Err(CliError::new(
            "forbidden_origin",
            "Browser requests must come from this service's exact origin",
            json!({}),
        ));
    }
    Ok(())
}

pub(super) enum Reply {
    Json(Value),
    Bytes(&'static str, Vec<u8>),
}
pub(super) fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("static header")
}
pub(super) fn read_body(request: &mut Request, maximum: u64) -> Result<Vec<u8>, CliError> {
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
            json!({"maximum":maximum}),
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
pub(super) fn read_json<T: serde::de::DeserializeOwned>(
    request: &mut Request,
) -> Result<T, CliError> {
    read_json_bounded(request, MAX_DOCUMENT_BYTES)
}
pub(crate) fn read_json_bounded<T: serde::de::DeserializeOwned>(
    request: &mut Request,
    maximum: u64,
) -> Result<T, CliError> {
    let bytes = read_json_body(request, maximum)?;
    let source = std::str::from_utf8(&bytes)
        .map_err(|e| CliError::new("invalid_request", e.to_string(), json!({})))?;
    let value = engine_model::parse_unique_json(source, maximum as usize)
        .map_err(|e| CliError::new("invalid_request", e, json!({})))?;
    serde_json::from_value(value)
        .map_err(|e| CliError::new("invalid_request", e.to_string(), json!({})))
}
pub(super) fn read_json_body(request: &mut Request, maximum: u64) -> Result<Vec<u8>, CliError> {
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
    read_body(request, maximum)
}
pub(super) fn query_bool(query: &str, name: &str) -> Result<Option<bool>, CliError> {
    let mut values = form_urlencoded::parse(query.as_bytes())
        .filter(|(key, _)| key == name)
        .map(|(_, value)| value);
    let Some(first) = values.next() else {
        return Ok(None);
    };
    if values.next().is_none() {
        match first.as_ref() {
            "true" => return Ok(Some(true)),
            "false" => return Ok(Some(false)),
            _ => {}
        }
    }
    Err(CliError::new(
        "invalid_query",
        format!("{name} requires one true/false value"),
        json!({}),
    ))
}
pub(super) fn query_optional_filter(query: &str, name: &str) -> Result<Option<String>, CliError> {
    let mut values = form_urlencoded::parse(query.as_bytes())
        .filter(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned());
    let Some(first) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        return Err(CliError::new(
            "invalid_query",
            format!("{name} may be supplied at most once"),
            json!({}),
        ));
    }
    if first.trim().is_empty() {
        return Ok(None);
    }
    Ok(Some(first))
}
pub(super) fn query_optional_string(query: &str, name: &str) -> Result<Option<String>, CliError> {
    let mut values = form_urlencoded::parse(query.as_bytes())
        .filter(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned());
    let Some(first) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() || first.trim().is_empty() {
        return Err(CliError::new(
            "invalid_query",
            format!("{name} requires one non-empty value"),
            json!({}),
        ));
    }
    Ok(Some(first))
}
pub(super) fn query_optional_usize(query: &str, name: &str) -> Result<Option<usize>, CliError> {
    let mut values = form_urlencoded::parse(query.as_bytes())
        .filter(|(key, _)| key == name)
        .map(|(_, value)| value);
    let Some(first) = values.next() else {
        return Ok(None);
    };
    if values.next().is_none()
        && let Ok(parsed) = first.parse::<usize>()
    {
        return Ok(Some(parsed));
    }
    Err(CliError::new(
        "invalid_query",
        format!("{name} requires one unsigned integer value"),
        json!({}),
    ))
}
pub(super) fn query_path(query: &str) -> Result<String, CliError> {
    let paths: Vec<_> = form_urlencoded::parse(query.as_bytes())
        .filter(|(key, _)| key == "path")
        .map(|(_, value)| value.into_owned())
        .collect();
    if paths.len() != 1 {
        Err(CliError::new(
            "invalid_query",
            "Supply exactly one path query parameter",
            json!({}),
        ))
    } else {
        Ok(paths[0].clone())
    }
}
pub(super) fn query_entity_ids(query: &str) -> Result<Vec<String>, CliError> {
    let mut ids = Vec::new();
    for (key, value) in form_urlencoded::parse(query.as_bytes()) {
        if key == "entity_ids" || key == "entity_id" {
            for part in value.split(',').filter(|s| !s.is_empty()) {
                ids.push(part.to_owned());
            }
        }
    }
    if ids.len() > 256 {
        return Err(CliError::new(
            "invalid_query",
            "entity_ids may list at most 256 entities",
            json!({"maximum": 256, "actual": ids.len()}),
        ));
    }
    Ok(ids)
}
pub(crate) fn mime_type(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "wasm" => "application/wasm",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    }
}
