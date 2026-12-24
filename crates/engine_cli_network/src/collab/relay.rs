//! NAT-friendly internet room-code HTTP/HTTPS relay (`CollabRelayServer`) and
//! outbound host connector (`CollabRelayBridge`) with end-to-end opaque Bearer
//! ticket forwarding and zero external dependencies.

use super::client::{ParsedHubUrl, RawRequestOptions, send_http_request};
use super::server::CollabServer;
use crate::CliError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::io::Read;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tiny_http::{Header, Request, Response, Server, StatusCode};
use uuid::Uuid;

pub const MAX_RELAY_ROOMS: usize = 64;
pub const MAX_PENDING_PER_ROOM: usize = 32;
pub const MAX_RELAY_BODY_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_RELAY_WAIT_MS: u64 = 25_000;
pub const ROOM_IDLE_TTL_SECS: u64 = 300;
pub const DEFAULT_RELAY_BRIDGE_WORKERS: usize = 4;

const MIN_RELAY_ROOM_CODE_LEN: usize = 4;
const MAX_RELAY_ROOM_CODE_LEN: usize = 32;
const RELAY_WORKER_THREAD_COUNT: usize = 32;
const MAX_RELAY_BRIDGE_WORKERS: usize = 8;
const PEER_RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);
const BRIDGE_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const BRIDGE_IO_TIMEOUT: Duration = Duration::from_secs(15);
const BRIDGE_PULL_WAIT_MS: u64 = 15_000;
const BRIDGE_UNREGISTER_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_RELAY_JSON_ENVELOPE_BYTES: usize = (MAX_RELAY_BODY_BYTES / 3 + 1) * 4 + 64 * 1024;
const HOST_TOKEN_HEADER: &str = "X-Kiln-Relay-Host-Token";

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
struct RelayHostToken(String);

impl RelayHostToken {
    fn generate() -> Self {
        Self(format!(
            "{}{}",
            Uuid::new_v4().simple(),
            Uuid::new_v4().simple()
        ))
    }

    fn as_str(&self) -> &str {
        &self.0
    }

