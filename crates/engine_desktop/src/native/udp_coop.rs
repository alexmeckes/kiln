//! Native desktop UDP co-op client session.
//!
//! Supports two non-blocking UDP multiplayer modes:
//! - **Authoritative direct UDP (`--udp-join <IP:PORT>`)**: connects to an
//!   [`engine_runtime::network::udp::AuthoritativeUdpHost`], receives an initial
//!   chunked reliable [`UdpFullStateBundle`] (`ServerFrame` + [`CompactLayoutTable`]),
//!   transmits local predicted [`UdpInputDatagram`]s with redundant recent history,
//!   reconciles MTU-safe (`<= 1,200` B) binary [`CompactWorldState`] snapshots via
//!   [`PredictedClient`], and automatically requests reliable full-state resyncs on
//!   epoch changes or stalls.
//! - **Peer-to-peer NAT room relay (`--udp-relay <IP:PORT> --room <CODE>`)**:
//!   drives [`RollbackSession`] over [`UdpRoomRelay`] broadcast datagrams.
//!
//! Security & determinism invariants:
//! - Invitation tickets stay strictly host-side, are redacted from `Debug` and
//!   all errors/telemetry, and never enter simulation checkpoints.
//! - All steady-state `step_actions` and `poll_network` calls are strictly
//!   non-blocking with respect to the desktop render/window loop.

use crate::Result;
use engine_runtime::{
    Simulation,
    network::{
        Actions, CompactLayoutTable, NetworkOwner, PredictedClient,
        relay::valid_room_code,
        rollback::{MAX_ROLLBACK_TICKS, RollbackReport, RollbackSession},
        udp::{
            DEFAULT_RESEND_INTERVAL, MAX_UDP_PACKET_BYTES, UdpChannel, UdpControlMessage,
            UdpFullStateBundle, UdpFullStateReassembler, UdpHeader, UdpInputDatagram,
            UdpInputHistoryEntry, UdpNetworkClient, UdpRelayKind, decode_packet,
            decode_relay_datagram, encode_packet, encode_relay_datagram,
        },
        valid_peer,
    },
    presentation::PresentationHistory,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fmt, fs,
    io::{ErrorKind, Read},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket},
    path::Path,
    time::{Duration, Instant},
};

pub const MAX_TICKET_FILE_BYTES: usize = 64 * 1024;
pub const MIN_TICKET_BYTES: usize = 32;
pub const MAX_TICKET_BYTES: usize = 256;
pub const MIN_ROLLBACK_WINDOW: usize = 1;
pub const MAX_ROLLBACK_WINDOW: usize = MAX_ROLLBACK_TICKS;
pub const DEFAULT_ROLLBACK_WINDOW: usize = 8;
const UDP_INPUT_REDUNDANCY: usize = 4;
const UDP_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(3);
const UDP_HANDSHAKE_POLL_STEP: Duration = Duration::from_millis(2);
const UDP_RESYNC_COOLDOWN: Duration = Duration::from_millis(150);
const UDP_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(1);

/// Target endpoint for a native desktop UDP rollback session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum UdpCoopEndpoint {
    Direct { addr: SocketAddr },
    Relay { addr: SocketAddr, room_code: String },
}

impl UdpCoopEndpoint {
    pub fn transport_label(&self) -> &'static str {
        match self {
            Self::Direct { .. } => "UDP",
            Self::Relay { .. } => "UDP-RELAY",
        }
    }

    pub fn addr(&self) -> SocketAddr {
        match self {
            Self::Direct { addr } | Self::Relay { addr, .. } => *addr,
        }
    }

    pub fn room_code(&self) -> Option<&str> {
        match self {
            Self::Direct { .. } => None,
            Self::Relay { room_code, .. } => Some(room_code.as_str()),
        }
    }
}

/// Validated join configuration for a native desktop UDP rollback co-op client.
///
/// `Debug` always redacts `ticket` so private invitation secrets never leak.
#[derive(Clone, PartialEq, Eq)]
pub struct UdpCoopJoinConfig {
    pub endpoint: UdpCoopEndpoint,
    pub peer: String,
    pub ticket: String,
    pub rollback_window: usize,
}

impl fmt::Debug for UdpCoopJoinConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UdpCoopJoinConfig")
            .field("endpoint", &self.endpoint)
            .field("peer", &self.peer)
            .field("ticket", &"[REDACTED]")
            .field("rollback_window", &self.rollback_window)
            .finish()
    }
}

impl UdpCoopJoinConfig {
    pub fn new(
        endpoint: UdpCoopEndpoint,
        peer: String,
        ticket: String,
        rollback_window: usize,
    ) -> Result<Self> {
        let config = Self {
            endpoint,
            peer,
            ticket,
            rollback_window,
        };
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<()> {
        validate_addr(self.endpoint.addr())?;
        if let UdpCoopEndpoint::Relay { room_code, .. } = &self.endpoint
            && !valid_room_code(room_code)
        {
            return Err(
                "UDP relay --room must be 4..=16 uppercase ASCII [A-Z0-9-] starting and ending with an alphanumeric character"
                    .into(),
            );
        }
        validate_peer(&self.peer)?;
        validate_ticket(&self.ticket)?;
        validate_rollback_window(self.rollback_window)?;
        Ok(())
    }

    /// Loads a peer invitation ticket from a bounded regular file (JSON peer map or
    /// single-line ticket) without ever echoing secret bytes in error messages.
    pub fn from_ticket_file(
        endpoint: UdpCoopEndpoint,
        peer: String,
        ticket_file: &Path,
        rollback_window: usize,
    ) -> Result<Self> {
        validate_addr(endpoint.addr())?;
        if let UdpCoopEndpoint::Relay { room_code, .. } = &endpoint
            && !valid_room_code(room_code)
        {
            return Err(
                "UDP relay --room must be 4..=16 uppercase ASCII [A-Z0-9-] starting and ending with an alphanumeric character"
                    .into(),
            );
        }
        validate_peer(&peer)?;
        validate_rollback_window(rollback_window)?;

        let meta = fs::symlink_metadata(ticket_file).map_err(|error| {
            format!(
                "Failed to inspect co-op ticket file '{}': {error}",
                ticket_file.display()
            )
        })?;
        if !meta.is_file() || meta.file_type().is_symlink() {
            return Err(format!(
                "Co-op ticket file '{}' must be an ordinary regular file",
                ticket_file.display()
            ));
        }
        if meta.len() > MAX_TICKET_FILE_BYTES as u64 {
            return Err(format!(
                "Co-op ticket file exceeds {MAX_TICKET_FILE_BYTES} byte limit"
            ));
        }
        let file = fs::File::open(ticket_file).map_err(|error| {
            format!(
                "Failed to open co-op ticket file '{}': {error}",
                ticket_file.display()
            )
        })?;
        let mut bytes = Vec::with_capacity((meta.len() as usize).min(MAX_TICKET_FILE_BYTES));
        file.take((MAX_TICKET_FILE_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|error| {
                format!(
                    "Failed to read co-op ticket file '{}': {error}",
                    ticket_file.display()
                )
            })?;
        if bytes.len() > MAX_TICKET_FILE_BYTES {
            return Err(format!(
                "Co-op ticket file exceeds {MAX_TICKET_FILE_BYTES} byte limit"
            ));
        }
        let text = std::str::from_utf8(&bytes)
            .map_err(|_| "Co-op ticket file must be valid UTF-8".to_owned())?;
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err("Co-op ticket file is empty".into());
        }
        let ticket = if trimmed.starts_with('{') {
            let value = engine_model::parse_unique_json(trimmed, MAX_TICKET_FILE_BYTES)
                .map_err(|_| "Invalid co-op ticket file JSON map".to_owned())?;
            let map: BTreeMap<String, String> = serde_json::from_value(value).map_err(|_| {
                "Co-op ticket file JSON must be a string-to-string peer ticket map".to_owned()
            })?;
            map.get(&peer).cloned().ok_or_else(|| {
                format!("Co-op ticket file does not contain an entry for peer '{peer}'")
            })?
        } else {
            let mut lines = trimmed.lines();
            let first = lines.next().unwrap_or_default().trim();
            if lines.next().is_some() {
                return Err(
                    "Raw co-op ticket file must contain a single line or a JSON peer map".into(),
                );
            }
            first.to_owned()
        };
        Self::new(endpoint, peer, ticket, rollback_window)
    }
}

/// Host-only telemetry for an active or disconnected native UDP rollback session.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct UdpCoopStats {
    pub connected: bool,
    pub transport: String,
    pub room_code: Option<String>,
    pub peer: String,
    pub session_id: Option<String>,
    pub current_tick: u64,
    pub confirmed_tick: Option<u64>,
    pub rollback_window: usize,
    pub rollbacks: u64,
    pub resimulated_ticks: u64,
    pub mispredictions: u64,
    pub packets_sent: u64,
    pub packets_received: u64,
    pub snapshots_received: u64,
    pub last_snapshot_tick: Option<u64>,
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PeerInputEnvelope {
    peer: String,
    datagram: UdpInputDatagram,
}

struct DirectAuthoritativeState {
    client: UdpNetworkClient,
    simulation: Simulation,
    predicted: PredictedClient,
    layout: CompactLayoutTable,
    reassembler: UdpFullStateReassembler,
    confirmed_tick: u64,
    corrections: u64,
    resync_requests: u64,
    full_state_resyncs: u64,
    last_resync_request: Option<Instant>,
    last_heartbeat: Instant,
}

struct RelayRollbackState {
    socket: UdpSocket,
    relay_addr: SocketAddr,
    room_code: String,
    slot: u8,
    next_seq: u16,
    peer_token: u64,
    packets_sent: u64,
    packets_received: u64,
    rollback: RollbackSession,
}

enum UdpSessionMode {
    DirectAuthoritative(Box<DirectAuthoritativeState>),
    RelayRollback(Box<RelayRollbackState>),
}

/// Live native desktop UDP co-op session (authoritative direct UDP or P2P room relay).
pub struct NativeUdpCoopSession {
    mode: UdpSessionMode,
    presentation: PresentationHistory,
    local_history: VecDeque<UdpInputHistoryEntry>,
    stats: UdpCoopStats,
    disconnected: bool,
}

impl fmt::Debug for NativeUdpCoopSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativeUdpCoopSession")
            .field("stats", &self.stats)
            .field("disconnected", &self.disconnected)
            .finish()
    }
}

