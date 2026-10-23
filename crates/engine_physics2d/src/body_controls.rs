//! Engine-owned body intent applied after reconciliation, before solver integration.
use engine_core::body_controls::{
    self, BodyCommand, BodyCommandId, BodyCommandOutcome, BodyControls, BodyMotion,
};
use engine_core::{EngineWorld, deferred_commands::EntityLifetime};
use rapier2d::prelude::*;
use std::collections::BTreeMap;

fn eligible(world: &EngineWorld, id: &str) -> bool {
    world.get::<crate::RigidBody2d>(id).is_some_and(|body| {
        body.kind == crate::BodyKind2d::Dynamic
            && world.get::<crate::CharacterController2d>(id).is_none()
            && world.get::<crate::TopDownController2d>(id).is_none()
            && world.get::<crate::CharacterPlatform2d>(id).is_none()
    })
}
/// Capture an explicit current target incarnation. The next dimensional solver
/// step applies this command; global pause and inactive targets defer it.
pub fn queue_body_command(
    world: &mut EngineWorld,
    target: &EntityLifetime,
    command: BodyCommand,
) -> Result<BodyCommandId, String> {
    if !eligible(world, &target.entity_id) {
        return Err("Body controls require an ordinary dynamic body; use motor/platform APIs for controlled bodies".into());
    }
    body_controls::enqueue_body_command::<2>(world, target, command)
}
/// Read current reconciled solver motion. Queued commands do not change this view.
pub fn body_motion(world: &EngineWorld, id: &str) -> Result<BodyMotion, String> {
    let state = world
        .resource::<crate::state::PhysicsState>()
        .ok_or("Missing physics solver")?;
    let link = state.links.get(id).ok_or("Unknown physical body")?;
    let body = &state.world.bodies[link.body];
    Ok(BodyMotion {
        target: EntityLifetime {
            entity_id: id.into(),
            generation: link.generation,
        },
        linear: [body.linvel().x, body.linvel().y, 0.],
        angular: [0., 0., body.angvel()],
        sleeping: body.is_sleeping(),
    })
}
fn bounded_motion(body: &RigidBody) -> bool {
    [body.linvel().x, body.linvel().y, body.angvel()]
        .into_iter()
        .all(|v| v.is_finite() && v.abs() <= 1000.)
}
pub(crate) fn apply(world: &mut EngineWorld, dt: f32) -> Result<Vec<RigidBodyHandle>, String> {
    let controls = world
        .resource::<BodyControls<2>>()
        .ok_or("Missing body controls")?;
    if dt <= 0.
        || (controls.forces.is_empty() && controls.records.iter().all(|r| r.outcome.is_some()))
    {
        return Ok(vec![]);
    }
    let state = world
        .resource::<crate::state::PhysicsState>()
        .ok_or("Missing physics solver")?;
    let mut staged: BTreeMap<String, RigidBody> = BTreeMap::new();
    let next = body_controls::prepare_body_controls::<2>(
        world,
        |id| eligible(world, id),
        |id, command| {
            let link = state
                .links
                .get(id)
                .ok_or(BodyCommandOutcome::UnsupportedBody)?;
            let mut body = staged
                .get(id)
                .unwrap_or(&state.world.bodies[link.body])
                .clone();
            // New/edited colliders may not have gone through the pipeline's mass pass.
            body.recompute_mass_properties_from_colliders(&state.world.colliders);
            match *command {
                BodyCommand::Impulse { impulse, point } => {
                    if let Some(point) = point {
                        body.apply_impulse_at_point(
                            Vector::new(impulse[0], impulse[1]),
                            Vector::new(point[0], point[1]),
                            true,
                        );
                    } else {
                        body.apply_impulse(Vector::new(impulse[0], impulse[1]), true);
                    }
                }
                BodyCommand::AngularImpulse { impulse } => {
                    body.apply_torque_impulse(impulse[2], true)
                }
                BodyCommand::SetVelocity { linear, angular } => {
                    let settings = link.motion_settings.clone().unwrap_or_default();
                    if (0..3).any(|i| {
                        (settings.lock_translation[i] && linear[i] != 0.)
                            || (settings.lock_rotation[i] && angular[i] != 0.)
                    }) {
                        return Err(BodyCommandOutcome::UnsupportedBody);
                    }
                    if link.config.lock_rotation && angular[2] != 0. {
                        return Err(BodyCommandOutcome::UnsupportedBody);
                    }
                    body.set_linvel(Vector::new(linear[0], linear[1]), true);
                    body.set_angvel(angular[2], true);
                }
                BodyCommand::SetForces { force, torque } => {
                    // Check the immediate free-motion change without installing force
                    // or mutating the saved backend until the whole plan is ready.
                    let mut probe = body.clone();
                    probe.apply_impulse(Vector::new(force[0], force[1]) * dt, true);
                    probe.apply_torque_impulse(torque[2] * dt, true);
                    if !bounded_motion(&probe) {
                        return Err(BodyCommandOutcome::VelocityOutOfRange);
                    }
                }
                BodyCommand::ClearForces => {}
                BodyCommand::Wake => body.wake_up(true),
            }
            if !bounded_motion(&body) {
                return Err(BodyCommandOutcome::VelocityOutOfRange);
            }
            staged.insert(id.into(), body);
            Ok(())
        },
    )?;
    let mut forced = vec![];
    for (id, force) in &next.forces {
        if !world.is_entity_active(id) {
            continue;
        }
        let link = &state.links[id];
        let body = staged
            .entry(id.clone())
            .or_insert_with(|| state.world.bodies[link.body].clone());
        body.recompute_mass_properties_from_colliders(&state.world.colliders);
        let mut probe = body.clone();
        let force_vector = Vector::new(force.force[0], force.force[1]);
        let torque_vector = force.torque[2];
        probe.apply_impulse(force_vector * dt, true);
        probe.apply_torque_impulse(torque_vector * dt, true);
        if !bounded_motion(&probe) {
            return Err(
                "Persistent body force exceeds velocity bounds; clear or reduce it before stepping"
                    .into(),
            );
        }
        body.add_force(force_vector, true);
        body.add_torque(torque_vector, true);
        forced.push(link.body);
    }
    // Candidate failures above cannot partly apply a command or consume its receipt.
    let state = world.resource_mut::<crate::state::PhysicsState>().unwrap();
    for (id, body) in staged {
        *state.world.bodies.get_mut(state.links[&id].body).unwrap() = body;
    }
    *world.resource_mut::<BodyControls<2>>().unwrap() = next;
    Ok(forced)
}
pub(crate) fn clear_transient(state: &mut crate::state::PhysicsState, handles: &[RigidBodyHandle]) {
    // The core binding owns persistence. Backend accumulators are per-step only,
    // so saves and zero-time reconciliation never apply a force twice.
    for handle in handles {
        let body = &mut state.world.bodies[*handle];
        body.reset_forces(false);
        body.reset_torques(false);
    }
}
