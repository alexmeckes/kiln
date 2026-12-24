//! Pure-`std::net` NAT-friendly TCP room-code co-op relay broker and host adapter.
//!
//! Both the authoritative host ([`RelayNetworkHost`]) and remote peers
//! ([`NativeNetworkClient::connect_via_relay`]) make outbound `TCP_NODELAY` connections to
//! a reachable [`CoopRelayServer`]. After a tiny JSON room-code handshake, the relay
//! forwards bounded length-prefixed client payloads to the room's host with a 9-byte
//! binary envelope (`[tag: u8][client_id: u64 BE][raw payload]`) without ever inspecting
//! private invitation tickets or simulation state.
use super::transport::{
    MAX_ALLOWED_CONNECTIONS, NativeTransportConfig, NetworkBootstrap, NetworkSessionCore,
    PeerConnection, ReadFrameOutcome, WireResponse, encode_frame, read_frame_blocking,
    write_all_with_timeout, write_response_nonblocking,
};
use super::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::io::{ErrorKind, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

pub use super::transport::MAX_WIRE_FRAME_BYTES;

/// Default maximum simultaneous rooms hosted on one [`CoopRelayServer`].
pub const MAX_RELAY_ROOMS: usize = 64;
/// Default maximum concurrent client peers per room on [`CoopRelayServer`].
pub const MAX_PEERS_PER_ROOM: usize = 16;
/// Hard ceiling on configurable relay rooms.
pub const MAX_ALLOWED_RELAY_ROOMS: usize = 256;
/// Compact binary header overhead on the relay <-> host link (`[tag: u8][client_id: u64 BE]`).
const HOST_ENVELOPE_HEADER_BYTES: usize = 9;
const ENVELOPE_TAG_REQUEST: u8 = 1;
const ENVELOPE_TAG_RESPONSE: u8 = 2;
/// Maximum handshake frame size (4 KiB is plenty for a 16-byte room code).
const MAX_HANDSHAKE_BYTES: usize = 4096;

/// Validate a human-shareable room code: `4..=16` uppercase ASCII `[A-Z0-9-]`,
/// starting and ending with an ASCII alphanumeric character.
pub fn valid_room_code(code: &str) -> bool {
    let bytes = code.as_bytes();
    if !(4..=16).contains(&bytes.len()) {
        return false;
    }
    let is_alnum = |b: u8| b.is_ascii_uppercase() || b.is_ascii_digit();
    if !is_alnum(bytes[0]) || !is_alnum(bytes[bytes.len() - 1]) {
        return false;
    }
    bytes.iter().all(|&b| is_alnum(b) || b == b'-')
}

/// Configuration for [`CoopRelayServer`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelayServerConfig {
    pub bind_addr: SocketAddr,
    pub max_rooms: usize,
    pub max_peers_per_room: usize,
    pub max_frame_bytes: usize,
    pub io_timeout: Duration,
}

impl Default for RelayServerConfig {
    fn default() -> Self {
        Self::new(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
    }
}

impl RelayServerConfig {
    pub fn new(bind_addr: SocketAddr) -> Self {
        Self {
            bind_addr,
            max_rooms: MAX_RELAY_ROOMS,
            max_peers_per_room: MAX_PEERS_PER_ROOM,
            max_frame_bytes: MAX_WIRE_FRAME_BYTES,
            io_timeout: Duration::from_secs(5),
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.max_rooms == 0 || self.max_rooms > MAX_ALLOWED_RELAY_ROOMS {
            return Err(format!(
                "Relay max_rooms must be within 1..={MAX_ALLOWED_RELAY_ROOMS}"
            ));
        }
        if self.max_peers_per_room == 0 || self.max_peers_per_room > MAX_ALLOWED_CONNECTIONS {
            return Err(format!(
                "Relay max_peers_per_room must be within 1..={MAX_ALLOWED_CONNECTIONS}"
            ));
        }
        if self.max_frame_bytes < 1024 || self.max_frame_bytes > MAX_STATE_BYTES {
            return Err(format!(
                "Relay max_frame_bytes must be within 1024..={MAX_STATE_BYTES}"
            ));
        }
        if self.io_timeout.is_zero() {
            return Err("Relay io_timeout must be nonzero".into());
        }
        Ok(())
    }

    fn max_host_envelope_bytes(&self) -> usize {
        self.max_frame_bytes
            .saturating_add(HOST_ENVELOPE_HEADER_BYTES)
    }
}

/// First length-prefixed JSON frame sent by a host or client connecting to [`CoopRelayServer`].
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "role", rename_all = "snake_case", deny_unknown_fields)]
pub enum RelayHandshake {
    RegisterHost { room_code: String },
    JoinRoom { room_code: String },
}

