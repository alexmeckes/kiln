//! Bridge from `mold-runtime` `MOLDPAK1` assets and `WorldStreamer` dirty `InstanceBatch`es
//! into Kiln's `SceneRenderer` GPU mesh, KTX2/BCn texture, and `EINS` instance table caches.

use super::{PreparedMesh, SceneRenderer, Vertex, glb, material, texture};
use crate::{RenderError, error};
use engine_assets::moldpack::{
    InstanceBatch, PackAsset, PackCompressedTexture, PackMaterial, PackSkin, parse_ktx2,
};
use engine_model::instances::{InstanceRecord, InstanceTable};
use glam::{Mat3, Mat4, Quat, Vec3};
use sha2::Digest;
use std::collections::BTreeMap;

fn pack_material_to_values(mat: &PackMaterial) -> material::Values {
    let emissive_strength = mat.emissive_strength.unwrap_or(1.0);
    let emissive = [
        mat.emissive_factor[0] * emissive_strength,
        mat.emissive_factor[1] * emissive_strength,
        mat.emissive_factor[2] * emissive_strength,
    ];
    let alpha_mode = match mat.alpha_mode {
        None | Some(engine_assets::moldpack::AlphaMode::Opaque) => 0.0,
        Some(engine_assets::moldpack::AlphaMode::Mask) => 1.0,
        Some(engine_assets::moldpack::AlphaMode::Blend) => 2.0,
    };
    let (clearcoat, clearcoat_roughness) = match mat.clearcoat {
        Some(cc) => (cc.factor.clamp(0.0, 1.0), cc.roughness.clamp(0.0, 1.0)),
        None => (0.0, 0.0),
    };
    let uv_tx = mat
        .uv_transform
        .map_or_else(engine_model::TextureTransform::default, |t| {
            engine_model::TextureTransform {
                offset: t.offset,
                scale: t.scale,
                rotation: t.rotation,
                tex_coord: 0,
            }
        });
    let mut transforms = [uv_tx; 5];
    if let Some(ref r) = mat.base_color_texture {
        transforms[0].tex_coord = r.tex_coord;
    }
    if let Some(ref r) = mat.normal_texture {
        transforms[1].tex_coord = r.tex_coord;
    }
    if let Some(ref r) = mat.metallic_roughness_texture {
        transforms[2].tex_coord = r.tex_coord;
    }
    if let Some(ref r) = mat.emissive_texture {
        transforms[3].tex_coord = r.tex_coord;
    }
    if let Some(ref r) = mat.occlusion_texture {
        transforms[4].tex_coord = r.tex_coord;
    }

    material::Values {
        opacity: mat.base_color[3].clamp(0.0, 1.0),
        emissive,
        normal_scale: mat.normal_scale.unwrap_or(1.0),
        alpha_mode,
        alpha_cutoff: mat.alpha_cutoff,
        double_sided: mat.double_sided,
        occlusion_strength: mat.occlusion_strength.unwrap_or(1.0),
        clearcoat,
        clearcoat_roughness,
        sheen: 0.0,
        sheen_roughness: 0.0,
        rim: 0.0,
        shading: engine_model::MaterialShading::Pbr,
        transforms,
    }
}

fn build_skin_nodes(
    asset_name: &str,
    skin: &PackSkin,
) -> Result<(Vec<engine_assets::AssetNode>, Vec<engine_assets::AssetSkin>), String> {
    if skin.bones.is_empty() || skin.bones.len() > engine_assets::MAX_JOINTS {
        return Err(format!(
            "PackAsset '{asset_name}' skin bone count {} outside 1..={}",
            skin.bones.len(),
            engine_assets::MAX_JOINTS
        ));
    }

    let mut nodes = Vec::with_capacity(skin.bones.len() + 1);
    nodes.push(engine_assets::AssetNode {
        index: 0,
        name: asset_name.to_owned(),
        parent: None,
        children: Vec::new(),
        local: engine_assets::NodeTransform {
            translation: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
        },
        world_matrix: Mat4::IDENTITY.to_cols_array_2d(),
        mesh: Some(0),
        skin: Some(0),
        active: true,
    });

    let mut local_mats = Vec::with_capacity(skin.bones.len());
    for (bone_idx, bone) in skin.bones.iter().enumerate() {
        let node_idx = bone_idx + 1;
        let parent_node = bone.parent.map(|p| p as usize + 1);
        let rot3 = Mat3::from_cols_array_2d(&[
            [
                bone.rest_rotation[0][0],
                bone.rest_rotation[1][0],
                bone.rest_rotation[2][0],
            ],
            [
                bone.rest_rotation[0][1],
                bone.rest_rotation[1][1],
                bone.rest_rotation[2][1],
            ],
            [
                bone.rest_rotation[0][2],
                bone.rest_rotation[1][2],
                bone.rest_rotation[2][2],
            ],
        ]);
        let quat = Quat::from_mat3(&rot3).normalize();
        let local = engine_assets::NodeTransform {
            translation: bone.rest_translation,
            rotation: quat.to_array(),
            scale: [1.0, 1.0, 1.0],
        };
        local_mats.push(Mat4::from_cols_array_2d(&local.matrix()));
        nodes.push(engine_assets::AssetNode {
            index: node_idx,
            name: bone.name.clone(),
            parent: parent_node,
            children: Vec::new(),
            local,
            world_matrix: Mat4::IDENTITY.to_cols_array_2d(),
            mesh: None,
            skin: None,
            active: true,
        });
    }

    for bone_idx in 0..skin.bones.len() {
        let node_idx = bone_idx + 1;
        if let Some(parent_node) = nodes[node_idx].parent
            && parent_node < nodes.len()
        {
            nodes[parent_node].children.push(node_idx);
        }
    }

    let mut world_mats = vec![Mat4::IDENTITY; skin.bones.len()];
    for bone_idx in 0..skin.bones.len() {
        let world = match skin.bones[bone_idx].parent {
            Some(p) if (p as usize) < bone_idx => world_mats[p as usize] * local_mats[bone_idx],
            _ => local_mats[bone_idx],
        };
        world_mats[bone_idx] = world;
        nodes[bone_idx + 1].world_matrix = world.to_cols_array_2d();
    }

    let joints = (1..=skin.bones.len()).collect();
    let inverse_bind_matrices = skin
        .bones
        .iter()
        .map(|bone| Mat4::from_cols_array(&bone.inverse_bind_matrix).to_cols_array_2d())
        .collect();

    let asset_skin = engine_assets::AssetSkin {
        index: 0,
        name: format!("{asset_name}_skin"),
        joints,
        inverse_bind_matrices,
        skeleton: Some(1),
    };

    Ok((nodes, vec![asset_skin]))
}

