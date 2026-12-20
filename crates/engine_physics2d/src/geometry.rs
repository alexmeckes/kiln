//! Planar hierarchy conversion. Rendering depth never enters the 2D solver.
use crate::{
    Collider2d, ColliderShape2d, ConvexShape2d, MAX_COLLIDER_PARTS2D, MAX_POLYGON_VERTICES2D,
    types::bounded,
};
use engine_core::{EngineWorld, Transform};
use glam::{Mat4, Quat, Vec3};
use rapier2d::prelude::*;

pub(crate) fn validate_transform(transform: &Transform) -> Result<(), String> {
    if transform.rotation[0] != 0.
        || transform.rotation[1] != 0.
        || !transform
            .translation
            .iter()
            .all(|v| super::types::bounded(*v, -100000., 100000.))
        || !transform
            .scale
            .iter()
            .all(|v| super::types::bounded(*v, 0.001, 1000.))
        || !transform.rotation.iter().all(|v| v.is_finite())
        || (Quat::from_array(transform.rotation).length_squared() - 1.).abs() > 0.0001
    {
        return Err("2D transforms require positive bounded scale, finite position, and normalized Z-only rotation".into());
    }
    Ok(())
}
pub(crate) fn validate_parent(matrix: Mat4) -> Result<(), String> {
    let (scale, rotation, translation) = matrix.to_scale_rotation_translation();
    let rebuilt = Mat4::from_scale_rotation_translation(scale, rotation, translation);
    let error = matrix
        .to_cols_array()
        .iter()
        .zip(rebuilt.to_cols_array())
        .map(|(a, b)| (a - b).abs())
        .fold(0f32, f32::max);
    if !matrix.is_finite()
        || scale.min_element() <= 0.
        || (scale.x - scale.y).abs() > 1e-5 * scale.x
        || rotation.x.abs() > 1e-6
        || rotation.y.abs() > 1e-6
        || error > 1e-4 * scale.max_element().max(1.)
    {
        return Err(
            "2D body ancestors require planar rotation, positive uniform XY scale, and no shear"
                .into(),
        );
    }
    Ok(())
}
pub(crate) fn parent(world: &EngineWorld, id: &str) -> Result<Option<[[f32; 4]; 4]>, String> {
    let Some(parent) = world.parent(id) else {
        return Ok(None);
    };
    let matrix = world.world_matrix(parent)?;
    validate_parent(matrix)?;
    Ok(Some(matrix.to_cols_array_2d()))
}
pub(crate) fn world_transform(
    local: &Transform,
    parent: Option<[[f32; 4]; 4]>,
) -> Result<Transform, String> {
    validate_transform(local)?;
    let Some(parent) = parent else {
        return Ok(local.clone());
    };
    let matrix = Mat4::from_cols_array_2d(&parent);
    let (scale, rotation, _) = matrix.to_scale_rotation_translation();
    let result = Transform {
        translation: matrix
            .transform_point3(Vec3::from_array(local.translation))
            .to_array(),
        rotation: (rotation * Quat::from_array(local.rotation))
            .normalize()
            .to_array(),
        scale: [
            scale.x * local.scale[0],
            scale.x * local.scale[1],
            scale.z * local.scale[2],
        ],
    };
    validate_transform(&result)?;
    Ok(result)
}
pub(crate) fn pose(transform: &Transform) -> Pose {
    let r = transform.rotation;
    let rotation = if r[0].to_bits() == 0
        && r[1].to_bits() == 0
        && r[2].to_bits() == 0
        && r[3].to_bits() == 1.0f32.to_bits()
    {
        Rotation::IDENTITY
    } else {
        let q = Quat::from_array(r).normalize();
        // Quaternion -> unit complex uses only deterministic arithmetic, no platform atan2.
        Rotation::from_cos_sin_unchecked(1. - 2. * q.z * q.z, 2. * q.z * q.w).normalize()
    };
    Pose::from_parts(
        Vector::new(transform.translation[0], transform.translation[1]),
        rotation,
    )
}
pub(crate) fn local_from_pose(
    pose: &Pose,
    template: &Transform,
    parent: Option<[[f32; 4]; 4]>,
) -> Transform {
    let rotation = if pose.rotation.re.to_bits() == 1.0f32.to_bits()
        && pose.rotation.im.to_bits() == 0.0f32.to_bits()
    {
        Quat::IDENTITY
    } else {
        // Rapier's Rot2::angle routes through Simba/libm_force. glam also pins libm.
        Quat::from_rotation_z(pose.rotation.angle())
    };
    let position = Vec3::new(
        pose.translation.x,
        pose.translation.y,
        template.translation[2],
    );
    let Some(parent) = parent else {
        return Transform {
            translation: position.to_array(),
            rotation: rotation.to_array(),
            scale: template.scale,
        };
    };
    let matrix = Mat4::from_cols_array_2d(&parent);
    let (scale, parent_rotation, _) = matrix.to_scale_rotation_translation();
    Transform {
        translation: matrix.inverse().transform_point3(position).to_array(),
        rotation: (parent_rotation.inverse() * rotation)
            .normalize()
            .to_array(),
        scale: [
            template.scale[0] / scale.x,
            template.scale[1] / scale.x,
            template.scale[2] / scale.z,
        ],
    }
}
/// Geometry admission is shared by authored validation and trusted runtime edits.
pub(crate) fn validate_collider_geometry(config: &Collider2d) -> Result<(), String> {
    match config.shape {
        ColliderShape2d::Polygon => {
            if !config.parts.is_empty() {
                return Err("Polygon colliders cannot contain compound parts".into());
            }
            engine_model::validate_convex_polygon2d(&config.vertices, MAX_POLYGON_VERTICES2D)
        }
        ColliderShape2d::Compound => {
            if !config.vertices.is_empty()
                || !(1..=MAX_COLLIDER_PARTS2D).contains(&config.parts.len())
            {
                return Err(
                    "Compound colliders require 1..16 parts and no top-level vertices".into(),
                );
            }
            for part in &config.parts {
                if !part.translation.iter().all(|v| bounded(*v, -1000., 1000.))
                    || !bounded(part.rotation, -std::f32::consts::TAU, std::f32::consts::TAU)
                {
                    return Err("Compound part translation must be within +/-1000 and rotation within +/-TAU".into());
                }
                validate_convex_shape(&part.shape)?;
            }
            Ok(())
        }
        _ if !config.vertices.is_empty() || !config.parts.is_empty() => {
            Err("Primitive colliders cannot contain polygon vertices or compound parts".into())
        }
        _ => Ok(()),
    }
}

