//! Authoritative UDP server bridging [`UdpNetworkHost`] and [`NetworkServer`].
//!
//! Connects each authenticated UDP peer to [`NetworkServer`], admits incoming
//! `UdpInputDatagram` actions (including redundant recent-input history), steps
//! the authoritative simulation at 60 Hz, broadcasts MTU-safe (`<= 1,200` B)
//! binary [`CompactWorldState`] snapshots every tick, and delivers chunked
//! reliable [`UdpFullStateBundle`] (`ServerFrame` + [`CompactLayoutTable`])
//! transfers on initial join, rejoin, and on-demand `ResyncRequest`.

use super::{
    MAX_PENDING_RELIABLE, UdpControlMessage, UdpHostEvent, UdpInputDatagram, UdpNetworkHost,
    UdpTransportConfig,
};
use crate::network::{
    Actions, CompactLayoutTable, InputAdmission, InputPacket, MAX_STATE_BYTES, NetworkServer,
    ServerFrame,
    channel::{base64_decode, base64_encode},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::net::SocketAddr;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

/// Raw payload bytes per reliable [`UdpControlMessage::FullStateChunk`].
///
/// 750 raw bytes -> 1,000 base64 chars + ~110 bytes JSON envelope <= 1,176 B
/// (`MAX_UDP_PAYLOAD_BYTES`), keeping every UDP datagram strictly `<= 1,200` B.
pub const FULL_STATE_CHUNK_BYTES: usize = 750;

/// Maximum number of chunks accepted for a single full-state transfer (`<= MAX_STATE_BYTES`).
pub const MAX_FULL_STATE_CHUNKS: usize = MAX_STATE_BYTES.div_ceil(FULL_STATE_CHUNK_BYTES);

/// Maximum unacknowledged reliable packets kept in flight per peer while pacing
/// chunked full-state transfers (leaves headroom under `MAX_PENDING_RELIABLE = 64`).
const RELIABLE_TRANSFER_WINDOW: usize = 16;

/// Reliable full-state payload sent over UDP on join, rejoin, and resync.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UdpFullStateBundle {
    pub frame: ServerFrame,
    pub layout: CompactLayoutTable,
}

impl UdpFullStateBundle {
    /// Serializes this bundle into MTU-safe [`UdpControlMessage::FullStateChunk`] frames.
    pub fn encode_chunks(&self, transfer_id: u32) -> Result<Vec<UdpControlMessage>, String> {
        self.layout.validate()?;
        let bytes = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        if bytes.is_empty() || bytes.len() > MAX_STATE_BYTES {
            return Err(format!(
                "UDP full-state bundle {} bytes exceeds bounded limit {MAX_STATE_BYTES}",
                bytes.len()
            ));
        }
        let chunk_count = bytes.len().div_ceil(FULL_STATE_CHUNK_BYTES);
        let total_chunks = u16::try_from(chunk_count)
            .map_err(|_| "UDP full-state bundle exceeds u16 chunk capacity".to_string())?;
        if usize::from(total_chunks) > MAX_FULL_STATE_CHUNKS {
            return Err("UDP full-state bundle exceeds maximum chunk limit".into());
        }
        let mut out = Vec::with_capacity(chunk_count);
        for (idx, chunk) in bytes.chunks(FULL_STATE_CHUNK_BYTES).enumerate() {
            out.push(UdpControlMessage::FullStateChunk {
                transfer_id,
                chunk_index: idx as u16,
                total_chunks,
                data_b64: base64_encode(chunk),
            });
        }
        Ok(out)
    }
}

/// Bounded client-side reassembler for chunked [`UdpFullStateBundle`] reliable transfers.
#[derive(Clone, Debug, Default)]
pub struct UdpFullStateReassembler {
    active_transfer_id: Option<u32>,
    last_completed_transfer_id: Option<u32>,
    total_chunks: u16,
    chunks: Vec<Option<Vec<u8>>>,
    received_count: usize,
    accumulated_bytes: usize,
}

impl UdpFullStateReassembler {
    pub fn new() -> Self {
        Self::default()
    }

    /// Resets any in-flight transfer state (e.g. on reconnect).
    pub fn reset(&mut self) {
        self.active_transfer_id = None;
        self.last_completed_transfer_id = None;
        self.total_chunks = 0;
        self.chunks.clear();
        self.received_count = 0;
        self.accumulated_bytes = 0;
    }

