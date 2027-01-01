use super::*;
use std::collections::VecDeque;

/// Series target threshold (25 cm) for classifying large position corrections.
pub const LARGE_CORRECTION_THRESHOLD_M: f32 = 0.25;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PredictionReport {
    pub ignored: bool,
    pub authoritative_tick: u64,
    pub predicted_tick: u64,
    pub replayed_ticks: u64,
    pub corrected: bool,
    pub corrections: u64,
    pub pending: usize,
    #[serde(default)]
    pub reloaded_scene: bool,
    #[serde(default)]
    pub world_correction_distance_m: f32,
    #[serde(default)]
    pub platform_correction_distance_m: f32,
}

/// Multi-tick accumulator over [`PredictionReport`]s for measuring position
/// correction magnitudes in world and platform-local space.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct CorrectionMetrics {
    pub samples: u64,
    pub corrected_samples: u64,
    pub max_world_correction_m: f32,
    pub max_platform_correction_m: f32,
    pub total_world_correction_m: f32,
    pub total_platform_correction_m: f32,
    pub corrections_over_25cm: u64,
    pub platform_corrections_over_25cm: u64,
}

impl CorrectionMetrics {
    pub fn record(&mut self, report: &PredictionReport) {
        self.samples = self.samples.saturating_add(1);
        if report.corrected {
            self.corrected_samples = self.corrected_samples.saturating_add(1);
        }
        let world_d = if report.world_correction_distance_m.is_finite() {
            report.world_correction_distance_m.max(0.0)
        } else {
            0.0
        };
        let plat_d = if report.platform_correction_distance_m.is_finite() {
            report.platform_correction_distance_m.max(0.0)
        } else {
            0.0
        };
        if world_d > self.max_world_correction_m {
            self.max_world_correction_m = world_d;
        }
        if plat_d > self.max_platform_correction_m {
            self.max_platform_correction_m = plat_d;
        }
        self.total_world_correction_m += world_d;
        self.total_platform_correction_m += plat_d;
        if world_d > LARGE_CORRECTION_THRESHOLD_M {
            self.corrections_over_25cm = self.corrections_over_25cm.saturating_add(1);
        }
        if plat_d > LARGE_CORRECTION_THRESHOLD_M {
            self.platform_corrections_over_25cm =
                self.platform_corrections_over_25cm.saturating_add(1);
        }
    }

    pub fn merge(&mut self, other: &Self) {
        self.samples = self.samples.saturating_add(other.samples);
        self.corrected_samples = self
            .corrected_samples
            .saturating_add(other.corrected_samples);
        if other.max_world_correction_m > self.max_world_correction_m {
            self.max_world_correction_m = other.max_world_correction_m;
        }
        if other.max_platform_correction_m > self.max_platform_correction_m {
            self.max_platform_correction_m = other.max_platform_correction_m;
        }
        self.total_world_correction_m += other.total_world_correction_m;
        self.total_platform_correction_m += other.total_platform_correction_m;
        self.corrections_over_25cm = self
            .corrections_over_25cm
            .saturating_add(other.corrections_over_25cm);
        self.platform_corrections_over_25cm = self
            .platform_corrections_over_25cm
            .saturating_add(other.platform_corrections_over_25cm);
    }

    pub fn mean_world_correction_m(&self) -> f32 {
        if self.samples == 0 {
            0.0
        } else {
            self.total_world_correction_m / (self.samples as f32)
        }
    }

