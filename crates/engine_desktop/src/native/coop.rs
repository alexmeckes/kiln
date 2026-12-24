//! Native desktop co-op client session over transport-agnostic authoritative RPC.
//!
//! Credentials stay strictly host-side: `CoopJoinConfig` redacts tickets in `Debug`
//! and error paths, and tickets never enter simulation checkpoints or stats.
use crate::Result;
use engine_core::FastSnapshotRing;
use engine_runtime::{
    Simulation,
    network::{
        Actions, FrameUpdate, InputAdmission, InputPacket, MAX_FUTURE_TICKS, NetworkIdentity,
        PredictedClient, PredictionReport, ServerFrame,
        transport::{NativeClientConfig, NativeNetworkClient},
        valid_peer,
    },
    presentation::PresentationHistory,
};
use serde::Serialize;
use std::{collections::BTreeMap, fmt, fs, io::Read, net::SocketAddr, path::Path};

pub const MAX_TICKET_FILE_BYTES: usize = 64 * 1024;
pub const MIN_TICKET_BYTES: usize = 32;
pub const MAX_TICKET_BYTES: usize = 256;
pub const MIN_COOP_LEAD: u8 = 1;
pub const MAX_COOP_LEAD: u8 = (MAX_FUTURE_TICKS - 1) as u8;
pub const DEFAULT_COOP_LEAD: u8 = 2;

/// Validated join parameters for a native desktop co-op client.
///
/// `Debug` always redacts `ticket` so private invitations never leak into logs.
#[derive(Clone, PartialEq, Eq)]
pub struct CoopJoinConfig {
    pub addr: SocketAddr,
    pub peer: String,
    pub ticket: String,
    pub lead: u8,
}

impl fmt::Debug for CoopJoinConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CoopJoinConfig")
            .field("addr", &self.addr)
            .field("peer", &self.peer)
            .field("ticket", &"[REDACTED]")
            .field("lead", &self.lead)
            .finish()
    }
}

