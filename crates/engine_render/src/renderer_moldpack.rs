//! Bridge from `mold-runtime` `MOLDPAK1` assets and `WorldStreamer` dirty `InstanceBatch`es
//! into Kiln's `SceneRenderer` GPU mesh, KTX2/BCn texture, and `EINS` instance table caches.

use super::{PreparedMesh, SceneRenderer, Vertex, glb, material, texture};
use crate::{RenderError, error};
pub use engine_assets::moldpack::{
    BoneLocalTransform, BoneSocketAttachment, ClipBlendLayer, EvaluatedPose, MoldPackAnimBlender,
    MoldPackBoneSockets, MoldPackLodSelector, MoldPackPoseEvaluator, MoldPackWindParams,
    ResolvedSocketTransform,
};
use engine_assets::moldpack::{
    InstanceBatch, PackAsset, PackCompressedTexture, PackMaterial, PackSkin, load_moldpack_bytes,
    pack_asset_is_foliage_wind, pack_material_is_splatmap, parse_ktx2,
};
use engine_core::{RenderEntity, RenderSkin};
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
        use_vertex_color: true,
        foliage_wind: false,
        terrain_splatmap: pack_material_is_splatmap(
            mat.base_color_texture.as_ref().map(|r| r.uri.as_str()),
        ),
        occlusion_strength: mat.occlusion_strength.unwrap_or(1.0),
        clearcoat,
        clearcoat_roughness,
        sheen: 0.0,
        sheen_roughness: 0.0,
        rim: 0.0,
        translucency: 0.0,
        transmission: 0.0,
        ior: 1.5,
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
    let has_colors = mesh.colors.len() == mesh.positions.len();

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
            color: if has_colors {
                super::pack_vertex_color(mesh.colors[i])
            } else {
                super::DEFAULT_VERTEX_COLOR
            },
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
        let mut features = pack_material_to_values(mat);
        features.foliage_wind = pack_asset_is_foliage_wind(
            &asset.name,
            mat.name.as_deref(),
            mat.alpha_mode.as_ref(),
            &mesh.colors,
            asset.skin.is_some(),
        );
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

    /// Invalidate cached instance batches for a single `asset_name` (used during live hot-reload).
    /// Returns the number of cached LOD entries evicted.
    pub fn invalidate_asset(&mut self, asset_name: &str) -> usize {
        self.batches.remove(asset_name).map_or(0, |lods| lods.len())
    }

    /// Invalidate all tracked instance batches without releasing scratch capacity.
    pub fn invalidate_all(&mut self) -> usize {
        let count = self.len();
        self.batches.clear();
        count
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

/// Metadata for one imported LOD of a multi-LOD `MOLDPAK1` asset (including impostors).
#[derive(Clone, Debug, PartialEq)]
pub struct MoldPackImportedLod {
    pub lod_index: usize,
    pub asset_id: String,
    pub bounds_min: [f32; 3],
    pub bounds_max: [f32; 3],
    pub bounding_radius: f32,
}

/// Complete imported LOD chain (`LOD0`, `LOD1`, `LOD2 Impostor`, ...) for one `PackAsset`.
#[derive(Clone, Debug, PartialEq)]
pub struct MoldPackLodSet {
    pub asset_name: String,
    pub lods: Vec<MoldPackImportedLod>,
}

impl MoldPackLodSet {
    /// Select the registered GPU `asset_id` for a camera `distance` using `selector`.
    pub fn select_asset_id(&self, selector: &MoldPackLodSelector, distance: f32) -> Option<&str> {
        let base_radius = self.lods.first()?.bounding_radius;
        let idx = selector.select_lod_index(distance, base_radius, self.lods.len());
        self.lods.get(idx).map(|entry| entry.asset_id.as_str())
    }

    /// Select the registered GPU `asset_id` with hysteresis against `current_lod`.
    pub fn select_lod_with_hysteresis(
        &self,
        selector: &MoldPackLodSelector,
        distance: f32,
        current_lod: usize,
    ) -> Option<(usize, &str)> {
        let base_radius = self.lods.first()?.bounding_radius;
        let idx = selector.select_lod_index_with_hysteresis(
            distance,
            base_radius,
            self.lods.len(),
            current_lod,
        );
        self.lods
            .get(idx)
            .map(|entry| (idx, entry.asset_id.as_str()))
    }
}

/// Result of an atomic in-place `.moldpack` hot-reload on [`SceneRenderer`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MoldPackReloadReport {
    pub reloaded_assets: Vec<String>,
    pub geometry_generation: u64,
    pub invalidated_batches: usize,
}

/// Build a Kiln [`RenderEntity`] for a GPU-skinned `MOLDPAK1` asset using a pose evaluated by
/// [`MoldPackPoseEvaluator`] or [`MoldPackAnimBlender`].
pub fn moldpack_skinned_render_entity(
    entity_id: &str,
    asset_id: &str,
    transform: &engine_assets::NodeTransform,
    pose: &EvaluatedPose,
) -> RenderEntity {
    let entity_world = transform.matrix();
    let joint_world_matrices = pose.joint_world_matrices_for_entity(entity_world);
    let mut entity =
        base_moldpack_render_entity(entity_id, asset_id, transform, Some(entity_world));
    entity.mesh_node = Some(0);
    entity.skin = Some(Box::new(RenderSkin {
        skin_index: 0,
        joint_world_matrices,
    }));
    entity
}

/// Build Kiln [`RenderEntity`] items for every resolved bone-socket attachment (weapons, shields,
/// helmets, armor pieces) tracking live animated bones.
pub fn moldpack_socket_render_entities(resolved: &[ResolvedSocketTransform]) -> Vec<RenderEntity> {
    resolved
        .iter()
        .map(|att| {
            let transform = engine_assets::NodeTransform {
                translation: att.translation,
                rotation: att.rotation,
                scale: att.scale,
            };
            let entity_id = format!("{}:socket:{}", att.owner_id, att.attachment_id);
            base_moldpack_render_entity(
                &entity_id,
                &att.child_asset_id,
                &transform,
                Some(att.world_matrix),
            )
        })
        .collect()
}

/// Build the complete [`RenderEntity`] list for a GPU-skinned `MOLDPAK1` character plus all
/// socket-attached props bound in [`MoldPackBoneSockets`].
pub fn build_moldpack_character_entities(
    owner_id: &str,
    character_asset_id: &str,
    transform: &engine_assets::NodeTransform,
    evaluator: &MoldPackPoseEvaluator,
    pose: &EvaluatedPose,
    sockets: &MoldPackBoneSockets,
) -> Vec<RenderEntity> {
    let owner_world = transform.matrix();
    let resolved = sockets.resolve_owner_attachments(owner_id, evaluator, pose, owner_world);
    let mut entities = Vec::with_capacity(1 + resolved.len());
    entities.push(moldpack_skinned_render_entity(
        owner_id,
        character_asset_id,
        transform,
        pose,
    ));
    entities.extend(moldpack_socket_render_entities(&resolved));
    entities
}

