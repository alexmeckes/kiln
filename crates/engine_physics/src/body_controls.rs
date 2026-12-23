//! Engine-owned body intent applied after reconciliation, before solver integration.
use engine_core::body_controls::{
    self, BodyCommand, BodyCommandId, BodyCommandOutcome, BodyControls, BodyMotion,
};
use engine_core::body_influences::{self, BodyInfluence, BodyInfluenceId, BodyInfluences};
use engine_core::{EngineWorld, deferred_commands::EntityLifetime};
use rapier3d::prelude::*;
use std::collections::BTreeMap;

fn eligible(world: &EngineWorld, id: &str) -> bool {
    world.get::<crate::RigidBody>(id).is_some_and(|body| {
        body.kind == "dynamic"
            && world.get::<crate::CharacterController>(id).is_none()
            && world.get::<crate::CharacterPlatform>(id).is_none()
    })
}
/// Register one independently owned contribution; sources may be nonphysical.
pub fn add_body_influence(
    world: &mut EngineWorld,
    source: &EntityLifetime,
    target: &EntityLifetime,
    value: BodyInfluence,
) -> Result<BodyInfluenceId, String> {
    if !eligible(world, &target.entity_id) {
        return Err("Body influences require an ordinary dynamic body".into());
    }
    body_influences::insert_body_influence::<3>(world, source, target, value)
}
/// Per-step accumulator cleanup also restores authored gravity scale before saves.
pub(crate) struct TransientForce {
    handle: RigidBodyHandle,
    gravity_scale: f32,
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
    body_controls::enqueue_body_command::<3>(world, target, command)
}
/// Read current reconciled solver motion. Queued commands do not change this view.
pub fn body_motion(world: &EngineWorld, id: &str) -> Result<BodyMotion, String> {
    let state = world
        .resource::<crate::PhysicsState>()
        .ok_or("Missing physics solver")?;
    let link = state.links.get(id).ok_or("Unknown physical body")?;
    let body = &state.world.bodies[link.body];
    Ok(BodyMotion {
        target: EntityLifetime {
            entity_id: id.into(),
            generation: link.generation,
        },
        linear: body.linvel().to_array(),
        angular: body.angvel().to_array(),
        sleeping: body.is_sleeping(),
    })
}
fn bounded_motion(body: &RigidBody) -> bool {
    body.linvel()
        .to_array()
        .into_iter()
        .chain(body.angvel().to_array())
        .all(|v| v.is_finite() && v.abs() <= 1000.)
}
pub(crate) fn apply(world: &mut EngineWorld, dt: f32) -> Result<Vec<TransientForce>, String> {
    let controls = world
        .resource::<BodyControls<3>>()
        .ok_or("Missing body controls")?;
    let influences = world
        .resource::<BodyInfluences<3>>()
        .ok_or("Missing body influences")?;
    if dt <= 0.
        || (controls.forces.is_empty()
            && controls.records.iter().all(|r| r.outcome.is_some())
            && influences.is_idle())
    {
        return Ok(vec![]);
    }
    let state = world
        .resource::<crate::PhysicsState>()
        .ok_or("Missing physics solver")?;
    let mut staged: BTreeMap<String, RigidBody> = BTreeMap::new();
    let next = body_controls::prepare_body_controls::<3>(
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
                            Vector::from_array(impulse),
                            Vector::from_array(point),
                            true,
                        );
                    } else {
                        body.apply_impulse(Vector::from_array(impulse), true);
                    }
                }
                BodyCommand::AngularImpulse { impulse } => {
                    body.apply_torque_impulse(Vector::from_array(impulse), true)
                }
                BodyCommand::SetVelocity { linear, angular } => {
                    let settings = link.motion_settings.as_deref().cloned().unwrap_or_default();
                    if (0..3).any(|i| {
                        (settings.lock_translation[i] && linear[i] != 0.)
                            || (settings.lock_rotation[i] && angular[i] != 0.)
                    }) {
                        return Err(BodyCommandOutcome::UnsupportedBody);
                    }
                    body.set_linvel(Vector::from_array(linear), true);
                    body.set_angvel(Vector::from_array(angular), true);
                }
                BodyCommand::SetForces { force, torque } => {
                    // Check the immediate free-motion change without installing force
                    // or mutating the saved backend until the whole plan is ready.
                    let mut probe = body.clone();
                    probe.apply_impulse(Vector::from_array(force) * dt, true);
                    probe.apply_torque_impulse(Vector::from_array(torque) * dt, true);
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
    let world_gravity = world
        .resource::<crate::PhysicsSettings>()
        .ok_or("Missing physics settings")?
        .gravity;
    let resolved = body_influences::prepare_body_influences::<3>(
        world,
        &next,
        |id| eligible(world, id),
        |id| (world_gravity, state.links[id].config.gravity_scale),
    )?;
    let mut forced = vec![];
    for (id, sample) in resolved.samples() {
        let link = &state.links[id];
        let body = staged
            .entry(id.clone())
            .or_insert_with(|| state.world.bodies[link.body].clone());
        body.recompute_mass_properties_from_colliders(&state.world.colliders);
        let original_scale = body.gravity_scale();
        let mut force_vector = Vector::from_array(sample.force);
        let torque_vector = Vector::from_array(sample.torque);
        // Default gravity remains on Rapier's normal path. An override disables
        // only this body's global gravity and adds its mass-scaled acceleration.
        if sample.gravity_source.is_some() {
            force_vector += Vector::from_array(sample.gravity) * body.mass();
            body.set_gravity_scale(0., false);
        }
        let mut probe = body.clone();
        probe.apply_impulse(force_vector * dt, true);
        probe.apply_torque_impulse(torque_vector * dt, true);
        if !bounded_motion(&probe) {
            return Err("Combined body influences exceed velocity bounds; cancel or reduce contributions before stepping".into());
        }
        // Constant owned intent must not keep a resting body awake. Changes,
        // including removal of the final override, wake once. Legacy SetForces
        // retains its existing always-wake behavior.
        let changed = body_influences::body_influence_sample::<3>(world, id) != Some(sample);
        let wake = changed || next.forces.contains_key(id);
        if wake {
            body.wake_up(true);
        }
        body.add_force(force_vector, wake);
        body.add_torque(torque_vector, wake);
        forced.push(TransientForce {
            handle: link.body,
            gravity_scale: original_scale,
        });
    }
    // Candidate failures above cannot partly apply a command or consume its receipt.
    let state = world.resource_mut::<crate::PhysicsState>().unwrap();
    for (id, body) in staged {
        let handle = state.links[&id].body;
        *state.world.bodies.get_mut(handle).unwrap() = body;
        state.mark_body_dirty(handle);
    }
    *world.resource_mut::<BodyControls<3>>().unwrap() = next;
    *world.resource_mut::<BodyInfluences<3>>().unwrap() = resolved;
    Ok(forced)
}
pub(crate) fn clear_transient(state: &mut crate::PhysicsState, handles: &[TransientForce]) {
    // The core binding owns persistence. Backend accumulators are per-step only,
    // so saves and zero-time reconciliation never apply a force twice.
    for handle in handles {
        let body = &mut state.world.bodies[handle.handle];
        body.reset_forces(false);
        body.reset_torques(false);
        body.set_gravity_scale(handle.gravity_scale, false);
    }
}
