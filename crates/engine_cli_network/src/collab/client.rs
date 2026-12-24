//! Zero-dependency HTTP/1.1 client over `std::net::TcpStream` for collaborative
//! hub endpoints, persisted mirror configuration, and atomic snapshot/event sync.

use super::protocol::{
    ActorIdentity, ActorKind, ApplyCollabRequest, ApplyCollabResponse, AssetJobResponse,
    AssetJobsResponse, AssetUploadResponse, ClaimRequest, ClaimResponse, CollabEvent, CollabTicket,
    EventsResponse, MAX_ASSET_BYTES, MAX_WAIT_MS, PresenceUpdateRequest, PresenceUpdateResponse,
    ReleaseClaimRequest, ReleaseClaimResponse, SnapshotResponse, StatusResponse,
    UpsertAssetJobRequest, canonical_directory, resolve_asset_path, resolve_scene_path,
    validate_asset_sha256, validate_room_code, validate_scene_relative_path,
};
use crate::CliError;
use engine_cli_core::{
    MAX_DOCUMENT_BYTES, atomic_write, bounded_file_digest, digest, read_bounded,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fmt;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const CLIENT_CONFIG_RELATIVE_PATH: &str = ".engine/collab-client.json";
const MAX_CLIENT_CONFIG_BYTES: u64 = 64 * 1024;
const MAX_RESPONSE_HEADER_BYTES: usize = 64 * 1024;
const MAX_JSON_RESPONSE_BYTES: usize = 20 * 1024 * 1024;
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_IO_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Debug)]
struct ParsedHubUrl {
    host_header: String,
    connect_host: String,
    port: u16,
    base_path: String,
}

impl ParsedHubUrl {
    fn parse(raw: &str) -> Result<Self, CliError> {
        if raw.is_empty()
            || raw.len() > 512
            || raw.chars().any(|ch| ch.is_control() || ch.is_whitespace())
        {
            return Err(CliError::new(
                "invalid_hub_url",
                "Hub URL must be a valid http://host:port URL without whitespace or control chars",
                json!({}),
            ));
        }
        let rest = raw.strip_prefix("http://").ok_or_else(|| {
            CliError::new(
                "invalid_hub_url",
                "Collab client currently supports http:// hub URLs",
                json!({}),
            )
        })?;
        if rest.contains('?') || rest.contains('#') {
            return Err(CliError::new(
                "invalid_hub_url",
                "Hub URL must not contain query parameters or fragments",
                json!({}),
            ));
        }
        let (authority, path_part) = match rest.find('/') {
            Some(idx) => (&rest[..idx], &rest[idx..]),
            None => (rest, ""),
        };
        if authority.is_empty() || authority.contains('@') {
            return Err(CliError::new(
                "invalid_hub_url",
                "Hub URL authority must not be empty or contain credentials",
                json!({}),
            ));
        }

        let (connect_host, port, host_header) =
            if let Some(after_open) = authority.strip_prefix('[') {
                let close = after_open.find(']').ok_or_else(|| {
                    CliError::new(
                        "invalid_hub_url",
                        "Unterminated IPv6 bracket in hub URL",
                        json!({}),
                    )
                })?;
                let host = &after_open[..close];
                let suffix = &after_open[close + 1..];
                let port = if suffix.is_empty() {
                    80
                } else if let Some(port_str) = suffix.strip_prefix(':') {
                    parse_port(port_str)?
                } else {
                    return Err(CliError::new(
                        "invalid_hub_url",
                        "Invalid IPv6 authority in hub URL",
                        json!({}),
                    ));
                };
                (host.to_owned(), port, format!("[{host}]:{port}"))
            } else if let Some((host, port_str)) = authority.rsplit_once(':') {
                if host.is_empty() || host.contains(':') {
                    return Err(CliError::new(
                        "invalid_hub_url",
                        "Invalid host:port authority in hub URL",
                        json!({}),
                    ));
                }
                let port = parse_port(port_str)?;
                (host.to_owned(), port, format!("{host}:{port}"))
            } else {
                (authority.to_owned(), 80, format!("{authority}:80"))
            };

        let base_path = path_part.trim_end_matches('/').to_owned();
        Ok(Self {
            host_header,
            connect_host,
            port,
            base_path,
        })
    }
}

