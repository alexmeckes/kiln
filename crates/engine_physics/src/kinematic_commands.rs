//! Ordinary kinematic commands use position targets only during their accepted
//! step. Restore the legacy dimensional body type and hold with zero velocity.
use engine_core::kinematic_commands::*;
use engine_core::{EngineWorld, Transform, deferred_commands::EntityLifetime};
use rapier3d::prelude::*;
use std::collections::BTreeMap;
fn eligible(world: &EngineWorld, id: &str) -> bool {
    world
        .get::<crate::RigidBody>(id)
        .is_some_and(|b| b.kind == "kinematic")
        && world.get::<crate::CharacterController>(id).is_none()
        && world.get::<crate::CharacterPlatform>(id).is_none()
}
pub fn queue_kinematic_command(
    world: &mut EngineWorld,
    target: &EntityLifetime,
    command: KinematicCommand,
) -> Result<KinematicCommandId, String> {
    if !eligible(world, &target.entity_id) {
        return Err("Kinematic commands require an ordinary kinematic body; controller/platform authority is exclusive".into());
    }
    enqueue::<3>(world, target, command)
}
struct StepBody {
    record: usize,
    original_type: RigidBodyType,
    sweep: Option<KinematicSweep>,
}
pub(crate) struct StepCommands {
    pub controls: KinematicCommands<3>,
    bodies: BTreeMap<String, StepBody>,
}
pub(crate) fn apply(world: &mut EngineWorld, dt: f32) -> Result<Option<StepCommands>, String> {
    let controls = world
        .resource::<KinematicCommands<3>>()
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
        .resource::<crate::PhysicsState>()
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
        let mut next = match &r.command {
            KinematicCommand::MoveTo { pose } | KinematicCommand::Teleport { pose } => {
                crate::pose(&Transform {
                    translation: pose.translation,
                    rotation: pose.rotation,
                    ..Default::default()
                })
            }
            KinematicCommand::MoveAndCollide { displacement, .. } => {
                let mut next = *body.position();
                next.translation += Vector::from_array(*displacement);
                next
            }
        };
        if !next.translation.is_finite() || next.translation.abs().max_element() > 100000. {
            r.outcome = Some(KinematicOutcome::PoseOutOfRange);
            continue;
        }
        let mut target_transform = link.last_transform.clone();
        target_transform.translation = next.translation.to_array();
        target_transform.rotation = next.rotation.to_array();
        let local = crate::physical_local_transform(&target_transform, link.parent_matrix);
        if !local
            .translation
            .iter()
            .all(|v| v.is_finite() && v.abs() <= 100000.)
        {
            r.outcome = Some(KinematicOutcome::PoseOutOfRange);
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
                linear: v.linvel.to_array(),
                angular: v.angvel.to_array(),
            })
            .validate::<3>()
            .is_err()
            {
                r.outcome = Some(KinematicOutcome::VelocityOutOfRange);
                continue;
            }
        }
        let mut sweep = None;
        if let KinematicCommand::MoveAndCollide {
            displacement,
            margin,
        } = &r.command
        {
            let delta = Vector::from_array(*displacement);
            let hit = match crate::kinematic_sweep::sweep(state, id, delta) {
                Ok(hit) => hit,
                Err(outcome) => {
                    r.outcome = Some(outcome);
                    continue;
                }
            };
            let fraction = hit.as_ref().map_or(1., |h| {
                if delta.length() == 0. {
                    0.
                } else {
                    (h.fraction - margin / delta.length()).max(0.)
                }
            });
            next.translation = body.position().translation + delta * fraction;
            sweep = Some(KinematicSweep {
                start: body.translation().to_array(),
                travel: [0.; 3],
                remainder: *displacement,
                hit,
            });
        }
        body.set_body_type(RigidBodyType::KinematicPositionBased, true);
        body.set_linvel(Vector::ZERO, true);
        body.set_angvel(Vector::ZERO, true);
        if teleport {
            body.set_position(next, true);
        }
        body.set_next_kinematic_position(next);
        let id = id.clone();
        staged.insert(id.clone(), body);
        if let Some(previous) = plan.bodies.insert(
            id,
            StepBody {
                record: i,
                original_type,
                sweep,
            },
        ) {
            plan.controls.records[previous.record].outcome = Some(KinematicOutcome::Superseded);
        }
    }
    let state = world.resource_mut::<crate::PhysicsState>().unwrap();
    for (id, body) in staged {
        *state.world.bodies.get_mut(state.links[&id].body).unwrap() = body;
    }
    Ok(Some(plan))
}
/// Capture solved motion before clearing the one-step velocity. This runs inside
/// the solver boundary, before component publication or any checkpoint can occur.
pub(crate) fn finish(state: &mut crate::PhysicsState, plan: &mut Option<StepCommands>) {
    let Some(plan) = plan else { return };
    for (id, applied) in &mut plan.bodies {
        let body = &mut state.world.bodies[state.links[id].body];
        let end = KinematicPose {
            translation: body.translation().to_array(),
            rotation: body.rotation().to_array(),
        };
        let linear = body.linvel().to_array();
        let angular = body.angvel().to_array();
        let r = &mut plan.controls.records[applied.record];
        r.outcome = Some(KinematicOutcome::Applied);
        let mut sweep = applied.sweep.take();
        if let Some(s) = &mut sweep {
            let KinematicCommand::MoveAndCollide { displacement, .. } = &r.command else {
                unreachable!()
            };
            for (i, requested) in displacement.iter().enumerate() {
                s.travel[i] = end.translation[i] - s.start[i];
                s.remainder[i] = requested - s.travel[i];
            }
        }
        r.motion = Some(KinematicMotion {
            end,
            linear,
            angular,
            sweep,
        });
        body.set_body_type(applied.original_type, true);
        body.set_linvel(Vector::ZERO, true);
        body.set_angvel(Vector::ZERO, true);
    }
}
