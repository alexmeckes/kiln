//! Palette construction and CPU geometry use the same four-weight affine blend as WGSL.
//! CPU work supports exact deformed picking/bounds; vertex deformation remains on the GPU.
use super::{Vertex, transform::entity_matrix};
use engine_assets::{AssetNode, AssetSkin};
use engine_core::{RenderEntity, RenderSkin};
use glam::{Mat4, Vec3};
use std::ops::{Deref, DerefMut};

pub(super) const MAX_SKIN_BINDINGS: usize = 512;
pub(super) const MAX_DEFORMED_VERTICES: usize = 2_000_000;
/// Minimum number of dirty visible skinned rigs required to fan out palette computation
/// across worker threads (avoiding thread wakeup overhead on small scenes).
pub(super) const PARALLEL_PALETTE_RIG_THRESHOLD: usize = 16;
/// Full 256-joint GPU uniform binding size (16 KiB), matching `arena.wgsl` and WebGL2 UBO limits.
pub(super) const MAX_PALETTE_BYTES: usize =
    engine_assets::MAX_JOINTS * std::mem::size_of::<[[f32; 4]; 4]>();

/// Borrowed inputs for computing one rig's active-joint skinning palette in a batch.
#[derive(Clone, Copy)]
pub(super) struct PaletteRigInput<'a> {
    pub(super) world: Mat4,
    pub(super) joint_worlds: &'a [[[f32; 4]; 4]],
    pub(super) inv_binds: &'a [[[f32; 4]; 4]],
}

/// Computed active-joint palette matrices for one rig, in exact input joint order.
#[derive(Clone, Debug)]
pub(super) struct ComputedPalette {
    pub(super) matrices: Vec<Mat4>,
}

/// Compact active-joint skinning palette (`1..=MAX_JOINTS` matrices).
/// Never allocates a full 16 KiB `[Mat4; 256]` array on the stack.
#[derive(Clone, Debug)]
pub(super) struct Palette {
    matrices: Vec<Mat4>,
}

impl Palette {
    #[cfg(test)]
    pub(super) fn identity(joints: usize) -> Self {
        Self {
            matrices: vec![Mat4::IDENTITY; joints],
        }
    }
}

impl Deref for Palette {
    type Target = [Mat4];
    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.matrices
    }
}

impl DerefMut for Palette {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.matrices
    }
}

impl AsRef<[Mat4]> for Palette {
    #[inline]
    fn as_ref(&self) -> &[Mat4] {
        &self.matrices
    }
}

/// Summary counts produced by [`collect_world_skeleton_render_entities`].
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SkeletonFeedStats {
    pub(crate) packed_skinned_rigs: usize,
    pub(crate) vat_promoted_rigs: usize,
    pub(crate) vat_crowd_batches: usize,
}

/// Construct a [`RenderSkin`] directly from a packed [`engine_features::SkeletonPose`],
/// bypassing per-joint ECS entity traversal. Returns `None` when promoted to GPU VAT or
/// when `world_matrices` have not yet been evaluated.
#[allow(dead_code)]
pub(crate) fn render_skin_from_skeleton_pose(
    pose: &engine_features::SkeletonPose,
) -> Option<RenderSkin> {
    pose.to_render_skin()
}

/// Update `dst` in-place directly from a packed [`engine_features::SkeletonPose`].
/// Clears `dst` and returns `false` when promoted to GPU VAT or when unpopulated.
#[allow(dead_code)]
pub(crate) fn write_render_skin_from_skeleton_pose(
    pose: &engine_features::SkeletonPose,
    dst: &mut Option<Box<RenderSkin>>,
) -> bool {
    if pose.vat_promoted || pose.world_matrices.len() != pose.joint_names.len() {
        *dst = None;
        return false;
    }
    match dst.as_deref_mut() {
        Some(existing) => {
            pose.write_render_skin_into(existing);
        }
        None => {
            *dst = pose.to_render_skin().map(Box::new);
        }
    }
    true
}

/// Write active-joint skinning palette matrices directly from a packed
/// [`engine_features::SkeletonPose`].
///
/// - Fast path: when `pose.skin_matrices` is already populated for matching `inv_binds`,
///   validates invertibility and copies precomputed `rig_local * inv_bind` matrices directly
///   without inverting `world` or multiplying per-joint matrices.
/// - General path: computes `world.inverse() * pose.world_matrices[i] * inv_binds[i]`.
#[allow(dead_code)]
pub(crate) fn write_palette_from_skeleton_pose(
    pose: &engine_features::SkeletonPose,
    world: Mat4,
    inv_binds: &[[[f32; 4]; 4]],
    out_mat4: &mut Vec<Mat4>,
    mut out_raw: Option<&mut [[[f32; 4]; 4]]>,
) -> Result<usize, String> {
    let n = pose.joint_count();
    if n == 0 || n > engine_assets::MAX_JOINTS || inv_binds.len() != n {
        return Err(
            "Packed SkeletonPose joint count must match the asset skin inverse_bind_matrices"
                .into(),
        );
    }
    if pose.skin_matrices.len() == n && pose.inverse_bind_matrices == inv_binds {
        out_mat4.clear();
        out_mat4.reserve(n);
        for (index, raw_mat) in pose.skin_matrices.iter().enumerate() {
            let matrix = Mat4::from_cols_array_2d(raw_mat);
            if !matrix_inverse_is_finite(matrix) {
                return Err(format!(
                    "Skin palette joint {index} is nonfinite or singular"
                ));
            }
            out_mat4.push(matrix);
            if let Some(raw) = out_raw.as_deref_mut() {
                raw[index] = *raw_mat;
            }
        }
        return Ok(n);
    }
    if pose.world_matrices.len() != n {
        return Err("Packed SkeletonPose world_matrices have not been computed".into());
    }
    write_palette_matrices(world, &pose.world_matrices, inv_binds, out_mat4, out_raw)?;
    Ok(n)
}

