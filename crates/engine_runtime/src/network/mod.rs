//! Bounded authoritative sessions. Transport credentials never enter simulation
//! checkpoints. Clients submit actions, never component patches or world state.
use crate::Simulation;
use engine_core::{Checkpoint, Component, EngineBuilder, EngineWorld, InputState, Plugin};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
pub mod channel;
mod client;
pub mod compact;
mod pages;
mod world;
pub use channel::{
    BROWSER_FRAME_HEADER_BYTES, BROWSER_FRAME_MAGIC, BROWSER_FRAME_VERSION, BrowserFramedTransport,
    BrowserJsonFrame, IMPAIRMENT_BPS_SCALE, ImpairedNetTransport, ImpairmentStats,
    MemoryNetTransport, NetChannel, NetPacket, NetTransport, NetworkImpairmentConfig,
    TransportKind, decode_browser_binary, decode_browser_json, encode_browser_binary,
    encode_browser_json,
};
#[cfg(not(target_arch = "wasm32"))]
pub use channel::{TcpTransportAdapter, UdpTransportAdapter};
pub use compact::{
    COMPACT_LAYOUT_MAGIC, COMPACT_STATE_MAGIC, COMPACT_STATE_VERSION, CompactActionValue,
    CompactEntityState, CompactLayoutTable, CompactPlatformState, CompactRiderState,
    CompactWorldState, MAX_COMPACT_UDP_BYTES, MAX_COMPACT_UDP_PAYLOAD_BYTES,
    format_hash_prefix_hex, is_compact_state_bytes,
};
pub use pages::NetworkPagePlan;
pub use world::NetworkWorldObservation;
mod lag;
pub use lag::*;
#[cfg(not(target_arch = "wasm32"))]
pub mod relay;
mod replication;
pub mod rollback;
#[cfg(not(target_arch = "wasm32"))]
pub mod transport;
#[cfg(not(target_arch = "wasm32"))]
pub mod udp;
#[cfg(not(target_arch = "wasm32"))]
pub mod ws;
#[cfg(not(target_arch = "wasm32"))]
pub use ws::{WsNetworkServer, WsServerConfig, WsServerEvent, WsWireMode};
mod view;
mod view_client;
pub use client::{
    CorrectionMetrics, LARGE_CORRECTION_THRESHOLD_M, PredictedClient, PredictionReport,
};
pub use replication::{FrameEdit, FrameUpdate, frame_revision};
pub use view::*;
pub use view_client::ViewClient;
pub const NETWORK_OWNER: &str = "engine.network_owner@1";
pub const NETWORK_INPUTS: &str = "engine.network_inputs@1";
pub const PROTOCOL: u32 = 2;
pub const MAX_PEERS: usize = 16;
pub const MAX_FUTURE_TICKS: u64 = 8;
pub const MAX_CONFIGURABLE_FUTURE_TICKS: u64 = 32;
pub const MAX_PACKET_BYTES: usize = 16384;
pub const MAX_STATE_BYTES: usize = 8 * 1024 * 1024;
pub const LEASE_TICKS: u64 = 600;
pub type Actions = BTreeMap<String, f32>;
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NetworkOwner {
    pub peer: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NetworkInputs {
    pub tick: u64,
    pub peers: BTreeMap<String, Actions>,
}
pub fn valid_peer(peer: &str) -> bool {
    !peer.is_empty()
        && peer.len() <= 32
        && peer
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}
fn validate_actions(actions: &Actions) -> Result<(), String> {
    if actions.len() > 64
        || actions.iter().any(|(k, v)| {
            k.is_empty()
                || k.len() > 96
                || k.chars().any(char::is_control)
                || !v.is_finite()
                || v.abs() > 1000000.
        })
    {
        return Err("Network actions require <=64 bounded names and finite values".into());
    }
    Ok(())
}
fn validate_inputs(input: &NetworkInputs) -> Result<(), String> {
    if input.tick > engine_core::MAX_TICK
        || input.peers.len() > MAX_PEERS
        || input.peers.keys().any(|p| !valid_peer(p))
    {
        return Err("Invalid network input frame".into());
    }
    for a in input.peers.values() {
        validate_actions(a)?;
    }
    Ok(())
}
pub struct NetworkPlugin;
impl Plugin for NetworkPlugin {
    fn build(&self, b: &mut EngineBuilder) -> Result<(), String> {
        b.register_component::<NetworkOwner>(NETWORK_OWNER,json!({"requires":[],"description":format!("Authoritative peer slot owning this entity's logical actions. No client component writes. 1..32 ASCII alphanumeric/underscore/hyphen; maximum {MAX_PEERS} peer identities per scene."),"fields":{"peer":"peer slot name"}}),|o|if valid_peer(&o.peer){Ok(())}else{Err("Invalid network peer name".into())})?;
        b.register_component::<NetworkVisibility>(NETWORK_VISIBILITY,json!({"requires":[],"description":"Explicit audience and relevance for private server-selected replication. Missing declarations remain server-only.","fields":{"audience":{"enum":["public","owner","server"],"default":"server"},"presentation":"boolean; publish complete render data with labels removed","streamed_children":"boolean; opt-in generated terrain/tile child presentation only","always_relevant":"boolean","groups":"nonzero u32 mask"}}), |v| if v.groups>0 {Ok(())} else {Err("Visibility requires a nonzero group mask".into())})?;
        b.register_component::<NetworkHitbox>(NETWORK_HITBOX,json!({"requires":["engine.transform3d@1"],"description":"Explicit bounded historical box/sphere hit proxy; not a live physics collider.","fields":{"shape":{"enum":["box","sphere"]},"half_extents":"positive vec3 box half-size","radius":"positive sphere radius","groups":"nonzero u32 mask"}}),NetworkHitbox::validate)?;
        b.register_resource(NETWORK_INPUTS, NetworkInputs::default(), validate_inputs)?;
        b.register_resource_clock_fields::<NetworkInputs>(
            NETWORK_INPUTS,
            engine_core::ClockFields::new(&["/tick"]),
        )?;
        let registry = b.model_registry_mut();
        registry.register_scene_validator("engine.network.owners@1", |scene| {
            let peers: BTreeSet<_> = scene
                .entities
                .values()
                .filter_map(|e| {
                    e.components
                        .get(NETWORK_OWNER)
                        .and_then(|v| v["peer"].as_str())
                })
                .collect();
            if peers.len() > MAX_PEERS {
                vec![engine_model::Diagnostic::new(
                    "network_capacity",
                    "/entities",
                    format!("At most {MAX_PEERS} peer owners"),
                )]
            } else {
                vec![]
            }
        })?;
        registry.declare_builtin_scene_validator_reads(
            "engine.network.owners@1",
            &[],
            &[(&[NETWORK_OWNER], &[NETWORK_OWNER])],
            Some(&[NETWORK_OWNER]),
        )?;
        registry.declare_builtin_scene_validator_watch(
            "engine.network.owners@1",
            &[NETWORK_OWNER],
            &[],
            false,
            false,
        )?;
        Ok(())
    }
}
/// Entity ownership resolves on the authoritative/predicted world each tick.
/// Game plugins retain all game-specific action interpretation.
pub fn owned_action(w: &EngineWorld, entity: &str, action: &str) -> f32 {
    w.get::<NetworkOwner>(entity)
        .and_then(|o| {
            w.resource::<NetworkInputs>()
                .filter(|input| input.tick == w.tick())
                .and_then(|i| i.peers.get(&o.peer))
        })
        .and_then(|a| a.get(action))
        .copied()
        .unwrap_or(0.)
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NetworkIdentity {
    pub protocol: u32,
    pub catalog: String,
    pub source: String,
    pub application: Option<String>,
}
impl NetworkIdentity {
    pub fn of(sim: &Simulation) -> Self {
        Self {
            protocol: PROTOCOL,
            catalog: sim.engine().catalog_hash().into(),
            source: sim.engine().scene_revision().into(),
            application: sim.engine().application_identity().map(str::to_owned),
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct InputPacket {
    pub session: String,
    pub peer: String,
    pub generation: u64,
    pub ownership_epoch: u64,
    pub sequence: u64,
    pub tick: u64,
    pub actions: Actions,
}
fn default_max_future_ticks() -> u64 {
    MAX_FUTURE_TICKS
}
fn is_default_max_future_ticks(v: &u64) -> bool {
    *v == MAX_FUTURE_TICKS
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ServerFrame {
    pub session: String,
    pub identity: NetworkIdentity,
    pub peer: String,
    pub generation: u64,
    pub ownership_epoch: u64,
    pub presentation_epoch: u64,
    pub received_sequence: u64,
    pub applied_sequence: u64,
    pub late_inputs: u64,
    pub connected: Vec<String>,
    pub checkpoint: Checkpoint,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reload_source: Option<engine_model::Scene>,
    #[serde(
        default = "default_max_future_ticks",
        skip_serializing_if = "is_default_max_future_ticks"
    )]
    pub max_future_ticks: u64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub peer_last_actions: BTreeMap<String, Actions>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InputAdmission {
    Queued,
    Duplicate,
    Late,
}
#[derive(Clone)]
struct Peer {
    ticket: String,
    generation: u64,
    connected: bool,
    last_seen: u64,
    joined_tick: u64,
    received: u64,
    applied: u64,
    late: u64,
    queued: BTreeMap<u64, InputPacket>,
    seen: BTreeMap<u64, String>,
    last_actions: Actions,
    replication_base: Option<ServerFrame>,
    view_revision: u64,
    world_ready: Option<u32>,
}
/// Fixed-tick server policy and complete checkpoint replication. The caller owns
/// elapsed-time scheduling, credential delivery and transport limits.
pub struct NetworkServer {
    simulation: world::Authority,
    transport_tick: u64,
    max_future_ticks: u64,
    session: String,
    identity: NetworkIdentity,
    ownership_epoch: u64,
    presentation_epoch_offset: u64,
    reload_source: Option<engine_model::Scene>,
    peers: BTreeMap<String, Peer>,
    fault: Option<String>,
    view_policy: Option<ReplicationViewPolicy>,
    view_policy_hash: Option<String>,
    interests: BTreeMap<String, PeerInterest>,
    lag_history: Option<lag::LagHistory>,
    compact_layout_cache: std::sync::Mutex<Option<CompactLayoutTable>>,
}
impl NetworkServer {
    pub fn new(
        simulation: Simulation,
        session: String,
        tickets: BTreeMap<String, String>,
    ) -> Result<Self, String> {
        Self::from_authority(
            world::Authority::Scene(Box::new(simulation)),
            session,
            tickets,
        )
    }
    fn from_authority(
        mut simulation: world::Authority,
        session: String,
        tickets: BTreeMap<String, String>,
    ) -> Result<Self, String> {
        if !valid_session(&session)
            || tickets.is_empty()
            || tickets.len() > MAX_PEERS
            || tickets.values().collect::<BTreeSet<_>>().len() != tickets.len()
            || tickets
                .iter()
                .any(|(p, t)| !valid_peer(p) || !valid_ticket(t))
        {
            return Err(format!(
                "Session requires 1..={MAX_PEERS} peer slots and 32..256 byte ASCII invitation tickets"
            ));
        }
        if simulation
            .engine()
            .world()
            .resource::<NetworkInputs>()
            .is_none()
        {
            return Err("Install NetworkPlugin in the shared native/Wasm factory".into());
        }
        for (_, owner) in simulation.engine().world().iter::<NetworkOwner>() {
            if !tickets.contains_key(&owner.peer) {
                return Err("Authored owner has no admitted peer slot".into());
            }
        }
        // An offline player may hand us a world between scheduled checks, or one
        // fast-restored from such a point. Only a complete pass proves either.
        simulation.engine_mut().validate_full()?;
        simulation
            .engine_mut()
            .set_validation_policy(engine_core::ValidationPolicy::Full)?;
        let identity = NetworkIdentity::of(&simulation);
        let peers = tickets
            .into_iter()
            .map(|(p, ticket)| {
                (
                    p,
                    Peer {
                        ticket,
                        generation: 0,
                        connected: false,
                        last_seen: 0,
                        joined_tick: 0,
                        received: 0,
                        applied: 0,
                        late: 0,
                        queued: BTreeMap::new(),
                        seen: BTreeMap::new(),
                        last_actions: BTreeMap::new(),
                        replication_base: None,
                        view_revision: 0,
                        world_ready: None,
                    },
                )
            })
            .collect();
        Ok(Self {
            simulation,
            transport_tick: 0,
            max_future_ticks: MAX_FUTURE_TICKS,
            session,
            identity,
            ownership_epoch: 0,
            presentation_epoch_offset: 0,
            reload_source: None,
            peers,
            fault: None,
            view_policy: None,
            view_policy_hash: None,
            interests: BTreeMap::new(),
            lag_history: None,
            compact_layout_cache: std::sync::Mutex::new(None),
        })
    }
    pub fn simulation(&self) -> &Simulation {
        &self.simulation
    }
    pub fn identity(&self) -> &NetworkIdentity {
        &self.identity
    }
    pub fn session(&self) -> &str {
        &self.session
    }
    pub fn peer_slots(&self) -> Vec<String> {
        self.peers.keys().cloned().collect()
    }
    pub fn connected_peers(&self) -> Vec<String> {
        self.peers
            .iter()
            .filter(|(_, p)| p.connected)
            .map(|(id, _)| id.clone())
            .collect()
    }
    pub fn ownership_epoch(&self) -> u64 {
        self.ownership_epoch
    }
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn peer_tickets(&self) -> BTreeMap<String, String> {
        self.peers
            .iter()
            .map(|(peer, state)| (peer.clone(), state.ticket.clone()))
            .collect()
    }
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn peer_ticket(&self, peer: &str) -> Option<String> {
        self.peers.get(peer).map(|state| state.ticket.clone())
    }
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn touch_peer(&mut self, peer: &str) {
        if let Some(p) = self.peers.get_mut(peer)
            && p.connected
        {
            p.last_seen = self.transport_tick;
        }
    }
    pub fn max_future_ticks(&self) -> u64 {
        self.max_future_ticks
    }
    /// Configures how many ticks ahead of the authoritative tick the server
    /// accepts client inputs (`1..=MAX_CONFIGURABLE_FUTURE_TICKS`, default `8`).
    pub fn set_max_future_ticks(&mut self, max_future_ticks: u64) -> Result<(), String> {
        self.healthy()?;
        if !(1..=MAX_CONFIGURABLE_FUTURE_TICKS).contains(&max_future_ticks) {
            return Err(format!(
                "Session max_future_ticks {max_future_ticks} must be within 1..={MAX_CONFIGURABLE_FUTURE_TICKS}"
            ));
        }
        self.max_future_ticks = max_future_ticks;
        Ok(())
    }
    /// Builder-style variant of [`Self::set_max_future_ticks`].
    pub fn with_max_future_ticks(mut self, max_future_ticks: u64) -> Result<Self, String> {
        self.set_max_future_ticks(max_future_ticks)?;
        Ok(self)
    }
    fn healthy(&self) -> Result<(), String> {
        if let Some(f) = &self.fault {
            Err(format!("Network session faulted: {f}"))
        } else {
            Ok(())
        }
    }
    fn ticket(&self, peer: &str, ticket: &str) -> Result<(), String> {
        let p = self.peers.get(peer).ok_or("Unknown peer slot")?;
        if !constant_equal(p.ticket.as_bytes(), ticket.as_bytes()) {
            return Err("Invalid peer invitation".into());
        }
        Ok(())
    }
    fn admitted(&self, peer: &str, ticket: &str, generation: u64) -> Result<(), String> {
        self.healthy()?;
        self.ticket(peer, ticket)?;
        let p = &self.peers[peer];
        if !p.connected || p.generation != generation {
            return Err("Disconnected or stale connection generation".into());
        }
        Ok(())
    }
    pub fn connect(
        &mut self,
        peer: &str,
        ticket: &str,
        identity: &NetworkIdentity,
    ) -> Result<ServerFrame, String> {
        if self.view_policy.is_some() || self.world_observation().is_some() {
            return Err("Private/world sessions never admit full-checkpoint clients".into());
        }
        self.healthy()?;
        self.ticket(peer, ticket)?;
        if identity != &self.identity {
            return Err("Network simulation identity mismatch".into());
        }
        let old = self.peers[peer].clone();
        self.admit_connection(peer, ticket)?;
        match self.frame(peer) {
            Ok(frame) => {
                self.peers.get_mut(peer).unwrap().replication_base = Some(frame.clone());
                Ok(frame)
            }
            Err(error) => {
                self.peers.insert(peer.to_owned(), old);
                Err(error)
            }
        }
    }
    fn admit_connection(&mut self, peer: &str, ticket: &str) -> Result<(), String> {
        self.healthy()?;
        self.ticket(peer, ticket)?;
        let p = self.peers.get_mut(peer).unwrap();
        p.generation = p
            .generation
            .checked_add(1)
            .filter(|v| *v <= engine_core::MAX_TICK)
            .ok_or("Connection generation limit")?;
        p.connected = true;
        p.last_seen = self.transport_tick;
        p.joined_tick = self.simulation.engine().tick();
        p.world_ready = None;
        p.received = 0;
        p.applied = 0;
        p.late = 0;
        p.queued.clear();
        p.seen.clear();
        p.last_actions.clear();
        p.replication_base = None;
        p.view_revision = 0;
        Ok(())
    }
    /// Host-only credential replacement revokes the old connection immediately.
    /// Secrets remain transport state and never enter scene/checkpoint identity.
    pub fn replace_ticket(&mut self, peer: &str, ticket: String) -> Result<(), String> {
        self.healthy()?;
        if !valid_ticket(&ticket)
            || self
                .peers
                .iter()
                .any(|(name, p)| name != peer && p.ticket == ticket)
        {
            return Err(
                "Replacement invitation must be distinct and 32..256 printable ASCII bytes".into(),
            );
        }
        let p = self.peers.get_mut(peer).ok_or("Unknown peer slot")?;
        p.ticket = ticket;
        p.connected = false;
        p.queued.clear();
        p.last_actions.clear();
        p.replication_base = None;
        Ok(())
    }
    pub fn disconnect(&mut self, peer: &str, ticket: &str, generation: u64) -> Result<(), String> {
        self.admitted(peer, ticket, generation)?;
        let p = self.peers.get_mut(peer).unwrap();
        p.connected = false;
        p.queued.clear();
        p.last_actions.clear();
        p.replication_base = None;
        Ok(())
    }
    pub fn poll(
        &mut self,
        peer: &str,
        ticket: &str,
        generation: u64,
    ) -> Result<ServerFrame, String> {
        self.admitted(peer, ticket, generation)?;
        self.peers.get_mut(peer).unwrap().last_seen = self.transport_tick;
        self.frame(peer)
    }
    /// Acknowledgements name a successfully admitted frame, never a sent delta.
    /// Lost responses or stale acknowledgements fall back to a complete frame.
    pub fn poll_update(
        &mut self,
        peer: &str,
        ticket: &str,
        generation: u64,
        acknowledged: Option<&str>,
    ) -> Result<FrameUpdate, String> {
        self.admitted(peer, ticket, generation)?;
        if acknowledged.is_some_and(|v| v.len() != 64 || !v.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err("Invalid replication acknowledgement".into());
        }
        let frame = self.poll(peer, ticket, generation)?;
        let base = self.peers[peer].replication_base.as_ref().filter(|base| {
            frame_revision(base).ok().as_deref() == acknowledged && acknowledged.is_some()
        });
        let update = FrameUpdate::between(base, frame.clone())?;
        self.peers.get_mut(peer).unwrap().replication_base = Some(frame);
        Ok(update)
    }
    pub fn submit(&mut self, ticket: &str, packet: InputPacket) -> Result<InputAdmission, String> {
        self.admitted(&packet.peer, ticket, packet.generation)?;
        if !self.world_active() {
            return Err(
                "World preparation freezes network input; poll and admit the candidate".into(),
            );
        }
        if packet.session != self.session || packet.ownership_epoch != self.ownership_epoch {
            return Err("Stale session or ownership epoch".into());
        }
        if packet.sequence == 0
            || packet.sequence > engine_core::MAX_TICK
            || packet.tick > engine_core::MAX_TICK
            || crate::encoded_json_len(&packet)? > MAX_PACKET_BYTES
        {
            return Err("Network packet bounds".into());
        }
        registered_actions(&self.simulation, &packet.actions)?;
        let digest = engine_core::canonical_hash(&packet)?;
        let tick = self.simulation.engine().tick();
        let p = self.peers.get_mut(&packet.peer).unwrap();
        if let Some(old) = p.seen.get(&packet.sequence) {
            if old != &digest {
                return Err("Sequence reused with conflicting input".into());
            }
            return Ok(InputAdmission::Duplicate);
        }
        if packet.sequence.saturating_add(64) <= p.received
            || packet.sequence > p.received.saturating_add(64)
        {
            return Err("Input sequence outside reorder window".into());
        }
        if packet.tick > tick.saturating_add(self.max_future_ticks) {
            return Err("Input exceeds future tick window".into());
        }
        if p.queued.contains_key(&packet.tick) {
            return Err("Peer already submitted this tick".into());
        }
        p.last_seen = self.transport_tick;
        p.received = p.received.max(packet.sequence);
        p.seen.insert(packet.sequence, digest);
        p.seen.retain(|seq, _| seq.saturating_add(64) > p.received);
        if packet.tick < tick {
            p.late = p.late.saturating_add(1).min(engine_core::MAX_TICK);
            return Ok(InputAdmission::Late);
        }
        p.queued.insert(packet.tick, packet);
        Ok(InputAdmission::Queued)
    }
    pub fn tick(&mut self) -> Result<(), String> {
        self.healthy()?;
        self.transport_tick = self
            .transport_tick
            .checked_add(1)
            .filter(|v| *v <= engine_core::MAX_TICK)
            .ok_or("Network transport clock exhausted")?;
        let tick = self.simulation.engine().tick();
        let active = self.world_active()
            && !engine_features::needs_chunk_pages(self.simulation.engine().world())?;
        let mut inputs = NetworkInputs {
            tick,
            peers: BTreeMap::new(),
        };
        for (id, p) in &mut self.peers {
            if p.connected && self.transport_tick.saturating_sub(p.last_seen) > LEASE_TICKS {
                p.connected = false;
                p.queued.clear();
                p.last_actions.clear();
                p.replication_base = None;
            }
            if active
                && p.connected
                && let Some(packet) = p.queued.remove(&tick)
            {
                p.last_actions = packet.actions.clone();
                inputs.peers.insert(id.clone(), packet.actions);
                p.applied = p.applied.max(packet.sequence);
            }
        }
        if !active {
            return Ok(());
        }
        if let Err(error) = self
            .step_authority(inputs)
            .and_then(|()| self.capture_lag_history())
        {
            self.fault = Some(error.clone());
            return Err(error);
        }
        Ok(())
    }
    /// Host-only transfer. Retire queued intents before admitting the new ownership
    /// epoch; client packets from the old epoch can no longer control either owner.
    pub fn transfer(&mut self, entity: &str, peer: &str) -> Result<(), String> {
        self.healthy()?;
        if !self.world_active() {
            return Err("Ownership transfer requires an active world".into());
        }
        if !self.peers.contains_key(peer) {
            return Err("Unknown destination peer".into());
        }
        let epoch = self
            .ownership_epoch
            .checked_add(1)
            .filter(|v| *v <= engine_core::MAX_TICK)
            .ok_or("Ownership epoch limit")?;
        let candidate = self.simulation.engine().edited_candidate(|w| {
            if w.get::<NetworkOwner>(entity).is_none() {
                return Err("Transfer requires an already owned entity".into());
            }
            w.insert(entity, NetworkOwner { peer: peer.into() })
        })?;
        *self.simulation.engine_mut() = candidate;
        self.ownership_epoch = epoch;
        if let Err(error) = self.capture_lag_history() {
            self.fault = Some(error.clone());
            return Err(error);
        }
        for p in self.peers.values_mut() {
            p.queued.clear();
            p.last_actions.clear();
        }
        if let Ok(mut cache) = self.compact_layout_cache.lock() {
            *cache = None;
        }
        Ok(())
    }
    /// Host-only synchronized scene hot-reload for single-scene full-checkpoint
    /// sessions. Builds and validates the candidate scene before atomically
    /// swapping live state so broken edits never disturb connected peers.
    pub fn hot_reload_scene(&mut self, scene: engine_model::Scene) -> Result<String, String> {
        self.healthy()?;
        if self.view_policy.is_some() || !matches!(self.simulation, world::Authority::Scene(_)) {
            return Err(
                "Live scene hot-reload requires a single-scene full-checkpoint session (not World or private-view)"
                    .into(),
            );
        }
        let next_ownership_epoch = self
            .ownership_epoch
            .checked_add(1)
            .filter(|v| *v <= engine_core::MAX_TICK)
            .ok_or("Ownership epoch limit")?;
        let next_presentation_floor = self
            .current_presentation_epoch()
            .checked_add(1)
            .filter(|v| *v <= engine_core::MAX_TICK)
            .ok_or("Presentation epoch limit")?;
        let seed = self.simulation.engine().seed();
        let policy = self.simulation.engine().validation_policy();
        let source_scene = scene.clone();
        let mut candidate = Simulation::new(scene, seed)?;
        candidate.engine_mut().set_validation_policy(policy)?;

        let candidate_identity = NetworkIdentity::of(&candidate);
        if candidate_identity.catalog != self.identity.catalog {
            return Err(
                "Hot-reload scene catalog hash disagrees with active network session".into(),
            );
        }
        if candidate_identity.application != self.identity.application {
            return Err(
                "Hot-reload scene application identity disagrees with active network session"
                    .into(),
            );
        }
        if candidate
            .engine()
            .world()
            .resource::<NetworkInputs>()
            .is_none()
        {
            return Err(
                "Hot-reload scene requires NetworkPlugin (missing NetworkInputs resource)".into(),
            );
        }
        for (_, owner) in candidate.engine().world().iter::<NetworkOwner>() {
            if !self.peers.contains_key(&owner.peer) {
                return Err(format!(
                    "Hot-reload scene authored owner '{}' has no admitted peer slot",
                    owner.peer
                ));
            }
        }
        let checkpoint = candidate.try_checkpoint()?;
        if crate::encoded_json_len(&checkpoint)? > MAX_STATE_BYTES {
            return Err("Hot-reload scene checkpoint exceeds 8MiB frame bound".into());
        }
        let next_lag = self
            .lag_history
            .as_ref()
            .map(|h| h.rebased(candidate.engine().world(), next_ownership_epoch))
            .transpose()?;
        let candidate_raw_presentation = candidate.engine().world().presentation_epoch();
        let next_presentation_offset =
            next_presentation_floor.saturating_sub(candidate_raw_presentation);
        let new_scene_revision = candidate_identity.source;

        self.simulation = world::Authority::Scene(Box::new(candidate));
        self.identity.source = new_scene_revision.clone();
        self.ownership_epoch = next_ownership_epoch;
        self.presentation_epoch_offset = next_presentation_offset;
        self.reload_source = Some(source_scene);
        self.lag_history = next_lag;
        for p in self.peers.values_mut() {
            p.queued.clear();
            p.seen.clear();
            p.last_actions.clear();
            p.replication_base = None;
        }
        if let Ok(mut cache) = self.compact_layout_cache.lock() {
            *cache = None;
        }
        Ok(new_scene_revision)
    }
    fn current_presentation_epoch(&self) -> u64 {
        self.presentation_epoch_offset
            .saturating_add(self.simulation.engine().world().presentation_epoch())
            .min(engine_core::MAX_TICK)
    }
    fn frame(&self, peer: &str) -> Result<ServerFrame, String> {
        if self.view_policy.is_some() || self.world_observation().is_some() {
            return Err("Private/world sessions never publish checkpoints".into());
        }
        let p = self.peers.get(peer).ok_or("Unknown peer")?;
        let checkpoint = self.simulation.try_checkpoint()?;
        let reload_source = self
            .reload_source
            .as_ref()
            .filter(|src| {
                src.revision() != checkpoint.scene.revision()
                    && p.replication_base
                        .as_ref()
                        .is_none_or(|base| base.identity.source != self.identity.source)
            })
            .cloned();
        let frame = ServerFrame {
            session: self.session.clone(),
            identity: self.identity.clone(),
            peer: peer.into(),
            generation: p.generation,
            ownership_epoch: self.ownership_epoch,
            presentation_epoch: self.current_presentation_epoch(),
            received_sequence: p.received,
            applied_sequence: p.applied,
            late_inputs: p.late,
            connected: self
                .peers
                .iter()
                .filter(|(_, p)| p.connected)
                .map(|(id, _)| id.clone())
                .collect(),
            checkpoint,
            reload_source,
            max_future_ticks: self.max_future_ticks,
            peer_last_actions: self
                .peers
                .iter()
                .filter(|(_, p)| p.connected && !p.last_actions.is_empty())
                .map(|(id, p)| (id.clone(), p.last_actions.clone()))
                .collect(),
        };
        if crate::encoded_json_len(&frame)? > MAX_STATE_BYTES {
            return Err("Network checkpoint exceeds8MiB frame bound".into());
        }
        Ok(frame)
    }
}
fn valid_ticket(ticket: &str) -> bool {
    (32..=256).contains(&ticket.len()) && ticket.bytes().all(|b| b.is_ascii_graphic())
}
fn constant_equal(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut d = 0;
    for (a, b) in a.iter().zip(b) {
        d |= a ^ b;
    }
    d == 0
}
fn valid_session(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 96
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}
fn registered_actions(sim: &Simulation, actions: &Actions) -> Result<(), String> {
    validate_actions(actions)?;
    let catalog = sim.catalog();
    for (name, value) in actions {
        let a = &catalog["actions"][name];
        let lo = a["minimum"]
            .as_f64()
            .ok_or_else(|| format!("Unknown network action {name}"))?;
        let hi = a["maximum"].as_f64().ok_or("Missing action bounds")?;
        if (*value as f64) < lo || (*value as f64) > hi {
            return Err(format!("Network action {name} out of range"));
        }
    }
    Ok(())
}
fn install_inputs(sim: &mut Simulation, input: NetworkInputs) -> Result<(), String> {
    let before = sim.engine().tick();
    if input.tick != before {
        return Err("Network input tick mismatch".into());
    }
    for actions in input.peers.values() {
        registered_actions(sim, actions)?;
    }
    sim.engine_mut().replace_resources(BTreeMap::from([(
        NETWORK_INPUTS.into(),
        serde_json::to_value(input).map_err(|e| e.to_string())?,
    )]))?;
    // Prediction and rollback may receive a caller-owned simulation again
    // after connect. Resource replacement has just validated the whole world.
    if sim.engine().validation_policy() != engine_core::ValidationPolicy::Full {
        sim.engine_mut()
            .set_validation_policy(engine_core::ValidationPolicy::Full)?;
    }
    Ok(())
}
fn step_inputs(sim: &mut Simulation, input: NetworkInputs) -> Result<(), String> {
    let before = sim.engine().tick();
    install_inputs(sim, input)?;
    sim.engine_mut().step(InputState::default())?;
    if sim.engine().tick() != before + 1 {
        return Err("Network simulations must advance exactly one tick".into());
    }
    Ok(())
}
