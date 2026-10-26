//! Query admitted geometry without reconciling authored edits or changing the world.
use engine_core::{
    EngineWorld, Transform,
    deferred_commands::EntityLifetime,
    kinematic_commands::KinematicPose,
    motion_test::{MotionTest, MotionTestResult},
};
use rapier2d::prelude::*;

/// Test a body's admitted collider from an explicit hypothetical world pose.
/// Reads the most recently reconciled solver state, including its masks and pair
/// exceptions. Any nonsensor convex/compound body may be queried, regardless of
/// movement authority. This does not authorize moving a fixed/dynamic/controller
/// body, account for velocity, or guarantee admission of a queued command.
/// Call after a physics boundary to observe authored edits from that boundary.
pub fn test_motion(
    world: &EngineWorld,
    target: &EntityLifetime,
    request: &MotionTest,
) -> Result<MotionTestResult, String> {
    request.validate::<2>()?;
    let state = admitted_state(world, target)?;
    let from = crate::geometry::pose(&Transform {
        translation: request.from.translation,
        rotation: request.from.rotation,
        ..Default::default()
    });
    let (resolved, hit) = crate::kinematic_sweep::resolve(
        state,
        &target.entity_id,
        from,
        Vector::new(request.displacement[0], request.displacement[1]),
        request.margin,
    )
    .map_err(|error| format!("Motion test failed: {error:?}"))?;
    let translation = [resolved.translation.x, resolved.translation.y, 0.];
    let travel = std::array::from_fn(|i| translation[i] - request.from.translation[i]);
    Ok(MotionTestResult {
        target: target.clone(),
        from: request.from.clone(),
        end: KinematicPose {
            translation,
            rotation: request.from.rotation,
        },
        travel,
        remainder: std::array::from_fn(|i| request.displacement[i] - travel[i]),
        hit,
    })
}

/// Validate both live and admitted source identities without reconciling.
pub(crate) fn admitted_state<'a>(
    world: &'a EngineWorld,
    target: &EntityLifetime,
) -> Result<&'a crate::state::PhysicsState, String> {
    if world.entity_lifetime(&target.entity_id).as_ref() != Some(target) {
        return Err("Physics query target incarnation expired".into());
    }
    let state = world
        .resource::<crate::state::PhysicsState>()
        .ok_or("Missing physics solver")?;
    let link = state
        .links
        .get(&target.entity_id)
        .ok_or("Physics query target has no admitted collider")?;
    if link.generation != target.generation {
        return Err("Physics query target has not been reconciled".into());
    }
    Ok(state)
}
