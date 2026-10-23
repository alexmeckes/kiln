//! Conservative advancement over convex child pairs, with explicit global work bounds.
use engine_core::{EngineWorld, Transform, rotation_sweep::*};
use rapier2d::{
    parry::{
        bounding_volume::{Aabb, BoundingVolume},
        query::contact,
        shape::Shape,
    },
    prelude::*,
};

/// Read admitted geometry and policy without reconciling, executing or reserving motion.
/// Initial contact follows the explicit stop or certified-separation policy.
pub fn test_rotation_sweep(
    world: &EngineWorld,
    request: &RotationSweep,
) -> Result<RotationSweepResult, String> {
    request.validate::<2>()?;
    let state = crate::motion_test::admitted_state(world, &request.a.body)?;
    crate::motion_test::admitted_state(world, &request.b.body)?;
    let filtered = crate::relative_motion::pair_filter(
        state,
        &request.a.body.entity_id,
        &request.b.body.entity_id,
    );
    let mut result = RotationSweepResult {
        request: request.clone(),
        filtered,
        hit: None,
        pair_tests: 0,
        samples: 0,
    };
    if filtered.is_some() {
        return Ok(result);
    }
    let ca = &state.world.colliders[state.links[&request.a.body.entity_id].collider];
    let cb = &state.world.colliders[state.links[&request.b.body.entity_id].collider];
    let a = prepare_parts(ca, &request.a)?;
    let b = prepare_parts(cb, &request.b)?;
    let relative_speed = (vector(request.b.displacement) - vector(request.a.displacement)).length();
    for (ia, a) in a.iter().enumerate() {
        for (ib, b) in b.iter().enumerate() {
            if result.pair_tests == request.max_pair_tests {
                return Err("Rotation sweep pair-test budget exceeded".into());
            }
            result.pair_tests += 1;
            if !a.bounds.intersects(&b.bounds) {
                continue;
            }
            // Every shape point moves no faster than pivot translation plus angular
            // travel times its maximum pivot radius. This bounds distance reduction
            // over the WHOLE curved interval, including full turns with identical ends.
            let speed = (relative_speed
                + request.a.angle.abs() * a.radius
                + request.b.angle.abs() * b.radius)
                * 1.00001;
            if !speed.is_finite() {
                return Err("Rotation sweep speed bound is nonfinite".into());
            }
            let mut fraction = 0.;
            loop {
                if result.samples == request.max_samples {
                    return Err("Rotation sweep sample budget exceeded".into());
                }
                result.samples += 1;
                let pose_a = request.a.pose_at(fraction);
                let pose_b = request.b.pose_at(fraction);
                let frame_a = pose(&pose_a) * a.local;
                let frame_b = pose(&pose_b) * b.local;
                let closure = speed * (1. - fraction);
                // None proves the remaining bounded motion cannot close the gap.
                let Some(h) = contact(
                    &frame_a,
                    a.shape,
                    &frame_b,
                    b.shape,
                    closure + ROTATION_SWEEP_TOLERANCE,
                )
                .map_err(|_| "Rotation sweep convex contact failed")?
                else {
                    break;
                };
                if !h.dist.is_finite() {
                    return Err("Rotation sweep distance is nonfinite".into());
                }
                if fraction != 0. && h.dist < -ROTATION_SWEEP_TOLERANCE {
                    return Err("Rotation sweep lost conservative numerical progress".into());
                }
                if h.dist <= ROTATION_SWEEP_TOLERANCE {
                    if h.dist >= 0.
                        && request.initial_contact == InitialContact::AllowSeparation
                        && fraction < 1.
                        && (request.a.displacement != [0.; 3]
                            || request.b.displacement != [0.; 3]
                            || request.a.angle != 0.
                            || request.b.angle != 0.)
                    {
                        let normal =
                            glam::DVec3::from_array(coords(h.normal1).map(f64::from)).normalize();
                        let origin = (glam::Vec3::from_array(pose_a.translation)
                            + glam::Quat::from_array(pose_a.rotation).normalize()
                                * glam::Vec3::from_array(request.a.pivot))
                        .as_dvec3();
                        let plane_speed = normal.dot(
                            (glam::Vec3::from_array(request.a.displacement).as_dvec3()
                                + glam::Vec3::from_array(request.b.displacement).as_dvec3())
                                * 0.5,
                        );
                        if let (Some(sa), Some(sb)) = (
                            crate::contact_separation::support(
                                &request.a,
                                a.local,
                                a.shape,
                                fraction,
                                normal,
                                origin,
                                plane_speed,
                            ),
                            crate::contact_separation::support(
                                &request.b,
                                b.local,
                                b.shape,
                                fraction,
                                normal,
                                origin,
                                plane_speed,
                            ),
                        ) && let Some(span) = engine_core::contact_separation::certified_prefix(
                            &sa,
                            &sb,
                            1. - fraction,
                            [
                                normal
                                    .dot(glam::Vec3::from_array(request.b.displacement).as_dvec3())
                                    - plane_speed,
                                0.,
                                normal
                                    .dot(glam::Vec3::from_array(request.a.displacement).as_dvec3())
                                    - plane_speed,
                            ],
                            &mut result.samples,
                            request.max_samples,
                        )? {
                            let mut next = (fraction + span).min(1.);
                            if next - fraction > span {
                                next = next.next_down();
                            }
                            if next == 1. {
                                break;
                            }
                            if next > fraction {
                                fraction = next;
                                continue;
                            }
                        }
                    }
                    let hit = RotationSweepHit {
                        fraction,
                        pose_a,
                        pose_b,
                        point_a: coords(h.point1),
                        point_b: coords(h.point2),
                        normal_a: coords(h.normal1),
                        normal_b: coords(h.normal2),
                        part_a: ia as u32,
                        part_b: ib as u32,
                        separation: h.dist,
                        penetrating: fraction == 0. && h.dist < 0.,
                    };
                    if result
                        .hit
                        .as_ref()
                        .is_none_or(|old| fraction < old.fraction)
                    {
                        result.hit = Some(hit);
                    }
                    break;
                }
                if speed == 0. || fraction == 1. || h.dist > closure + ROTATION_SWEEP_TOLERANCE {
                    break;
                }
                // Keep a safety fraction of the provably contact-free interval. Never
                // jump a fixed angular subdivision or infer clearance from endpoints.
                let next = (fraction + 0.9 * h.dist / speed).min(1.);
                if !next.is_finite() || next <= fraction {
                    return Err("Rotation sweep numerical progress stalled".into());
                }
                fraction = next;
            }
        }
    }
    result.validate::<2>()?;
    Ok(result)
}
struct Part<'a> {
    local: Pose,
    shape: &'a dyn Shape,
    radius: f32,
    bounds: Aabb,
}
fn prepare_parts<'a>(
    collider: &'a Collider,
    path: &RotatingBodyPath,
) -> Result<Vec<Part<'a>>, String> {
    let pivot = vector(path.pivot);
    let center = pose(&path.pose_at(0.)).transform_point(pivot);
    let end = center + vector(path.displacement);
    crate::kinematic_sweep::source_parts(collider, Pose::IDENTITY)
        .map_err(|e| format!("Rotation sweep geometry: {e:?}"))?
        .into_iter()
        .map(|(local, shape)| {
            let bounds = shape.compute_aabb(&local);
            let radius = (bounds.mins - pivot)
                .abs()
                .max((bounds.maxs - pivot).abs())
                .length()
                * 1.00001
                + ROTATION_SWEEP_TOLERANCE;
            if !radius.is_finite() {
                return Err("Rotation sweep radius is nonfinite".into());
            }
            // A swept pivot sphere contains every orientation; endpoint shape
            // AABBs alone would incorrectly reject an intermediate door crossing.
            let bounds = Aabb::new(
                center.min(end) - Vector::splat(radius),
                center.max(end) + Vector::splat(radius),
            );
            Ok(Part {
                local,
                shape,
                radius,
                bounds,
            })
        })
        .collect()
}
fn pose(p: &engine_core::kinematic_commands::KinematicPose) -> Pose {
    crate::geometry::pose(&Transform {
        translation: p.translation,
        rotation: p.rotation,
        ..Default::default()
    })
}
fn vector(v: [f32; 3]) -> Vector {
    Vector::new(v[0], v[1])
}
fn coords(v: Vector) -> [f32; 3] {
    [v.x, v.y, 0.]
}
