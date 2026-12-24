//! Pure-`std::net` non-blocking UDP fast-action transport and NAT room relay.
//!
//! Designed for latency-sensitive multiplayer (fighting, platformers, action,
//! rollback netcode) with zero external crates:
//! - Compact 24-byte big-endian binary header with MTU-safe 1200-byte datagram cap.
//! - Wraparound-safe `u16` sequence numbers and rolling 32-packet ACK bitmask.
//! - Unreliable input/snapshot channels (latest-wins, zero head-of-line blocking).
//! - Bounded reliable control channel (ACK + resend queue) for join/leave/control.
//! - NAT-friendly `UdpRoomRelay` using validated room codes (`4..=16` `[A-Z0-9-]`).
//! - Private invitation tickets are verified in constant time and redacted from
//!   `Debug`, errors, and metrics.

use super::{
    Actions, CompactWorldState, MAX_PEERS, constant_equal, format_hash_prefix_hex,
    is_compact_state_bytes, relay::valid_room_code, valid_peer, valid_session, valid_ticket,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

/// 4-byte protocol magic prefix for engine UDP datagrams.
pub const UDP_MAGIC: [u8; 4] = *b"ENGU";
/// Current UDP wire protocol version.
pub const UDP_PROTOCOL_VERSION: u8 = 1;
/// MTU-safe maximum UDP datagram size in bytes (avoids IPv4/IPv6 fragmentation).
pub const MAX_UDP_PACKET_BYTES: usize = 1200;
/// Fixed binary header size in bytes:
/// `magic(4) + version(1) + channel(1) + seq(2) + ack(2) + ack_bits(4) + peer_token(8) + payload_len(2)`.
pub const UDP_HEADER_BYTES: usize = 24;
/// Maximum payload bytes inside a single MTU-safe UDP datagram.
pub const MAX_UDP_PAYLOAD_BYTES: usize = MAX_UDP_PACKET_BYTES - UDP_HEADER_BYTES;
/// Maximum unacknowledged reliable control packets buffered per peer.
pub const MAX_PENDING_RELIABLE: usize = 64;
/// Maximum datagrams drained per `pump_once` call to prevent spin starvation.
pub const MAX_DATAGRAMS_PER_PUMP: usize = 256;
/// Default resend interval for unacknowledged reliable control packets.
pub const DEFAULT_RESEND_INTERVAL: Duration = Duration::from_millis(75);
/// Default idle peer timeout before the host evicts a disconnected peer.
pub const DEFAULT_PEER_TIMEOUT: Duration = Duration::from_secs(10);
/// Maximum concurrent rooms hosted by a `UdpRoomRelay`.
pub const MAX_UDP_RELAY_ROOMS: usize = 64;
/// Maximum peers (excluding host) per room on a `UdpRoomRelay`.
pub const MAX_UDP_RELAY_PEERS_PER_ROOM: usize = MAX_PEERS;
/// 4-byte protocol magic prefix for `UdpRoomRelay` datagrams.
pub const UDP_RELAY_MAGIC: [u8; 4] = *b"ENGR";
/// Relay framing overhead (`magic(4) + kind(1) + slot(1)`).
pub const UDP_RELAY_HEADER_BYTES: usize = 6;
/// Maximum forwarded payload bytes inside a single MTU-safe relay datagram.
pub const MAX_UDP_RELAY_PAYLOAD_BYTES: usize = MAX_UDP_PACKET_BYTES - UDP_RELAY_HEADER_BYTES;

/// Logical delivery channel encoded in the UDP header.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UdpChannel {
    /// Latest-wins player input datagram; stale packets are dropped without blocking.
    UnreliableInput = 1,
    /// Latest-wins authoritative state snapshot or hash datagram.
    UnreliableSnapshot = 2,
    /// Ordered/deduplicated reliable control channel backed by ACK + resend queue.
    ReliableControl = 3,
    /// Keep-alive and piggybacked ACK carrier.
    Heartbeat = 4,
}

impl UdpChannel {
    pub fn from_u8(byte: u8) -> Result<Self, String> {
        match byte {
            1 => Ok(Self::UnreliableInput),
            2 => Ok(Self::UnreliableSnapshot),
            3 => Ok(Self::ReliableControl),
            4 => Ok(Self::Heartbeat),
            _ => Err(format!("Unknown UDP channel {byte}")),
        }
    }
}

/// Compact 24-byte big-endian UDP datagram header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UdpHeader {
    pub version: u8,
    pub channel: UdpChannel,
    pub seq: u16,
    pub ack: u16,
    pub ack_bits: u32,
    pub peer_token: u64,
    pub payload_len: u16,
}

impl UdpHeader {
    pub fn new(
        channel: UdpChannel,
        seq: u16,
        ack: u16,
        ack_bits: u32,
        peer_token: u64,
        payload_len: u16,
    ) -> Self {
        Self {
            version: UDP_PROTOCOL_VERSION,
            channel,
            seq,
            ack,
            ack_bits,
            peer_token,
            payload_len,
        }
    }
}

/// Encodes a `UdpHeader` and payload into an MTU-safe datagram (`<= 1200` bytes).
pub fn encode_packet(header: UdpHeader, payload: &[u8]) -> Result<Vec<u8>, String> {
    if header.version != UDP_PROTOCOL_VERSION {
        return Err(format!(
            "Unsupported UDP protocol version {}",
            header.version
        ));
    }
    if payload.len() > MAX_UDP_PAYLOAD_BYTES {
        return Err(format!(
            "UDP payload length {} exceeds MTU-safe limit {}",
            payload.len(),
            MAX_UDP_PAYLOAD_BYTES
        ));
    }
    if usize::from(header.payload_len) != payload.len() {
        return Err(format!(
            "UDP header payload_len {} does not match payload slice length {}",
            header.payload_len,
            payload.len()
        ));
    }
    let mut out = Vec::with_capacity(UDP_HEADER_BYTES + payload.len());
    out.extend_from_slice(&UDP_MAGIC);
    out.push(header.version);
    out.push(header.channel as u8);
    out.extend_from_slice(&header.seq.to_be_bytes());
    out.extend_from_slice(&header.ack.to_be_bytes());
    out.extend_from_slice(&header.ack_bits.to_be_bytes());
    out.extend_from_slice(&header.peer_token.to_be_bytes());
    out.extend_from_slice(&header.payload_len.to_be_bytes());
    out.extend_from_slice(payload);
    Ok(out)
}

/// Decodes and strictly validates an MTU-safe UDP datagram (`24..=1200` bytes).
pub fn decode_packet(bytes: &[u8]) -> Result<(UdpHeader, &[u8]), String> {
    if bytes.len() < UDP_HEADER_BYTES {
        return Err(format!(
            "UDP datagram length {} is shorter than header size {}",
            bytes.len(),
            UDP_HEADER_BYTES
        ));
    }
    if bytes.len() > MAX_UDP_PACKET_BYTES {
        return Err(format!(
            "UDP datagram length {} exceeds MTU-safe limit {}",
            bytes.len(),
            MAX_UDP_PACKET_BYTES
        ));
    }
    if bytes[0..4] != UDP_MAGIC {
        return Err("Invalid UDP packet magic".into());
    }
    let version = bytes[4];
    if version != UDP_PROTOCOL_VERSION {
        return Err(format!("Unsupported UDP protocol version {version}"));
    }
    let channel = UdpChannel::from_u8(bytes[5])?;
    let seq = u16::from_be_bytes([bytes[6], bytes[7]]);
    let ack = u16::from_be_bytes([bytes[8], bytes[9]]);
    let ack_bits = u32::from_be_bytes([bytes[10], bytes[11], bytes[12], bytes[13]]);
    let peer_token = u64::from_be_bytes([
        bytes[14], bytes[15], bytes[16], bytes[17], bytes[18], bytes[19], bytes[20], bytes[21],
    ]);
    let payload_len = u16::from_be_bytes([bytes[22], bytes[23]]);
    let expected_len = UDP_HEADER_BYTES + usize::from(payload_len);
    if bytes.len() != expected_len {
        return Err(format!(
            "UDP datagram length {} does not match header payload_len {}",
            bytes.len(),
            payload_len
        ));
    }
    let header = UdpHeader {
        version,
        channel,
        seq,
        ack,
        ack_bits,
        peer_token,
        payload_len,
    };
    Ok((header, &bytes[UDP_HEADER_BYTES..]))
}

/// RFC 1982 wraparound-safe `u16` sequence comparison (`true` when `a` is strictly newer than `b`).
pub fn seq_greater_than(a: u16, b: u16) -> bool {
    a != b && a.wrapping_sub(b) < 32_768
}

/// Returns `Some(distance)` if `newer >= older` in wraparound `u16` space, else `None`.
pub fn seq_distance(newer: u16, older: u16) -> Option<u16> {
    if newer == older {
        Some(0)
    } else if seq_greater_than(newer, older) {
        Some(newer.wrapping_sub(older))
    } else {
        None
    }
}