fn base_moldpack_render_entity(
    entity_id: &str,
    asset_id: &str,
    transform: &engine_assets::NodeTransform,
    world_matrix: Option<[[f32; 4]; 4]>,
) -> RenderEntity {
    RenderEntity {
        id: entity_id.to_owned(),
        label: entity_id.to_owned(),
        kind: "mesh".to_owned(),
        translation: transform.translation,
        rotation: transform.rotation,
        scale: transform.scale,
        color: [1.0, 1.0, 1.0],
        role: "actor".to_owned(),
        active: true,
        mesh_id: Some(asset_id.to_owned()),
        procedural_mesh: None,
        instance_set: None,
        instance_burst: None,
        gpu_particle_emitter: None,
        gpu_particle_state: None,
        terrain: None,
        environment_lighting: None,
        reflection_probe: None,
        lightmap: None,
        debug_draw: None,
        decal: None,
        mesh_node: None,
        skin: None,
        sprite_skin: None,
        morph_weights: None,
        roughness: 0.5,
        metallic: 0.0,
        material_override: false,
        color_texture: None,
        material_features: None,
        surface: None,
        render_pipeline: None,
        view_texture: None,
        light: None,
        light2d: None,
        light2d_environment: None,
        light2d_receiver: None,
        light2d_occluder: None,
        lod: None,
        mesh_lod: None,
        pixel_snap: None,
        dither_fade: None,
        world_matrix,
        sprite: None,
        tilemap: None,
        camera2d: None,
    }
}

/// Camera and lighting configuration for deterministic headless `.moldpack` visual captures.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug, PartialEq)]
pub struct MoldPackCaptureConfig {
    pub target: [f32; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    pub fov_y: f32,
    pub shadows: bool,
}

#[cfg(not(target_arch = "wasm32"))]
impl Default for MoldPackCaptureConfig {
    fn default() -> Self {
        Self {
            target: [0.0, 1.0, 0.0],
            yaw: 0.25,
            pitch: 0.15,
            distance: 4.5,
            fov_y: 0.8,
            shadows: false,
        }
    }
}

/// Deterministic headless RGBA8 + PNG render capture of a `.moldpack` scene.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug)]
pub struct MoldPackVisualCapture {
    pub frame: super::CapturedFrame,
    pub png_bytes: Vec<u8>,
    pub pixel_sha256: String,
    pub non_background_pixels: usize,
    /// `[min_x, min_y, max_x, max_y]` inclusive silhouette bounding box over foreground pixels.
    pub silhouette_bounds: Option<[u32; 4]>,
}

/// Quantitative pixel difference between two headless `.moldpack` visual captures.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug, PartialEq)]
pub struct MoldPackFrameDelta {
    pub changed_pixels: usize,
    pub mean_abs_rgb_diff: f32,
    pub max_channel_diff: u8,
    pub sha256_a: String,
    pub sha256_b: String,
}

/// Compare two same-sized headless `.moldpack` captures and report pixel-level frame delta.
#[cfg(not(target_arch = "wasm32"))]
pub fn compare_moldpack_captures(
    a: &MoldPackVisualCapture,
    b: &MoldPackVisualCapture,
) -> Result<MoldPackFrameDelta, RenderError> {
    if a.frame.width != b.frame.width || a.frame.height != b.frame.height {
        return Err(error(
            "MoldPackVisualCapture comparison requires identical frame dimensions",
        ));
    }
    let pixel_count = (a.frame.width as usize) * (a.frame.height as usize);
    let mut changed_pixels = 0usize;
    let mut sum_abs_rgb = 0u64;
    let mut max_channel_diff = 0u8;
    for (pa, pb) in a
        .frame
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.frame.rgba.as_chunks::<4>().0.iter())
    {
        let dr = pa[0].abs_diff(pb[0]);
        let dg = pa[1].abs_diff(pb[1]);
        let db = pa[2].abs_diff(pb[2]);
        let m = dr.max(dg).max(db);
        if m > 0 {
            changed_pixels += 1;
        }
        if m > max_channel_diff {
            max_channel_diff = m;
        }
        sum_abs_rgb += u64::from(dr) + u64::from(dg) + u64::from(db);
    }
    let mean_abs_rgb_diff = if pixel_count > 0 {
        sum_abs_rgb as f32 / (pixel_count as f32 * 3.0)
    } else {
        0.0
    };
    Ok(MoldPackFrameDelta {
        changed_pixels,
        mean_abs_rgb_diff,
        max_channel_diff,
        sha256_a: a.pixel_sha256.clone(),
        sha256_b: b.pixel_sha256.clone(),
    })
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

    /// Configure deterministic GPU foliage wind parameters (`COLOR_0` vertex sway in WGSL).
    pub fn set_moldpack_wind(&mut self, params: MoldPackWindParams) {
        if self.moldpack_wind != params {
            self.moldpack_wind = params;
            if self.shadows {
                self.shadow_cache.invalidate_all();
            }
        }
    }