/// Handshake response returned by [`CoopRelayServer`].
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum RelayHandshakeAck {
    HostRegistered { room_code: String },
    Joined { room_code: String, client_id: u64 },
    Error { message: String },
}

/// Multiplexed request/response envelope forwarded between [`CoopRelayServer`] and [`RelayNetworkHost`].
///
/// Custom [`fmt::Debug`] redacts payload contents so private tickets inside serialized
/// client requests never appear in logs.
#[derive(Clone, PartialEq, Eq)]
pub enum RelayHostEnvelope {
    Request { client_id: u64, payload: Vec<u8> },
    Response { client_id: u64, payload: Vec<u8> },
}

impl fmt::Debug for RelayHostEnvelope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Request { client_id, payload } => f
                .debug_struct("Request")
                .field("client_id", client_id)
                .field("payload_bytes", &payload.len())
                .finish(),
            Self::Response { client_id, payload } => f
                .debug_struct("Response")
                .field("client_id", client_id)
                .field("payload_bytes", &payload.len())
                .finish(),
        }
    }
}

impl RelayHostEnvelope {
    pub fn encode_wire(&self, max_payload_bytes: usize) -> Result<Vec<u8>, String> {
        let (tag, client_id, payload) = match self {
            Self::Request { client_id, payload } => (ENVELOPE_TAG_REQUEST, *client_id, payload),
            Self::Response { client_id, payload } => (ENVELOPE_TAG_RESPONSE, *client_id, payload),
        };
        if payload.is_empty() || payload.len() > max_payload_bytes {
            return Err(format!(
                "Relay envelope payload ({} bytes) out of bounds 1..={max_payload_bytes}",
                payload.len()
            ));
        }
        let body_len = HOST_ENVELOPE_HEADER_BYTES + payload.len();
        let len_u32 = u32::try_from(body_len).map_err(|_| "Relay envelope length overflow")?;
        let mut out = Vec::with_capacity(4 + body_len);
        out.extend_from_slice(&len_u32.to_be_bytes());
        out.push(tag);
        out.extend_from_slice(&client_id.to_be_bytes());
        out.extend_from_slice(payload);
        Ok(out)
    }

    pub fn decode_wire(bytes: &[u8], max_payload_bytes: usize) -> Result<Self, String> {
        if bytes.len() <= HOST_ENVELOPE_HEADER_BYTES {
            return Err("Truncated relay host envelope".into());
        }
        let payload_len = bytes.len() - HOST_ENVELOPE_HEADER_BYTES;
        if payload_len > max_payload_bytes {
            return Err(format!(
                "Relay envelope payload ({payload_len} bytes) exceeds {max_payload_bytes} byte limit"
            ));
        }
        let tag = bytes[0];
        let client_id = u64::from_be_bytes(bytes[1..9].try_into().unwrap());
        let payload = bytes[9..].to_vec();
        match tag {
            ENVELOPE_TAG_REQUEST => Ok(Self::Request { client_id, payload }),
            ENVELOPE_TAG_RESPONSE => Ok(Self::Response { client_id, payload }),
            _ => Err("Unknown relay host envelope tag".into()),
        }
    }
}

fn write_ack_nonblocking(
    stream: &mut TcpStream,
    ack: &RelayHandshakeAck,
    timeout: Duration,
) -> Result<(), String> {
    let payload =
        serde_json::to_vec(ack).map_err(|e| format!("Relay handshake ack encode failed: {e}"))?;
    let framed = encode_frame(&payload, MAX_HANDSHAKE_BYTES)?;
    write_all_with_timeout(stream, &framed, timeout)
}

