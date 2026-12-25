//! Authoritative non-blocking UDP host implementation.

use super::{
    AckTracker, DEFAULT_PEER_TIMEOUT, DEFAULT_RESEND_INTERVAL, MAX_DATAGRAMS_PER_PUMP,
    MAX_UDP_PACKET_BYTES, ReliableQueue, UdpChannel, UdpControlMessage, UdpHeader,
    UdpInputDatagram, UdpSnapshotDatagram, UdpTransportMetrics, decode_packet, encode_packet,
    is_transient_udp_error, is_would_block, next_seq, send_nonblocking, seq_greater_than,
};
use crate::network::{MAX_PEERS, constant_equal, valid_peer, valid_session, valid_ticket};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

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

/// Lifecycle event emitted by [`UdpNetworkHost`] when peers join, leave, or time out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UdpHostEvent {
    PeerJoined { peer: String, rejoined: bool },
    PeerLeft { peer: String },
    PeerTimedOut { peer: String },
}

struct HostPeerState {
    addr: SocketAddr,
    peer_token: u64,
    join_seq: u16,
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
    inbound_events: VecDeque<UdpHostEvent>,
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
            inbound_events: VecDeque::new(),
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

    pub fn poll_events(&mut self) -> Vec<UdpHostEvent> {
        self.inbound_events.drain(..).collect()
    }

    pub fn pending_reliable_len(&self, peer: &str) -> Option<usize> {
        self.peers
            .get(peer)
            .map(|state| state.reliable.pending_len())
    }

    pub fn peer_addr(&self, peer: &str) -> Option<SocketAddr> {
        self.peers.get(peer).map(|state| state.addr)
    }

    /// Removes `peer` from active UDP transport tracking, freeing its slot cleanly.
    pub fn disconnect_peer(&mut self, peer: &str) -> bool {
        if let Some(removed) = self.peers.remove(peer) {
            self.addr_to_peer.remove(&removed.addr);
            true
        } else {
            false
        }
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
                self.inbound_events
                    .push_back(UdpHostEvent::PeerTimedOut { peer: name });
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
        state.ack_tracker.observe_inbound(header.seq);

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
                if !state.ack_tracker.observe_reliable(header.seq) {
                    self.metrics.dropped_duplicate += 1;
                    self.send_ack_heartbeat_to(&peer_name, header.seq);
                    return Ok(());
                }
                match serde_json::from_slice::<UdpControlMessage>(payload) {
                    Ok(UdpControlMessage::Leave { peer }) if peer == peer_name => {
                        self.send_ack_heartbeat_to(&peer_name, header.seq);
                        if let Some(removed) = self.peers.remove(&peer_name) {
                            self.addr_to_peer.remove(&removed.addr);
                        }
                        self.inbound_events.push_back(UdpHostEvent::PeerLeft {
                            peer: peer_name.clone(),
                        });
                        self.inbound_controls
                            .push_back((peer_name, UdpControlMessage::Leave { peer }));
                    }
                    Ok(message) => {
                        self.send_ack_heartbeat_to(&peer_name, header.seq);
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
            self.send_join_rejected(from, header.seq, "unauthorized");
            return Ok(());
        }

        if !self.peers.contains_key(&peer) && self.peers.len() >= self.config.max_peers {
            self.send_join_rejected(from, header.seq, "host_full");
            return Ok(());
        }

        // Distinguish a genuine resend of the initial JoinRequest (same socket address,
        // same initial sequence, no inputs yet) from a fresh connection or rejoin.
        let is_join_resend = self.peers.get(&peer).is_some_and(|existing| {
            existing.addr == from
                && existing.join_seq == header.seq
                && existing.latest_input_seq.is_none()
                && header.peer_token == 0
        });
        if is_join_resend {
            let (peer_token, needs_send) = {
                let existing = self.peers.get_mut(&peer).expect("checked above");
                existing.last_seen = now;
                existing.ack_tracker.observe_inbound(header.seq);
                (existing.peer_token, existing.reliable.pending_len() == 0)
            };
            if needs_send {
                let accepted = UdpControlMessage::JoinAccepted {
                    peer: peer.clone(),
                    peer_token,
                    session_id: self.session_id.clone(),
                };
                let _ = self.send_control(&peer, &accepted, now)?;
            }
            return Ok(());
        }

        let rejoined = if let Some(previous) = self.peers.remove(&peer) {
            self.addr_to_peer.remove(&previous.addr);
            true
        } else {
            false
        };
        if let Some(other_peer) = self.addr_to_peer.remove(&from)
            && other_peer != peer
        {
            self.peers.remove(&other_peer);
            self.inbound_events
                .push_back(UdpHostEvent::PeerLeft { peer: other_peer });
        }

        let token = derive_peer_token(&self.session_id, &peer, self.token_nonce);
        self.token_nonce = self.token_nonce.wrapping_add(1).max(1);
        let mut tracker = AckTracker::new();
        tracker.observe_inbound(header.seq);
        self.peers.insert(
            peer.clone(),
            HostPeerState {
                addr: from,
                peer_token: token,
                join_seq: header.seq,
                next_seq: 0,
                ack_tracker: tracker,
                reliable: ReliableQueue::new(self.config.resend_interval),
                latest_input_seq: None,
                last_seen: now,
            },
        );
        self.addr_to_peer.insert(from, peer.clone());

        let accepted = UdpControlMessage::JoinAccepted {
            peer: peer.clone(),
            peer_token: token,
            session_id: self.session_id.clone(),
        };
        let _ = self.send_control(&peer, &accepted, now)?;
        self.inbound_events
            .push_back(UdpHostEvent::PeerJoined { peer, rejoined });
        Ok(())
    }

    fn send_join_rejected(&mut self, from: SocketAddr, ack_seq: u16, reason: &str) {
        self.metrics.dropped_unauthorized += 1;
        let reject = UdpControlMessage::JoinRejected {
            reason: reason.into(),
        };
        if let Ok(payload) = serde_json::to_vec(&reject)
            && let Ok(packet) = encode_packet(
                UdpHeader::new(
                    UdpChannel::ReliableControl,
                    1,
                    ack_seq,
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
    }

    fn send_ack_heartbeat_to(&mut self, peer: &str, acked_seq: u16) {
        if let Some(state) = self.peers.get_mut(peer) {
            let seq = next_seq(&mut state.next_seq);
            let (ack, ack_bits) = state.ack_tracker.ack_fields_for(acked_seq);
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
