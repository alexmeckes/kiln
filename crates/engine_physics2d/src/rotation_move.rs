//! Plan against one reconciled snapshot before any command publishes movement.
use engine_core::{
    EngineWorld, Transform,
    kinematic_commands::{KinematicPose, PlatformObstacles},
    rotation_move::*,
    rotation_sweep::*,
};
use rapier2d::prelude::*;
pub(crate) fn canonical(p: &KinematicPose) -> KinematicPose {
    let p = backend(p);
    observed(&p)
}
pub(crate) fn backend(p: &KinematicPose) -> Pose {
    crate::geometry::pose(&Transform {
        translation: p.translation,
        rotation: p.rotation,
        ..Default::default()
    })
}
pub(crate) fn observed(p: &Pose) -> KinematicPose {
    KinematicPose {
        translation: [p.translation.x, p.translation.y, 0.],
        rotation: glam::Quat::from_rotation_z(p.rotation.angle()).to_array(),
    }
}
pub(crate) fn plan(
    world: &EngineWorld,
    path: RotatingBodyPath,
    request: &RotationMove,
    local_com: [f32; 3],
    steps: usize,
    obstacles: PlatformObstacles,
) -> Result<RotationMoveResult, String> {
    path.validate::<2>()?;
    let state = crate::motion_test::admitted_state(world, &path.body)?;
    let source = &state.links[&path.body.entity_id];
    let collider = &state.world.colliders[source.collider];
    if collider.is_sensor() {
        return Err("Rotation movement requires a solid collider".into());
    }
    crate::kinematic_sweep::source_parts(collider, Pose::IDENTITY)
        .map_err(|e| format!("Rotation source: {e:?}"))?;
    let mut blockers = Vec::new();
    for (id, link) in &state.links {
        if (source.platform.is_some() && link.character.is_some())
            || id == &path.body.entity_id
            || !obstacles.admits(
                state.world.colliders[link.collider]
                    .collision_groups()
                    .memberships
                    .bits(),
            )
            || crate::relative_motion::pair_filter(state, &path.body.entity_id, id).is_some()
        {
            continue;
        }
        let body = world
            .entity_lifetime(id)
            .ok_or("Missing blocker lifetime")?;
        blockers.push((body, observed(state.world.bodies[link.body].position())));
    }
    plan_rotation_move::<2>(
        path,
        request,
        local_com,
        steps,
        &blockers,
        canonical,
        |query| crate::test_rotation_sweep(world, query),
    )
}
