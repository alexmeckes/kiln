//! Non-blocking UDP multiplayer client implementation.

use super::{
    AckTracker, MAX_DATAGRAMS_PER_PUMP, MAX_UDP_PACKET_BYTES, ReliableQueue, UdpChannel,
    UdpControlMessage, UdpHeader, UdpInputDatagram, UdpSnapshotDatagram, UdpTransportMetrics,
    decode_packet, encode_packet, is_transient_udp_error, is_would_block, next_seq,
    send_nonblocking, seq_greater_than,
};
use crate::network::{valid_peer, valid_ticket};
use std::collections::VecDeque;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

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
        self.send_heartbeat_with(self.ack_tracker.ack_fields())
    }

    fn send_heartbeat_with(&mut self, (ack, ack_bits): (u16, u32)) -> Result<u16, String> {
        let seq = next_seq(&mut self.next_seq);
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

    /// Requests a reliable full-state resync from the authoritative UDP host.
    pub fn request_resync(
        &mut self,
        reason: impl Into<String>,
        now: Instant,
    ) -> Result<u16, String> {
        if !self.connected {
            return Err("UDP client must be connected before requesting resync".into());
        }
        let msg = UdpControlMessage::ResyncRequest {
            reason: reason.into(),
        };
        self.send_control(&msg, now)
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
            self.ack_tracker.observe_inbound(header.seq);
            match header.channel {
                UdpChannel::UnreliableSnapshot => {
                    let Some(expected_token) = self.peer_token else {
                        self.metrics.dropped_unauthorized += 1;
                        continue;
                    };
                    if header.peer_token != expected_token {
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
                    if !self.ack_tracker.observe_reliable(header.seq) {
                        self.metrics.dropped_duplicate += 1;
                        let _ =
                            self.send_heartbeat_with(self.ack_tracker.ack_fields_for(header.seq));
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
                                let _ = self.send_heartbeat_with(
                                    self.ack_tracker.ack_fields_for(header.seq),
                                );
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
                            let _ = self
                                .send_heartbeat_with(self.ack_tracker.ack_fields_for(header.seq));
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
