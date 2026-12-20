//! Batch planning is read-only. Publish staged bodies only after every member
//! and every segment passes admission; save restoration never runs this planner.
use engine_core::{
    EngineWorld,
    kinematic_batches::*,
    kinematic_commands::KinematicOutcome,
    rotation_move::{RotationMoveSegment, rotation_move_steps, solver_segment},
    rotation_sweep::*,
};
use rapier3d::prelude::*;
use std::collections::BTreeMap;

pub fn queue_kinematic_batch(
    w: &mut EngineWorld,
    request: KinematicBatch,
) -> Result<KinematicBatchId, String> {
    if request
        .members
        .iter()
        .any(|m| !crate::kinematic_commands::eligible(w, &m.target.entity_id))
    {
        return Err(
            "Batch requires ordinary kinematic bodies; controller/platform authority is exclusive"
                .into(),
        );
    }
    enqueue::<3>(w, request)
}
pub(crate) fn steps(w: &EngineWorld) -> usize {
    w.resource::<KinematicBatches<3>>()
        .into_iter()
        .flat_map(|q| &q.records)
        .filter(|r| r.outcome.is_none())
        .flat_map(|r| &r.request.members)
        .map(|m| rotation_move_steps(m.angle))
        .max()
        .unwrap_or(1)
}
pub(crate) struct BatchStep {
    pub controls: KinematicBatches<3>,
    pub steps: usize,
    staged: BTreeMap<String, RigidBody>,
    applied: BTreeMap<String, (usize, usize, RigidBodyType)>,
}
impl BatchStep {
    pub fn active(&self) -> bool {
        !self.applied.is_empty()
    }
    pub fn publish(&mut self, state: &mut crate::PhysicsState) {
        for (id, body) in std::mem::take(&mut self.staged) {
            *state.world.bodies.get_mut(state.links[&id].body).unwrap() = body;
        }
    }
    pub fn target_slice(&self, state: &mut crate::PhysicsState, index: usize) {
        for (id, (record, member, _)) in &self.applied {
            let m = &self.controls.records[*record]
                .result
                .as_ref()
                .unwrap()
                .members[*member];
            let s = &m.segments[index.min(m.segments.len() - 1)];
            state.world.bodies[state.links[id].body]
                .set_next_kinematic_position(crate::rotation_move::backend(&s.end()));
        }
    }
    pub fn finish(&mut self, state: &mut crate::PhysicsState) {
        for (id, (record, member, original_type)) in &self.applied {
            let body = &mut state.world.bodies[state.links[id].body];
            let r = &mut self.controls.records[*record];
            let m = &mut r.result.as_mut().unwrap().members[*member];
            m.end = crate::rotation_move::observed(body.position());
            m.linear = body.linvel().to_array();
            m.angular = body.angvel().to_array();
            r.outcome = Some(KinematicOutcome::Applied);
            body.set_body_type(*original_type, true);
            body.set_linvel(Vector::ZERO, true);
            body.set_angvel(Vector::ZERO, true);
        }
    }
}
pub(crate) fn prepare(w: &EngineWorld, dt: f32, steps: usize) -> Result<BatchStep, String> {
    let controls = w
        .resource::<KinematicBatches<3>>()
        .ok_or("Missing kinematic batches")?;
    validate(controls)?;
    validate_ownership::<3>(w)?;
    let mut plan = BatchStep {
        controls: controls.clone(),
        steps,
        staged: BTreeMap::new(),
        applied: BTreeMap::new(),
    };
    let state = w
        .resource::<crate::PhysicsState>()
        .ok_or("Missing physics solver")?;
    for (index, r) in plan.controls.records.iter_mut().enumerate() {
        if r.outcome.is_some() {
            continue;
        }
        if r.request
            .members
            .iter()
            .any(|m| w.entity_lifetime(&m.target.entity_id).as_ref() != Some(&m.target))
        {
            r.outcome = Some(KinematicOutcome::TargetExpired);
            continue;
        }
        if r.request.members.iter().any(|m| {
            !crate::kinematic_commands::eligible(w, &m.target.entity_id)
                || !state.links.contains_key(&m.target.entity_id)
        }) {
            r.outcome = Some(KinematicOutcome::UnsupportedBody);
            continue;
        }
        if r.request
            .members
            .iter()
            .any(|m| !w.is_entity_active(&m.target.entity_id))
        {
            continue;
        }
        let result = match solve(w, &r.request, steps) {
            Ok(r) => r,
            Err(_) => {
                r.outcome = Some(KinematicOutcome::QueryFailed);
                continue;
            }
        };
        let stage = match stage(state, &result, dt) {
            Ok(stage) => stage,
            Err(outcome) => {
                r.outcome = Some(outcome);
                continue;
            }
        };
        for (member, (id, body, original_type)) in stage.into_iter().enumerate() {
            plan.applied
                .insert(id.clone(), (index, member, original_type));
            plan.staged.insert(id, body);
        }
        r.result = Some(result);
    }
    Ok(plan)
}
fn stage(
    state: &crate::PhysicsState,
    result: &KinematicBatchResult,
    dt: f32,
) -> Result<Vec<(String, RigidBody, RigidBodyType)>, KinematicOutcome> {
    let mut staged = Vec::new();
    for m in &result.members {
        let id = &m.path.body.entity_id;
        let link = &state.links[id];
        let mut body = state.world.bodies[link.body].clone();
        let original_type = body.body_type();
        body.recompute_mass_properties_from_colliders(&state.world.colliders);
        let mut probe = body.clone();
        for segment in &m.segments {
            let end = crate::rotation_move::backend(&segment.end());
            let mut transform = link.last_transform.clone();
            transform.translation = end.translation.to_array();
            transform.rotation = end.rotation.to_array();
            let local =
                crate::physical_local_transform(&transform, link.parent_matrix.as_deref().copied());
            if !local
                .translation
                .iter()
                .all(|v| v.is_finite() && v.abs() <= 100000.)
            {
                return Err(KinematicOutcome::PoseOutOfRange);
            }
            let v = RigidBodyPosition {
                position: *probe.position(),
                next_position: end,
            }
            .interpolate_velocity(
                result.steps as f32 / dt,
                probe.mass_properties().local_mprops.local_com,
            );
            if (engine_core::body_controls::BodyCommand::SetVelocity {
                linear: v.linvel.to_array(),
                angular: v.angvel.to_array(),
            })
            .validate::<3>()
            .is_err()
            {
                return Err(KinematicOutcome::VelocityOutOfRange);
            }
            probe.set_position(end, true);
        }
        body.set_body_type(RigidBodyType::KinematicPositionBased, true);
        body.set_linvel(Vector::ZERO, true);
        body.set_angvel(Vector::ZERO, true);
        body.set_next_kinematic_position(crate::rotation_move::backend(&m.end));
        staged.push((id.clone(), body, original_type));
    }
    Ok(staged)
}
fn solve(
    w: &EngineWorld,
    request: &KinematicBatch,
    steps: usize,
) -> Result<KinematicBatchResult, String> {
    let state = w
        .resource::<crate::PhysicsState>()
        .ok_or("Missing physics solver")?;
    let mut result = KinematicBatchResult {
        steps,
        members: vec![],
        hit: None,
        pair_tests: 0,
        samples: 0,
    };
    for m in &request.members {
        crate::motion_test::admitted_state(w, &m.target)?;
        let link = &state.links[&m.target.entity_id];
        let collider = &state.world.colliders[link.collider];
        if collider.is_sensor() {
            return Err("Batch members require solid colliders".into());
        }
        crate::kinematic_sweep::source_parts(collider, Pose::IDENTITY)
            .map_err(|e| format!("Batch source: {e:?}"))?;
        let mut body = state.world.bodies[link.body].clone();
        body.recompute_mass_properties_from_colliders(&state.world.colliders);
        let com = body.mass_properties().local_mprops.local_com;
        let from = crate::rotation_move::observed(body.position());
        let path = m.path(from.clone());
        path.validate::<3>()?;
        result.members.push(KinematicBatchMotion {
            path,
            local_com: com.to_array(),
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
            .map(|m| {
                solver_segment(
                    &m.path,
                    m.local_com,
                    crate::rotation_move::canonical(&m.end),
                    index,
                    steps,
                )
            })
            .collect();
        for p in &paths {
            p.validate::<3>()?;
        }
        let mut winner: Option<RotationSweepResult> = None;
        // UUID order is stable; internal pairs are evaluated once. Every unfiltered
        // pair must finish, even when a preceding pair already hit at time zero.
        for (i, a) in paths.iter().enumerate() {
            for (id, link) in &state.links {
                if id == &a.body.entity_id
                    || crate::relative_motion::pair_filter(state, &a.body.entity_id, id).is_some()
                {
                    continue;
                }
                let b = if let Some(j) = paths.iter().position(|p| &p.body.entity_id == id) {
                    if j <= i {
                        continue;
                    }
                    paths[j].clone()
                } else {
                    RotatingBodyPath {
                        body: w.entity_lifetime(id).ok_or("Missing obstacle lifetime")?,
                        from: crate::rotation_move::observed(
                            state.world.bodies[link.body].position(),
                        ),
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
                let observation = crate::test_rotation_sweep(
                    w,
                    &RotationSweep {
                        initial_contact: InitialContact::AllowSeparation,
                        a: a.clone(),
                        b,
                        max_pair_tests: remaining_pairs,
                        max_samples: remaining_samples,
                    },
                )?;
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
    result.validate::<3>(request)?;
    Ok(result)
}