impl NativeUdpCoopSession {
    /// Connects over direct authoritative UDP (`--udp-join`) or NAT room relay
    /// (`--udp-relay --room`) and binds a non-blocking native desktop UDP session.
    pub fn connect(config: UdpCoopJoinConfig, simulation: Simulation) -> Result<Self> {
        let remote_peers = discover_remote_peers(&simulation, &config.peer);
        Self::connect_with_remote_peers(config, simulation, remote_peers)
    }

    /// Connects with an explicit list of remote peers (used by relay rollback mode).
    pub fn connect_with_remote_peers(
        config: UdpCoopJoinConfig,
        mut simulation: Simulation,
        remote_peers: Vec<String>,
    ) -> Result<Self> {
        config.validate()?;

        let (mode, session_id, presentation_epoch, initial_confirmed, initial_snapshots) =
            match &config.endpoint {
                UdpCoopEndpoint::Direct { addr } => {
                    let mut client = UdpNetworkClient::connect(
                        *addr,
                        config.peer.clone(),
                        DEFAULT_RESEND_INTERVAL,
                    )?;
                    let start = Instant::now();
                    client.join(&config.ticket, start)?;
                    let deadline = start + UDP_HANDSHAKE_TIMEOUT;
                    let mut rejected: Option<String> = None;
                    let mut reassembler = UdpFullStateReassembler::new();
                    let mut welcome_bundle: Option<UdpFullStateBundle> = None;
                    while Instant::now() < deadline
                        && !(client.is_connected() && welcome_bundle.is_some())
                    {
                        client.pump_once(Instant::now())?;
                        for control in client.take_controls() {
                            match control {
                                UdpControlMessage::JoinRejected { reason } => {
                                    rejected = Some(reason);
                                }
                                UdpControlMessage::FullStateChunk {
                                    transfer_id,
                                    chunk_index,
                                    total_chunks,
                                    data_b64,
                                } => {
                                    if let Some(bundle) = reassembler.ingest(
                                        transfer_id,
                                        chunk_index,
                                        total_chunks,
                                        &data_b64,
                                    )? {
                                        welcome_bundle = Some(bundle);
                                    }
                                }
                                _ => {}
                            }
                        }
                        if rejected.is_some() || (client.is_connected() && welcome_bundle.is_some())
                        {
                            break;
                        }
                        std::thread::sleep(UDP_HANDSHAKE_POLL_STEP);
                    }
                    if let Some(reason) = rejected {
                        return Err(format!("UDP host rejected join request: {reason}"));
                    }
                    if !client.is_connected() {
                        return Err(format!(
                            "Timed out waiting for UDP host handshake at {addr}"
                        ));
                    }
                    let Some(bundle) = welcome_bundle else {
                        let _ = client.leave(Instant::now());
                        return Err(format!(
                            "Timed out waiting for authoritative full state from UDP host at {addr}"
                        ));
                    };
                    let max_lead = bundle.frame.max_future_ticks.saturating_sub(1).max(1);
                    let lead = (config.rollback_window as u64).clamp(1, max_lead).min(3);
                    let confirmed_tick = bundle.frame.checkpoint.tick;
                    let presentation_epoch = bundle.frame.presentation_epoch;
                    let predicted =
                        match PredictedClient::connect(&mut simulation, bundle.frame, lead) {
                            Ok(predicted) => predicted,
                            Err(error) => {
                                let _ = client.leave(Instant::now());
                                return Err(error);
                            }
                        };
                    let sid = client.session_id().map(str::to_owned);
                    (
                        UdpSessionMode::DirectAuthoritative(Box::new(DirectAuthoritativeState {
                            client,
                            simulation,
                            predicted,
                            layout: bundle.layout,
                            reassembler,
                            confirmed_tick,
                            corrections: 0,
                            resync_requests: 0,
                            full_state_resyncs: 1,
                            last_resync_request: None,
                            last_heartbeat: Instant::now(),
                        })),
                        sid,
                        presentation_epoch,
                        Some(confirmed_tick),
                        1u64,
                    )
                }
                UdpCoopEndpoint::Relay { addr, room_code } => {
                    let rollback = RollbackSession::new(
                        simulation,
                        config.peer.clone(),
                        remote_peers,
                        config.rollback_window,
                    )?;
                    let (socket, slot, packets_sent, packets_received) =
                        join_udp_relay(*addr, room_code)?;
                    let token = derive_relay_token(room_code, &config.peer, slot);
                    let presentation_epoch =
                        rollback.simulation().engine().world().presentation_epoch();
                    let confirmed = rollback.confirmed_tick();
                    (
                        UdpSessionMode::RelayRollback(Box::new(RelayRollbackState {
                            socket,
                            relay_addr: *addr,
                            room_code: room_code.clone(),
                            slot,
                            next_seq: 0,
                            peer_token: token,
                            packets_sent,
                            packets_received,
                            rollback,
                        })),
                        Some(format!("relay:{room_code}")),
                        presentation_epoch,
                        confirmed,
                        0u64,
                    )
                }
            };

        let mut presentation = PresentationHistory::default();
        let initial_engine = mode_simulation(&mode).engine();
        presentation.set_enabled(true, initial_engine);
        presentation.network_connect(initial_engine, config.peer.clone(), presentation_epoch);
        presentation.snap(initial_engine);

        let (packets_sent, packets_received) = mode_packet_counts(&mode);
        let stats = UdpCoopStats {
            connected: true,
            transport: config.endpoint.transport_label().to_owned(),
            room_code: config.endpoint.room_code().map(str::to_owned),
            peer: config.peer.clone(),
            session_id,
            current_tick: mode_simulation(&mode).engine().tick(),
            confirmed_tick: initial_confirmed,
            rollback_window: config.rollback_window,
            rollbacks: 0,
            resimulated_ticks: 0,
            mispredictions: 0,
            packets_sent,
            packets_received,
            snapshots_received: initial_snapshots,
            last_snapshot_tick: initial_confirmed,
            last_error: None,
        };

        Ok(Self {
            mode,
            presentation,
            local_history: VecDeque::with_capacity(UDP_INPUT_REDUNDANCY),
            stats,
            disconnected: false,
        })
    }