pub(crate) fn validate_convex_shape(shape: &ConvexShape2d) -> Result<(), String> {
    match shape {
        ConvexShape2d::Box { size } | ConvexShape2d::Capsule { size } => {
            if !size.iter().all(|v| bounded(*v, 0.001, 1000.)) {
                return Err("Convex shape full size must be finite within 0.001..1000".into());
            }
            if matches!(shape, ConvexShape2d::Capsule { .. }) && size[1] < size[0] {
                return Err("Vertical capsule total height must be at least its width".into());
            }
            Ok(())
        }
        ConvexShape2d::Circle { diameter } => {
            if !bounded(*diameter, 0.001, 1000.) {
                return Err("Circle diameter must be finite within 0.001..1000".into());
            }
            Ok(())
        }
        ConvexShape2d::Polygon { vertices } => {
            engine_model::validate_convex_polygon2d(vertices, MAX_POLYGON_VERTICES2D)
        }
    }
}

/// Uses the unmodified constructor: author-supplied winding and child order are
/// part of checkpoint identity, so a hull or automatic simplification is wrong.
fn polygon_shape(vertices: &[[f32; 2]], scale: [f32; 2]) -> Result<SharedShape, String> {
    let points: Vec<_> = vertices
        .iter()
        .map(|point| [point[0] * scale[0], point[1] * scale[1]])
        .collect();
    engine_model::validate_convex_polygon2d(&points, MAX_POLYGON_VERTICES2D)?;
    let polygon = rapier2d::parry::shape::ConvexPolygon::from_convex_polyline_unmodified(
        points.into_iter().map(Vector::from_array).collect(),
    )
    .ok_or("Convex polygon could not be represented without changing its vertices")?;
    Ok(SharedShape::new(polygon))
}

pub(crate) fn convex_shape(shape: &ConvexShape2d, scale: f32) -> Result<SharedShape, String> {
    validate_convex_shape(shape)?;
    let scaled = match shape {
        ConvexShape2d::Box { size } => ConvexShape2d::Box {
            size: size.map(|v| v * scale),
        },
        ConvexShape2d::Circle { diameter } => ConvexShape2d::Circle {
            diameter: diameter * scale,
        },
        ConvexShape2d::Capsule { size } => ConvexShape2d::Capsule {
            size: size.map(|v| v * scale),
        },
        ConvexShape2d::Polygon { vertices } => return polygon_shape(vertices, [scale; 2]),
    };
    validate_convex_shape(&scaled)?;
    Ok(match scaled {
        ConvexShape2d::Box { size } => SharedShape::cuboid(size[0] * 0.5, size[1] * 0.5),
        ConvexShape2d::Circle { diameter } => SharedShape::ball(diameter * 0.5),
        ConvexShape2d::Capsule { size } => {
            SharedShape::capsule_y((size[1] - size[0]) * 0.5, size[0] * 0.5)
        }
        ConvexShape2d::Polygon { .. } => unreachable!("polygon returned before primitive sizing"),
    })
}

pub(crate) fn planar_pose(position: [f32; 2], angle: f32) -> Pose {
    // Use the same pinned scalar/libm rotation path as authored transforms.
    let q = Quat::from_rotation_z(angle);
    Pose::from_parts(
        Vector::from_array(position),
        Rotation::from_cos_sin_unchecked(1. - 2. * q.z * q.z, 2. * q.z * q.w).normalize(),
    )
}