fn parse_port(port_str: &str) -> Result<u16, CliError> {
    let port = port_str.parse::<u16>().map_err(|_| {
        CliError::new(
            "invalid_hub_url",
            "Hub URL port must be an integer in 1..=65535",
            json!({}),
        )
    })?;
    if port == 0 {
        return Err(CliError::new(
            "invalid_hub_url",
            "Hub URL port must be non-zero",
            json!({}),
        ));
    }
    Ok(port)
}

#[derive(Clone, Debug)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

struct RawRequestOptions<'a> {
    method: &'a str,
    path_and_query: &'a str,
    content_type: Option<&'a str>,
    extra_headers: &'a [(String, String)],
    body: &'a [u8],
    max_response_bytes: usize,
    read_timeout: Duration,
}

#[derive(Clone)]
pub struct CollabClient {
    hub_url: String,
    parsed: ParsedHubUrl,
    ticket: CollabTicket,
    connect_timeout: Duration,
    io_timeout: Duration,
}

impl fmt::Debug for CollabClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CollabClient")
            .field("hub_url", &self.hub_url)
            .field("ticket", &self.ticket)
            .field("connect_timeout", &self.connect_timeout)
            .field("io_timeout", &self.io_timeout)
            .finish()
    }
}

impl CollabClient {
    pub fn new(hub_url: &str, ticket: CollabTicket) -> Result<Self, CliError> {
        let parsed = ParsedHubUrl::parse(hub_url)?;
        Ok(Self {
            hub_url: hub_url.trim_end_matches('/').to_owned(),
            parsed,
            ticket,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            io_timeout: DEFAULT_IO_TIMEOUT,
        })
    }

    pub fn with_timeouts(mut self, connect_timeout: Duration, io_timeout: Duration) -> Self {
        self.connect_timeout = connect_timeout;
        self.io_timeout = io_timeout;
        self
    }

    pub fn hub_url(&self) -> &str {
        &self.hub_url
    }

    pub fn status(&self) -> Result<StatusResponse, CliError> {
        self.get_json("/collab/v1/status", self.io_timeout)
    }

    pub fn snapshot(&self, scene_path: &str) -> Result<SnapshotResponse, CliError> {
        let encoded = percent_encode_query_value(scene_path);
        let path = format!("/collab/v1/snapshot?path={encoded}");
        self.get_json(&path, self.io_timeout)
    }

    pub fn events(&self, since: u64, wait_ms: u64) -> Result<EventsResponse, CliError> {
        let clamped_wait = wait_ms.min(MAX_WAIT_MS);
        let timeout = self
            .io_timeout
            .max(Duration::from_millis(clamped_wait) + Duration::from_secs(10));
        let path = format!("/collab/v1/events?since={since}&wait_ms={clamped_wait}");
        self.get_json(&path, timeout)
    }

    pub fn apply(&self, request: &ApplyCollabRequest) -> Result<ApplyCollabResponse, CliError> {
        self.post_json("/collab/v1/apply", request)
    }

    pub fn update_presence(
        &self,
        request: &PresenceUpdateRequest,
    ) -> Result<PresenceUpdateResponse, CliError> {
        self.post_json("/collab/v1/presence", request)
    }

    pub fn claim(&self, request: &ClaimRequest) -> Result<ClaimResponse, CliError> {
        self.post_json("/collab/v1/claim", request)
    }

    pub fn release_claim(
        &self,
        request: &ReleaseClaimRequest,
    ) -> Result<ReleaseClaimResponse, CliError> {
        self.post_json("/collab/v1/release", request)
    }

    pub fn list_asset_jobs(&self) -> Result<AssetJobsResponse, CliError> {
        self.get_json("/collab/v1/asset-jobs", self.io_timeout)
    }

    pub fn upsert_asset_job(
        &self,
        request: &UpsertAssetJobRequest,
    ) -> Result<AssetJobResponse, CliError> {
        self.post_json("/collab/v1/asset-jobs", request)
    }