    pub fn simulation(&self) -> &Simulation {
        mode_simulation(&self.mode)
    }

    /// Returns the active [`RollbackSession`] when running in P2P UDP room relay mode.
    pub fn rollback(&self) -> Option<&RollbackSession> {
        match &self.mode {
            UdpSessionMode::RelayRollback(st) => Some(&st.rollback),
            UdpSessionMode::DirectAuthoritative(_) => None,
        }
    }

    /// Returns the active [`PredictedClient`] when running in authoritative direct UDP mode.
    pub fn predicted(&self) -> Option<&PredictedClient> {
        match &self.mode {
            UdpSessionMode::DirectAuthoritative(st) => Some(&st.predicted),
            UdpSessionMode::RelayRollback(_) => None,
        }
    }

    /// Number of reliable full-state bundles received (join + resyncs) in direct UDP mode.
    pub fn full_state_resyncs(&self) -> u64 {
        match &self.mode {
            UdpSessionMode::DirectAuthoritative(st) => st.full_state_resyncs,
            UdpSessionMode::RelayRollback(_) => 0,
        }
    }

    /// Number of `ResyncRequest` control frames sent in direct UDP mode.
    pub fn resync_requests(&self) -> u64 {
        match &self.mode {
            UdpSessionMode::DirectAuthoritative(st) => st.resync_requests,
            UdpSessionMode::RelayRollback(_) => 0,
        }
    }

    /// Bounded in-memory [`engine_core::FastSnapshotRing`] backing deterministic reconciliation.
    pub fn snapshot_ring(&self) -> &engine_core::FastSnapshotRing {
        match &self.mode {
            UdpSessionMode::DirectAuthoritative(st) => st.predicted.snapshot_ring(),
            UdpSessionMode::RelayRollback(st) => st.rollback.snapshot_ring(),
        }
    }

    /// Deterministic O(dirty) 32-byte Merkle-chunk state fingerprint of the current simulation state.
    pub fn fast_state_hash(&self) -> Result<[u8; 32]> {
        match &self.mode {
            UdpSessionMode::DirectAuthoritative(st) => st.simulation.engine().fast_state_hash(),
            UdpSessionMode::RelayRollback(st) => st.rollback.fast_state_hash(),
        }
    }

    /// Compares the current simulation state against `expected` using O(dirty)
    /// 32-byte Merkle-chunk hashing.
    pub fn verify_fast_state_hash(&self, expected: &[u8; 32]) -> Result<bool> {
        Ok(self.fast_state_hash()? == *expected)
    }

    /// Enables or disables bounded per-tick O(dirty) `fast_state_hash()` tracking across
    /// the rollback window for asynchronous confirmed-tick desync verification.
    pub fn set_desync_tracking(&mut self, enabled: bool) {
        if let UdpSessionMode::RelayRollback(st) = &mut self.mode {
            st.rollback.set_desync_tracking(enabled);
        }
    }

    /// Returns the recorded 32-byte Merkle-chunk state fingerprint at `tick` if tracked.
    pub fn fast_state_hash_at(&self, tick: u64) -> Option<[u8; 32]> {
        match &self.mode {
            UdpSessionMode::RelayRollback(st) => st.rollback.fast_state_hash_at(tick),
            UdpSessionMode::DirectAuthoritative(_) => None,
        }
    }

    /// Checks a remote peer's 32-byte Merkle-chunk state fingerprint at `tick`.
    /// Returns `Some(true)` on desync, `Some(false)` on match, or `None` if untracked.
    pub fn verify_desync_at(&self, tick: u64, peer_fast_hash: &[u8; 32]) -> Option<bool> {
        match &self.mode {
            UdpSessionMode::RelayRollback(st) => st.rollback.verify_desync_at(tick, peer_fast_hash),
            UdpSessionMode::DirectAuthoritative(_) => None,
        }
    }

    pub fn stats(&self) -> &UdpCoopStats {
        &self.stats
    }

    pub fn presentation(&self) -> &PresentationHistory {
        &self.presentation
    }

    pub fn set_render_elapsed(&mut self, seconds: f32) -> Result<()> {
        self.presentation.network_elapsed(seconds)
    }

