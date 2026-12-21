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
    if filtered.is_some() {
        return Ok(RotationSweepResult {
            request: request.clone(),
            filtered,
            hit: None,
            pair_tests: 0,
            samples: 0,
        });
    }
    let ca = &state.world.colliders[state.links[&request.a.body.entity_id].collider];
    let cb = &state.world.colliders[state.links[&request.b.body.entity_id].collider];
    let a = prepare_parts(ca, &request.a)?;
    let b = prepare_parts(cb, &request.b)?;
    let a_radii: Vec<f32> = a.iter().map(|p| p.radius).collect();
    let b_radii: Vec<f32> = b.iter().map(|p| p.radius).collect();
    resolve_rotation_sweep::<2>(
        request,
        &a_radii,
        &b_radii,
        |ia, ib| a[ia].bounds.intersects(&b[ib].bounds),
        |ia, ib, pose_a, pose_b, prediction| {
            let frame_a = pose(pose_a) * a[ia].local;
            let frame_b = pose(pose_b) * b[ib].local;
            contact(&frame_a, a[ia].shape, &frame_b, b[ib].shape, prediction)
                .map_err(|_| "Rotation sweep convex contact failed".to_string())
                .map(|hit| {
                    hit.map(|h| ContactSample {
                        dist: h.dist,
                        point_a: [h.point1.x, h.point1.y, 0.],
                        point_b: [h.point2.x, h.point2.y, 0.],
                        normal_a: [h.normal1.x, h.normal1.y, 0.],
                        normal_b: [h.normal2.x, h.normal2.y, 0.],
                    })
                })
        },
        |ia, ib, fraction, normal, origin, plane_speed| {
            (
                crate::contact_separation::support(
                    &request.a,
                    a[ia].local,
                    a[ia].shape,
                    fraction,
                    normal,
                    origin,
                    plane_speed,
                ),
                crate::contact_separation::support(
                    &request.b,
                    b[ib].local,
                    b[ib].shape,
                    fraction,
                    normal,
                    origin,
                    plane_speed,
                ),
            )
        },
    )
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
    let pivot = Vector::new(path.pivot[0], path.pivot[1]);
    let center = pose(&path.pose_at(0.)).transform_point(pivot);
    let end = center + Vector::new(path.displacement[0], path.displacement[1]);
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