    /// Ingests one [`UdpControlMessage::FullStateChunk`] and returns `Ok(Some(bundle))`
    /// once all chunks of `transfer_id` have arrived and validated.
    pub fn ingest(
        &mut self,
        transfer_id: u32,
        chunk_index: u16,
        total_chunks: u16,
        data_b64: &str,
    ) -> Result<Option<UdpFullStateBundle>, String> {
        if total_chunks == 0 || usize::from(total_chunks) > MAX_FULL_STATE_CHUNKS {
            return Err(format!(
                "Invalid UDP full-state total_chunks {total_chunks}"
            ));
        }
        if chunk_index >= total_chunks {
            return Err(format!(
                "UDP full-state chunk_index {chunk_index} out of bounds for total_chunks {total_chunks}"
            ));
        }
        if let Some(done_id) = self.last_completed_transfer_id
            && transfer_id <= done_id
        {
            return Ok(None);
        }

        match self.active_transfer_id {
            Some(current) if transfer_id < current => {
                // Stale chunk from a superseded transfer.
                return Ok(None);
            }
            Some(current) if transfer_id == current => {
                if self.total_chunks != total_chunks {
                    return Err(
                        "Conflicting total_chunks for active UDP full-state transfer".into(),
                    );
                }
            }
            _ => {
                // Start a fresh transfer (superseding any older incomplete transfer).
                self.active_transfer_id = Some(transfer_id);
                self.total_chunks = total_chunks;
                self.chunks = vec![None; usize::from(total_chunks)];
                self.received_count = 0;
                self.accumulated_bytes = 0;
            }
        }

        let slot = usize::from(chunk_index);
        if self.chunks[slot].is_some() {
            // Duplicate delivery of an already received chunk.
            return Ok(None);
        }

        let decoded = base64_decode(data_b64)?;
        if decoded.len() > FULL_STATE_CHUNK_BYTES {
            return Err("UDP full-state chunk exceeds chunk byte limit".into());
        }
        let next_total = self
            .accumulated_bytes
            .checked_add(decoded.len())
            .ok_or("UDP full-state byte count overflow")?;
        if next_total > MAX_STATE_BYTES {
            self.active_transfer_id = None;
            self.chunks.clear();
            self.received_count = 0;
            self.accumulated_bytes = 0;
            return Err("UDP full-state transfer exceeds MAX_STATE_BYTES".into());
        }
        self.accumulated_bytes = next_total;
        self.chunks[slot] = Some(decoded);
        self.received_count += 1;

        if self.received_count < usize::from(self.total_chunks) {
            return Ok(None);
        }

        let mut raw = Vec::with_capacity(self.accumulated_bytes);
        for chunk in self.chunks.drain(..) {
            let bytes = chunk.ok_or("Missing UDP full-state chunk during reassembly")?;
            raw.extend_from_slice(&bytes);
        }
        self.active_transfer_id = None;
        self.last_completed_transfer_id = Some(transfer_id);
        self.total_chunks = 0;
        self.received_count = 0;
        self.accumulated_bytes = 0;

        let bundle: UdpFullStateBundle = serde_json::from_slice(&raw)
            .map_err(|e| format!("Invalid UDP full-state bundle JSON: {e}"))?;
        bundle.layout.validate()?;
        Ok(Some(bundle))
    }
}

/// Runtime telemetry counters for [`AuthoritativeUdpHost`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AuthoritativeUdpMetrics {
    pub joins: u64,
    pub rejoins: u64,
    pub disconnects: u64,
    pub timeouts: u64,
    pub inputs_admitted: u64,
    pub inputs_late: u64,
    pub inputs_dropped: u64,
    pub compact_snapshots_sent: u64,
    pub full_state_transfers_started: u64,
    pub full_state_chunks_sent: u64,
    pub resync_requests: u64,
}

struct AuthoritativePeerState {
    generation: u64,
    ownership_epoch: u64,
    scene_revision: String,
    next_sequence: u64,
    submitted_ticks: BTreeSet<u64>,
    next_transfer_id: u32,
    pending_chunks: VecDeque<UdpControlMessage>,
}

/// Authoritative UDP game host coupling [`NetworkServer`] with [`UdpNetworkHost`].
pub struct AuthoritativeUdpHost {
    server: NetworkServer,
    pub(super) host: UdpNetworkHost,
    peers: BTreeMap<String, AuthoritativePeerState>,
    interest_radius: Option<f32>,
    metrics: AuthoritativeUdpMetrics,
}

impl fmt::Debug for AuthoritativeUdpHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let active: Vec<&str> = self.peers.keys().map(String::as_str).collect();
        f.debug_struct("AuthoritativeUdpHost")
            .field("local_addr", &self.host.local_addr())
            .field("session_id", &self.server.session())
            .field("active_peers", &active)
            .field("interest_radius", &self.interest_radius)
            .field("metrics", &self.metrics)
            .finish()
    }
}