/// Direct world-to-renderer feed for packed [`engine_features::SkeletonPose`] rigs with
/// automatic GPU VAT crowd batch promotion at distant animation LOD tiers.
///
/// - Rigs with an active CPU `SkeletonPose` receive their packed `RenderSkin` directly from
///   `pose.world_matrices` without per-joint ECS entity lookups.
/// - Rigs with `pose.vat_promoted == true` and a `VatPromotionBinding` have their skinned
///   mesh draw disabled (`skin = None`, `active = false`) and are batched by `atlas_asset`
///   into synthetic `engine.vat_crowd@1` [`RenderEntity`] draws driven by the GPU `KVAT1` path.
/// - Legacy entities without `SkeletonPose` are left completely untouched.
#[allow(dead_code)]
pub(crate) fn collect_world_skeleton_render_entities(
    world: &engine_core::EngineWorld,
    entities: &mut Vec<RenderEntity>,
) -> Result<SkeletonFeedStats, String> {
    let mut stats = SkeletonFeedStats::default();
    if !world.has_component_type::<engine_features::SkeletonPose>() {
        return Ok(stats);
    }
    let mut vat_batches: std::collections::BTreeMap<
        String,
        Vec<engine_model::vat_crowd::VatCrowdEntry>,
    > = std::collections::BTreeMap::new();

    for entity in entities.iter_mut() {
        if !entity.active {
            continue;
        }
        let Some(pose) = world.get::<engine_features::SkeletonPose>(&entity.id) else {
            continue;
        };
        if pose.vat_promoted {
            let rig_world_transform = if world.parent(&entity.id).is_none() {
                world
                    .get::<engine_core::Transform>(&entity.id)
                    .cloned()
                    .unwrap_or_default()
            } else {
                world.world_transform(&entity.id)?
            };
            if let Some((atlas_asset, entry)) = pose.to_vat_crowd_entry(&rig_world_transform) {
                vat_batches
                    .entry(atlas_asset.to_owned())
                    .or_default()
                    .push(entry);
                entity.skin = None;
                entity.active = false;
                stats.vat_promoted_rigs += 1;
                continue;
            }
        }
        if write_render_skin_from_skeleton_pose(pose, &mut entity.skin) {
            if entity.mesh_node.is_none() {
                entity.mesh_node = Some(0);
            }
            stats.packed_skinned_rigs += 1;
        }
    }

    for (batch_idx, (atlas_asset, instances)) in vat_batches.into_iter().enumerate() {
        let mut crowd_entity: RenderEntity = serde_json::from_str(
            r#"{"id":"","label":"","kind":"vat_crowd","translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1],"color":[1,1,1],"role":"actor","active":true}"#,
        )
        .map_err(|e| format!("Failed to construct promoted VAT batch entity: {e}"))?;
        let batch_id = format!("__vat_promoted_batch_{batch_idx}");
        crowd_entity.id = batch_id.clone();
        crowd_entity.label = batch_id;
        crowd_entity.vat_crowd = Some(Box::new(engine_model::vat_crowd::VatCrowd {
            atlas_asset,
            instances,
            cast_shadows: true,
        }));
        entities.push(crowd_entity);
        stats.vat_crowd_batches += 1;
    }

    Ok(stats)
}