    fn constant_time_eq(&self, candidate: &str) -> bool {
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

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PendingRelayRequest {
    pub req_id: String,
    pub method: String,
    pub path_and_query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authorization: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    pub body_base64: String,
}

impl fmt::Debug for PendingRelayRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingRelayRequest")
            .field("req_id", &self.req_id)
            .field("method", &self.method)
            .field("path_and_query", &self.path_and_query)
            .field(
                "authorization",
                &self.authorization.as_ref().map(|_| "[REDACTED]"),
            )
            .field("content_type", &self.content_type)
            .field("body_base64_len", &self.body_base64.len())
            .finish()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RelayRespondPayload {
    status: u16,
    content_type: String,
    body_base64: String,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RegisterRoomResult {
    room_code: String,
    host_token: String,
    join_path: String,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct PullRoomResult {
    request: Option<PendingRelayRequest>,
}

struct DecodedRelayResponse {
    status: u16,
    content_type: String,
    body: Vec<u8>,
}

enum PeerWaitSlot {
    Pending,
    Ready(DecodedRelayResponse),
    Unavailable(String),
}

struct RoomState {
    host_token: RelayHostToken,
    last_activity: Instant,
    queue: VecDeque<PendingRelayRequest>,
    waiters: HashMap<String, Arc<(Mutex<PeerWaitSlot>, Condvar)>>,
}

impl RoomState {
    fn new(host_token: RelayHostToken) -> Self {
        Self {
            host_token,
            last_activity: Instant::now(),
            queue: VecDeque::new(),
            waiters: HashMap::new(),
        }
    }

    fn wake_all_peers_unavailable(&mut self, reason: &str) {
        for (_, waiter) in self.waiters.drain() {
            let (lock, cv) = &*waiter;
            let mut slot = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if matches!(*slot, PeerWaitSlot::Pending) {
                *slot = PeerWaitSlot::Unavailable(reason.to_owned());
                cv.notify_all();
            }
        }
        self.queue.clear();
    }
}

struct RelayState {
    rooms: HashMap<String, RoomState>,
    shutting_down: bool,
}

impl RelayState {
    fn new() -> Self {
        Self {
            rooms: HashMap::new(),
            shutting_down: false,
        }
    }

    fn reap_idle_rooms(&mut self, now: Instant) {
        let ttl = Duration::from_secs(ROOM_IDLE_TTL_SECS);
        let expired: Vec<String> = self
            .rooms
            .iter()
            .filter(|(_, room)| now.saturating_duration_since(room.last_activity) >= ttl)
            .map(|(code, _)| code.clone())
            .collect();
        for code in expired {
            if let Some(mut room) = self.rooms.remove(&code) {
                room.wake_all_peers_unavailable("Relay room expired due to inactivity");
            }
        }
    }
}

/// Self-hostable NAT-friendly HTTP relay server backed by `tiny_http::Server`,
/// a worker thread pool, and `Arc<(Mutex<RelayState>, Condvar)>`.
pub struct CollabRelayServer {
    addr: SocketAddr,
    http: Arc<Server>,
    shared: Arc<(Mutex<RelayState>, Condvar)>,
    stop: Arc<AtomicBool>,
    workers: Mutex<Vec<JoinHandle<()>>>,
}

impl CollabRelayServer {
    pub fn start(bind: SocketAddr) -> Result<Self, CliError> {
        let http = Arc::new(Server::http(bind).map_err(|error| {
            CliError::new(
                "relay_bind",
                error.to_string(),
                json!({ "bind": bind.to_string() }),
            )
        })?);
        let addr = http.server_addr().to_ip().ok_or_else(|| {
            CliError::new(
                "relay_bind",
                "Relay server did not expose an IP socket address",
                json!({}),
            )
        })?;
        let shared = Arc::new((Mutex::new(RelayState::new()), Condvar::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let mut workers = Vec::with_capacity(RELAY_WORKER_THREAD_COUNT);
        for index in 0..RELAY_WORKER_THREAD_COUNT {
            let worker_http = Arc::clone(&http);
            let worker_shared = Arc::clone(&shared);
            let worker_stop = Arc::clone(&stop);
            let handle = thread::Builder::new()
                .name(format!("kiln-collab-relay-{index}"))
                .spawn(move || relay_worker_loop(worker_http, worker_shared, worker_stop))
                .map_err(|error| {
                    CliError::new("relay_spawn", error.to_string(), json!({ "worker": index }))
                })?;
            workers.push(handle);
        }

        Ok(Self {
            addr,
            http,
            shared,
            stop,
            workers: Mutex::new(workers),
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    pub fn url(&self) -> String {
        match self.addr {
            SocketAddr::V4(v4) => format!("http://{}:{}", v4.ip(), v4.port()),
            SocketAddr::V6(v6) => format!("http://[{}]:{}", v6.ip(), v6.port()),
        }
    }

    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::Release);
        {
            let (lock, cv) = &*self.shared;
            let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            state.shutting_down = true;
            for (_, mut room) in state.rooms.drain() {
                room.wake_all_peers_unavailable("Collab relay is shutting down");
            }
            cv.notify_all();
        }
        let handles: Vec<JoinHandle<()>> = {
            let mut guard = self
                .workers
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.drain(..).collect()
        };
        for _ in 0..handles.len().max(RELAY_WORKER_THREAD_COUNT) {
            self.http.unblock();
        }
        for handle in handles {
            let _ = handle.join();
        }
    }
}

impl Drop for CollabRelayServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn relay_worker_loop(
    http: Arc<Server>,
    shared: Arc<(Mutex<RelayState>, Condvar)>,
    stop: Arc<AtomicBool>,
) {
    while !stop.load(Ordering::Acquire) {
        match http.recv_timeout(Duration::from_millis(50)) {
            Ok(Some(mut request)) => {
                if stop.load(Ordering::Acquire) {
                    let _ = request.respond(relay_error_response(
                        503,
                        "relay_shutting_down",
                        "Collab relay is shutting down",
                    ));
                    break;
                }
                let response = dispatch_relay_request(&shared, &mut request);
                let _ = request.respond(response);
            }
            Ok(None) => {}
            Err(_) => {
                if stop.load(Ordering::Acquire) {
                    break;
                }
            }
        }
    }
}

fn dispatch_relay_request(
    shared: &Arc<(Mutex<RelayState>, Condvar)>,
    request: &mut Request,
) -> Response<std::io::Cursor<Vec<u8>>> {
    let raw_url = request.url().to_owned();
    let (raw_path, raw_query) = raw_url
        .split_once('?')
        .map_or((raw_url.as_str(), ""), |(p, q)| (p, q));
    let method = request.method().as_str().to_owned();

    if method == "GET" && raw_path == "/relay/v1/health" {
        return handle_relay_health(shared);
    }

    if let Some(after_rooms) = raw_path.strip_prefix("/relay/v1/rooms/") {
        return handle_relay_room_control(shared, request, &method, after_rooms, raw_query);
    }

    if let Some(after_r) = raw_path.strip_prefix("/r/") {
        return handle_relay_peer_forward(shared, request, &method, after_r, raw_query);
    }

    relay_error_response(404, "not_found", "Unknown relay route")
}

fn handle_relay_health(
    shared: &Arc<(Mutex<RelayState>, Condvar)>,
) -> Response<std::io::Cursor<Vec<u8>>> {
    let (lock, _) = &**shared;
    let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    state.reap_idle_rooms(Instant::now());
    let rooms = state.rooms.len();
    relay_raw_json_response(200, &json!({ "ok": true, "rooms": rooms }))
}

fn handle_relay_room_control(
    shared: &Arc<(Mutex<RelayState>, Condvar)>,
    request: &mut Request,
    method: &str,
    after_rooms: &str,
    raw_query: &str,
) -> Response<std::io::Cursor<Vec<u8>>> {
    let Some((room_code, action_rest)) = after_rooms.split_once('/') else {
        return relay_error_response(404, "not_found", "Unknown relay room route");
    };
    if let Err(error) = validate_relay_room_code(room_code) {
        return relay_cli_error_response(&error);
    }

    if method == "POST" && action_rest == "register" {
        return handle_relay_register(shared, room_code);
    }
    if method == "POST" && action_rest == "unregister" {
        return handle_relay_unregister(shared, request, room_code);
    }
    if method == "GET" && action_rest == "pull" {
        return handle_relay_pull(shared, request, room_code, raw_query);
    }
    if method == "POST"
        && let Some(req_id) = action_rest.strip_prefix("respond/")
        && !req_id.is_empty()
        && !req_id.contains('/')
    {
        return handle_relay_respond(shared, request, room_code, req_id);
    }

    relay_error_response(404, "not_found", "Unknown relay room control endpoint")
}

fn handle_relay_register(
    shared: &Arc<(Mutex<RelayState>, Condvar)>,
    room_code: &str,
) -> Response<std::io::Cursor<Vec<u8>>> {
    let (lock, _) = &**shared;
    let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if state.shutting_down {
        return relay_error_response(503, "relay_shutting_down", "Collab relay is shutting down");
    }
    state.reap_idle_rooms(Instant::now());
    if state.rooms.contains_key(room_code) {
        return relay_error_response(
            409,
            "room_already_registered",
            "Relay room code is already registered",
        );
    }
    if state.rooms.len() >= MAX_RELAY_ROOMS {
        return relay_error_response(
            503,
            "relay_capacity_exceeded",
            "Relay has reached its maximum active room capacity",
        );
    }
    let host_token = RelayHostToken::generate();
    let token_str = host_token.as_str().to_owned();
    state
        .rooms
        .insert(room_code.to_owned(), RoomState::new(host_token));
    relay_ok_response(&json!({
        "room_code": room_code,
        "host_token": token_str,
        "join_path": format!("/r/{room_code}"),
    }))
}

fn handle_relay_unregister(
    shared: &Arc<(Mutex<RelayState>, Condvar)>,
    request: &Request,
    room_code: &str,
) -> Response<std::io::Cursor<Vec<u8>>> {
    let Some(token) = single_header(request, HOST_TOKEN_HEADER) else {
        return relay_error_response(401, "unauthorized", "Valid relay host token required");
    };
    let (lock, cv) = &**shared;
    let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    state.reap_idle_rooms(Instant::now());
    let Some(room) = state.rooms.get(room_code) else {
        return relay_error_response(404, "room_not_found", "Relay room not found");
    };
    if !room.host_token.constant_time_eq(token) {
        return relay_error_response(401, "unauthorized", "Valid relay host token required");
    }
    if let Some(mut removed) = state.rooms.remove(room_code) {
        removed.wake_all_peers_unavailable("Host disconnected from relay room");
    }
    cv.notify_all();
    relay_ok_response(&json!({ "unregistered": true }))
}

fn handle_relay_pull(
    shared: &Arc<(Mutex<RelayState>, Condvar)>,
    request: &Request,
    room_code: &str,
    raw_query: &str,
) -> Response<std::io::Cursor<Vec<u8>>> {
    let Some(token) = single_header(request, HOST_TOKEN_HEADER) else {
        return relay_error_response(401, "unauthorized", "Valid relay host token required");
    };
    let wait_ms = match parse_wait_ms(raw_query) {
        Ok(ms) => ms.min(MAX_RELAY_WAIT_MS),
        Err(error) => return relay_cli_error_response(&error),
    };

    let (lock, cv) = &**shared;
    let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let deadline = Instant::now() + Duration::from_millis(wait_ms);

    loop {
        if state.shutting_down {
            return relay_error_response(
                503,
                "relay_shutting_down",
                "Collab relay is shutting down",
            );
        }
        let now = Instant::now();
        let Some(room) = state.rooms.get_mut(room_code) else {
            return relay_error_response(404, "room_not_found", "Relay room not found");
        };
        if !room.host_token.constant_time_eq(token) {
            return relay_error_response(401, "unauthorized", "Valid relay host token required");
        }
        room.last_activity = now;
        if let Some(pending) = room.queue.pop_front() {
            return relay_ok_response(&json!({ "request": pending }));
        }
        if now >= deadline {
            return relay_ok_response(&json!({ "request": Value::Null }));
        }
        let remaining = deadline.saturating_duration_since(now);
        let (next_state, _) = cv
            .wait_timeout(state, remaining)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state = next_state;
    }
}

fn handle_relay_respond(
    shared: &Arc<(Mutex<RelayState>, Condvar)>,
    request: &mut Request,
    room_code: &str,
    req_id: &str,
) -> Response<std::io::Cursor<Vec<u8>>> {
    let Some(token) = single_header(request, HOST_TOKEN_HEADER).map(str::to_owned) else {
        return relay_error_response(401, "unauthorized", "Valid relay host token required");
    };

    {
        let (lock, _) = &**shared;
        let state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(room) = state.rooms.get(room_code) else {
            return relay_error_response(404, "room_not_found", "Relay room not found");
        };
        if !room.host_token.constant_time_eq(&token) {
            return relay_error_response(401, "unauthorized", "Valid relay host token required");
        }
    }

    let raw_bytes = match read_request_body_bounded(request, MAX_RELAY_JSON_ENVELOPE_BYTES as u64) {
        Ok(bytes) => bytes,
        Err(error) => return relay_cli_error_response(&error),
    };
    let payload: RelayRespondPayload = match serde_json::from_slice(&raw_bytes) {
        Ok(parsed) => parsed,
        Err(error) => {
            return relay_error_response(
                400,
                "invalid_request",
                &format!("Invalid relay response JSON: {error}"),
            );
        }
    };
    if !(100..=599).contains(&payload.status)
        || payload.content_type.is_empty()
        || payload.content_type.chars().any(char::is_control)
    {
        return relay_error_response(
            400,
            "invalid_request",
            "Relay response status or Content-Type is invalid",
        );
    }
    let decoded_body = match base64_decode(&payload.body_base64) {
        Ok(bytes) => bytes,
        Err(error) => return relay_cli_error_response(&error),
    };
    if decoded_body.len() > MAX_RELAY_BODY_BYTES {
        return relay_error_response(
            413,
            "size_limit",
            "Decoded relay response body exceeds maximum allowed size",
        );
    }

    let waiter = {
        let (lock, _) = &**shared;
        let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(room) = state.rooms.get_mut(room_code) else {
            return relay_error_response(404, "room_not_found", "Relay room not found");
        };
        if !room.host_token.constant_time_eq(&token) {
            return relay_error_response(401, "unauthorized", "Valid relay host token required");
        }
        room.last_activity = Instant::now();
        room.waiters.remove(req_id)
    };

    let Some(waiter) = waiter else {
        return relay_error_response(
            404,
            "request_not_found",
            "Pending peer request not found or already timed out",
        );
    };

    let (slot_lock, slot_cv) = &*waiter;
    let mut slot = slot_lock
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *slot = PeerWaitSlot::Ready(DecodedRelayResponse {
        status: payload.status,
        content_type: payload.content_type,
        body: decoded_body,
    });
    slot_cv.notify_one();

    relay_ok_response(&json!({ "delivered": true }))
}

fn handle_relay_peer_forward(
    shared: &Arc<(Mutex<RelayState>, Condvar)>,
    request: &mut Request,
    method: &str,
    after_r: &str,
    raw_query: &str,
) -> Response<std::io::Cursor<Vec<u8>>> {
    let Some((room_code, rest)) = after_r.split_once('/') else {
        return relay_error_response(404, "not_found", "Unknown relay peer path");
    };
    if let Err(error) = validate_relay_room_code(room_code) {
        return relay_cli_error_response(&error);
    }
    let forwarded_path = format!("/{rest}");
    if !forwarded_path.starts_with("/collab/v1/") {
        return relay_error_response(
            404,
            "not_found",
            "Relay only forwards /collab/v1/ endpoints",
        );
    }
    if !matches!(method, "GET" | "POST" | "PUT") {
        return relay_error_response(
            405,
            "method_not_allowed",
            "Relay peer endpoints support GET, POST, and PUT",
        );
    }

    let authorization = match optional_unique_header(request, "Authorization") {
        Ok(value) => value.map(str::to_owned),
        Err(error) => return relay_cli_error_response(&error),
    };
    let content_type = single_header(request, "Content-Type").map(str::to_owned);
    let body_bytes = if matches!(method, "POST" | "PUT") {
        match read_request_body_bounded(request, MAX_RELAY_BODY_BYTES as u64) {
            Ok(bytes) => bytes,
            Err(error) => return relay_cli_error_response(&error),
        }
    } else {
        Vec::new()
    };

    let path_and_query = if raw_query.is_empty() {
        forwarded_path
    } else {
        format!("{forwarded_path}?{raw_query}")
    };
    let req_id = Uuid::new_v4().to_string();
    let pending = PendingRelayRequest {
        req_id: req_id.clone(),
        method: method.to_owned(),
        path_and_query,
        authorization,
        content_type,
        body_base64: base64_encode(&body_bytes),
    };
    let waiter = Arc::new((Mutex::new(PeerWaitSlot::Pending), Condvar::new()));

    {
        let (lock, cv) = &**shared;
        let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.shutting_down {
            return relay_error_response(
                503,
                "relay_shutting_down",
                "Collab relay is shutting down",
            );
        }
        state.reap_idle_rooms(Instant::now());
        let Some(room) = state.rooms.get_mut(room_code) else {
            return relay_error_response(404, "room_not_found", "Relay room not found");
        };
        if room.queue.len() >= MAX_PENDING_PER_ROOM
            || room.waiters.len() >= MAX_PENDING_PER_ROOM * 2
        {
            return relay_error_response(
                429,
                "relay_queue_full",
                "Relay room pending request queue is full",
            );
        }
        room.last_activity = Instant::now();
        room.queue.push_back(pending);
        room.waiters.insert(req_id.clone(), Arc::clone(&waiter));
        cv.notify_one();
    }

    let deadline = Instant::now() + PEER_RESPONSE_TIMEOUT;
    let (slot_lock, slot_cv) = &*waiter;
    let mut slot = slot_lock
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    loop {
        match std::mem::replace(&mut *slot, PeerWaitSlot::Pending) {
            PeerWaitSlot::Ready(resp) => {
                return build_forwarded_response(resp);
            }
            PeerWaitSlot::Unavailable(reason) => {
                return relay_error_response(503, "relay_room_unavailable", &reason);
            }
            PeerWaitSlot::Pending => {
                let now = Instant::now();
                if now >= deadline {
                    drop(slot);
                    cleanup_timed_out_request(shared, room_code, &req_id);
                    return relay_error_response(
                        504,
                        "relay_host_timeout",
                        "Host did not respond to relayed request before timeout",
                    );
                }
                let remaining = deadline.saturating_duration_since(now);
                let (next_slot, _) = slot_cv
                    .wait_timeout(slot, remaining)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                slot = next_slot;
            }
        }
    }
}

fn cleanup_timed_out_request(
    shared: &Arc<(Mutex<RelayState>, Condvar)>,
    room_code: &str,
    req_id: &str,
) {
    let (lock, _) = &**shared;
    let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(room) = state.rooms.get_mut(room_code) {
        room.waiters.remove(req_id);
        room.queue.retain(|item| item.req_id != req_id);
    }
}

fn build_forwarded_response(resp: DecodedRelayResponse) -> Response<std::io::Cursor<Vec<u8>>> {
    let mut response = Response::from_data(resp.body)
        .with_status_code(StatusCode(resp.status))
        .with_header(relay_header("Cache-Control", "no-store"))
        .with_header(relay_header("X-Content-Type-Options", "nosniff"));
    if let Ok(ct) = Header::from_bytes(b"Content-Type", resp.content_type.as_bytes()) {
        response = response.with_header(ct);
    }
    response
}

fn single_header<'a>(request: &'a Request, name: &'static str) -> Option<&'a str> {
    let mut matching = request.headers().iter().filter(|h| h.field.equiv(name));
    let first = matching.next().map(|h| h.value.as_str());
    if matching.next().is_some() {
        return None;
    }
    first
}

fn optional_unique_header<'a>(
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

fn parse_wait_ms(raw_query: &str) -> Result<u64, CliError> {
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

fn read_request_body_bounded(request: &mut Request, maximum: u64) -> Result<Vec<u8>, CliError> {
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

fn relay_ok_response(result: &Value) -> Response<std::io::Cursor<Vec<u8>>> {
    relay_raw_json_response(200, &json!({ "ok": true, "result": result }))
}

fn relay_error_response(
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

fn relay_cli_error_response(error: &CliError) -> Response<std::io::Cursor<Vec<u8>>> {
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

fn relay_raw_json_response(status: u16, body: &Value) -> Response<std::io::Cursor<Vec<u8>>> {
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

/// Outbound host-side relay connector that registers a room on a `CollabRelayServer`
/// or Cloudflare Worker Durable Object and pulls peer requests concurrently across
/// multiple worker threads so long-polls never block parallel edits or asset sync.
pub struct CollabRelayBridge {
    relay_parsed: ParsedHubUrl,
    room_code: String,
    join_path: String,
    host_token: RelayHostToken,
    stop: Arc<AtomicBool>,
    unregistered: AtomicBool,
    workers: Mutex<Vec<JoinHandle<()>>>,
}

impl fmt::Debug for CollabRelayBridge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CollabRelayBridge")
            .field("relay_base_url", &self.relay_parsed.canonical_base)
            .field("room_code", &self.room_code)
            .field("join_path", &self.join_path)
            .field("host_token", &self.host_token)
            .finish()
    }
}

impl CollabRelayBridge {
    pub fn connect(
        relay_base_url: &str,
        room_code: &str,
        server: Arc<CollabServer>,
        workers: usize,
    ) -> Result<Self, CliError> {
        validate_relay_room_code(room_code)?;
        let relay_parsed = ParsedHubUrl::parse(relay_base_url)?;
        let worker_count = workers.clamp(1, MAX_RELAY_BRIDGE_WORKERS);

        let register_path = format!("/relay/v1/rooms/{room_code}/register");
        let resp = send_http_request(
            &relay_parsed,
            &RawRequestOptions {
                method: "POST",
                path_and_query: &register_path,
                authorization: None,
                content_type: Some("application/json"),
                extra_headers: &[],
                body: b"{}",
                max_response_bytes: 64 * 1024,
                connect_timeout: BRIDGE_CONNECT_TIMEOUT,
                io_timeout: BRIDGE_IO_TIMEOUT,
                read_timeout: BRIDGE_IO_TIMEOUT,
            },
        )?;
        let registered: RegisterRoomResult = decode_relay_envelope(resp.status, &resp.body)?;
        if registered.room_code != room_code {
            return Err(CliError::new(
                "relay_protocol",
                "Relay register response room_code did not match requested room",
                json!({}),
            ));
        }
        let host_token = RelayHostToken(registered.host_token);
        let stop = Arc::new(AtomicBool::new(false));
        let mut handles = Vec::with_capacity(worker_count);
        for index in 0..worker_count {
            let worker_parsed = relay_parsed.clone();
            let worker_room = room_code.to_owned();
            let worker_token = host_token.clone();
            let worker_server = Arc::clone(&server);
            let worker_stop = Arc::clone(&stop);
            let handle = thread::Builder::new()
                .name(format!("kiln-collab-relay-bridge-{index}"))
                .spawn(move || {
                    bridge_worker_loop(
                        worker_parsed,
                        worker_room,
                        worker_token,
                        worker_server,
                        worker_stop,
                    );
                })
                .map_err(|error| {
                    CliError::new(
                        "relay_bridge_spawn",
                        error.to_string(),
                        json!({ "worker": index }),
                    )
                })?;
            handles.push(handle);
        }

        Ok(Self {
            relay_parsed,
            room_code: room_code.to_owned(),
            join_path: registered.join_path,
            host_token,
            stop,
            unregistered: AtomicBool::new(false),
            workers: Mutex::new(handles),
        })
    }

    pub fn join_url(&self) -> String {
        format!("{}{}", self.relay_parsed.canonical_base, self.join_path)
    }

    pub fn room_code(&self) -> &str {
        &self.room_code
    }

    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::Release);
        if !self.unregistered.swap(true, Ordering::AcqRel) {
            let unregister_path = format!("/relay/v1/rooms/{}/unregister", self.room_code);
            let extra_headers = vec![(
                HOST_TOKEN_HEADER.to_owned(),
                self.host_token.as_str().to_owned(),
            )];
            let _ = send_http_request(
                &self.relay_parsed,
                &RawRequestOptions {
                    method: "POST",
                    path_and_query: &unregister_path,
                    authorization: None,
                    content_type: Some("application/json"),
                    extra_headers: &extra_headers,
                    body: b"{}",
                    max_response_bytes: 16 * 1024,
                    connect_timeout: BRIDGE_UNREGISTER_TIMEOUT,
                    io_timeout: BRIDGE_UNREGISTER_TIMEOUT,
                    read_timeout: BRIDGE_UNREGISTER_TIMEOUT,
                },
            );
        }
        let handles: Vec<JoinHandle<()>> = {
            let mut guard = self
                .workers
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.drain(..).collect()
        };
        for handle in handles {
            let _ = handle.join();
        }
    }
}

impl Drop for CollabRelayBridge {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn bridge_worker_loop(
    relay_parsed: ParsedHubUrl,
    room_code: String,
    host_token: RelayHostToken,
    server: Arc<CollabServer>,
    stop: Arc<AtomicBool>,
) {
    let pull_path = format!("/relay/v1/rooms/{room_code}/pull?wait_ms={BRIDGE_PULL_WAIT_MS}");
    let auth_headers = vec![(HOST_TOKEN_HEADER.to_owned(), host_token.as_str().to_owned())];
    let pull_timeout = Duration::from_millis(BRIDGE_PULL_WAIT_MS) + Duration::from_secs(10);

    while !stop.load(Ordering::Acquire) {
        let pull_resp = send_http_request(
            &relay_parsed,
            &RawRequestOptions {
                method: "GET",
                path_and_query: &pull_path,
                authorization: None,
                content_type: None,
                extra_headers: &auth_headers,
                body: &[],
                max_response_bytes: MAX_RELAY_JSON_ENVELOPE_BYTES,
                connect_timeout: BRIDGE_CONNECT_TIMEOUT,
                io_timeout: BRIDGE_IO_TIMEOUT,
                read_timeout: pull_timeout,
            },
        );

        let pending = match pull_resp {
            Ok(resp) if resp.status == 200 => {
                match decode_relay_envelope::<PullRoomResult>(resp.status, &resp.body) {
                    Ok(PullRoomResult { request: Some(req) }) => req,
                    Ok(PullRoomResult { request: None }) => continue,
                    Err(_) => {
                        sleep_backoff(&stop);
                        continue;
                    }
                }
            }
            Ok(resp) if matches!(resp.status, 401 | 404 | 503) => {
                if stop.load(Ordering::Acquire) {
                    break;
                }
                sleep_backoff(&stop);
                continue;
            }
            _ => {
                if stop.load(Ordering::Acquire) {
                    break;
                }
                sleep_backoff(&stop);
                continue;
            }
        };

        let (status, content_type, body) = match base64_decode(&pending.body_base64) {
            Ok(raw_body) => server.handle_relayed_request(
                &pending.method,
                &pending.path_and_query,
                pending.authorization.as_deref(),
                &raw_body,
            ),
            Err(_) => (
                400,
                "application/json".to_owned(),
                serde_json::to_vec(&json!({
                    "ok": false,
                    "error": {
                        "code": "invalid_base64",
                        "message": "Relayed request body was not valid base64",
                        "details": {},
                    }
                }))
                .expect("error json encodes"),
            ),
        };

        let payload = RelayRespondPayload {
            status,
            content_type,
            body_base64: base64_encode(&body),
        };
        let Ok(payload_bytes) = serde_json::to_vec(&payload) else {
            continue;
        };
        let respond_path = format!("/relay/v1/rooms/{room_code}/respond/{}", pending.req_id);
        let _ = send_http_request(
            &relay_parsed,
            &RawRequestOptions {
                method: "POST",
                path_and_query: &respond_path,
                authorization: None,
                content_type: Some("application/json"),
                extra_headers: &auth_headers,
                body: &payload_bytes,
                max_response_bytes: 64 * 1024,
                connect_timeout: BRIDGE_CONNECT_TIMEOUT,
                io_timeout: BRIDGE_IO_TIMEOUT,
                read_timeout: BRIDGE_IO_TIMEOUT,
            },
        );
    }
}

fn sleep_backoff(stop: &AtomicBool) {
    for _ in 0..4 {
        if stop.load(Ordering::Acquire) {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn decode_relay_envelope<T: serde::de::DeserializeOwned>(
    status: u16,
    body: &[u8],
) -> Result<T, CliError> {
    if status != 200 {
        if let Ok(value) = serde_json::from_slice::<Value>(body)
            && let Some(err) = value.get("error")
        {
            let code = err
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("relay_error");
            let message = err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Relay request failed");
            let mut details = err.get("details").cloned().unwrap_or_else(|| json!({}));
            if let Some(map) = details.as_object_mut() {
                map.insert("http_status".to_owned(), json!(status));
            }
            return Err(CliError::new(code, message, details));
        }
        return Err(CliError::new(
            "relay_http_error",
            format!("Relay returned HTTP status {status}"),
            json!({ "http_status": status }),
        ));
    }
    let value: Value = serde_json::from_slice(body).map_err(|error| {
        CliError::new(
            "relay_protocol",
            format!("Invalid JSON response from relay: {error}"),
            json!({}),
        )
    })?;
    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(CliError::new(
            "relay_protocol",
            "Relay response returned ok=false",
            json!({}),
        ));
    }
    let result = value.get("result").cloned().ok_or_else(|| {
        CliError::new(
            "relay_protocol",
            "Relay response missing `result` field",
            json!({}),
        )
    })?;
    serde_json::from_value(result).map_err(|error| {
        CliError::new(
            "relay_protocol",
            format!("Unexpected relay result shape: {error}"),
            json!({}),
        )
    })
}
