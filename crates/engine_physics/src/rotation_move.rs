//! Plan against one reconciled snapshot before any command publishes movement.
use engine_core::{
    EngineWorld, Transform, kinematic_commands::KinematicPose, rotation_move::*, rotation_sweep::*,
};
use rapier3d::prelude::*;
pub(crate) fn canonical(p: &KinematicPose) -> KinematicPose {
    let p = backend(p);
    observed(&p)
}
pub(crate) fn backend(p: &KinematicPose) -> Pose {
    crate::pose(&Transform {
        translation: p.translation,
        rotation: p.rotation,
        ..Default::default()
    })
}
pub(crate) fn observed(p: &Pose) -> KinematicPose {
    KinematicPose {
        translation: p.translation.to_array(),
        rotation: p.rotation.to_array(),
    }
}
pub(crate) fn plan(
    world: &EngineWorld,
    path: RotatingBodyPath,
    request: &RotationMove,
    local_com: [f32; 3],
    steps: usize,
) -> Result<RotationMoveResult, String> {
    path.validate::<3>()?;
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
        if (source.platform && link.character)
            || id == &path.body.entity_id
            || crate::relative_motion::pair_filter(state, &path.body.entity_id, id).is_some()
        {
            continue;
        }
        let body = world
            .entity_lifetime(id)
            .ok_or("Missing blocker lifetime")?;
        blockers.push((body, observed(state.world.bodies[link.body].position())));
    }
    plan_rotation_move::<3>(
        path,
        request,
        local_com,
        steps,
        &blockers,
        canonical,
        |query| crate::test_rotation_sweep(world, query),
    )
}