struct PendingHandshake {
    conn: PeerConnection,
    accepted_at: Instant,
}

struct RelayRoom {
    host: PeerConnection,
    clients: BTreeMap<u64, PeerConnection>,
    next_client_id: u64,
}

/// Pure-`std::net` TCP room-code broker forwarding bounded frames between hosts and peers.
pub struct CoopRelayServer {
    listener: TcpListener,
    local_addr: SocketAddr,
    config: RelayServerConfig,
    pending: Vec<PendingHandshake>,
    rooms: BTreeMap<String, RelayRoom>,
}

impl CoopRelayServer {
    pub fn bind(config: RelayServerConfig) -> Result<Self, String> {
        config.validate()?;
        let listener = TcpListener::bind(config.bind_addr)
            .map_err(|e| format!("Failed to bind relay on {}: {e}", config.bind_addr))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("Failed to configure nonblocking relay listener: {e}"))?;
        let local_addr = listener
            .local_addr()
            .map_err(|e| format!("Failed to read relay bound address: {e}"))?;
        Ok(Self {
            listener,
            local_addr,
            config,
            pending: Vec::new(),
            rooms: BTreeMap::new(),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn room_count(&self) -> usize {
        self.rooms.len()
    }

    pub fn peer_count(&self, room_code: &str) -> usize {
        self.rooms.get(room_code).map_or(0, |r| r.clients.len())
    }

    fn max_pending_handshakes(&self) -> usize {
        self.config
            .max_rooms
            .saturating_mul(self.config.max_peers_per_room.saturating_add(1))
            .clamp(32, 1024)
    }

    fn accept_pending(&mut self) -> Result<(), String> {
        let cap = self.max_pending_handshakes();
        loop {
            match self.listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nodelay(true);
                    if self.pending.len() >= cap {
                        let _ = stream.set_nonblocking(true);
                        let _ = write_ack_nonblocking(
                            &mut stream,
                            &RelayHandshakeAck::Error {
                                message: "Relay handshake queue is full".into(),
                            },
                            Duration::from_millis(100),
                        );
                        let _ = stream.shutdown(Shutdown::Write);
                        continue;
                    }
                    if stream.set_nonblocking(true).is_ok() {
                        self.pending.push(PendingHandshake {
                            conn: PeerConnection::new(stream),
                            accepted_at: Instant::now(),
                        });
                    }
                }
                Err(err) if err.kind() == ErrorKind::WouldBlock => break,
                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                Err(err) => return Err(format!("Relay accept failed: {err}")),
            }
        }
        Ok(())
    }