    pub fn download_asset(&self, sha256: &str) -> Result<Vec<u8>, CliError> {
        validate_asset_sha256(sha256)?;
        let path = format!("/collab/v1/assets/{sha256}");
        let response = self.send_raw(RawRequestOptions {
            method: "GET",
            path_and_query: &path,
            content_type: None,
            extra_headers: &[],
            body: &[],
            max_response_bytes: MAX_ASSET_BYTES,
            read_timeout: self.io_timeout,
        })?;
        if response.status != 200 {
            return Err(decode_http_error(response.status, &response.body));
        }
        let actual = digest(&response.body);
        if actual != sha256 {
            return Err(CliError::new(
                "asset_digest_mismatch",
                "Downloaded asset digest does not match requested SHA-256",
                json!({ "expected": sha256, "actual": actual }),
            ));
        }
        Ok(response.body)
    }

    pub fn upload_asset(
        &self,
        sha256: &str,
        bytes: &[u8],
        actor: Option<&ActorIdentity>,
    ) -> Result<AssetUploadResponse, CliError> {
        validate_asset_sha256(sha256)?;
        if bytes.len() > MAX_ASSET_BYTES {
            return Err(CliError::new(
                "size_limit",
                "Asset exceeds maximum upload byte limit",
                json!({ "maximum": MAX_ASSET_BYTES }),
            ));
        }
        let mut extra_headers = Vec::new();
        if let Some(actor) = actor {
            actor.validate()?;
            extra_headers.push(("X-Collab-Actor-Id".to_owned(), actor.actor_id.clone()));
            extra_headers.push(("X-Collab-Actor-Name".to_owned(), actor.display_name.clone()));
            let kind = match actor.kind {
                ActorKind::Human => "human",
                ActorKind::Agent => "agent",
            };
            extra_headers.push(("X-Collab-Actor-Kind".to_owned(), kind.to_owned()));
            if let Some(owner) = &actor.owner {
                extra_headers.push(("X-Collab-Actor-Owner".to_owned(), owner.clone()));
            }
        }
        let path = format!("/collab/v1/assets/{sha256}");
        let response = self.send_raw(RawRequestOptions {
            method: "PUT",
            path_and_query: &path,
            content_type: Some("application/octet-stream"),
            extra_headers: &extra_headers,
            body: bytes,
            max_response_bytes: MAX_JSON_RESPONSE_BYTES,
            read_timeout: self.io_timeout,
        })?;
        decode_json_envelope(response.status, &response.body)
    }

    /// Perform an authenticated GET request against an arbitrary path/query,
    /// returning the raw HTTP status, headers, and bounded body.
    pub fn get_raw(
        &self,
        path_and_query: &str,
        max_response_bytes: usize,
    ) -> Result<HttpResponse, CliError> {
        self.send_raw(RawRequestOptions {
            method: "GET",
            path_and_query,
            content_type: None,
            extra_headers: &[],
            body: &[],
            max_response_bytes,
            read_timeout: self.io_timeout,
        })
    }

    /// Perform an authenticated PUT request against an arbitrary path/query,
    /// returning the raw HTTP status, headers, and bounded body.
    pub fn put_raw(
        &self,
        path_and_query: &str,
        body: &[u8],
        max_response_bytes: usize,
    ) -> Result<HttpResponse, CliError> {
        self.send_raw(RawRequestOptions {
            method: "PUT",
            path_and_query,
            content_type: Some("application/octet-stream"),
            extra_headers: &[],
            body,
            max_response_bytes,
            read_timeout: self.io_timeout,
        })
    }

    fn get_json<T: DeserializeOwned>(
        &self,
        path_and_query: &str,
        read_timeout: Duration,
    ) -> Result<T, CliError> {
        let response = self.send_raw(RawRequestOptions {
            method: "GET",
            path_and_query,
            content_type: None,
            extra_headers: &[],
            body: &[],
            max_response_bytes: MAX_JSON_RESPONSE_BYTES,
            read_timeout,
        })?;
        decode_json_envelope(response.status, &response.body)
    }