impl CoopJoinConfig {
    pub fn new(addr: SocketAddr, peer: String, ticket: String, lead: u8) -> Result<Self> {
        let config = Self {
            addr,
            peer,
            ticket,
            lead,
        };
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<()> {
        validate_addr(self.addr)?;
        validate_peer(&self.peer)?;
        validate_ticket(&self.ticket)?;
        validate_lead(self.lead)?;
        Ok(())
    }

    /// Load a private peer invitation ticket from either a JSON peer-to-ticket map
    /// (`{"alice": "<32..256 ASCII>"}`) or a single-line ticket file, enforcing a
    /// strict 64 KiB read bound and never echoing secret bytes in error messages.
    pub fn from_ticket_file(
        addr: SocketAddr,
        peer: String,
        ticket_file: &Path,
        lead: u8,
    ) -> Result<Self> {
        validate_addr(addr)?;
        validate_peer(&peer)?;
        validate_lead(lead)?;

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

        Self::new(addr, peer, ticket, lead)
    }
}

fn validate_addr(addr: SocketAddr) -> Result<()> {
    if addr.port() == 0 {
        return Err("Co-op server address requires a non-zero port".into());
    }
    if addr.ip().is_unspecified() {
        return Err("Co-op server address cannot use an unspecified host IP".into());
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

fn validate_lead(lead: u8) -> Result<()> {
    if !(MIN_COOP_LEAD..=MAX_COOP_LEAD).contains(&lead) {
        return Err(format!(
            "Co-op prediction lead must be within {MIN_COOP_LEAD}..={MAX_COOP_LEAD} ticks"
        ));
    }
    Ok(())
}

/// Transport boundary for native co-op client RPCs.
///
/// Matches the exact authoritative contract in `engine_runtime::network` so
/// concrete transports (such as `NativeNetworkClient` over persistent TCP or
/// deterministic in-memory loopback servers) plug in without protocol glue.
pub trait CoopTransport {
    fn join(&mut self, peer: &str, ticket: &str, identity: NetworkIdentity) -> Result<ServerFrame>;

    fn send_input(&mut self, ticket: &str, packet: InputPacket) -> Result<InputAdmission>;

    fn poll_update(
        &mut self,
        peer: &str,
        ticket: &str,
        generation: u64,
        acknowledged: Option<String>,
    ) -> Result<FrameUpdate>;

    fn poll(&mut self, peer: &str, ticket: &str, generation: u64) -> Result<ServerFrame>;

    fn disconnect(&mut self, peer: &str, ticket: &str, generation: u64) -> Result<()>;
}

impl CoopTransport for NativeNetworkClient {
    fn join(&mut self, peer: &str, ticket: &str, identity: NetworkIdentity) -> Result<ServerFrame> {
        NativeNetworkClient::join(self, peer, ticket, identity)
    }

    fn send_input(&mut self, ticket: &str, packet: InputPacket) -> Result<InputAdmission> {
        NativeNetworkClient::send_input(self, ticket, packet).map(|receipt| receipt.admission)
    }

    fn poll_update(
        &mut self,
        peer: &str,
        ticket: &str,
        generation: u64,
        acknowledged: Option<String>,
    ) -> Result<FrameUpdate> {
        NativeNetworkClient::poll_update(self, peer, ticket, generation, acknowledged)
    }

    fn poll(&mut self, peer: &str, ticket: &str, generation: u64) -> Result<ServerFrame> {
        NativeNetworkClient::poll(self, peer, ticket, generation)
    }

    fn disconnect(&mut self, peer: &str, ticket: &str, generation: u64) -> Result<()> {
        NativeNetworkClient::disconnect(self, peer, ticket, generation)
    }
}

impl NativeCoopSession<NativeNetworkClient> {
    /// Connect over persistent `TCP_NODELAY` framing to a live `NativeNetworkHost`
    /// and bind a predictive native desktop co-op session.
    pub fn connect_tcp(config: CoopJoinConfig, simulation: Simulation) -> Result<Self> {
        config.validate()?;
        let client = NativeNetworkClient::connect(config.addr, NativeClientConfig::default())?;
        Self::connect(client, config, simulation)
    }
}

/// Host-only telemetry for an active or disconnected native co-op session.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct CoopStats {
    pub connected: bool,
    pub peer: String,
    pub generation: u64,
    pub server_tick: u64,
    pub predicted_tick: u64,
    pub reconciliations: u64,
    pub late_inputs: u64,
    pub scene_reloads: u64,
    pub last_error: Option<String>,
}

/// Client-side authoritative co-op session driving `PredictedClient` and
/// `PresentationHistory` over any `CoopTransport`.
pub struct NativeCoopSession<T: CoopTransport> {
    transport: T,
    config: CoopJoinConfig,
    simulation: Simulation,
    client: PredictedClient,
    presentation: PresentationHistory,
    snapshots: FastSnapshotRing,
    acknowledged: Option<String>,
    sequence: u64,
    stats: CoopStats,
    disconnected: bool,
}

impl<T: CoopTransport> fmt::Debug for NativeCoopSession<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativeCoopSession")
            .field("config", &self.config)
            .field("sequence", &self.sequence)
            .field("stats", &self.stats)
            .field("disconnected", &self.disconnected)
            .finish()
    }
}