/// Convert one `MOLDPAK1` [`PackAsset`] LOD (with optional KTX2 BC1/BC4/BC5/BC7/ETC2 compressed
/// textures) into Kiln's [`glb::ImportedAsset`] representation ready for staged GPU upload.
pub(super) fn convert_pack_asset(
    asset: &PackAsset,
    lod_index: usize,
    compressed_textures: &[PackCompressedTexture],
    bc_textures_supported: bool,
    etc2_textures_supported: bool,
) -> Result<glb::ImportedAsset, String> {
    let mesh = asset.lods.get(lod_index).ok_or_else(|| {
        format!(
            "PackAsset '{}' missing LOD {lod_index} (has {} LODs)",
            asset.name,
            asset.lods.len()
        )
    })?;
    if mesh.positions.is_empty() || mesh.indices.len() < 3 || !mesh.indices.len().is_multiple_of(3)
    {
        return Err(format!(
            "PackAsset '{}' LOD {lod_index} has invalid geometry ({} verts, {} indices)",
            asset.name,
            mesh.positions.len(),
            mesh.indices.len()
        ));
    }

    let (nodes, skins, skin_joints, skin_weights, morph_targets) = match &asset.skin {
        Some(skin) if lod_index == 0 => {
            let (nodes, skins) = build_skin_nodes(&asset.name, skin)?;
            let morphs = skin
                .morph_targets
                .iter()
                .map(|mt| engine_assets::MorphTarget {
                    positions: mt.position_deltas.clone(),
                    normals: mt.normal_deltas.clone(),
                    tangents: Vec::new(),
                })
                .collect();
            (
                nodes,
                skins,
                Some(&skin.joints),
                Some(&skin.weights),
                morphs,
            )
        }
        _ => (
            vec![engine_assets::AssetNode {
                index: 0,
                name: asset.name.clone(),
                parent: None,
                children: Vec::new(),
                local: engine_assets::NodeTransform {
                    translation: [0.0, 0.0, 0.0],
                    rotation: [0.0, 0.0, 0.0, 1.0],
                    scale: [1.0, 1.0, 1.0],
                },
                world_matrix: Mat4::IDENTITY.to_cols_array_2d(),
                mesh: Some(0),
                skin: None,
                active: true,
            }],
            Vec::new(),
            None,
            None,
            Vec::new(),
        ),
    };

    let has_uv = mesh.uvs.len() == mesh.positions.len();
    let has_normals = mesh.normals.len() == mesh.positions.len();
    let has_tangents = mesh.tangents.len() == mesh.positions.len();

    let bone_count = skins.first().map_or(0, |s| s.joints.len());
    let mut all_vertices = Vec::with_capacity(mesh.positions.len());
    for i in 0..mesh.positions.len() {
        let joints = skin_joints
            .and_then(|j| j.get(i).copied())
            .unwrap_or([0; 4]);
        if bone_count > 0 && joints.iter().any(|&j| j as usize >= bone_count) {
            return Err(format!(
                "PackAsset '{}' vertex {i} joint index exceeds skin bone count {bone_count}",
                asset.name
            ));
        }
        let weights = skin_weights
            .and_then(|w| w.get(i).copied())
            .unwrap_or([1.0, 0.0, 0.0, 0.0]);
        all_vertices.push(Vertex {
            position: mesh.positions[i],
            normal: if has_normals {
                mesh.normals[i]
            } else {
                [0.0, 1.0, 0.0]
            },
            uv: if has_uv { mesh.uvs[i] } else { [0.0, 0.0] },
            joints,
            weights,
            tangent: if has_tangents {
                mesh.tangents[i]
            } else {
                [0.0, 0.0, 0.0, 1.0]
            },
            uv1: [0.0, 0.0],
        });
    }

    // Resolve all referenced textures: prefer KTX2 BC1/BC4/BC5/BC7/ETC2 when present, with
    // automatic CPU fallback if the format family is unsupported on GPU or non-4x4 aligned;
    // otherwise decode embedded PNG.
    let mut uri_to_tex_id: BTreeMap<String, usize> = BTreeMap::new();
    let mut textures: BTreeMap<usize, glb::ImportedTexture> = BTreeMap::new();
    let mut images: BTreeMap<usize, texture::Image> = BTreeMap::new();
    let mut compressed_images: BTreeMap<usize, engine_assets::moldpack::Ktx2Texture> =
        BTreeMap::new();
    let mut warnings = Vec::new();

    let mut resolve_uri = |uri: &str| -> Result<Option<usize>, String> {
        if let Some(&id) = uri_to_tex_id.get(uri) {
            return Ok(Some(id));
        }
        let next_id = uri_to_tex_id.len();
        if let Some(comp) = compressed_textures
            .iter()
            .find(|c| c.asset_name == asset.name && c.uri == uri)
            .or_else(|| compressed_textures.iter().find(|c| c.uri == uri))
        {
            let ktx = parse_ktx2(&comp.ktx2_bytes)?;
            if ktx
                .format
                .supported_by_gpu(bc_textures_supported, etc2_textures_supported)
                && ktx.is_block_aligned()
            {
                compressed_images.insert(next_id, ktx);
            } else {
                let decoded = texture::ktx2_to_rgba_image(&ktx)?;
                images.insert(next_id, decoded);
            }
            textures.insert(
                next_id,
                glb::ImportedTexture {
                    image: next_id,
                    sampler: texture::Sampler::default(),
                },
            );
            uri_to_tex_id.insert(uri.to_owned(), next_id);
            return Ok(Some(next_id));
        }
        if let Some(png_tex) = asset.textures.iter().find(|t| t.uri == uri) {
            let decoded = texture::decode(&png_tex.png_bytes)?;
            images.insert(next_id, decoded);
            textures.insert(
                next_id,
                glb::ImportedTexture {
                    image: next_id,
                    sampler: texture::Sampler::default(),
                },
            );
            uri_to_tex_id.insert(uri.to_owned(), next_id);
            return Ok(Some(next_id));
        }
        warnings.push(format!(
            "PackAsset '{}' referenced missing texture URI '{uri}'",
            asset.name
        ));
        Ok(None)
    };

    let submesh_ranges: Vec<(usize, usize, usize)> = if mesh.submeshes.is_empty() {
        vec![(0, 0, mesh.indices.len())]
    } else {
        mesh.submeshes
            .iter()
            .map(|s| {
                (
                    s.material_index as usize,
                    s.index_offset as usize,
                    s.index_count as usize,
                )
            })
            .collect()
    };

    let default_material = PackMaterial::default();
    let total_submeshes = submesh_ranges.len();
    let mut primitives = Vec::with_capacity(total_submeshes);
    let mut morph_targets = morph_targets;

    for (sub_idx, (mat_idx, idx_offset, idx_count)) in submesh_ranges.into_iter().enumerate() {
        let idx_end = idx_offset
            .checked_add(idx_count)
            .ok_or_else(|| "PackSubMesh index range overflow".to_owned())?;
        let slice = mesh.indices.get(idx_offset..idx_end).ok_or_else(|| {
            format!(
                "PackAsset '{}' submesh {sub_idx} indices {idx_offset}..{idx_end} out of bounds ({})",
                asset.name,
                mesh.indices.len()
            )
        })?;
        if slice.len() < 3 || !slice.len().is_multiple_of(3) {
            continue;
        }
        let mat = asset.materials.get(mat_idx).unwrap_or(&default_material);
        let color_texture = match &mat.base_color_texture {
            Some(r) => resolve_uri(&r.uri)?,
            None => None,
        };
        let normal_texture = match &mat.normal_texture {
            Some(r) => resolve_uri(&r.uri)?,
            None => None,
        };
        let metallic_roughness_texture = match &mat.metallic_roughness_texture {
            Some(r) => resolve_uri(&r.uri)?,
            None => None,
        };
        let emissive_texture = match &mat.emissive_texture {
            Some(r) => resolve_uri(&r.uri)?,
            None => None,
        };
        let occlusion_texture = match &mat.occlusion_texture {
            Some(r) => resolve_uri(&r.uri)?,
            None => None,
        };
        let features = pack_material_to_values(mat);
        let prim_morphs = if sub_idx == 0 {
            std::mem::take(&mut morph_targets)
        } else {
            Vec::new()
        };
        let morph_weights = vec![0.0; prim_morphs.len()];
        let vertices = if sub_idx + 1 == total_submeshes {
            std::mem::take(&mut all_vertices)
        } else {
            all_vertices.clone()
        };

        primitives.push(glb::ImportedPrimitive {
            node: 0,
            morph_targets: prim_morphs,
            morph_weights,
            source_world: Mat4::IDENTITY,
            vertices,
            indices: slice.to_vec(),
            color: [mat.base_color[0], mat.base_color[1], mat.base_color[2]],
            roughness: mat.roughness,
            metallic: mat.metallic,
            color_texture,
            normal_texture,
            metallic_roughness_texture,
            emissive_texture,
            occlusion_texture,
            features,
            material_name: mat
                .name
                .as_deref()
                .filter(|n| !n.is_empty() && n.len() <= engine_assets::MAX_MATERIAL_NAME_BYTES)
                .map(str::to_owned),
            has_uv,
            has_uv1: false,
            double_sided: mat.double_sided,
        });
    }

    if primitives.is_empty() {
        return Err(format!(
            "PackAsset '{}' LOD {lod_index} produced zero renderable primitives",
            asset.name
        ));
    }

    let animated = asset.skin.as_ref().is_some_and(|s| !s.clips.is_empty());
    Ok(glb::ImportedAsset {
        primitives,
        nodes,
        skins,
        animated,
        min: Vec3::from_array(mesh.bounds.0),
        max: Vec3::from_array(mesh.bounds.1),
        warnings,
        textures,
        images,
        compressed_images,
    })
}