    fn post_json<B: Serialize, T: DeserializeOwned>(
        &self,
        path_and_query: &str,
        body: &B,
    ) -> Result<T, CliError> {
        let bytes = serde_json::to_vec(body).map_err(crate::serialization_error)?;
        let response = self.send_raw(RawRequestOptions {
            method: "POST",
            path_and_query,
            content_type: Some("application/json"),
            extra_headers: &[],
            body: &bytes,
            max_response_bytes: MAX_JSON_RESPONSE_BYTES,
            read_timeout: self.io_timeout,
        })?;
        decode_json_envelope(response.status, &response.body)
    }

    fn send_raw(&self, options: RawRequestOptions<'_>) -> Result<HttpResponse, CliError> {
        if options
            .path_and_query
            .chars()
            .any(|ch| ch.is_control() || ch == '\r' || ch == '\n')
        {
            return Err(CliError::new(
                "invalid_request",
                "Request path contains invalid control characters",
                json!({}),
            ));
        }

        let target = format!("{}{}", self.parsed.base_path, options.path_and_query);
        let addr = (self.parsed.connect_host.as_str(), self.parsed.port)
            .to_socket_addrs()
            .map_err(|error| {
                CliError::new(
                    "collab_connect",
                    error.to_string(),
                    json!({ "hub_url": self.hub_url }),
                )
            })?
            .next()
            .ok_or_else(|| {
                CliError::new(
                    "collab_connect",
                    "Hub hostname resolved to no socket addresses",
                    json!({ "hub_url": self.hub_url }),
                )
            })?;

        let mut stream =
            TcpStream::connect_timeout(&addr, self.connect_timeout).map_err(|error| {
                CliError::new(
                    "collab_connect",
                    error.to_string(),
                    json!({ "hub_url": self.hub_url }),
                )
            })?;
        stream
            .set_write_timeout(Some(self.io_timeout))
            .map_err(|error| CliError::new("collab_io", error.to_string(), json!({})))?;
        stream
            .set_read_timeout(Some(options.read_timeout))
            .map_err(|error| CliError::new("collab_io", error.to_string(), json!({})))?;

        let mut head = String::with_capacity(256);
        head.push_str(options.method);
        head.push(' ');
        head.push_str(&target);
        head.push_str(" HTTP/1.1\r\n");
        head.push_str("Host: ");
        head.push_str(&self.parsed.host_header);
        head.push_str("\r\n");
        head.push_str("Authorization: Bearer ");
        head.push_str(self.ticket.as_str());
        head.push_str("\r\n");
        head.push_str("Connection: close\r\n");
        if let Some(content_type) = options.content_type {
            head.push_str("Content-Type: ");
            head.push_str(content_type);
            head.push_str("\r\n");
        }
        if !options.body.is_empty() || matches!(options.method, "POST" | "PUT") {
            head.push_str("Content-Length: ");
            head.push_str(&options.body.len().to_string());
            head.push_str("\r\n");
        }
        for (name, value) in options.extra_headers {
            if name.chars().any(char::is_control) || value.chars().any(char::is_control) {
                return Err(CliError::new(
                    "invalid_header",
                    "Header contains control characters",
                    json!({}),
                ));
            }
            head.push_str(name);
            head.push_str(": ");
            head.push_str(value);
            head.push_str("\r\n");
        }
        head.push_str("\r\n");

        stream
            .write_all(head.as_bytes())
            .and_then(|()| stream.write_all(options.body))
            .and_then(|()| stream.flush())
            .map_err(|error| CliError::new("collab_io", error.to_string(), json!({})))?;

        read_http_response(stream, options.max_response_bytes)
    }
}