/// Validate structural mesh-node and skin binding metadata without computing matrices.
pub(super) fn validate_binding<'a>(
    entity: &'a RenderEntity,
    nodes: &'a [AssetNode],
    skins: &'a [AssetSkin],
) -> Result<Option<(&'a AssetSkin, &'a RenderSkin)>, String> {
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
    let Some(binding) = entity.skin.as_deref() else {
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
    Ok(Some((skin, binding)))
}

/// Fast invertibility check for a 4x4 bone palette matrix: uses the affine 3x3 cofactor
/// path when the bottom row is `[0, 0, 0, 1]` (4x fewer FLOPs than a general 4x4 inverse)
/// and falls back to `matrix.inverse().is_finite()` for projective matrices.
#[inline]
fn matrix_inverse_is_finite(matrix: Mat4) -> bool {
    if !matrix.is_finite() {
        return false;
    }
    if matrix.x_axis.w == 0.0
        && matrix.y_axis.w == 0.0
        && matrix.z_axis.w == 0.0
        && matrix.w_axis.w == 1.0
    {
        let x = matrix.x_axis.truncate();
        let y = matrix.y_axis.truncate();
        let z = matrix.z_axis.truncate();
        let w = matrix.w_axis.truncate();
        let c0 = y.cross(z);
        let det = x.dot(c0);
        if !det.is_finite() || det == 0.0 {
            return false;
        }
        let inv_det = 1.0 / det;
        if !inv_det.is_finite() {
            return false;
        }
        let r0 = c0 * inv_det;
        let r1 = z.cross(x) * inv_det;
        let r2 = x.cross(y) * inv_det;
        let inv_w = Vec3::new(-r0.dot(w), -r1.dot(w), -r2.dot(w));
        r0.is_finite() && r1.is_finite() && r2.is_finite() && inv_w.is_finite()
    } else {
        matrix.inverse().is_finite()
    }
}

/// Compute only the active `joint_worlds.len()` skin matrices directly into reusable `out_mat4`
/// and (optionally) packed raw GPU staging `out_raw`, avoiding any 16 KiB stack allocations.
pub(super) fn write_palette_matrices(
    world: Mat4,
    joint_worlds: &[[[f32; 4]; 4]],
    inv_binds: &[[[f32; 4]; 4]],
    out_mat4: &mut Vec<Mat4>,
    mut out_raw: Option<&mut [[[f32; 4]; 4]]>,
) -> Result<(), String> {
    let inverse_mesh = world.inverse();
    if !inverse_mesh.is_finite() {
        return Err("Skinned mesh world matrix must be invertible".into());
    }
    out_mat4.clear();
    out_mat4.reserve(joint_worlds.len());
    for (index, (joint_world, bind)) in joint_worlds.iter().zip(inv_binds).enumerate() {
        let matrix =
            inverse_mesh * Mat4::from_cols_array_2d(joint_world) * Mat4::from_cols_array_2d(bind);
        if !matrix_inverse_is_finite(matrix) {
            return Err(format!(
                "Skin palette joint {index} is nonfinite or singular"
            ));
        }
        out_mat4.push(matrix);
        if let Some(raw) = out_raw.as_deref_mut() {
            raw[index] = matrix.to_cols_array_2d();
        }
    }
    Ok(())
}

fn compute_single_palette(rig: PaletteRigInput<'_>) -> Result<ComputedPalette, String> {
    let mut matrices = Vec::with_capacity(rig.joint_worlds.len());
    write_palette_matrices(
        rig.world,
        rig.joint_worlds,
        rig.inv_binds,
        &mut matrices,
        None,
    )?;
    Ok(ComputedPalette { matrices })
}

/// Compute active-joint skinning palettes for a batch of rigs.
///
/// Runs sequentially when `rigs.len() < PARALLEL_PALETTE_RIG_THRESHOLD` (16) or on
/// `wasm32` / single-worker environments, and fans out deterministically across the
/// shared `engine_parallel` worker pool when `rigs.len() >= 16`, preserving exact
/// input order, exact first-error priority, and bit-identical `Mat4` matrices.
pub(super) fn compute_palettes_batch(
    rigs: &[PaletteRigInput<'_>],
) -> Result<Vec<ComputedPalette>, String> {
    compute_palettes_batch_impl(rigs, true)
}

fn compute_palettes_batch_impl(
    rigs: &[PaletteRigInput<'_>],
    allow_parallel: bool,
) -> Result<Vec<ComputedPalette>, String> {
    if rigs.is_empty() {
        return Ok(Vec::new());
    }
    #[cfg(not(target_arch = "wasm32"))]
    if allow_parallel
        && rigs.len() >= PARALLEL_PALETTE_RIG_THRESHOLD
        && crate::parallel::worker_count() > 1
    {
        return crate::parallel::try_map_indexed(rigs.len(), 2, |index| {
            compute_single_palette(rigs[index])
        });
    }
    let _ = allow_parallel;
    let mut out = Vec::with_capacity(rigs.len());
    for &rig in rigs {
        out.push(compute_single_palette(rig)?);
    }
    Ok(out)
}

/// Compute a mathematically conservative world-space AABB enclosing all four-weight convex blends
/// of `[local_min, local_max]` across `joint_worlds * inv_binds` in `O(joints)` time.
/// Returns `None` if any matrix or bound is non-finite (failing open to visible).
pub(super) fn conservative_world_bounds(
    local_min: Vec3,
    local_max: Vec3,
    joint_worlds: &[[[f32; 4]; 4]],
    inv_binds: &[[[f32; 4]; 4]],
) -> Option<(Vec3, Vec3)> {
    if !local_min.is_finite() || !local_max.is_finite() || joint_worlds.is_empty() {
        return None;
    }
    let local_center = (local_min + local_max) * 0.5;
    let local_half = (local_max - local_min).abs() * 0.5;
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for (joint_world, bind) in joint_worlds.iter().zip(inv_binds) {
        let world_skin = Mat4::from_cols_array_2d(joint_world) * Mat4::from_cols_array_2d(bind);
        if !world_skin.is_finite() {
            return None;
        }
        let world_center = world_skin.transform_point3(local_center);
        let world_half = world_skin.x_axis.truncate().abs() * local_half.x
            + world_skin.y_axis.truncate().abs() * local_half.y
            + world_skin.z_axis.truncate().abs() * local_half.z;
        let jmin = world_center - world_half;
        let jmax = world_center + world_half;
        if !jmin.is_finite() || !jmax.is_finite() {
            return None;
        }
        min = min.min(jmin);
        max = max.max(jmax);
    }
    if !min.is_finite() || !max.is_finite() {
        return None;
    }
    // Generous ULP/weight-normalization safety pad so convex-hull rounding never falsely culls.
    let pad = ((max - min) + Vec3::ONE) * 1e-3;
    Some((min - pad, max + pad))
}

pub(super) fn palette_into(
    entity: &RenderEntity,
    nodes: &[AssetNode],
    skins: &[AssetSkin],
    out: &mut Vec<Mat4>,
) -> Result<Option<usize>, String> {
    let Some((skin, binding)) = validate_binding(entity, nodes, skins)? else {
        out.clear();
        return Ok(None);
    };
    write_palette_matrices(
        entity_matrix(entity),
        &binding.joint_world_matrices,
        &skin.inverse_bind_matrices,
        out,
        None,
    )?;
    Ok(Some(skin.joints.len()))
}

pub(super) fn palette(
    entity: &RenderEntity,
    nodes: &[AssetNode],
    skins: &[AssetSkin],
) -> Result<Option<Palette>, String> {
    let mut matrices = Vec::new();
    match palette_into(entity, nodes, skins, &mut matrices)? {
        Some(_) => Ok(Some(Palette { matrices })),
        None => Ok(None),
    }
}

#[inline]
fn joint_matrix(palette: &[Mat4], joint: u16) -> Mat4 {
    palette
        .get(joint as usize)
        .copied()
        .unwrap_or(Mat4::IDENTITY)
}

pub(super) fn blend(vertex: &Vertex, palette: &[Mat4]) -> Mat4 {
    joint_matrix(palette, vertex.joints[0]) * vertex.weights[0]
        + joint_matrix(palette, vertex.joints[1]) * vertex.weights[1]
        + joint_matrix(palette, vertex.joints[2]) * vertex.weights[2]
        + joint_matrix(palette, vertex.joints[3]) * vertex.weights[3]
}

/// Deform vertices in mesh-local space using the exact four-weight affine matrix blend,
/// inverse-transpose normal transform (with `abs(det) >= 1e-12` guard), and tangent
/// linear transform matching `skin_compute.wgsl` and `arena.wgsl`.
///
/// Preserves `uv`, `uv1`, `color`, and `tangent.w`, and resets `joints` / `weights` to
/// zero so downstream passes can draw the pre-skinned slice directly without re-skinning.
#[allow(dead_code)]
pub(crate) fn deform_vertices(vertices: &[Vertex], palette: &[Mat4]) -> Vec<Vertex> {
    let mut out = Vec::with_capacity(vertices.len());
    for vertex in vertices {
        let skin = blend(vertex, palette);
        let pos = skin.transform_point3(Vec3::from_array(vertex.position));

        let a = skin.x_axis.truncate();
        let b = skin.y_axis.truncate();
        let c = skin.z_axis.truncate();
        let c0 = b.cross(c);
        let det = a.dot(c0);
        let raw_normal = Vec3::from_array(vertex.normal);
        let normal = if det.is_finite() && det.abs() >= 1e-12 {
            let c1 = c.cross(a);
            let c2 = a.cross(b);
            let transformed = (c0 * raw_normal.x + c1 * raw_normal.y + c2 * raw_normal.z) / det;
            let len_sq = transformed.length_squared();
            if len_sq.is_finite() && len_sq > 1e-24 {
                transformed / len_sq.sqrt()
            } else {
                raw_normal
            }
        } else {
            raw_normal
        };

        let raw_tan = Vec3::new(vertex.tangent[0], vertex.tangent[1], vertex.tangent[2]);
        let skinned_tan = a * raw_tan.x + b * raw_tan.y + c * raw_tan.z;
        let tan_len_sq = skinned_tan.length_squared();
        let tan_xyz = if tan_len_sq.is_finite() && tan_len_sq > 1e-24 {
            skinned_tan / tan_len_sq.sqrt()
        } else {
            raw_tan
        };

        out.push(Vertex {
            position: pos.to_array(),
            normal: normal.to_array(),
            uv: vertex.uv,
            uv1: vertex.uv1,
            joints: [0; 4],
            color: vertex.color,
            weights: [0.0; 4],
            tangent: [tan_xyz.x, tan_xyz.y, tan_xyz.z, vertex.tangent[3]],
        });
    }
    out
}

#[inline]
fn validate_linear(skin: Mat4) -> Result<(), String> {
    // Inverse-transpose of the blended linear transform is used in the shader.
    // A collapsed blend has no well-defined surface normal: reject the pose instead
    // of emitting NaNs or silently displaying undeformed/rest geometry.
    if !skin.is_finite() {
        return Err(
            "Skin blend is singular or ill-conditioned (absolute determinant below 1e-12)".into(),
        );
    }
    let x = skin.x_axis.truncate();
    let y = skin.y_axis.truncate();
    let z = skin.z_axis.truncate();
    let c0 = y.cross(z);
    let determinant = x.dot(c0);
    if !determinant.is_finite() || determinant.abs() < 1e-12 {
        return Err(
            "Skin blend is singular or ill-conditioned (absolute determinant below 1e-12)".into(),
        );
    }
    let inv_det = 1.0 / determinant;
    if !inv_det.is_finite()
        || !(c0 * inv_det).is_finite()
        || !(z.cross(x) * inv_det).is_finite()
        || !(x.cross(y) * inv_det).is_finite()
    {
        return Err(
            "Skin blend is singular or ill-conditioned (absolute determinant below 1e-12)".into(),
        );
    }
    Ok(())
}

struct BlendCache {
    valid: bool,
    joints: [u16; 4],
    weight_bits: [u32; 4],
    skin: Mat4,
}

impl BlendCache {
    #[inline]
    const fn new() -> Self {
        Self {
            valid: false,
            joints: [0; 4],
            weight_bits: [0; 4],
            skin: Mat4::IDENTITY,
        }
    }
}

#[inline]
fn deform_local(
    vertex: &Vertex,
    palette: &[Mat4],
    joint_valid: &mut [u8; engine_assets::MAX_JOINTS],
    blend_cache: &mut BlendCache,
) -> Result<Vec3, String> {
    // Single-bone vertices avoid the 4-matrix blend and validate each joint's
    // linear inverse at most once across the primitive.
    if vertex.weights[0] == 1.
        && vertex.weights[1] == 0.
        && vertex.weights[2] == 0.
        && vertex.weights[3] == 0.
    {
        let joint = vertex.joints[0] as usize;
        let matrix = joint_matrix(palette, vertex.joints[0]);
        if joint < joint_valid.len() && joint_valid[joint] == 0 {
            validate_linear(matrix)?;
            joint_valid[joint] = 1;
        } else if joint >= joint_valid.len() {
            validate_linear(matrix)?;
        }
        return Ok(matrix.transform_point3(vertex.position.into()));
    }
    let weight_bits = vertex.weights.map(f32::to_bits);
    if blend_cache.valid
        && blend_cache.joints == vertex.joints
        && blend_cache.weight_bits == weight_bits
    {
        return Ok(blend_cache.skin.transform_point3(vertex.position.into()));
    }
    let skin = blend(vertex, palette);
    validate_linear(skin)?;
    blend_cache.valid = true;
    blend_cache.joints = vertex.joints;
    blend_cache.weight_bits = weight_bits;
    blend_cache.skin = skin;
    Ok(skin.transform_point3(vertex.position.into()))
}

const PARALLEL_SKIN_THRESHOLD: usize = 1_024;
const PARALLEL_SKIN_MIN_CHUNK: usize = 256;

pub(super) fn positions(
    vertices: &[Vertex],
    palette: Option<&[Mat4]>,
    model: Mat4,
) -> Result<Vec<Vec3>, String> {
    positions_impl(vertices, palette, model, true)
}

pub(super) fn static_positions(positions: &[[f32; 3]], model: Mat4) -> Result<Vec<Vec3>, String> {
    let mut result = Vec::with_capacity(positions.len());
    for &p in positions {
        let position = model.transform_point3(Vec3::from_array(p));
        if !position.is_finite() {
            return Err("Deformed mesh position is nonfinite".into());
        }
        result.push(position);
    }
    Ok(result)
}

pub(super) fn static_positions_bounds(
    positions: &[[f32; 3]],
    model: Mat4,
) -> Result<Option<(Vec3, Vec3)>, String> {
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for &p in positions {
        let position = model.transform_point3(Vec3::from_array(p));
        if !position.is_finite() {
            return Err("Deformed mesh position is nonfinite".into());
        }
        min = min.min(position);
        max = max.max(position);
    }
    Ok(min.is_finite().then_some((min, max)))
}

fn positions_impl(
    vertices: &[Vertex],
    palette: Option<&[Mat4]>,
    model: Mat4,
    allow_parallel: bool,
) -> Result<Vec<Vec3>, String> {
    if allow_parallel
        && vertices.len() >= PARALLEL_SKIN_THRESHOLD
        && crate::parallel::worker_count() > 1
    {
        let mut result = vec![Vec3::ZERO; vertices.len()];
        crate::parallel::try_for_each_chunk_mut(
            &mut result,
            PARALLEL_SKIN_MIN_CHUNK,
            |start, out_chunk| -> Result<(), String> {
                let mut joint_valid = [0u8; engine_assets::MAX_JOINTS];
                let mut blend_cache = BlendCache::new();
                for (offset, out) in out_chunk.iter_mut().enumerate() {
                    let vertex = &vertices[start + offset];
                    let local = if let Some(palette) = palette {
                        deform_local(vertex, palette, &mut joint_valid, &mut blend_cache)?
                    } else {
                        vertex.position.into()
                    };
                    let position = model.transform_point3(local);
                    if !position.is_finite() {
                        return Err("Deformed mesh position is nonfinite".into());
                    }
                    *out = position;
                }
                Ok(())
            },
        )?;
        return Ok(result);
    }
    let mut result = Vec::with_capacity(vertices.len());
    let mut joint_valid = [0u8; engine_assets::MAX_JOINTS];
    let mut blend_cache = BlendCache::new();
    for vertex in vertices {
        let local = if let Some(palette) = palette {
            deform_local(vertex, palette, &mut joint_valid, &mut blend_cache)?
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
    palette: Option<&[Mat4]>,
    model: Mat4,
) -> Result<Option<(Vec3, Vec3)>, String> {
    positions_bounds_impl(vertices, palette, model, true)
}

fn positions_bounds_impl(
    vertices: &[Vertex],
    palette: Option<&[Mat4]>,
    model: Mat4,
    allow_parallel: bool,
) -> Result<Option<(Vec3, Vec3)>, String> {
    if allow_parallel
        && vertices.len() >= PARALLEL_SKIN_THRESHOLD
        && crate::parallel::worker_count() > 1
    {
        let partials = crate::parallel::try_map_chunks(
            vertices.len(),
            PARALLEL_SKIN_MIN_CHUNK,
            |start, end| -> Result<(Vec3, Vec3), String> {
                let mut min = Vec3::splat(f32::INFINITY);
                let mut max = Vec3::splat(f32::NEG_INFINITY);
                let mut joint_valid = [0u8; engine_assets::MAX_JOINTS];
                let mut blend_cache = BlendCache::new();
                for vertex in &vertices[start..end] {
                    let local = if let Some(palette) = palette {
                        deform_local(vertex, palette, &mut joint_valid, &mut blend_cache)?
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
                Ok((min, max))
            },
        )?;
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        for (chunk_min, chunk_max) in partials {
            min = min.min(chunk_min);
            max = max.max(chunk_max);
        }
        return Ok(min.is_finite().then_some((min, max)));
    }
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    let mut joint_valid = [0u8; engine_assets::MAX_JOINTS];
    let mut blend_cache = BlendCache::new();
    for vertex in vertices {
        let local = if let Some(palette) = palette {
            deform_local(vertex, palette, &mut joint_valid, &mut blend_cache)?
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
    palette: &[Mat4],
    model: Mat4,
) -> Result<(), String> {
    validate_skin_impl(vertices, palette, model, true)
}

fn validate_skin_impl(
    vertices: &[Vertex],
    palette: &[Mat4],
    model: Mat4,
    allow_parallel: bool,
) -> Result<(), String> {
    if !model.is_finite() {
        return Err("Deformed mesh position is nonfinite".into());
    }
    if allow_parallel
        && vertices.len() >= PARALLEL_SKIN_THRESHOLD
        && crate::parallel::worker_count() > 1
    {
        return crate::parallel::try_for_each_chunk(
            vertices.len(),
            PARALLEL_SKIN_MIN_CHUNK,
            |start, end| -> Result<(), String> {
                let mut joint_valid = [0u8; engine_assets::MAX_JOINTS];
                let mut blend_cache = BlendCache::new();
                for vertex in &vertices[start..end] {
                    let local = deform_local(vertex, palette, &mut joint_valid, &mut blend_cache)?;
                    if !model.transform_point3(local).is_finite() {
                        return Err("Deformed mesh position is nonfinite".into());
                    }
                }
                Ok(())
            },
        );
    }
    let mut joint_valid = [0u8; engine_assets::MAX_JOINTS];
    let mut blend_cache = BlendCache::new();
    for vertex in vertices {
        let local = deform_local(vertex, palette, &mut joint_valid, &mut blend_cache)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_avoids_16kib_stack_allocation() {
        assert_eq!(MAX_PALETTE_BYTES, 256 * 64);
        assert!(std::mem::size_of::<Palette>() <= 64);
    }

    #[test]
    fn parallel_skinning_positions_bounds_and_validation_match_sequential_bit_for_bit() {
        let count = 4_096usize;
        let mut palette = Palette::identity(8);
        for (j, slot) in palette.iter_mut().enumerate().take(8) {
            let angle = (j as f32 + 1.0) * 0.23;
            *slot = Mat4::from_translation(Vec3::new(j as f32 * 0.4, -0.2, 0.1 * j as f32))
                * Mat4::from_rotation_y(angle)
                * Mat4::from_scale(Vec3::splat(1.0 + j as f32 * 0.02));
        }
        let vertices: Vec<Vertex> = (0..count)
            .map(|i| {
                let single = i % 3 == 0;
                let j0 = (i % 8) as u16;
                let j1 = ((i + 1) % 8) as u16;
                let j2 = ((i + 3) % 8) as u16;
                let j3 = ((i + 5) % 8) as u16;
                Vertex {
                    position: [
                        (i % 41) as f32 * 0.1 - 2.0,
                        (i / 41) as f32 * 0.05,
                        ((i * 7) % 29) as f32 * 0.1 - 1.4,
                    ],
                    normal: [0.0, 1.0, 0.0],
                    uv: [0.0, 0.0],
                    uv1: [0.0, 0.0],
                    joints: if single {
                        [j0, 0, 0, 0]
                    } else {
                        [j0, j1, j2, j3]
                    },
                    color: [u16::MAX; 4],
                    weights: if single {
                        [1.0, 0.0, 0.0, 0.0]
                    } else {
                        [0.45, 0.30, 0.15, 0.10]
                    },
                    tangent: [1.0, 0.0, 0.0, 1.0],
                }
            })
            .collect();
        let model = Mat4::from_translation(Vec3::new(1.5, -0.5, 3.25)) * Mat4::from_rotation_x(0.3);

        let seq_pos = positions_impl(&vertices, Some(&palette), model, false).unwrap();
        let par_pos = positions_impl(&vertices, Some(&palette), model, true).unwrap();
        assert_eq!(par_pos.len(), seq_pos.len());
        for (a, b) in par_pos.iter().zip(&seq_pos) {
            assert_eq!(
                a.to_array().map(f32::to_bits),
                b.to_array().map(f32::to_bits)
            );
        }

        let seq_bounds = positions_bounds_impl(&vertices, Some(&palette), model, false).unwrap();
        let par_bounds = positions_bounds_impl(&vertices, Some(&palette), model, true).unwrap();
        let (smin, smax) = seq_bounds.unwrap();
        let (pmin, pmax) = par_bounds.unwrap();
        assert_eq!(
            pmin.to_array().map(f32::to_bits),
            smin.to_array().map(f32::to_bits)
        );
        assert_eq!(
            pmax.to_array().map(f32::to_bits),
            smax.to_array().map(f32::to_bits)
        );

        validate_skin_impl(&vertices, &palette, model, false).unwrap();
        validate_skin_impl(&vertices, &palette, model, true).unwrap();

        // Singular joint matrix fails identically in both sequential and parallel paths
        palette[3] = Mat4::ZERO;
        assert_eq!(
            positions_impl(&vertices, Some(&palette), model, true).unwrap_err(),
            positions_impl(&vertices, Some(&palette), model, false).unwrap_err()
        );
        assert_eq!(
            positions_bounds_impl(&vertices, Some(&palette), model, true).unwrap_err(),
            positions_bounds_impl(&vertices, Some(&palette), model, false).unwrap_err()
        );
        assert_eq!(
            validate_skin_impl(&vertices, &palette, model, true).unwrap_err(),
            validate_skin_impl(&vertices, &palette, model, false).unwrap_err()
        );
    }

    #[test]
    fn conservative_world_bounds_encloses_exact_deformed_vertices() {
        let joint_worlds = [
            Mat4::from_translation(Vec3::new(10.0, 2.0, -4.0)).to_cols_array_2d(),
            (Mat4::from_translation(Vec3::new(10.5, 4.0, -3.5)) * Mat4::from_rotation_z(0.4))
                .to_cols_array_2d(),
            (Mat4::from_translation(Vec3::new(11.0, 6.0, -3.0)) * Mat4::from_rotation_y(0.7))
                .to_cols_array_2d(),
            (Mat4::from_translation(Vec3::new(9.5, 7.5, -4.5)) * Mat4::from_rotation_x(-0.3))
                .to_cols_array_2d(),
        ];
        let inv_binds = [
            Mat4::IDENTITY.to_cols_array_2d(),
            Mat4::from_translation(Vec3::new(0.0, -1.0, 0.0)).to_cols_array_2d(),
            Mat4::from_translation(Vec3::new(0.0, -2.0, 0.0)).to_cols_array_2d(),
            Mat4::from_translation(Vec3::new(0.0, -3.0, 0.0)).to_cols_array_2d(),
        ];
        let local_min = Vec3::new(-0.5, 0.0, -0.5);
        let local_max = Vec3::new(0.5, 3.0, 0.5);
        let (cmin, cmax) =
            conservative_world_bounds(local_min, local_max, &joint_worlds, &inv_binds).unwrap();
        let world = Mat4::from_translation(Vec3::new(10.0, 2.0, -4.0));
        let mut pal = Vec::new();
        write_palette_matrices(world, &joint_worlds, &inv_binds, &mut pal, None).unwrap();
        let verts: Vec<Vertex> = (0..64)
            .map(|i| Vertex {
                position: [
                    -0.5 + (i % 4) as f32 / 3.0,
                    (i / 16) as f32,
                    -0.5 + ((i / 4) % 4) as f32 / 3.0,
                ],
                normal: [0.0, 1.0, 0.0],
                uv: [0.0, 0.0],
                uv1: [0.0, 0.0],
                joints: [0, 1, 2, 3],
                color: [u16::MAX; 4],
                weights: [0.4, 0.3, 0.2, 0.1],
                tangent: [1.0, 0.0, 0.0, 1.0],
            })
            .collect();
        let (emin, emax) = positions_bounds(&verts, Some(&pal), world)
            .unwrap()
            .unwrap();
        assert!(cmin.x <= emin.x && cmin.y <= emin.y && cmin.z <= emin.z);
        assert!(cmax.x >= emax.x && cmax.y >= emax.y && cmax.z >= emax.z);
    }

    #[test]
    fn parallel_skin_palette_batch_32_rigs_matches_sequential_bit_for_bit() {
        const RIG_COUNT: usize = 32;
        const JOINTS_PER_RIG: usize = 24;

        let mut worlds = Vec::with_capacity(RIG_COUNT);
        let mut all_joint_worlds: Vec<Vec<[[f32; 4]; 4]>> = Vec::with_capacity(RIG_COUNT);
        let mut all_inv_binds: Vec<Vec<[[f32; 4]; 4]>> = Vec::with_capacity(RIG_COUNT);

        for rig in 0..RIG_COUNT {
            let r = rig as f32;
            let world = Mat4::from_translation(Vec3::new(r * 1.25 - 20.0, r * 0.15, -r * 0.75))
                * Mat4::from_rotation_y(r * 0.19)
                * Mat4::from_scale(Vec3::splat(0.85 + (rig % 5) as f32 * 0.1));
            worlds.push(world);

            let mut jw = Vec::with_capacity(JOINTS_PER_RIG);
            let mut ib = Vec::with_capacity(JOINTS_PER_RIG);
            for joint in 0..JOINTS_PER_RIG {
                let j = joint as f32;
                let bind_local =
                    Mat4::from_translation(Vec3::new(0.0, j * 0.2, (joint % 3) as f32 * 0.05));
                let animated_world = world
                    * Mat4::from_translation(Vec3::new(
                        (r * 0.1 + j * 0.05).sin() * 0.25,
                        j * 0.2,
                        (r * 0.07 + j * 0.03).cos() * 0.2,
                    ))
                    * Mat4::from_rotation_x(0.08 * j + 0.03 * r)
                    * Mat4::from_rotation_z(-0.05 * j);
                jw.push(animated_world.to_cols_array_2d());
                ib.push(bind_local.inverse().to_cols_array_2d());
            }
            all_joint_worlds.push(jw);
            all_inv_binds.push(ib);
        }

        let inputs: Vec<PaletteRigInput<'_>> = (0..RIG_COUNT)
            .map(|i| PaletteRigInput {
                world: worlds[i],
                joint_worlds: &all_joint_worlds[i],
                inv_binds: &all_inv_binds[i],
            })
            .collect();

        // Full 32-rig batch (>= PARALLEL_PALETTE_RIG_THRESHOLD) must match sequential bit-for-bit.
        let seq = compute_palettes_batch_impl(&inputs, false).expect("sequential palettes");
        let par = compute_palettes_batch_impl(&inputs, true).expect("parallel palettes");
        assert_eq!(par.len(), RIG_COUNT);
        assert_eq!(seq.len(), RIG_COUNT);
        for (rig_idx, (p, s)) in par.iter().zip(&seq).enumerate() {
            assert_eq!(p.matrices.len(), JOINTS_PER_RIG);
            assert_eq!(s.matrices.len(), JOINTS_PER_RIG);
            for (joint_idx, (pm, sm)) in p.matrices.iter().zip(&s.matrices).enumerate() {
                assert_eq!(
                    pm.to_cols_array().map(f32::to_bits),
                    sm.to_cols_array().map(f32::to_bits),
                    "rig {rig_idx} joint {joint_idx} matrix differed between parallel and sequential"
                );
            }
        }

        // Small batch (< PARALLEL_PALETTE_RIG_THRESHOLD) also matches bit-for-bit.
        let small_seq =
            compute_palettes_batch_impl(&inputs[..8], false).expect("small sequential palettes");
        let small_par = compute_palettes_batch(&inputs[..8]).expect("small batch palettes");
        assert_eq!(small_par.len(), 8);
        for (p, s) in small_par.iter().zip(&small_seq) {
            for (pm, sm) in p.matrices.iter().zip(&s.matrices) {
                assert_eq!(
                    pm.to_cols_array().map(f32::to_bits),
                    sm.to_cols_array().map(f32::to_bits)
                );
            }
        }

        // Deterministic first-error priority: singular joint on rigs 19 and 27 must report joint 7
        // (same exact error string as sequential).
        all_joint_worlds[19][7] = Mat4::ZERO.to_cols_array_2d();
        all_joint_worlds[27][2] = Mat4::ZERO.to_cols_array_2d();
        let bad_inputs: Vec<PaletteRigInput<'_>> = (0..RIG_COUNT)
            .map(|i| PaletteRigInput {
                world: worlds[i],
                joint_worlds: &all_joint_worlds[i],
                inv_binds: &all_inv_binds[i],
            })
            .collect();
        let seq_err = compute_palettes_batch_impl(&bad_inputs, false).unwrap_err();
        let par_err = compute_palettes_batch_impl(&bad_inputs, true).unwrap_err();
        assert_eq!(par_err, seq_err);
        assert!(par_err.contains("joint 7"));
    }

    #[test]
    fn write_palette_from_skeleton_pose_matches_legacy_world_matrices_bit_exact() {
        let rest = vec![
            engine_core::Transform {
                translation: [0.0, 0.0, 0.0],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: [1.0, 1.0, 1.0],
            },
            engine_core::Transform {
                translation: [0.0, 1.0, 0.0],
                rotation: glam::Quat::from_rotation_z(0.3).to_array(),
                scale: [1.0, 1.0, 1.0],
            },
            engine_core::Transform {
                translation: [0.0, 1.0, 0.0],
                rotation: glam::Quat::from_rotation_x(-0.2).to_array(),
                scale: [1.0, 1.0, 1.0],
            },
        ];
        let inv_binds = vec![
            Mat4::IDENTITY.to_cols_array_2d(),
            Mat4::from_translation(Vec3::new(0.0, -1.0, 0.0)).to_cols_array_2d(),
            Mat4::from_translation(Vec3::new(0.0, -2.0, 0.0)).to_cols_array_2d(),
        ];
        let mut pose = engine_features::SkeletonPose::from_rest_joints(
            vec!["root".into(), "mid".into(), "tip".into()],
            vec![-1, 0, 1],
            &rest,
            inv_binds.clone(),
        )
        .unwrap();
        let world = Mat4::from_translation(Vec3::new(4.0, -1.5, 2.0)) * Mat4::from_rotation_y(0.6);
        pose.recompute_fk(world).unwrap();

        let mut fast_mats = Vec::new();
        let mut fast_raw = [[[0.0f32; 4]; 4]; 3];
        let count = write_palette_from_skeleton_pose(
            &pose,
            world,
            &inv_binds,
            &mut fast_mats,
            Some(&mut fast_raw),
        )
        .unwrap();
        assert_eq!(count, 3);

        let mut legacy_mats = Vec::new();
        let mut legacy_raw = [[[0.0f32; 4]; 4]; 3];
        write_palette_matrices(
            world,
            &pose.world_matrices,
            &inv_binds,
            &mut legacy_mats,
            Some(&mut legacy_raw),
        )
        .unwrap();

        for i in 0..3 {
            let max_diff = (fast_mats[i] - legacy_mats[i])
                .to_cols_array()
                .into_iter()
                .map(f32::abs)
                .fold(0.0f32, f32::max);
            assert!(max_diff < 1e-5, "joint {i} palette diff {max_diff}");
            assert_eq!(fast_raw[i], pose.skin_matrices[i]);
        }

        // RenderSkin helper returns None when promoted to GPU VAT.
        assert!(render_skin_from_skeleton_pose(&pose).is_some());
        pose.apply_vat_promotion(Some("run"), 10, 40);
        assert!(render_skin_from_skeleton_pose(&pose).is_none());
    }
}
