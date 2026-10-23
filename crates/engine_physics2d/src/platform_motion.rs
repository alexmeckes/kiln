//! Bridge one bounded platform target to the existing carrier query machinery.
//! No persistent shadow motion: the ordinary command receipt owns the history.
use engine_core::{EngineWorld, kinematic_commands::KinematicOutcome, rotation_move::RotationMove};
use rapier2d::prelude::*;
pub(crate) fn eligible(world: &EngineWorld, id: &str) -> bool {
    world.get::<crate::RigidBody2d>(id).is_some_and(|b| {
        b.kind == crate::BodyKind2d::Kinematic && b.velocity == [0.; 2] && b.angular_velocity == 0.
    }) && world.get::<crate::CharacterPlatform2d>(id).is_some()
        && world.get::<crate::CharacterController2d>(id).is_none()
        && world.get::<crate::TopDownController2d>(id).is_none()
}
pub(crate) fn admit(
    world: &EngineWorld,
    id: &str,
    body: &RigidBody,
    request: &RotationMove,
    dt: f32,
) -> Result<(), KinematicOutcome> {
    let policy = world
        .get::<crate::CharacterPlatform2d>(id)
        .ok_or(KinematicOutcome::UnsupportedBody)?;
    // A centered solid box makes the retained single COM segment exactly the
    // center-translation/yaw path consumed by existing carrier sweeps.
    if body.mass_properties().local_mprops.local_com != Vector::ZERO
        || (!policy.rotating && request.angle != 0.)
    {
        return Err(KinematicOutcome::UnsupportedBody);
    }
    let state = world
        .resource::<crate::state::PhysicsState>()
        .ok_or(KinematicOutcome::UnsupportedBody)?;
    let t = &state.links[id].world_template;
    let speed = glam::Vec3::from_array(request.displacement) / dt;
    let turn = request.angle.abs() / dt;
    let radius = glam::Vec2::new(t.scale[0], t.scale[1]).length() * 0.5;
    if !speed.is_finite()
        || speed.abs().max_element() > 100.
        || !turn.is_finite()
        || turn > 6.
        || (policy.rotating && speed.length() + turn * radius > 100.)
    {
        return Err(KinematicOutcome::VelocityOutOfRange);
    }
    Ok(())
}
pub(crate) fn set_resolved_velocity(body: &mut RigidBody, next: Pose, dt: f32) {
    let velocity = RigidBodyPosition {
        position: *body.position(),
        next_position: next,
    }
    .interpolate_velocity(1. / dt, body.mass_properties().local_mprops.local_com);
    // Rapier intentionally ignores velocity setters on position-based bodies.
    // Seed query-only motion while velocity-based, then retain the target and
    // switch back before the solver consumes it. This happens on a staged clone.
    body.set_body_type(RigidBodyType::KinematicVelocityBased, true);
    body.set_linvel(velocity.linvel, true);
    body.set_angvel(velocity.angvel, true);
    body.set_body_type(RigidBodyType::KinematicPositionBased, true);
}