/// Classification of an inbound packet sequence number relative to `AckTracker`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InboundSeqStatus {
    /// True if `seq` is strictly newer than any sequence previously observed.
    pub is_newest: bool,
    /// True if `seq` was already observed or fell outside the 32-packet rolling history window.
    pub is_duplicate_or_stale: bool,
}

/// Rolling 32-packet ACK state tracker for a single remote UDP peer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AckTracker {
    remote_seq: Option<u16>,
    recv_bits: u32,
}

impl AckTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records an inbound `seq` and updates `(ack, ack_bits)`.
    pub fn observe_inbound(&mut self, seq: u16) -> InboundSeqStatus {
        let Some(latest) = self.remote_seq else {
            self.remote_seq = Some(seq);
            self.recv_bits = 0;
            return InboundSeqStatus {
                is_newest: true,
                is_duplicate_or_stale: false,
            };
        };
        if seq == latest {
            return InboundSeqStatus {
                is_newest: false,
                is_duplicate_or_stale: true,
            };
        }
        if seq_greater_than(seq, latest) {
            let delta = u32::from(seq.wrapping_sub(latest));
            if delta >= 33 {
                self.recv_bits = 0;
            } else {
                let shifted = if delta == 32 {
                    0
                } else {
                    self.recv_bits << delta
                };
                self.recv_bits = shifted | (1u32 << (delta - 1));
            }
            self.remote_seq = Some(seq);
            InboundSeqStatus {
                is_newest: true,
                is_duplicate_or_stale: false,
            }
        } else {
            let delta = u32::from(latest.wrapping_sub(seq));
            if delta <= 32 {
                let mask = 1u32 << (delta - 1);
                let duplicate = (self.recv_bits & mask) != 0;
                self.recv_bits |= mask;
                InboundSeqStatus {
                    is_newest: false,
                    is_duplicate_or_stale: duplicate,
                }
            } else {
                InboundSeqStatus {
                    is_newest: false,
                    is_duplicate_or_stale: true,
                }
            }
        }
    }

    /// Returns `(ack, ack_bits)` to stamp onto outbound packets.
    pub fn ack_fields(&self) -> (u16, u32) {
        (self.remote_seq.unwrap_or(0), self.recv_bits)
    }

    /// Returns `true` if `seq` is acknowledged by `(ack, ack_bits)`.
    pub fn is_acked(seq: u16, ack: u16, ack_bits: u32) -> bool {
        if seq == ack {
            return true;
        }
        if seq_greater_than(ack, seq) {
            let delta = u32::from(ack.wrapping_sub(seq));
            return delta <= 32 && (ack_bits & (1u32 << (delta - 1))) != 0;
        }
        false
    }
}

#[derive(Clone, Debug)]
struct PendingReliable {
    seq: u16,
    payload: Vec<u8>,
    last_sent: Instant,
    attempts: u32,
}

/// Bounded reliable control resend queue (`<= MAX_PENDING_RELIABLE`).
#[derive(Clone, Debug)]
pub struct ReliableQueue {
    pending: VecDeque<PendingReliable>,
    resend_interval: Duration,
    max_pending: usize,
}

impl ReliableQueue {
    pub fn new(resend_interval: Duration) -> Self {
        Self {
            pending: VecDeque::new(),
            resend_interval: resend_interval.max(Duration::from_millis(1)),
            max_pending: MAX_PENDING_RELIABLE,
        }
    }

    pub fn enqueue(&mut self, seq: u16, payload: Vec<u8>, now: Instant) -> Result<(), String> {
        if self.pending.len() >= self.max_pending {
            return Err(format!(
                "Reliable UDP control queue full ({} pending)",
                self.max_pending
            ));
        }
        if payload.len() > MAX_UDP_PAYLOAD_BYTES {
            return Err("Reliable UDP control payload exceeds MTU-safe limit".into());
        }
        self.pending.push_back(PendingReliable {
            seq,
            payload,
            last_sent: now,
            attempts: 1,
        });
        Ok(())
    }

    /// Removes all pending packets acknowledged by `(ack, ack_bits)` and returns how many cleared.
    pub fn process_ack(&mut self, ack: u16, ack_bits: u32) -> usize {
        let before = self.pending.len();
        self.pending
            .retain(|entry| !AckTracker::is_acked(entry.seq, ack, ack_bits));
        before - self.pending.len()
    }

    /// Collects all unacknowledged packets whose resend timer has elapsed.
    pub fn collect_due_resends(&mut self, now: Instant) -> Vec<(u16, Vec<u8>)> {
        let mut due = Vec::new();
        for entry in &mut self.pending {
            if now.saturating_duration_since(entry.last_sent) >= self.resend_interval {
                entry.last_sent = now;
                entry.attempts = entry.attempts.saturating_add(1);
                due.push((entry.seq, entry.payload.clone()));
            }
        }
        due
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }
}

/// Reliable control-plane message carried inside `UdpChannel::ReliableControl`.
///
/// Private invitation tickets are redacted from `Debug` output.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum UdpControlMessage {
    JoinRequest {
        peer: String,
        ticket: String,
    },
    JoinAccepted {
        peer: String,
        peer_token: u64,
        session_id: String,
    },
    JoinRejected {
        reason: String,
    },
    Leave {
        peer: String,
    },
    Custom {
        topic: String,
        body: String,
    },
}

impl fmt::Debug for UdpControlMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::JoinRequest { peer, ticket: _ } => f
                .debug_struct("JoinRequest")
                .field("peer", peer)
                .field("ticket", &"[REDACTED]")
                .finish(),
            Self::JoinAccepted {
                peer,
                peer_token,
                session_id,
            } => f
                .debug_struct("JoinAccepted")
                .field("peer", peer)
                .field("peer_token", peer_token)
                .field("session_id", session_id)
                .finish(),
            Self::JoinRejected { reason } => f
                .debug_struct("JoinRejected")
                .field("reason", reason)
                .finish(),
            Self::Leave { peer } => f.debug_struct("Leave").field("peer", peer).finish(),
            Self::Custom { topic, body } => f
                .debug_struct("Custom")
                .field("topic", topic)
                .field("body", body)
                .finish(),
        }
    }
}

/// Redundant input frame entry bundled inside `UdpInputDatagram` for packet-loss recovery.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UdpInputHistoryEntry {
    pub tick: u64,
    pub actions: Actions,
}

/// Compact unreliable input payload sent over `UdpChannel::UnreliableInput`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UdpInputDatagram {
    pub tick: u64,
    pub actions: Actions,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_inputs: Vec<UdpInputHistoryEntry>,
}

/// Compact unreliable snapshot/hash payload sent over `UdpChannel::UnreliableSnapshot`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UdpSnapshotDatagram {
    pub tick: u64,
    pub state_hash: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub payload: Vec<u8>,
}

impl UdpSnapshotDatagram {
    /// Wraps an already-encoded [`CompactWorldState`] binary packet into a
    /// `UdpSnapshotDatagram` so UDP transport transmits the raw compact binary bytes
    /// with zero JSON inflation (`<= MAX_UDP_PACKET_BYTES = 1,200` bytes on the wire).
    pub fn from_compact_bytes(bytes: Vec<u8>) -> Result<Self, String> {
        if bytes.len() > MAX_UDP_PAYLOAD_BYTES {
            return Err(format!(
                "Compact UDP snapshot payload {} bytes exceeds MTU-safe limit {MAX_UDP_PAYLOAD_BYTES}",
                bytes.len()
            ));
        }
        let (tick, prefix) = CompactWorldState::decode_header(&bytes)?;
        Ok(Self {
            tick,
            state_hash: format_hash_prefix_hex(&prefix),
            payload: bytes,
        })
    }

    /// Returns `true` when this datagram carries a binary [`CompactWorldState`] payload.
    #[inline]
    pub fn is_compact_state(&self) -> bool {
        is_compact_state_bytes(&self.payload)
    }

    /// Returns the raw binary [`CompactWorldState`] bytes if present.
    #[inline]
    pub fn compact_bytes(&self) -> Option<&[u8]> {
        self.is_compact_state().then_some(self.payload.as_slice())
    }

    /// Encodes this snapshot datagram for `UdpChannel::UnreliableSnapshot`:
    /// raw compact binary bytes when carrying [`CompactWorldState`], or JSON otherwise.
    pub fn encode_wire(&self) -> Result<Vec<u8>, String> {
        if self.is_compact_state() {
            if self.payload.len() > MAX_UDP_PAYLOAD_BYTES {
                return Err(format!(
                    "Compact UDP snapshot payload {} bytes exceeds MTU-safe limit {MAX_UDP_PAYLOAD_BYTES}",
                    self.payload.len()
                ));
            }
            return Ok(self.payload.clone());
        }
        serde_json::to_vec(self).map_err(|e| e.to_string())
    }

    /// Decodes a `UdpChannel::UnreliableSnapshot` wire payload (either compact binary
    /// [`CompactWorldState`] or legacy JSON `UdpSnapshotDatagram`).
    pub fn decode_wire(bytes: &[u8]) -> Result<Self, String> {
        if is_compact_state_bytes(bytes) {
            Self::from_compact_bytes(bytes.to_vec())
        } else {
            serde_json::from_slice(bytes).map_err(|e| e.to_string())
        }
    }
}