    fn process_handshakes(&mut self) -> usize {
        let mut completed = 0usize;
        let mut idx = 0usize;
        while idx < self.pending.len() {
            if self.pending[idx].accepted_at.elapsed() > self.config.io_timeout {
                let mut expired = self.pending.swap_remove(idx);
                let _ = write_ack_nonblocking(
                    &mut expired.conn.stream,
                    &RelayHandshakeAck::Error {
                        message: "Timed out waiting for relay handshake".into(),
                    },
                    Duration::from_millis(100),
                );
                let _ = expired.conn.stream.shutdown(Shutdown::Write);
                continue;
            }
            let outcome = self.pending[idx]
                .conn
                .poll_frame(MAX_HANDSHAKE_BYTES, self.config.io_timeout);
            match outcome {
                ReadFrameOutcome::Pending => {
                    idx += 1;
                }
                ReadFrameOutcome::Closed => {
                    self.pending.swap_remove(idx);
                }
                ReadFrameOutcome::ProtocolError(message) => {
                    let mut bad = self.pending.swap_remove(idx);
                    let _ = write_ack_nonblocking(
                        &mut bad.conn.stream,
                        &RelayHandshakeAck::Error { message },
                        Duration::from_millis(100),
                    );
                    let _ = bad.conn.stream.shutdown(Shutdown::Write);
                }
                ReadFrameOutcome::Frame(bytes) => {
                    let mut ready = self.pending.swap_remove(idx);
                    completed += 1;
                    match serde_json::from_slice::<RelayHandshake>(&bytes) {
                        Ok(RelayHandshake::RegisterHost { room_code }) => {
                            if !valid_room_code(&room_code) {
                                let _ = write_ack_nonblocking(
                                    &mut ready.conn.stream,
                                    &RelayHandshakeAck::Error {
                                        message: "Invalid room code".into(),
                                    },
                                    Duration::from_millis(100),
                                );
                                let _ = ready.conn.stream.shutdown(Shutdown::Write);
                            } else if self.rooms.contains_key(&room_code) {
                                let _ = write_ack_nonblocking(
                                    &mut ready.conn.stream,
                                    &RelayHandshakeAck::Error {
                                        message: format!(
                                            "Room '{room_code}' is already registered"
                                        ),
                                    },
                                    Duration::from_millis(100),
                                );
                                let _ = ready.conn.stream.shutdown(Shutdown::Write);
                            } else if self.rooms.len() >= self.config.max_rooms {
                                let _ = write_ack_nonblocking(
                                    &mut ready.conn.stream,
                                    &RelayHandshakeAck::Error {
                                        message: "Relay room capacity reached".into(),
                                    },
                                    Duration::from_millis(100),
                                );
                                let _ = ready.conn.stream.shutdown(Shutdown::Write);
                            } else if write_ack_nonblocking(
                                &mut ready.conn.stream,
                                &RelayHandshakeAck::HostRegistered {
                                    room_code: room_code.clone(),
                                },
                                self.config.io_timeout,
                            )
                            .is_ok()
                            {
                                self.rooms.insert(
                                    room_code,
                                    RelayRoom {
                                        host: ready.conn,
                                        clients: BTreeMap::new(),
                                        next_client_id: 1,
                                    },
                                );
                            }
                        }
                        Ok(RelayHandshake::JoinRoom { room_code }) => {
                            if !valid_room_code(&room_code) {
                                let _ = write_ack_nonblocking(
                                    &mut ready.conn.stream,
                                    &RelayHandshakeAck::Error {
                                        message: "Invalid room code".into(),
                                    },
                                    Duration::from_millis(100),
                                );
                                let _ = ready.conn.stream.shutdown(Shutdown::Write);
                            } else if let Some(room) = self.rooms.get_mut(&room_code) {
                                if room.clients.len() >= self.config.max_peers_per_room {
                                    let _ = write_ack_nonblocking(
                                        &mut ready.conn.stream,
                                        &RelayHandshakeAck::Error {
                                            message: "Room peer capacity reached".into(),
                                        },
                                        Duration::from_millis(100),
                                    );
                                    let _ = ready.conn.stream.shutdown(Shutdown::Write);
                                } else {
                                    let client_id = room.next_client_id;
                                    room.next_client_id = room.next_client_id.saturating_add(1);
                                    if write_ack_nonblocking(
                                        &mut ready.conn.stream,
                                        &RelayHandshakeAck::Joined {
                                            room_code,
                                            client_id,
                                        },
                                        self.config.io_timeout,
                                    )
                                    .is_ok()
                                    {
                                        room.clients.insert(client_id, ready.conn);
                                    }
                                }
                            } else {
                                let _ = write_ack_nonblocking(
                                    &mut ready.conn.stream,
                                    &RelayHandshakeAck::Error {
                                        message: format!("Unknown room '{room_code}'"),
                                    },
                                    Duration::from_millis(100),
                                );
                                let _ = ready.conn.stream.shutdown(Shutdown::Write);
                            }
                        }
                        Err(_) => {
                            let _ = write_ack_nonblocking(
                                &mut ready.conn.stream,
                                &RelayHandshakeAck::Error {
                                    message: "Malformed relay handshake".into(),
                                },
                                Duration::from_millis(100),
                            );
                            let _ = ready.conn.stream.shutdown(Shutdown::Write);
                        }
                    }
                }
            }
        }
        completed
    }