impl<T: CoopTransport> NativeCoopSession<T> {
    /// Join an authoritative co-op session, bind `PredictedClient`, and initialize
    /// `PresentationHistory` from the welcome frame.
    pub fn connect(
        mut transport: T,
        config: CoopJoinConfig,
        mut simulation: Simulation,
    ) -> Result<Self> {
        config.validate()?;
        let identity = NetworkIdentity::of(&simulation);
        let frame = transport.join(&config.peer, &config.ticket, identity)?;
        let generation = frame.generation;
        let presentation_epoch = frame.presentation_epoch;
        let server_tick = frame.checkpoint.tick;
        let late_inputs = frame.late_inputs;
        let sequence = frame.received_sequence;

        let client = match PredictedClient::connect(&mut simulation, frame, u64::from(config.lead))
        {
            Ok(client) => client,
            Err(error) => {
                let _ = transport.disconnect(&config.peer, &config.ticket, generation);
                return Err(error);
            }
        };

        let acknowledged = client.acknowledged_frame().ok();
        let mut presentation = PresentationHistory::default();
        presentation.set_enabled(true, simulation.engine());
        presentation.network_connect(
            simulation.engine(),
            client.peer().to_owned(),
            presentation_epoch,
        );
        presentation.snap(simulation.engine());

        let stats = CoopStats {
            connected: true,
            peer: config.peer.clone(),
            generation: client.generation(),
            server_tick,
            predicted_tick: simulation.engine().tick(),
            reconciliations: 0,
            late_inputs,
            scene_reloads: 0,
            last_error: None,
        };

        let mut snapshots = FastSnapshotRing::new((MAX_FUTURE_TICKS as usize).saturating_add(2));
        let _ = snapshots.capture(simulation.engine());

        Ok(Self {
            transport,
            config,
            simulation,
            client,
            presentation,
            snapshots,
            acknowledged,
            sequence,
            stats,
            disconnected: false,
        })
    }

    /// Predict one local input tick, send the resulting `InputPacket`, poll for a
    /// delta `FrameUpdate` (falling back to full `ServerFrame` if needed),
    /// reconcile `PredictedClient`, and advance `PresentationHistory`.
    pub fn step_actions(&mut self, actions: Actions) -> Result<PredictionReport> {
        if self.disconnected || !self.stats.connected {
            return Err("Co-op session is disconnected".into());
        }

        let packet = match self.client.predict(&mut self.simulation, actions) {
            Ok(packet) => packet,
            Err(error) => {
                self.stats.last_error = Some(error.clone());
                return Err(error);
            }
        };
        self.sequence = packet.sequence;
        self.stats.predicted_tick = self.simulation.engine().tick();
        let _ = self.snapshots.capture(self.simulation.engine());
        self.presentation.observe(self.simulation.engine());

        let epoch_before = self.client.authoritative_frame().ownership_epoch;
        let admission = match self.transport.send_input(&self.config.ticket, packet) {
            Ok(admission) => Some(admission),
            Err(error) if error == "Stale session or ownership epoch" => {
                // Host may have advanced ownership_epoch (transfer or live scene hot-reload);
                // poll the authoritative frame to reconcile before deciding whether this failed.
                let report = self.poll_authoritative()?;
                if report.reloaded_scene
                    || self.client.authoritative_frame().ownership_epoch > epoch_before
                {
                    return Ok(report);
                }
                self.stats.last_error = Some(error.clone());
                return Err(error);
            }
            Err(error) => {
                self.stats.last_error = Some(error.clone());
                return Err(error);
            }
        };
        if admission == Some(InputAdmission::Late) {
            self.stats.late_inputs = self.stats.late_inputs.saturating_add(1);
        }

        self.poll_authoritative()
    }

    /// Poll the server for the latest authoritative delta (with automatic fallback
    /// to a full `ServerFrame` on delta failure or base mismatch), reconcile
    /// `PredictedClient`, and update `PresentationHistory`.
    pub fn poll_authoritative(&mut self) -> Result<PredictionReport> {
        if self.disconnected || !self.stats.connected {
            return Err("Co-op session is disconnected".into());
        }

        let frame = self.fetch_authoritative_frame()?;
        let presentation_epoch = frame.presentation_epoch;
        let frame_late_inputs = frame.late_inputs;

        let presentation = &mut self.presentation;
        let report = self
            .client
            .receive_with_authoritative(&mut self.simulation, frame, |authoritative| {
                presentation.network_observe(authoritative, presentation_epoch);
            })
            .inspect_err(|error| {
                self.stats.last_error = Some(error.clone());
            })?;

        if report.reloaded_scene {
            self.stats.scene_reloads = self.stats.scene_reloads.saturating_add(1);
            self.presentation.network_connect(
                self.simulation.engine(),
                self.client.peer().to_owned(),
                presentation_epoch,
            );
            self.presentation.snap(self.simulation.engine());
            self.snapshots.clear();
            let _ = self.snapshots.capture(self.simulation.engine());
        } else if !report.ignored {
            self.presentation
                .network_reconciled(self.simulation.engine());
            let _ = self.snapshots.capture(self.simulation.engine());
        }

        self.acknowledged = self.client.acknowledged_frame().ok();
        self.stats.server_tick = report.authoritative_tick;
        self.stats.predicted_tick = report.predicted_tick;
        self.stats.reconciliations = report.corrections;
        self.stats.late_inputs = self.stats.late_inputs.max(frame_late_inputs);
        self.stats.last_error = None;
        Ok(report)
    }

