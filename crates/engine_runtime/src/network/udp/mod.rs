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

mod authoritative;
mod client;
mod host;
mod relay;

#[cfg(test)]
mod tests;

pub use authoritative::{
    AuthoritativeUdpHost, AuthoritativeUdpMetrics, FULL_STATE_CHUNK_BYTES, MAX_FULL_STATE_CHUNKS,
    UdpFullStateBundle, UdpFullStateReassembler,
};
pub use client::UdpNetworkClient;
pub use host::{UdpHostEvent, UdpNetworkHost, UdpTransportConfig};
pub use relay::{
    MAX_UDP_RELAY_PAYLOAD_BYTES, MAX_UDP_RELAY_PEERS_PER_ROOM, MAX_UDP_RELAY_ROOMS,
    UDP_RELAY_HEADER_BYTES, UDP_RELAY_MAGIC, UdpRelayKind, UdpRoomRelay, UdpRoomRelayConfig,
    decode_relay_datagram, encode_relay_datagram,
};

use super::{Actions, CompactWorldState, format_hash_prefix_hex, is_compact_state_bytes};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, VecDeque};
use std::fmt;
use std::io::ErrorKind;
use std::net::{SocketAddr, UdpSocket};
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
///
/// Every channel shares one sequence space, so a reliable resend can arrive after
/// more than 32 newer packets. Delivered reliable sequences are therefore remembered
/// beyond the rolling window, in unwrapped form so `u16` reuse never aliases them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AckTracker {
    remote_seq: Option<u16>,
    recv_bits: u32,
    /// Total forward distance `remote_seq` has advanced since the first packet.
    advanced: u64,
    reliable_seen: BTreeSet<u64>,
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
            self.advanced += u64::from(delta);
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

    /// Records a reliable `seq` already passed to [`Self::observe_inbound`] and returns
    /// `true` on its first delivery, however far it lags behind the newest packet.
    pub fn observe_reliable(&mut self, seq: u16) -> bool {
        // Half the sequence space: the furthest any `seq` can lag before it reads as newer.
        const HISTORY: u64 = 32_768;
        let lag = self
            .remote_seq
            .map_or(0, |latest| u64::from(latest.wrapping_sub(seq)));
        // Offset by `HISTORY` so sequences older than the first packet stay representable.
        self.reliable_seen = self.reliable_seen.split_off(&self.advanced);
        self.reliable_seen.insert(self.advanced + HISTORY - lag)
    }

    /// Returns `(ack, ack_bits)` to stamp onto outbound packets.
    pub fn ack_fields(&self) -> (u16, u32) {
        (self.remote_seq.unwrap_or(0), self.recv_bits)
    }

    /// Returns `(ack, ack_bits)` acknowledging a received reliable `seq`, naming it
    /// explicitly once it has fallen outside the rolling window.
    pub fn ack_fields_for(&self, seq: u16) -> (u16, u32) {
        let (ack, ack_bits) = self.ack_fields();
        if Self::is_acked(seq, ack, ack_bits) {
            (ack, ack_bits)
        } else {
            (seq, 0)
        }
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
    /// Client requests a reliable full-state (`UdpFullStateBundle`) resync from the host.
    ResyncRequest {
        #[serde(default)]
        reason: String,
    },
    /// One MTU-safe chunk of a reliable [`UdpFullStateBundle`] transfer.
    FullStateChunk {
        transfer_id: u32,
        chunk_index: u16,
        total_chunks: u16,
        data_b64: String,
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
            Self::ResyncRequest { reason } => f
                .debug_struct("ResyncRequest")
                .field("reason", reason)
                .finish(),
            Self::FullStateChunk {
                transfer_id,
                chunk_index,
                total_chunks,
                data_b64,
            } => f
                .debug_struct("FullStateChunk")
                .field("transfer_id", transfer_id)
                .field("chunk_index", chunk_index)
                .field("total_chunks", total_chunks)
                .field("data_b64_len", &data_b64.len())
                .finish(),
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

pub(super) fn next_seq(counter: &mut u16) -> u16 {
    *counter = counter.wrapping_add(1);
    if *counter == 0 {
        *counter = 1;
    }
    *counter
}

pub(super) fn is_would_block(error: &std::io::Error) -> bool {
    error.kind() == ErrorKind::WouldBlock
}

pub(super) fn is_transient_udp_error(error: &std::io::Error) -> bool {
    // On Windows, ICMP Port Unreachable surfaces as WSAECONNRESET (10054) on UDP recv_from.
    matches!(
        error.kind(),
        ErrorKind::ConnectionReset | ErrorKind::Interrupted
    )
}

pub(super) fn send_nonblocking(
    socket: &UdpSocket,
    packet: &[u8],
    addr: SocketAddr,
) -> Result<(), String> {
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
