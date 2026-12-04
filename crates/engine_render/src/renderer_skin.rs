//! Palette construction and CPU geometry use the same four-weight affine blend as WGSL.
//! CPU work supports exact deformed picking/bounds; vertex deformation remains on the GPU.
use super::{Vertex, transform::entity_matrix};
use engine_assets::{AssetNode, AssetSkin};
use engine_core::RenderEntity;
use glam::{Mat3, Mat4, Vec3};

pub(super) const MAX_SKIN_BINDINGS: usize = 512;
pub(super) const MAX_DEFORMED_VERTICES: usize = 2_000_000;
pub(super) type Palette = [Mat4; engine_assets::MAX_JOINTS];

pub(super) fn palette(
    entity: &RenderEntity,
    nodes: &[AssetNode],
    skins: &[AssetSkin],
) -> Result<Option<Palette>, String> {
    let Some(index) = entity.mesh_node else {
        if entity.skin.is_some() || !skins.is_empty() {
            return Err("Skinned assets require an explicit mesh node and skin binding".into());
        }
        return Ok(None);
    };
    let node = nodes
        .get(index as usize)
        .filter(|n| n.active && n.mesh.is_some())
        .ok_or("Selected mesh node does not contain active geometry")?;
    let Some(binding) = &entity.skin else {
        if node.skin.is_some() {
            return Err("Selected mesh node requires a skin binding".into());
        }
        return Ok(None);
    };
    if node.skin != Some(binding.skin_index as usize) {
        return Err("Runtime skin index does not match the selected source mesh node".into());
    }
    let skin = skins
        .get(binding.skin_index as usize)
        .ok_or("Skin index is outside the asset")?;
    if skin.joints.is_empty()
        || skin.joints.len() > engine_assets::MAX_JOINTS
        || binding.joint_world_matrices.len() != skin.joints.len()
        || skin.inverse_bind_matrices.len() != skin.joints.len()
    {
        return Err(
            "Runtime skin palette must match the complete source joint order and size".into(),
        );
    }
    let inverse_mesh = entity_matrix(entity).inverse();
    if !inverse_mesh.is_finite() {
        return Err("Skinned mesh world matrix must be invertible".into());
    }
    let mut result = [Mat4::IDENTITY; engine_assets::MAX_JOINTS];
    for (index, (world, bind)) in binding
        .joint_world_matrices
        .iter()
        .zip(&skin.inverse_bind_matrices)
        .enumerate()
    {
        let matrix =
            inverse_mesh * Mat4::from_cols_array_2d(world) * Mat4::from_cols_array_2d(bind);
        if !matrix.is_finite() || !matrix.inverse().is_finite() {
            return Err(format!(
                "Skin palette joint {index} is nonfinite or singular"
            ));
        }
        result[index] = matrix;
    }
    Ok(Some(result))
}

pub(super) fn blend(vertex: &Vertex, palette: &Palette) -> Mat4 {
    palette[vertex.joints[0] as usize] * vertex.weights[0]
        + palette[vertex.joints[1] as usize] * vertex.weights[1]
        + palette[vertex.joints[2] as usize] * vertex.weights[2]
        + palette[vertex.joints[3] as usize] * vertex.weights[3]
}

fn validate_linear(skin: Mat4) -> Result<(), String> {
    // Inverse-transpose of the blended linear transform is used in the shader.
    // A collapsed blend has no well-defined surface normal: reject the pose instead
    // of emitting NaNs or silently displaying undeformed/rest geometry.
    let linear = Mat3::from_mat4(skin);
    let determinant = linear.determinant();
    if !skin.is_finite()
        || !determinant.is_finite()
        || determinant.abs() < 1e-12
        || !linear.inverse().is_finite()
    {
        return Err(
            "Skin blend is singular or ill-conditioned (absolute determinant below 1e-12)".into(),
        );
    }
    Ok(())
}

#[inline]
fn deform_local(
    vertex: &Vertex,
    palette: &Palette,
    joint_valid: &mut [u8; engine_assets::MAX_JOINTS],
) -> Result<Vec3, String> {
    // Single-bone vertices avoid the 4-matrix blend and validate each joint's
    // linear inverse at most once across the primitive.
    if vertex.weights[0] == 1.
        && vertex.weights[1] == 0.
        && vertex.weights[2] == 0.
        && vertex.weights[3] == 0.
    {
        let joint = vertex.joints[0] as usize;
        let matrix = palette[joint];
        if joint_valid[joint] == 0 {
            validate_linear(matrix)?;
            joint_valid[joint] = 1;
        }
        return Ok(matrix.transform_point3(vertex.position.into()));
    }
    let skin = blend(vertex, palette);
    validate_linear(skin)?;
    Ok(skin.transform_point3(vertex.position.into()))
}

pub(super) fn positions(
    vertices: &[Vertex],
    palette: Option<&Palette>,
    model: Mat4,
) -> Result<Vec<Vec3>, String> {
    let mut result = Vec::with_capacity(vertices.len());
    let mut joint_valid = [0u8; engine_assets::MAX_JOINTS];
    for vertex in vertices {
        let local = if let Some(palette) = palette {
            deform_local(vertex, palette, &mut joint_valid)?
        } else {
            vertex.position.into()
        };
        let position = model.transform_point3(local);
        if !position.is_finite() {
            return Err("Deformed mesh position is nonfinite".into());
        }
        result.push(position);
    }
    Ok(result)
}

pub(super) fn positions_bounds(
    vertices: &[Vertex],
    palette: Option<&Palette>,
    model: Mat4,
) -> Result<Option<(Vec3, Vec3)>, String> {
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    let mut joint_valid = [0u8; engine_assets::MAX_JOINTS];
    for vertex in vertices {
        let local = if let Some(palette) = palette {
            deform_local(vertex, palette, &mut joint_valid)?
        } else {
            vertex.position.into()
        };
        let position = model.transform_point3(local);
        if !position.is_finite() {
            return Err("Deformed mesh position is nonfinite".into());
        }
        min = min.min(position);
        max = max.max(position);
    }
    Ok(min.is_finite().then_some((min, max)))
}

pub(super) fn validate_skin(
    vertices: &[Vertex],
    palette: &Palette,
    model: Mat4,
) -> Result<(), String> {
    if !model.is_finite() {
        return Err("Deformed mesh position is nonfinite".into());
    }
    let mut joint_valid = [0u8; engine_assets::MAX_JOINTS];
    for vertex in vertices {
        let local = deform_local(vertex, palette, &mut joint_valid)?;
        if !model.transform_point3(local).is_finite() {
            return Err("Deformed mesh position is nonfinite".into());
        }
    }
    Ok(())
}

pub(super) fn bounds(points: impl IntoIterator<Item = Vec3>) -> Option<(Vec3, Vec3)> {
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for point in points {
        min = min.min(point);
        max = max.max(point);
    }
    min.is_finite().then_some((min, max))
}

pub(super) fn ray_triangle(o: Vec3, d: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Option<f32> {
    let edge1 = b - a;
    let edge2 = c - a;
    let h = d.cross(edge2);
    let det = edge1.dot(h);
    if det.abs() < 1e-8 {
        return None;
    }
    let inv = 1. / det;
    let s = o - a;
    let u = inv * s.dot(h);
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = s.cross(edge1);
    let v = inv * d.dot(q);
    if v < 0. || u + v > 1. {
        return None;
    }
    let t = inv * edge2.dot(q);
    if t >= 0. { Some(t) } else { None }
}
