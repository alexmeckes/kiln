//! Symmetric, read-only sweep of two explicit translation paths.
use engine_core::{EngineWorld, Transform, relative_motion::*};
use rapier3d::{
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
    request.validate::<3>()?;
    let state = crate::motion_test::admitted_state(world, &request.a.body)?;
    crate::motion_test::admitted_state(world, &request.b.body)?;
    let a = &state.links[&request.a.body.entity_id];
    let b = &state.links[&request.b.body.entity_id];
    let ca = &state.world.colliders[a.collider];
    let cb = &state.world.colliders[b.collider];
    let filtered = pair_filter(state, &request.a.body.entity_id, &request.b.body.entity_id);
    if filtered.is_some() {
        return Ok(RelativeMotionResult {
            request: request.clone(),
            filtered,
            hit: None,
            pair_tests: 0,
        });
    }
    let pose = |p: &BodyMotionPath| {
        crate::pose(&Transform {
            translation: p.from.translation,
            rotation: p.from.rotation,
            ..Default::default()
        })
    };
    let va = Vector::from_array(request.a.displacement);
    let vb = Vector::from_array(request.b.displacement);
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
    let union = |parts: &Vec<(_, _, rapier3d::parry::bounding_volume::Aabb)>| {
        parts.iter().map(|p| p.2).reduce(|a, b| a.merged(&b))
    };
    let ba = union(&pa).ok_or("Relative motion requires nonempty geometry")?;
    let bb = union(&pb).ok_or("Relative motion requires nonempty geometry")?;
    if !ba.intersects(&bb) {
        return Ok(RelativeMotionResult {
            request: request.clone(),
            filtered: None,
            hit: None,
            pair_tests: 0,
        });
    }
    resolve_relative_motion::<3>(request, pa.len(), pb.len(), |ia, ib| {
        let (a, sa, ba) = &pa[ia];
        let (b, sb, bb) = &pb[ib];
        if !ba.intersects(bb) {
            return Ok(None);
        }
        let initial = contact(a, *sa, b, *sb, 0.)
            .map_err(|_| "Relative motion contact failed")?
            .filter(|h| h.dist < 0. || (h.dist == 0. && (va == vb || h.normal1.dot(vb - va) < 0.)));
        if let Some(h) = initial {
            return Ok(Some(RelativeMotionCandidate {
                fraction: 0.,
                point_a: h.point1.to_array(),
                point_b: h.point2.to_array(),
                normal_a: h.normal1.to_array(),
                normal_b: h.normal2.to_array(),
                penetrating: h.dist < 0.,
            }));
        }
        if va == vb {
            return Ok(None);
        }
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
        let Some(h) = hit else {
            return Ok(None);
        };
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
        Ok(Some(RelativeMotionCandidate {
            fraction: h.time_of_impact,
            point_a: at.transform_point(h.witness1).to_array(),
            point_b: bt.transform_point(h.witness2).to_array(),
            normal_a: (a.rotation * h.normal1).to_array(),
            normal_b: (b.rotation * h.normal2).to_array(),
            penetrating: false,
        }))
    })
}

pub(crate) fn pair_filter(
    state: &crate::PhysicsState,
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
