//! Ordinary kinematic commands use position targets only during their accepted
//! step. Restore the legacy dimensional body type and hold with zero velocity.
use engine_core::kinematic_commands::*;
use engine_core::{EngineWorld, Transform, deferred_commands::EntityLifetime};
use rapier2d::prelude::*;
use std::collections::BTreeMap;
fn eligible(world: &EngineWorld, id: &str) -> bool {
    world
        .get::<crate::RigidBody2d>(id)
        .is_some_and(|b| b.kind == crate::BodyKind2d::Kinematic)
        && world.get::<crate::CharacterController2d>(id).is_none()
        && world.get::<crate::TopDownController2d>(id).is_none()
        && world.get::<crate::CharacterPlatform2d>(id).is_none()
}
pub fn queue_kinematic_command(
    world: &mut EngineWorld,
    target: &EntityLifetime,
    command: KinematicCommand,
) -> Result<KinematicCommandId, String> {
    if !eligible(world, &target.entity_id) {
        return Err("Kinematic commands require an ordinary kinematic body; controller/platform authority is exclusive".into());
    }
    enqueue::<2>(world, target, command)
}
pub(crate) struct StepCommands {
    pub controls: KinematicCommands<2>,
    bodies: BTreeMap<String, (usize, RigidBodyType)>,
}
pub(crate) fn apply(world: &mut EngineWorld, dt: f32) -> Result<Option<StepCommands>, String> {
    let controls = world
        .resource::<KinematicCommands<2>>()
        .ok_or("Missing kinematic commands")?;
    validate(controls)?;
    if dt <= 0. || controls.records.iter().all(|r| r.outcome.is_some()) {
        return Ok(None);
    }
    let mut plan = StepCommands {
        controls: controls.clone(),
        bodies: BTreeMap::new(),
    };
    let state = world
        .resource::<crate::state::PhysicsState>()
        .ok_or("Missing physics solver")?;
    let mut staged = BTreeMap::new();
    for i in 0..plan.controls.records.len() {
        let r = &mut plan.controls.records[i];
        if r.outcome.is_some() {
            continue;
        }
        let id = &r.target.entity_id;
        if world.entity_lifetime(id).as_ref() != Some(&r.target) {
            r.outcome = Some(KinematicOutcome::TargetExpired);
            continue;
        }
        if !eligible(world, id) || !state.links.contains_key(id) {
            r.outcome = Some(KinematicOutcome::UnsupportedBody);
            continue;
        }
        if !world.is_entity_active(id) {
            continue;
        }
        let link = &state.links[id];
        let mut body = state.world.bodies[link.body].clone();
        let original_type = body.body_type();
        let target = r.command.pose();
        let transform = Transform {
            translation: target.translation,
            rotation: target.rotation,
            ..Default::default()
        };
        let next = crate::geometry::pose(&transform);
        let local =
            crate::geometry::local_from_pose(&next, &link.world_template, link.parent_matrix);
        if crate::geometry::validate_transform(&local).is_err() {
            r.outcome = Some(KinematicOutcome::PoseOutOfRange);
            continue;
        }
        if link.config.lock_rotation && next.rotation != body.position().rotation {
            r.outcome = Some(KinematicOutcome::UnsupportedBody);
            continue;
        }
        let teleport = matches!(r.command, KinematicCommand::Teleport { .. });
        if !teleport {
            body.recompute_mass_properties_from_colliders(&state.world.colliders);
            let v = RigidBodyPosition {
                position: *body.position(),
                next_position: next,
            }
            .interpolate_velocity(1. / dt, body.mass_properties().local_mprops.local_com);
            if (engine_core::body_controls::BodyCommand::SetVelocity {
                linear: [v.linvel.x, v.linvel.y, 0.],
                angular: [0., 0., v.angvel],
            })
            .validate::<2>()
            .is_err()
            {
                r.outcome = Some(KinematicOutcome::VelocityOutOfRange);
                continue;
            }
        }
        body.set_body_type(RigidBodyType::KinematicPositionBased, true);
        body.set_linvel(Vector::ZERO, true);
        body.set_angvel(0., true);
        if teleport {
            body.set_position(next, true);
        }
        body.set_next_kinematic_position(next);
        let id = id.clone();
        staged.insert(id.clone(), body);
        if let Some((previous, _)) = plan.bodies.insert(id, (i, original_type)) {
            plan.controls.records[previous].outcome = Some(KinematicOutcome::Superseded);
        }
    }
    let state = world.resource_mut::<crate::state::PhysicsState>().unwrap();
    for (id, body) in staged {
        *state.world.bodies.get_mut(state.links[&id].body).unwrap() = body;
    }
    Ok(Some(plan))
}
/// Capture solved motion before clearing the one-step velocity. This runs inside
/// the solver boundary, before component publication or any checkpoint can occur.
pub(crate) fn finish(state: &mut crate::state::PhysicsState, plan: &mut Option<StepCommands>) {
    let Some(plan) = plan else { return };
    for (id, (index, original_type)) in &plan.bodies {
        let body = &mut state.world.bodies[state.links[id].body];
        let q = glam::Quat::from_rotation_z(body.rotation().angle());
        let end = KinematicPose {
            translation: [body.translation().x, body.translation().y, 0.],
            rotation: q.to_array(),
        };
        let linear = [body.linvel().x, body.linvel().y, 0.];
        let angular = [0., 0., body.angvel()];
        let r = &mut plan.controls.records[*index];
        r.outcome = Some(KinematicOutcome::Applied);
        r.motion = Some(KinematicMotion {
            end,
            linear,
            angular,
        });
        body.set_body_type(*original_type, true);
        body.set_linvel(Vector::ZERO, true);
        body.set_angvel(0., true);
    }
}
