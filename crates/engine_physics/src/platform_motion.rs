//! Bridge one bounded platform target to the existing carrier query machinery.
//! No persistent shadow motion: the ordinary command receipt owns the history.
use engine_core::{EngineWorld, kinematic_commands::KinematicOutcome, rotation_move::RotationMove};
use rapier3d::prelude::*;
pub(crate) fn eligible(world: &EngineWorld, id: &str) -> bool {
    world
        .get::<crate::RigidBody>(id)
        .is_some_and(|b| b.kind == "kinematic" && b.velocity == [0.; 3])
        && world
            .get::<crate::CharacterPlatform>(id)
            .is_some_and(|p| p.yaw_speed == 0.)
        && world.get::<crate::CharacterController>(id).is_none()
}
pub(crate) fn tilting(world: &EngineWorld, id: &str) -> bool {
    world
        .get::<crate::CharacterPlatform>(id)
        .is_some_and(|p| p.tilting)
}
/// Farthest solid extent from the body origin, valid in every orientation.
/// Compound parts carry their own offsets, so transform scale cannot bound them.
pub(crate) fn reach(collider: &Collider) -> f32 {
    let local = collider.position_wrt_parent().copied().unwrap_or_default();
    let bounds = collider.shape().compute_aabb(&local);
    bounds.mins.abs().max(bounds.maxs.abs()).length()
}
/// Whole-body rejection for a move that pivots about its origin. Conservative over
/// the complete turn, so a skipped blocker can never have stopped the move.
pub(crate) fn may_touch(
    source: &Collider,
    path: &engine_core::rotation_sweep::RotatingBodyPath,
    blocker: &Collider,
    blocker_body: &RigidBody,
) -> bool {
    let from = Vector::from_array(path.from.translation);
    let to = from + Vector::from_array(path.displacement);
    // Cover the origin's arc about an offset center of mass and contact tolerance.
    let radius = reach(source);
    let margin = Vector::splat(radius + radius * path.angle.abs() + 0.01);
    // Cached collider poses can lag a body reconciled earlier on this tick.
    let local = blocker.position_wrt_parent().copied().unwrap_or_default();
    let bounds = blocker
        .shape()
        .compute_aabb(&(*blocker_body.position() * local));
    !(from.min(to) - margin).cmpgt(bounds.maxs).any()
        && !(from.max(to) + margin).cmplt(bounds.mins).any()
}
pub(crate) fn admit(
    world: &EngineWorld,
    id: &str,
    body: &RigidBody,
    colliders: &ColliderSet,
    request: &RotationMove,
    dt: f32,
) -> Result<(), KinematicOutcome> {
    let policy = world
        .get::<crate::CharacterPlatform>(id)
        .ok_or(KinematicOutcome::UnsupportedBody)?;
    // A centered solid box makes the retained single COM segment exactly the
    // center-translation/yaw path consumed by existing carrier sweeps. Tilting
    // platforms carry from complete endpoint poses, so any center is admitted.
    if (!policy.tilting
        && (body.mass_properties().local_mprops.local_com != Vector::ZERO
            || request.axis != [0., 1., 0.]))
        || (!policy.rotating && request.angle != 0.)
    {
        return Err(KinematicOutcome::UnsupportedBody);
    }
    let t = world
        .get::<engine_core::Transform>(id)
        .ok_or(KinematicOutcome::PoseOutOfRange)?;
    let t = crate::physical_world_transform(
        t,
        crate::physical_parent(world, id).map_err(|_| KinematicOutcome::PoseOutOfRange)?,
    )
    .map_err(|_| KinematicOutcome::PoseOutOfRange)?;
    let speed = glam::Vec3::from_array(request.displacement) / dt;
    let turn = request.angle.abs() / dt;
    let radius = if policy.tilting {
        body.colliders()
            .iter()
            .filter_map(|h| colliders.get(*h))
            .map(reach)
            .fold(0., f32::max)
    } else {
        glam::Vec2::new(t.scale[0], t.scale[2]).length() * 0.5
    };
    if !speed.is_finite()
        || speed.abs().max_element() > 10.
        || !turn.is_finite()
        || turn > 1.
        || (policy.rotating && speed.length() + turn * radius > 10.)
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

/// Earliest commanded carrier crossing, sampled from its already clipped solver
/// velocity. Legacy platforms keep their existing carry-only policy.
pub(crate) fn swept_push(
    state: &crate::PhysicsState,
    id: &str,
    position: &Pose,
    velocity: Vector,
    dt: f32,
    excluded: &std::collections::BTreeSet<(u32, u32)>,
    skin: f32,
) -> Result<Option<(String, Vector)>, String> {
    use rapier3d::parry::query::{NonlinearRigidMotion, cast_shapes_nonlinear};
    let source = &state.links[id];
    let collider = &state.world.colliders[source.collider];
    let character = NonlinearRigidMotion::new(*position, Vector::ZERO, velocity, Vector::ZERO);
    let mut nearest: Option<(f32, String, Vector)> = None;
    for (platform_id, link) in &state.links {
        let body = &state.world.bodies[link.body];
        let platform = &state.world.colliders[link.collider];
        if !link.platform
            || !link.enabled
            || body.body_type() != RigidBodyType::KinematicPositionBased
            || excluded.contains(&link.collider.into_raw_parts())
            || (body.linvel() == Vector::ZERO && body.angvel() == Vector::ZERO)
            || !platform
                .collision_groups()
                .test(collider.collision_groups())
        {
            continue;
        }
        let end = *body.next_position();
        let radius = if link.platform_policy.as_ref().is_some_and(|p| p.tilting) {
            reach(platform)
        } else {
            Vector::from_array(link.last_transform.scale).length() * 0.5
        };
        let min = body.translation().min(end.translation) - Vector::splat(radius);
        let max = body.translation().max(end.translation) + Vector::splat(radius);
        let start_bounds = collider.shape().compute_aabb(position);
        let end_bounds = collider
            .shape()
            .compute_aabb(&character.position_at_time(dt));
        if start_bounds.mins.min(end_bounds.mins).cmpgt(max).any()
            || start_bounds.maxs.max(end_bounds.maxs).cmplt(min).any()
        {
            continue;
        }
        let motion =
            // Solver velocity describes the center of mass, not the body origin.
            NonlinearRigidMotion::new(
                *body.position(),
                body.mass_properties().local_mprops.local_com,
                body.linvel(),
                body.angvel(),
            );
        let Some(hit) = cast_shapes_nonlinear(
            &motion,
            platform.shape(),
            &character,
            collider.shape(),
            0.,
            dt,
            false,
        )
        .map_err(|_| "Unsupported commanded platform crossing")?
        else {
            continue;
        };
        let hit_pose = motion.position_at_time(hit.time_of_impact);
        let point = position.translation + velocity * hit.time_of_impact;
        let carried = end * (hit_pose.inverse() * point);
        let normal = end.rotation * hit.normal1;
        let correction = (carried - (position.translation + velocity * dt)).dot(normal);
        if correction <= 0. {
            continue;
        }
        if nearest
            .as_ref()
            .is_none_or(|old| hit.time_of_impact < old.0)
        {
            nearest = Some((
                hit.time_of_impact,
                platform_id.clone(),
                normal * (correction + skin),
            ));
        }
    }
    Ok(nearest.map(|(_, id, requested)| (id, requested)))
}