    /// Advances one predicted deterministic tick with `actions`, transmits the
    /// unreliable UDP input datagram (carrying redundant recent inputs), and
    /// drains inbound UDP packets strictly non-blockingly.
    pub fn step_actions(&mut self, actions: Actions) -> Result<RollbackReport> {
        if self.disconnected || !self.stats.connected {
            return Err("UDP co-op session is disconnected".into());
        }

        let now = Instant::now();
        let mut combined = self.poll_network(now)?;

        match &mut self.mode {
            UdpSessionMode::DirectAuthoritative(st) => {
                let DirectAuthoritativeState {
                    client,
                    simulation,
                    predicted,
                    last_resync_request,
                    resync_requests,
                    ..
                } = st.as_mut();
                match predicted.predict(simulation, actions) {
                    Ok(packet) => {
                        self.presentation.observe(simulation.engine());
                        let recent_inputs: Vec<UdpInputHistoryEntry> =
                            self.local_history.iter().rev().cloned().collect();
                        if self.local_history.len() >= UDP_INPUT_REDUNDANCY {
                            self.local_history.pop_front();
                        }
                        self.local_history.push_back(UdpInputHistoryEntry {
                            tick: packet.tick,
                            actions: packet.actions.clone(),
                        });
                        let datagram = UdpInputDatagram {
                            tick: packet.tick,
                            actions: packet.actions,
                            recent_inputs,
                        };
                        if let Err(error) = client.send_input(&datagram) {
                            self.stats.last_error = Some(error.clone());
                            return Err(error);
                        }
                    }
                    Err(error) if error.starts_with("Prediction window full") => {
                        // Server snapshots have not arrived yet; stay non-blocking, resend
                        // latest local input / heartbeat, and trigger resync if overdue.
                        if let Some(latest) = self.local_history.back().cloned() {
                            let recent_inputs: Vec<UdpInputHistoryEntry> =
                                self.local_history.iter().rev().skip(1).cloned().collect();
                            let _ = client.send_input(&UdpInputDatagram {
                                tick: latest.tick,
                                actions: latest.actions,
                                recent_inputs,
                            });
                        } else {
                            let _ = client.send_heartbeat();
                        }
                        let can_resync = last_resync_request.is_none_or(|prev| {
                            now.saturating_duration_since(prev) >= UDP_RESYNC_COOLDOWN
                        });
                        if can_resync
                            && client.request_resync("prediction_window_full", now).is_ok()
                        {
                            *last_resync_request = Some(now);
                            *resync_requests = resync_requests.saturating_add(1);
                        }
                        self.stats.last_error = Some(error);
                    }
                    Err(error) => {
                        self.stats.last_error = Some(error.clone());
                        return Err(error);
                    }
                }
            }
            UdpSessionMode::RelayRollback(st) => {
                let RelayRollbackState {
                    socket,
                    relay_addr,
                    next_seq,
                    peer_token,
                    packets_sent,
                    rollback,
                    ..
                } = st.as_mut();
                let tick = rollback.current_tick();
                if let Err(error) = rollback.advance_predicted(actions.clone()) {
                    self.stats.last_error = Some(error.clone());
                    return Err(error);
                }
                self.presentation.observe(rollback.simulation().engine());

                let recent_inputs: Vec<UdpInputHistoryEntry> =
                    self.local_history.iter().rev().cloned().collect();
                if self.local_history.len() >= UDP_INPUT_REDUNDANCY {
                    self.local_history.pop_front();
                }
                self.local_history.push_back(UdpInputHistoryEntry {
                    tick,
                    actions: actions.clone(),
                });

                let datagram = UdpInputDatagram {
                    tick,
                    actions,
                    recent_inputs,
                };
                let envelope = PeerInputEnvelope {
                    peer: self.stats.peer.clone(),
                    datagram,
                };
                let payload = serde_json::to_vec(&envelope).map_err(|e| e.to_string())?;
                *next_seq = next_seq.wrapping_add(1).max(1);
                let header = UdpHeader::new(
                    UdpChannel::UnreliableInput,
                    *next_seq,
                    0,
                    0,
                    *peer_token,
                    u16::try_from(payload.len())
                        .map_err(|_| "UDP relay input payload too large".to_string())?,
                );
                let inner = encode_packet(header, &payload)?;
                let relay_pkt = encode_relay_datagram(UdpRelayKind::BroadcastRoom, 0, &inner)?;
                if let Err(error) = send_nonblocking_udp(socket, &relay_pkt, *relay_addr) {
                    self.stats.last_error = Some(error.clone());
                    return Err(error);
                }
                *packets_sent = packets_sent.saturating_add(1);
            }
        }

        let post = self.poll_network(Instant::now())?;
        merge_report(&mut combined, post);
        Ok(combined)
    }

