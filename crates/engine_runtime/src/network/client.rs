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
        #[cfg(not(feature = "physics3d"))]
        let ride_platform = None;

        let parent_local = world.parent(id).and_then(|pid| {
            world
                .world_transform(pid)
                .ok()
                .map(|pt| (pid.to_owned(), inverse_rigid_point(&pt, world_pos)))
        });
        out.push(CapturedEntityPose {
            entity_id: id.to_owned(),
            world_pos,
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
        if let Some(after_att) = after
            .get::<engine_physics::CharacterRide>(&prev.entity_id)
            .and_then(|r| r.attachment.as_ref())
        {
            if let Some((ref before_pid, before_foot)) = prev.ride_platform
                && before_pid == &after_att.platform.entity_id
            {
                plat_d = vec3_distance(before_foot, after_att.foot);
            }
        } else if let Some((ref before_parent, before_local)) = prev.parent_local
            && after.parent(&prev.entity_id) == Some(before_parent.as_str())
            && let Ok(after_plat) = after.world_transform(before_parent)
        {
            plat_d = vec3_distance(before_local, inverse_rigid_point(&after_plat, after_pos));
        }
        #[cfg(not(feature = "physics3d"))]
        if let Some((ref before_parent, before_local)) = prev.parent_local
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
        let candidate = sim.engine().restored_candidate(frame.checkpoint.clone())?;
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
        self.lead = self.lead.min(max_future_ticks.saturating_sub(1)).max(1);
        Ok(())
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
        let srtt = match self.smoothed_rtt_ms {
            None => rtt_ms,
            Some(prev) => {
                let alpha = if rtt_ms > prev { 0.35 } else { 0.125 };
                prev + alpha * (rtt_ms - prev)
            }
        };
        let sjitter = match self.smoothed_jitter_ms {
            None => jitter_ms,
            Some(prev) => {
                let alpha = if jitter_ms > prev { 0.35 } else { 0.125 };
                prev + alpha * (jitter_ms - prev)
            }
        };
        self.smoothed_rtt_ms = Some(srtt);
        self.smoothed_jitter_ms = Some(sjitter);

        let max_lead = self.max_future_ticks.saturating_sub(1).max(1);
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
            let mut candidate =
                Simulation::from_checkpoint(base_scene.clone(), frame.checkpoint.clone())?;
            candidate
                .engine_mut()
                .set_validation_policy(sim.engine().validation_policy())?;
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
            self.lead = self
                .lead
                .min(self.max_future_ticks.saturating_sub(1))
                .max(1);
            self.last_tick = frame.checkpoint.tick;
            self.last_checksum = frame.checkpoint.checksum.clone();
            self.last_compact_hash_prefix = None;
            self.snapshots.clear();
            let _ = self.snapshots.capture(sim.engine());
            self.pending.clear();
            self.recent_inputs.clear();
            self.peer_last_actions = next_remote_actions;
            self.corrections = self
                .corrections
                .saturating_add(1)
                .min(engine_core::MAX_TICK);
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
        self.lead = self
            .lead
            .min(self.max_future_ticks.saturating_sub(1))
            .max(1);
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
            self.corrections = self
                .corrections
                .saturating_add(1)
                .min(engine_core::MAX_TICK);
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
            self.corrections = self
                .corrections
                .saturating_add(1)
                .min(engine_core::MAX_TICK);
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
mod tests {
    use super::*;
    use engine_core::{EngineBuilder, SystemDescriptor, Transform};
    use serde_json::json;

    const ALICE_ID: &str = "c11e0000-0000-4000-8000-000000000001";
    const BOB_ID: &str = "c11e0000-0000-4000-8000-000000000002";

    fn prediction_scene(extra_entities: usize) -> engine_model::Scene {
        let mut entities = serde_json::Map::new();
        entities.insert(
            ALICE_ID.into(),
            json!({
                "label": "Alice",
                "components": {
                    "engine.transform3d@1": Transform::default(),
                    NETWORK_OWNER: { "peer": "alice" }
                }
            }),
        );
        entities.insert(
            BOB_ID.into(),
            json!({
                "label": "Bob",
                "components": {
                    "engine.transform3d@1": Transform {
                        translation: [0.0, 2.0, 0.0],
                        ..Default::default()
                    },
                    NETWORK_OWNER: { "peer": "bob" }
                }
            }),
        );
        for idx in 0..extra_entities {
            let id = format!("c11e0000-0000-4000-8000-{:012x}", idx + 10);
            entities.insert(
                id,
                json!({
                    "label": format!("Prop-{idx}"),
                    "components": {
                        "engine.transform3d@1": Transform {
                            translation: [(idx % 64) as f32, 0.0, (idx / 64) as f32],
                            ..Default::default()
                        }
                    }
                }),
            );
        }
        serde_json::from_value(json!({
            "schema_version": 1,
            "id": "c11e0000-0000-4000-8000-000000000000",
            "label": "PredictedClient fast_state_hash fixture",
            "entities": entities
        }))
        .unwrap()
    }

    fn prediction_sim(extra_entities: usize) -> Simulation {
        let mut b = EngineBuilder::new();
        b.set_application_identity(&engine_core::canonical_hash(&"client-fast-hash-v1").unwrap())
            .unwrap();
        b.add_plugin(NetworkPlugin).unwrap();
        b.register_action("move_x", "Horizontal motion", -1.0, 1.0)
            .unwrap();
        b.add_system(
            SystemDescriptor::new("fixture.client_motion")
                .reads(NETWORK_INPUTS)
                .reads(NETWORK_OWNER)
                .writes("engine.transform3d@1"),
            |w, c| {
                for id in w.query::<NetworkOwner>() {
                    let dx = owned_action(w, &id, "move_x");
                    let t = w
                        .get_mut::<Transform>(&id)
                        .ok_or("Missing client fixture transform")?;
                    t.translation[0] += dx * c.dt * 4.0;
                }
                Ok(())
            },
        )
        .unwrap();
        Simulation::from_builder(b, prediction_scene(extra_entities), 77).unwrap()
    }

    #[test]
    fn predicted_client_fast_state_hash_reconciliation_detects_single_entity_divergence_and_preserves_canonical_receipts()
     {
        let alice_ticket = "alice-fast-hash-ticket-0123456789abcdef0123456789";
        let bob_ticket = "bob-fast-hash-ticket-0123456789abcdef0123456789ab";
        let tickets = BTreeMap::from([
            ("alice".into(), alice_ticket.into()),
            ("bob".into(), bob_ticket.into()),
        ]);
        let mut server =
            NetworkServer::new(prediction_sim(64), "pred-fast".into(), tickets).unwrap();
        let mut alice_sim = prediction_sim(64);
        let id = NetworkIdentity::of(&alice_sim);
        let welcome = server.connect("alice", alice_ticket, &id).unwrap();
        let bob_welcome = server.connect("bob", bob_ticket, &id).unwrap();
        let mut alice = PredictedClient::connect(&mut alice_sim, welcome, 1).unwrap();

        // 1) Matching prediction (only Alice moves; Bob is idle) -> zero correction.
        let pkt0 = alice
            .predict(&mut alice_sim, BTreeMap::from([("move_x".into(), 1.0)]))
            .unwrap();
        assert_eq!(
            server.submit(alice_ticket, pkt0).unwrap(),
            InputAdmission::Queued
        );
        // Step server twice to reach tick 2 (alice predicted tick 1, so engine tick == 2).
        server.tick().unwrap();
        server.tick().unwrap();
        let frame0 = server
            .poll("alice", alice_ticket, alice.generation())
            .unwrap();
        assert_eq!(
            frame0.checkpoint.checksum,
            server.simulation().try_checkpoint().unwrap().checksum
        );
        let rep0 = alice.receive(&mut alice_sim, frame0).unwrap();
        assert!(
            !rep0.corrected,
            "matching prediction must not flag a correction"
        );
        assert_eq!(rep0.corrections, 0);
        assert_eq!(
            alice_sim.engine().state_hash().unwrap(),
            server.simulation().engine().state_hash().unwrap()
        );

        // 2) Divergent remote action (Bob moves on tick 3 while Alice only predicted herself)
        // -> single-entity divergence detected by `fast_state_hash()`!
        let pkt1 = alice
            .predict(&mut alice_sim, BTreeMap::from([("move_x".into(), 1.0)]))
            .unwrap();
        let bob_pkt = InputPacket {
            session: bob_welcome.session.clone(),
            peer: "bob".into(),
            generation: bob_welcome.generation,
            ownership_epoch: bob_welcome.ownership_epoch,
            sequence: 1,
            tick: pkt1.tick,
            actions: BTreeMap::from([("move_x".into(), -0.5)]),
        };
        assert_eq!(
            server.submit(alice_ticket, pkt1).unwrap(),
            InputAdmission::Queued
        );
        assert_eq!(
            server.submit(bob_ticket, bob_pkt).unwrap(),
            InputAdmission::Queued
        );
        // Step server through both the idle lead tick and `pkt1.tick` where Bob's input applies.
        server.tick().unwrap();
        server.tick().unwrap();
        let frame1 = server
            .poll("alice", alice_ticket, alice.generation())
            .unwrap();
        let expected_canonical = server.simulation().engine().state_hash().unwrap();
        let expected_cp_checksum = server.simulation().try_checkpoint().unwrap().checksum;
        let rep1 = alice.receive(&mut alice_sim, frame1).unwrap();
        assert!(
            rep1.corrected,
            "single-entity divergence must be detected via fast_state_hash()"
        );
        assert_eq!(rep1.corrections, 1);
        assert_eq!(alice_sim.engine().state_hash().unwrap(), expected_canonical);
        assert_eq!(
            alice_sim.try_checkpoint().unwrap().checksum,
            expected_cp_checksum
        );
        assert_eq!(
            alice_sim.engine().fast_state_hash().unwrap(),
            server.simulation().engine().fast_state_hash().unwrap()
        );
    }

    fn hot_reload_app_factory() -> Result<EngineBuilder, String> {
        let mut b = EngineBuilder::new();
        b.set_application_identity(&engine_core::canonical_hash(&"client-hot-reload-v1")?)?;
        b.add_plugin(NetworkPlugin)?;
        b.register_action("move_x", "Horizontal motion", -1.0, 1.0)?;
        b.add_system(
            SystemDescriptor::new("fixture.hot_reload_motion")
                .reads(NETWORK_INPUTS)
                .reads(NETWORK_OWNER)
                .writes("engine.transform3d@1"),
            |w, c| {
                for id in w.query::<NetworkOwner>() {
                    let dx = owned_action(w, &id, "move_x");
                    let t = w
                        .get_mut::<Transform>(&id)
                        .ok_or("Missing hot-reload fixture transform")?;
                    t.translation[0] += dx * c.dt * 4.0;
                }
                Ok(())
            },
        )?;
        Ok(b)
    }

    fn hot_reload_scene_v(label: &str, extra_entities: usize, alice_x: f32) -> engine_model::Scene {
        let mut scene = prediction_scene(extra_entities);
        scene.label = label.into();
        if let Some(alice) = scene.entities.get_mut(ALICE_ID) {
            alice.components.insert(
                "engine.transform3d@1".into(),
                serde_json::to_value(Transform {
                    translation: [alice_x, 0.0, 0.0],
                    ..Default::default()
                })
                .unwrap(),
            );
        }
        scene
    }

    #[test]
    fn two_peer_synchronized_hot_reload_converges_and_drops_stale_inputs() {
        std::thread::spawn(|| {
            crate::install_application(hot_reload_app_factory).unwrap();

            let alice_ticket = "alice-hot-reload-ticket-0123456789abcdef012345678";
            let bob_ticket = "bob-hot-reload-ticket-0123456789abcdef0123456789a";
            let tickets = BTreeMap::from([
                ("alice".into(), alice_ticket.into()),
                ("bob".into(), bob_ticket.into()),
            ]);
            let scene_v1 = hot_reload_scene_v("Scene V1", 1, 0.0);
            let rev_v1 = scene_v1.revision();

            let mut server = NetworkServer::new(
                Simulation::new(scene_v1.clone(), 77).unwrap(),
                "hot-reload-sync".into(),
                tickets,
            )
            .unwrap();
            let mut alice_sim = Simulation::new(scene_v1.clone(), 77).unwrap();
            let mut bob_sim = Simulation::new(scene_v1, 77).unwrap();
            let id = NetworkIdentity::of(&alice_sim);
            let alice_welcome = server.connect("alice", alice_ticket, &id).unwrap();
            let bob_welcome = server.connect("bob", bob_ticket, &id).unwrap();
            let prev_pres_epoch = alice_welcome.presentation_epoch;
            let mut alice = PredictedClient::connect(&mut alice_sim, alice_welcome, 2).unwrap();
            let mut bob = PredictedClient::connect(&mut bob_sim, bob_welcome, 2).unwrap();

            // Pre-reload ticks in lockstep.
            for _ in 0..4 {
                let pa = alice
                    .predict(&mut alice_sim, BTreeMap::from([("move_x".into(), 1.0)]))
                    .unwrap();
                let pb = bob
                    .predict(&mut bob_sim, BTreeMap::from([("move_x".into(), -0.5)]))
                    .unwrap();
                assert_eq!(
                    server.submit(alice_ticket, pa).unwrap(),
                    InputAdmission::Queued
                );
                assert_eq!(
                    server.submit(bob_ticket, pb).unwrap(),
                    InputAdmission::Queued
                );
                server.tick().unwrap();
                let ua = server
                    .poll_update(
                        "alice",
                        alice_ticket,
                        alice.generation(),
                        Some(&alice.acknowledged_frame().unwrap()),
                    )
                    .unwrap();
                let ub = server
                    .poll_update(
                        "bob",
                        bob_ticket,
                        bob.generation(),
                        Some(&bob.acknowledged_frame().unwrap()),
                    )
                    .unwrap();
                assert!(
                    !alice
                        .receive_update(&mut alice_sim, ua)
                        .unwrap()
                        .reloaded_scene
                );
                assert!(!bob.receive_update(&mut bob_sim, ub).unwrap().reloaded_scene);
            }

            // Capture a stale pre-reload input packet before the host hot-reloads.
            let stale_pkt = alice
                .predict(&mut alice_sim, BTreeMap::from([("move_x".into(), 1.0)]))
                .unwrap();

            // Host hot-reloads to Scene V2 with extra entities & shifted starting pose.
            let scene_v2 = hot_reload_scene_v("Scene V2", 4, 3.5);
            let expected_rev_v2 = scene_v2.revision();
            assert_ne!(expected_rev_v2, rev_v1);
            let returned_rev = server.hot_reload_scene(scene_v2).unwrap();
            assert_eq!(returned_rev, expected_rev_v2);
            assert_eq!(server.identity().source, expected_rev_v2);

            // Stale pre-reload packet must be rejected by the host.
            assert!(server.submit(alice_ticket, stale_pkt).is_err());

            // Alice polls immediately at tick 0 -> receives full frame with reloaded_scene == true.
            let update_a = server
                .poll_update(
                    "alice",
                    alice_ticket,
                    alice.generation(),
                    Some(&alice.acknowledged_frame().unwrap()),
                )
                .unwrap();
            let FrameUpdate::Full { frame: ref fa } = update_a else {
                panic!("hot-reload must publish a full ServerFrame");
            };
            assert!(fa.ownership_epoch > 0);
            assert!(fa.presentation_epoch > prev_pres_epoch);
            let rep_a = alice.receive_update(&mut alice_sim, update_a).unwrap();
            assert!(rep_a.reloaded_scene);
            assert!(rep_a.corrected);
            assert!(!rep_a.ignored);
            assert_eq!(rep_a.pending, 0);
            assert_eq!(alice_sim.engine().scene_revision(), expected_rev_v2);
            assert_eq!(
                alice_sim.engine().state_hash().unwrap(),
                server.simulation().engine().state_hash().unwrap()
            );

            // Advance host 2 ticks BEFORE Bob polls (testing reload_source with tick > 0!).
            let pa_post = alice
                .predict(&mut alice_sim, BTreeMap::from([("move_x".into(), 0.75)]))
                .unwrap();
            assert_eq!(
                server.submit(alice_ticket, pa_post).unwrap(),
                InputAdmission::Queued
            );
            server.tick().unwrap();
            server.tick().unwrap();
            server.tick().unwrap();

            let update_b = server
                .poll_update(
                    "bob",
                    bob_ticket,
                    bob.generation(),
                    Some(&bob.acknowledged_frame().unwrap()),
                )
                .unwrap();
            let rep_b = bob.receive_update(&mut bob_sim, update_b).unwrap();
            assert!(rep_b.reloaded_scene);
            assert!(rep_b.corrected);
            assert_eq!(rep_b.pending, 0);
            assert_eq!(bob_sim.engine().scene_revision(), expected_rev_v2);
            assert_eq!(
                bob_sim.engine().state_hash().unwrap(),
                server.simulation().engine().state_hash().unwrap()
            );

            // Simulate post-reload inputs from both peers in bit-exact lockstep.
            for _ in 0..8 {
                let pa = alice
                    .predict(&mut alice_sim, BTreeMap::from([("move_x".into(), 1.0)]))
                    .unwrap();
                let pb = bob
                    .predict(&mut bob_sim, BTreeMap::from([("move_x".into(), -0.25)]))
                    .unwrap();
                assert_eq!(
                    server.submit(alice_ticket, pa).unwrap(),
                    InputAdmission::Queued
                );
                assert_eq!(
                    server.submit(bob_ticket, pb).unwrap(),
                    InputAdmission::Queued
                );
                server.tick().unwrap();
                let ua = server
                    .poll_update(
                        "alice",
                        alice_ticket,
                        alice.generation(),
                        Some(&alice.acknowledged_frame().unwrap()),
                    )
                    .unwrap();
                let ub = server
                    .poll_update(
                        "bob",
                        bob_ticket,
                        bob.generation(),
                        Some(&bob.acknowledged_frame().unwrap()),
                    )
                    .unwrap();
                assert!(
                    !alice
                        .receive_update(&mut alice_sim, ua)
                        .unwrap()
                        .reloaded_scene
                );
                assert!(!bob.receive_update(&mut bob_sim, ub).unwrap().reloaded_scene);
            }
            for _ in 0..4 {
                server.tick().unwrap();
                let fa = server
                    .poll("alice", alice_ticket, alice.generation())
                    .unwrap();
                let fb = server.poll("bob", bob_ticket, bob.generation()).unwrap();
                alice.receive(&mut alice_sim, fa).unwrap();
                bob.receive(&mut bob_sim, fb).unwrap();
            }

            let expected_hash = server.simulation().engine().state_hash().unwrap();
            assert_eq!(alice_sim.engine().state_hash().unwrap(), expected_hash);
            assert_eq!(bob_sim.engine().state_hash().unwrap(), expected_hash);
            assert_eq!(alice_sim.engine().scene_revision(), expected_rev_v2);
            assert_eq!(bob_sim.engine().scene_revision(), expected_rev_v2);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn failed_hot_reload_scene_rolls_back_cleanly_without_disturbing_peers() {
        std::thread::spawn(|| {
            crate::install_application(hot_reload_app_factory).unwrap();

            let alice_ticket = "alice-rollback-ticket-0123456789abcdef0123456789a";
            let bob_ticket = "bob-rollback-ticket-0123456789abcdef0123456789abc";
            let tickets = BTreeMap::from([
                ("alice".into(), alice_ticket.into()),
                ("bob".into(), bob_ticket.into()),
            ]);
            let scene_v1 = hot_reload_scene_v("Stable Scene", 1, 0.0);
            let rev_v1 = scene_v1.revision();

            let mut server = NetworkServer::new(
                Simulation::new(scene_v1.clone(), 77).unwrap(),
                "hot-reload-rollback".into(),
                tickets,
            )
            .unwrap();
            let mut alice_sim = Simulation::new(scene_v1, 77).unwrap();
            let id = NetworkIdentity::of(&alice_sim);
            let welcome = server.connect("alice", alice_ticket, &id).unwrap();
            let mut alice = PredictedClient::connect(&mut alice_sim, welcome, 1).unwrap();
            server.tick().unwrap();
            let hash_before = server.simulation().engine().state_hash().unwrap();

            // 1) Unknown NetworkOwner peer ("charlie") -> rejected cleanly.
            let mut unknown_owner_scene = hot_reload_scene_v("Unknown Owner", 1, 1.0);
            unknown_owner_scene.entities.insert(
                "c11e0000-0000-4000-8000-000000000099".into(),
                serde_json::from_value(json!({
                    "label": "Charlie",
                    "components": {
                        "engine.transform3d@1": Transform::default(),
                        NETWORK_OWNER: { "peer": "charlie" }
                    }
                }))
                .unwrap(),
            );
            assert!(server.hot_reload_scene(unknown_owner_scene).is_err());

            // 2) Unknown/bad component -> rejected cleanly.
            let mut bad_component_scene = hot_reload_scene_v("Bad Component", 1, 1.0);
            bad_component_scene
                .entities
                .get_mut(ALICE_ID)
                .unwrap()
                .components
                .insert("unknown.bogus@99".into(), json!({"x": 1}));
            assert!(server.hot_reload_scene(bad_component_scene).is_err());

            // Live host state and connected peer are completely undisturbed.
            assert_eq!(server.identity().source, rev_v1);
            assert_eq!(
                server.simulation().engine().state_hash().unwrap(),
                hash_before
            );
            let frame = server
                .poll("alice", alice_ticket, alice.generation())
                .unwrap();
            assert_eq!(frame.ownership_epoch, 0);
            let rep = alice.receive(&mut alice_sim, frame).unwrap();
            assert!(!rep.reloaded_scene);
            assert_eq!(alice_sim.engine().state_hash().unwrap(), hash_before);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn same_epoch_scene_revision_mismatch_is_strictly_rejected() {
        std::thread::spawn(|| {
            crate::install_application(hot_reload_app_factory).unwrap();

            let alice_ticket = "alice-epoch-guard-ticket-0123456789abcdef01234567";
            let bob_ticket = "bob-epoch-guard-ticket-0123456789abcdef0123456789";
            let tickets = BTreeMap::from([
                ("alice".into(), alice_ticket.into()),
                ("bob".into(), bob_ticket.into()),
            ]);
            let scene_v1 = hot_reload_scene_v("Epoch Guard V1", 1, 0.0);
            let scene_v2 = hot_reload_scene_v("Epoch Guard V2", 2, 1.0);
            let rev_v1 = scene_v1.revision();

            let mut server = NetworkServer::new(
                Simulation::new(scene_v1.clone(), 77).unwrap(),
                "epoch-guard".into(),
                tickets,
            )
            .unwrap();
            let mut alice_sim = Simulation::new(scene_v1, 77).unwrap();
            let id = NetworkIdentity::of(&alice_sim);
            let welcome = server.connect("alice", alice_ticket, &id).unwrap();
            let mut alice = PredictedClient::connect(&mut alice_sim, welcome, 1).unwrap();

            // Craft a spoofed frame with a different scene revision at the SAME ownership_epoch.
            let mut forged = server
                .poll("alice", alice_ticket, alice.generation())
                .unwrap();
            let v2_sim = Simulation::new(scene_v2, 77).unwrap();
            forged.identity.source = v2_sim.engine().scene_revision().to_owned();
            forged.checkpoint = v2_sim.try_checkpoint().unwrap();
            assert_eq!(forged.ownership_epoch, 0);

            let err = alice.receive(&mut alice_sim, forged).unwrap_err();
            assert!(
                err.contains("ownership epoch"),
                "expected ownership epoch error, got: {err}"
            );
            assert_eq!(alice_sim.engine().scene_revision(), rev_v1);
            assert_eq!(alice.authoritative_frame().identity.source, rev_v1);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn configurable_future_window_adaptive_lead_and_resend_buffer_work_up_to_32_ticks() {
        let alice_ticket = "alice-window32-ticket-0123456789abcdef0123456789";
        let bob_ticket = "bob-window32-ticket-0123456789abcdef0123456789ab";
        let tickets = BTreeMap::from([
            ("alice".into(), alice_ticket.into()),
            ("bob".into(), bob_ticket.into()),
        ]);
        let mut server = NetworkServer::new(prediction_sim(0), "win-32".into(), tickets)
            .unwrap()
            .with_max_future_ticks(MAX_CONFIGURABLE_FUTURE_TICKS)
            .unwrap();
        assert_eq!(server.max_future_ticks(), 32);
        assert!(server.set_max_future_ticks(0).is_err());
        assert!(
            server
                .set_max_future_ticks(MAX_CONFIGURABLE_FUTURE_TICKS + 1)
                .is_err()
        );

        let mut alice_sim = prediction_sim(0);
        let id = NetworkIdentity::of(&alice_sim);
        let welcome = server.connect("alice", alice_ticket, &id).unwrap();
        assert_eq!(welcome.max_future_ticks, 32);
        // Lead 31 is valid when max_future_ticks == 32, while 32 is rejected.
        assert!(PredictedClient::connect(&mut alice_sim, welcome.clone(), 32).is_err());
        let mut alice = PredictedClient::connect(&mut alice_sim, welcome, 31).unwrap();
        assert_eq!(alice.lead(), 31);
        assert_eq!(alice.max_future_ticks(), 32);

        // Adaptive lead tracks 150 ms RTT + 30 ms jitter cleanly with hysteresis.
        alice.set_adaptive_lead(true);
        assert!(alice.adaptive_lead());
        let lead_150 = alice.adapt_lead_for_rtt_ms(150.0, 30.0).unwrap();
        assert_eq!(lead_150, 13);
        // Small variation inside deadband does not oscillate.
        assert_eq!(alice.adapt_lead_for_rtt_ms(146.0, 29.0).unwrap(), 13);
        assert_eq!(alice.adapt_lead_for_rtt_ms(152.0, 30.0).unwrap(), 13);
        // Higher RTT raises lead quickly; lower RTT decays smoothly.
        let lead_high = alice.adapt_lead_for_rtt_ms(260.0, 40.0).unwrap();
        assert!(lead_high > 13 && lead_high <= 31);
        let mut decayed = lead_high;
        for _ in 0..25 {
            decayed = alice.adapt_lead_for_rtt_ms(20.0, 5.0).unwrap();
        }
        assert!(decayed < lead_150);
        assert!(alice.adapt_lead_for_rtt_ms(-1.0, 0.0).is_err());
        assert!(alice.adapt_lead_for_rtt_ms(f32::NAN, 0.0).is_err());

        // Recent input resend buffer recovers dropped packets cleanly.
        alice.set_lead(13).unwrap();
        let mut packets = Vec::new();
        for i in 0..5 {
            let p = alice
                .predict(
                    &mut alice_sim,
                    BTreeMap::from([("move_x".into(), (i as f32 + 1.0) * 0.1)]),
                )
                .unwrap();
            packets.push(p);
        }
        let resent = alice.recent_input_packets(3);
        assert_eq!(resent.len(), 3);
        assert_eq!(resent[0], packets[2]);
        assert_eq!(resent[1], packets[3]);
        assert_eq!(resent[2], packets[4]);
        // Simulate dropping packets[3]: submit packets[0..=2] and packets[4], then recover via resend.
        assert_eq!(
            server.submit(alice_ticket, packets[0].clone()).unwrap(),
            InputAdmission::Queued
        );
        assert_eq!(
            server.submit(alice_ticket, packets[1].clone()).unwrap(),
            InputAdmission::Queued
        );
        assert_eq!(
            server.submit(alice_ticket, packets[2].clone()).unwrap(),
            InputAdmission::Queued
        );
        assert_eq!(
            server.submit(alice_ticket, packets[4].clone()).unwrap(),
            InputAdmission::Queued
        );
        // Resending recent_input_packets(3) duplicates [2] and [4] and queues the dropped [3]!
        assert_eq!(
            server.submit(alice_ticket, resent[0].clone()).unwrap(),
            InputAdmission::Duplicate
        );
        assert_eq!(
            server.submit(alice_ticket, resent[1].clone()).unwrap(),
            InputAdmission::Queued
        );
        assert_eq!(
            server.submit(alice_ticket, resent[2].clone()).unwrap(),
            InputAdmission::Duplicate
        );
    }

    #[test]
    fn world_and_platform_correction_distances_and_held_remote_input_prediction() {
        const SHIP_ID: &str = "c11e0000-0000-4000-8000-0000000000aa";
        let scene: engine_model::Scene = serde_json::from_value(json!({
            "schema_version": 1,
            "id": "c11e0000-0000-4000-8000-0000000000ff",
            "label": "Shared Ship Correction Fixture",
            "entities": {
                SHIP_ID: {
                    "label": "Ship",
                    "components": {
                        "engine.transform3d@1": Transform::default(),
                        NETWORK_OWNER: { "peer": "bob" }
                    }
                },
                ALICE_ID: {
                    "label": "AliceRider",
                    "parent": SHIP_ID,
                    "components": {
                        "engine.transform3d@1": Transform {
                            translation: [1.0, 1.0, 0.0],
                            ..Default::default()
                        },
                        NETWORK_OWNER: { "peer": "alice" }
                    }
                }
            }
        }))
        .unwrap();
        let make_sim = || {
            let mut b = EngineBuilder::new();
            b.set_application_identity(&engine_core::canonical_hash(&"ship-corr-v1").unwrap())
                .unwrap();
            b.add_plugin(NetworkPlugin).unwrap();
            b.register_action("helm_x", "Ship thrust", -1.0, 1.0)
                .unwrap();
            b.register_action("walk_x", "Deck walk", -1.0, 1.0).unwrap();
            b.add_system(
                SystemDescriptor::new("fixture.ship_and_rider")
                    .reads(NETWORK_INPUTS)
                    .reads(NETWORK_OWNER)
                    .writes("engine.transform3d@1"),
                |w, c| {
                    let helm = owned_action(w, SHIP_ID, "helm_x");
                    w.get_mut::<Transform>(SHIP_ID).unwrap().translation[0] += helm * c.dt * 12.0;
                    let walk = owned_action(w, ALICE_ID, "walk_x");
                    w.get_mut::<Transform>(ALICE_ID).unwrap().translation[0] += walk * c.dt * 3.0;
                    Ok(())
                },
            )
            .unwrap();
            Simulation::from_builder(b, scene.clone(), 9).unwrap()
        };

        let run_mode = |predict_remote: bool| {
            let alice_ticket = "alice-ship-corr-ticket-0123456789abcdef012345678";
            let bob_ticket = "bob-ship-corr-ticket-0123456789abcdef0123456789a";
            let tickets = BTreeMap::from([
                ("alice".into(), alice_ticket.into()),
                ("bob".into(), bob_ticket.into()),
            ]);
            let mut server = NetworkServer::new(make_sim(), "ship-corr".into(), tickets)
                .unwrap()
                .with_max_future_ticks(20)
                .unwrap();
            let mut alice_sim = make_sim();
            let mut bob_sim = make_sim();
            let id = NetworkIdentity::of(&alice_sim);
            let aw = server.connect("alice", alice_ticket, &id).unwrap();
            let bw = server.connect("bob", bob_ticket, &id).unwrap();
            let mut alice = PredictedClient::connect(&mut alice_sim, aw, 10).unwrap();
            let mut bob = PredictedClient::connect(&mut bob_sim, bw, 10).unwrap();
            alice.set_predict_remote_inputs(predict_remote);

            let mut metrics = CorrectionMetrics::default();
            for step in 0..40 {
                let pa = alice
                    .predict(&mut alice_sim, BTreeMap::from([("walk_x".into(), 0.5)]))
                    .unwrap();
                let pb = bob
                    .predict(&mut bob_sim, BTreeMap::from([("helm_x".into(), 1.0)]))
                    .unwrap();
                server.submit(alice_ticket, pa).unwrap();
                server.submit(bob_ticket, pb).unwrap();
                server.tick().unwrap();
                let fa = server
                    .poll("alice", alice_ticket, alice.generation())
                    .unwrap();
                let fb = server.poll("bob", bob_ticket, bob.generation()).unwrap();
                let rep = alice.receive(&mut alice_sim, fa).unwrap();
                bob.receive(&mut bob_sim, fb).unwrap();
                // Measure steady-state after the initial ramp when Bob's held helm is active.
                if step >= 15 {
                    metrics.record(&rep);
                }
            }
            metrics
        };

        let idle_metrics = run_mode(false);
        let held_metrics = run_mode(true);

        // Without held remote input prediction, Alice snaps in world space every tick while
        // her platform-local distance stays ~0 because she is parented to the ship!
        assert!(
            idle_metrics.max_world_correction_m > 0.15,
            "expected large world correction without remote input prediction, got {idle_metrics:?}"
        );
        assert!(
            idle_metrics.max_platform_correction_m < 1e-4,
            "platform-local distance should stay ~0 for rider parented to ship, got {idle_metrics:?}"
        );

        // With held remote input prediction, steady-state corrections drop to zero!
        assert_eq!(held_metrics.corrected_samples, 0);
        assert_eq!(held_metrics.max_world_correction_m, 0.0);
        assert_eq!(held_metrics.corrections_over_25cm, 0);
    }
}
