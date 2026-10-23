//! Exact support representations for the engine's admitted convex primitives.
use engine_core::{contact_separation::SupportMotion, rotation_sweep::RotatingBodyPath};
use rapier2d::{
    parry::shape::{Shape, TypedShape},
    prelude::*,
};
fn xyz(v: Vector) -> glam::DVec3 {
    glam::DVec3::from_array([v.x, v.y, 0.].map(f64::from))
}
pub(crate) fn support(
    path: &RotatingBodyPath,
    local: Pose,
    shape: &dyn Shape,
    fraction: f32,
    normal: glam::DVec3,
    origin: glam::DVec3,
    plane_speed: f64,
) -> Option<SupportMotion> {
    let (points, radius) = match shape.as_typed_shape() {
        TypedShape::Ball(s) => (vec![Vector::ZERO], s.radius),
        TypedShape::Capsule(s) => (vec![s.segment.a, s.segment.b], s.radius),
        TypedShape::Cuboid(s) => {
            let mut points = Vec::new();
            for bits in 0..(1 << 2) {
                let mut p = s.half_extents;
                for i in 0..2 {
                    if bits & (1 << i) == 0 {
                        p[i] = -p[i];
                    }
                }
                points.push(p);
            }
            (points, 0.)
        }
        TypedShape::ConvexPolygon(s) => (s.points().to_vec(), 0.),
        // Unknown support shapes keep the conservative contact. Never substitute
        // their AABB or a handful of sampled surface points for a certificate.
        _ => return None,
    };
    let sampled = crate::rotation_move::backend(&path.pose_at(fraction));
    let pivot = Vector::new(path.pivot[0], path.pivot[1]);
    let center = xyz(sampled.translation + sampled.rotation * pivot);
    Some(SupportMotion {
        points: points
            .into_iter()
            .map(|p| xyz(sampled.rotation * (local * p - pivot)))
            .collect(),
        center: normal.dot(center - origin),
        radius: f64::from(radius),
        normal,
        axis: glam::Vec3::from_array(path.axis)
            .normalize()
            .as_dvec3()
            .normalize(),
        angle: f64::from(path.angle),
        drift: normal.dot(glam::Vec3::from_array(path.displacement).as_dvec3()) - plane_speed,
    })
}
