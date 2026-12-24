//! NAT-friendly pure-`std::net` UDP room-code relay broker.

use super::{
    MAX_DATAGRAMS_PER_PUMP, MAX_UDP_PACKET_BYTES, is_transient_udp_error, is_would_block,
    send_nonblocking,
};
use crate::network::{MAX_PEERS, relay::valid_room_code};
use std::collections::BTreeMap;
use std::fmt;
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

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