    /// Drains inbound non-blocking UDP packets, reconciles authoritative compact
    /// snapshots / chunked reliable full-state bundles (Direct mode) or remote
    /// inputs (Relay mode), and updates `UdpCoopStats`.
    pub fn poll_network(&mut self, now: Instant) -> Result<RollbackReport> {
        if self.disconnected || !self.stats.connected {
            return Err("UDP co-op session is disconnected".into());
        }

        let mut combined = RollbackReport::default();
        let mut peer_rejected: Option<String> = None;

        match &mut self.mode {
            UdpSessionMode::DirectAuthoritative(st) => {
                let DirectAuthoritativeState {
                    client,
                    simulation,
                    predicted,
                    layout,
                    reassembler,
                    confirmed_tick,
                    corrections,
                    resync_requests,
                    full_state_resyncs,
                    last_resync_request,
                    last_heartbeat,
                } = st.as_mut();
                if let Err(error) = client.pump_once(now) {
                    self.stats.last_error = Some(error.clone());
                    return Err(error);
                }
                if now.saturating_duration_since(*last_heartbeat) >= UDP_HEARTBEAT_INTERVAL {
                    let _ = client.send_heartbeat();
                    *last_heartbeat = now;
                }

                for control in client.take_controls() {
                    match control {
                        UdpControlMessage::JoinRejected { reason } => {
                            peer_rejected = Some(reason);
                        }
                        UdpControlMessage::FullStateChunk {
                            transfer_id,
                            chunk_index,
                            total_chunks,
                            data_b64,
                        } => match reassembler.ingest(
                            transfer_id,
                            chunk_index,
                            total_chunks,
                            &data_b64,
                        ) {
                            Ok(Some(bundle)) => {
                                let tick = bundle.frame.checkpoint.tick;
                                let presentation_epoch = bundle.frame.presentation_epoch;
                                let apply_res = if bundle.frame.generation == predicted.generation()
                                {
                                    let presentation = &mut self.presentation;
                                    predicted.receive_with_authoritative(
                                        simulation,
                                        bundle.frame,
                                        |auth| {
                                            presentation.network_observe(auth, presentation_epoch);
                                        },
                                    )
                                } else {
                                    let lead = predicted.lead().clamp(
                                        1,
                                        bundle.frame.max_future_ticks.saturating_sub(1).max(1),
                                    );
                                    PredictedClient::connect(simulation, bundle.frame, lead).map(
                                        |new_predicted| {
                                            *predicted = new_predicted;
                                            self.local_history.clear();
                                            self.presentation.network_connect(
                                                simulation.engine(),
                                                predicted.peer().to_owned(),
                                                presentation_epoch,
                                            );
                                            self.presentation.snap(simulation.engine());
                                            engine_runtime::network::PredictionReport {
                                                ignored: false,
                                                authoritative_tick: tick,
                                                predicted_tick: simulation.engine().tick(),
                                                replayed_ticks: 0,
                                                corrected: true,
                                                corrections: 0,
                                                pending: 0,
                                                reloaded_scene: false,
                                                world_correction_distance_m: 0.0,
                                                platform_correction_distance_m: 0.0,
                                            }
                                        },
                                    )
                                };
                                match apply_res {
                                    Ok(rep) => {
                                        *layout = bundle.layout;
                                        *confirmed_tick =
                                            (*confirmed_tick).max(rep.authoritative_tick);
                                        *corrections = rep.corrections;
                                        *full_state_resyncs = full_state_resyncs.saturating_add(1);
                                        self.stats.snapshots_received =
                                            self.stats.snapshots_received.saturating_add(1);
                                        self.stats.last_snapshot_tick = Some(
                                            self.stats
                                                .last_snapshot_tick
                                                .map_or(tick, |prev| prev.max(tick)),
                                        );
                                        self.stats.last_error = None;
                                        if rep.reloaded_scene {
                                            self.presentation.network_connect(
                                                simulation.engine(),
                                                predicted.peer().to_owned(),
                                                presentation_epoch,
                                            );
                                            self.presentation.snap(simulation.engine());
                                        } else if !rep.ignored {
                                            self.presentation
                                                .network_reconciled(simulation.engine());
                                        }
                                        if rep.corrected {
                                            merge_report(
                                                &mut combined,
                                                RollbackReport {
                                                    rolled_back: true,
                                                    from_tick: Some(rep.authoritative_tick),
                                                    resimulated_ticks: rep.replayed_ticks,
                                                    mispredictions: 1,
                                                },
                                            );
                                            self.stats.resimulated_ticks = self
                                                .stats
                                                .resimulated_ticks
                                                .saturating_add(rep.replayed_ticks);
                                        }
                                    }
                                    Err(error) => {
                                        self.stats.last_error = Some(error);
                                    }
                                }
                            }
                            Ok(None) => {}
                            Err(error) => {
                                self.stats.last_error = Some(error);
                            }
                        },
                        _ => {}
                    }
                }

                for snapshot in client.take_snapshots() {
                    if let Some(compact_bytes) = snapshot.compact_bytes() {
                        match predicted.receive_compact_state(simulation, compact_bytes, layout) {
                            Ok(rep) => {
                                self.stats.snapshots_received =
                                    self.stats.snapshots_received.saturating_add(1);
                                self.stats.last_snapshot_tick = Some(
                                    self.stats
                                        .last_snapshot_tick
                                        .map_or(snapshot.tick, |prev| prev.max(snapshot.tick)),
                                );
                                *confirmed_tick = (*confirmed_tick).max(rep.authoritative_tick);
                                *corrections = rep.corrections;
                                self.stats.last_error = None;
                                if !rep.ignored {
                                    self.presentation.network_reconciled(simulation.engine());
                                }
                                if rep.corrected {
                                    merge_report(
                                        &mut combined,
                                        RollbackReport {
                                            rolled_back: true,
                                            from_tick: Some(rep.authoritative_tick),
                                            resimulated_ticks: rep.replayed_ticks,
                                            mispredictions: 1,
                                        },
                                    );
                                    self.stats.resimulated_ticks = self
                                        .stats
                                        .resimulated_ticks
                                        .saturating_add(rep.replayed_ticks);
                                }
                            }
                            Err(error) => {
                                self.stats.last_error = Some(error.clone());
                                let can_resync = last_resync_request.is_none_or(|prev| {
                                    now.saturating_duration_since(prev) >= UDP_RESYNC_COOLDOWN
                                });
                                if can_resync && client.request_resync(error, now).is_ok() {
                                    *last_resync_request = Some(now);
                                    *resync_requests = resync_requests.saturating_add(1);
                                }
                            }
                        }
                    } else {
                        self.stats.snapshots_received =
                            self.stats.snapshots_received.saturating_add(1);
                        self.stats.last_snapshot_tick = Some(
                            self.stats
                                .last_snapshot_tick
                                .map_or(snapshot.tick, |prev| prev.max(snapshot.tick)),
                        );
                    }
                }
            }
            UdpSessionMode::RelayRollback(st) => {
                let RelayRollbackState {
                    socket,
                    relay_addr,
                    slot,
                    packets_received,
                    rollback,
                    ..
                } = st.as_mut();
                let mut remote_batches: Vec<(String, Vec<(u64, Actions)>)> = Vec::new();
                let mut buf = [0u8; MAX_UDP_PACKET_BYTES + 1];
                for _ in 0..256 {
                    let (len, from) = match socket.recv_from(&mut buf) {
                        Ok(pair) => pair,
                        Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                        Err(error)
                            if matches!(
                                error.kind(),
                                ErrorKind::ConnectionReset | ErrorKind::Interrupted
                            ) =>
                        {
                            continue;
                        }
                        Err(error) => {
                            let message = format!("UDP relay recv_from failed: {error}");
                            self.stats.last_error = Some(message.clone());
                            return Err(message);
                        }
                    };
                    if from != *relay_addr {
                        continue;
                    }
                    *packets_received = packets_received.saturating_add(1);
                    let Ok((kind, sender_slot, inner)) = decode_relay_datagram(&buf[..len]) else {
                        continue;
                    };
                    if kind == UdpRelayKind::BroadcastRoom
                        && sender_slot != *slot
                        && let Ok((header, payload)) = decode_packet(inner)
                        && header.channel == UdpChannel::UnreliableInput
                        && let Ok(envelope) = serde_json::from_slice::<PeerInputEnvelope>(payload)
                    {
                        remote_batches.push((envelope.peer, flatten_datagram(envelope.datagram)));
                    }
                }

                for (peer, batch) in remote_batches {
                    if !rollback.remote_peers().contains(&peer) {
                        continue;
                    }
                    match rollback.receive_remote_batch(&peer, &batch) {
                        Ok(report) => merge_report(&mut combined, report),
                        Err(error) => {
                            self.stats.last_error = Some(error);
                        }
                    }
                }
                if combined.rolled_back {
                    self.presentation
                        .network_reconciled(rollback.simulation().engine());
                    self.stats.resimulated_ticks = self
                        .stats
                        .resimulated_ticks
                        .saturating_add(combined.resimulated_ticks);
                }
            }
        }

        if let Some(reason) = peer_rejected {
            self.stats.connected = false;
            let message = format!("UDP session rejected: {reason}");
            self.stats.last_error = Some(message.clone());
            return Err(message);
        }

        self.refresh_stats();
        Ok(combined)
    }

    /// Applies one confirmed remote peer input directly into `RollbackSession`
    /// (relay P2P rollback mode only) and updates presentation + telemetry.
    pub fn receive_remote_input(
        &mut self,
        peer: &str,
        tick: u64,
        actions: Actions,
    ) -> Result<RollbackReport> {
        let UdpSessionMode::RelayRollback(st) = &mut self.mode else {
            return Err("receive_remote_input is only supported in UDP relay rollback mode".into());
        };
        let report = st.rollback.receive_remote_input(peer, tick, actions)?;
        if report.rolled_back {
            self.presentation
                .network_reconciled(st.rollback.simulation().engine());
            self.stats.resimulated_ticks = self
                .stats
                .resimulated_ticks
                .saturating_add(report.resimulated_ticks);
        }
        self.refresh_stats();
        Ok(report)
    }

    /// Gracefully disconnects from the UDP host or relay.
    pub fn disconnect(&mut self) -> Result<()> {
        if self.disconnected {
            return Ok(());
        }
        self.disconnected = true;
        self.stats.connected = false;
        let result = match &mut self.mode {
            UdpSessionMode::DirectAuthoritative(st) => st.client.leave(Instant::now()).map(|_| ()),
            UdpSessionMode::RelayRollback(st) => {
                if st.slot == 0
                    && let Ok(pkt) = encode_relay_datagram(
                        UdpRelayKind::UnregisterHost,
                        0,
                        st.room_code.as_bytes(),
                    )
                {
                    let _ = send_nonblocking_udp(&st.socket, &pkt, st.relay_addr);
                }
                Ok(())
            }
        };
        if let Err(error) = &result {
            self.stats.last_error = Some(error.clone());
        }
        self.refresh_stats();
        result
    }

    fn refresh_stats(&mut self) {
        let (sent, received) = mode_packet_counts(&self.mode);
        self.stats.packets_sent = sent;
        self.stats.packets_received = received;
        match &self.mode {
            UdpSessionMode::DirectAuthoritative(st) => {
                self.stats.current_tick = st.simulation.engine().tick();
                self.stats.confirmed_tick = Some(st.confirmed_tick);
                self.stats.rollbacks = st.corrections;
                self.stats.mispredictions = st.corrections;
            }
            UdpSessionMode::RelayRollback(st) => {
                self.stats.current_tick = st.rollback.current_tick();
                self.stats.confirmed_tick = st.rollback.confirmed_tick();
                self.stats.rollbacks = st.rollback.total_rollbacks();
                self.stats.mispredictions = st.rollback.total_mispredictions();
            }
        }
    }
}