pub(crate) fn read_http_response<R: Read>(
    stream: R,
    max_body_bytes: usize,
) -> Result<HttpResponse, CliError> {
    let mut reader = BufReader::new(stream);
    let mut header_bytes = Vec::with_capacity(512);
    loop {
        let mut line = Vec::new();
        let read = reader
            .read_until(b'\n', &mut line)
            .map_err(|error| CliError::new("collab_io", error.to_string(), json!({})))?;
        if read == 0 {
            return Err(CliError::new(
                "collab_protocol",
                "Connection closed before HTTP response headers completed",
                json!({}),
            ));
        }
        if header_bytes.len().saturating_add(line.len()) > MAX_RESPONSE_HEADER_BYTES {
            return Err(CliError::new(
                "collab_protocol",
                "HTTP response headers exceed maximum allowed size",
                json!({ "maximum": MAX_RESPONSE_HEADER_BYTES }),
            ));
        }
        let is_end = line == b"\r\n" || line == b"\n";
        header_bytes.extend_from_slice(&line);
        if is_end {
            break;
        }
    }

    let header_text = std::str::from_utf8(&header_bytes).map_err(|_| {
        CliError::new(
            "collab_protocol",
            "HTTP response headers are not valid UTF-8",
            json!({}),
        )
    })?;
    let mut lines = header_text.lines();
    let status_line = lines.next().ok_or_else(|| {
        CliError::new(
            "collab_protocol",
            "HTTP response missing status line",
            json!({}),
        )
    })?;
    let mut parts = status_line.split_whitespace();
    let version = parts.next().unwrap_or("");
    if !version.starts_with("HTTP/1.") {
        return Err(CliError::new(
            "collab_protocol",
            "Unsupported HTTP response version",
            json!({ "version": version }),
        ));
    }
    let status: u16 = parts
        .next()
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| {
            CliError::new(
                "collab_protocol",
                "Invalid HTTP response status code",
                json!({}),
            )
        })?;

    let mut headers = Vec::new();
    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim().to_owned();
        let value = value.trim().to_owned();
        if name.eq_ignore_ascii_case("Transfer-Encoding")
            && value.to_ascii_lowercase().contains("chunked")
        {
            chunked = true;
        } else if name.eq_ignore_ascii_case("Content-Length") {
            let parsed = value.parse::<usize>().map_err(|_| {
                CliError::new(
                    "collab_protocol",
                    "Invalid Content-Length header in HTTP response",
                    json!({}),
                )
            })?;
            content_length = Some(parsed);
        }
        headers.push((name, value));
    }

    let body = if chunked {
        read_chunked_body(&mut reader, max_body_bytes)?
    } else if let Some(len) = content_length {
        if len > max_body_bytes {
            return Err(CliError::new(
                "size_limit",
                "HTTP response body exceeds allowed byte limit",
                json!({ "length": len, "maximum": max_body_bytes }),
            ));
        }
        let mut buf = vec![0u8; len];
        reader
            .read_exact(&mut buf)
            .map_err(|error| CliError::new("collab_io", error.to_string(), json!({})))?;
        buf
    } else {
        let mut buf = Vec::new();
        reader
            .take((max_body_bytes as u64).saturating_add(1))
            .read_to_end(&mut buf)
            .map_err(|error| CliError::new("collab_io", error.to_string(), json!({})))?;
        if buf.len() > max_body_bytes {
            return Err(CliError::new(
                "size_limit",
                "HTTP response body exceeds allowed byte limit",
                json!({ "maximum": max_body_bytes }),
            ));
        }
        buf
    };

    Ok(HttpResponse {
        status,
        headers,
        body,
    })
}