    /// Non-blocking accept, handshake, and bounded forwarding across all active rooms.
    pub fn pump_once(&mut self) -> Result<usize, String> {
        self.accept_pending()?;
        let mut activity = self.process_handshakes();
        let max_frame = self.config.max_frame_bytes;
        let max_env = self.config.max_host_envelope_bytes();
        let timeout = self.config.io_timeout;

        let mut dead_rooms = Vec::new();
        for (code, room) in &mut self.rooms {
            let mut room_dead = false;

            // 1. Forward host responses back to their target clients.
            for _ in 0..64 {
                match room.host.poll_frame(max_env, timeout) {
                    ReadFrameOutcome::Pending => break,
                    ReadFrameOutcome::Closed | ReadFrameOutcome::ProtocolError(_) => {
                        room_dead = true;
                        break;
                    }
                    ReadFrameOutcome::Frame(raw) => {
                        activity += 1;
                        match RelayHostEnvelope::decode_wire(&raw, max_frame) {
                            Ok(RelayHostEnvelope::Response { client_id, payload }) => {
                                if let Some(client) = room.clients.get_mut(&client_id) {
                                    let send_ok = encode_frame(&payload, max_frame)
                                        .and_then(|framed| {
                                            write_all_with_timeout(
                                                &mut client.stream,
                                                &framed,
                                                timeout,
                                            )
                                        })
                                        .is_ok();
                                    if !send_ok {
                                        let _ = client.stream.shutdown(Shutdown::Write);
                                        room.clients.remove(&client_id);
                                    }
                                }
                            }
                            _ => {
                                room_dead = true;
                                break;
                            }
                        }
                    }
                }
            }

            if room_dead {
                dead_rooms.push(code.clone());
                continue;
            }

            // 2. Forward client requests to the room's host.
            let mut dropped_clients = Vec::new();
            for (&client_id, client) in &mut room.clients {
                for _ in 0..16 {
                    match client.poll_frame(max_frame, timeout) {
                        ReadFrameOutcome::Pending => break,
                        ReadFrameOutcome::Closed => {
                            dropped_clients.push(client_id);
                            break;
                        }
                        ReadFrameOutcome::ProtocolError(message) => {
                            let _ = write_response_nonblocking(
                                &mut client.stream,
                                &WireResponse::Error { message },
                                max_frame,
                                Duration::from_millis(100),
                            );
                            let _ = client.stream.shutdown(Shutdown::Write);
                            dropped_clients.push(client_id);
                            break;
                        }
                        ReadFrameOutcome::Frame(payload) => {
                            activity += 1;
                            let envelope = RelayHostEnvelope::Request { client_id, payload };
                            let forward_res = envelope.encode_wire(max_frame).and_then(|framed| {
                                write_all_with_timeout(&mut room.host.stream, &framed, timeout)
                            });
                            if forward_res.is_err() {
                                room_dead = true;
                                break;
                            }
                        }
                    }
                }
                if room_dead {
                    break;
                }
            }
            for client_id in dropped_clients {
                room.clients.remove(&client_id);
            }
            if room_dead {
                dead_rooms.push(code.clone());
            }
        }

        for code in dead_rooms {
            if let Some(room) = self.rooms.remove(&code) {
                let _ = room.host.stream.shutdown(Shutdown::Both);
                for (_, client) in room.clients {
                    let _ = client.stream.shutdown(Shutdown::Both);
                }
            }
        }
        Ok(activity)
    }