/// Configuration for `UdpNetworkHost`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UdpTransportConfig {
    pub bind_addr: SocketAddr,
    pub max_peers: usize,
    pub resend_interval: Duration,
    pub peer_timeout: Duration,
}

impl UdpTransportConfig {
    pub fn new(bind_addr: SocketAddr) -> Self {
        Self {
            bind_addr,
            max_peers: MAX_PEERS,
            resend_interval: DEFAULT_RESEND_INTERVAL,
            peer_timeout: DEFAULT_PEER_TIMEOUT,
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.max_peers == 0 || self.max_peers > 64 {
            return Err("UDP max_peers must be within 1..=64".into());
        }
        if self.resend_interval.is_zero() {
            return Err("UDP resend_interval must be nonzero".into());
        }
        if self.peer_timeout.is_zero() {
            return Err("UDP peer_timeout must be nonzero".into());
        }
        Ok(())
    }
}

/// Counters exposed by `UdpNetworkHost` and `UdpNetworkClient`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UdpTransportMetrics {
    pub packets_sent: u64,
    pub packets_received: u64,
    pub reliable_resends: u64,
    pub dropped_stale: u64,
    pub dropped_duplicate: u64,
    pub dropped_malformed: u64,
    pub dropped_unauthorized: u64,
}

struct HostPeerState {
    addr: SocketAddr,
    peer_token: u64,
    next_seq: u16,
    ack_tracker: AckTracker,
    reliable: ReliableQueue,
    latest_input_seq: Option<u16>,
    last_seen: Instant,
}

/// Pure-`std::net` non-blocking authoritative UDP host.
pub struct UdpNetworkHost {
    socket: UdpSocket,
    local_addr: SocketAddr,
    session_id: String,
    tickets: BTreeMap<String, String>,
    config: UdpTransportConfig,
    peers: BTreeMap<String, HostPeerState>,
    addr_to_peer: BTreeMap<SocketAddr, String>,
    token_nonce: u64,
    inbound_inputs: VecDeque<(String, UdpInputDatagram)>,
    inbound_controls: VecDeque<(String, UdpControlMessage)>,
    metrics: UdpTransportMetrics,
}

impl fmt::Debug for UdpNetworkHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let peer_slots: Vec<&str> = self.tickets.keys().map(String::as_str).collect();
        let connected: Vec<&str> = self.peers.keys().map(String::as_str).collect();
        f.debug_struct("UdpNetworkHost")
            .field("local_addr", &self.local_addr)
            .field("session_id", &self.session_id)
            .field("peer_slots", &peer_slots)
            .field("tickets", &"[REDACTED]")
            .field("connected_peers", &connected)
            .field("metrics", &self.metrics)
            .finish()
    }
}