    pub fn mean_platform_correction_m(&self) -> f32 {
        if self.samples == 0 {
            0.0
        } else {
            self.total_platform_correction_m / (self.samples as f32)
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct CorrectionDistance {
    world_m: f32,
    platform_m: f32,
}

impl CorrectionDistance {
    const ZERO: Self = Self {
        world_m: 0.0,
        platform_m: 0.0,
    };
}

fn vec3_distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    let dist = libm::sqrtf(dx * dx + dy * dy + dz * dz);
    if dist.is_finite() { dist } else { 0.0 }
}

fn world_position(world: &EngineWorld, entity: &str) -> Option<[f32; 3]> {
    world
        .world_transform(entity)
        .ok()
        .or_else(|| world.get::<engine_core::Transform>(entity).cloned())
        .map(|t| t.translation)
}

fn inverse_rigid_point(platform: &engine_core::Transform, world_point: [f32; 3]) -> [f32; 3] {
    let delta = glam::Vec3::from_array(world_point) - glam::Vec3::from_array(platform.translation);
    let q = glam::Quat::from_array(platform.rotation);
    let inv_q = if q.length_squared() > 1e-6 {
        q.normalize().conjugate()
    } else {
        glam::Quat::IDENTITY
    };
    (inv_q * delta).to_array()
}

fn entity_platform_correction_distance(
    before: &EngineWorld,
    after: &EngineWorld,
    entity: &str,
    world_dist: f32,
) -> f32 {
    #[cfg(feature = "physics3d")]
    if let Some(after_ride) = after.get::<engine_physics::CharacterRide>(entity)
        && let Some(after_att) = &after_ride.attachment
    {
        if let Some(before_ride) = before.get::<engine_physics::CharacterRide>(entity)
            && let Some(before_att) = &before_ride.attachment
            && before_att.platform.entity_id == after_att.platform.entity_id
        {
            return vec3_distance(before_att.foot, after_att.foot);
        }
        let pid = &after_att.platform.entity_id;
        if let (Ok(before_plat), Ok(after_plat), Some(before_pos), Some(after_pos)) = (
            before.world_transform(pid),
            after.world_transform(pid),
            world_position(before, entity),
            world_position(after, entity),
        ) {
            return vec3_distance(
                inverse_rigid_point(&before_plat, before_pos),
                inverse_rigid_point(&after_plat, after_pos),
            );
        }
    }
    if let (Some(before_parent), Some(after_parent)) = (before.parent(entity), after.parent(entity))
        && before_parent == after_parent
        && let (Ok(before_plat), Ok(after_plat), Some(before_pos), Some(after_pos)) = (
            before.world_transform(before_parent),
            after.world_transform(after_parent),
            world_position(before, entity),
            world_position(after, entity),
        )
    {
        return vec3_distance(
            inverse_rigid_point(&before_plat, before_pos),
            inverse_rigid_point(&after_plat, after_pos),
        );
    }
    world_dist
}

fn measure_peer_correction_distance(
    before: &EngineWorld,
    after: &EngineWorld,
    peer: &str,
) -> CorrectionDistance {
    let mut best = CorrectionDistance::ZERO;
    for (id, owner) in after.iter::<NetworkOwner>() {
        if owner.peer != peer {
            continue;
        }
        let (Some(before_pos), Some(after_pos)) =
            (world_position(before, id), world_position(after, id))
        else {
            continue;
        };
        let world_d = vec3_distance(before_pos, after_pos);
        let plat_d = entity_platform_correction_distance(before, after, id, world_d);
        if world_d > best.world_m {
            best.world_m = world_d;
        }
        if plat_d > best.platform_m {
            best.platform_m = plat_d;
        }
    }
    best
}

struct CapturedEntityPose {
    entity_id: String,
    world_pos: [f32; 3],
    #[cfg(feature = "physics3d")]
    ride_platform: Option<(String, [f32; 3])>,
    parent_local: Option<(String, [f32; 3])>,
}

fn capture_peer_poses(world: &EngineWorld, peer: &str) -> Vec<CapturedEntityPose> {
    let mut out = Vec::new();
    for (id, owner) in world.iter::<NetworkOwner>() {
        if owner.peer != peer {
            continue;
        }
        let Some(world_pos) = world_position(world, id) else {
            continue;
        };
        #[cfg(feature = "physics3d")]
        let ride_platform = world
            .get::<engine_physics::CharacterRide>(id)
            .and_then(|r| r.attachment.as_ref())
            .map(|att| (att.platform.entity_id.clone(), att.foot));

        let parent_local = world.parent(id).and_then(|pid| {
            world
                .world_transform(pid)
                .ok()
                .map(|pt| (pid.to_owned(), inverse_rigid_point(&pt, world_pos)))
        });
        out.push(CapturedEntityPose {
            entity_id: id.to_owned(),
            world_pos,
            #[cfg(feature = "physics3d")]
            ride_platform,
            parent_local,
        });
    }
    out
}

fn measure_peer_correction_from_poses(
    before: &[CapturedEntityPose],
    after: &EngineWorld,
    peer: &str,
) -> CorrectionDistance {
    let mut best = CorrectionDistance::ZERO;
    for prev in before {
        if after
            .get::<NetworkOwner>(&prev.entity_id)
            .is_none_or(|o| o.peer != peer)
        {
            continue;
        }
        let Some(after_pos) = world_position(after, &prev.entity_id) else {
            continue;
        };
        let world_d = vec3_distance(prev.world_pos, after_pos);
        let mut plat_d = world_d;
        #[cfg(feature = "physics3d")]
        let has_after_ride = if let Some(after_att) = after
            .get::<engine_physics::CharacterRide>(&prev.entity_id)
            .and_then(|r| r.attachment.as_ref())
        {
            if let Some((ref before_pid, before_foot)) = prev.ride_platform
                && before_pid == &after_att.platform.entity_id
            {
                plat_d = vec3_distance(before_foot, after_att.foot);
            }
            true
        } else {
            false
        };
        #[cfg(not(feature = "physics3d"))]
        let has_after_ride = false;

        if !has_after_ride
            && let Some((ref before_parent, before_local)) = prev.parent_local
            && after.parent(&prev.entity_id) == Some(before_parent.as_str())
            && let Ok(after_plat) = after.world_transform(before_parent)
        {
            plat_d = vec3_distance(before_local, inverse_rigid_point(&after_plat, after_pos));
        }
        if world_d > best.world_m {
            best.world_m = world_d;
        }
        if plat_d > best.platform_m {
            best.platform_m = plat_d;
        }
    }
    best
}

fn ewma_update(slot: &mut Option<f32>, sample: f32) -> f32 {
    let next = match *slot {
        None => sample,
        Some(prev) => {
            let alpha = if sample > prev { 0.35 } else { 0.125 };
            prev + alpha * (sample - prev)
        }
    };
    *slot = Some(next);
    next
}

fn filter_remote_actions(
    local_peer: &str,
    peer_last_actions: &BTreeMap<String, Actions>,
) -> BTreeMap<String, Actions> {
    peer_last_actions
        .iter()
        .filter(|(peer, actions)| peer.as_str() != local_peer && !actions.is_empty())
        .map(|(peer, actions)| (peer.clone(), actions.clone()))
        .collect()
}

/// Device-side input history. It is deliberately separate from game saves;
/// reconnect starts a new connection generation and fresh authoritative history.
pub struct PredictedClient {
    session: String,
    identity: NetworkIdentity,
    peer: String,
    generation: u64,
    epoch: u64,
    sequence: u64,
    lead: u64,
    max_future_ticks: u64,
    adaptive_lead: bool,
    smoothed_rtt_ms: Option<f32>,
    smoothed_jitter_ms: Option<f32>,
    last_tick: u64,
    last_checksum: String,
    last_compact_hash_prefix: Option<[u8; 8]>,
    snapshots: engine_core::FastSnapshotRing,
    pending: BTreeMap<u64, InputPacket>,
    recent_inputs: VecDeque<InputPacket>,
    peer_last_actions: BTreeMap<String, Actions>,
    predict_remote_inputs: bool,
    corrections: u64,
    authoritative: ServerFrame,
}
impl PredictedClient {
    pub fn connect(sim: &mut Simulation, frame: ServerFrame, lead: u64) -> Result<Self, String> {
        frame_bounds(&frame)?;
        if frame.identity != NetworkIdentity::of(sim) {
            return Err("Network simulation identity mismatch".into());
        }
        let max_future_ticks = frame.max_future_ticks;
        if !(1..max_future_ticks).contains(&lead) {
            return Err(format!(
                "Prediction lead requires 1..{} ticks",
                max_future_ticks.saturating_sub(1)
            ));
        }
        for actions in frame.peer_last_actions.values() {
            registered_actions(sim, actions)?;
        }
        let mut candidate = sim.engine().restored_candidate(frame.checkpoint.clone())?;
        candidate.set_validation_policy(engine_core::ValidationPolicy::Full)?;
        let mut snapshots =
            engine_core::FastSnapshotRing::new((MAX_CONFIGURABLE_FUTURE_TICKS as usize) * 2 + 8);
        let _ = snapshots.capture(&candidate);
        let peer_last_actions = filter_remote_actions(&frame.peer, &frame.peer_last_actions);
        let client = Self {
            session: frame.session.clone(),
            identity: frame.identity.clone(),
            peer: frame.peer.clone(),
            generation: frame.generation,
            epoch: frame.ownership_epoch,
            sequence: frame.received_sequence,
            lead,
            max_future_ticks,
            adaptive_lead: false,
            smoothed_rtt_ms: None,
            smoothed_jitter_ms: None,
            last_tick: frame.checkpoint.tick,
            last_checksum: frame.checkpoint.checksum.clone(),
            last_compact_hash_prefix: None,
            snapshots,
            pending: BTreeMap::new(),
            recent_inputs: VecDeque::new(),
            peer_last_actions,
            predict_remote_inputs: true,
            corrections: 0,
            authoritative: frame,
        };
        *sim.engine_mut() = candidate;
        Ok(client)
    }
    pub fn snapshot_ring(&self) -> &engine_core::FastSnapshotRing {
        &self.snapshots
    }
    pub fn peer(&self) -> &str {
        &self.peer
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn session(&self) -> &str {
        &self.session
    }
    pub fn lead(&self) -> u64 {
        self.lead
    }
    pub fn max_future_ticks(&self) -> u64 {
        self.max_future_ticks
    }
    pub fn set_lead(&mut self, lead: u64) -> Result<(), String> {
        if !(1..self.max_future_ticks).contains(&lead) {
            return Err(format!(
                "Prediction lead {lead} requires 1..={}",
                self.max_future_ticks.saturating_sub(1)
            ));
        }
        self.lead = lead;
        Ok(())
    }
    pub fn set_max_future_ticks(&mut self, max_future_ticks: u64) -> Result<(), String> {
        if !(2..=MAX_CONFIGURABLE_FUTURE_TICKS).contains(&max_future_ticks) {
            return Err(format!(
                "Client max_future_ticks {max_future_ticks} requires 2..={MAX_CONFIGURABLE_FUTURE_TICKS}"
            ));
        }
        self.max_future_ticks = max_future_ticks;
        self.clamp_lead();
        Ok(())
    }
    fn max_lead(&self) -> u64 {
        self.max_future_ticks.saturating_sub(1).max(1)
    }
    fn clamp_lead(&mut self) {
        self.lead = self.lead.clamp(1, self.max_lead());
    }
    fn record_correction(&mut self) {
        self.corrections = self
            .corrections
            .saturating_add(1)
            .min(engine_core::MAX_TICK);
    }
    pub fn adaptive_lead(&self) -> bool {
        self.adaptive_lead
    }
    pub fn set_adaptive_lead(&mut self, enabled: bool) {
        self.adaptive_lead = enabled;
    }
    pub fn smoothed_rtt_ms(&self) -> Option<f32> {
        self.smoothed_rtt_ms
    }
    pub fn smoothed_jitter_ms(&self) -> Option<f32> {
        self.smoothed_jitter_ms
    }
    /// Updates the prediction lead from a measured round-trip delay and jitter
    /// (in milliseconds) using asymmetric EWMA smoothing and deadband hysteresis.
    ///
    /// Returns the active lead in ticks (`1..=max_future_ticks - 1`).
    pub fn adapt_lead_for_rtt_ms(&mut self, rtt_ms: f32, jitter_ms: f32) -> Result<u64, String> {
        if !rtt_ms.is_finite() || rtt_ms < 0.0 || !jitter_ms.is_finite() || jitter_ms < 0.0 {
            return Err("RTT and jitter measurements must be finite and non-negative".into());
        }
        let first_sample = self.smoothed_rtt_ms.is_none();
        let srtt = ewma_update(&mut self.smoothed_rtt_ms, rtt_ms);
        let sjitter = ewma_update(&mut self.smoothed_jitter_ms, jitter_ms);

        let max_lead = self.max_lead();
        // Full RTT + jitter + 2-tick phase/resend headroom.
        let desired_f = (srtt + sjitter) * (crate::TICK_HZ as f32 / 1000.0) + 2.0;
        let desired = (libm::ceilf(desired_f).max(1.0) as u64).clamp(1, max_lead);
        let current = self.lead as f32;
        if first_sample || desired_f > current + 0.25 {
            self.lead = desired;
        } else if desired_f < current - 1.25 {
            self.lead = self.lead.saturating_sub(1).max(desired).clamp(1, max_lead);
        }
        Ok(self.lead)
    }
    /// Returns up to `redundancy` most recent local [`InputPacket`]s in ascending
    /// chronological order so callers can resend recent ticks to recover from loss.
    pub fn recent_input_packets(&self, redundancy: usize) -> Vec<InputPacket> {
        if redundancy == 0 || self.recent_inputs.is_empty() {
            return Vec::new();
        }
        let take = redundancy.min(self.recent_inputs.len());
        let start = self.recent_inputs.len() - take;
        self.recent_inputs.iter().skip(start).cloned().collect()
    }
    pub fn predict_remote_inputs(&self) -> bool {
        self.predict_remote_inputs
    }
    pub fn set_predict_remote_inputs(&mut self, enabled: bool) {
        self.predict_remote_inputs = enabled;
    }
    pub fn peer_last_actions(&self) -> &BTreeMap<String, Actions> {
        &self.peer_last_actions
    }
    fn build_predicted_peers(
        &self,
        remote_actions: &BTreeMap<String, Actions>,
        local_actions: Option<&Actions>,
    ) -> BTreeMap<String, Actions> {
        let mut peers = BTreeMap::new();
        if self.predict_remote_inputs {
            for (peer, actions) in remote_actions {
                if peer != &self.peer && !actions.is_empty() {
                    peers.insert(peer.clone(), actions.clone());
                }
            }
        }
        if let Some(actions) = local_actions {
            peers.insert(self.peer.clone(), actions.clone());
        }
        peers
    }
    pub fn predict(
        &mut self,
        sim: &mut Simulation,
        actions: Actions,
    ) -> Result<InputPacket, String> {
        registered_actions(sim, &actions)?;
        if NetworkIdentity::of(sim) != self.identity {
            return Err("Prediction simulation changed".into());
        }
        let target = sim
            .engine()
            .tick()
            .max(self.last_tick.saturating_add(self.lead));
        if target > self.last_tick.saturating_add(self.max_future_ticks)
            || self.pending.len() > self.max_future_ticks as usize
        {
            return Err("Prediction window full; poll or reconnect before advancing".into());
        }
        let sequence = self
            .sequence
            .checked_add(1)
            .filter(|v| *v <= engine_core::MAX_TICK)
            .ok_or("Input sequence exhausted")?;
        let packet = InputPacket {
            session: self.session.clone(),
            peer: self.peer.clone(),
            generation: self.generation,
            ownership_epoch: self.epoch,
            sequence,
            tick: target,
            actions,
        };
        // Capture a fast in-memory rollback guard and record per-tick FastSnapshots
        // for zero-JSON compact binary reconciliation.
        let guard = sim.engine().fast_snapshot()?;
        let mut captured = Vec::new();
        let stepped = (|| -> Result<(), String> {
            if self.snapshots.get(sim.engine().tick()).is_none() {
                captured.push(sim.engine().fast_snapshot()?);
            }
            while sim.engine().tick() < target {
                let tick = sim.engine().tick();
                let peers = self.build_predicted_peers(&self.peer_last_actions, None);
                step_inputs(sim, NetworkInputs { tick, peers })?;
                captured.push(sim.engine().fast_snapshot()?);
            }
            let peers = self.build_predicted_peers(&self.peer_last_actions, Some(&packet.actions));
            step_inputs(
                sim,
                NetworkInputs {
                    tick: target,
                    peers,
                },
            )?;
            captured.push(sim.engine().fast_snapshot()?);
            Ok(())
        })();
        if let Err(error) = stepped {
            let _ = sim.engine_mut().fast_restore(&guard);
            return Err(error);
        }
        for snap in captured {
            self.snapshots.push(snap);
        }
        self.sequence = sequence;
        self.pending.insert(target, packet.clone());
        self.recent_inputs.push_back(packet.clone());
        while self.recent_inputs.len() > MAX_CONFIGURABLE_FUTURE_TICKS as usize {
            self.recent_inputs.pop_front();
        }
        Ok(packet)
    }
    pub fn acknowledged_frame(&self) -> Result<String, String> {
        frame_revision(&self.authoritative)
    }
    pub fn authoritative_frame(&self) -> &ServerFrame {
        &self.authoritative
    }
    pub fn receive_update(
        &mut self,
        sim: &mut Simulation,
        update: FrameUpdate,
    ) -> Result<PredictionReport, String> {
        let frame = update.reconstruct(Some(&self.authoritative))?;
        self.receive(sim, frame)
    }
    pub fn receive(
        &mut self,
        sim: &mut Simulation,
        frame: ServerFrame,
    ) -> Result<PredictionReport, String> {
        self.receive_with_authoritative(sim, frame, |_| {})
    }
    /// Reconcile an authoritative `ServerFrame` while observing the restored
    /// authoritative engine once before pending local inputs are replayed, avoiding
    /// duplicate JSON checkpoint restoration in co-op hosts.
    pub fn receive_with_authoritative(
        &mut self,
        sim: &mut Simulation,
        frame: ServerFrame,
        on_authoritative: impl FnOnce(&engine_core::Engine),
    ) -> Result<PredictionReport, String> {
        let fresh = frame.ownership_epoch > self.epoch
            || (frame.ownership_epoch == self.epoch && frame.checkpoint.tick >= self.last_tick);
        let report = self.receive_inner(sim, &frame, on_authoritative)?;
        if fresh {
            self.authoritative = frame;
        }
        Ok(report)
    }
    fn receive_inner(
        &mut self,
        sim: &mut Simulation,
        frame: &ServerFrame,
        on_authoritative: impl FnOnce(&engine_core::Engine),
    ) -> Result<PredictionReport, String> {
        frame_bounds(frame)?;
        if frame.session != self.session
            || frame.peer != self.peer
            || frame.generation != self.generation
            || frame.identity.protocol != self.identity.protocol
            || frame.identity.catalog != self.identity.catalog
            || frame.identity.application != self.identity.application
        {
            return Err(
                "Snapshot belongs to another session, peer, generation or simulation".into(),
            );
        }
        if frame.identity.source != self.identity.source {
            if frame.ownership_epoch <= self.epoch {
                return Err(
                    "Scene revision change requires a strictly newer ownership epoch".into(),
                );
            }
            let base_scene = frame
                .reload_source
                .as_ref()
                .unwrap_or(&frame.checkpoint.scene);
            // A hot-reloaded prediction starts with the same Full default as connect.
            let candidate =
                Simulation::from_checkpoint(base_scene.clone(), frame.checkpoint.clone())?;
            if NetworkIdentity::of(&candidate) != frame.identity {
                return Err("Hot-reloaded simulation identity mismatch".into());
            }
            for actions in frame.peer_last_actions.values() {
                registered_actions(&candidate, actions)?;
            }
            let distance = measure_peer_correction_distance(
                sim.engine().world(),
                candidate.engine().world(),
                &self.peer,
            );
            let next_remote_actions = filter_remote_actions(&self.peer, &frame.peer_last_actions);
            *sim = candidate;
            self.identity = frame.identity.clone();
            self.epoch = frame.ownership_epoch;
            self.max_future_ticks = frame.max_future_ticks;
            self.clamp_lead();
            self.last_tick = frame.checkpoint.tick;
            self.last_checksum = frame.checkpoint.checksum.clone();
            self.last_compact_hash_prefix = None;
            self.snapshots.clear();
            let _ = self.snapshots.capture(sim.engine());
            self.pending.clear();
            self.recent_inputs.clear();
            self.peer_last_actions = next_remote_actions;
            self.record_correction();
            on_authoritative(sim.engine());
            return Ok(self.report(sim, false, 0, true, true, distance));
        }
        for actions in frame.peer_last_actions.values() {
            registered_actions(sim, actions)?;
        }
        if frame.ownership_epoch < self.epoch
            || (frame.ownership_epoch == self.epoch && frame.checkpoint.tick < self.last_tick)
        {
            return Ok(self.report(sim, true, 0, false, false, CorrectionDistance::ZERO));
        }
        if frame.checkpoint.tick == self.last_tick
            && frame.ownership_epoch == self.epoch
            && frame.checkpoint.checksum == self.last_checksum
            && frame.checkpoint == self.authoritative.checkpoint
        {
            return Ok(self.report(sim, true, 0, false, false, CorrectionDistance::ZERO));
        }
        let restored = sim.engine().restored_candidate(frame.checkpoint.clone())?;
        if frame.checkpoint.tick == self.last_tick && frame.ownership_epoch == self.epoch {
            if !self.last_checksum.is_empty() && frame.checkpoint.checksum != self.last_checksum {
                return Err("Conflicting authoritative checkpoint for the same tick/epoch".into());
            }
            if !self.last_checksum.is_empty() {
                return Ok(self.report(sim, true, 0, false, false, CorrectionDistance::ZERO));
            }
        }
        let same_source_reload =
            frame.ownership_epoch > self.epoch && frame.checkpoint.tick < self.last_tick;
        let next_remote_actions = filter_remote_actions(&self.peer, &frame.peer_last_actions);
        let mut pending = self.pending.clone();
        if frame.ownership_epoch != self.epoch {
            pending.clear();
        } else {
            pending.retain(|tick, _| *tick >= frame.checkpoint.tick);
        }
        let mut candidate = Simulation { engine: restored };
        let end = pending
            .last_key_value()
            .map_or(candidate.engine().tick(), |(tick, _)| {
                tick.saturating_add(1)
            });
        let replay_limit = self.max_future_ticks.max(frame.max_future_ticks) + 1;
        if end.saturating_sub(candidate.engine().tick()) > replay_limit {
            return Err("Snapshot replay exceeds bounded prediction window".into());
        }
        let mut on_authoritative = Some(on_authoritative);
        let replayed = end - candidate.engine().tick();
        if replayed > 0
            && let Some(observe) = on_authoritative.take()
        {
            observe(candidate.engine());
        }
        let mut rebuilt_snaps = Vec::with_capacity((replayed as usize) + 1);
        rebuilt_snaps.push(candidate.engine().fast_snapshot()?);
        while candidate.engine().tick() < end {
            let tick = candidate.engine().tick();
            let local_actions = pending.get(&tick).map(|p| &p.actions);
            let peers = self.build_predicted_peers(&next_remote_actions, local_actions);
            step_inputs(&mut candidate, NetworkInputs { tick, peers })?;
            rebuilt_snaps.push(candidate.engine().fast_snapshot()?);
        }
        // Local reconciliation equality check between the predicted engine and the
        // authoritative replayed candidate in the same process: use the O(dirty)
        // 32-byte Merkle `fast_state_hash()` (zero hex formatting, zero sequential
        // full-world SHA-256) while keeping wire/receipt `Checkpoint.checksum` and
        // `frame_revision` hashes 100% canonical and bit-identical.
        let corrected = same_source_reload
            || (sim.engine().tick() == candidate.engine().tick()
                && sim.engine().fast_state_hash()? != candidate.engine().fast_state_hash()?);
        let distance = if corrected {
            measure_peer_correction_distance(
                sim.engine().world(),
                candidate.engine().world(),
                &self.peer,
            )
        } else {
            CorrectionDistance::ZERO
        };
        *sim.engine_mut() = candidate.engine;
        if let Some(observe) = on_authoritative.take() {
            observe(sim.engine());
        }
        if frame.ownership_epoch != self.epoch {
            self.recent_inputs.clear();
        } else {
            self.recent_inputs
                .retain(|pkt| pkt.tick >= frame.checkpoint.tick);
        }
        self.pending = pending;
        self.max_future_ticks = frame.max_future_ticks;
        self.clamp_lead();
        self.peer_last_actions = next_remote_actions;
        self.last_tick = frame.checkpoint.tick;
        self.last_checksum = frame.checkpoint.checksum.clone();
        self.last_compact_hash_prefix = None;
        self.snapshots.clear();
        for snap in rebuilt_snaps {
            self.snapshots.push(snap);
        }
        self.epoch = frame.ownership_epoch;
        if corrected {
            self.record_correction();
        }
        Ok(self.report(
            sim,
            false,
            replayed,
            corrected,
            same_source_reload,
            distance,
        ))
    }
    /// Reconciles an authoritative MTU-safe binary [`CompactWorldState`] packet against
    /// this client's local [`engine_core::FastSnapshotRing`], patching platform/rider/nearby
    /// entity state and replaying pending local + predicted remote inputs to the current
    /// predicted tick without JSON checkpoint deserialization.
    ///
    /// Returns an `Err` signaling that a full checkpoint resync is required if
    /// `ownership_epoch` / `scene_revision` changed or `state.tick` is absent from the
    /// local snapshot ring.
    pub fn receive_compact_state(
        &mut self,
        sim: &mut Simulation,
        bytes: &[u8],
        layout: &CompactLayoutTable,
    ) -> Result<PredictionReport, String> {
        layout.validate()?;
        if NetworkIdentity::of(sim) != self.identity {
            return Err("Prediction simulation changed".into());
        }
        if layout.scene_revision != self.identity.source || layout.ownership_epoch != self.epoch {
            return Err(
                "Compact layout scene_revision or ownership_epoch mismatch; request full checkpoint resync"
                    .into(),
            );
        }
        let state = CompactWorldState::decode_binary(bytes)?;
        if state.ownership_epoch != self.epoch {
            return Err(
                "Compact state ownership_epoch changed; request full checkpoint resync".into(),
            );
        }
        let decoded_actions = state.decode_peer_last_actions(layout)?;
        for actions in decoded_actions.values() {
            registered_actions(sim, actions)?;
        }
        let next_remote_actions = filter_remote_actions(&self.peer, &decoded_actions);

        if state.tick < self.last_tick {
            return Ok(self.report(sim, true, 0, false, false, CorrectionDistance::ZERO));
        }
        if state.tick == self.last_tick
            && self.last_compact_hash_prefix == Some(state.state_hash_prefix)
        {
            return Ok(self.report(sim, true, 0, false, false, CorrectionDistance::ZERO));
        }

        if self.snapshots.get(state.tick).is_none() {
            return Err(format!(
                "Compact state tick {} not in local FastSnapshot ring; request full checkpoint resync",
                state.tick
            ));
        }

        let before_tick = sim.engine().tick();
        let before_hash = sim.engine().fast_state_hash()?;
        let before_poses = capture_peer_poses(sim.engine().world(), &self.peer);
        let guard = sim.engine().fast_snapshot()?;

        // Restore the local predicted snapshot at `state.tick` in place.
        if let Err(error) = self.snapshots.restore_tick(sim.engine_mut(), state.tick) {
            let _ = sim.engine_mut().fast_restore(&guard);
            return Err(error);
        }

        // Fast zero-work path: if the predicted world at `state.tick` already matches
        // the server's 64-bit Merkle hash prefix and held remote actions are unchanged,
        // skip patching and replay completely.
        let restored_hash = match sim.engine().fast_state_hash() {
            Ok(h) => h,
            Err(error) => {
                let _ = sim.engine_mut().fast_restore(&guard);
                return Err(error);
            }
        };
        if restored_hash[..8] == state.state_hash_prefix
            && next_remote_actions == self.peer_last_actions
        {
            sim.engine_mut().fast_restore(&guard)?;
            self.pending.retain(|tick, _| *tick >= state.tick);
            self.recent_inputs.retain(|pkt| pkt.tick >= state.tick);
            self.snapshots.retain_since(state.tick);
            self.last_tick = state.tick;
            self.last_compact_hash_prefix = Some(state.state_hash_prefix);
            self.last_checksum.clear();
            return Ok(self.report(sim, false, 0, false, false, CorrectionDistance::ZERO));
        }

        let mut pending = self.pending.clone();
        pending.retain(|tick, _| *tick >= state.tick);
        let end = pending
            .last_key_value()
            .map_or(state.tick, |(tick, _)| tick.saturating_add(1));
        let replay_limit = self.max_future_ticks + 1;
        if end.saturating_sub(state.tick) > replay_limit {
            let _ = sim.engine_mut().fast_restore(&guard);
            return Err("Compact snapshot replay exceeds bounded prediction window".into());
        }

        let replayed = end - state.tick;
        let mut rebuilt_snaps = Vec::with_capacity((replayed as usize) + 1);
        let replay_res: Result<(), String> = (|| {
            let patched = sim
                .engine()
                .edited_candidate(|w| compact::apply_compact_state_to_world(w, &state, layout))?;
            *sim.engine_mut() = patched;
            rebuilt_snaps.push(sim.engine().fast_snapshot()?);
            while sim.engine().tick() < end {
                let tick = sim.engine().tick();
                let local_actions = pending.get(&tick).map(|p| &p.actions);
                let peers = self.build_predicted_peers(&next_remote_actions, local_actions);
                step_inputs(sim, NetworkInputs { tick, peers })?;
                rebuilt_snaps.push(sim.engine().fast_snapshot()?);
            }
            Ok(())
        })();
        if let Err(error) = replay_res {
            let _ = sim.engine_mut().fast_restore(&guard);
            return Err(error);
        }

        let after_hash = match sim.engine().fast_state_hash() {
            Ok(h) => h,
            Err(error) => {
                let _ = sim.engine_mut().fast_restore(&guard);
                return Err(error);
            }
        };
        let corrected = sim.engine().tick() != before_tick || after_hash != before_hash;
        let distance = if corrected {
            measure_peer_correction_from_poses(&before_poses, sim.engine().world(), &self.peer)
        } else {
            CorrectionDistance::ZERO
        };

        self.snapshots.truncate_after(state.tick);
        for snap in rebuilt_snaps {
            self.snapshots.push(snap);
        }
        self.snapshots.retain_since(state.tick);
        self.pending = pending;
        self.recent_inputs.retain(|pkt| pkt.tick >= state.tick);
        self.peer_last_actions = next_remote_actions;
        self.last_tick = state.tick;
        self.last_compact_hash_prefix = Some(state.state_hash_prefix);
        self.last_checksum.clear();
        if corrected {
            self.record_correction();
        }
        Ok(self.report(sim, false, replayed, corrected, false, distance))
    }

    fn report(
        &self,
        sim: &Simulation,
        ignored: bool,
        replayed_ticks: u64,
        corrected: bool,
        reloaded_scene: bool,
        distance: CorrectionDistance,
    ) -> PredictionReport {
        PredictionReport {
            ignored,
            authoritative_tick: self.last_tick,
            predicted_tick: sim.engine().tick(),
            replayed_ticks,
            corrected,
            corrections: self.corrections,
            pending: self.pending.len(),
            reloaded_scene,
            world_correction_distance_m: distance.world_m,
            platform_correction_distance_m: distance.platform_m,
        }
    }
}
pub(super) fn frame_bounds(f: &ServerFrame) -> Result<(), String> {
    if !valid_session(&f.session)
        || !valid_peer(&f.peer)
        || f.identity.protocol != PROTOCOL
        || f.generation == 0
        || !(1..=MAX_CONFIGURABLE_FUTURE_TICKS).contains(&f.max_future_ticks)
        || [
            f.generation,
            f.ownership_epoch,
            f.presentation_epoch,
            f.received_sequence,
            f.applied_sequence,
            f.late_inputs,
        ]
        .iter()
        .any(|v| *v > engine_core::MAX_TICK)
        || f.applied_sequence > f.received_sequence
        || f.connected.len() > MAX_PEERS
        || f.connected.iter().any(|p| !valid_peer(p))
        || !f.connected.contains(&f.peer)
        || f.peer_last_actions.len() > MAX_PEERS
        || f.peer_last_actions.keys().any(|p| !valid_peer(p))
        || crate::encoded_json_len(f)? > MAX_STATE_BYTES
    {
        return Err("Invalid bounded server frame".into());
    }
    for actions in f.peer_last_actions.values() {
        validate_actions(actions)?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "client_tests.rs"]
mod tests;
