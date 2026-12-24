//! NAT-friendly internet room-code HTTP/HTTPS relay (`CollabRelayServer`) and
//! outbound host connector (`CollabRelayBridge`) with end-to-end opaque Bearer
//! ticket forwarding and zero external dependencies.

mod bridge;
mod encoding;
mod handlers;
mod http;
mod server;

use serde::{Deserialize, Serialize};
use std::fmt;

pub use bridge::CollabRelayBridge;
pub use encoding::{base64_decode, base64_encode, validate_relay_room_code};
pub use server::CollabRelayServer;

pub const MAX_RELAY_ROOMS: usize = 64;
pub const MAX_PENDING_PER_ROOM: usize = 32;
pub const MAX_RELAY_BODY_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_RELAY_WAIT_MS: u64 = 25_000;
pub const ROOM_IDLE_TTL_SECS: u64 = 300;
pub const DEFAULT_RELAY_BRIDGE_WORKERS: usize = 4;

pub(super) const MAX_RELAY_JSON_ENVELOPE_BYTES: usize =
    (MAX_RELAY_BODY_BYTES / 3 + 1) * 4 + 64 * 1024;
pub(super) const HOST_TOKEN_HEADER: &str = "X-Kiln-Relay-Host-Token";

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
pub(super) struct RelayRespondPayload {
    pub(super) status: u16,
    pub(super) content_type: String,
    pub(super) body_base64: String,
}