fn mode_simulation(mode: &UdpSessionMode) -> &Simulation {
    match mode {
        UdpSessionMode::DirectAuthoritative(st) => &st.simulation,
        UdpSessionMode::RelayRollback(st) => st.rollback.simulation(),
    }
}

fn mode_packet_counts(mode: &UdpSessionMode) -> (u64, u64) {
    match mode {
        UdpSessionMode::DirectAuthoritative(st) => {
            let m = st.client.metrics();
            (m.packets_sent, m.packets_received)
        }
        UdpSessionMode::RelayRollback(st) => (st.packets_sent, st.packets_received),
    }
}

fn discover_remote_peers(simulation: &Simulation, local_peer: &str) -> Vec<String> {
    let mut peers = BTreeSet::new();
    let world = simulation.engine().world();
    for entity_id in world.query::<NetworkOwner>() {
        if let Some(owner) = world.get::<NetworkOwner>(&entity_id)
            && owner.peer != local_peer
            && valid_peer(&owner.peer)
        {
            peers.insert(owner.peer.clone());
        }
    }
    peers.into_iter().collect()
}

fn flatten_datagram(datagram: UdpInputDatagram) -> Vec<(u64, Actions)> {
    let mut batch = Vec::with_capacity(1 + datagram.recent_inputs.len());
    for entry in datagram.recent_inputs {
        batch.push((entry.tick, entry.actions));
    }
    batch.push((datagram.tick, datagram.actions));
    batch
}

fn merge_report(total: &mut RollbackReport, next: RollbackReport) {
    if next.rolled_back {
        total.rolled_back = true;
        total.from_tick = match (total.from_tick, next.from_tick) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        total.resimulated_ticks = total
            .resimulated_ticks
            .saturating_add(next.resimulated_ticks);
        total.mispredictions = total.mispredictions.saturating_add(next.mispredictions);
    }
}

fn join_udp_relay(relay_addr: SocketAddr, room_code: &str) -> Result<(UdpSocket, u8, u64, u64)> {
    let bind_ip = match relay_addr.ip() {
        IpAddr::V4(ip) if ip.is_loopback() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V4(_) => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        IpAddr::V6(ip) if ip.is_loopback() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        IpAddr::V6(_) => IpAddr::V6(Ipv6Addr::UNSPECIFIED),
    };
    let socket = UdpSocket::bind(SocketAddr::new(bind_ip, 0))
        .map_err(|error| format!("Failed to bind UDP relay client socket: {error}"))?;
    socket
        .set_nonblocking(true)
        .map_err(|error| format!("Failed to configure non-blocking UDP relay socket: {error}"))?;

    let join_pkt = encode_relay_datagram(UdpRelayKind::JoinRoom, 0, room_code.as_bytes())?;
    let mut packets_sent = 0u64;
    let mut packets_received = 0u64;
    send_nonblocking_udp(&socket, &join_pkt, relay_addr)?;
    packets_sent += 1;

    let start = Instant::now();
    let mut last_send = start;
    let deadline = start + UDP_HANDSHAKE_TIMEOUT;
    let mut buf = [0u8; MAX_UDP_PACKET_BYTES + 1];
    while Instant::now() < deadline {
        match socket.recv_from(&mut buf) {
            Ok((len, from)) if from == relay_addr => {
                packets_received += 1;
                if let Ok((kind, slot, payload)) = decode_relay_datagram(&buf[..len]) {
                    match kind {
                        UdpRelayKind::PeerJoined => {
                            return Ok((socket, slot, packets_sent, packets_received));
                        }
                        UdpRelayKind::Error => {
                            let reason = std::str::from_utf8(payload).unwrap_or("relay_error");
                            return Err(format!("UDP room relay rejected join: {reason}"));
                        }
                        _ => {}
                    }
                }
            }
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::WouldBlock => {}
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::ConnectionReset | ErrorKind::Interrupted
                ) => {}
            Err(error) => return Err(format!("UDP relay handshake failed: {error}")),
        }
        let now = Instant::now();
        if now.saturating_duration_since(last_send) >= DEFAULT_RESEND_INTERVAL {
            send_nonblocking_udp(&socket, &join_pkt, relay_addr)?;
            packets_sent += 1;
            last_send = now;
        }
        std::thread::sleep(UDP_HANDSHAKE_POLL_STEP);
    }
    Err(format!(
        "Timed out waiting for UDP room relay handshake at {relay_addr} for room '{room_code}'"
    ))
}

fn derive_relay_token(room_code: &str, peer: &str, slot: u8) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in room_code
        .as_bytes()
        .iter()
        .chain(b":")
        .chain(peer.as_bytes())
        .chain(&[slot])
    {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    if hash == 0 { 1 } else { hash }
}

fn send_nonblocking_udp(socket: &UdpSocket, packet: &[u8], addr: SocketAddr) -> Result<()> {
    match socket.send_to(packet, addr) {
        Ok(written) if written == packet.len() => Ok(()),
        Ok(written) => Err(format!(
            "Short UDP send: wrote {written} of {} bytes",
            packet.len()
        )),
        Err(error) if error.kind() == ErrorKind::WouldBlock => Ok(()),
        Err(error) => Err(format!("UDP send_to failed: {error}")),
    }
}

fn validate_addr(addr: SocketAddr) -> Result<()> {
    if addr.port() == 0 {
        return Err("UDP co-op address requires a non-zero port".into());
    }
    if addr.ip().is_unspecified() {
        return Err("UDP co-op address cannot use an unspecified host IP".into());
    }
    Ok(())
}

fn validate_peer(peer: &str) -> Result<()> {
    if !valid_peer(peer) {
        return Err("Co-op peer must be 1..=32 ASCII characters ([A-Za-z0-9_-])".into());
    }
    Ok(())
}

fn validate_ticket(ticket: &str) -> Result<()> {
    if !(MIN_TICKET_BYTES..=MAX_TICKET_BYTES).contains(&ticket.len())
        || !ticket.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err(format!(
            "Co-op invitation ticket must be {MIN_TICKET_BYTES}..={MAX_TICKET_BYTES} printable ASCII bytes"
        ));
    }
    Ok(())
}

