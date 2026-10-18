//! Server-owned WorldSession composition. Private clients admit prepared views,
//! acknowledge their original epoch, then observe one authoritative activation.
use super::*;
use crate::session::{SessionPhase, SessionSave, TransitionTicket, WorldSession};
use std::ops::{Deref, DerefMut};
pub(super) enum Authority {
    Scene(Box<Simulation>),
    World(Box<WorldSession>),
}
impl Deref for Authority {
    type Target = Simulation;
    fn deref(&self) -> &Simulation {
        match self {
            Self::Scene(s) => s,
            Self::World(w) => w.active(),
        }
    }
}
impl DerefMut for Authority {
    fn deref_mut(&mut self) -> &mut Simulation {
        match self {
            Self::Scene(s) => s,
            Self::World(w) => w.network_active_mut(),
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NetworkWorldObservation {
    pub active_scene: String,
    pub sequence: u64,
    pub phase: SessionPhase,
    pub epoch: u32,
    pub destination: Option<String>,
}
impl NetworkServer {
    pub fn from_world(
        world: WorldSession,
        session: String,
        tickets: BTreeMap<String, String>,
    ) -> Result<Self, String> {
        if !world.network_shared_clock() || world.status().phase != SessionPhase::Active {
            return Err("Network worlds require an active composed continuous-clock session; author scene_layers or persistence explicitly".into());
        }
        Self::from_authority(Authority::World(Box::new(world)), session, tickets)
    }
    pub fn world_observation(&self) -> Option<NetworkWorldObservation> {
        let Authority::World(world) = &self.simulation else {
            return None;
        };
        let status = world.status();
        Some(NetworkWorldObservation {
            active_scene: status.active_scene,
            sequence: status.transition_sequence,
            phase: status.phase,
            epoch: status.epoch,
            destination: status.pending.map(|p| p.to),
        })
    }
    pub(super) fn world_active(&self) -> bool {
        self.world_observation()
            .is_none_or(|w| w.phase == SessionPhase::Active)
    }
    pub fn prepare_world_transition(
        &mut self,
        edge: &str,
        epoch: u32,
    ) -> Result<TransitionTicket, String> {
        self.healthy()?;
        if self.view_policy.is_none() {
            return Err("Network world travel requires private-view replication".into());
        }
        let Authority::World(world) = &mut self.simulation else {
            return Err("No network world".into());
        };
        world
            .prepare_transition(edge, epoch)
            .map_err(|e| e.to_string())
    }
    pub fn cancel_world_transition(&mut self, epoch: u32) -> Result<(), String> {
        self.healthy()?;
        let Authority::World(world) = &mut self.simulation else {
            return Err("No network world".into());
        };
        world.cancel(epoch).map_err(|e| e.to_string())?;
        for p in self.peers.values_mut() {
            p.world_ready = None;
            p.queued.clear();
        }
        Ok(())
    }
    pub fn prepared_world_view(
        &mut self,
        peer: &str,
        ticket: &str,
        generation: u64,
        epoch: u32,
    ) -> Result<ViewFrame, String> {
        self.admitted(peer, ticket, generation)?;
        let Authority::World(world) = &self.simulation else {
            return Err("No network world".into());
        };
        if world.status().epoch != epoch || world.status().phase != SessionPhase::Prepared {
            return Err("Stale travel epoch".into());
        }
        let candidate = world
            .network_prepared()
            .ok_or("No prepared world candidate")?;
        if engine_features::needs_chunk_pages(candidate.engine().world())? {
            return Err("Prepared world pages have not been admitted".into());
        }
        let frame = self.projected_frame(peer, candidate)?;
        // Candidate revisions do not become live replication acknowledgements.
        self.peers.get_mut(peer).unwrap().last_seen = self.transport_tick;
        Ok(frame)
    }
    pub fn ready_for_world(
        &mut self,
        peer: &str,
        ticket: &str,
        generation: u64,
        epoch: u32,
    ) -> Result<(), String> {
        self.admitted(peer, ticket, generation)?;
        let observation = self.world_observation().ok_or("No network world")?;
        if observation.epoch != epoch || observation.phase != SessionPhase::Prepared {
            return Err("Stale or unavailable world preparation".into());
        }
        if self.page_plan()?.is_some() {
            return Err("Prepared world pages have not been admitted".into());
        }
        let p = self.peers.get_mut(peer).unwrap();
        p.world_ready = Some(epoch);
        p.last_seen = self.transport_tick;
        Ok(())
    }
    pub fn activate_ready_world(&mut self) -> Result<bool, String> {
        let result = self.activate_ready_world_inner();
        if result.is_err()
            && let Authority::World(world) = &mut self.simulation
        {
            world.network_fail_preparation();
        }
        result
    }
    fn activate_ready_world_inner(&mut self) -> Result<bool, String> {
        self.healthy()?;
        let Some(observation) = self.world_observation() else {
            return Ok(false);
        };
        if observation.phase != SessionPhase::Prepared
            || self.page_plan()?.is_some()
            || self
                .peers
                .values()
                .any(|p| p.connected && p.world_ready != Some(observation.epoch))
        {
            return Ok(false);
        }
        let epoch = self
            .ownership_epoch
            .checked_add(1)
            .filter(|v| *v <= engine_core::MAX_TICK)
            .ok_or("Ownership epoch exhausted")?;
        let Authority::World(world) = &self.simulation else {
            unreachable!()
        };
        let candidate = world
            .network_prepared()
            .ok_or("Prepared world unavailable")?;
        if candidate.engine().tick() != self.simulation.engine().tick() {
            return Err("World activation must preserve continuous network clock".into());
        }
        for id in candidate.engine().world().query::<NetworkOwner>() {
            if !self.peers.contains_key(
                &candidate
                    .engine()
                    .world()
                    .get::<NetworkOwner>(&id)
                    .unwrap()
                    .peer,
            ) {
                return Err("Destination owner has no peer slot".into());
            }
        }
        if NetworkIdentity::of(candidate).catalog != self.identity.catalog
            || NetworkIdentity::of(candidate).application != self.identity.application
        {
            return Err("World destination changes simulation factory/catalog".into());
        }
        for (peer, p) in &self.peers {
            if p.connected {
                self.projected_frame(peer, candidate)?;
            }
        }
        let next_lag = self
            .lag_history
            .as_ref()
            .map(|h| h.rebased(candidate.engine().world(), epoch))
            .transpose()?;
        let Authority::World(world) = &mut self.simulation else {
            unreachable!()
        };
        world.activate_pending().map_err(|e| e.to_string())?;
        self.identity = NetworkIdentity::of(&self.simulation);
        self.ownership_epoch = epoch;
        self.lag_history = next_lag;
        for p in self.peers.values_mut() {
            p.queued.clear();
            p.replication_base = None;
            p.world_ready = None;
        }
        Ok(true)
    }
    pub fn save_world(&self, label: &str) -> Result<SessionSave, String> {
        self.healthy()?;
        let Authority::World(world) = &self.simulation else {
            return Err("No network world".into());
        };
        world.save_game(label).map_err(|e| e.to_string())
    }
    pub(super) fn step_authority(&mut self, input: NetworkInputs) -> Result<(), String> {
        match &mut self.simulation {
            Authority::Scene(sim) => step_inputs(sim, input),
            Authority::World(world) => {
                let before = world.active().engine().tick();
                install_inputs(world.network_active_mut(), input)?;
                let stepped = world.step(InputState::default());
                if let Err(error) = stepped {
                    // A preparation failure after a completed tick is a frozen
                    // control failure. Game/clock/context failures quarantine.
                    if world.active().engine().tick() == before + 1
                        && world.network_control_failure()
                    {
                        return Ok(());
                    }
                    return Err(error.to_string());
                }
                if world.active().engine().tick() != before + 1 {
                    return Err("Network world must advance exactly one tick".into());
                }
                Ok(())
            }
        }
    }
}