    /// Current deterministic GPU foliage wind parameters.
    pub fn moldpack_wind(&self) -> MoldPackWindParams {
        self.moldpack_wind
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

    /// Import every LOD (e.g. `LOD0`, `LOD1`, `LOD2` cross-card impostor) of a `MOLDPAK1`
    /// [`PackAsset`] under deterministic 64-character SHA-256 asset IDs derived from
    /// `(base_asset_id_prefix, asset.name, lod_index)`.
    pub fn import_moldpack_all_lods(
        &mut self,
        base_asset_id_prefix: &str,
        asset: &PackAsset,
        compressed_textures: &[PackCompressedTexture],
    ) -> Result<MoldPackLodSet, RenderError> {
        if asset.lods.is_empty() {
            return Err(error(format!(
                "PackAsset '{}' has no LOD meshes to import",
                asset.name
            )));
        }
        let mut lods = Vec::with_capacity(asset.lods.len());
        for (lod_index, mesh) in asset.lods.iter().enumerate() {
            let mut hasher = sha2::Sha256::new();
            hasher.update(base_asset_id_prefix.as_bytes());
            hasher.update(b":");
            hasher.update(asset.name.as_bytes());
            hasher.update(b":lod");
            hasher.update((lod_index as u64).to_le_bytes());
            let asset_id = format!("{:x}", hasher.finalize());
            self.import_moldpack_asset(&asset_id, asset, lod_index, compressed_textures)?;
            let min = Vec3::from_array(mesh.bounds.0);
            let max = Vec3::from_array(mesh.bounds.1);
            let radius = ((max - min).length() * 0.5).max(0.25);
            lods.push(MoldPackImportedLod {
                lod_index,
                asset_id,
                bounds_min: mesh.bounds.0,
                bounds_max: mesh.bounds.1,
                bounding_radius: radius,
            });
        }
        Ok(MoldPackLodSet {
            asset_name: asset.name.clone(),
            lods,
        })
    }

    /// Atomically hot-reload one `MOLDPAK1` [`PackAsset`] in-place under `asset_id` without
    /// tearing down the renderer or leaking old GPU resources.
    ///
    /// Validation and CPU preparation complete before mutating live renderer state; if GPU
    /// upload fails (for example, exceeding adapter limits or budgets), the previous resident
    /// asset is restored intact.
    pub fn reload_moldpack_asset(
        &mut self,
        asset_id: &str,
        asset: &PackAsset,
        lod_index: usize,
        compressed_textures: &[PackCompressedTexture],
        batch_cache: Option<&mut MoldPackBatchCache>,
    ) -> Result<MoldPackReloadReport, RenderError> {
        self.require_upload_idle()?;
        let prepared = PreparedMesh::from_moldpack_asset_with_features(
            asset,
            lod_index,
            compressed_textures,
            self.bc_textures_supported,
            self.etc2_textures_supported,
        )
        .map_err(error)?;

        let previous = self.assets.remove(asset_id);
        match self.import_prepared_mesh(asset_id, prepared) {
            Ok(_) => {
                drop(previous);
                let invalidated_batches =
                    batch_cache.map_or(0, |cache| cache.invalidate_asset(&asset.name));
                Ok(MoldPackReloadReport {
                    reloaded_assets: vec![asset_id.to_owned()],
                    geometry_generation: self.geometry_generation,
                    invalidated_batches,
                })
            }
            Err(err) => {
                if let Some(prev) = previous {
                    self.assets.insert(asset_id.to_owned(), prev);
                }
                Err(err)
            }
        }
    }

    /// Atomically decode and hot-reload all assets mapped in `asset_ids_by_name` from updated
    /// `.moldpack` bytes in-place without tearing down the renderer.
    ///
    /// Every mapped asset is decoded and validated before any live renderer cache entry is
    /// replaced; on any error, all previously loaded assets remain intact.
    pub fn reload_moldpack_bytes(
        &mut self,
        bytes: &[u8],
        asset_ids_by_name: &BTreeMap<String, String>,
        lod_index: usize,
        mut batch_cache: Option<&mut MoldPackBatchCache>,
    ) -> Result<MoldPackReloadReport, RenderError> {
        self.require_upload_idle()?;
        let loaded = load_moldpack_bytes(bytes).map_err(error)?;

        // Stage 1: Validate & prepare every target asset off-renderer before mutating state.
        let mut staged: Vec<(String, String, PreparedMesh)> =
            Vec::with_capacity(asset_ids_by_name.len());
        for (asset_name, asset_id) in asset_ids_by_name {
            let asset = loaded
                .pack
                .assets
                .iter()
                .find(|a| &a.name == asset_name)
                .ok_or_else(|| {
                    error(format!(
                        "Hot-reload MOLDPAK1 archive does not contain asset '{asset_name}'"
                    ))
                })?;
            let prepared = PreparedMesh::from_moldpack_asset_with_features(
                asset,
                lod_index,
                &loaded.compressed_textures,
                self.bc_textures_supported,
                self.etc2_textures_supported,
            )
            .map_err(error)?;
            staged.push((asset_name.clone(), asset_id.clone(), prepared));
        }

        // Stage 2: Swap assets in-place with full rollback if any upload fails.
        let mut stashed = Vec::with_capacity(staged.len());
        let mut reloaded_assets = Vec::with_capacity(staged.len());
        let mut invalidated_batches = 0usize;

        for (asset_name, asset_id, prepared) in staged {
            let previous = self.assets.remove(&asset_id);
            match self.import_prepared_mesh(&asset_id, prepared) {
                Ok(_) => {
                    stashed.push((asset_id.clone(), previous));
                    reloaded_assets.push(asset_id);
                    if let Some(cache) = batch_cache.as_deref_mut() {
                        invalidated_batches += cache.invalidate_asset(&asset_name);
                    }
                }
                Err(err) => {
                    if let Some(prev) = previous {
                        self.assets.insert(asset_id, prev);
                    }
                    for (prev_id, prev_asset) in stashed.into_iter().rev() {
                        if let Some(prev) = prev_asset {
                            self.assets.insert(prev_id, prev);
                        } else {
                            self.assets.remove(&prev_id);
                        }
                    }
                    return Err(err);
                }
            }
        }

        drop(stashed);
        Ok(MoldPackReloadReport {
            reloaded_assets,
            geometry_generation: self.geometry_generation,
            invalidated_batches,
        })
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

    /// Configure camera and environment for deterministic headless `.moldpack` visual captures.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn configure_moldpack_capture(
        &mut self,
        config: &MoldPackCaptureConfig,
    ) -> Result<(), RenderError> {
        self.set_grid(false);
        self.set_gizmos(false);
        self.set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": config.target,
                "yaw": config.yaw,
                "pitch": config.pitch,
                "distance": config.distance,
                "ortho_height": config.distance,
                "fov_y": config.fov_y,
                "near": 0.1,
                "far": 100.0
            })
            .to_string(),
        )?;
        self.set_environment(
            &serde_json::json!({
                "shadows": config.shadows,
                "fog_density": 0.0
            })
            .to_string(),
        )?;
        Ok(())
    }

    /// Render `entities` headlessly, read back RGBA8 + PNG bytes, and compute deterministic
    /// foreground silhouette bounds relative to the clear background color.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn capture_moldpack_frame(
        &mut self,
        entities: &[RenderEntity],
    ) -> Result<MoldPackVisualCapture, RenderError> {
        self.draw_entities(entities, &[])?;
        let frame = self.capture_rgba()?;
        let png_bytes = frame.png_bytes()?;
        let pixel_sha256 = frame.pixel_sha256();
        let bg = [frame.rgba[0], frame.rgba[1], frame.rgba[2]];
        let mut non_background_pixels = 0usize;
        let mut min_x = u32::MAX;
        let mut min_y = u32::MAX;
        let mut max_x = 0u32;
        let mut max_y = 0u32;

        for y in 0..frame.height {
            for x in 0..frame.width {
                let idx = ((y * frame.width + x) * 4) as usize;
                let dr = frame.rgba[idx].abs_diff(bg[0]);
                let dg = frame.rgba[idx + 1].abs_diff(bg[1]);
                let db = frame.rgba[idx + 2].abs_diff(bg[2]);
                if dr.max(dg).max(db) > 4 {
                    non_background_pixels += 1;
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x);
                    max_y = max_y.max(y);
                }
            }
        }
        let silhouette_bounds = (non_background_pixels > 0).then_some([min_x, min_y, max_x, max_y]);

        Ok(MoldPackVisualCapture {
            frame,
            png_bytes,
            pixel_sha256,
            non_background_pixels,
            silhouette_bounds,
        })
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

    #[cfg(not(target_arch = "wasm32"))]
    fn make_box_mesh(name: &str, min: [f32; 3], max: [f32; 3]) -> PackMesh {
        let [x0, y0, z0] = min;
        let [x1, y1, z1] = max;
        let positions = vec![
            // +Z
            [x0, y0, z1],
            [x1, y0, z1],
            [x1, y1, z1],
            [x0, y1, z1],
            // -Z
            [x1, y0, z0],
            [x0, y0, z0],
            [x0, y1, z0],
            [x1, y1, z0],
            // +X
            [x1, y0, z1],
            [x1, y0, z0],
            [x1, y1, z0],
            [x1, y1, z1],
            // -X
            [x0, y0, z0],
            [x0, y0, z1],
            [x0, y1, z1],
            [x0, y1, z0],
            // +Y
            [x0, y1, z1],
            [x1, y1, z1],
            [x1, y1, z0],
            [x0, y1, z0],
            // -Y
            [x0, y0, z0],
            [x1, y0, z0],
            [x1, y0, z1],
            [x0, y0, z1],
        ];
        let normals = vec![
            [0.0, 0.0, 1.0],
            [0.0, 0.0, 1.0],
            [0.0, 0.0, 1.0],
            [0.0, 0.0, 1.0],
            [0.0, 0.0, -1.0],
            [0.0, 0.0, -1.0],
            [0.0, 0.0, -1.0],
            [0.0, 0.0, -1.0],
            [1.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [-1.0, 0.0, 0.0],
            [-1.0, 0.0, 0.0],
            [-1.0, 0.0, 0.0],
            [-1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, -1.0, 0.0],
            [0.0, -1.0, 0.0],
            [0.0, -1.0, 0.0],
            [0.0, -1.0, 0.0],
        ];
        let mut indices = Vec::with_capacity(36);
        for f in 0..6u32 {
            let b = f * 4;
            indices.extend_from_slice(&[b, b + 1, b + 2, b, b + 2, b + 3]);
        }
        let uvs = vec![[0.0, 0.0]; positions.len()];
        let tangents = vec![[1.0, 0.0, 0.0, 1.0]; positions.len()];
        PackMesh {
            name: name.into(),
            lod_level: 0,
            positions,
            normals,
            uvs,
            tangents,
            colors: Vec::new(),
            indices: indices.clone(),
            submeshes: vec![PackSubMesh {
                material_index: 0,
                material_slot: 0,
                index_offset: 0,
                index_count: indices.len() as u32,
            }],
            bounds: (min, max),
            max_distance_error: 0.0,
            max_normal_error_deg: 0.0,
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn make_animated_character_pack_asset(color: [f32; 4]) -> PackAsset {
        use engine_assets::moldpack::{Clip, Frame, PackSocket, Pose, PoseKey};

        let id_rot = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let rot_z = |angle: f32| {
            let (s, c) = angle.sin_cos();
            [[c, -s, 0.0], [s, c, 0.0], [0.0, 0.0, 1.0]]
        };

        // 4 bones: root (0,0,0) -> spine (0,0.8,0) -> arm_r (0.45,0.5,0) -> hand_r (0.55,0,0)
        let rest_t = [
            [0.0, 0.0, 0.0],
            [0.0, 0.8, 0.0],
            [0.45, 0.5, 0.0],
            [0.55, 0.0, 0.0],
        ];
        let parents: [Option<u32>; 4] = [None, Some(0), Some(1), Some(2)];
        let names = ["root", "spine", "arm_r", "hand_r"];
        let mut world = Vec::new();
        let mut bones = Vec::new();
        for i in 0..4 {
            let local = Mat4::from_translation(Vec3::from_array(rest_t[i]));
            let w = match parents[i] {
                Some(p) => world[p as usize] * local,
                None => local,
            };
            world.push(w);
            bones.push(PackBone {
                index: i as u32,
                name: names[i].into(),
                parent: parents[i],
                rest_translation: rest_t[i],
                rest_rotation: id_rot,
                inverse_bind_matrix: w.inverse().to_cols_array(),
            });
        }

        // Torso box bound to spine (bone 1) + arm box bound to arm_r/hand_r (bones 2/3).
        let torso = make_box_mesh("torso", [-0.35, 0.0, -0.25], [0.35, 1.45, 0.25]);
        let arm = make_box_mesh("arm", [0.35, 1.12, -0.14], [1.10, 1.42, 0.14]);
        let torso_verts = torso.positions.len();
        let arm_verts = arm.positions.len();
        let mut positions = torso.positions;
        positions.extend(arm.positions);
        let mut normals = torso.normals;
        normals.extend(arm.normals);
        let mut indices = torso.indices;
        indices.extend(arm.indices.into_iter().map(|i| i + torso_verts as u32));
        let mut joints = vec![[1u16, 0, 0, 0]; torso_verts];
        joints.extend(vec![[2u16, 3, 0, 0]; arm_verts]);
        let mut weights = vec![[1.0f32, 0.0, 0.0, 0.0]; torso_verts];
        weights.extend(vec![[0.6f32, 0.4, 0.0, 0.0]; arm_verts]);

        let rest_frames = || {
            rest_t
                .iter()
                .map(|&t| Frame {
                    translation: t,
                    rotation: id_rot,
                })
                .collect::<Vec<_>>()
        };
        let mut swing_frames = rest_frames();
        swing_frames[1].rotation = rot_z(0.28);
        swing_frames[2].rotation = rot_z(1.15);
        swing_frames[3].rotation = rot_z(0.55);

        let skin = PackSkin {
            bones,
            joints,
            weights,
            morph_targets: Vec::new(),
            clips: vec![
                Clip {
                    name: "idle".into(),
                    keys: vec![
                        PoseKey {
                            time: 0.0,
                            pose: Pose {
                                local_transforms: rest_frames(),
                                morph_weights: BTreeMap::new(),
                            },
                        },
                        PoseKey {
                            time: 1.0,
                            pose: Pose {
                                local_transforms: rest_frames(),
                                morph_weights: BTreeMap::new(),
                            },
                        },
                    ],
                    events: Vec::new(),
                },
                Clip {
                    name: "attack".into(),
                    keys: vec![
                        PoseKey {
                            time: 0.0,
                            pose: Pose {
                                local_transforms: rest_frames(),
                                morph_weights: BTreeMap::new(),
                            },
                        },
                        PoseKey {
                            time: 0.5,
                            pose: Pose {
                                local_transforms: swing_frames,
                                morph_weights: BTreeMap::new(),
                            },
                        },
                        PoseKey {
                            time: 1.0,
                            pose: Pose {
                                local_transforms: rest_frames(),
                                morph_weights: BTreeMap::new(),
                            },
                        },
                    ],
                    events: Vec::new(),
                },
            ],
            ragdoll_capsules: Vec::new(),
            sockets: vec![PackSocket {
                name: "weapon_hand_r".into(),
                bone_index: 3,
                bone_name: "hand_r".into(),
                local_translation: [0.05, 0.0, 0.0],
                local_rotation_quat: [0.0, 0.0, 0.0, 1.0],
            }],
        };

        let uvs = vec![[0.0, 0.0]; positions.len()];
        let tangents = vec![[1.0, 0.0, 0.0, 1.0]; positions.len()];
        PackAsset {
            name: "hero_skinned".into(),
            materials: vec![PackMaterial {
                name: Some("hero_armor".into()),
                base_color: color,
                metallic: 0.25,
                roughness: 0.45,
                ..PackMaterial::default()
            }],
            textures: Vec::new(),
            lods: vec![PackMesh {
                name: "hero_skinned_lod0".into(),
                lod_level: 0,
                positions,
                normals,
                uvs,
                tangents,
                colors: Vec::new(),
                indices: indices.clone(),
                submeshes: vec![PackSubMesh {
                    material_index: 0,
                    material_slot: 0,
                    index_offset: 0,
                    index_count: indices.len() as u32,
                }],
                bounds: ([-0.35, 0.0, -0.25], [1.10, 1.45, 0.25]),
                max_distance_error: 0.0,
                max_normal_error_deg: 0.0,
            }],
            colliders: Vec::new(),
            skin: Some(skin),
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn make_weapon_pack_asset(color: [f32; 4]) -> PackAsset {
        PackAsset {
            name: "socket_sword".into(),
            materials: vec![PackMaterial {
                name: Some("sword_steel".into()),
                base_color: color,
                metallic: 0.65,
                roughness: 0.25,
                ..PackMaterial::default()
            }],
            textures: Vec::new(),
            lods: vec![make_box_mesh(
                "socket_sword_lod0",
                [-0.08, 0.0, -0.06],
                [0.08, 0.95, 0.06],
            )],
            colliders: Vec::new(),
            skin: None,
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn moldpack_live_gpu_skinning_bone_sockets_and_headless_visual_capture_delta() {
        let Ok(mut renderer) =
            pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        else {
            return;
        };
        renderer
            .configure_moldpack_capture(&MoldPackCaptureConfig {
                target: [0.35, 1.0, 0.0],
                yaw: 0.0,
                pitch: 0.12,
                distance: 4.2,
                fov_y: 0.85,
                shadows: false,
            })
            .unwrap();

        let hero_id = format!("{:064x}", 0x5100_u64);
        let sword_id = format!("{:064x}", 0x5101_u64);
        let hero_asset = make_animated_character_pack_asset([0.22, 0.52, 0.82, 1.0]);
        let sword_asset = make_weapon_pack_asset([0.92, 0.78, 0.25, 1.0]);
        renderer
            .import_moldpack_asset(&hero_id, &hero_asset, 0, &[])
            .unwrap();
        renderer
            .import_moldpack_asset(&sword_id, &sword_asset, 0, &[])
            .unwrap();

        let evaluator =
            MoldPackPoseEvaluator::from_pack_skin(hero_asset.skin.as_ref().unwrap()).unwrap();
        let blender = MoldPackAnimBlender::new(evaluator.clone());

        let mut sockets = MoldPackBoneSockets::new();
        sockets
            .attach_to_bone_socket(
                "hero-actor",
                "main_hand_sword",
                "weapon_hand_r",
                engine_assets::NodeTransform {
                    translation: [0.0, 0.0, 0.0],
                    rotation: [0.0, 0.0, 0.0, 1.0],
                    scale: [1.0, 1.0, 1.0],
                },
                &sword_id,
            )
            .unwrap();

        let hero_tf = engine_assets::NodeTransform {
            translation: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
        };

        // Frame A at t=0.0 (idle/attack start)
        let pose_t0 = evaluator.evaluate_clip("attack", 0.0, true).unwrap();
        let entities_t0 = build_moldpack_character_entities(
            "hero-actor",
            &hero_id,
            &hero_tf,
            &evaluator,
            &pose_t0,
            &sockets,
        );
        assert_eq!(entities_t0.len(), 2);
        pollster::block_on(
            renderer
                .prepare_scene_render_pipeline(&entities_t0)
                .unwrap(),
        )
        .unwrap();
        let cap_t0 = renderer.capture_moldpack_frame(&entities_t0).unwrap();

        // Confirm valid PNG header, non-blank output, valid silhouette, and exact GPU skin upload bytes.
        assert!(cap_t0.png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(
            cap_t0.non_background_pixels > 200,
            "t=0.0 capture must be visibly non-blank (got {} fg pixels)",
            cap_t0.non_background_pixels
        );
        let bounds_t0 = cap_t0
            .silhouette_bounds
            .expect("t=0.0 capture must have valid silhouette bounds");
        assert!(bounds_t0[0] < bounds_t0[2] && bounds_t0[1] < bounds_t0[3]);
        let caps_t0: serde_json::Value =
            serde_json::from_str(&renderer.capabilities_json()).unwrap();
        assert_eq!(caps_t0["skinning"]["skin_palettes_uploaded"], 1);
        assert_eq!(caps_t0["skinning"]["skin_bytes_uploaded"], (4 * 64) as u64);

        // Frame B at t=0.5 (blended idle->attack peak swing)
        let pose_t5 = blender
            .crossfade_clips("idle", 0.5, true, "attack", 0.5, true, 0.9)
            .unwrap();
        let entities_t5 = build_moldpack_character_entities(
            "hero-actor",
            &hero_id,
            &hero_tf,
            &evaluator,
            &pose_t5,
            &sockets,
        );
        let cap_t5 = renderer.capture_moldpack_frame(&entities_t5).unwrap();
        assert!(cap_t5.png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(cap_t5.non_background_pixels > 200);
        let bounds_t5 = cap_t5
            .silhouette_bounds
            .expect("t=0.5 capture must have valid silhouette bounds");
        assert!(bounds_t5[0] < bounds_t5[2] && bounds_t5[1] < bounds_t5[3]);

        // Measurable visual frame delta between animation timestamps t=0.0 and t=0.5!
        let delta = compare_moldpack_captures(&cap_t0, &cap_t5).unwrap();
        assert_ne!(delta.sha256_a, delta.sha256_b);
        assert!(
            delta.changed_pixels > 100,
            "t=0.0 vs t=0.5 skinned animation + socket swing must produce measurable frame delta: {delta:?}"
        );
        assert!(
            delta.mean_abs_rgb_diff > 0.3,
            "mean RGB diff must be clearly measurable: {delta:?}"
        );
        assert!(renderer.fault.lock().unwrap().is_none());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn moldpack_hot_reload_replaces_asset_atomically_updates_pixels_and_leaks_zero_resources() {
        let Ok(mut renderer) = pollster::block_on(SceneRenderer::create_native_offscreen([96, 96]))
        else {
            return;
        };
        renderer
            .configure_moldpack_capture(&MoldPackCaptureConfig {
                target: [0.0, 0.5, 0.0],
                yaw: 0.0,
                pitch: 0.1,
                distance: 3.0,
                fov_y: 0.8,
                shadows: false,
            })
            .unwrap();

        let prop_id = format!("{:064x}", 0x6200_u64);
        let asset_v1 = make_weapon_pack_asset([0.15, 0.25, 0.90, 1.0]);
        renderer
            .import_moldpack_asset(&prop_id, &asset_v1, 0, &[])
            .unwrap();
        let initial_asset_count = renderer.assets.len();

        let mut cache = MoldPackBatchCache::new();
        let batch = InstanceBatch {
            asset_name: "socket_sword".into(),
            lod_index: 0,
            transforms: vec![Mat4::IDENTITY.to_cols_array()],
            generation: 1,
            dirty: true,
        };
        assert!(
            renderer
                .import_moldpack_instance_batch(&batch, &mut cache)
                .unwrap()
                .is_some()
        );
        assert_eq!(cache.len(), 1);

        let tf = engine_assets::NodeTransform {
            translation: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
        };
        let entities = [base_moldpack_render_entity("prop", &prop_id, &tf, None)];
        pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
        let cap_v1 = renderer.capture_moldpack_frame(&entities).unwrap();
        assert!(cap_v1.non_background_pixels > 50);

        // 1. Failed hot-reload (corrupt bytes) must roll back cleanly without touching live asset!
        let mut map = BTreeMap::new();
        map.insert("socket_sword".to_owned(), prop_id.clone());
        assert!(
            renderer
                .reload_moldpack_bytes(b"NOT_A_MOLDPACK", &map, 0, Some(&mut cache))
                .is_err()
        );
        assert_eq!(renderer.assets.len(), initial_asset_count);
        assert_eq!(cache.len(), 1);
        let cap_after_err = renderer.capture_moldpack_frame(&entities).unwrap();
        assert_eq!(cap_after_err.pixel_sha256, cap_v1.pixel_sha256);

        // 2. Repeated atomic hot-reloads via reload_moldpack_bytes & reload_moldpack_asset:
        //    zero resource growth, monotonic geometry_generation, batch cache invalidation, and visible pixel update!
        let mut prev_gen = renderer.geometry_generation;
        let colors = [
            [0.95, 0.20, 0.15, 1.0],
            [0.15, 0.90, 0.25, 1.0],
            [0.95, 0.85, 0.15, 1.0],
        ];
        for (idx, color) in colors.into_iter().enumerate() {
            let updated_asset = make_weapon_pack_asset(color);
            let report = if idx % 2 == 0 {
                let pack = engine_assets::moldpack::MoldPack {
                    assets: vec![updated_asset],
                    scenes: Vec::new(),
                };
                let bytes = pack.to_bytes().unwrap();
                renderer
                    .reload_moldpack_bytes(&bytes, &map, 0, Some(&mut cache))
                    .unwrap()
            } else {
                renderer
                    .reload_moldpack_asset(&prop_id, &updated_asset, 0, &[], Some(&mut cache))
                    .unwrap()
            };
            assert_eq!(report.reloaded_assets, vec![prop_id.clone()]);
            assert!(report.geometry_generation > prev_gen);
            prev_gen = report.geometry_generation;
            assert_eq!(
                renderer.assets.len(),
                initial_asset_count,
                "in-place hot-reload must not leak or duplicate asset entries"
            );
            if idx == 0 {
                assert_eq!(report.invalidated_batches, 1);
                assert!(cache.is_empty());
            }
        }

        let cap_v_final = renderer.capture_moldpack_frame(&entities).unwrap();
        let delta = compare_moldpack_captures(&cap_v1, &cap_v_final).unwrap();
        assert_ne!(delta.sha256_a, delta.sha256_b);
        assert!(
            delta.changed_pixels > 50,
            "hot-reloaded material color must visibly update rendered pixels: {delta:?}"
        );
        assert!(renderer.fault.lock().unwrap().is_none());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn per_vertex_color_renders_and_respects_material_use_vertex_color_toggle() {
        let Ok(mut renderer) = pollster::block_on(SceneRenderer::create_native_offscreen([96, 96]))
        else {
            return;
        };
        renderer
            .configure_moldpack_capture(&MoldPackCaptureConfig {
                target: [0.0, 0.5, 0.0],
                yaw: 0.0,
                pitch: 0.1,
                distance: 3.0,
                fov_y: 0.8,
                shadows: false,
            })
            .unwrap();
        let mut red_asset = make_weapon_pack_asset([1.0, 1.0, 1.0, 1.0]);
        red_asset.lods[0].colors = vec![[0.95, 0.05, 0.05, 1.0]; red_asset.lods[0].positions.len()];
        let mut blue_asset = make_weapon_pack_asset([1.0, 1.0, 1.0, 1.0]);
        blue_asset.lods[0].colors =
            vec![[0.05, 0.10, 0.95, 1.0]; blue_asset.lods[0].positions.len()];
        let white_asset = make_weapon_pack_asset([1.0, 1.0, 1.0, 1.0]);

        let red_id = "e".repeat(64);
        let blue_id = "f".repeat(64);
        let white_id = "1".repeat(64);
        renderer
            .import_moldpack_asset(&red_id, &red_asset, 0, &[])
            .unwrap();
        renderer
            .import_moldpack_asset(&blue_id, &blue_asset, 0, &[])
            .unwrap();
        renderer
            .import_moldpack_asset(&white_id, &white_asset, 0, &[])
            .unwrap();

        let tf = engine_assets::NodeTransform {
            translation: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
        };
        let red_entities = [base_moldpack_render_entity("prop", &red_id, &tf, None)];
        let blue_entities = [base_moldpack_render_entity("prop", &blue_id, &tf, None)];
        let white_entities = [base_moldpack_render_entity("prop", &white_id, &tf, None)];

        pollster::block_on(
            renderer
                .prepare_scene_render_pipeline(&red_entities)
                .unwrap(),
        )
        .unwrap();
        let cap_red = renderer.capture_moldpack_frame(&red_entities).unwrap();
        let cap_blue = renderer.capture_moldpack_frame(&blue_entities).unwrap();
        let cap_white = renderer.capture_moldpack_frame(&white_entities).unwrap();
        assert!(cap_red.non_background_pixels > 50);
        let delta_rb = compare_moldpack_captures(&cap_red, &cap_blue).unwrap();
        assert!(
            delta_rb.changed_pixels > 50,
            "red vs blue per-vertex colors must produce visibly different renders: {delta_rb:?}"
        );
        assert_ne!(cap_red.pixel_sha256, cap_white.pixel_sha256);

        // Setting an authored material with `use_vertex_color: false` ignores baked vertex colors
        // and renders bit-for-bit identically to an uncolored white mesh with the same material.
        let mut white_authored = base_moldpack_render_entity("prop", &white_id, &tf, None);
        white_authored.material_override = true;
        let mut red_ignored = base_moldpack_render_entity("prop", &red_id, &tf, None);
        red_ignored.material_override = true;
        red_ignored.material_features = Some(Box::new(engine_core::RenderMaterialFeatures {
            use_vertex_color: false,
            ..Default::default()
        }));
        let mut blue_ignored = base_moldpack_render_entity("prop", &blue_id, &tf, None);
        blue_ignored.material_override = true;
        blue_ignored.material_features = Some(Box::new(engine_core::RenderMaterialFeatures {
            use_vertex_color: false,
            ..Default::default()
        }));
        let cap_white_authored = renderer.capture_moldpack_frame(&[white_authored]).unwrap();
        let cap_red_off = renderer.capture_moldpack_frame(&[red_ignored]).unwrap();
        let cap_blue_off = renderer.capture_moldpack_frame(&[blue_ignored]).unwrap();
        assert_eq!(cap_red_off.pixel_sha256, cap_blue_off.pixel_sha256);
        assert_eq!(cap_red_off.pixel_sha256, cap_white_authored.pixel_sha256);
        assert!(renderer.fault.lock().unwrap().is_none());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn moldpack_full_world_splatmap_wind_sway_lod_and_skinned_capture() {
        use engine_assets::moldpack::PackTexture;
        use std::io::Cursor;

        let Ok(mut renderer) =
            pollster::block_on(SceneRenderer::create_native_offscreen([160, 160]))
        else {
            return;
        };
        renderer
            .configure_moldpack_capture(&MoldPackCaptureConfig {
                target: [0.0, 1.0, 0.0],
                yaw: 0.25,
                pitch: 0.28,
                distance: 7.5,
                fov_y: 0.82,
                shadows: false,
            })
            .unwrap();

        // 1. Build a 4-channel RGBA splatmap PNG (16x16):
        //    NW = pure Grass (R), NE = pure Dirt (G), SW = pure Road Cobble (A), SE = Cliff (B)
        let mut splat_rgba = vec![0u8; 16 * 16 * 4];
        for y in 0..16usize {
            for x in 0..16usize {
                let idx = (y * 16 + x) * 4;
                let px = match (x < 8, y < 8) {
                    (true, true) => [255, 0, 0, 0],   // Grass (R)
                    (false, true) => [0, 255, 0, 0],  // Dirt (G)
                    (true, false) => [0, 0, 0, 255],  // Road Cobble (A)
                    (false, false) => [0, 0, 255, 0], // Cliff Rock (B)
                };
                splat_rgba[idx..idx + 4].copy_from_slice(&px);
            }
        }
        let mut splat_png = Cursor::new(Vec::new());
        image::write_buffer_with_format(
            &mut splat_png,
            &splat_rgba,
            16,
            16,
            image::ExtendedColorType::Rgba8,
            image::ImageFormat::Png,
        )
        .unwrap();

        // Terrain chunk with flat quad + steep cliff wall (`abs(normal.y) < 0.72`).
        let terrain_asset = PackAsset {
            name: "ribstone_terrain_chunk_0".into(),
            materials: vec![PackMaterial {
                name: Some("terrain_splat".into()),
                base_color: [1.0, 1.0, 1.0, 1.0],
                roughness: 0.85,
                metallic: 0.0,
                base_color_texture: Some(TextureReference {
                    uri: "ribstone_terrain_splatmap.png".into(),
                    tex_coord: 0,
                }),
                ..PackMaterial::default()
            }],
            textures: vec![PackTexture {
                uri: "ribstone_terrain_splatmap.png".into(),
                png_bytes: splat_png.into_inner(),
            }],
            lods: vec![PackMesh {
                name: "terrain_chunk_lod0".into(),
                lod_level: 0,
                positions: vec![
                    // Ground quad (y = 0)
                    [-4.0, 0.0, -4.0],
                    [4.0, 0.0, -4.0],
                    [4.0, 0.0, 4.0],
                    [-4.0, 0.0, 4.0],
                    // Steep cliff ridge at back (normal ~ [0, 0.25, 0.96], abs(ny) < 0.72)
                    [-4.0, 0.0, -3.5],
                    [4.0, 0.0, -3.5],
                    [4.0, 2.2, -4.0],
                    [-4.0, 2.2, -4.0],
                ],
                normals: vec![
                    [0.0, 1.0, 0.0],
                    [0.0, 1.0, 0.0],
                    [0.0, 1.0, 0.0],
                    [0.0, 1.0, 0.0],
                    [0.0, 0.22, 0.975],
                    [0.0, 0.22, 0.975],
                    [0.0, 0.22, 0.975],
                    [0.0, 0.22, 0.975],
                ],
                uvs: vec![
                    [0.0, 0.0],
                    [1.0, 0.0],
                    [1.0, 1.0],
                    [0.0, 1.0],
                    [0.0, 0.0],
                    [1.0, 0.0],
                    [1.0, 1.0],
                    [0.0, 1.0],
                ],
                tangents: vec![[1.0, 0.0, 0.0, 1.0]; 8],
                colors: Vec::new(),
                indices: vec![0, 2, 1, 0, 3, 2, 4, 5, 6, 4, 6, 7],
                submeshes: vec![PackSubMesh {
                    material_index: 0,
                    material_slot: 0,
                    index_offset: 0,
                    index_count: 12,
                }],
                bounds: ([-4.0, 0.0, -4.0], [4.0, 2.2, 4.0]),
                max_distance_error: 0.0,
                max_normal_error_deg: 0.0,
            }],
            colliders: Vec::new(),
            skin: None,
        };

        // 2. Build a 3-LOD wind-weighted botanical pine tree (LOD0, LOD1, LOD2 Impostor)
        //    with COLOR_0 root R==0.0 pinned and crown R==0.95 swaying.
        let make_tree_lod = |lod: u32, half_w: f32, height: f32| -> PackMesh {
            let mut m = make_box_mesh(
                &format!("botanical_pine_lod{lod}"),
                [-half_w, 0.0, -half_w],
                [half_w, height, half_w],
            );
            m.lod_level = lod;
            m.colors = m
                .positions
                .iter()
                .map(|p| {
                    let h_norm = (p[1] / height).clamp(0.0, 1.0);
                    if h_norm <= 0.05 {
                        [0.0, 0.0, 0.25, 0.45] // Pinned root (R == 0.0, G == 0.0)
                    } else {
                        [0.95, 0.70, 0.35, 0.95] // Swaying crown
                    }
                })
                .collect();
            m
        };
        let tree_asset = PackAsset {
            name: "botanical_pine_hero".into(),
            materials: vec![PackMaterial {
                name: Some("pine_canopy_foliage".into()),
                base_color: [0.18, 0.55, 0.22, 1.0],
                roughness: 0.75,
                metallic: 0.0,
                ..PackMaterial::default()
            }],
            textures: Vec::new(),
            lods: vec![
                make_tree_lod(0, 0.85, 3.2),
                make_tree_lod(1, 0.75, 3.0),
                make_tree_lod(2, 0.65, 2.8),
            ],
            colliders: Vec::new(),
            skin: None,
        };

        // 3. Build skinned hero character.
        let hero_asset = make_animated_character_pack_asset([0.78, 0.62, 0.24, 1.0]);
        let terrain_id = format!("{:064x}", 0x7100_u64);
        let hero_id = format!("{:064x}", 0x7101_u64);
        renderer
            .import_moldpack_asset(&terrain_id, &terrain_asset, 0, &[])
            .unwrap();
        renderer
            .import_moldpack_asset(&hero_id, &hero_asset, 0, &[])
            .unwrap();
        let tree_lods = renderer
            .import_moldpack_all_lods("world_v1", &tree_asset, &[])
            .unwrap();
        assert_eq!(tree_lods.lods.len(), 3);

        // Verify deterministic distance LOD switching LOD0 -> LOD1 -> LOD2 Impostor.
        let lod_sel = MoldPackLodSelector::default();
        let lod0_id = tree_lods.select_asset_id(&lod_sel, 4.0).unwrap().to_owned();
        let lod1_id = tree_lods
            .select_asset_id(&lod_sel, 15.0)
            .unwrap()
            .to_owned();
        let lod2_id = tree_lods
            .select_asset_id(&lod_sel, 50.0)
            .unwrap()
            .to_owned();
        assert_eq!(lod0_id, tree_lods.lods[0].asset_id);
        assert_eq!(lod1_id, tree_lods.lods[1].asset_id);
        assert_eq!(lod2_id, tree_lods.lods[2].asset_id);

        let evaluator =
            MoldPackPoseEvaluator::from_pack_skin(hero_asset.skin.as_ref().unwrap()).unwrap();
        let hero_pose = evaluator.evaluate_clip("attack", 0.35, true).unwrap();

        let id_tf = engine_assets::NodeTransform {
            translation: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
        };
        let tree_tf = engine_assets::NodeTransform {
            translation: [-1.4, 0.0, -0.5],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
        };
        let hero_tf = engine_assets::NodeTransform {
            translation: [1.3, 0.0, 0.4],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
        };

        let entities = vec![
            base_moldpack_render_entity("terrain", &terrain_id, &id_tf, None),
            base_moldpack_render_entity("pine_tree", &lod0_id, &tree_tf, None),
            moldpack_skinned_render_entity("hero", &hero_id, &hero_tf, &hero_pose),
        ];
        pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();

        // Render at wind_time = 0.0 vs wind_time = 1.2 (same static hero pose & camera!).
        renderer.set_moldpack_wind(MoldPackWindParams {
            time_sec: 0.0,
            strength: 1.5,
            direction_xz: [1.0, 0.25],
        });
        let cap_w0 = renderer.capture_moldpack_frame(&entities).unwrap();
        assert!(cap_w0.png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(
            cap_w0.non_background_pixels > 1000,
            "full-world capture must show terrain + tree + hero (got {} fg pixels)",
            cap_w0.non_background_pixels
        );

        // Verify splatmap biome color diversity across foreground pixels (distinct green & warm hues).
        let mut saw_green_dominant = false;
        let mut saw_warm_dominant = false;
        for px in cap_w0.frame.rgba.as_chunks::<4>().0 {
            if px[1] > px[0].saturating_add(12) && px[1] > px[2].saturating_add(12) {
                saw_green_dominant = true;
            }
            if px[0] > px[2].saturating_add(15) && px[0] > 40 {
                saw_warm_dominant = true;
            }
        }
        assert!(
            saw_green_dominant && saw_warm_dominant,
            "splatmap terrain + world capture must exhibit distinct biome color variation (green={saw_green_dominant}, warm={saw_warm_dominant})"
        );

        renderer.set_moldpack_wind(MoldPackWindParams {
            time_sec: 1.2,
            strength: 1.5,
            direction_xz: [1.0, 0.25],
        });
        let cap_w1 = renderer.capture_moldpack_frame(&entities).unwrap();
        let delta = compare_moldpack_captures(&cap_w0, &cap_w1).unwrap();
        assert_ne!(delta.sha256_a, delta.sha256_b);
        assert!(
            delta.changed_pixels > 50,
            "GPU COLOR_0 wind sway between t=0.0 and t=1.2 must produce measurable pixel delta: {delta:?}"
        );
        assert!(renderer.fault.lock().unwrap().is_none());
    }
}
