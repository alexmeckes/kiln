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
struct StepBody {
    record: usize,
    original_type: RigidBodyType,
    sweep: Option<KinematicSweep>,
    slide: Option<engine_core::slide_test::SlideTestResult>,
}
pub(crate) struct StepCommands {
    pub controls: KinematicCommands<2>,
    bodies: BTreeMap<String, StepBody>,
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
        let mut next = match &r.command {
            KinematicCommand::MoveTo { pose } | KinematicCommand::Teleport { pose } => {
                crate::geometry::pose(&Transform {
                    translation: pose.translation,
                    rotation: pose.rotation,
                    ..Default::default()
                })
            }
            KinematicCommand::MoveAndCollide { displacement, .. }
            | KinematicCommand::MoveAndSlide { displacement, .. } => {
                let mut next = *body.position();
                next.translation += Vector::new(displacement[0], displacement[1]);
                next
            }
        };
        if !next.translation.is_finite() || next.translation.abs().max_element() > 100000. {
            r.outcome = Some(KinematicOutcome::PoseOutOfRange);
            continue;
        }
        let teleport = matches!(r.command, KinematicCommand::Teleport { .. });
        let check_endpoint = |body: &mut rapier2d::prelude::RigidBody,
                              next: Pose|
         -> Result<(), KinematicOutcome> {
            let local =
                crate::geometry::local_from_pose(&next, &link.world_template, link.parent_matrix);
            if crate::geometry::validate_transform(&local).is_err() {
                return Err(KinematicOutcome::PoseOutOfRange);
            }
            if link.config.lock_rotation && next.rotation != body.position().rotation {
                return Err(KinematicOutcome::UnsupportedBody);
            }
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
                    return Err(KinematicOutcome::VelocityOutOfRange);
                }
            }
            Ok(())
        };
        if let Err(outcome) = check_endpoint(&mut body, next) {
            r.outcome = Some(outcome);
            continue;
        }
        let mut sweep = None;
        if let KinematicCommand::MoveAndCollide {
            displacement,
            margin,
        } = &r.command
        {
            let delta = Vector::new(displacement[0], displacement[1]);
            let (resolved, hit) = match crate::kinematic_sweep::resolve(
                state,
                id,
                *body.position(),
                delta,
                *margin,
            ) {
                Ok(result) => result,
                Err(outcome) => {
                    r.outcome = Some(outcome);
                    continue;
                }
            };
            next = resolved;
            sweep = Some(KinematicSweep {
                start: [body.translation().x, body.translation().y, 0.],
                travel: [0.; 3],
                remainder: *displacement,
                hit,
            });
        }
        let mut slide = None;
        if let KinematicCommand::MoveAndSlide {
            displacement,
            margin,
            max_slides,
        } = &r.command
        {
            if let Err(outcome) = crate::kinematic_sweep::source_parts(
                &state.world.colliders[link.collider],
                *body.position(),
            ) {
                r.outcome = Some(outcome);
                continue;
            }
            let request = engine_core::slide_test::SlideTest {
                from: KinematicPose {
                    translation: [body.translation().x, body.translation().y, 0.],
                    rotation: glam::Quat::from_rotation_z(body.rotation().angle()).to_array(),
                },
                displacement: *displacement,
                margin: *margin,
                max_slides: *max_slides,
            };
            let result = match crate::test_slide(world, &r.target, &request) {
                Ok(result) => result,
                Err(_) => {
                    r.outcome = Some(KinematicOutcome::QueryFailed);
                    continue;
                }
            };
            // Preserve the backend orientation exactly; a quaternion/angle roundtrip
            // could otherwise introduce angular motion in a translation-only command.
            next = *body.position();
            next.translation = Vector::new(result.end.translation[0], result.end.translation[1]);
            slide = Some(result);
        }
        if slide.is_some() {
            // Sliding can redirect travel into another axis; recheck local-frame
            // and velocity limits on the resolved endpoint before publication.
            if let Err(outcome) = check_endpoint(&mut body, next) {
                r.outcome = Some(outcome);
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
        if let Some(previous) = plan.bodies.insert(
            id,
            StepBody {
                record: i,
                original_type,
                sweep,
                slide,
            },
        ) {
            plan.controls.records[previous.record].outcome = Some(KinematicOutcome::Superseded);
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
    for (id, applied) in &mut plan.bodies {
        let body = &mut state.world.bodies[state.links[id].body];
        let q = glam::Quat::from_rotation_z(body.rotation().angle());
        let end = KinematicPose {
            translation: [body.translation().x, body.translation().y, 0.],
            rotation: q.to_array(),
        };
        let linear = [body.linvel().x, body.linvel().y, 0.];
        let angular = [0., 0., body.angvel()];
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
            slide: applied.slide.take(),
        });
        body.set_body_type(applied.original_type, true);
        body.set_linvel(Vector::ZERO, true);
        body.set_angvel(0., true);
    }
}