impl AuthoritativeUdpHost {
    /// Binds a live non-blocking authoritative UDP host around `server`.
    ///
    /// Rejects private-view and world-travel sessions because compact UDP
    /// replication targets single-scene full-world authoritative sessions.
    pub fn bind(server: NetworkServer, config: UdpTransportConfig) -> Result<Self, String> {
        if server.view_policy().is_some() || server.world_observation().is_some() {
            return Err(
                "Authoritative UDP hosting requires a single-scene full-world session (not private-view or world-travel)"
                    .into(),
            );
        }
        let session_id = server.session().to_owned();
        let tickets = server.peer_tickets();
        let host = UdpNetworkHost::bind(session_id, tickets, config)?;
        Ok(Self {
            server,
            host,
            peers: BTreeMap::new(),
            interest_radius: None,
            metrics: AuthoritativeUdpMetrics::default(),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.host.local_addr()
    }

    pub fn server(&self) -> &NetworkServer {
        &self.server
    }

    pub fn server_mut(&mut self) -> &mut NetworkServer {
        &mut self.server
    }

    pub fn host(&self) -> &UdpNetworkHost {
        &self.host
    }

    pub fn connected_peers(&self) -> Vec<String> {
        self.peers.keys().cloned().collect()
    }

    pub fn metrics(&self) -> AuthoritativeUdpMetrics {
        self.metrics
    }

    /// Configures optional nearby `interest_radius` (meters) for dynamic entities
    /// in per-peer [`CompactWorldState`] datagrams.
    pub fn set_interest_radius(&mut self, radius: Option<f32>) -> Result<(), String> {
        if let Some(r) = radius
            && (!r.is_finite() || r < 0.0)
        {
            return Err("UDP interest_radius must be finite and non-negative".into());
        }
        self.interest_radius = radius;
        Ok(())
    }

    /// Drains non-blocking UDP packets, reconciles peer joins/disconnects/timeouts
    /// with `NetworkServer`, admits client inputs, handles `ResyncRequest`s, and
    /// paces reliable full-state transfer windows.
    pub fn pump_network(&mut self, now: Instant) -> Result<usize, String> {
        let processed = self.host.pump_once(now)?;

        // 1. Apply peer lifecycle transitions (join / rejoin / leave / timeout) to NetworkServer.
        for event in self.host.poll_events() {
            match event {
                UdpHostEvent::PeerJoined { peer, rejoined } => {
                    self.handle_peer_joined(&peer, rejoined, now)?;
                }
                UdpHostEvent::PeerLeft { peer } => {
                    self.handle_peer_disconnected(&peer, false);
                }
                UdpHostEvent::PeerTimedOut { peer } => {
                    self.handle_peer_disconnected(&peer, true);
                }
            }
        }

        // 2. Handle reliable control messages (e.g. client ResyncRequest).
        for (peer, control) in self.host.poll_controls() {
            if let UdpControlMessage::ResyncRequest { .. } = control {
                self.metrics.resync_requests += 1;
                if self.peers.contains_key(&peer) {
                    let _ = self.queue_full_state_resync(&peer, now);
                }
            }
        }

        // 3. Admit polled UDP input datagrams (including redundant recent_inputs) to NetworkServer.
        for (peer, datagram) in self.host.poll_inputs() {
            self.admit_udp_input(&peer, datagram, now);
        }

        // 4. Keep NetworkServer peer leases aligned with live UDP heartbeats/connections.
        let active_peers: Vec<String> = self.peers.keys().cloned().collect();
        for peer in &active_peers {
            self.server.touch_peer(peer);
        }

        // 5. Push paced chunks of any active reliable full-state transfer.
        self.flush_pending_transfers(now)?;

        Ok(processed)
    }

    /// Pumps inbound UDP traffic, advances one authoritative `NetworkServer` tick,
    /// triggers reliable resyncs if `ownership_epoch` or `scene_revision` changed,
    /// and broadcasts MTU-safe (`<= 1,200` B) compact snapshots to every connected peer.
    pub fn step_and_broadcast(&mut self, now: Instant) -> Result<usize, String> {
        self.pump_network(now)?;
        self.server.tick()?;

        let current_epoch = self.server.ownership_epoch();
        let current_revision = self.server.identity().source.clone();
        let server_tick = self.server.simulation().engine().tick();
        let peer_names: Vec<String> = self.peers.keys().cloned().collect();

        // Resync any peer whose ownership_epoch or scene_revision changed (e.g. transfer or hot-reload).
        for peer in &peer_names {
            let needs_resync = self.peers.get(peer).is_some_and(|st| {
                st.ownership_epoch != current_epoch || st.scene_revision != current_revision
            });
            if needs_resync {
                let _ = self.queue_full_state_resync(peer, now);
            }
        }

        // Prune old submitted-tick history and broadcast compact <= 1,200 B binary snapshots.
        let layout = self.server.compact_layout();
        let mut snapshots_sent = 0usize;
        for peer in &peer_names {
            if self.host.peer_addr(peer).is_none() {
                // The transport dropped this peer; losing it must not stop the others.
                self.handle_peer_disconnected(peer, false);
                continue;
            }
            if let Some(st) = self.peers.get_mut(peer) {
                let floor = server_tick.saturating_sub(64);
                st.submitted_ticks.retain(|tick| *tick >= floor);
            }
            let compact_bytes = self.server.encode_compact_state_with_layout(
                peer,
                self.interest_radius,
                &layout,
            )?;
            self.host.send_compact_state(peer, &compact_bytes)?;
            self.metrics.compact_snapshots_sent += 1;
            snapshots_sent += 1;
        }

        self.flush_pending_transfers(now)?;
        Ok(snapshots_sent)
    }

    /// Runs a fixed 60 Hz authoritative UDP loop until `stop` becomes `true`.
    pub fn serve_until(&mut self, stop: Arc<AtomicBool>) -> Result<(), String> {
        let dt = Duration::from_nanos(1_000_000_000 / 60);
        let mut next = Instant::now() + dt;
        while !stop.load(Ordering::Relaxed) {
            let now = Instant::now();
            self.pump_network(now)?;
            let mut stepped = 0usize;
            while Instant::now() >= next && stepped < 4 {
                self.step_and_broadcast(Instant::now())?;
                next += dt;
                stepped += 1;
            }
            if stepped == 4 && Instant::now() > next + Duration::from_millis(250) {
                next = Instant::now() + dt;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }

    fn handle_peer_joined(
        &mut self,
        peer: &str,
        rejoined: bool,
        now: Instant,
    ) -> Result<(), String> {
        let Some(ticket) = self.server.peer_ticket(peer) else {
            self.host.disconnect_peer(peer);
            return Ok(());
        };
        let identity = self.server.identity().clone();
        let frame = match self.server.connect(peer, &ticket, &identity) {
            Ok(frame) => frame,
            Err(_) => {
                self.host.disconnect_peer(peer);
                return Ok(());
            }
        };
        let layout = self.server.compact_layout();
        let bundle = UdpFullStateBundle {
            frame: frame.clone(),
            layout,
        };
        let transfer_id = self
            .peers
            .get(peer)
            .map_or(1, |prev| prev.next_transfer_id.wrapping_add(1).max(1));
        let chunks = bundle.encode_chunks(transfer_id)?;

        self.peers.insert(
            peer.to_owned(),
            AuthoritativePeerState {
                generation: frame.generation,
                ownership_epoch: frame.ownership_epoch,
                scene_revision: frame.identity.source,
                next_sequence: 1,
                submitted_ticks: BTreeSet::new(),
                next_transfer_id: transfer_id,
                pending_chunks: VecDeque::from(chunks),
            },
        );
        self.metrics.joins += 1;
        if rejoined {
            self.metrics.rejoins += 1;
        }
        self.metrics.full_state_transfers_started += 1;
        self.flush_peer_transfer(peer, now)?;
        Ok(())
    }

    fn handle_peer_disconnected(&mut self, peer: &str, timed_out: bool) {
        if let Some(state) = self.peers.remove(peer)
            && let Some(ticket) = self.server.peer_ticket(peer)
        {
            let _ = self.server.disconnect(peer, &ticket, state.generation);
        }
        if timed_out {
            self.metrics.timeouts += 1;
        } else {
            self.metrics.disconnects += 1;
        }
    }

    fn queue_full_state_resync(&mut self, peer: &str, now: Instant) -> Result<(), String> {
        let Some(ticket) = self.server.peer_ticket(peer) else {
            return Ok(());
        };
        let Some(generation) = self.peers.get(peer).map(|st| st.generation) else {
            return Ok(());
        };
        let frame = self.server.poll(peer, &ticket, generation)?;
        let layout = self.server.compact_layout();
        let transfer_id = {
            let st = self
                .peers
                .get_mut(peer)
                .ok_or_else(|| format!("UDP peer {peer} disconnected during resync"))?;
            st.next_transfer_id = st.next_transfer_id.wrapping_add(1).max(1);
            st.ownership_epoch = frame.ownership_epoch;
            st.scene_revision = frame.identity.source.clone();
            st.next_transfer_id
        };
        let bundle = UdpFullStateBundle { frame, layout };
        let chunks = bundle.encode_chunks(transfer_id)?;
        if let Some(st) = self.peers.get_mut(peer) {
            st.pending_chunks = VecDeque::from(chunks);
        }
        self.metrics.full_state_transfers_started += 1;
        self.flush_peer_transfer(peer, now)?;
        Ok(())
    }

    fn admit_udp_input(&mut self, peer: &str, datagram: UdpInputDatagram, now: Instant) {
        let Some(ticket) = self.server.peer_ticket(peer) else {
            self.metrics.inputs_dropped += 1;
            return;
        };
        let Some(peer_meta) = self
            .peers
            .get(peer)
            .map(|st| (st.generation, st.ownership_epoch))
        else {
            self.metrics.inputs_dropped += 1;
            return;
        };
        let (generation, ownership_epoch) = peer_meta;
        let server_tick = self.server.simulation().engine().tick();
        let max_future = self.server.max_future_ticks();
        let session = self.server.session().to_owned();

        // Combine redundant recent_inputs + primary tick in ascending tick order.
        let mut by_tick: BTreeMap<u64, (Actions, bool)> = BTreeMap::new();
        for entry in datagram.recent_inputs {
            by_tick.insert(entry.tick, (entry.actions, false));
        }
        by_tick.insert(datagram.tick, (datagram.actions, true));

        let mut needs_resync = false;
        for (tick, (actions, is_primary)) in by_tick {
            let already_submitted = self
                .peers
                .get(peer)
                .is_some_and(|st| st.submitted_ticks.contains(&tick));
            if already_submitted {
                continue;
            }
            if !is_primary && tick < server_tick {
                // Redundant history entry for a tick the server already executed.
                continue;
            }
            if tick > server_tick.saturating_add(max_future) {
                // Too far in the future for now; leave unrecorded so a later resend can land.
                continue;
            }

            let Some(sequence) = self.peers.get(peer).map(|st| st.next_sequence) else {
                break;
            };
            let packet = InputPacket {
                session: session.clone(),
                peer: peer.to_owned(),
                generation,
                ownership_epoch,
                sequence,
                tick,
                actions,
            };
            match self.server.submit(&ticket, packet) {
                Ok(InputAdmission::Queued | InputAdmission::Duplicate) => {
                    if let Some(st) = self.peers.get_mut(peer) {
                        st.next_sequence = st.next_sequence.saturating_add(1);
                        st.submitted_ticks.insert(tick);
                    }
                    self.metrics.inputs_admitted += 1;
                }
                Ok(InputAdmission::Late) => {
                    if let Some(st) = self.peers.get_mut(peer) {
                        st.next_sequence = st.next_sequence.saturating_add(1);
                        st.submitted_ticks.insert(tick);
                    }
                    self.metrics.inputs_late += 1;
                }
                Err(error) if error == "Stale session or ownership epoch" => {
                    needs_resync = true;
                    break;
                }
                Err(_) => {
                    self.metrics.inputs_dropped += 1;
                }
            }
        }

        if needs_resync {
            let _ = self.queue_full_state_resync(peer, now);
        }
    }

    fn flush_pending_transfers(&mut self, now: Instant) -> Result<(), String> {
        let peer_names: Vec<String> = self
            .peers
            .iter()
            .filter(|(_, st)| !st.pending_chunks.is_empty())
            .map(|(name, _)| name.clone())
            .collect();
        for peer in peer_names {
            self.flush_peer_transfer(&peer, now)?;
        }
        Ok(())
    }

    fn flush_peer_transfer(&mut self, peer: &str, now: Instant) -> Result<(), String> {
        let window_cap = RELIABLE_TRANSFER_WINDOW.min(MAX_PENDING_RELIABLE.saturating_sub(4));
        while let Some(in_flight) = self.host.pending_reliable_len(peer) {
            if in_flight >= window_cap {
                break;
            }
            let next_chunk = self
                .peers
                .get_mut(peer)
                .and_then(|st| st.pending_chunks.pop_front());
            let Some(chunk) = next_chunk else {
                break;
            };
            self.host.send_control(peer, &chunk, now)?;
            self.metrics.full_state_chunks_sent += 1;
        }
        Ok(())
    }
}