/// Convert a `WorldStreamer` [`InstanceBatch`] into a validated Kiln `EINS` [`InstanceTable`],
/// reusing caller-owned `records` scratch capacity when available.
fn fill_instance_batch_records(
    batch: &InstanceBatch,
    records: &mut Vec<InstanceRecord>,
) -> Result<([f32; 3], [f32; 3]), String> {
    if batch.transforms.is_empty() {
        return Err("InstanceBatch is empty".into());
    }
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    records.clear();
    records.reserve(batch.transforms.len());

    for raw in &batch.transforms {
        let mat = Mat4::from_cols_array(raw);
        let (scale_vec, rot, pos) = mat.to_scale_rotation_translation();
        let position = pos.to_array();
        if !position.iter().all(|v| v.is_finite()) {
            return Err("InstanceBatch transform contains nonfinite translation".into());
        }
        for i in 0..3 {
            min[i] = min[i].min(position[i]);
            max[i] = max[i].max(position[i]);
        }
        let uniform_scale =
            ((scale_vec.x.abs() + scale_vec.y.abs() + scale_vec.z.abs()) / 3.0).clamp(1e-4, 1000.0);
        let rotation = rot.normalize().to_array();
        records.push(InstanceRecord {
            position,
            rotation,
            scale: uniform_scale,
            palette_row: 0,
            reveal_key: 0,
        });
    }
    Ok((min, max))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CachedMoldBatch {
    generation: u64,
    table_id: String,
    count: usize,
}

/// Tracks `WorldStreamer` dirty `InstanceBatch` generations so unchanged batches skip
/// `EINS` re-encoding and GPU instance-table uploads with zero heap allocations on
/// steady-state lookups.
#[derive(Clone, Debug, Default)]
pub struct MoldPackBatchCache {
    /// Two-level map keyed by borrowed `&str` asset name then `lod_index`, avoiding
    /// `(asset_name.to_owned(), lod_index)` allocations on every clean steady-state check.
    batches: BTreeMap<String, BTreeMap<usize, CachedMoldBatch>>,
    records_scratch: Vec<InstanceRecord>,
}

impl MoldPackBatchCache {
    /// Create an empty batch generation cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of tracked `(asset_name, lod_index)` batch keys.
    pub fn len(&self) -> usize {
        self.batches.values().map(BTreeMap::len).sum()
    }

    /// `true` when no batches are tracked.
    pub fn is_empty(&self) -> bool {
        self.batches.values().all(BTreeMap::is_empty)
    }

    /// Look up the currently uploaded Kiln `EINS` table SHA-256 ID and instance count for a batch
    /// with zero heap allocations.
    pub fn table_id(&self, asset_name: &str, lod_index: usize) -> Option<(&str, usize)> {
        self.batches
            .get(asset_name)
            .and_then(|lods| lods.get(&lod_index))
            .map(|entry| (entry.table_id.as_str(), entry.count))
    }

    /// Check whether `batch` needs re-encoding and upload (`batch.dirty` or generation changed)
    /// with zero heap allocations.
    pub fn needs_upload(&self, batch: &InstanceBatch) -> bool {
        match self
            .batches
            .get(batch.asset_name.as_str())
            .and_then(|lods| lods.get(&batch.lod_index))
        {
            Some(existing) => batch.dirty || existing.generation != batch.generation,
            None => !batch.transforms.is_empty(),
        }
    }

    /// Encode `batch` into `(sha256_id, eins_bytes, count)` ONLY if dirty or generation-changed.
    /// Steady-state clean hits perform zero heap allocations.
    pub fn prepare_dirty_batch_table(
        &mut self,
        batch: &InstanceBatch,
    ) -> Result<Option<(String, Vec<u8>, usize)>, String> {
        if batch.transforms.is_empty() {
            if let Some(lods) = self.batches.get_mut(batch.asset_name.as_str()) {
                lods.remove(&batch.lod_index);
            }
            return Ok(None);
        }
        if !self.needs_upload(batch) {
            return Ok(None);
        }
        let mut records = std::mem::take(&mut self.records_scratch);
        let fill_res = fill_instance_batch_records(batch, &mut records);
        let (min, max) = match fill_res {
            Ok(bounds) => bounds,
            Err(err) => {
                records.clear();
                self.records_scratch = records;
                return Err(err);
            }
        };
        let count = records.len();
        let table = InstanceTable { min, max, records };
        let encoded = table.encode();
        let mut reused = table.records;
        reused.clear();
        self.records_scratch = reused;
        let bytes = encoded?;
        let id = format!("{:x}", sha2::Sha256::digest(&bytes));
        let entry = CachedMoldBatch {
            generation: batch.generation,
            table_id: id.clone(),
            count,
        };
        if let Some(lods) = self.batches.get_mut(batch.asset_name.as_str()) {
            lods.insert(batch.lod_index, entry);
        } else {
            let mut lods = BTreeMap::new();
            lods.insert(batch.lod_index, entry);
            self.batches.insert(batch.asset_name.clone(), lods);
        }
        Ok(Some((id, bytes, count)))
    }
}

impl SceneRenderer {
    /// Returns `true` when the active GPU device enabled `wgpu::Features::TEXTURE_COMPRESSION_BC`.
    pub fn bc_textures_supported(&self) -> bool {
        self.bc_textures_supported
    }

    /// Returns `true` when the active GPU device enabled `wgpu::Features::TEXTURE_COMPRESSION_ETC2`.
    pub fn etc2_textures_supported(&self) -> bool {
        self.etc2_textures_supported
    }

    /// Decode and upload one `MOLDPAK1` [`PackAsset`] LOD (with optional KTX2 BC1/BC4/BC5/BC7/ETC2
    /// textures) into Kiln's GPU mesh cache under a 64-character SHA-256 `asset_id`.
    pub fn import_moldpack_asset(
        &mut self,
        asset_id: &str,
        asset: &PackAsset,
        lod_index: usize,
        compressed_textures: &[PackCompressedTexture],
    ) -> Result<String, RenderError> {
        let prepared = PreparedMesh::from_moldpack_asset_with_features(
            asset,
            lod_index,
            compressed_textures,
            self.bc_textures_supported,
            self.etc2_textures_supported,
        )
        .map_err(error)?;
        self.import_prepared_mesh(asset_id, prepared)
    }

    /// Upload a `WorldStreamer` [`InstanceBatch`] into Kiln's `EINS` instance table cache only
    /// when `batch.dirty` or its monotonic generation has advanced (zero-alloc on clean frames).
    pub fn import_moldpack_instance_batch(
        &mut self,
        batch: &InstanceBatch,
        cache: &mut MoldPackBatchCache,
    ) -> Result<Option<(String, usize)>, RenderError> {
        if !batch.transforms.is_empty() && !cache.needs_upload(batch) {
            return Ok(None);
        }
        let Some((id, bytes, count)) = cache.prepare_dirty_batch_table(batch).map_err(error)?
        else {
            return Ok(None);
        };
        self.import_instance_table(&id, &bytes)?;
        Ok(Some((id, count)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::renderer::{PreparedTexture, skin, texture_gpu};
    use engine_assets::moldpack::{
        ClearcoatSpec, CompressedTextureFormat, KTX2_IDENTIFIER, PackBone, PackMesh, PackSubMesh,
        PackTextureFormat, TextureReference, UvTransform, VK_FORMAT_BC1_RGB_SRGB_BLOCK,
        VK_FORMAT_BC7_SRGB_BLOCK, VK_FORMAT_BC7_UNORM_BLOCK, VK_FORMAT_ETC2_R8G8B8_SRGB_BLOCK,
        VK_FORMAT_ETC2_R8G8B8_UNORM_BLOCK,
    };

    fn test_ktx2_bc7_4x4(vk_format: u32, ep: [u8; 4]) -> Vec<u8> {
        let p = ep[0] & 1;
        let mut bits = 0u128;
        let mut pos = 0u32;
        let mut write = |val: u32, count: u32| {
            bits |= u128::from(val & ((1u32 << count) - 1)) << pos;
            pos += count;
        };
        write(1 << 6, 7); // Mode 6
        for c in ep {
            write(u32::from(c >> 1), 7);
            write(u32::from(c >> 1), 7);
        }
        write(u32::from(p), 1);
        write(u32::from(p), 1);
        write(0, 3);
        for _ in 1..16 {
            write(0, 4);
        }
        assert_eq!(pos, 128);
        let blk = bits.to_le_bytes();
        let mut out = Vec::new();
        out.extend_from_slice(&KTX2_IDENTIFIER);
        out.extend_from_slice(&vk_format.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&4u32.to_le_bytes());
        out.extend_from_slice(&4u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes());
        out.extend_from_slice(&112u64.to_le_bytes());
        out.extend_from_slice(&16u64.to_le_bytes());
        out.extend_from_slice(&16u64.to_le_bytes());
        out.resize(112, 0);
        out.extend_from_slice(&blk);
        out
    }

    fn test_ktx2_bc1_4x4() -> Vec<u8> {
        let mut blk = [0u8; 8];
        blk[0..2].copy_from_slice(&0xFFFFu16.to_le_bytes());
        let mut out = Vec::new();
        out.extend_from_slice(&KTX2_IDENTIFIER);
        out.extend_from_slice(&VK_FORMAT_BC1_RGB_SRGB_BLOCK.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&4u32.to_le_bytes());
        out.extend_from_slice(&4u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes());
        // Level index (1 level at offset 112, length 8)
        out.extend_from_slice(&112u64.to_le_bytes());
        out.extend_from_slice(&8u64.to_le_bytes());
        out.extend_from_slice(&8u64.to_le_bytes());
        out.resize(112, 0);
        out.extend_from_slice(&blk);
        out
    }

    #[test]
    fn skin_palette_is_256_joints_16kib() {
        assert_eq!(engine_assets::MAX_JOINTS, 256);
        assert_eq!(skin::MAX_PALETTE_BYTES, 256 * 64);
        assert!(std::mem::size_of::<skin::Palette>() <= 64);
    }

    #[test]
    fn convert_pack_asset_handles_128_bones_material_extensions_and_ktx2_fallback() {
        let mut bones = Vec::with_capacity(128);
        for i in 0..128u32 {
            bones.push(PackBone {
                index: i,
                name: format!("bone_{i}"),
                parent: if i == 0 { None } else { Some(i - 1) },
                rest_translation: [0.0, 0.05, 0.0],
                rest_rotation: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
                inverse_bind_matrix: Mat4::IDENTITY.to_cols_array(),
            });
        }
        let mat = PackMaterial {
            name: Some("hero_armor".into()),
            base_color: [0.8, 0.7, 0.6, 1.0],
            metallic: 0.9,
            roughness: 0.25,
            emissive_factor: [0.5, 0.25, 0.0],
            emissive_strength: Some(4.0),
            clearcoat: Some(ClearcoatSpec {
                factor: 0.7,
                roughness: 0.1,
            }),
            uv_transform: Some(UvTransform {
                offset: [0.25, 0.5],
                rotation: 0.0,
                scale: [2.0, 2.0],
            }),
            base_color_texture: Some(TextureReference {
                uri: "albedo.png".into(),
                tex_coord: 0,
            }),
            ..PackMaterial::default()
        };
        let asset = PackAsset {
            name: "hero".into(),
            materials: vec![mat],
            textures: Vec::new(),
            lods: vec![PackMesh {
                name: "hero_lod0".into(),
                lod_level: 0,
                positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
                normals: vec![[0.0, 0.0, 1.0]; 3],
                uvs: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
                tangents: vec![[1.0, 0.0, 0.0, 1.0]; 3],
                colors: Vec::new(),
                indices: vec![0, 1, 2],
                submeshes: vec![PackSubMesh {
                    material_index: 0,
                    material_slot: 0,
                    index_offset: 0,
                    index_count: 3,
                }],
                bounds: ([0.0, 0.0, 0.0], [1.0, 1.0, 0.0]),
                max_distance_error: 0.0,
                max_normal_error_deg: 0.0,
            }],
            colliders: Vec::new(),
            skin: Some(PackSkin {
                bones,
                joints: vec![[0, 127, 0, 0]; 3],
                weights: vec![[0.5, 0.5, 0.0, 0.0]; 3],
                morph_targets: Vec::new(),
                clips: Vec::new(),
                ragdoll_capsules: Vec::new(),
                sockets: Vec::new(),
            }),
        };
        let compressed = vec![PackCompressedTexture {
            asset_name: "hero".into(),
            uri: "albedo.png".into(),
            format: PackTextureFormat::Ktx2Bc1,
            width: 4,
            height: 4,
            mip_levels: 1,
            ktx2_bytes: test_ktx2_bc1_4x4(),
        }];

        // With BC support: keeps compressed KTX2 natively on GPU path.
        let bc_imported = convert_pack_asset(&asset, 0, &compressed, true, false).unwrap();
        assert_eq!(bc_imported.skins.len(), 1);
        assert_eq!(bc_imported.skins[0].joints.len(), 128);
        assert_eq!(bc_imported.compressed_images.len(), 1);
        assert!(bc_imported.images.is_empty());
        assert_eq!(bc_imported.primitives[0].features.emissive, [2.0, 1.0, 0.0]);
        assert!((bc_imported.primitives[0].features.clearcoat - 0.7).abs() < 1e-6);

        // Without BC support (WebGL2/mobile): falls back automatically to decoded RGBA8.
        let fallback_imported = convert_pack_asset(&asset, 0, &compressed, false, true).unwrap();
        assert!(fallback_imported.compressed_images.is_empty());
        assert_eq!(fallback_imported.images.len(), 1);
        assert_eq!(fallback_imported.images[&0].levels[0].width, 4);
    }

    #[test]
    fn prepared_texture_decodes_ktx2_and_exposes_rgba_base() {
        let prepared = PreparedTexture::decode(&test_ktx2_bc1_4x4()).unwrap();
        assert!(prepared.is_compressed());
        let (w, h, rgba) = prepared.rgba();
        assert_eq!((w, h), (4, 4));
        assert_eq!(rgba.len(), 4 * 4 * 4);
    }

    #[test]
    fn dirty_instance_batch_cache_tracks_generations_and_encodes_eins() {
        let mut cache = MoldPackBatchCache::new();
        let mut batch = InstanceBatch {
            asset_name: "pine_tree".into(),
            lod_index: 0,
            transforms: vec![
                Mat4::from_translation(Vec3::new(1.0, 2.0, 3.0)).to_cols_array(),
                Mat4::from_translation(Vec3::new(-4.0, 0.5, 6.0)).to_cols_array(),
            ],
            generation: 1,
            dirty: true,
        };
        let (id1, bytes1, count1) = cache.prepare_dirty_batch_table(&batch).unwrap().unwrap();
        assert_eq!(count1, 2);
        let decoded = InstanceTable::decode(&bytes1).unwrap();
        assert_eq!(decoded.records.len(), 2);
        assert_eq!(cache.table_id("pine_tree", 0), Some((id1.as_str(), 2)));

        // Unchanged clean batch skips re-encode/upload.
        batch.dirty = false;
        assert!(cache.prepare_dirty_batch_table(&batch).unwrap().is_none());

        // Generation advance triggers re-encode with new content-addressed ID.
        batch
            .transforms
            .push(Mat4::from_translation(Vec3::new(10.0, 0.0, 0.0)).to_cols_array());
        batch.generation = 2;
        batch.dirty = true;
        let (id2, _bytes2, count2) = cache.prepare_dirty_batch_table(&batch).unwrap().unwrap();
        assert_eq!(count2, 3);
        assert_ne!(id1, id2);
    }

    #[test]
    fn bc7_ktx2_prepared_texture_native_upload_and_cpu_fallback() {
        let srgb_bytes = test_ktx2_bc7_4x4(VK_FORMAT_BC7_SRGB_BLOCK, [200, 140, 80, 220]);
        let unorm_bytes = test_ktx2_bc7_4x4(VK_FORMAT_BC7_UNORM_BLOCK, [64, 192, 128, 254]);

        // 1. PreparedTexture::decode supports BC7 sRGB & UNORM with accurate RGBA8 fallback.
        let prep_srgb = PreparedTexture::decode(&srgb_bytes).unwrap();
        assert!(prep_srgb.is_compressed());
        let (w, h, rgba) = prep_srgb.rgba();
        assert_eq!((w, h), (4, 4));
        assert_eq!(&rgba[0..4], &[200, 140, 80, 220]);

        let prep_unorm = PreparedTexture::decode(&unorm_bytes).unwrap();
        assert!(prep_unorm.is_compressed());
        let (_, _, rgba_lin) = prep_unorm.rgba();
        assert_eq!(&rgba_lin[0..4], &[64, 192, 128, 254]);

        // 2. Native GPU wgpu format + view-aliasing mapping for BC7.
        assert_eq!(
            texture_gpu::wgpu_compressed_format(CompressedTextureFormat::Bc7RgbaUnormSrgb),
            wgpu::TextureFormat::Bc7RgbaUnormSrgb
        );
        assert_eq!(
            texture_gpu::wgpu_compressed_format(CompressedTextureFormat::Bc7RgbaUnorm),
            wgpu::TextureFormat::Bc7RgbaUnorm
        );
        assert_eq!(
            texture_gpu::compressed_view_formats(CompressedTextureFormat::Bc7RgbaUnormSrgb, true),
            &[wgpu::TextureFormat::Bc7RgbaUnorm]
        );
        assert_eq!(
            texture_gpu::compressed_linear_alias_format(CompressedTextureFormat::Bc7RgbaUnormSrgb),
            Some(wgpu::TextureFormat::Bc7RgbaUnorm)
        );
        assert_eq!(
            texture_gpu::compressed_linear_alias_format(CompressedTextureFormat::Bc7RgbaUnorm),
            None
        );

        // 3. convert_pack_asset routes BC7 natively when supported and falls back to RGBA8 otherwise.
        let asset = PackAsset {
            name: "bc7_prop".into(),
            materials: vec![PackMaterial {
                name: Some("bc7_mat".into()),
                base_color_texture: Some(TextureReference {
                    uri: "albedo.png".into(),
                    tex_coord: 0,
                }),
                metallic_roughness_texture: Some(TextureReference {
                    uri: "mr.png".into(),
                    tex_coord: 0,
                }),
                ..PackMaterial::default()
            }],
            textures: Vec::new(),
            lods: vec![PackMesh {
                name: "bc7_prop_lod0".into(),
                lod_level: 0,
                positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
                normals: vec![[0.0, 0.0, 1.0]; 3],
                uvs: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
                tangents: vec![[1.0, 0.0, 0.0, 1.0]; 3],
                colors: Vec::new(),
                indices: vec![0, 1, 2],
                submeshes: vec![PackSubMesh {
                    material_index: 0,
                    material_slot: 0,
                    index_offset: 0,
                    index_count: 3,
                }],
                bounds: ([0.0, 0.0, 0.0], [1.0, 1.0, 0.0]),
                max_distance_error: 0.0,
                max_normal_error_deg: 0.0,
            }],
            colliders: Vec::new(),
            skin: None,
        };
        let compressed = vec![
            PackCompressedTexture {
                asset_name: "bc7_prop".into(),
                uri: "albedo.png".into(),
                format: PackTextureFormat::Ktx2Bc7Srgb,
                width: 4,
                height: 4,
                mip_levels: 1,
                ktx2_bytes: srgb_bytes,
            },
            PackCompressedTexture {
                asset_name: "bc7_prop".into(),
                uri: "mr.png".into(),
                format: PackTextureFormat::Ktx2Bc7Unorm,
                width: 4,
                height: 4,
                mip_levels: 1,
                ktx2_bytes: unorm_bytes,
            },
        ];

        let native = convert_pack_asset(&asset, 0, &compressed, true, false).unwrap();
        assert_eq!(native.compressed_images.len(), 2);
        assert!(native.images.is_empty());
        assert_eq!(
            native.compressed_images[&0].format,
            CompressedTextureFormat::Bc7RgbaUnormSrgb
        );
        assert_eq!(native.compressed_images[&0].levels[0].bytes_per_row, 16);
        assert_eq!(
            native.compressed_images[&1].format,
            CompressedTextureFormat::Bc7RgbaUnorm
        );

        let fallback = convert_pack_asset(&asset, 0, &compressed, false, true).unwrap();
        assert!(fallback.compressed_images.is_empty());
        assert_eq!(fallback.images.len(), 2);
        assert_eq!(
            &fallback.images[&0].levels[0].rgba[0..4],
            &[200, 140, 80, 220]
        );
        assert_eq!(
            &fallback.images[&1].levels[0].rgba[0..4],
            &[64, 192, 128, 254]
        );
    }

    fn test_ktx2_etc2_4x4(vk_format: u32, r4: u8, g4: u8, b4: u8) -> Vec<u8> {
        // Individual mode (diff = 0), both subblocks identical 4-bit color, table 0 (+2 on sel=0).
        let hi: u32 = (u32::from(r4 & 0xF) << 28)
            | (u32::from(r4 & 0xF) << 24)
            | (u32::from(g4 & 0xF) << 20)
            | (u32::from(g4 & 0xF) << 16)
            | (u32::from(b4 & 0xF) << 12)
            | (u32::from(b4 & 0xF) << 8);
        let blk = (u64::from(hi) << 32).to_be_bytes();
        let mut out = Vec::new();
        out.extend_from_slice(&KTX2_IDENTIFIER);
        out.extend_from_slice(&vk_format.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&4u32.to_le_bytes());
        out.extend_from_slice(&4u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes());
        out.extend_from_slice(&112u64.to_le_bytes());
        out.extend_from_slice(&8u64.to_le_bytes());
        out.extend_from_slice(&8u64.to_le_bytes());
        out.resize(112, 0);
        out.extend_from_slice(&blk);
        out
    }

    #[test]
    fn etc2_ktx2_prepared_texture_native_upload_and_cpu_fallback() {
        let srgb_bytes = test_ktx2_etc2_4x4(VK_FORMAT_ETC2_R8G8B8_SRGB_BLOCK, 12, 8, 4);
        let unorm_bytes = test_ktx2_etc2_4x4(VK_FORMAT_ETC2_R8G8B8_UNORM_BLOCK, 4, 12, 8);

        // 1. PreparedTexture::decode supports ETC2 sRGB & UNORM with accurate RGBA8 fallback.
        // 4-bit (12, 8, 4) -> 8-bit (204, 136, 68) + table 0 sel 0 (+2) = (206, 138, 70, 255).
        let prep_srgb = PreparedTexture::decode(&srgb_bytes).unwrap();
        assert!(prep_srgb.is_compressed());
        let (w, h, rgba) = prep_srgb.rgba();
        assert_eq!((w, h), (4, 4));
        assert_eq!(&rgba[0..4], &[206, 138, 70, 255]);

        // 4-bit (4, 12, 8) -> 8-bit (68, 204, 136) + 2 = (70, 206, 138, 255).
        let prep_unorm = PreparedTexture::decode(&unorm_bytes).unwrap();
        assert!(prep_unorm.is_compressed());
        let (_, _, rgba_lin) = prep_unorm.rgba();
        assert_eq!(&rgba_lin[0..4], &[70, 206, 138, 255]);

        // 2. Native GPU wgpu format + view-aliasing mapping for ETC2.
        assert_eq!(
            texture_gpu::wgpu_compressed_format(CompressedTextureFormat::Etc2Rgb8UnormSrgb),
            wgpu::TextureFormat::Etc2Rgb8UnormSrgb
        );
        assert_eq!(
            texture_gpu::wgpu_compressed_format(CompressedTextureFormat::Etc2Rgb8Unorm),
            wgpu::TextureFormat::Etc2Rgb8Unorm
        );
        assert_eq!(
            texture_gpu::compressed_view_formats(CompressedTextureFormat::Etc2Rgb8UnormSrgb, true),
            &[wgpu::TextureFormat::Etc2Rgb8Unorm]
        );
        assert_eq!(
            texture_gpu::compressed_linear_alias_format(CompressedTextureFormat::Etc2Rgb8UnormSrgb),
            Some(wgpu::TextureFormat::Etc2Rgb8Unorm)
        );
        assert_eq!(
            texture_gpu::compressed_linear_alias_format(CompressedTextureFormat::Etc2Rgb8Unorm),
            None
        );

        // 3. convert_pack_asset routes ETC2 natively ONLY when etc2_textures_supported=true,
        // and falls back to RGBA8 when etc2_textures_supported=false (even if bc_textures_supported=true).
        let asset = PackAsset {
            name: "etc2_prop".into(),
            materials: vec![PackMaterial {
                name: Some("etc2_mat".into()),
                base_color_texture: Some(TextureReference {
                    uri: "albedo.png".into(),
                    tex_coord: 0,
                }),
                metallic_roughness_texture: Some(TextureReference {
                    uri: "mr.png".into(),
                    tex_coord: 0,
                }),
                ..PackMaterial::default()
            }],
            textures: Vec::new(),
            lods: vec![PackMesh {
                name: "etc2_prop_lod0".into(),
                lod_level: 0,
                positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
                normals: vec![[0.0, 0.0, 1.0]; 3],
                uvs: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
                tangents: vec![[1.0, 0.0, 0.0, 1.0]; 3],
                colors: Vec::new(),
                indices: vec![0, 1, 2],
                submeshes: vec![PackSubMesh {
                    material_index: 0,
                    material_slot: 0,
                    index_offset: 0,
                    index_count: 3,
                }],
                bounds: ([0.0, 0.0, 0.0], [1.0, 1.0, 0.0]),
                max_distance_error: 0.0,
                max_normal_error_deg: 0.0,
            }],
            colliders: Vec::new(),
            skin: None,
        };
        let compressed = vec![
            PackCompressedTexture {
                asset_name: "etc2_prop".into(),
                uri: "albedo.png".into(),
                format: PackTextureFormat::Ktx2Etc2Srgb,
                width: 4,
                height: 4,
                mip_levels: 1,
                ktx2_bytes: srgb_bytes,
            },
            PackCompressedTexture {
                asset_name: "etc2_prop".into(),
                uri: "mr.png".into(),
                format: PackTextureFormat::Ktx2Etc2Unorm,
                width: 4,
                height: 4,
                mip_levels: 1,
                ktx2_bytes: unorm_bytes,
            },
        ];

        let native = convert_pack_asset(&asset, 0, &compressed, false, true).unwrap();
        assert_eq!(native.compressed_images.len(), 2);
        assert!(native.images.is_empty());
        assert_eq!(
            native.compressed_images[&0].format,
            CompressedTextureFormat::Etc2Rgb8UnormSrgb
        );
        assert_eq!(native.compressed_images[&0].levels[0].bytes_per_row, 8);
        assert_eq!(
            native.compressed_images[&1].format,
            CompressedTextureFormat::Etc2Rgb8Unorm
        );

        let fallback = convert_pack_asset(&asset, 0, &compressed, true, false).unwrap();
        assert!(fallback.compressed_images.is_empty());
        assert_eq!(fallback.images.len(), 2);
        assert_eq!(
            &fallback.images[&0].levels[0].rgba[0..4],
            &[206, 138, 70, 255]
        );
        assert_eq!(
            &fallback.images[&1].levels[0].rgba[0..4],
            &[70, 206, 138, 255]
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn moldpack_static_geometry_integrates_with_render_bundle_cache_and_zero_upload_clean_frames() {
        let Ok(mut renderer) = pollster::block_on(SceneRenderer::create_native_offscreen([64, 64]))
        else {
            return;
        };
        renderer.set_grid(false);
        renderer.set_gizmos(false);
        renderer
            .set_camera(
                &serde_json::json!({
                    "projection": "perspective",
                    "target": [0.0, 0.0, 0.0],
                    "yaw": 0.4,
                    "pitch": 0.35,
                    "distance": 12.0,
                    "ortho_height": 8.0,
                    "fov_y": 0.8,
                    "near": 0.1,
                    "far": 80.0
                })
                .to_string(),
            )
            .unwrap();

        let pack_asset = PackAsset {
            name: "mold_pillar".into(),
            materials: vec![PackMaterial {
                name: Some("stone".into()),
                base_color: [0.45, 0.65, 0.85, 1.0],
                metallic: 0.1,
                roughness: 0.6,
                ..PackMaterial::default()
            }],
            textures: Vec::new(),
            lods: vec![PackMesh {
                name: "mold_pillar_lod0".into(),
                lod_level: 0,
                positions: vec![
                    [-0.5, 0.0, -0.5],
                    [0.5, 0.0, -0.5],
                    [0.5, 1.2, -0.5],
                    [-0.5, 1.2, -0.5],
                    [-0.5, 0.0, 0.5],
                    [0.5, 0.0, 0.5],
                    [0.5, 1.2, 0.5],
                    [-0.5, 1.2, 0.5],
                ],
                normals: vec![[0.0, 1.0, 0.0]; 8],
                uvs: vec![[0.0, 0.0]; 8],
                tangents: vec![[1.0, 0.0, 0.0, 1.0]; 8],
                colors: Vec::new(),
                indices: vec![
                    0, 1, 2, 0, 2, 3, 4, 6, 5, 4, 7, 6, 0, 4, 5, 0, 5, 1, 2, 6, 7, 2, 7, 3, 0, 3,
                    7, 0, 7, 4, 1, 5, 6, 1, 6, 2,
                ],
                submeshes: vec![PackSubMesh {
                    material_index: 0,
                    material_slot: 0,
                    index_offset: 0,
                    index_count: 36,
                }],
                bounds: ([-0.5, 0.0, -0.5], [0.5, 1.2, 0.5]),
                max_distance_error: 0.0,
                max_normal_error_deg: 0.0,
            }],
            colliders: Vec::new(),
            skin: None,
        };
        let asset_id = format!("{:064x}", 0xA101_u64);
        renderer
            .import_moldpack_asset(&asset_id, &pack_asset, 0, &[])
            .unwrap();

        let mut cache = MoldPackBatchCache::new();
        let mut batch = InstanceBatch {
            asset_name: "mold_pillar".into(),
            lod_index: 0,
            transforms: (0..16)
                .map(|i| {
                    let x = (i % 4) as f32 * 2.0 - 3.0;
                    let z = (i / 4) as f32 * 2.0 - 3.0;
                    Mat4::from_translation(Vec3::new(x, 0.0, z)).to_cols_array()
                })
                .collect(),
            generation: 1,
            dirty: true,
        };
        let (table_id, count) = renderer
            .import_moldpack_instance_batch(&batch, &mut cache)
            .unwrap()
            .expect("initial dirty batch uploads");
        assert_eq!(count, 16);
        assert_eq!(cache.len(), 1);
        assert!(!cache.is_empty());

        // Clean steady-state frames skip re-encode & upload without mutating the cache.
        batch.dirty = false;
        assert!(!cache.needs_upload(&batch));
        assert!(
            renderer
                .import_moldpack_instance_batch(&batch, &mut cache)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            cache.table_id("mold_pillar", 0),
            Some((table_id.as_str(), 16))
        );

        let scene: engine_model::Scene = serde_json::from_value(serde_json::json!({
            "schema_version": 1,
            "id": "e6500000-0000-4000-8000-000000000000",
            "label": "MoldPack RenderBundle fixture",
            "entities": {
                "e6500000-0000-4000-8000-000000000001": {
                    "label": "MoldInstances",
                    "parent": null,
                    "components": {
                        "engine.transform3d@1": {
                            "translation": [0.0, 0.0, 0.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        },
                        "engine.presentation@1": { "role": "decoration", "active": true },
                        "engine.instance_set@1": {
                            "table": table_id,
                            "mesh": asset_id,
                            "mesh_node": 0,
                            "visible": [0, 16],
                            "shadows": "none"
                        }
                    }
                }
            }
        }))
        .unwrap();
        let engine = engine_core::EngineBuilder::new().build(scene, 9).unwrap();
        let entities = engine.presentation_ref();
        pollster::block_on(renderer.prepare_scene_render_pipeline(entities).unwrap()).unwrap();

        renderer.set_render_bundles_enabled(false);
        renderer.draw_entities(entities, &[]).unwrap();
        let direct_sha = renderer.capture_rgba().unwrap().pixel_sha256();

        renderer.set_render_bundles_enabled(true);
        renderer.draw_entities(entities, &[]).unwrap();
        let bundle_sha = renderer.capture_rgba().unwrap().pixel_sha256();
        assert_eq!(bundle_sha, direct_sha);
        let misses_after_first = renderer.render_bundle_misses();
        let hits_after_first = renderer.render_bundle_hits();

        for _ in 0..4 {
            assert!(
                renderer
                    .import_moldpack_instance_batch(&batch, &mut cache)
                    .unwrap()
                    .is_none()
            );
            renderer.draw_entities(entities, &[]).unwrap();
            assert_eq!(renderer.capture_rgba().unwrap().pixel_sha256(), direct_sha);
        }
        assert_eq!(renderer.render_bundle_misses(), misses_after_first);
        assert_eq!(renderer.render_bundle_hits(), hits_after_first + 4);
        assert!(renderer.fault.lock().unwrap().is_none());
    }
}