fn read_chunked_body<R: BufRead>(
    reader: &mut R,
    max_body_bytes: usize,
) -> Result<Vec<u8>, CliError> {
    let mut out = Vec::new();
    loop {
        let mut size_line = String::new();
        let n = reader
            .read_line(&mut size_line)
            .map_err(|error| CliError::new("collab_io", error.to_string(), json!({})))?;
        if n == 0 {
            return Err(CliError::new(
                "collab_protocol",
                "Unexpected EOF reading HTTP chunk size",
                json!({}),
            ));
        }
        let hex_part = size_line.trim().split(';').next().unwrap_or("").trim();
        let chunk_size = usize::from_str_radix(hex_part, 16)
            .map_err(|_| CliError::new("collab_protocol", "Invalid HTTP chunk size", json!({})))?;
        if chunk_size == 0 {
            // Drain trailer headers until empty line.
            loop {
                let mut trailer = String::new();
                let read = reader
                    .read_line(&mut trailer)
                    .map_err(|error| CliError::new("collab_io", error.to_string(), json!({})))?;
                if read == 0 || trailer == "\r\n" || trailer == "\n" {
                    break;
                }
            }
            break;
        }
        if out.len().saturating_add(chunk_size) > max_body_bytes {
            return Err(CliError::new(
                "size_limit",
                "Chunked HTTP response exceeds allowed byte limit",
                json!({ "maximum": max_body_bytes }),
            ));
        }
        let start = out.len();
        out.resize(start + chunk_size, 0);
        reader
            .read_exact(&mut out[start..])
            .map_err(|error| CliError::new("collab_io", error.to_string(), json!({})))?;
        let mut crlf = [0u8; 2];
        reader
            .read_exact(&mut crlf)
            .map_err(|error| CliError::new("collab_io", error.to_string(), json!({})))?;
        if crlf != *b"\r\n" {
            return Err(CliError::new(
                "collab_protocol",
                "Missing CRLF terminator after HTTP chunk",
                json!({}),
            ));
        }
    }
    Ok(out)
}

fn decode_json_envelope<T: DeserializeOwned>(status: u16, body: &[u8]) -> Result<T, CliError> {
    if status != 200 {
        return Err(decode_http_error(status, body));
    }
    let value: Value = serde_json::from_slice(body).map_err(|error| {
        CliError::new(
            "collab_protocol",
            format!("Invalid JSON response from collab hub: {error}"),
            json!({ "http_status": status }),
        )
    })?;
    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(decode_http_error(status, body));
    }
    let result = value.get("result").cloned().ok_or_else(|| {
        CliError::new(
            "collab_protocol",
            "Collab hub response missing `result` field",
            json!({}),
        )
    })?;
    serde_json::from_value(result).map_err(|error| {
        CliError::new(
            "collab_protocol",
            format!("Unexpected collab hub result shape: {error}"),
            json!({}),
        )
    })
}

fn decode_http_error(status: u16, body: &[u8]) -> CliError {
    if let Ok(value) = serde_json::from_slice::<Value>(body)
        && let Some(err) = value.get("error")
    {
        let code = err
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("collab_error");
        let message = err
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Collab hub request failed");
        let mut details = err.get("details").cloned().unwrap_or_else(|| json!({}));
        if let Some(map) = details.as_object_mut() {
            map.insert("http_status".to_owned(), json!(status));
        }
        return CliError::new(code, message, details);
    }
    CliError::new(
        "collab_http_error",
        format!("Collab hub returned HTTP status {status}"),
        json!({ "http_status": status }),
    )
}

fn percent_encode_query_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Persisted mirror client configuration written to `<mirror>/.engine/collab-client.json`.
/// Stores only `ticket_file` path — NEVER raw secret bytes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CollabClientConfig {
    pub hub_url: String,
    pub room_code: String,
    pub actor: ActorIdentity,
    pub ticket_file: PathBuf,
}

impl CollabClientConfig {
    pub fn validate(&self) -> Result<(), CliError> {
        ParsedHubUrl::parse(&self.hub_url)?;
        validate_room_code(&self.room_code)?;
        self.actor.validate()?;
        if self.ticket_file.as_os_str().is_empty() {
            return Err(CliError::new(
                "invalid_client_config",
                "Collab client config requires a non-empty ticket_file path",
                json!({}),
            ));
        }
        Ok(())
    }

    pub fn save_to_mirror(&self, mirror_root: &Path) -> Result<PathBuf, CliError> {
        self.validate()?;
        let root = canonical_directory(mirror_root)?;
        let engine_dir = root.join(".engine");
        ensure_ordinary_dir(&engine_dir)?;
        let config_path = root.join(CLIENT_CONFIG_RELATIVE_PATH);
        let bytes = serde_json::to_vec_pretty(self).map_err(crate::serialization_error)?;
        atomic_write(&config_path, &bytes)?;
        Ok(config_path)
    }