impl UdpNetworkHost {
    /// Binds a non-blocking `UdpSocket` and validates session + peer ticket credentials.
    pub fn bind(
        session_id: String,
        tickets: BTreeMap<String, String>,
        config: UdpTransportConfig,
    ) -> Result<Self, String> {
        config.validate()?;
        if !valid_session(&session_id) {
            return Err("Invalid UDP session identifier".into());
        }
        if tickets.is_empty() || tickets.len() > MAX_PEERS {
            return Err(format!(
                "UDP host requires between 1 and {MAX_PEERS} peer ticket slots"
            ));
        }
        let mut distinct = BTreeSet::new();
        for (peer, ticket) in &tickets {
            if !valid_peer(peer) || !valid_ticket(ticket) {
                return Err(
                    "UDP host peer slots require valid peer names and 32..=256 byte ASCII tickets"
                        .into(),
                );
            }
            if !distinct.insert(ticket.as_str()) {
                return Err("UDP host requires a distinct ticket for every peer".into());
            }
        }
        let socket = UdpSocket::bind(config.bind_addr)
            .map_err(|error| format!("Failed to bind UDP host socket: {error}"))?;
        socket.set_nonblocking(true).map_err(|error| {
            format!("Failed to configure non-blocking UDP host socket: {error}")
        })?;
        let local_addr = socket
            .local_addr()
            .map_err(|error| format!("Failed to inspect UDP host local_addr: {error}"))?;
        Ok(Self {
            socket,
            local_addr,
            session_id,
            tickets,
            config,
            peers: BTreeMap::new(),
            addr_to_peer: BTreeMap::new(),
            token_nonce: 1,
            inbound_inputs: VecDeque::new(),
            inbound_controls: VecDeque::new(),
            metrics: UdpTransportMetrics::default(),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn connected_peers(&self) -> Vec<String> {
        self.peers.keys().cloned().collect()
    }

    pub fn metrics(&self) -> UdpTransportMetrics {
        self.metrics
    }

    pub fn poll_inputs(&mut self) -> Vec<(String, UdpInputDatagram)> {
        self.inbound_inputs.drain(..).collect()
    }

    pub fn poll_controls(&mut self) -> Vec<(String, UdpControlMessage)> {
        self.inbound_controls.drain(..).collect()
    }

    /// Sends an unreliable latest-wins snapshot datagram to one connected peer.
    pub fn send_snapshot(
        &mut self,
        peer: &str,
        snapshot: &UdpSnapshotDatagram,
    ) -> Result<u16, String> {
        let payload = snapshot.encode_wire()?;
        let state = self
            .peers
            .get_mut(peer)
            .ok_or_else(|| format!("UDP peer {peer} is not connected"))?;
        let seq = next_seq(&mut state.next_seq);
        let (ack, ack_bits) = state.ack_tracker.ack_fields();
        let header = UdpHeader::new(
            UdpChannel::UnreliableSnapshot,
            seq,
            ack,
            ack_bits,
            state.peer_token,
            u16::try_from(payload.len())
                .map_err(|_| "UDP snapshot payload too large".to_string())?,
        );
        let packet = encode_packet(header, &payload)?;
        send_nonblocking(&self.socket, &packet, state.addr)?;
        self.metrics.packets_sent += 1;
        Ok(seq)
    }

    /// Sends an encoded [`CompactWorldState`] binary packet directly inside one
    /// MTU-safe `UdpChannel::UnreliableSnapshot` datagram (`<= 1,200` bytes).
    pub fn send_compact_state(&mut self, peer: &str, compact_bytes: &[u8]) -> Result<u16, String> {
        let datagram = UdpSnapshotDatagram::from_compact_bytes(compact_bytes.to_vec())?;
        self.send_snapshot(peer, &datagram)
    }

    /// Broadcasts an unreliable snapshot datagram to all connected peers.
    pub fn broadcast_snapshot(&mut self, snapshot: &UdpSnapshotDatagram) -> Result<usize, String> {
        let peers: Vec<String> = self.peers.keys().cloned().collect();
        let mut sent = 0usize;
        for peer in peers {
            self.send_snapshot(&peer, snapshot)?;
            sent += 1;
        }
        Ok(sent)
    }

    /// Sends a reliable control message to a connected peer, buffered until ACKed.
    pub fn send_control(
        &mut self,
        peer: &str,
        message: &UdpControlMessage,
        now: Instant,
    ) -> Result<u16, String> {
        let payload = serde_json::to_vec(message).map_err(|e| e.to_string())?;
        let state = self
            .peers
            .get_mut(peer)
            .ok_or_else(|| format!("UDP peer {peer} is not connected"))?;
        let seq = next_seq(&mut state.next_seq);
        let (ack, ack_bits) = state.ack_tracker.ack_fields();
        let header = UdpHeader::new(
            UdpChannel::ReliableControl,
            seq,
            ack,
            ack_bits,
            state.peer_token,
            u16::try_from(payload.len())
                .map_err(|_| "UDP control payload too large".to_string())?,
        );
        let packet = encode_packet(header, &payload)?;
        state.reliable.enqueue(seq, payload, now)?;
        send_nonblocking(&self.socket, &packet, state.addr)?;
        self.metrics.packets_sent += 1;
        Ok(seq)
    }

    /// Drains inbound non-blocking UDP datagrams, sends due reliable resends, and evicts timed-out peers.
    pub fn pump_once(&mut self, now: Instant) -> Result<usize, String> {
        let mut buf = [0u8; MAX_UDP_PACKET_BYTES + 1];
        let mut processed = 0usize;
        for _ in 0..MAX_DATAGRAMS_PER_PUMP {
            let (len, from) = match self.socket.recv_from(&mut buf) {
                Ok(pair) => pair,
                Err(error) if is_would_block(&error) => break,
                Err(error) if is_transient_udp_error(&error) => continue,
                Err(error) => return Err(format!("UDP host recv_from failed: {error}")),
            };
            processed += 1;
            self.metrics.packets_received += 1;
            let Ok((header, payload)) = decode_packet(&buf[..len]) else {
                self.metrics.dropped_malformed += 1;
                continue;
            };
            self.handle_packet(from, header, payload, now)?;
        }

        // Resend unacked reliable control packets.
        let peer_names: Vec<String> = self.peers.keys().cloned().collect();
        let mut timed_out = Vec::new();
        for name in peer_names {
            if let Some(state) = self.peers.get_mut(&name) {
                if now.saturating_duration_since(state.last_seen) >= self.config.peer_timeout {
                    timed_out.push(name);
                    continue;
                }
                let due = state.reliable.collect_due_resends(now);
                let (ack, ack_bits) = state.ack_tracker.ack_fields();
                let addr = state.addr;
                let peer_token = state.peer_token;
                for (seq, payload) in due {
                    let header = UdpHeader::new(
                        UdpChannel::ReliableControl,
                        seq,
                        ack,
                        ack_bits,
                        peer_token,
                        payload.len() as u16,
                    );
                    if let Ok(packet) = encode_packet(header, &payload) {
                        let _ = send_nonblocking(&self.socket, &packet, addr);
                        self.metrics.packets_sent += 1;
                        self.metrics.reliable_resends += 1;
                    }
                }
            }
        }
        for name in timed_out {
            if let Some(removed) = self.peers.remove(&name) {
                self.addr_to_peer.remove(&removed.addr);
            }
        }
        Ok(processed)
    }

    fn handle_packet(
        &mut self,
        from: SocketAddr,
        header: UdpHeader,
        payload: &[u8],
        now: Instant,
    ) -> Result<(), String> {
        if header.channel == UdpChannel::ReliableControl
            && let Ok(UdpControlMessage::JoinRequest { peer, ticket }) =
                serde_json::from_slice::<UdpControlMessage>(payload)
        {
            self.handle_join_request(from, header, peer, ticket, now)?;
            return Ok(());
        }

        let Some(peer_name) = self.addr_to_peer.get(&from).cloned() else {
            self.metrics.dropped_unauthorized += 1;
            return Ok(());
        };
        let Some(state) = self.peers.get_mut(&peer_name) else {
            self.metrics.dropped_unauthorized += 1;
            return Ok(());
        };
        if header.peer_token == 0 || header.peer_token != state.peer_token {
            self.metrics.dropped_unauthorized += 1;
            return Ok(());
        }

        state.last_seen = now;
        state.reliable.process_ack(header.ack, header.ack_bits);
        let status = state.ack_tracker.observe_inbound(header.seq);

        match header.channel {
            UdpChannel::UnreliableInput => {
                if let Some(prev) = state.latest_input_seq
                    && !seq_greater_than(header.seq, prev)
                {
                    self.metrics.dropped_stale += 1;
                    return Ok(());
                }
                state.latest_input_seq = Some(header.seq);
                match serde_json::from_slice::<UdpInputDatagram>(payload) {
                    Ok(datagram) => self.inbound_inputs.push_back((peer_name, datagram)),
                    Err(_) => self.metrics.dropped_malformed += 1,
                }
            }
            UdpChannel::UnreliableSnapshot => {
                // Clients do not send authoritative snapshots to the host.
                self.metrics.dropped_malformed += 1;
            }
            UdpChannel::ReliableControl => {
                if status.is_duplicate_or_stale {
                    self.metrics.dropped_duplicate += 1;
                    self.send_ack_heartbeat_to(&peer_name);
                    return Ok(());
                }
                match serde_json::from_slice::<UdpControlMessage>(payload) {
                    Ok(UdpControlMessage::Leave { peer }) if peer == peer_name => {
                        self.send_ack_heartbeat_to(&peer_name);
                        if let Some(removed) = self.peers.remove(&peer_name) {
                            self.addr_to_peer.remove(&removed.addr);
                        }
                        self.inbound_controls
                            .push_back((peer_name, UdpControlMessage::Leave { peer }));
                    }
                    Ok(message) => {
                        self.send_ack_heartbeat_to(&peer_name);
                        self.inbound_controls.push_back((peer_name, message));
                    }
                    Err(_) => self.metrics.dropped_malformed += 1,
                }
            }
            UdpChannel::Heartbeat => {
                // ACK + last_seen already updated above.
            }
        }
        Ok(())
    }

    fn handle_join_request(
        &mut self,
        from: SocketAddr,
        header: UdpHeader,
        peer: String,
        ticket: String,
        now: Instant,
    ) -> Result<(), String> {
        let authorized = self
            .tickets
            .get(&peer)
            .is_some_and(|expected| constant_equal(expected.as_bytes(), ticket.as_bytes()));
        if !authorized {
            self.metrics.dropped_unauthorized += 1;
            let reject = UdpControlMessage::JoinRejected {
                reason: "unauthorized".into(),
            };
            if let Ok(payload) = serde_json::to_vec(&reject)
                && let Ok(packet) = encode_packet(
                    UdpHeader::new(
                        UdpChannel::ReliableControl,
                        1,
                        header.seq,
                        0,
                        0,
                        payload.len() as u16,
                    ),
                    &payload,
                )
            {
                let _ = send_nonblocking(&self.socket, &packet, from);
                self.metrics.packets_sent += 1;
            }
            return Ok(());
        }

        if !self.peers.contains_key(&peer) && self.peers.len() >= self.config.max_peers {
            self.metrics.dropped_unauthorized += 1;
            let reject = UdpControlMessage::JoinRejected {
                reason: "host_full".into(),
            };
            if let Ok(payload) = serde_json::to_vec(&reject)
                && let Ok(packet) = encode_packet(
                    UdpHeader::new(
                        UdpChannel::ReliableControl,
                        1,
                        header.seq,
                        0,
                        0,
                        payload.len() as u16,
                    ),
                    &payload,
                )
            {
                let _ = send_nonblocking(&self.socket, &packet, from);
                self.metrics.packets_sent += 1;
            }
            return Ok(());
        }

        // Reuse existing connection if this is a resent JoinRequest from the same peer.
        let peer_token = if let Some(existing) = self.peers.get_mut(&peer) {
            if existing.addr != from {
                self.addr_to_peer.remove(&existing.addr);
                existing.addr = from;
                self.addr_to_peer.insert(from, peer.clone());
            }
            existing.last_seen = now;
            existing.ack_tracker.observe_inbound(header.seq);
            existing.peer_token
        } else {
            let token = derive_peer_token(&self.session_id, &peer, self.token_nonce);
            self.token_nonce = self.token_nonce.wrapping_add(1).max(1);
            let mut tracker = AckTracker::new();
            tracker.observe_inbound(header.seq);
            self.peers.insert(
                peer.clone(),
                HostPeerState {
                    addr: from,
                    peer_token: token,
                    next_seq: 0,
                    ack_tracker: tracker,
                    reliable: ReliableQueue::new(self.config.resend_interval),
                    latest_input_seq: None,
                    last_seen: now,
                },
            );
            self.addr_to_peer.insert(from, peer.clone());
            token
        };

        let accepted = UdpControlMessage::JoinAccepted {
            peer: peer.clone(),
            peer_token,
            session_id: self.session_id.clone(),
        };
        let _ = self.send_control(&peer, &accepted, now)?;
        Ok(())
    }

    fn send_ack_heartbeat_to(&mut self, peer: &str) {
        if let Some(state) = self.peers.get_mut(peer) {
            let seq = next_seq(&mut state.next_seq);
            let (ack, ack_bits) = state.ack_tracker.ack_fields();
            let header = UdpHeader::new(
                UdpChannel::Heartbeat,
                seq,
                ack,
                ack_bits,
                state.peer_token,
                0,
            );
            if let Ok(packet) = encode_packet(header, &[]) {
                let _ = send_nonblocking(&self.socket, &packet, state.addr);
                self.metrics.packets_sent += 1;
            }
        }
    }
}

/// Pure-`std::net` non-blocking UDP multiplayer client.
#[derive(Debug)]
pub struct UdpNetworkClient {
    socket: UdpSocket,
    local_addr: SocketAddr,
    remote_addr: SocketAddr,
    peer: String,
    peer_token: Option<u64>,
    session_id: Option<String>,
    connected: bool,
    next_seq: u16,
    ack_tracker: AckTracker,
    reliable: ReliableQueue,
    latest_snapshot_seq: Option<u16>,
    inbound_snapshots: VecDeque<UdpSnapshotDatagram>,
    inbound_controls: VecDeque<UdpControlMessage>,
    metrics: UdpTransportMetrics,
}

impl UdpNetworkClient {
    /// Creates a non-blocking UDP client targeting `remote_addr` without storing any ticket.
    pub fn connect(
        remote_addr: SocketAddr,
        peer: String,
        resend_interval: Duration,
    ) -> Result<Self, String> {
        if !valid_peer(&peer) {
            return Err("Invalid UDP peer name".into());
        }
        let bind_ip = match remote_addr.ip() {
            IpAddr::V4(ip) if ip.is_loopback() => IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V4(_) => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            IpAddr::V6(ip) if ip.is_loopback() => IpAddr::V6(Ipv6Addr::LOCALHOST),
            IpAddr::V6(_) => IpAddr::V6(Ipv6Addr::UNSPECIFIED),
        };
        let socket = UdpSocket::bind(SocketAddr::new(bind_ip, 0))
            .map_err(|error| format!("Failed to bind UDP client socket: {error}"))?;
        socket.set_nonblocking(true).map_err(|error| {
            format!("Failed to configure non-blocking UDP client socket: {error}")
        })?;
        let local_addr = socket
            .local_addr()
            .map_err(|error| format!("Failed to inspect UDP client local_addr: {error}"))?;
        Ok(Self {
            socket,
            local_addr,
            remote_addr,
            peer,
            peer_token: None,
            session_id: None,
            connected: false,
            next_seq: 0,
            ack_tracker: AckTracker::new(),
            reliable: ReliableQueue::new(resend_interval),
            latest_snapshot_seq: None,
            inbound_snapshots: VecDeque::new(),
            inbound_controls: VecDeque::new(),
            metrics: UdpTransportMetrics::default(),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn remote_addr(&self) -> SocketAddr {
        self.remote_addr
    }

    pub fn peer(&self) -> &str {
        &self.peer
    }

    pub fn is_connected(&self) -> bool {
        self.connected
    }

    pub fn peer_token(&self) -> Option<u64> {
        self.peer_token
    }

    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    pub fn pending_reliable_len(&self) -> usize {
        self.reliable.pending_len()
    }

    pub fn metrics(&self) -> UdpTransportMetrics {
        self.metrics
    }

    /// Initiates a reliable authenticated join handshake without retaining the ticket in client state.
    pub fn join(&mut self, ticket: &str, now: Instant) -> Result<u16, String> {
        if !valid_ticket(ticket) {
            return Err("Invalid UDP invitation ticket format".into());
        }
        let message = UdpControlMessage::JoinRequest {
            peer: self.peer.clone(),
            ticket: ticket.to_owned(),
        };
        self.send_control(&message, now)
    }

    /// Sends an unreliable latest-wins input datagram to the host.
    pub fn send_input(&mut self, input: &UdpInputDatagram) -> Result<u16, String> {
        let token = self
            .peer_token
            .ok_or_else(|| "UDP client must join before sending inputs".to_string())?;
        let payload = serde_json::to_vec(input).map_err(|e| e.to_string())?;
        let seq = next_seq(&mut self.next_seq);
        let (ack, ack_bits) = self.ack_tracker.ack_fields();
        let header = UdpHeader::new(
            UdpChannel::UnreliableInput,
            seq,
            ack,
            ack_bits,
            token,
            u16::try_from(payload.len()).map_err(|_| "UDP input payload too large".to_string())?,
        );
        let packet = encode_packet(header, &payload)?;
        send_nonblocking(&self.socket, &packet, self.remote_addr)?;
        self.metrics.packets_sent += 1;
        Ok(seq)
    }

    /// Sends a reliable control message backed by the bounded resend queue.
    pub fn send_control(
        &mut self,
        message: &UdpControlMessage,
        now: Instant,
    ) -> Result<u16, String> {
        let payload = serde_json::to_vec(message).map_err(|e| e.to_string())?;
        let seq = next_seq(&mut self.next_seq);
        let (ack, ack_bits) = self.ack_tracker.ack_fields();
        let header = UdpHeader::new(
            UdpChannel::ReliableControl,
            seq,
            ack,
            ack_bits,
            self.peer_token.unwrap_or(0),
            u16::try_from(payload.len())
                .map_err(|_| "UDP control payload too large".to_string())?,
        );
        let packet = encode_packet(header, &payload)?;
        self.reliable.enqueue(seq, payload, now)?;
        send_nonblocking(&self.socket, &packet, self.remote_addr)?;
        self.metrics.packets_sent += 1;
        Ok(seq)
    }

    /// Sends a zero-payload heartbeat carrying current `(ack, ack_bits)`.
    pub fn send_heartbeat(&mut self) -> Result<u16, String> {
        let seq = next_seq(&mut self.next_seq);
        let (ack, ack_bits) = self.ack_tracker.ack_fields();
        let header = UdpHeader::new(
            UdpChannel::Heartbeat,
            seq,
            ack,
            ack_bits,
            self.peer_token.unwrap_or(0),
            0,
        );
        let packet = encode_packet(header, &[])?;
        send_nonblocking(&self.socket, &packet, self.remote_addr)?;
        self.metrics.packets_sent += 1;
        Ok(seq)
    }

    /// Sends a reliable leave notification to the host.
    pub fn leave(&mut self, now: Instant) -> Result<u16, String> {
        let msg = UdpControlMessage::Leave {
            peer: self.peer.clone(),
        };
        let seq = self.send_control(&msg, now)?;
        self.connected = false;
        Ok(seq)
    }

    /// Drains inbound non-blocking datagrams and resends due reliable control messages.
    pub fn pump_once(&mut self, now: Instant) -> Result<usize, String> {
        let mut buf = [0u8; MAX_UDP_PACKET_BYTES + 1];
        let mut processed = 0usize;
        for _ in 0..MAX_DATAGRAMS_PER_PUMP {
            let (len, from) = match self.socket.recv_from(&mut buf) {
                Ok(pair) => pair,
                Err(error) if is_would_block(&error) => break,
                Err(error) if is_transient_udp_error(&error) => continue,
                Err(error) => return Err(format!("UDP client recv_from failed: {error}")),
            };
            if from != self.remote_addr {
                self.metrics.dropped_unauthorized += 1;
                continue;
            }
            processed += 1;
            self.metrics.packets_received += 1;
            let Ok((header, payload)) = decode_packet(&buf[..len]) else {
                self.metrics.dropped_malformed += 1;
                continue;
            };
            self.reliable.process_ack(header.ack, header.ack_bits);
            let status = self.ack_tracker.observe_inbound(header.seq);
            match header.channel {
                UdpChannel::UnreliableSnapshot => {
                    if let Some(expected_token) = self.peer_token
                        && header.peer_token != expected_token
                    {
                        self.metrics.dropped_unauthorized += 1;
                        continue;
                    }
                    if let Some(prev) = self.latest_snapshot_seq
                        && !seq_greater_than(header.seq, prev)
                    {
                        self.metrics.dropped_stale += 1;
                        continue;
                    }
                    self.latest_snapshot_seq = Some(header.seq);
                    match UdpSnapshotDatagram::decode_wire(payload) {
                        Ok(snapshot) => self.inbound_snapshots.push_back(snapshot),
                        Err(_) => self.metrics.dropped_malformed += 1,
                    }
                }
                UdpChannel::ReliableControl => {
                    if status.is_duplicate_or_stale {
                        self.metrics.dropped_duplicate += 1;
                        let _ = self.send_heartbeat();
                        continue;
                    }
                    match serde_json::from_slice::<UdpControlMessage>(payload) {
                        Ok(UdpControlMessage::JoinAccepted {
                            peer,
                            peer_token,
                            session_id,
                        }) => {
                            if peer == self.peer && peer_token != 0 {
                                self.peer_token = Some(peer_token);
                                self.session_id = Some(session_id.clone());
                                self.connected = true;
                                let _ = self.send_heartbeat();
                                self.inbound_controls
                                    .push_back(UdpControlMessage::JoinAccepted {
                                        peer,
                                        peer_token,
                                        session_id,
                                    });
                            } else {
                                self.metrics.dropped_malformed += 1;
                            }
                        }
                        Ok(UdpControlMessage::JoinRejected { reason }) => {
                            self.connected = false;
                            self.inbound_controls
                                .push_back(UdpControlMessage::JoinRejected { reason });
                        }
                        Ok(message) => {
                            let _ = self.send_heartbeat();
                            self.inbound_controls.push_back(message);
                        }
                        Err(_) => self.metrics.dropped_malformed += 1,
                    }
                }
                UdpChannel::Heartbeat => {}
                UdpChannel::UnreliableInput => {
                    self.metrics.dropped_malformed += 1;
                }
            }
        }

        let due = self.reliable.collect_due_resends(now);
        let (ack, ack_bits) = self.ack_tracker.ack_fields();
        let peer_token = self.peer_token.unwrap_or(0);
        for (seq, payload) in due {
            let header = UdpHeader::new(
                UdpChannel::ReliableControl,
                seq,
                ack,
                ack_bits,
                peer_token,
                payload.len() as u16,
            );
            if let Ok(packet) = encode_packet(header, &payload) {
                let _ = send_nonblocking(&self.socket, &packet, self.remote_addr);
                self.metrics.packets_sent += 1;
                self.metrics.reliable_resends += 1;
            }
        }
        Ok(processed)
    }

    pub fn take_snapshots(&mut self) -> Vec<UdpSnapshotDatagram> {
        self.inbound_snapshots.drain(..).collect()
    }

    pub fn take_controls(&mut self) -> Vec<UdpControlMessage> {
        self.inbound_controls.drain(..).collect()
    }
}

/// Relay packet opcodes for `UdpRoomRelay`.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UdpRelayKind {
    RegisterHost = 0x01,
    JoinRoom = 0x02,
    UnregisterHost = 0x03,
    ForwardToHost = 0x04,
    ForwardToPeer = 0x05,
    BroadcastRoom = 0x06,
    HostRegistered = 0x81,
    PeerJoined = 0x82,
    HostPeerNotice = 0x83,
    Error = 0xFF,
}

impl UdpRelayKind {
    pub fn from_u8(byte: u8) -> Result<Self, String> {
        match byte {
            0x01 => Ok(Self::RegisterHost),
            0x02 => Ok(Self::JoinRoom),
            0x03 => Ok(Self::UnregisterHost),
            0x04 => Ok(Self::ForwardToHost),
            0x05 => Ok(Self::ForwardToPeer),
            0x06 => Ok(Self::BroadcastRoom),
            0x81 => Ok(Self::HostRegistered),
            0x82 => Ok(Self::PeerJoined),
            0x83 => Ok(Self::HostPeerNotice),
            0xFF => Ok(Self::Error),
            _ => Err(format!("Unknown UDP relay kind 0x{byte:02x}")),
        }
    }
}

/// Encodes a `UdpRoomRelay` datagram (`<= MAX_UDP_PACKET_BYTES`).
pub fn encode_relay_datagram(
    kind: UdpRelayKind,
    slot: u8,
    payload: &[u8],
) -> Result<Vec<u8>, String> {
    if payload.len() > MAX_UDP_RELAY_PAYLOAD_BYTES {
        return Err(format!(
            "UDP relay payload length {} exceeds limit {}",
            payload.len(),
            MAX_UDP_RELAY_PAYLOAD_BYTES
        ));
    }
    let mut out = Vec::with_capacity(UDP_RELAY_HEADER_BYTES + payload.len());
    out.extend_from_slice(&UDP_RELAY_MAGIC);
    out.push(kind as u8);
    out.push(slot);
    out.extend_from_slice(payload);
    Ok(out)
}

/// Decodes a `UdpRoomRelay` datagram.
pub fn decode_relay_datagram(bytes: &[u8]) -> Result<(UdpRelayKind, u8, &[u8]), String> {
    if bytes.len() < UDP_RELAY_HEADER_BYTES || bytes.len() > MAX_UDP_PACKET_BYTES {
        return Err("Invalid UDP relay datagram length".into());
    }
    if bytes[0..4] != UDP_RELAY_MAGIC {
        return Err("Invalid UDP relay magic".into());
    }
    let kind = UdpRelayKind::from_u8(bytes[4])?;
    Ok((kind, bytes[5], &bytes[UDP_RELAY_HEADER_BYTES..]))
}

/// Configuration for `UdpRoomRelay`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UdpRoomRelayConfig {
    pub bind_addr: SocketAddr,
    pub max_rooms: usize,
    pub max_peers_per_room: usize,
    pub room_timeout: Duration,
}

impl UdpRoomRelayConfig {
    pub fn new(bind_addr: SocketAddr) -> Self {
        Self {
            bind_addr,
            max_rooms: MAX_UDP_RELAY_ROOMS,
            max_peers_per_room: MAX_UDP_RELAY_PEERS_PER_ROOM,
            room_timeout: Duration::from_secs(60),
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.max_rooms == 0 || self.max_rooms > MAX_UDP_RELAY_ROOMS {
            return Err("UDP relay max_rooms must be within 1..=64".into());
        }
        if self.max_peers_per_room == 0 || self.max_peers_per_room > MAX_UDP_RELAY_PEERS_PER_ROOM {
            return Err(format!(
                "UDP relay max_peers_per_room must be within 1..={MAX_UDP_RELAY_PEERS_PER_ROOM}"
            ));
        }
        if self.room_timeout.is_zero() {
            return Err("UDP relay room_timeout must be nonzero".into());
        }
        Ok(())
    }
}

struct RelayRoom {
    host_addr: SocketAddr,
    peers: BTreeMap<u8, SocketAddr>,
    next_slot: u8,
    last_activity: Instant,
}

/// NAT-friendly pure-`std::net` UDP room-code relay broker.
///
/// Hosts register a room code (`4..=16` `[A-Z0-9-]`), peers join by room code
/// and receive a `1..=16` slot ID, and the broker forwards opaque MTU-safe
/// datagrams between host and peers (or broadcasts peer-to-peer across the room)
/// without inspecting invitation tickets or game payloads.
#[derive(Debug)]
pub struct UdpRoomRelay {
    socket: UdpSocket,
    local_addr: SocketAddr,
    config: UdpRoomRelayConfig,
    rooms: BTreeMap<String, RelayRoom>,
    addr_to_room: BTreeMap<SocketAddr, (String, u8)>,
    forwarded_packets: u64,
    dropped_packets: u64,
}

impl fmt::Debug for RelayRoom {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RelayRoom")
            .field("host_addr", &self.host_addr)
            .field("peer_count", &self.peers.len())
            .finish()
    }
}

impl UdpRoomRelay {
    pub fn bind(config: UdpRoomRelayConfig) -> Result<Self, String> {
        config.validate()?;
        let socket = UdpSocket::bind(config.bind_addr)
            .map_err(|error| format!("Failed to bind UDP room relay socket: {error}"))?;
        socket.set_nonblocking(true).map_err(|error| {
            format!("Failed to configure non-blocking UDP relay socket: {error}")
        })?;
        let local_addr = socket
            .local_addr()
            .map_err(|error| format!("Failed to inspect UDP relay local_addr: {error}"))?;
        Ok(Self {
            socket,
            local_addr,
            config,
            rooms: BTreeMap::new(),
            addr_to_room: BTreeMap::new(),
            forwarded_packets: 0,
            dropped_packets: 0,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn active_rooms(&self) -> usize {
        self.rooms.len()
    }

    pub fn forwarded_packets(&self) -> u64 {
        self.forwarded_packets
    }

    pub fn dropped_packets(&self) -> u64 {
        self.dropped_packets
    }

    /// Drains non-blocking relay datagrams, routes packets by room/slot, and evicts idle rooms.
    pub fn pump_once(&mut self, now: Instant) -> Result<usize, String> {
        let mut buf = [0u8; MAX_UDP_PACKET_BYTES + 1];
        let mut processed = 0usize;
        for _ in 0..MAX_DATAGRAMS_PER_PUMP {
            let (len, from) = match self.socket.recv_from(&mut buf) {
                Ok(pair) => pair,
                Err(error) if is_would_block(&error) => break,
                Err(error) if is_transient_udp_error(&error) => continue,
                Err(error) => return Err(format!("UDP room relay recv_from failed: {error}")),
            };
            processed += 1;
            let Ok((kind, slot, payload)) = decode_relay_datagram(&buf[..len]) else {
                self.dropped_packets += 1;
                continue;
            };
            self.handle_relay_datagram(from, kind, slot, payload, now);
        }

        // Evict idle rooms.
        let expired: Vec<String> = self
            .rooms
            .iter()
            .filter(|(_, room)| {
                now.saturating_duration_since(room.last_activity) >= self.config.room_timeout
            })
            .map(|(code, _)| code.clone())
            .collect();
        for code in expired {
            self.remove_room(&code);
        }
        Ok(processed)
    }

    fn handle_relay_datagram(
        &mut self,
        from: SocketAddr,
        kind: UdpRelayKind,
        slot: u8,
        payload: &[u8],
        now: Instant,
    ) {
        match kind {
            UdpRelayKind::RegisterHost => {
                let Ok(code) = std::str::from_utf8(payload) else {
                    self.send_relay_error(from, "invalid_room_code");
                    return;
                };
                if !valid_room_code(code) {
                    self.send_relay_error(from, "invalid_room_code");
                    return;
                }
                if self.rooms.contains_key(code) {
                    self.send_relay_error(from, "room_exists");
                    return;
                }
                if self.rooms.len() >= self.config.max_rooms {
                    self.send_relay_error(from, "relay_full");
                    return;
                }
                self.rooms.insert(
                    code.to_owned(),
                    RelayRoom {
                        host_addr: from,
                        peers: BTreeMap::new(),
                        next_slot: 1,
                        last_activity: now,
                    },
                );
                self.addr_to_room.insert(from, (code.to_owned(), 0));
                if let Ok(reply) =
                    encode_relay_datagram(UdpRelayKind::HostRegistered, 0, code.as_bytes())
                {
                    let _ = send_nonblocking(&self.socket, &reply, from);
                }
            }
            UdpRelayKind::JoinRoom => {
                let Ok(code) = std::str::from_utf8(payload) else {
                    self.send_relay_error(from, "invalid_room_code");
                    return;
                };
                if !valid_room_code(code) {
                    self.send_relay_error(from, "invalid_room_code");
                    return;
                }
                let Some(room) = self.rooms.get_mut(code) else {
                    self.send_relay_error(from, "room_not_found");
                    return;
                };
                if room.peers.len() >= self.config.max_peers_per_room {
                    self.send_relay_error(from, "room_full");
                    return;
                }
                let assigned = if let Some((&existing_slot, _)) =
                    room.peers.iter().find(|(_, addr)| **addr == from)
                {
                    existing_slot
                } else {
                    let mut candidate = room.next_slot.max(1);
                    while room.peers.contains_key(&candidate) {
                        candidate = candidate.wrapping_add(1).max(1);
                    }
                    room.next_slot = candidate.wrapping_add(1).max(1);
                    room.peers.insert(candidate, from);
                    candidate
                };
                room.last_activity = now;
                let host_addr = room.host_addr;
                self.addr_to_room.insert(from, (code.to_owned(), assigned));
                if let Ok(reply) =
                    encode_relay_datagram(UdpRelayKind::PeerJoined, assigned, code.as_bytes())
                {
                    let _ = send_nonblocking(&self.socket, &reply, from);
                }
                if let Ok(notice) =
                    encode_relay_datagram(UdpRelayKind::HostPeerNotice, assigned, code.as_bytes())
                {
                    let _ = send_nonblocking(&self.socket, &notice, host_addr);
                }
            }
            UdpRelayKind::UnregisterHost => {
                if let Some((code, sender_slot)) = self.addr_to_room.get(&from).cloned()
                    && sender_slot == 0
                {
                    self.remove_room(&code);
                } else {
                    self.dropped_packets += 1;
                }
            }
            UdpRelayKind::ForwardToHost => {
                let Some((code, sender_slot)) = self.addr_to_room.get(&from).cloned() else {
                    self.dropped_packets += 1;
                    return;
                };
                if sender_slot == 0 {
                    self.dropped_packets += 1;
                    return;
                }
                if let Some(room) = self.rooms.get_mut(&code) {
                    room.last_activity = now;
                    if let Ok(out) =
                        encode_relay_datagram(UdpRelayKind::ForwardToHost, sender_slot, payload)
                        && send_nonblocking(&self.socket, &out, room.host_addr).is_ok()
                    {
                        self.forwarded_packets += 1;
                    }
                }
            }
            UdpRelayKind::ForwardToPeer => {
                let Some((code, sender_slot)) = self.addr_to_room.get(&from).cloned() else {
                    self.dropped_packets += 1;
                    return;
                };
                if sender_slot != 0 {
                    self.dropped_packets += 1;
                    return;
                }
                if let Some(room) = self.rooms.get_mut(&code) {
                    room.last_activity = now;
                    if let Some(&peer_addr) = room.peers.get(&slot)
                        && let Ok(out) =
                            encode_relay_datagram(UdpRelayKind::ForwardToPeer, 0, payload)
                        && send_nonblocking(&self.socket, &out, peer_addr).is_ok()
                    {
                        self.forwarded_packets += 1;
                    } else {
                        self.dropped_packets += 1;
                    }
                }
            }
            UdpRelayKind::BroadcastRoom => {
                let Some((code, sender_slot)) = self.addr_to_room.get(&from).cloned() else {
                    self.dropped_packets += 1;
                    return;
                };
                if let Some(room) = self.rooms.get_mut(&code) {
                    room.last_activity = now;
                    let Ok(out) =
                        encode_relay_datagram(UdpRelayKind::BroadcastRoom, sender_slot, payload)
                    else {
                        self.dropped_packets += 1;
                        return;
                    };
                    if sender_slot != 0
                        && send_nonblocking(&self.socket, &out, room.host_addr).is_ok()
                    {
                        self.forwarded_packets += 1;
                    }
                    for (&peer_slot, &peer_addr) in &room.peers {
                        if peer_slot != sender_slot
                            && send_nonblocking(&self.socket, &out, peer_addr).is_ok()
                        {
                            self.forwarded_packets += 1;
                        }
                    }
                }
            }
            _ => {
                self.dropped_packets += 1;
            }
        }
    }

    fn send_relay_error(&mut self, to: SocketAddr, code: &str) {
        self.dropped_packets += 1;
        if let Ok(packet) = encode_relay_datagram(UdpRelayKind::Error, 0, code.as_bytes()) {
            let _ = send_nonblocking(&self.socket, &packet, to);
        }
    }

    fn remove_room(&mut self, code: &str) {
        if let Some(room) = self.rooms.remove(code) {
            self.addr_to_room.remove(&room.host_addr);
            for addr in room.peers.values() {
                self.addr_to_room.remove(addr);
            }
        }
    }
}

fn next_seq(counter: &mut u16) -> u16 {
    *counter = counter.wrapping_add(1);
    if *counter == 0 {
        *counter = 1;
    }
    *counter
}

fn derive_peer_token(session_id: &str, peer: &str, nonce: u64) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in session_id
        .as_bytes()
        .iter()
        .chain(b":")
        .chain(peer.as_bytes())
        .chain(&nonce.to_be_bytes())
    {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    if hash == 0 { 1 } else { hash }
}

fn is_would_block(error: &std::io::Error) -> bool {
    error.kind() == ErrorKind::WouldBlock
}

fn is_transient_udp_error(error: &std::io::Error) -> bool {
    // On Windows, ICMP Port Unreachable surfaces as WSAECONNRESET (10054) on UDP recv_from.
    matches!(
        error.kind(),
        ErrorKind::ConnectionReset | ErrorKind::Interrupted
    )
}

fn send_nonblocking(socket: &UdpSocket, packet: &[u8], addr: SocketAddr) -> Result<(), String> {
    match socket.send_to(packet, addr) {
        Ok(sent) if sent == packet.len() => Ok(()),
        Ok(sent) => Err(format!(
            "Short UDP datagram send: wrote {sent} of {} bytes",
            packet.len()
        )),
        Err(error) if is_would_block(&error) => Ok(()),
        Err(error) => Err(format!("UDP send_to failed: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ticket(tag: &str) -> String {
        format!("udp_secret_ticket_{tag}_0123456789abcdef0123456789")
    }

    #[test]
    fn udp_header_roundtrip_and_malformed_rejection() {
        let payload = b"hello-udp-fast-action";
        let header = UdpHeader::new(
            UdpChannel::UnreliableInput,
            42,
            41,
            0b1010_0101,
            0x1122_3344_5566_7788,
            payload.len() as u16,
        );
        let wire = encode_packet(header, payload).unwrap();
        assert_eq!(wire.len(), UDP_HEADER_BYTES + payload.len());
        let (decoded, decoded_payload) = decode_packet(&wire).unwrap();
        assert_eq!(decoded, header);
        assert_eq!(decoded_payload, payload);

        // Wrong magic rejected.
        let mut bad_magic = wire.clone();
        bad_magic[0] = b'X';
        assert!(decode_packet(&bad_magic).is_err());

        // Wrong version rejected.
        let mut bad_ver = wire.clone();
        bad_ver[4] = 99;
        assert!(decode_packet(&bad_ver).is_err());

        // Unknown channel rejected.
        let mut bad_chan = wire.clone();
        bad_chan[5] = 77;
        assert!(decode_packet(&bad_chan).is_err());

        // Length mismatch rejected.
        let mut truncated = wire.clone();
        truncated.pop();
        assert!(decode_packet(&truncated).is_err());

        // Oversized payload > MTU-safe 1200-byte total rejected.
        let oversized = vec![0xAA; MAX_UDP_PAYLOAD_BYTES + 1];
        assert!(
            encode_packet(
                UdpHeader::new(
                    UdpChannel::UnreliableSnapshot,
                    1,
                    0,
                    0,
                    1,
                    oversized.len() as u16,
                ),
                &oversized,
            )
            .is_err()
        );
    }

    #[test]
    fn seq_wraparound_and_ack_bitmask_handle_u16_boundary() {
        assert!(seq_greater_than(1, 0));
        assert!(seq_greater_than(0, 65_535));
        assert!(seq_greater_than(5, 65_530));
        assert!(!seq_greater_than(65_535, 0));
        assert!(!seq_greater_than(42, 42));
        assert_eq!(seq_distance(2, 65_534), Some(4));
        assert_eq!(seq_distance(65_534, 2), None);

        let mut tracker = AckTracker::new();
        assert_eq!(
            tracker.observe_inbound(65_534),
            InboundSeqStatus {
                is_newest: true,
                is_duplicate_or_stale: false
            }
        );
        // Skip 65_535 and 0, receive 1.
        assert_eq!(
            tracker.observe_inbound(1),
            InboundSeqStatus {
                is_newest: true,
                is_duplicate_or_stale: false
            }
        );
        let (ack, bits) = tracker.ack_fields();
        assert_eq!(ack, 1);
        assert!(AckTracker::is_acked(1, ack, bits));
        assert!(!AckTracker::is_acked(0, ack, bits));
        assert!(!AckTracker::is_acked(65_535, ack, bits));
        assert!(AckTracker::is_acked(65_534, ack, bits));

        // Receive out-of-order 65_535 -> not newest, not duplicate.
        assert_eq!(
            tracker.observe_inbound(65_535),
            InboundSeqStatus {
                is_newest: false,
                is_duplicate_or_stale: false
            }
        );
        let (ack, bits) = tracker.ack_fields();
        assert!(AckTracker::is_acked(65_535, ack, bits));

        // Duplicate 65_535 is detected.
        assert_eq!(
            tracker.observe_inbound(65_535),
            InboundSeqStatus {
                is_newest: false,
                is_duplicate_or_stale: true
            }
        );
    }

    #[test]
    fn reliable_queue_acks_resends_and_enforces_bound() {
        let start = Instant::now();
        let mut queue = ReliableQueue::new(Duration::from_millis(50));
        queue.enqueue(10, b"a".to_vec(), start).unwrap();
        queue.enqueue(11, b"b".to_vec(), start).unwrap();
        queue.enqueue(12, b"c".to_vec(), start).unwrap();
        assert_eq!(queue.pending_len(), 3);

        // Not due yet at +20ms.
        assert!(
            queue
                .collect_due_resends(start + Duration::from_millis(20))
                .is_empty()
        );
        // Due at +50ms.
        let due = queue.collect_due_resends(start + Duration::from_millis(50));
        assert_eq!(due.len(), 3);

        // ACK seq=12 and bit 1 (seq=10), leaving seq=11 pending.
        let cleared = queue.process_ack(12, 1u32 << 1);
        assert_eq!(cleared, 2);
        assert_eq!(queue.pending_len(), 1);
        let remaining = queue.collect_due_resends(start + Duration::from_millis(100));
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].0, 11);

        // Fill up to MAX_PENDING_RELIABLE and verify bounded overflow rejection.
        let mut bounded = ReliableQueue::new(Duration::from_millis(50));
        for i in 0..MAX_PENDING_RELIABLE {
            bounded.enqueue(i as u16 + 1, b"x".to_vec(), start).unwrap();
        }
        assert!(bounded.enqueue(999, b"overflow".to_vec(), start).is_err());
    }

    #[test]
    fn tickets_are_redacted_in_debug_for_messages_and_host() {
        let secret = ticket("alice");
        let msg = UdpControlMessage::JoinRequest {
            peer: "alice".into(),
            ticket: secret.clone(),
        };
        let debug_msg = format!("{msg:?}");
        assert!(debug_msg.contains("[REDACTED]"));
        assert!(!debug_msg.contains(&secret));

        let host = UdpNetworkHost::bind(
            "udp-redact-session".into(),
            BTreeMap::from([("alice".into(), secret.clone())]),
            UdpTransportConfig::new(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)),
        )
        .unwrap();
        let debug_host = format!("{host:?}");
        assert!(debug_host.contains("[REDACTED]"));
        assert!(!debug_host.contains(&secret));
    }

    #[test]
    fn live_loopback_host_and_client_exchange_reliable_control_and_unreliable_inputs() {
        let alice_ticket = ticket("alice");
        let mut host = UdpNetworkHost::bind(
            "udp-live-session".into(),
            BTreeMap::from([("alice".into(), alice_ticket.clone())]),
            UdpTransportConfig::new(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)),
        )
        .unwrap();
        let mut client =
            UdpNetworkClient::connect(host.local_addr(), "alice".into(), Duration::from_millis(25))
                .unwrap();

        let t0 = Instant::now();
        client.join(&alice_ticket, t0).unwrap();

        // Pump host & client until handshake completes and ACKs settle.
        for step in 0..20 {
            let now = t0 + Duration::from_millis(step * 10);
            host.pump_once(now).unwrap();
            client.pump_once(now).unwrap();
            if client.is_connected() && client.pending_reliable_len() == 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(client.is_connected());
        assert_eq!(client.session_id(), Some("udp-live-session"));
        assert_eq!(host.connected_peers(), vec!["alice".to_string()]);
        assert_eq!(client.pending_reliable_len(), 0);

        // Send unreliable inputs and unreliable snapshot.
        let input = UdpInputDatagram {
            tick: 7,
            actions: BTreeMap::from([("move_x".into(), 1.0)]),
            recent_inputs: Vec::new(),
        };
        client.send_input(&input).unwrap();
        let mut got_input = Vec::new();
        for _ in 0..10 {
            host.pump_once(Instant::now()).unwrap();
            got_input.extend(host.poll_inputs());
            if !got_input.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(got_input, vec![("alice".to_string(), input)]);

        let snapshot = UdpSnapshotDatagram {
            tick: 7,
            state_hash: "deadbeef".into(),
            payload: vec![1, 2, 3],
        };
        host.send_snapshot("alice", &snapshot).unwrap();
        let mut got_snapshots = Vec::new();
        for _ in 0..10 {
            client.pump_once(Instant::now()).unwrap();
            got_snapshots.extend(client.take_snapshots());
            if !got_snapshots.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(got_snapshots, vec![snapshot]);

        // Unauthorized peer is rejected without leaking secret.
        let mut intruder =
            UdpNetworkClient::connect(host.local_addr(), "alice".into(), Duration::from_millis(25))
                .unwrap();
        intruder.join(&ticket("wrong"), Instant::now()).unwrap();
        let mut controls = Vec::new();
        for _ in 0..10 {
            host.pump_once(Instant::now()).unwrap();
            intruder.pump_once(Instant::now()).unwrap();
            controls.extend(intruder.take_controls());
            if !controls.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(!intruder.is_connected());
        assert!(matches!(
            controls.first(),
            Some(UdpControlMessage::JoinRejected { reason }) if reason == "unauthorized"
        ));
    }

    #[test]
    fn live_udp_room_relay_pairs_room_code_and_forwards_datagrams() {
        let mut relay = UdpRoomRelay::bind(UdpRoomRelayConfig::new(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            0,
        )))
        .unwrap();
        let relay_addr = relay.local_addr();

        let host_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let peer_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        host_sock.set_nonblocking(true).unwrap();
        peer_sock.set_nonblocking(true).unwrap();

        let room_code = "FIGHT-99";
        let reg =
            encode_relay_datagram(UdpRelayKind::RegisterHost, 0, room_code.as_bytes()).unwrap();
        host_sock.send_to(&reg, relay_addr).unwrap();
        let mut buf = [0u8; MAX_UDP_PACKET_BYTES];
        let mut registered = false;
        for _ in 0..20 {
            relay.pump_once(Instant::now()).unwrap();
            if let Ok((len, _)) = host_sock.recv_from(&mut buf) {
                let (kind, slot, payload) = decode_relay_datagram(&buf[..len]).unwrap();
                assert_eq!(kind, UdpRelayKind::HostRegistered);
                assert_eq!(slot, 0);
                assert_eq!(payload, room_code.as_bytes());
                registered = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(registered);
        assert_eq!(relay.active_rooms(), 1);

        // Peer joins by room code.
        let join = encode_relay_datagram(UdpRelayKind::JoinRoom, 0, room_code.as_bytes()).unwrap();
        peer_sock.send_to(&join, relay_addr).unwrap();
        let mut assigned_slot = 0u8;
        for _ in 0..20 {
            relay.pump_once(Instant::now()).unwrap();
            if let Ok((len, _)) = peer_sock.recv_from(&mut buf) {
                let (kind, slot, _) = decode_relay_datagram(&buf[..len]).unwrap();
                assert_eq!(kind, UdpRelayKind::PeerJoined);
                assert!(slot >= 1);
                assigned_slot = slot;
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(assigned_slot, 1);

        // Drain host notice.
        let _ = host_sock.recv_from(&mut buf);

        // Peer forwards opaque datagram to host.
        let msg_to_host =
            encode_relay_datagram(UdpRelayKind::ForwardToHost, 0, b"peer-input-frame").unwrap();
        peer_sock.send_to(&msg_to_host, relay_addr).unwrap();
        let mut host_got = None;
        for _ in 0..20 {
            relay.pump_once(Instant::now()).unwrap();
            if let Ok((len, _)) = host_sock.recv_from(&mut buf) {
                let (kind, slot, payload) = decode_relay_datagram(&buf[..len]).unwrap();
                if kind == UdpRelayKind::ForwardToHost {
                    assert_eq!(slot, 1);
                    host_got = Some(payload.to_vec());
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(host_got.as_deref(), Some(b"peer-input-frame".as_slice()));

        // Host replies to peer slot 1.
        let msg_to_peer =
            encode_relay_datagram(UdpRelayKind::ForwardToPeer, 1, b"host-snapshot-frame").unwrap();
        host_sock.send_to(&msg_to_peer, relay_addr).unwrap();
        let mut peer_got = None;
        for _ in 0..20 {
            relay.pump_once(Instant::now()).unwrap();
            if let Ok((len, _)) = peer_sock.recv_from(&mut buf) {
                let (kind, slot, payload) = decode_relay_datagram(&buf[..len]).unwrap();
                if kind == UdpRelayKind::ForwardToPeer {
                    assert_eq!(slot, 0);
                    peer_got = Some(payload.to_vec());
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(peer_got.as_deref(), Some(b"host-snapshot-frame".as_slice()));
        assert_eq!(relay.forwarded_packets(), 2);

        // Host unregisters room -> room count drops to 0.
        let unreg = encode_relay_datagram(UdpRelayKind::UnregisterHost, 0, &[]).unwrap();
        host_sock.send_to(&unreg, relay_addr).unwrap();
        for _ in 0..10 {
            relay.pump_once(Instant::now()).unwrap();
            if relay.active_rooms() == 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(relay.active_rooms(), 0);
    }
}
