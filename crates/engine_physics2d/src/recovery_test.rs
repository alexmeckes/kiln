//! Bounded hypothetical separation. Sampling and suggestions never publish writes.
use engine_core::{EngineWorld, Transform, deferred_commands::EntityLifetime, recovery_test::*};
use rapier2d::{
    parry::{bounding_volume::BoundingVolume, query::contact},
    prelude::*,
};

/// Suggest translation out of overlap using admitted geometry and filters.
/// The final pose is always resampled. Unresolved results are not safe placements;
/// even satisfied results are observations, not reservations or swept paths.
pub fn test_recovery(
    world: &EngineWorld,
    target: &EntityLifetime,
    request: &RecoveryTest,
) -> Result<RecoveryTestResult, String> {
    request.validate::<2>()?;
    let state = crate::motion_test::admitted_state(world, target)?;
    solve_recovery::<2>(target, request, |translation, pair_tests| {
        let pose = crate::geometry::pose(&Transform {
            translation,
            rotation: request.from.rotation,
            ..Default::default()
        });
        sample(
            state,
            &target.entity_id,
            pose,
            request.clearance,
            pair_tests,
        )
    })
}
fn sample(
    state: &crate::state::PhysicsState,
    owner: &str,
    pose: Pose,
    clearance: f32,
    pair_tests: &mut u32,
) -> Result<Vec<RecoveryContact>, String> {
    let source = &state.world.colliders[state.links[owner].collider];
    let parts = crate::kinematic_sweep::source_parts(source, pose)
        .map_err(|e| format!("Recovery source failed: {e:?}"))?;
    let parts: Vec<_> = parts
        .into_iter()
        .map(|(pose, shape)| {
            let bounds = shape.compute_aabb(&pose).loosened(clearance);
            (pose, shape, bounds)
        })
        .collect();
    let query_bounds = parts
        .iter()
        .map(|(_, _, bounds)| *bounds)
        .reduce(|a, b| a.merged(&b))
        .ok_or("Recovery source has no shape parts")?;
    let excluded = crate::collision_exceptions::excluded_colliders(state, owner);
    let mut contacts = Vec::new();
    for (id, link) in &state.links {
        if id == owner || !link.enabled || excluded.contains(&link.collider.into_raw_parts()) {
            continue;
        }
        let other = &state.world.colliders[link.collider];
        if other.is_sensor() || !source.collision_groups().test(other.collision_groups()) {
            continue;
        }
        let other_pose = *state.world.bodies[link.body].position()
            * *other
                .position_wrt_parent()
                .ok_or("Missing collider frame")?;
        if !query_bounds.intersects(&other.shape().compute_aabb(&other_pose)) {
            continue;
        }
        let other_parts: Vec<_> = crate::kinematic_sweep::shape_parts(other.shape(), other_pose)
            .into_iter()
            .map(|(pose, shape)| (pose, shape, shape.compute_aabb(&pose)))
            .collect();
        for (source_part, (pose, shape, bounds)) in parts.iter().enumerate() {
            for (blocker_part, (other_pose, other_shape, other_bounds)) in
                other_parts.iter().enumerate()
            {
                // Count even rejected child AABBs so sparse generated compounds
                // cannot bypass the work bound through quadratic pair traversal.
                if *pair_tests == MAX_RECOVERY_PAIR_TESTS {
                    return Err("Recovery shape-pair work limit exceeded".into());
                }
                *pair_tests += 1;
                if !bounds.intersects(other_bounds) {
                    continue;
                }
                let Some(hit) = contact(other_pose, *other_shape, pose, *shape, clearance)
                    .map_err(|_| "Recovery narrow-phase query failed")?
                else {
                    continue;
                };
                let observation = RecoveryContact {
                    collider: EntityLifetime {
                        entity_id: id.clone(),
                        generation: link.generation,
                    },
                    source_part: u32::try_from(source_part)
                        .map_err(|_| "Recovery source part index overflow")?,
                    collider_part: other
                        .shape()
                        .as_compound()
                        .map(|_| {
                            u32::try_from(blocker_part)
                                .map_err(|_| "Recovery blocker part index overflow")
                        })
                        .transpose()?,
                    point: [hit.point1.x, hit.point1.y, 0.],
                    query_point: [hit.point2.x, hit.point2.y, 0.],
                    normal: [hit.normal1.x, hit.normal1.y, 0.],
                    separation: hit.dist,
                };
                observation.validate::<2>()?;
                if contacts.len() == MAX_RECOVERY_CONTACTS {
                    return Err("Recovery contact limit exceeded".into());
                }
                contacts.push(observation);
            }
        }
    }
    Ok(contacts)
}
