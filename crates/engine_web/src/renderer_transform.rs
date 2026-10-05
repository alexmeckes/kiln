use engine_runtime::RenderEntity;
use glam::{Mat4, Quat, Vec3};

/// Parent scale followed by child rotation can introduce shear. Presentation's exact matrix
/// is authoritative; decomposed inspector TRS values are only a legacy fallback.
pub(super) fn entity_matrix(entity: &RenderEntity) -> Mat4 {
    entity
        .world_matrix
        .map(|matrix| Mat4::from_cols_array_2d(&matrix))
        .unwrap_or_else(|| {
            Mat4::from_scale_rotation_translation(
                Vec3::from_array(entity.scale),
                Quat::from_array(entity.rotation),
                Vec3::from_array(entity.translation),
            )
        })
}
