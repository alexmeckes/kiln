//! Explicit, all-or-none kinematic groups. Historical plans are save data; no
//! restore path samples current geometry or executes pending movement.
use crate::{
    EngineBuilder, EngineWorld, MAX_TICK,
    deferred_commands::EntityLifetime,
    kinematic_commands::{KinematicCommands, KinematicOutcome, KinematicPose},
    rotation_move::{
        RotationMove, RotationMoveSegment, rotation_move_steps, same_pose, solver_segment,
    },
    rotation_sweep::{RotatingBodyPath, RotationSweepResult},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const MAX_KINEMATIC_BATCHES: usize = 16;
pub const MAX_BATCH_MEMBERS: usize = 16;
pub const MAX_RETAINED_BATCH_MEMBERS: usize = 128;
pub const fn kinematic_batches_name<const D: u8>() -> &'static str {
    if D == 2 {
        "engine.physics2d.kinematic_batches@1"
    } else {
        "engine.physics.kinematic_batches@1"
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KinematicBatchMember {
    pub target: EntityLifetime,
    pub displacement: [f32; 3],
    pub pivot: [f32; 3],
    pub axis: [f32; 3],
    pub angle: f32,
}
impl KinematicBatchMember {
    pub fn path(&self, from: KinematicPose) -> RotatingBodyPath {
        RotatingBodyPath {
            body: self.target.clone(),
            from,
            displacement: self.displacement,
            pivot: self.pivot,
            axis: self.axis,
            angle: self.angle,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KinematicBatch {
    /// Canonicalized into UUID order at submission. Duplicate targets reject.
    pub members: Vec<KinematicBatchMember>,
    /// Shared across every segment, member pair and external obstacle.
    pub max_pair_tests: u32,
    pub max_samples: u32,
}
impl KinematicBatch {
    pub fn validate<const D: u8>(&self) -> Result<(), String> {
        if !(2..=MAX_BATCH_MEMBERS).contains(&self.members.len()) {
            return Err("Kinematic batch requires 2..16 distinct members".into());
        }
        let mut previous: Option<&str> = None;
        for m in &self.members {
            if previous.is_some_and(|p| p >= m.target.entity_id.as_str()) {
                return Err("Batch members must have distinct targets in UUID order".into());
            }
            previous = Some(&m.target.entity_id);
            RotationMove {
                displacement: m.displacement,
                pivot: m.pivot,
                axis: m.axis,
                angle: m.angle,
                max_pair_tests: self.max_pair_tests,
                max_samples: self.max_samples,
            }
            .validate::<D>()?;
        }
        Ok(())
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KinematicBatchId(u64);
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KinematicBatchMotion {
    pub path: RotatingBodyPath,
    pub local_com: [f32; 3],
    pub segments: Vec<RotationMoveSegment>,
    pub end: KinematicPose,
    /// Actual solver velocity on the final slice; zero when already holding.
    pub linear: [f32; 3],
    pub angular: [f32; 3],
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KinematicBatchResult {
    pub steps: usize,
    pub members: Vec<KinematicBatchMotion>,
    pub hit: Option<RotationSweepResult>,
    pub pair_tests: u32,
    pub samples: u32,
}
impl KinematicBatchResult {
    pub fn completed_fraction(&self) -> f32 {
        let segments = &self.members[0].segments;
        (segments.len() as f32 - 1. + segments.last().unwrap().fraction) / self.steps as f32
    }
    pub fn validate<const D: u8>(&self, request: &KinematicBatch) -> Result<(), String> {
        request.validate::<D>()?;
        if !(1..=32).contains(&self.steps)
            || self.members.len() != request.members.len()
            || self.pair_tests > request.max_pair_tests
            || self.samples > request.max_samples
            || (self.pair_tests == 0 && self.samples != 0)
        {
            return Err("Invalid batch schedule, member count or work budget".into());
        }
        let first = &self.members[0].segments;
        if first.is_empty() || first.len() > self.steps {
            return Err("Invalid batch segments".into());
        }
        let fraction = first.last().unwrap().fraction;
        for (m, intent) in self.members.iter().zip(&request.members) {
            m.path.validate::<D>()?;
            m.end.validate::<D>()?;
            crate::body_controls::BodyCommand::SetVelocity {
                linear: m.linear,
                angular: m.angular,
            }
            .validate::<D>()?;
            let com = glam::Vec3::from_array(m.local_com);
            if m.path != intent.path(m.path.from.clone())
                || self.steps < rotation_move_steps(intent.angle)
                || !com.is_finite()
                || com.length() > 1000.
                || (D == 2 && com.z != 0.)
                || m.segments.len() != first.len()
            {
                return Err("Batch member path disagrees with request or schedule".into());
            }
            let mut from = m.path.from.clone();
            for (index, segment) in m.segments.iter().enumerate() {
                segment.path.validate::<D>()?;
                if !same_pose(&from, &segment.path.from)
                    || segment.path
                        != solver_segment(
                            &m.path,
                            m.local_com,
                            segment.path.from.clone(),
                            index,
                            self.steps,
                        )
                    || !segment.fraction.is_finite()
                    || !(0. ..=1.).contains(&segment.fraction)
                    || segment.fraction
                        != if index + 1 == first.len() {
                            fraction
                        } else {
                            1.
                        }
                {
                    return Err(
                        "Batch segment continuity or shared stop fraction is invalid".into(),
                    );
                }
                from = segment.end();
                from.validate::<D>()?;
            }
            if !same_pose(&from, &m.end) {
                return Err("Batch solved endpoint disagrees with plan".into());
            }
        }
        if let Some(hit) = &self.hit {
            hit.validate::<D>()?;
            let member_path = |path: &RotatingBodyPath| {
                self.members
                    .iter()
                    .find(|m| m.path.body.entity_id == path.body.entity_id)
                    .map(|m| &m.segments.last().unwrap().path)
            };
            if hit.request.initial_contact != crate::rotation_sweep::InitialContact::AllowSeparation
                || hit.hit.as_ref().is_none_or(|h| h.fraction != fraction)
                || member_path(&hit.request.a) != Some(&hit.request.a)
                || hit.pair_tests > self.pair_tests
                || hit.samples > self.samples
                || hit.request.max_pair_tests > request.max_pair_tests
                || hit.request.max_samples > request.max_samples
            {
                return Err("Invalid batch winning pair".into());
            }
            match member_path(&hit.request.b) {
                Some(path) if path == &hit.request.b => {}
                None if hit.request.b.displacement == [0.; 3]
                    && hit.request.b.pivot == [0.; 3]
                    && hit.request.b.angle == 0. => {}
                _ => return Err("Batch winning blocker path is inconsistent".into()),
            }
        } else if first.len() != self.steps || fraction != 1. {
            return Err("Batch stopped without an impact observation".into());
        }
        Ok(())
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KinematicBatchRecord {
    pub id: KinematicBatchId,
    pub request: KinematicBatch,
    pub outcome: Option<KinematicOutcome>,
    pub result: Option<KinematicBatchResult>,
}
#[doc(hidden)]
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KinematicBatches<const D: u8> {
    pub serial: u64,
    pub records: Vec<KinematicBatchRecord>,
}
pub fn validate<const D: u8>(queue: &KinematicBatches<D>) -> Result<(), String> {
    if ![2, 3].contains(&D)
        || queue.serial > MAX_TICK
        || queue.records.len() > MAX_KINEMATIC_BATCHES
        || queue
            .records
            .iter()
            .map(|r| r.request.members.len())
            .sum::<usize>()
            > MAX_RETAINED_BATCH_MEMBERS
    {
        return Err("Kinematic batch capacity exceeded".into());
    }
    let mut last = 0;
    let mut pending = BTreeSet::new();
    for r in &queue.records {
        r.request.validate::<D>()?;
        if r.id.0 <= last
            || r.id.0 > queue.serial
            || (r.outcome == Some(KinematicOutcome::Applied)) != r.result.is_some()
            || matches!(
                r.outcome,
                Some(KinematicOutcome::Superseded | KinematicOutcome::RecoveryUnresolved)
            )
        {
            return Err("Invalid batch ticket or receipt".into());
        }
        last = r.id.0;
        if r.outcome.is_none()
            && r.request
                .members
                .iter()
                .any(|m| !pending.insert(&m.target.entity_id))
        {
            return Err("Pending batches cannot share members".into());
        }
        if let Some(result) = &r.result {
            result.validate::<D>(&r.request)?;
        }
    }
    Ok(())
}
#[doc(hidden)]
pub fn reserved<const D: u8>(w: &EngineWorld, id: &str) -> bool {
    w.resource::<KinematicBatches<D>>().is_some_and(|q| {
        q.records.iter().any(|r| {
            r.outcome.is_none() && r.request.members.iter().any(|m| m.target.entity_id == id)
        })
    })
}
#[doc(hidden)]
pub fn validate_ownership<const D: u8>(w: &EngineWorld) -> Result<(), String> {
    if let Some(q) = w.resource::<KinematicCommands<D>>()
        && q.records
            .iter()
            .any(|r| r.outcome.is_none() && reserved::<D>(w, &r.target.entity_id))
    {
        return Err("Pending batch conflicts with individual kinematic command".into());
    }
    Ok(())
}
#[doc(hidden)]
pub fn register<const D: u8>(b: &mut EngineBuilder) -> Result<(), String> {
    b.register_resource(
        kinematic_batches_name::<D>(),
        KinematicBatches::<D>::default(),
        validate::<D>,
    )?;
    b.registry
        .resources
        .get_mut(kinematic_batches_name::<D>())
        .unwrap()
        .descriptor["kinematic_batch_contract"] = serde_json::json!({
        "version":2,"dimension":D,"function":"queue_kinematic_batch","max_batches":16,"max_members":16,
        "max_retained_members":128,"max_solver_steps":32,"max_pair_tests":65536,"max_samples":65536,
        "policy":"stop_all_at_earliest_pair_impact","initial_contact":"certified_separation_or_stop","members":"incarnation_pinned_ordinary_kinematics",
        "external_obstacles":"stationary_reconciled_snapshot","conflicts":"reject_pending_overlap",
        "cancellation":"whole_pending_batch","restore":"validate_history_without_resampling"});
    b.add_epoch_gated_restore_validator(
        |w| {
            w.topology_epoch().wrapping_mul(0x9e37_79b9_7f4a_7c15)
                ^ w.resource_mutation_version::<KinematicBatches<D>>()
                    .rotate_left(13)
                ^ w.resource_mutation_version::<KinematicCommands<D>>()
                    .rotate_left(29)
                ^ w.resource_mutation_version::<crate::entity_lifecycle::EntityLifecycle>()
                    .rotate_left(45)
        },
        |w| {
            let q = w
                .resource::<KinematicBatches<D>>()
                .ok_or("Missing kinematic batches")?;
            validate(q)?;
            validate_ownership::<D>(w)?;
            for r in &q.records {
                for m in &r.request.members {
                    w.validate_entity_lifetime_history(&m.target)?;
                }
                if let Some(hit) = r.result.as_ref().and_then(|r| r.hit.as_ref()) {
                    hit.validate_history::<D>(w)?;
                }
            }
            Ok(())
        },
    );
    Ok(())
}
#[doc(hidden)]
pub fn enqueue<const D: u8>(
    w: &mut EngineWorld,
    mut request: KinematicBatch,
) -> Result<KinematicBatchId, String> {
    request
        .members
        .sort_by(|a, b| a.target.entity_id.cmp(&b.target.entity_id));
    request.validate::<D>()?;
    for m in &request.members {
        if w.entity_lifetime(&m.target.entity_id).as_ref() != Some(&m.target) {
            return Err("Batch member incarnation expired".into());
        }
        if reserved::<D>(w, &m.target.entity_id)
            || w.resource::<KinematicCommands<D>>().is_some_and(|q| {
                q.records
                    .iter()
                    .any(|r| r.outcome.is_none() && r.target.entity_id == m.target.entity_id)
            })
        {
            return Err("Batch member already has pending kinematic work".into());
        }
    }
    let mut next = w
        .resource::<KinematicBatches<D>>()
        .ok_or("Missing dimensional physics plugin")?
        .clone();
    let serial = next
        .serial
        .checked_add(1)
        .filter(|v| *v <= MAX_TICK)
        .ok_or("Batch ticket IDs exhausted")?;
    let id = KinematicBatchId(serial);
    next.serial = serial;
    next.records.push(KinematicBatchRecord {
        id,
        request,
        outcome: None,
        result: None,
    });
    validate(&next)?;
    *w.resource_mut::<KinematicBatches<D>>().unwrap() = next;
    Ok(id)
}
pub fn kinematic_batch_record<const D: u8>(
    w: &EngineWorld,
    id: KinematicBatchId,
) -> Option<&KinematicBatchRecord> {
    w.resource::<KinematicBatches<D>>()?
        .records
        .iter()
        .find(|r| r.id == id)
}
pub fn cancel_kinematic_batch<const D: u8>(
    w: &mut EngineWorld,
    id: KinematicBatchId,
) -> Result<bool, String> {
    let r = w
        .resource_mut::<KinematicBatches<D>>()
        .and_then(|q| q.records.iter_mut().find(|r| r.id == id))
        .ok_or("Unknown batch ticket")?;
    if r.outcome.is_some() {
        return Ok(false);
    }
    r.outcome = Some(KinematicOutcome::Cancelled);
    Ok(true)
}
pub fn acknowledge_kinematic_batch<const D: u8>(
    w: &mut EngineWorld,
    id: KinematicBatchId,
) -> Result<(), String> {
    let q = w
        .resource_mut::<KinematicBatches<D>>()
        .ok_or("Missing dimensional physics plugin")?;
    let i = q
        .records
        .iter()
        .position(|r| r.id == id)
        .ok_or("Unknown batch ticket")?;
    if q.records[i].outcome.is_none() {
        return Err("Cannot acknowledge pending batch".into());
    }
    q.records.remove(i);
    Ok(())
}

/// Maximum rotation-move subdivision steps required across pending batches.
#[doc(hidden)]
pub fn pending_steps<const D: u8>(w: &EngineWorld) -> usize {
    w.resource::<KinematicBatches<D>>()
        .into_iter()
        .flat_map(|q| &q.records)
        .filter(|r| r.outcome.is_none())
        .flat_map(|r| &r.request.members)
        .map(|m| rotation_move_steps(m.angle))
        .max()
        .unwrap_or(1)
}

/// Shared multi-step kinematic batch solver loop for 2D and 3D adapters.
#[doc(hidden)]
pub fn solve_batch<const D: u8>(
    w: &EngineWorld,
    request: &KinematicBatch,
    steps: usize,
    mut init_member: impl FnMut(&KinematicBatchMember) -> Result<(KinematicPose, [f32; 3]), String>,
    canonical: impl Fn(&KinematicPose) -> KinematicPose,
    mut obstacle_poses: impl FnMut(&str) -> Vec<(String, KinematicPose)>,
    mut sweep: impl FnMut(&crate::rotation_sweep::RotationSweep) -> Result<RotationSweepResult, String>,
) -> Result<KinematicBatchResult, String> {
    let mut result = KinematicBatchResult {
        steps,
        members: vec![],
        hit: None,
        pair_tests: 0,
        samples: 0,
    };
    for m in &request.members {
        let (from, local_com) = init_member(m)?;
        let path = m.path(from.clone());
        path.validate::<D>()?;
        result.members.push(KinematicBatchMotion {
            path,
            local_com,
            segments: vec![],
            end: from,
            linear: [0.; 3],
            angular: [0.; 3],
        });
    }
    for index in 0..steps {
        let paths: Vec<_> = result
            .members
            .iter()
            .map(|m| solver_segment(&m.path, m.local_com, canonical(&m.end), index, steps))
            .collect();
        for p in &paths {
            p.validate::<D>()?;
        }
        let mut winner: Option<RotationSweepResult> = None;
        // UUID order is stable; internal pairs are evaluated once. Every unfiltered
        // pair must finish, even when a preceding pair already hit at time zero.
        for (i, a) in paths.iter().enumerate() {
            for (id, obstacle_pose) in obstacle_poses(&a.body.entity_id) {
                let b = if let Some(j) = paths.iter().position(|p| p.body.entity_id == id) {
                    if j <= i {
                        continue;
                    }
                    paths[j].clone()
                } else {
                    RotatingBodyPath {
                        body: w.entity_lifetime(&id).ok_or("Missing obstacle lifetime")?,
                        from: obstacle_pose,
                        displacement: [0.; 3],
                        pivot: [0.; 3],
                        axis: a.axis,
                        angle: 0.,
                    }
                };
                let remaining_pairs = request.max_pair_tests - result.pair_tests;
                let remaining_samples = request.max_samples - result.samples;
                if remaining_pairs == 0 || remaining_samples == 0 {
                    return Err("Batch global work budget exhausted".into());
                }
                let observation = sweep(&crate::rotation_sweep::RotationSweep {
                    initial_contact: crate::rotation_sweep::InitialContact::AllowSeparation,
                    a: a.clone(),
                    b,
                    max_pair_tests: remaining_pairs,
                    max_samples: remaining_samples,
                })?;
                result.pair_tests += observation.pair_tests;
                result.samples += observation.samples;
                if let Some(hit) = &observation.hit
                    && winner
                        .as_ref()
                        .is_none_or(|old| hit.fraction < old.hit.as_ref().unwrap().fraction)
                {
                    winner = Some(observation);
                }
            }
        }
        let fraction = winner
            .as_ref()
            .map_or(1., |w| w.hit.as_ref().unwrap().fraction);
        for (m, path) in result.members.iter_mut().zip(paths) {
            let segment = RotationMoveSegment { path, fraction };
            m.end = segment.end();
            m.segments.push(segment);
        }
        if winner.is_some() {
            result.hit = winner;
            break;
        }
    }
    result.validate::<D>(request)?;
    Ok(result)
}