    fn fetch_authoritative_frame(&mut self) -> Result<ServerFrame> {
        let generation = self.client.generation();
        match self.transport.poll_update(
            &self.config.peer,
            &self.config.ticket,
            generation,
            self.acknowledged.clone(),
        ) {
            Ok(update) => match update.reconstruct(Some(self.client.authoritative_frame())) {
                Ok(frame) => Ok(frame),
                Err(_) => {
                    self.acknowledged = None;
                    self.transport
                        .poll(&self.config.peer, &self.config.ticket, generation)
                        .inspect_err(|error| {
                            self.stats.last_error = Some(error.clone());
                        })
                }
            },
            Err(_) => {
                self.acknowledged = None;
                self.transport
                    .poll(&self.config.peer, &self.config.ticket, generation)
                    .inspect_err(|error| {
                        self.stats.last_error = Some(error.clone());
                    })
            }
        }
    }

    /// Idempotent clean disconnect; also invoked automatically on drop.
    pub fn disconnect(&mut self) -> Result<()> {
        if self.disconnected {
            return Ok(());
        }
        self.disconnected = true;
        self.stats.connected = false;
        self.presentation.network_disconnect();
        self.presentation.snap(self.simulation.engine());
        if let Err(error) = self.transport.disconnect(
            &self.config.peer,
            &self.config.ticket,
            self.client.generation(),
        ) {
            self.stats.last_error = Some(error.clone());
            return Err(error);
        }
        Ok(())
    }

    pub fn simulation(&self) -> &Simulation {
        &self.simulation
    }

    pub fn stats(&self) -> &CoopStats {
        &self.stats
    }

    pub fn presentation(&self) -> &PresentationHistory {
        &self.presentation
    }

    /// Bounded in-memory [`FastSnapshotRing`] capturing predicted and reconciled states
    /// without JSON serialization.
    pub fn snapshot_ring(&self) -> &FastSnapshotRing {
        &self.snapshots
    }

    /// Deterministic O(dirty) 32-byte Merkle-chunk state fingerprint of the local
    /// simulation state for zero-allocation desync verification.
    pub fn fast_state_hash(&self) -> Result<[u8; 32]> {
        self.simulation.engine().fast_state_hash()
    }

    /// Compares the local simulation state against `expected` using O(dirty) 32-byte
    /// Merkle-chunk hashing.
    pub fn verify_fast_state_hash(&self, expected: &[u8; 32]) -> Result<bool> {
        Ok(self.fast_state_hash()? == *expected)
    }

    pub fn presentation_mut(&mut self) -> &mut PresentationHistory {
        &mut self.presentation
    }

    pub fn set_render_elapsed(&mut self, seconds: f32) -> Result<()> {
        self.presentation.network_elapsed(seconds)
    }

    pub fn config(&self) -> &CoopJoinConfig {
        &self.config
    }

    pub fn acknowledged(&self) -> Option<&str> {
        self.acknowledged.as_deref()
    }

    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    pub fn transport(&self) -> &T {
        &self.transport
    }

    pub fn transport_mut(&mut self) -> &mut T {
        &mut self.transport
    }
}

impl<T: CoopTransport> Drop for NativeCoopSession<T> {
    fn drop(&mut self) {
        let _ = self.disconnect();
    }
}

#[cfg(test)]
#[path = "coop_tests.rs"]
mod tests;
