//! Symmetric, read-only sweep of two explicit translation paths.
use engine_core::{EngineWorld, Transform, relative_motion::*};
use rapier2d::{
    parry::{
        bounding_volume::BoundingVolume,
        query::{ShapeCastOptions, ShapeCastStatus, cast_shapes, contact},
    },
    prelude::*,
};

/// Both bodies must be live and admitted. Geometry, activation, masks and pair
/// exceptions come from the last physics boundary, never pending authored edits.
/// Fixed, dynamic and kinematic bodies are all queryable; no movement is authorized.
pub fn test_relative_motion(
    world: &EngineWorld,
    request: &RelativeMotionTest,
) -> Result<RelativeMotionResult, String> {
    request.validate::<2>()?;
    let state = crate::motion_test::admitted_state(world, &request.a.body)?;
    crate::motion_test::admitted_state(world, &request.b.body)?;
    let a = &state.links[&request.a.body.entity_id];
    let b = &state.links[&request.b.body.entity_id];
    let ca = &state.world.colliders[a.collider];
    let cb = &state.world.colliders[b.collider];
    let filtered = pair_filter(state, &request.a.body.entity_id, &request.b.body.entity_id);
    let mut result = RelativeMotionResult {
        request: request.clone(),
        filtered,
        hit: None,
        pair_tests: 0,
    };
    if filtered.is_some() {
        return Ok(result);
    }
    let pose = |p: &BodyMotionPath| {
        crate::geometry::pose(&Transform {
            translation: p.from.translation,
            rotation: p.from.rotation,
            ..Default::default()
        })
    };
    let va = vector(request.a.displacement);
    let vb = vector(request.b.displacement);
    let parts = |collider, from, velocity: Vector| -> Result<Vec<_>, String> {
        Ok(crate::kinematic_sweep::source_parts(collider, from)
            .map_err(|e| format!("Relative motion geometry: {e:?}"))?
            .into_iter()
            .map(|(p, s)| {
                let mut end = p;
                end.translation += velocity;
                let bounds = s.compute_aabb(&p).merged(&s.compute_aabb(&end));
                (p, s, bounds)
            })
            .collect())
    };
    let pa = parts(ca, pose(&request.a), va)?;
    let pb = parts(cb, pose(&request.b), vb)?;
    let union = |parts: &Vec<(_, _, rapier2d::parry::bounding_volume::Aabb)>| {
        parts.iter().map(|p| p.2).reduce(|a, b| a.merged(&b))
    };
    let ba = union(&pa).ok_or("Relative motion requires nonempty geometry")?;
    let bb = union(&pb).ok_or("Relative motion requires nonempty geometry")?;
    if !ba.intersects(&bb) {
        return Ok(result);
    }
    // Complete enumeration even after a zero-time hit: never disguise an
    // exhausted work budget as a complete earliest-hit observation.
    for (ia, (a, sa, ba)) in pa.iter().enumerate() {
        for (ib, (b, sb, bb)) in pb.iter().enumerate() {
            if result.pair_tests == request.max_pair_tests {
                return Err("Relative motion pair-test budget exceeded".into());
            }
            result.pair_tests += 1;
            if !ba.intersects(bb) {
                continue;
            }
            let initial = contact(a, *sa, b, *sb, 0.)
                .map_err(|_| "Relative motion contact failed")?
                .filter(|h| {
                    h.dist < 0. || (h.dist == 0. && (va == vb || h.normal1.dot(vb - va) < 0.))
                });
            let candidate = if let Some(h) = initial {
                Some((0., h.point1, h.point2, h.normal1, h.normal2, h.dist < 0.))
            } else if va == vb {
                None
            } else {
                let hit = cast_shapes(
                    a,
                    va,
                    *sa,
                    b,
                    vb,
                    *sb,
                    ShapeCastOptions {
                        max_time_of_impact: 1.,
                        target_distance: 0.,
                        stop_at_penetration: false,
                        compute_impact_geometry_on_penetration: true,
                    },
                )
                .map_err(|_| "Relative motion shape cast failed")?;
                if let Some(h) = hit {
                    if matches!(
                        h.status,
                        ShapeCastStatus::Failed | ShapeCastStatus::OutOfIterations
                    ) {
                        return Err("Relative motion cast did not converge".into());
                    }
                    // Parry witnesses are local to each child. Move BOTH child
                    // frames to impact before projecting the witnesses into world space.
                    let mut at = *a;
                    at.translation += va * h.time_of_impact;
                    let mut bt = *b;
                    bt.translation += vb * h.time_of_impact;
                    Some((
                        h.time_of_impact,
                        at.transform_point(h.witness1),
                        bt.transform_point(h.witness2),
                        a.rotation * h.normal1,
                        b.rotation * h.normal2,
                        false,
                    ))
                } else {
                    None
                }
            };
            if let Some((fraction, point_a, point_b, normal_a, normal_b, penetrating)) = candidate
                && result
                    .hit
                    .as_ref()
                    .is_none_or(|old| fraction < old.fraction)
            {
                result.hit = Some(RelativeMotionHit {
                    fraction,
                    pose_a: request.a.pose_at(fraction),
                    pose_b: request.b.pose_at(fraction),
                    point_a: coords(point_a),
                    point_b: coords(point_b),
                    normal_a: coords(normal_a),
                    normal_b: coords(normal_b),
                    part_a: ia as u32,
                    part_b: ib as u32,
                    penetrating,
                });
            }
        }
    }
    result.validate::<2>()?;
    Ok(result)
}
fn vector(v: [f32; 3]) -> Vector {
    Vector::new(v[0], v[1])
}
fn coords(v: Vector) -> [f32; 3] {
    [v.x, v.y, 0.]
}

pub(crate) fn pair_filter(
    state: &crate::state::PhysicsState,
    a: &str,
    b: &str,
) -> Option<RelativeMotionFilter> {
    let owner = a;
    let a = &state.links[a];
    let b = &state.links[b];
    let ca = &state.world.colliders[a.collider];
    let cb = &state.world.colliders[b.collider];
    if !a.enabled || !b.enabled {
        Some(RelativeMotionFilter::Inactive)
    } else if ca.is_sensor() || cb.is_sensor() {
        Some(RelativeMotionFilter::Sensor)
    } else if !ca.collision_groups().test(cb.collision_groups()) {
        Some(RelativeMotionFilter::CollisionGroups)
    } else if crate::collision_exceptions::excluded_colliders(state, owner)
        .contains(&b.collider.into_raw_parts())
    {
        Some(RelativeMotionFilter::Exception)
    } else {
        None
    }
}