    pub fn load_from_mirror(mirror_root: &Path) -> Result<Self, CliError> {
        let root = canonical_directory(mirror_root)?;
        let config_path = root.join(CLIENT_CONFIG_RELATIVE_PATH);
        let meta = fs::symlink_metadata(&config_path)
            .map_err(|error| CliError::io(&config_path, error))?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(CliError::new(
                "invalid_client_config",
                "Mirror collab config must be an ordinary non-symlink file",
                json!({ "path": config_path }),
            ));
        }
        let bytes = read_bounded(&config_path, MAX_CLIENT_CONFIG_BYTES)?;
        let config: Self = serde_json::from_slice(&bytes).map_err(|error| {
            CliError::new(
                "invalid_client_config",
                error.to_string(),
                json!({ "path": config_path }),
            )
        })?;
        config.validate()?;
        Ok(config)
    }

    pub fn connect(&self) -> Result<CollabClient, CliError> {
        self.validate()?;
        let ticket = CollabTicket::from_file(&self.ticket_file)?;
        CollabClient::new(&self.hub_url, ticket)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirrorSyncReport {
    pub scene_path: Option<String>,
    pub document_revision: Option<String>,
    pub seq: u64,
    pub downloaded_assets: Vec<String>,
    pub scene_written: bool,
}

/// Download any missing or mismatched SHA-256 assets into `<mirror>/assets/<sha256>`
/// atomically after verifying their SHA-256 digest.
pub fn ensure_mirror_assets(
    client: &CollabClient,
    mirror_root: &Path,
    asset_ids: &[String],
) -> Result<Vec<String>, CliError> {
    let root = canonical_directory(mirror_root)?;
    let mut downloaded = Vec::new();
    for sha256 in asset_ids {
        validate_asset_sha256(sha256)?;
        let dest = resolve_asset_path(&root, sha256, true)?;
        let needs_download = match fs::symlink_metadata(&dest) {
            Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {
                return Err(CliError::new(
                    "invalid_asset_path",
                    "Mirror asset path cannot be a symlink or non-regular file",
                    json!({ "path": dest }),
                ));
            }
            Ok(_) => bounded_file_digest(&dest, MAX_ASSET_BYTES as u64)?.0 != *sha256,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
            Err(error) => return Err(CliError::io(&dest, error)),
        };
        if needs_download {
            let bytes = client.download_asset(sha256)?;
            ensure_ordinary_dir(&root.join("assets"))?;
            atomic_write(&dest, &bytes)?;
            downloaded.push(sha256.clone());
        }
    }
    Ok(downloaded)
}

/// Fetch the authoritative scene snapshot from the hub, download any missing
/// referenced SHA-256 assets first, and atomically write `<mirror>/<scene_path>`.
pub fn sync_snapshot_to_mirror(
    client: &CollabClient,
    mirror_root: &Path,
    scene_path: &str,
) -> Result<MirrorSyncReport, CliError> {
    let normalized = validate_scene_relative_path(scene_path)?;
    let root = canonical_directory(mirror_root)?;
    let snapshot = client.snapshot(&normalized)?;
    let actual_revision = digest(snapshot.scene_json.as_bytes());
    if actual_revision != snapshot.document_revision {
        return Err(CliError::new(
            "snapshot_corrupt",
            "Snapshot scene bytes do not match reported document_revision",
            json!({
                "expected": snapshot.document_revision,
                "actual": actual_revision,
            }),
        ));
    }

    let downloaded_assets = ensure_mirror_assets(client, &root, &snapshot.referenced_assets)?;
    let (_, dest) = resolve_scene_path(&root, &normalized, true)?;
    ensure_scene_parents(&root, &dest)?;
    let scene_written = match fs::symlink_metadata(&dest) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {
            return Err(CliError::new(
                "invalid_scene_path",
                "Mirror scene destination cannot be a symlink or non-regular file",
                json!({ "path": dest }),
            ));
        }
        Ok(_) => {
            let existing = bounded_file_digest(&dest, MAX_DOCUMENT_BYTES)?.0;
            if existing == snapshot.document_revision {
                false
            } else {
                atomic_write(&dest, snapshot.scene_json.as_bytes())?;
                true
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            atomic_write(&dest, snapshot.scene_json.as_bytes())?;
            true
        }
        Err(error) => return Err(CliError::io(&dest, error)),
    };

    Ok(MirrorSyncReport {
        scene_path: Some(normalized),
        document_revision: Some(snapshot.document_revision),
        seq: snapshot.seq,
        downloaded_assets,
        scene_written,
    })
}

/// Apply a single event from the hub delta stream to the local mirror directory:
/// downloads referenced or uploaded SHA-256 assets and atomically updates the scene.
pub fn apply_event_to_mirror(
    client: &CollabClient,
    mirror_root: &Path,
    event: &CollabEvent,
) -> Result<MirrorSyncReport, CliError> {
    match event {
        CollabEvent::SceneCommitted {
            seq,
            path,
            after_revision,
            referenced_assets,
            ..
        } => {
            let normalized = validate_scene_relative_path(path)?;
            let root = canonical_directory(mirror_root)?;
            let mut downloaded_assets = ensure_mirror_assets(client, &root, referenced_assets)?;
            let (_, dest) = resolve_scene_path(&root, &normalized, true)?;
            let already_current = match fs::symlink_metadata(&dest) {
                Ok(meta) if meta.is_file() => {
                    bounded_file_digest(&dest, MAX_DOCUMENT_BYTES)?.0 == *after_revision
                }
                Ok(_) => {
                    return Err(CliError::new(
                        "invalid_scene_path",
                        "Mirror scene destination cannot be a symlink or non-regular file",
                        json!({ "path": dest }),
                    ));
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
                Err(error) => return Err(CliError::io(&dest, error)),
            };
            if already_current {
                return Ok(MirrorSyncReport {
                    scene_path: Some(normalized),
                    document_revision: Some(after_revision.clone()),
                    seq: *seq,
                    downloaded_assets,
                    scene_written: false,
                });
            }
            let report = sync_snapshot_to_mirror(client, &root, &normalized)?;
            for asset in report.downloaded_assets {
                if !downloaded_assets.contains(&asset) {
                    downloaded_assets.push(asset);
                }
            }
            Ok(MirrorSyncReport {
                scene_path: report.scene_path,
                document_revision: report.document_revision,
                seq: (*seq).max(report.seq),
                downloaded_assets,
                scene_written: report.scene_written,
            })
        }
        CollabEvent::AssetUploaded { seq, sha256, .. } => {
            let downloaded_assets =
                ensure_mirror_assets(client, mirror_root, std::slice::from_ref(sha256))?;
            Ok(MirrorSyncReport {
                scene_path: None,
                document_revision: None,
                seq: *seq,
                downloaded_assets,
                scene_written: false,
            })
        }
        _ => Ok(MirrorSyncReport {
            scene_path: None,
            document_revision: None,
            seq: event.seq(),
            downloaded_assets: Vec::new(),
            scene_written: false,
        }),
    }
}

fn ensure_ordinary_dir(dir: &Path) -> Result<(), CliError> {
    match fs::symlink_metadata(dir) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => Err(CliError::new(
            "invalid_directory",
            "Refusing to use symlink or non-directory path",
            json!({ "path": dir }),
        )),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir(dir).map_err(|err| CliError::io(dir, err))
        }
        Err(error) => Err(CliError::io(dir, error)),
    }
}

fn ensure_scene_parents(canonical_root: &Path, dest: &Path) -> Result<(), CliError> {
    let Some(parent) = dest.parent() else {
        return Ok(());
    };
    let rel_parent = parent.strip_prefix(canonical_root).map_err(|_| {
        CliError::new(
            "path_outside_project",
            "Scene parent escapes mirror root",
            json!({ "path": dest }),
        )
    })?;
    let mut cursor = canonical_root.to_path_buf();
    for component in rel_parent.components() {
        cursor.push(component);
        ensure_ordinary_dir(&cursor)?;
    }
    Ok(())
}
