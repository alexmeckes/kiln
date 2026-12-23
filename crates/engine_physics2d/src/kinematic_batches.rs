//! Batch planning is read-only. Publish staged bodies only after every member
//! and every segment passes admission; save restoration never runs this planner.
use engine_core::{EngineWorld, kinematic_batches::*, kinematic_commands::KinematicOutcome};
use rapier2d::prelude::*;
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
    enqueue::<2>(w, request)
}
pub(crate) fn steps(w: &EngineWorld) -> usize {
    pending_steps::<2>(w)
}
pub(crate) struct BatchStep {
    pub controls: KinematicBatches<2>,
    pub steps: usize,
    staged: BTreeMap<String, RigidBody>,
    applied: BTreeMap<String, (usize, usize, RigidBodyType)>,
}
impl BatchStep {
    pub fn active(&self) -> bool {
        !self.applied.is_empty()
    }
    pub fn publish(&mut self, state: &mut crate::state::PhysicsState) {
        for (id, body) in std::mem::take(&mut self.staged) {
            let handle = state.links[&id].body;
            *state.world.bodies.get_mut(handle).unwrap() = body;
            state.mark_body_dirty(handle);
        }
    }
    pub fn target_slice(&self, state: &mut crate::state::PhysicsState, index: usize) {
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
    pub fn finish(&mut self, state: &mut crate::state::PhysicsState) {
        for (id, (record, member, original_type)) in &self.applied {
            let handle = state.links[id].body;
            let body = &mut state.world.bodies[handle];
            let r = &mut self.controls.records[*record];
            let m = &mut r.result.as_mut().unwrap().members[*member];
            m.end = crate::rotation_move::observed(body.position());
            m.linear = [body.linvel().x, body.linvel().y, 0.];
            m.angular = [0., 0., body.angvel()];
            r.outcome = Some(KinematicOutcome::Applied);
            body.set_body_type(*original_type, true);
            body.set_linvel(Vector::ZERO, true);
            body.set_angvel(0., true);
            state.mark_body_dirty(handle);
        }
    }
}
pub(crate) fn prepare(w: &EngineWorld, dt: f32, steps: usize) -> Result<BatchStep, String> {
    let controls = w
        .resource::<KinematicBatches<2>>()
        .ok_or("Missing kinematic batches")?;
    validate(controls)?;
    validate_ownership::<2>(w)?;
    let mut plan = BatchStep {
        controls: controls.clone(),
        steps,
        staged: BTreeMap::new(),
        applied: BTreeMap::new(),
    };
    let state = w
        .resource::<crate::state::PhysicsState>()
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
    state: &crate::state::PhysicsState,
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
            let local =
                crate::geometry::local_from_pose(&end, &link.world_template, link.parent_matrix);
            if crate::geometry::validate_transform(&local).is_err() {
                return Err(KinematicOutcome::PoseOutOfRange);
            }
            if link.config.lock_rotation && end.rotation != probe.position().rotation {
                return Err(KinematicOutcome::UnsupportedBody);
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
                linear: [v.linvel.x, v.linvel.y, 0.],
                angular: [0., 0., v.angvel],
            })
            .validate::<2>()
            .is_err()
            {
                return Err(KinematicOutcome::VelocityOutOfRange);
            }
            probe.set_position(end, true);
        }
        body.set_body_type(RigidBodyType::KinematicPositionBased, true);
        body.set_linvel(Vector::ZERO, true);
        body.set_angvel(0., true);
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
        .resource::<crate::state::PhysicsState>()
        .ok_or("Missing physics solver")?;
    solve_batch::<2>(
        w,
        request,
        steps,
        |m| {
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
            Ok((
                crate::rotation_move::observed(body.position()),
                [com.x, com.y, 0.],
            ))
        },
        crate::rotation_move::canonical,
        |owner| {
            state
                .links
                .iter()
                .filter(|(id, _)| {
                    id.as_str() != owner
                        && crate::relative_motion::pair_filter(state, owner, id).is_none()
                })
                .map(|(id, link)| {
                    (
                        id.clone(),
                        crate::rotation_move::observed(state.world.bodies[link.body].position()),
                    )
                })
                .collect()
        },
        |query| crate::test_rotation_sweep(w, query),
    )
}
