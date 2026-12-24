//! Outbound host-side relay connector (`CollabRelayBridge`) pulling peer
//! requests across concurrent worker threads and posting responses back.

use super::encoding::{RelayHostToken, base64_decode, base64_encode, validate_relay_room_code};
use super::{
    HOST_TOKEN_HEADER, MAX_RELAY_JSON_ENVELOPE_BYTES, PendingRelayRequest, RelayRespondPayload,
};
use crate::CliError;
use crate::collab::client::{ParsedHubUrl, RawRequestOptions, send_http_request};
use crate::collab::server::CollabServer;
use serde::Deserialize;
use serde_json::{Value, json};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

const MAX_RELAY_BRIDGE_WORKERS: usize = 8;
const BRIDGE_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const BRIDGE_IO_TIMEOUT: Duration = Duration::from_secs(15);
const BRIDGE_PULL_WAIT_MS: u64 = 15_000;
const BRIDGE_UNREGISTER_TIMEOUT: Duration = Duration::from_secs(2);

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
        let host_token = RelayHostToken::from_raw(registered.host_token);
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