    /// Run the relay broker loop until `stop` is set.
    pub fn serve_until(mut self, stop: Arc<AtomicBool>) -> Result<(), String> {
        while !stop.load(Ordering::Relaxed) {
            let activity = self.pump_once()?;
            if activity == 0 {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        Ok(())
    }
}

/// Authoritative host connected outbound to a [`CoopRelayServer`] under a room code.
pub struct RelayNetworkHost {
    relay_addr: SocketAddr,
    room_code: String,
    relay: PeerConnection,
    core: NetworkSessionCore,
    config: NativeTransportConfig,
}

impl RelayNetworkHost {
    /// Connect outbound to `relay_addr`, register `room_code`, and serve `network` over the relay.
    pub fn connect(
        relay_addr: SocketAddr,
        room_code: &str,
        network: NetworkServer,
        source: engine_model::Scene,
        seed: u64,
        config: NativeTransportConfig,
    ) -> Result<Self, String> {
        if !valid_room_code(room_code) {
            return Err(
                "Room code must be 4..=16 uppercase ASCII [A-Z0-9-] starting and ending with A-Z/0-9"
                    .into(),
            );
        }
        config.validate()?;
        let core = NetworkSessionCore::new(network, source, seed, config.max_frame_bytes)?;

        let mut stream = TcpStream::connect_timeout(&relay_addr, config.read_timeout)
            .map_err(|e| format!("Failed to connect host to relay {relay_addr}: {e}"))?;
        stream
            .set_nodelay(true)
            .map_err(|e| format!("Failed to enable TCP_NODELAY on relay link: {e}"))?;
        stream
            .set_read_timeout(Some(config.read_timeout))
            .map_err(|e| format!("Failed to set relay read timeout: {e}"))?;
        stream
            .set_write_timeout(Some(config.write_timeout))
            .map_err(|e| format!("Failed to set relay write timeout: {e}"))?;

        let handshake = RelayHandshake::RegisterHost {
            room_code: room_code.to_owned(),
        };
        let payload = serde_json::to_vec(&handshake)
            .map_err(|e| format!("Failed to encode host relay handshake: {e}"))?;
        let framed = encode_frame(&payload, MAX_HANDSHAKE_BYTES)?;
        stream
            .write_all(&framed)
            .map_err(|e| format!("Failed to send host relay handshake: {e}"))?;

        let ack_bytes = read_frame_blocking(&mut stream, MAX_HANDSHAKE_BYTES)?;
        let ack: RelayHandshakeAck = serde_json::from_slice(&ack_bytes)
            .map_err(|e| format!("Failed to decode host relay handshake ack: {e}"))?;
        match ack {
            RelayHandshakeAck::HostRegistered { .. } => {}
            RelayHandshakeAck::Error { message } => return Err(message),
            other => return Err(format!("Unexpected host relay handshake ack: {other:?}")),
        }

        stream
            .set_nonblocking(true)
            .map_err(|e| format!("Failed to configure nonblocking relay host link: {e}"))?;

        Ok(Self {
            relay_addr,
            room_code: room_code.to_owned(),
            relay: PeerConnection::new(stream),
            core,
            config,
        })
    }

    pub fn relay_addr(&self) -> SocketAddr {
        self.relay_addr
    }

    pub fn room_code(&self) -> &str {
        &self.room_code
    }

    pub fn bootstrap(&self) -> &NetworkBootstrap {
        &self.core.bootstrap
    }

    pub fn network(&self) -> &NetworkServer {
        &self.core.network
    }

    pub fn network_mut(&mut self) -> &mut NetworkServer {
        &mut self.core.network
    }

    pub fn hot_reload_scene(&mut self, scene: engine_model::Scene) -> Result<String, String> {
        self.core.hot_reload_scene(scene)
    }

    pub fn set_hot_reload_scene(
        &mut self,
        path: PathBuf,
        poll_interval: Duration,
    ) -> Result<(), String> {
        self.core.set_hot_reload_scene(path, poll_interval)
    }

    pub fn poll_hot_reload_scene(&mut self) -> Result<Option<String>, String> {
        self.core.poll_hot_reload_scene()
    }

    pub fn last_hot_reload_error(&self) -> Option<&str> {
        self.core.last_hot_reload_error()
    }

    /// Service up to `config.max_requests_per_pump` queued client requests from the relay.
    pub fn pump_once(&mut self) -> Result<usize, String> {
        let max_frame = self.config.max_frame_bytes;
        let max_env = max_frame.saturating_add(HOST_ENVELOPE_HEADER_BYTES);
        let mut serviced = 0usize;
        while serviced < self.config.max_requests_per_pump {
            match self.relay.poll_frame(max_env, self.config.read_timeout) {
                ReadFrameOutcome::Pending => break,
                ReadFrameOutcome::Closed => {
                    return Err("Relay connection closed by broker".into());
                }
                ReadFrameOutcome::ProtocolError(message) => {
                    return Err(format!("Relay protocol error: {message}"));
                }
                ReadFrameOutcome::Frame(raw) => {
                    let RelayHostEnvelope::Request { client_id, payload } =
                        RelayHostEnvelope::decode_wire(&raw, max_frame)?
                    else {
                        return Err("Unexpected non-request envelope from relay".into());
                    };
                    let response_payload = self.core.handle_request_payload(&payload, max_frame);
                    let response_env = RelayHostEnvelope::Response {
                        client_id,
                        payload: response_payload,
                    };
                    let framed = response_env.encode_wire(max_frame)?;
                    write_all_with_timeout(
                        &mut self.relay.stream,
                        &framed,
                        self.config.write_timeout,
                    )?;
                    serviced += 1;
                }
            }
        }
        Ok(serviced)
    }

    /// Pump pending relay requests, advance the authoritative simulation 1 fixed tick, and pump again.
    pub fn step_and_pump(&mut self) -> Result<u64, String> {
        self.pump_once()?;
        let tick = self.core.step_tick()?;
        self.pump_once()?;
        Ok(tick)
    }

    /// Run a 60 Hz authoritative loop serving relayed peers until `stop` is set.
    pub fn serve_until(mut self, stop: Arc<AtomicBool>) -> Result<(), String> {
        let dt = Duration::from_nanos(1_000_000_000 / 60);
        let mut next_tick = Instant::now() + dt;
        while !stop.load(Ordering::Relaxed) {
            let now = Instant::now();
            if now.saturating_duration_since(next_tick) > Duration::from_secs(2) {
                return Err(
                    "Relay multiplayer scheduler exceeded 2s backlog; session stopped without discarding ticks"
                        .into(),
                );
            }
            let mut ticks = 0u32;
            while Instant::now() >= next_tick && ticks < 8 && !stop.load(Ordering::Relaxed) {
                self.pump_once()?;
                self.core.step_tick()?;
                next_tick += dt;
                ticks += 1;
            }
            let serviced = self.pump_once()?;
            let _ = self.poll_hot_reload_scene();
            if serviced == 0 {
                let sleep_for = next_tick
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(1));
                if !sleep_for.is_zero() {
                    std::thread::sleep(sleep_for);
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn room_code_validation_enforces_bounds_and_charset() {
        for good in ["ABCD", "COOP-2026", "A1B2-C3D4-E5F6", "1234567890123456"] {
            assert!(valid_room_code(good), "expected valid room code: {good}");
        }
        for bad in [
            "",
            "ABC",
            "12345678901234567",
            "-ABCD",
            "ABCD-",
            "abcd",
            "AB_CD",
            "AB CD",
            "AB/CD",
        ] {
            assert!(!valid_room_code(bad), "expected invalid room code: {bad}");
        }
    }

    #[test]
    fn host_envelope_round_trips_and_redacts_payload_in_debug() {
        let secret = b"secret-ticket-should-never-appear-in-debug";
        let env = RelayHostEnvelope::Request {
            client_id: 7,
            payload: secret.to_vec(),
        };
        let debug = format!("{env:?}");
        assert!(!debug.contains("secret-ticket"));
        assert!(debug.contains("payload_bytes"));

        let framed = env.encode_wire(MAX_WIRE_FRAME_BYTES).unwrap();
        let len = u32::from_be_bytes(framed[..4].try_into().unwrap()) as usize;
        assert_eq!(len, framed.len() - 4);
        let decoded = RelayHostEnvelope::decode_wire(&framed[4..], MAX_WIRE_FRAME_BYTES).unwrap();
        assert_eq!(decoded, env);
    }

    #[test]
    fn relay_server_config_rejects_invalid_bounds() {
        let mut cfg = RelayServerConfig {
            max_rooms: 0,
            ..Default::default()
        };
        assert!(cfg.validate().is_err());
        cfg.max_rooms = MAX_ALLOWED_RELAY_ROOMS + 1;
        assert!(cfg.validate().is_err());
        cfg.max_rooms = 4;
        cfg.max_peers_per_room = 0;
        assert!(cfg.validate().is_err());
        cfg.max_peers_per_room = 4;
        cfg.io_timeout = Duration::ZERO;
        assert!(cfg.validate().is_err());
    }
}
