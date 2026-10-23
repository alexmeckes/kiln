//! Fixed-orientation sweeps over reconciled body poses. No solver/query-tree
//! mutation: every command in a boundary observes the same pre-command geometry.
use engine_core::{
    deferred_commands::EntityLifetime,
    kinematic_commands::{KinematicHit, KinematicOutcome},
};
use rapier2d::parry::{
    bounding_volume::BoundingVolume,
    query::{ShapeCastOptions, ShapeCastStatus, cast_shapes, contact},
    shape::Shape,
};
use rapier2d::prelude::*;

/// Shared resolution for execution and read-only prediction. The caller validates
/// request bounds; the admitted collider's local offset/scale is preserved.
pub(crate) fn resolve(
    state: &crate::state::PhysicsState,
    owner: &str,
    from: Pose,
    displacement: Vector,
    margin: f32,
) -> Result<(Pose, Option<KinematicHit>), KinematicOutcome> {
    let hit = sweep(state, owner, from, displacement)?;
    let length = displacement.length();
    let fraction = hit.as_ref().map_or(1., |h| {
        if length == 0. {
            0.
        } else {
            (h.fraction - margin / length).max(0.)
        }
    });
    let mut end = from;
    end.translation += displacement * fraction;
    Ok((end, hit))
}
fn sweep(
    state: &crate::state::PhysicsState,
    owner: &str,
    from: Pose,
    displacement: Vector,
) -> Result<Option<KinematicHit>, KinematicOutcome> {
    let source = &state.links[owner];
    let collider = &state.world.colliders[source.collider];
    let parts = source_parts(collider, from)?;
    let parts: Vec<_> = parts
        .into_iter()
        .map(|(pose, shape)| {
            let mut end = pose;
            end.translation += displacement;
            let bounds = shape.compute_aabb(&pose).merged(&shape.compute_aabb(&end));
            (pose, shape, bounds)
        })
        .collect();
    let excluded = crate::collision_exceptions::excluded_colliders(state, owner);
    let mut nearest: Option<KinematicHit> = None;
    // BTreeMap UUID order, then authored mover child order, breaks equal TOI ties.
    for (id, link) in &state.links {
        if id == owner || !link.enabled || excluded.contains(&link.collider.into_raw_parts()) {
            continue;
        }
        let other = &state.world.colliders[link.collider];
        if other.is_sensor() || !collider.collision_groups().test(other.collision_groups()) {
            continue;
        }
        // Collider cached world poses can lag a just-reconciled teleport. Compose
        // from the body and collider-local pose instead of mutating query state.
        let other_pose = *state.world.bodies[link.body].position()
            * *other
                .position_wrt_parent()
                .ok_or(KinematicOutcome::QueryFailed)?;
        let bounds = other.shape().compute_aabb(&other_pose);
        for (pose, shape, swept_bounds) in &parts {
            if !swept_bounds.intersects(&bounds) {
                continue;
            }
            let initial = contact(&other_pose, other.shape(), pose, *shape, 0.)
                .map_err(|_| KinematicOutcome::QueryFailed)?
                .filter(|h| {
                    h.dist < 0.
                        || (h.dist == 0.
                            && (displacement == Vector::ZERO || h.normal1.dot(displacement) < 0.))
                });
            let candidate = if let Some(hit) = initial {
                Some(KinematicHit {
                    collider: EntityLifetime {
                        entity_id: id.clone(),
                        generation: link.generation,
                    },
                    fraction: 0.,
                    point: [hit.point1.x, hit.point1.y, 0.],
                    normal: [hit.normal1.x, hit.normal1.y, 0.],
                    started_overlapping: true,
                })
            } else if displacement == Vector::ZERO {
                None
            } else {
                let hit = cast_shapes(
                    &other_pose,
                    Vector::ZERO,
                    other.shape(),
                    pose,
                    displacement,
                    *shape,
                    ShapeCastOptions {
                        max_time_of_impact: 1.,
                        target_distance: 0.,
                        // Penetration was handled above. Do not stick to a touching
                        // surface when moving tangentially or away from it.
                        stop_at_penetration: false,
                        compute_impact_geometry_on_penetration: true,
                    },
                )
                .map_err(|_| KinematicOutcome::QueryFailed)?;
                if let Some(hit) = hit {
                    if matches!(
                        hit.status,
                        ShapeCastStatus::Failed | ShapeCastStatus::OutOfIterations
                    ) {
                        return Err(KinematicOutcome::QueryFailed);
                    }
                    let point = other_pose.transform_point(hit.witness1);
                    let normal = other_pose.rotation * hit.normal1;
                    Some(KinematicHit {
                        collider: EntityLifetime {
                            entity_id: id.clone(),
                            generation: link.generation,
                        },
                        fraction: hit.time_of_impact,
                        point: [point.x, point.y, 0.],
                        normal: [normal.x, normal.y, 0.],
                        started_overlapping: hit.time_of_impact == 0.,
                    })
                } else {
                    None
                }
            };
            if let Some(hit) = candidate {
                hit.validate::<2>()
                    .map_err(|_| KinematicOutcome::QueryFailed)?;
                if nearest
                    .as_ref()
                    .is_none_or(|old| hit.fraction < old.fraction)
                {
                    nearest = Some(hit);
                }
            }
        }
    }
    Ok(nearest)
}

pub(crate) fn source_parts(
    collider: &Collider,
    from: Pose,
) -> Result<Vec<(Pose, &dyn Shape)>, KinematicOutcome> {
    if collider.is_sensor() {
        return Err(KinematicOutcome::UnsupportedBody);
    }
    let start = from
        * *collider
            .position_wrt_parent()
            .ok_or(KinematicOutcome::QueryFailed)?;
    // Use backend shapes, including their admitted scale and compound child
    // transforms. Casting each convex child avoids compound/compound limitations.
    let parts = shape_parts(collider.shape(), start);
    if parts.iter().any(|(_, shape)| !shape.is_convex()) {
        return Err(KinematicOutcome::UnsupportedBody);
    }
    Ok(parts)
}
/// Preserve admitted child geometry and order, without turning compound gaps into solids.
pub(crate) fn shape_parts(shape: &dyn Shape, pose: Pose) -> Vec<(Pose, &dyn Shape)> {
    if let Some(compound) = shape.as_compound() {
        compound
            .shapes()
            .iter()
            .map(|(local, shape)| (pose * *local, shape.as_ref()))
            .collect()
    } else {
        vec![(pose, shape)]
    }
}