pub fn validate_rollback_window(window: usize) -> Result<()> {
    if !(MIN_ROLLBACK_WINDOW..=MAX_ROLLBACK_WINDOW).contains(&window) {
        return Err(format!(
            "UDP --rollback-window must be within {MIN_ROLLBACK_WINDOW}..={MAX_ROLLBACK_WINDOW} ticks"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::PlayerRuntime;
    use engine_core::{EngineBuilder, SystemDescriptor, Transform};
    use engine_runtime::network::{
        NETWORK_INPUTS, NETWORK_OWNER, NetworkPlugin, NetworkServer, owned_action,
        udp::{AuthoritativeUdpHost, UdpRoomRelay, UdpRoomRelayConfig, UdpTransportConfig},
    };
    use serde_json::json;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    const ALICE_ID: &str = "e7910000-0000-4000-8000-000000000001";
    const BOB_ID: &str = "e7910000-0000-4000-8000-000000000002";

    fn sample_ticket(tag: &str) -> String {
        format!("desktop_udp_ticket_{tag}_0123456789abcdef0123456789")
    }

    fn fixture_simulation() -> Simulation {
        let scene: engine_model::Scene = serde_json::from_value(json!({
            "schema_version": 1,
            "id": "e7910000-0000-4000-8000-000000000000",
            "label": "Desktop UDP rollback fixture",
            "entities": {
                ALICE_ID: {
                    "label": "Alice",
                    "components": {
                        "engine.transform3d@1": Transform::default(),
                        NETWORK_OWNER: { "peer": "alice" }
                    }
                },
                BOB_ID: {
                    "label": "Bob",
                    "components": {
                        "engine.transform3d@1": Transform {
                            translation: [0.0, 2.0, 0.0],
                            ..Default::default()
                        },
                        NETWORK_OWNER: { "peer": "bob" }
                    }
                }
            }
        }))
        .unwrap();
        let mut b = EngineBuilder::new();
        b.set_application_identity(
            &engine_core::canonical_hash(&"desktop-udp-fixture-v1").unwrap(),
        )
        .unwrap();
        b.add_plugin(NetworkPlugin).unwrap();
        b.register_action("move_x", "Horizontal motion", -1.0, 1.0)
            .unwrap();
        b.add_system(
            SystemDescriptor::new("fixture.desktop_udp_motion")
                .reads(NETWORK_INPUTS)
                .reads(NETWORK_OWNER)
                .writes("engine.transform3d@1"),
            |w, c| {
                for id in w.query::<NetworkOwner>() {
                    let dx = owned_action(w, &id, "move_x");
                    let t = w
                        .get_mut::<Transform>(&id)
                        .ok_or("Missing desktop UDP fixture transform")?;
                    t.translation[0] += dx * c.dt * 4.0;
                }
                Ok(())
            },
        )
        .unwrap();
        Simulation::from_builder(b, scene, 55).unwrap()
    }

    fn move_x(v: f32) -> Actions {
        BTreeMap::from([("move_x".into(), v)])
    }

    #[test]
    fn udp_coop_config_redacts_ticket_and_validates_bounds() {
        let secret = sample_ticket("secret_alice");
        let cfg = UdpCoopJoinConfig::new(
            UdpCoopEndpoint::Direct {
                addr: "127.0.0.1:7779".parse().unwrap(),
            },
            "alice".into(),
            secret.clone(),
            DEFAULT_ROLLBACK_WINDOW,
        )
        .unwrap();
        let debug = format!("{cfg:?}");
        assert!(debug.contains("[REDACTED]"));
        assert!(!debug.contains(&secret));

        // Invalid rollback windows rejected.
        assert!(
            UdpCoopJoinConfig::new(
                UdpCoopEndpoint::Direct {
                    addr: "127.0.0.1:7779".parse().unwrap(),
                },
                "alice".into(),
                secret.clone(),
                0,
            )
            .is_err()
        );
        assert!(
            UdpCoopJoinConfig::new(
                UdpCoopEndpoint::Direct {
                    addr: "127.0.0.1:7779".parse().unwrap(),
                },
                "alice".into(),
                secret,
                MAX_ROLLBACK_WINDOW + 1,
            )
            .is_err()
        );
    }

    #[test]
    fn live_loopback_direct_udp_two_clients_converge_drop_out_rejoin_and_guard_offline_saves() {
        let alice_ticket = sample_ticket("alice");
        let bob_ticket = sample_ticket("bob");
        let server = NetworkServer::new(
            fixture_simulation(),
            "desktop-direct-udp".into(),
            BTreeMap::from([
                ("alice".into(), alice_ticket.clone()),
                ("bob".into(), bob_ticket.clone()),
            ]),
        )
        .unwrap();
        let mut host = AuthoritativeUdpHost::bind(
            server,
            UdpTransportConfig::new(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)),
        )
        .unwrap();
        let host_addr = host.local_addr();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);

        let server_thread = std::thread::spawn(move || {
            host.serve_until(stop_bg).unwrap();
            host
        });

        let alice_cfg = UdpCoopJoinConfig::new(
            UdpCoopEndpoint::Direct { addr: host_addr },
            "alice".into(),
            alice_ticket,
            8,
        )
        .unwrap();
        let bob_cfg = UdpCoopJoinConfig::new(
            UdpCoopEndpoint::Direct { addr: host_addr },
            "bob".into(),
            bob_ticket.clone(),
            8,
        )
        .unwrap();

        let mut alice_rt = PlayerRuntime::Scene(Box::new(fixture_simulation()))
            .into_udp_coop(alice_cfg)
            .unwrap();
        let mut bob = NativeUdpCoopSession::connect(bob_cfg, fixture_simulation()).unwrap();

        assert!(alice_rt.is_coop());
        assert!(alice_rt.save().is_err());
        assert!(alice_rt.pause(true).is_err());

        // Phase 1: Both clients send distinct inputs and converge via compact <= 1,200 B snapshots.
        for _ in 0..16 {
            alice_rt
                .step(engine_core::InputState {
                    actions: move_x(1.0),
                    ..Default::default()
                })
                .unwrap();
            bob.step_actions(move_x(-0.5)).unwrap();
            std::thread::sleep(Duration::from_millis(16));
        }
        // Let server advance neutral ticks and deliver compact snapshots to both peers.
        for _ in 0..12 {
            if let PlayerRuntime::UdpCoop(ref mut alice) = alice_rt {
                alice.poll_network(Instant::now()).unwrap();
            }
            bob.poll_network(Instant::now()).unwrap();
            std::thread::sleep(Duration::from_millis(16));
        }

        let PlayerRuntime::UdpCoop(ref mut alice) = alice_rt else {
            panic!("expected PlayerRuntime::UdpCoop");
        };
        assert!(alice.stats().connected);
        assert_eq!(alice.stats().transport, "UDP");
        assert!(alice.stats().snapshots_received >= 2);
        assert!(bob.stats().snapshots_received >= 2);

        let alice_sees_bob_x = alice
            .simulation()
            .engine()
            .world()
            .get::<Transform>(BOB_ID)
            .unwrap()
            .translation[0];
        let bob_sees_alice_x = bob
            .simulation()
            .engine()
            .world()
            .get::<Transform>(ALICE_ID)
            .unwrap()
            .translation[0];
        assert!(
            alice_sees_bob_x < -0.1,
            "Alice must see Bob move left via authoritative compact snapshots, got {alice_sees_bob_x}"
        );
        assert!(
            bob_sees_alice_x > 0.2,
            "Bob must see Alice move right via authoritative compact snapshots, got {bob_sees_alice_x}"
        );

        // Phase 2: Bob drops out cleanly; server and Alice continue running cleanly.
        bob.disconnect().unwrap();
        drop(bob);
        for _ in 0..12 {
            alice.step_actions(move_x(1.0)).unwrap();
            std::thread::sleep(Duration::from_millis(16));
        }
        let alice_x_after_solo = alice
            .simulation()
            .engine()
            .world()
            .get::<Transform>(ALICE_ID)
            .unwrap()
            .translation[0];
        assert!(
            alice_x_after_solo > bob_sees_alice_x + 0.1,
            "Alice should continue moving while Bob is disconnected"
        );

        // Phase 3: Bob rejoins on a brand-new client, receives reliable full-state resync + compact snapshots, and converges!
        let bob_rejoin_cfg = UdpCoopJoinConfig::new(
            UdpCoopEndpoint::Direct { addr: host_addr },
            "bob".into(),
            bob_ticket,
            8,
        )
        .unwrap();
        let mut bob_rejoined =
            NativeUdpCoopSession::connect(bob_rejoin_cfg, fixture_simulation()).unwrap();
        assert_eq!(bob_rejoined.full_state_resyncs(), 1);
        assert!(
            bob_rejoined.stats().confirmed_tick.unwrap_or(0) > 10,
            "Rejoined Bob must receive authoritative state at the running server tick"
        );
        let rejoined_sees_alice_x = bob_rejoined
            .simulation()
            .engine()
            .world()
            .get::<Transform>(ALICE_ID)
            .unwrap()
            .translation[0];
        assert!(
            (rejoined_sees_alice_x - alice_x_after_solo).abs() < 1.0,
            "Rejoined Bob should match Alice's advanced position: bob={rejoined_sees_alice_x}, alice={alice_x_after_solo}"
        );

        for _ in 0..12 {
            alice.step_actions(move_x(0.0)).unwrap();
            bob_rejoined.step_actions(move_x(1.0)).unwrap();
            std::thread::sleep(Duration::from_millis(16));
        }
        for _ in 0..12 {
            alice.poll_network(Instant::now()).unwrap();
            bob_rejoined.poll_network(Instant::now()).unwrap();
            std::thread::sleep(Duration::from_millis(16));
        }
        let bob_x_final_on_alice = alice
            .simulation()
            .engine()
            .world()
            .get::<Transform>(BOB_ID)
            .unwrap()
            .translation[0];
        assert!(
            bob_x_final_on_alice > alice_sees_bob_x + 0.1,
            "Alice must observe rejoined Bob moving right again: before={alice_sees_bob_x}, after={bob_x_final_on_alice}"
        );

        alice_rt.disconnect_coop().unwrap();
        bob_rejoined.disconnect().unwrap();
        stop.store(true, Ordering::Relaxed);
        let finished_host = server_thread.join().unwrap();
        assert!(finished_host.metrics().inputs_admitted > 0);
        assert!(finished_host.metrics().compact_snapshots_sent > 0);
        assert!(finished_host.metrics().full_state_transfers_started >= 3);
    }

    #[test]
    fn direct_udp_step_actions_and_poll_never_block_when_server_is_silent() {
        let alice_ticket = sample_ticket("nonblocking_alice");
        let bob_ticket = sample_ticket("nonblocking_bob");
        let server = NetworkServer::new(
            fixture_simulation(),
            "desktop-udp-nonblocking".into(),
            BTreeMap::from([
                ("alice".into(), alice_ticket.clone()),
                ("bob".into(), bob_ticket),
            ]),
        )
        .unwrap();
        let mut host = AuthoritativeUdpHost::bind(
            server,
            UdpTransportConfig::new(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)),
        )
        .unwrap();
        let host_addr = host.local_addr();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let server_thread = std::thread::spawn(move || {
            host.serve_until(stop_bg).unwrap();
        });

        let cfg = UdpCoopJoinConfig::new(
            UdpCoopEndpoint::Direct { addr: host_addr },
            "alice".into(),
            alice_ticket,
            8,
        )
        .unwrap();
        let mut session = NativeUdpCoopSession::connect(cfg, fixture_simulation()).unwrap();

        // Stop the server completely so zero UDP packets arrive from now on!
        stop.store(true, Ordering::Relaxed);
        server_thread.join().unwrap();

        // Even past the prediction window with zero inbound packets, stepping and polling
        // must remain strictly non-blocking and return immediately without stalling the frame loop.
        let started = Instant::now();
        for _ in 0..16 {
            session.step_actions(move_x(1.0)).unwrap();
            session.poll_network(Instant::now()).unwrap();
        }
        assert!(
            started.elapsed() < Duration::from_millis(200),
            "UDP step_actions/poll_network blocked on silent server: {:?}",
            started.elapsed()
        );
        session.disconnect().unwrap();
    }

    #[test]
    fn live_two_peer_udp_room_relay_sessions_converge_bit_exact_with_rollback() {
        let mut relay = UdpRoomRelay::bind(UdpRoomRelayConfig::new(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            0,
        )))
        .unwrap();
        let relay_addr = relay.local_addr();
        let room_code = "WAVE-17";

        // Register room host on relay so both peers can join the room.
        let host_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let reg =
            encode_relay_datagram(UdpRelayKind::RegisterHost, 0, room_code.as_bytes()).unwrap();
        host_sock.send_to(&reg, relay_addr).unwrap();

        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let relay_thread = std::thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                let _ = relay.pump_once(Instant::now());
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        std::thread::sleep(Duration::from_millis(15));

        let alice_cfg = UdpCoopJoinConfig::new(
            UdpCoopEndpoint::Relay {
                addr: relay_addr,
                room_code: room_code.into(),
            },
            "alice".into(),
            sample_ticket("relay_alice"),
            20,
        )
        .unwrap();
        let bob_cfg = UdpCoopJoinConfig::new(
            UdpCoopEndpoint::Relay {
                addr: relay_addr,
                room_code: room_code.into(),
            },
            "bob".into(),
            sample_ticket("relay_bob"),
            20,
        )
        .unwrap();

        let mut offline = fixture_simulation();
        offline
            .engine_mut()
            .set_validation_policy(engine_core::ValidationPolicy::Periodic { every: 300 })
            .unwrap();
        let mut alice = NativeUdpCoopSession::connect(alice_cfg, offline).unwrap();
        assert_eq!(
            alice.simulation().engine().validation_policy(),
            engine_core::ValidationPolicy::Full
        );
        let mut bob = NativeUdpCoopSession::connect(bob_cfg, fixture_simulation()).unwrap();
        alice.set_desync_tracking(true);
        bob.set_desync_tracking(true);
        assert_eq!(alice.stats().transport, "UDP-RELAY");
        assert_eq!(bob.stats().transport, "UDP-RELAY");

        // Advance 12 ticks with changing inputs so rollback triggers across the live UDP relay!
        for tick in 0..12u64 {
            let a_in = if tick < 6 { move_x(1.0) } else { move_x(-0.5) };
            let b_in = if tick < 4 { move_x(-1.0) } else { move_x(0.75) };
            alice.step_actions(a_in).unwrap();
            bob.step_actions(b_in).unwrap();
            std::thread::sleep(Duration::from_millis(4));
        }

        // Drain final relayed packets until both peers confirm tick 11.
        for _ in 0..30 {
            alice.poll_network(Instant::now()).unwrap();
            bob.poll_network(Instant::now()).unwrap();
            if alice.stats().confirmed_tick == Some(11) && bob.stats().confirmed_tick == Some(11) {
                break;
            }
            std::thread::sleep(Duration::from_millis(3));
        }

        assert_eq!(alice.stats().confirmed_tick, Some(11));
        assert_eq!(bob.stats().confirmed_tick, Some(11));
        assert!(alice.stats().rollbacks > 0 || bob.stats().rollbacks > 0);
        assert!(!alice.snapshot_ring().is_empty());
        assert!(!bob.snapshot_ring().is_empty());
        let bob_fast = bob.fast_state_hash().unwrap();
        assert!(alice.verify_fast_state_hash(&bob_fast).unwrap());
        assert_eq!(alice.fast_state_hash().unwrap(), bob_fast);
        for t in 1..=12u64 {
            let b_tick_hash = bob.fast_state_hash_at(t).expect("bob tracked fast hash");
            assert_eq!(
                alice.verify_desync_at(t, &b_tick_hash),
                Some(false),
                "UDP relay peers must match at confirmed tick {t}"
            );
        }
        assert_eq!(
            alice.rollback().unwrap().state_hash().unwrap(),
            bob.rollback().unwrap().state_hash().unwrap()
        );
        assert_eq!(
            alice.simulation().try_checkpoint().unwrap(),
            bob.simulation().try_checkpoint().unwrap()
        );

        alice.disconnect().unwrap();
        bob.disconnect().unwrap();
        stop.store(true, Ordering::Relaxed);
        relay_thread.join().unwrap();
    }
}
