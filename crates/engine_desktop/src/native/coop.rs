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
mod tests {
    use super::*;
    use engine_core::{EngineBuilder, SystemDescriptor, Transform};
    use engine_runtime::network::{
        NETWORK_INPUTS, NETWORK_OWNER, NetworkPlugin, NetworkServer, owned_action,
    };
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    const ALICE_ENTITY: &str = "c00b0000-0000-4000-8000-000000000001";
    const BOB_ENTITY: &str = "c00b0000-0000-4000-8000-000000000002";

    fn test_addr() -> SocketAddr {
        "127.0.0.1:45100".parse().unwrap()
    }

    fn test_ticket(peer: &str) -> String {
        format!("coop-test-secret-{peer}-ticket-0000000000000000")
    }

    fn test_scene() -> engine_model::Scene {
        serde_json::from_value(json!({
            "schema_version": 1,
            "id": "c00b0000-0000-4000-8000-000000000000",
            "label": "Co-op loopback fixture",
            "entities": {
                ALICE_ENTITY: {
                    "label": "Alice",
                    "components": {
                        "engine.transform3d@1": Transform::default(),
                        NETWORK_OWNER: { "peer": "alice" }
                    }
                },
                BOB_ENTITY: {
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
        .unwrap()
    }

    fn test_simulation() -> Simulation {
        let mut builder = EngineBuilder::new();
        builder
            .set_application_identity(
                &engine_core::canonical_hash(&"desktop-coop-test-v1").unwrap(),
            )
            .unwrap();
        builder.add_plugin(NetworkPlugin).unwrap();
        builder
            .register_action("move_x", "Horizontal motion", -1.0, 1.0)
            .unwrap();
        builder
            .add_system(
                SystemDescriptor::new("test.coop_motion")
                    .reads(NETWORK_INPUTS)
                    .reads(NETWORK_OWNER)
                    .writes("engine.transform3d@1"),
                |world, ctx| {
                    for id in world.query::<engine_runtime::network::NetworkOwner>() {
                        let dx = owned_action(world, &id, "move_x");
                        world
                            .get_mut::<Transform>(&id)
                            .ok_or("Missing entity transform")?
                            .translation[0] += dx * ctx.dt * 6.0;
                    }
                    Ok(())
                },
            )
            .unwrap();
        Simulation::from_builder(builder, test_scene(), 42).unwrap()
    }

    fn test_server() -> Arc<Mutex<NetworkServer>> {
        let tickets = BTreeMap::from([
            ("alice".into(), test_ticket("alice")),
            ("bob".into(), test_ticket("bob")),
        ]);
        Arc::new(Mutex::new(
            NetworkServer::new(test_simulation(), "coop-session-1".into(), tickets).unwrap(),
        ))
    }

    fn move_x(value: f32) -> Actions {
        BTreeMap::from([("move_x".into(), value)])
    }

    struct LoopbackCoopTransport {
        server: Arc<Mutex<NetworkServer>>,
        delta_updates: usize,
        full_updates: usize,
        poll_fallbacks: usize,
        disconnect_calls: usize,
        fail_next_poll_update: bool,
        corrupt_next_delta: bool,
        force_next_input_tick: Option<u64>,
    }

    impl LoopbackCoopTransport {
        fn new(server: Arc<Mutex<NetworkServer>>) -> Self {
            Self {
                server,
                delta_updates: 0,
                full_updates: 0,
                poll_fallbacks: 0,
                disconnect_calls: 0,
                fail_next_poll_update: false,
                corrupt_next_delta: false,
                force_next_input_tick: None,
            }
        }
    }

    impl CoopTransport for LoopbackCoopTransport {
        fn join(
            &mut self,
            peer: &str,
            ticket: &str,
            identity: NetworkIdentity,
        ) -> Result<ServerFrame> {
            self.server.lock().unwrap().connect(peer, ticket, &identity)
        }

        fn send_input(&mut self, ticket: &str, mut packet: InputPacket) -> Result<InputAdmission> {
            if let Some(tick) = self.force_next_input_tick.take() {
                packet.tick = tick;
            }
            self.server.lock().unwrap().submit(ticket, packet)
        }

        fn poll_update(
            &mut self,
            peer: &str,
            ticket: &str,
            generation: u64,
            acknowledged: Option<String>,
        ) -> Result<FrameUpdate> {
            if self.fail_next_poll_update {
                self.fail_next_poll_update = false;
                return Err("Simulated delta poll transport error".into());
            }
            let mut update = self.server.lock().unwrap().poll_update(
                peer,
                ticket,
                generation,
                acknowledged.as_deref(),
            )?;
            if self.corrupt_next_delta {
                self.corrupt_next_delta = false;
                if let FrameUpdate::Delta { result, .. } = &mut update {
                    *result = "0".repeat(64);
                }
            }
            match &update {
                FrameUpdate::Delta { .. } => self.delta_updates += 1,
                FrameUpdate::Full { .. } => self.full_updates += 1,
            }
            Ok(update)
        }

        fn poll(&mut self, peer: &str, ticket: &str, generation: u64) -> Result<ServerFrame> {
            self.poll_fallbacks += 1;
            self.server.lock().unwrap().poll(peer, ticket, generation)
        }

        fn disconnect(&mut self, peer: &str, ticket: &str, generation: u64) -> Result<()> {
            self.disconnect_calls += 1;
            self.server
                .lock()
                .unwrap()
                .disconnect(peer, ticket, generation)
        }
    }

    #[test]
    fn coop_config_validates_bounds_and_redacts_ticket_in_debug() {
        let secret = test_ticket("alice");
        let cfg = CoopJoinConfig::new(test_addr(), "alice".into(), secret.clone(), 2).unwrap();
        let debug = format!("{cfg:?}");
        assert!(debug.contains("[REDACTED]"));
        assert!(!debug.contains(&secret));
        assert!(!debug.contains("coop-test-secret"));

        // Invalid ports / unspecified IPs
        assert!(
            CoopJoinConfig::new(
                "127.0.0.1:0".parse().unwrap(),
                "alice".into(),
                secret.clone(),
                2
            )
            .is_err()
        );
        assert!(
            CoopJoinConfig::new(
                "0.0.0.0:45100".parse().unwrap(),
                "alice".into(),
                secret.clone(),
                2
            )
            .is_err()
        );
        assert!(
            CoopJoinConfig::new(
                "[::]:45100".parse().unwrap(),
                "alice".into(),
                secret.clone(),
                2
            )
            .is_err()
        );

        // Invalid peers
        for bad_peer in ["", "alice!", "a b", &"a".repeat(33)] {
            assert!(
                CoopJoinConfig::new(test_addr(), bad_peer.into(), secret.clone(), 2).is_err(),
                "expected peer '{bad_peer}' to fail"
            );
        }

        // Invalid tickets must fail without echoing the secret
        for bad_ticket in [
            "short-secret-ticket".to_owned(),
            "x".repeat(MAX_TICKET_BYTES + 1),
            format!("{} with space", "a".repeat(32)),
        ] {
            let err = CoopJoinConfig::new(test_addr(), "alice".into(), bad_ticket.clone(), 2)
                .unwrap_err();
            assert!(!err.contains(&bad_ticket));
        }

        // Invalid leads
        assert!(CoopJoinConfig::new(test_addr(), "alice".into(), secret.clone(), 0).is_err());
        assert!(CoopJoinConfig::new(test_addr(), "alice".into(), secret, 8).is_err());
    }

    #[test]
    fn coop_config_from_ticket_file_loads_json_map_and_single_line_with_bounds() {
        let temp = tempfile::tempdir().unwrap();
        let alice_secret = test_ticket("alice");
        let bob_secret = test_ticket("bob");

        // JSON map
        let json_path = temp.path().join("tickets.json");
        fs::write(
            &json_path,
            serde_json::to_string(&json!({
                "alice": alice_secret,
                "bob": bob_secret,
            }))
            .unwrap(),
        )
        .unwrap();
        let alice_cfg =
            CoopJoinConfig::from_ticket_file(test_addr(), "alice".into(), &json_path, 3).unwrap();
        assert_eq!(alice_cfg.ticket, alice_secret);
        assert_eq!(alice_cfg.lead, 3);

        let missing_err =
            CoopJoinConfig::from_ticket_file(test_addr(), "charlie".into(), &json_path, 2)
                .unwrap_err();
        assert!(!missing_err.contains(&alice_secret));
        assert!(!missing_err.contains(&bob_secret));

        // Single-line raw ticket file
        let raw_path = temp.path().join("alice.ticket");
        fs::write(&raw_path, format!("{alice_secret}\n")).unwrap();
        let raw_cfg =
            CoopJoinConfig::from_ticket_file(test_addr(), "alice".into(), &raw_path, 1).unwrap();
        assert_eq!(raw_cfg.ticket, alice_secret);

        // Multi-line raw file rejected
        let multiline_path = temp.path().join("multi.ticket");
        fs::write(&multiline_path, format!("{alice_secret}\n{bob_secret}\n")).unwrap();
        assert!(
            CoopJoinConfig::from_ticket_file(test_addr(), "alice".into(), &multiline_path, 2)
                .is_err()
        );

        // Empty file rejected
        let empty_path = temp.path().join("empty.ticket");
        fs::write(&empty_path, "   \n").unwrap();
        assert!(
            CoopJoinConfig::from_ticket_file(test_addr(), "alice".into(), &empty_path, 2).is_err()
        );

        // Malformed JSON rejected without leaking secret text
        let bad_json_path = temp.path().join("bad.json");
        fs::write(&bad_json_path, format!("{{\"alice\":\"{alice_secret}\"")).unwrap();
        let bad_json_err =
            CoopJoinConfig::from_ticket_file(test_addr(), "alice".into(), &bad_json_path, 2)
                .unwrap_err();
        assert!(!bad_json_err.contains(&alice_secret));

        // Oversized file (> 64 KiB) rejected
        let big_path = temp.path().join("oversized.ticket");
        fs::write(&big_path, "a".repeat(MAX_TICKET_FILE_BYTES + 1)).unwrap();
        assert!(
            CoopJoinConfig::from_ticket_file(test_addr(), "alice".into(), &big_path, 2).is_err()
        );
    }

    #[test]
    fn coop_two_peer_sessions_converge_with_delta_reconciliation_and_presentation() {
        let server = test_server();
        let alice_cfg =
            CoopJoinConfig::new(test_addr(), "alice".into(), test_ticket("alice"), 2).unwrap();
        let bob_cfg =
            CoopJoinConfig::new(test_addr(), "bob".into(), test_ticket("bob"), 2).unwrap();

        let mut alice = NativeCoopSession::connect(
            LoopbackCoopTransport::new(server.clone()),
            alice_cfg,
            test_simulation(),
        )
        .unwrap();
        let mut bob = NativeCoopSession::connect(
            LoopbackCoopTransport::new(server.clone()),
            bob_cfg,
            test_simulation(),
        )
        .unwrap();

        // Session Debug must redact secrets too
        let session_debug = format!("{alice:?}");
        assert!(session_debug.contains("[REDACTED]"));
        assert!(!session_debug.contains(&test_ticket("alice")));

        assert!(alice.stats().connected);
        assert!(bob.stats().connected);
        assert_eq!(alice.stats().generation, 1);
        assert_eq!(bob.stats().generation, 1);
        assert!(alice.acknowledged().is_some());

        // Step 24 ticks with distinct per-peer actions so both clients predict locally,
        // submit packets, step authoritative server, and reconcile via delta updates.
        for _ in 0..24 {
            alice.step_actions(move_x(1.0)).unwrap();
            bob.step_actions(move_x(-0.5)).unwrap();
            server.lock().unwrap().tick().unwrap();
            alice.poll_authoritative().unwrap();
            bob.poll_authoritative().unwrap();
        }

        // Advance server through remaining lead window so all queued packets are applied,
        // then drain authoritative frames onto both sessions.
        for _ in 0..4 {
            server.lock().unwrap().tick().unwrap();
            alice.poll_authoritative().unwrap();
            bob.poll_authoritative().unwrap();
        }

        assert!(alice.transport().delta_updates > 0);
        assert!(bob.transport().delta_updates > 0);
        assert_eq!(alice.transport().poll_fallbacks, 0);
        assert_eq!(bob.transport().poll_fallbacks, 0);
        assert!(alice.stats().reconciliations > 0);
        assert!(bob.stats().reconciliations > 0);
        assert_eq!(alice.stats().last_error, None);
        assert_eq!(bob.stats().last_error, None);
        assert!(alice.sequence() == 24);
        assert!(bob.sequence() == 24);
        assert!(!alice.snapshot_ring().is_empty());
        assert!(!bob.snapshot_ring().is_empty());
        assert_eq!(
            alice.snapshot_ring().latest().unwrap().tick(),
            alice.simulation().engine().tick()
        );

        // PresentationHistory tracked authoritative remote frames cleanly
        alice.set_render_elapsed(0.016).unwrap();
        let pres_status = alice.presentation().status();
        assert!(pres_status.enabled);
        assert!(pres_status.network_buffered_frames > 0);
        assert!(pres_status.network_cursor.is_some());

        // Exact authoritative state convergence across server, alice, and bob!
        let server_guard = server.lock().unwrap();
        let expected_hash = server_guard.simulation().engine().state_hash().unwrap();
        let expected_tick = server_guard.simulation().engine().tick();
        assert_eq!(alice.stats().server_tick, expected_tick);
        assert_eq!(bob.stats().server_tick, expected_tick);
        assert_eq!(
            alice.simulation().engine().state_hash().unwrap(),
            expected_hash
        );
        assert_eq!(
            bob.simulation().engine().state_hash().unwrap(),
            expected_hash
        );

        let alice_x = alice
            .simulation()
            .engine()
            .world()
            .get::<Transform>(ALICE_ENTITY)
            .unwrap()
            .translation[0];
        let bob_x = bob
            .simulation()
            .engine()
            .world()
            .get::<Transform>(BOB_ENTITY)
            .unwrap()
            .translation[0];
        assert!(alice_x > 2.0, "expected alice_x > 2.0, got {alice_x}");
        assert!(bob_x < -1.0, "expected bob_x < -1.0, got {bob_x}");
        drop(server_guard);

        alice.disconnect().unwrap();
        bob.disconnect().unwrap();
    }

    #[test]
    fn coop_session_falls_back_to_full_poll_on_delta_error_or_corruption() {
        let server = test_server();
        let cfg =
            CoopJoinConfig::new(test_addr(), "alice".into(), test_ticket("alice"), 2).unwrap();
        let mut session = NativeCoopSession::connect(
            LoopbackCoopTransport::new(server.clone()),
            cfg,
            test_simulation(),
        )
        .unwrap();

        // 1) Transport error on poll_update -> falls back to full poll
        session.transport_mut().fail_next_poll_update = true;
        session.step_actions(move_x(1.0)).unwrap();
        server.lock().unwrap().tick().unwrap();
        session.transport_mut().fail_next_poll_update = true;
        session.poll_authoritative().unwrap();
        assert_eq!(session.transport().poll_fallbacks, 2);
        assert!(session.acknowledged().is_some());

        // Resync server's replication_base via a normal poll_update so the next tick produces a Delta
        server.lock().unwrap().tick().unwrap();
        session.poll_authoritative().unwrap();
        assert_eq!(session.transport().poll_fallbacks, 2);

        // 2) Corrupt delta checksum -> fails reconstruct -> falls back to full poll
        server.lock().unwrap().tick().unwrap();
        session.transport_mut().corrupt_next_delta = true;
        session.poll_authoritative().unwrap();
        assert_eq!(session.transport().poll_fallbacks, 3);
        assert!(session.acknowledged().is_some());

        // 3) Next ticks resync and resume clean delta updates without further fallback
        server.lock().unwrap().tick().unwrap();
        session.poll_authoritative().unwrap();
        server.lock().unwrap().tick().unwrap();
        session.poll_authoritative().unwrap();
        assert_eq!(session.transport().poll_fallbacks, 3);
        assert!(session.transport().delta_updates >= 2);

        let expected_hash = server
            .lock()
            .unwrap()
            .simulation()
            .engine()
            .state_hash()
            .unwrap();
        assert_eq!(
            session.simulation().engine().state_hash().unwrap(),
            expected_hash
        );
    }

    #[test]
    fn coop_session_disconnect_is_idempotent_and_runs_on_drop() {
        let server = test_server();
        let alice_cfg =
            CoopJoinConfig::new(test_addr(), "alice".into(), test_ticket("alice"), 2).unwrap();
        let mut alice = NativeCoopSession::connect(
            LoopbackCoopTransport::new(server.clone()),
            alice_cfg,
            test_simulation(),
        )
        .unwrap();
        let generation = alice.stats().generation;

        alice.disconnect().unwrap();
        assert!(!alice.stats().connected);
        assert_eq!(alice.transport().disconnect_calls, 1);

        // Second disconnect is idempotent and does not hit transport again
        alice.disconnect().unwrap();
        assert_eq!(alice.transport().disconnect_calls, 1);

        // Further stepping/polling is rejected cleanly
        assert!(alice.step_actions(move_x(1.0)).is_err());
        assert!(alice.poll_authoritative().is_err());

        // Server rejects stale disconnected generation
        assert!(
            server
                .lock()
                .unwrap()
                .poll("alice", &test_ticket("alice"), generation)
                .is_err()
        );

        // Drop automatically disconnects an active session
        let bob_cfg =
            CoopJoinConfig::new(test_addr(), "bob".into(), test_ticket("bob"), 2).unwrap();
        let bob_generation;
        {
            let bob = NativeCoopSession::connect(
                LoopbackCoopTransport::new(server.clone()),
                bob_cfg,
                test_simulation(),
            )
            .unwrap();
            bob_generation = bob.stats().generation;
            assert!(
                server
                    .lock()
                    .unwrap()
                    .poll("bob", &test_ticket("bob"), bob_generation)
                    .is_ok()
            );
        }
        assert!(
            server
                .lock()
                .unwrap()
                .poll("bob", &test_ticket("bob"), bob_generation)
                .is_err()
        );
    }

    #[test]
    fn coop_session_rejects_bad_ticket_and_tracks_late_inputs() {
        let server = test_server();
        let wrong_ticket = test_ticket("bob");
        let bad_cfg =
            CoopJoinConfig::new(test_addr(), "alice".into(), wrong_ticket.clone(), 2).unwrap();
        let err = NativeCoopSession::connect(
            LoopbackCoopTransport::new(server.clone()),
            bad_cfg,
            test_simulation(),
        )
        .unwrap_err();
        assert!(!err.contains(&wrong_ticket));

        // Valid join, advance server ahead, and inject a late packet tick
        let good_cfg =
            CoopJoinConfig::new(test_addr(), "alice".into(), test_ticket("alice"), 2).unwrap();
        let mut session = NativeCoopSession::connect(
            LoopbackCoopTransport::new(server.clone()),
            good_cfg,
            test_simulation(),
        )
        .unwrap();
        server.lock().unwrap().tick().unwrap();
        server.lock().unwrap().tick().unwrap();
        session.transport_mut().force_next_input_tick = Some(0);
        session.step_actions(move_x(1.0)).unwrap();
        assert_eq!(session.stats().late_inputs, 1);
    }

    #[test]
    fn tcp_connect_and_step_converges_against_live_native_host() {
        use engine_runtime::network::transport::{NativeNetworkHost, NativeTransportConfig};
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        use std::thread;

        let source = test_scene();
        let tickets = BTreeMap::from([
            ("alice".into(), test_ticket("alice")),
            ("bob".into(), test_ticket("bob")),
        ]);
        let network =
            NetworkServer::new(test_simulation(), "desktop-tcp-coop".into(), tickets).unwrap();
        let config = NativeTransportConfig::new("127.0.0.1:0".parse().unwrap());
        let host = NativeNetworkHost::bind(network, source, 42, config).unwrap();
        let addr = host.local_addr();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = Arc::clone(&stop);
        let server_thread = thread::spawn(move || host.serve_until(stop_thread));

        let alice_cfg = CoopJoinConfig::new(addr, "alice".into(), test_ticket("alice"), 2).unwrap();
        let bob_cfg = CoopJoinConfig::new(addr, "bob".into(), test_ticket("bob"), 2).unwrap();
        let mut alice = NativeCoopSession::connect_tcp(alice_cfg, test_simulation()).unwrap();
        let mut bob = NativeCoopSession::connect_tcp(bob_cfg, test_simulation()).unwrap();

        for _ in 0..8 {
            alice.step_actions(move_x(1.0)).unwrap();
            bob.step_actions(move_x(-1.0)).unwrap();
            thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(alice.stats().connected);
        assert!(bob.stats().connected);
        assert!(alice.stats().server_tick > 0 || alice.stats().predicted_tick > 0);

        alice.disconnect().unwrap();
        bob.disconnect().unwrap();
        stop.store(true, Ordering::Relaxed);
        server_thread.join().unwrap().unwrap();
    }

    #[test]
    fn coop_session_fast_state_hash_detects_single_entity_divergence_and_preserves_canonical_hashes()
     {
        let server = test_server();
        let alice_cfg =
            CoopJoinConfig::new(test_addr(), "alice".into(), test_ticket("alice"), 2).unwrap();
        let bob_cfg =
            CoopJoinConfig::new(test_addr(), "bob".into(), test_ticket("bob"), 2).unwrap();

        let mut alice = NativeCoopSession::connect(
            LoopbackCoopTransport::new(server.clone()),
            alice_cfg,
            test_simulation(),
        )
        .unwrap();
        let mut bob = NativeCoopSession::connect(
            LoopbackCoopTransport::new(server.clone()),
            bob_cfg,
            test_simulation(),
        )
        .unwrap();

        for _ in 0..8 {
            alice.step_actions(move_x(1.0)).unwrap();
            bob.step_actions(move_x(-0.5)).unwrap();
            server.lock().unwrap().tick().unwrap();
            alice.poll_authoritative().unwrap();
            bob.poll_authoritative().unwrap();
        }
        for _ in 0..4 {
            server.lock().unwrap().tick().unwrap();
            alice.poll_authoritative().unwrap();
            bob.poll_authoritative().unwrap();
        }

        let server_guard = server.lock().unwrap();
        let expected_fast = server_guard
            .simulation()
            .engine()
            .fast_state_hash()
            .unwrap();
        let expected_canonical = server_guard.simulation().engine().state_hash().unwrap();
        assert!(alice.verify_fast_state_hash(&expected_fast).unwrap());
        assert!(bob.verify_fast_state_hash(&expected_fast).unwrap());
        assert_eq!(
            alice.fast_state_hash().unwrap(),
            bob.fast_state_hash().unwrap()
        );
        assert_eq!(
            alice.simulation().engine().state_hash().unwrap(),
            expected_canonical
        );
        assert_eq!(
            bob.simulation().engine().state_hash().unwrap(),
            expected_canonical
        );
        drop(server_guard);

        // Perturb a single entity in a fresh copy -> fast_state_hash detects divergence identically.
        let mut diverged = test_simulation();
        diverged
            .engine_mut()
            .restore(alice.simulation().try_checkpoint().unwrap())
            .unwrap();
        assert!(
            alice
                .verify_fast_state_hash(&diverged.engine().fast_state_hash().unwrap())
                .unwrap()
        );
        let mutated = diverged
            .engine()
            .edited_candidate(|w| {
                w.get_mut::<Transform>(BOB_ENTITY)
                    .ok_or("missing bob")?
                    .translation[1] += 1e-4;
                Ok(())
            })
            .unwrap();
        *diverged.engine_mut() = mutated;
        assert!(
            !alice
                .verify_fast_state_hash(&diverged.engine().fast_state_hash().unwrap())
                .unwrap()
        );
        assert_ne!(
            alice.simulation().engine().state_hash().unwrap(),
            diverged.engine().state_hash().unwrap()
        );
    }

    fn coop_hot_reload_factory() -> Result<EngineBuilder> {
        let mut builder = EngineBuilder::new();
        builder.set_application_identity(&engine_core::canonical_hash(
            &"desktop-coop-hotreload-test-v1",
        )?)?;
        builder.add_plugin(NetworkPlugin)?;
        builder.register_action("move_x", "Horizontal motion", -1.0, 1.0)?;
        builder.add_system(
            SystemDescriptor::new("test.coop_hotreload_motion")
                .reads(NETWORK_INPUTS)
                .reads(NETWORK_OWNER)
                .writes("engine.transform3d@1"),
            |world, ctx| {
                for id in world.query::<engine_runtime::network::NetworkOwner>() {
                    let dx = owned_action(world, &id, "move_x");
                    world
                        .get_mut::<Transform>(&id)
                        .ok_or("Missing entity transform")?
                        .translation[0] += dx * ctx.dt * 6.0;
                }
                Ok(())
            },
        )?;
        Ok(builder)
    }

    #[test]
    fn coop_session_increments_scene_reloads_and_snaps_presentation_on_host_hot_reload() {
        std::thread::spawn(|| {
            engine_runtime::install_application(coop_hot_reload_factory).unwrap();

            let scene_v1 = test_scene();
            let tickets = BTreeMap::from([
                ("alice".into(), test_ticket("alice")),
                ("bob".into(), test_ticket("bob")),
            ]);
            let server = Arc::new(Mutex::new(
                NetworkServer::new(
                    Simulation::new(scene_v1.clone(), 42).unwrap(),
                    "coop-hot-reload".into(),
                    tickets,
                )
                .unwrap(),
            ));

            let alice_cfg =
                CoopJoinConfig::new(test_addr(), "alice".into(), test_ticket("alice"), 2).unwrap();
            let bob_cfg =
                CoopJoinConfig::new(test_addr(), "bob".into(), test_ticket("bob"), 2).unwrap();

            let mut alice = NativeCoopSession::connect(
                LoopbackCoopTransport::new(server.clone()),
                alice_cfg,
                Simulation::new(scene_v1.clone(), 42).unwrap(),
            )
            .unwrap();
            let mut bob = NativeCoopSession::connect(
                LoopbackCoopTransport::new(server.clone()),
                bob_cfg,
                Simulation::new(scene_v1, 42).unwrap(),
            )
            .unwrap();

            for _ in 0..4 {
                alice.step_actions(move_x(1.0)).unwrap();
                bob.step_actions(move_x(-0.5)).unwrap();
                server.lock().unwrap().tick().unwrap();
                alice.poll_authoritative().unwrap();
                bob.poll_authoritative().unwrap();
            }
            assert_eq!(alice.stats().scene_reloads, 0);
            assert_eq!(bob.stats().scene_reloads, 0);
            let alice_snaps_before = alice.presentation().status().snaps;
            let bob_snaps_before = bob.presentation().status().snaps;

            // Host hot-reloads to a new scene with an added prop entity.
            let mut scene_v2 = test_scene();
            scene_v2.label = "Co-op Reloaded V2".into();
            scene_v2.entities.insert(
                "c00b0000-0000-4000-8000-000000000003".into(),
                serde_json::from_value(json!({
                    "label": "New Prop",
                    "components": {
                        "engine.transform3d@1": Transform {
                            translation: [3.0, 0.0, 1.0],
                            ..Default::default()
                        }
                    }
                }))
                .unwrap(),
            );
            let rev_v2 = scene_v2.revision();
            server.lock().unwrap().hot_reload_scene(scene_v2).unwrap();

            // Alice steps actions (handling stale-epoch rejection seamlessly) and Bob polls.
            let rep_a = alice.step_actions(move_x(1.0)).unwrap();
            let rep_b = bob.poll_authoritative().unwrap();
            assert!(rep_a.reloaded_scene);
            assert!(rep_b.reloaded_scene);
            assert_eq!(alice.stats().scene_reloads, 1);
            assert_eq!(bob.stats().scene_reloads, 1);
            assert!(alice.presentation().status().snaps > alice_snaps_before);
            assert!(bob.presentation().status().snaps > bob_snaps_before);
            assert_eq!(alice.snapshot_ring().len(), 1);
            assert_eq!(bob.snapshot_ring().len(), 1);
            assert_eq!(alice.simulation().engine().scene_revision(), rev_v2);
            assert_eq!(bob.simulation().engine().scene_revision(), rev_v2);
            assert_eq!(alice.simulation().engine().presentation_ref().len(), 3);
            assert_eq!(bob.simulation().engine().presentation_ref().len(), 3);

            // Continue stepping post-reload in lockstep.
            for _ in 0..6 {
                alice.step_actions(move_x(1.0)).unwrap();
                bob.step_actions(move_x(-0.5)).unwrap();
                server.lock().unwrap().tick().unwrap();
                alice.poll_authoritative().unwrap();
                bob.poll_authoritative().unwrap();
            }
            for _ in 0..4 {
                server.lock().unwrap().tick().unwrap();
                alice.poll_authoritative().unwrap();
                bob.poll_authoritative().unwrap();
            }
            let expected_hash = server
                .lock()
                .unwrap()
                .simulation()
                .engine()
                .state_hash()
                .unwrap();
            assert_eq!(
                alice.simulation().engine().state_hash().unwrap(),
                expected_hash
            );
            assert_eq!(
                bob.simulation().engine().state_hash().unwrap(),
                expected_hash
            );
        })
        .join()
        .unwrap();
    }
}