pub(crate) fn validate_shape_header(
    config: &Collider2d,
    transform: &Transform,
) -> Result<(), String> {
    validate_transform(transform)?;
    validate_collider_geometry(config)?;
    match config.shape {
        ColliderShape2d::Circle if transform.scale[0] != transform.scale[1] => {
            Err("2D circle requires equal XY scale".into())
        }
        ColliderShape2d::Capsule if transform.scale[1] < transform.scale[0] => {
            Err("Vertical capsule total height must be at least its width".into())
        }
        ColliderShape2d::Compound if transform.scale[0] != transform.scale[1] => Err(
            "2D compound requires equal XY scale; child rotations must never introduce shear"
                .into(),
        ),
        _ => Ok(()),
    }
}

pub(crate) fn validate_shape(config: &Collider2d, transform: &Transform) -> Result<(), String> {
    validate_shape_header(config, transform)?;
    match config.shape {
        ColliderShape2d::Polygon | ColliderShape2d::Compound => {
            shape(config, transform).map(|_| ())
        }
        _ => Ok(()),
    }
}
pub(crate) fn shape(config: &Collider2d, transform: &Transform) -> Result<ColliderBuilder, String> {
    let [width, height, _] = transform.scale;
    Ok(match config.shape {
        ColliderShape2d::Box => ColliderBuilder::cuboid(width * 0.5, height * 0.5),
        ColliderShape2d::Circle => ColliderBuilder::ball(width * 0.5),
        ColliderShape2d::Capsule => ColliderBuilder::capsule_y((height - width) * 0.5, width * 0.5),
        ColliderShape2d::Polygon => {
            ColliderBuilder::new(polygon_shape(&config.vertices, [width, height])?)
        }
        ColliderShape2d::Compound => {
            let mut parts = Vec::with_capacity(config.parts.len());
            for part in &config.parts {
                let shape = convex_shape(&part.shape, width)?;
                let pose = planar_pose(part.translation.map(|v| v * width), part.rotation);
                let bounds = shape.compute_aabb(&pose);
                if bounds.mins.abs().max_element() > 1000.
                    || bounds.maxs.abs().max_element() > 1000.
                {
                    return Err("Compound child world extents must remain within +/-1000 of its body origin".into());
                }
                parts.push((pose, shape));
            }
            ColliderBuilder::compound(parts)
        }
    })
}

pub(crate) fn convex_shape_schema() -> serde_json::Value {
    serde_json::json!({
        "type":"tagged_union", "tag":"kind", "variants":{
            "box":{"fields":{"size":{"type":"number_array","length":2,"minimum":0.001,"maximum":1000}}},
            "circle":{"fields":{"diameter":{"type":"number","minimum":0.001,"maximum":1000}}},
            "capsule":{"fields":{"size":{"type":"number_array","length":2,"minimum":0.001,"maximum":1000}},"description":"Vertical, full width/height including caps; height >= width."},
            "polygon":{"fields":{"vertices":{"type":"array","min_items":3,"max_items":MAX_POLYGON_VERTICES2D,"items":{"type":"number_array","length":2,"minimum":-1000,"maximum":1000}}},"description":"Strictly convex CCW, no repeated or collinear vertices. Edges >=0.001. No hull repair."}
        }
    })
}
pub(crate) fn groups(config: &Collider2d) -> InteractionGroups {
    InteractionGroups::new(
        Group::from_bits_retain(config.memberships),
        Group::from_bits_retain(config.filter),
        InteractionTestMode::And,
    )
}

pub(crate) fn collision_shape(
    config: &Collider2d,
    transform: &Transform,
    tile: Option<&crate::TileCollider2d>,
) -> Result<ColliderBuilder, String> {
    match tile {
        Some(tile) => crate::tiles::shape(tile, transform),
        None => shape(config, transform),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wave50_identity_rotation_fast_paths_match_general_math_bit_exact() {
        let template = Transform {
            translation: [1.5, -2.25, 3.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [2.0, 2.0, 1.0],
        };
        let p = pose(&template);
        let q = Quat::from_array(template.rotation).normalize();
        let expected_rot =
            Rotation::from_cos_sin_unchecked(1. - 2. * q.z * q.z, 2. * q.z * q.w).normalize();
        assert_eq!(p.rotation.re.to_bits(), expected_rot.re.to_bits());
        assert_eq!(p.rotation.im.to_bits(), expected_rot.im.to_bits());

        let local = local_from_pose(&p, &template, None);
        let expected_q = Quat::from_rotation_z(p.rotation.angle()).to_array();
        for (actual, expected) in local.rotation.iter().zip(expected_q) {
            assert_eq!(actual.to_bits(), expected.to_bits());
        }

        // Negative zero in rotation must preserve exact general-path bit representation.
        let neg_zero_pose = Pose::from_parts(
            Vector::new(1.5, -2.25),
            Rotation::from_cos_sin_unchecked(1.0, -0.0),
        );
        let local_neg = local_from_pose(&neg_zero_pose, &template, None);
        let expected_neg_q = Quat::from_rotation_z(neg_zero_pose.rotation.angle()).to_array();
        for (actual, expected) in local_neg.rotation.iter().zip(expected_neg_q) {
            assert_eq!(actual.to_bits(), expected.to_bits());
        }
    }
}
