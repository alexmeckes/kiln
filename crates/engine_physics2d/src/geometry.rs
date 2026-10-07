//! Planar hierarchy conversion. Rendering depth never enters the 2D solver.
use crate::{Collider2d, ColliderShape2d};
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
    let q = Quat::from_array(transform.rotation).normalize();
    // Quaternion -> unit complex uses only deterministic arithmetic, no platform atan2.
    let rotation =
        Rotation::from_cos_sin_unchecked(1. - 2. * q.z * q.z, 2. * q.z * q.w).normalize();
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
    // Rapier's Rot2::angle routes through Simba/libm_force. glam also pins libm.
    let rotation = Quat::from_rotation_z(pose.rotation.angle());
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
pub(crate) fn validate_shape(config: &Collider2d, transform: &Transform) -> Result<(), String> {
    validate_transform(transform)?;
    match config.shape {
        ColliderShape2d::Circle if transform.scale[0] != transform.scale[1] => {
            Err("2D circle requires equal XY scale".into())
        }
        ColliderShape2d::Capsule if transform.scale[1] < transform.scale[0] => {
            Err("Vertical capsule total height must be at least its width".into())
        }
        _ => Ok(()),
    }
}
pub(crate) fn shape(config: &Collider2d, transform: &Transform) -> ColliderBuilder {
    let [width, height, _] = transform.scale;
    match config.shape {
        ColliderShape2d::Box => ColliderBuilder::cuboid(width * 0.5, height * 0.5),
        ColliderShape2d::Circle => ColliderBuilder::ball(width * 0.5),
        ColliderShape2d::Capsule => ColliderBuilder::capsule_y((height - width) * 0.5, width * 0.5),
    }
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
) -> ColliderBuilder {
    match tile {
        Some(tile) => crate::tiles::shape(tile, transform),
        None => shape(config, transform),
    }
}
