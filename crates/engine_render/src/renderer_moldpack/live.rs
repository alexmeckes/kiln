//! Reusable live `.moldpack` zone & GPU-skinned actor host built directly on [`SceneRenderer`].
//!
//! Designed for both interactive native/WebGPU 60 FPS gameplay loops and deterministic offscreen
//! playtests/captures: handles Mold Z-up → Kiln Y-up conversion, terrain splatmap auto-binding,
//! per-instance multi-LOD selection with hysteresis, BVH ground height sampling, clip blending,
//! facial morph weights, and live bone-socket equipment swapping.

use super::super::SceneRenderer;
use super::{MoldPackLodSet, moldpack_skinned_render_entity, moldpack_socket_render_entities};
use crate::{RenderError, error};
use engine_assets::NodeTransform;
use engine_assets::moldpack::{
    ClipBlendLayer, MoldPackAnimBlender, MoldPackBoneSockets, MoldPackLodSelector,
    MoldPackPoseEvaluator, PackTexture, ResolvedSocketTransform, TextureReference, TrimeshBvh,
    load_moldpack_bytes, pack_asset_is_foliage_wind, pack_material_is_splatmap,
};
use engine_core::RenderEntity;
use glam::{Mat4, Vec3};
use sha2::Digest;
use std::collections::BTreeMap;

/// Column-major `-90°` X-axis rotation mapping Mold Z-up `(x, y, z)` to Kiln Y-up `(x, z, -y)`.
pub const MOLD_Z_UP_TO_KILN_Y_UP: [[f32; 4]; 4] = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 0.0, -1.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 0.0, 1.0],
];

/// Precomputed Kiln Y-up world instance inside a live [`MoldPackLiveZone`].
#[derive(Clone, Debug)]
pub struct MoldPackZoneInstance {
    pub prototype: String,
    pub attachment_id: String,
    pub world_matrix: [[f32; 4]; 4],
    pub world_center: [f32; 3],
    pub inv_max_scale: f32,
    pub current_lod: usize,
}

/// Live streaming `.moldpack` zone loaded into [`SceneRenderer`] with multi-LOD hysteresis,
/// terrain splatmap binding, and BVH ground elevation sampling.
pub struct MoldPackLiveZone {
    zone_slug: String,
    lod_sets: BTreeMap<String, MoldPackLodSet>,
    instances: Vec<MoldPackZoneInstance>,
    bvhs: Vec<TrimeshBvh>,
    zone_lods_imported: usize,
    splatmap_assets: usize,
    wind_foliage_assets: usize,
}

impl MoldPackLiveZone {
    /// Decode and upload a compiled zone `.moldpack` into `renderer`, injecting any shared
    /// `*_splatmap*` texture onto all terrain chunks and precomputing Kiln Y-up instance transforms.
    pub fn load_from_bytes(
        renderer: &mut SceneRenderer,
        zone_slug: &str,
        bytes: &[u8],
    ) -> Result<Self, RenderError> {
        let loaded = load_moldpack_bytes(bytes).map_err(error)?;

        let shared_splatmap: Option<PackTexture> = loaded
            .pack
            .assets
            .iter()
            .flat_map(|asset| asset.textures.iter())
            .find(|tex| pack_material_is_splatmap(Some(&tex.uri)))
            .cloned();

        let mut lod_sets: BTreeMap<String, MoldPackLodSet> = BTreeMap::new();
        let mut zone_lods_imported = 0usize;
        let mut splatmap_assets = 0usize;
        let mut wind_foliage_assets = 0usize;

        for asset in &loaded.pack.assets {
            if asset.lods.is_empty() {
                continue;
            }
            let mut import_asset = asset.clone();
            let is_terrain = import_asset.name.to_ascii_lowercase().contains("terrain")
                || import_asset.materials.iter().any(|m| {
                    m.name
                        .as_deref()
                        .is_some_and(|n| n.to_ascii_lowercase().contains("terrain"))
                });
            if is_terrain && let Some(ref splat_tex) = shared_splatmap {
                if !import_asset
                    .textures
                    .iter()
                    .any(|tex| tex.uri == splat_tex.uri)
                {
                    import_asset.textures.push(splat_tex.clone());
                }
                for mat in &mut import_asset.materials {
                    if !pack_material_is_splatmap(
                        mat.base_color_texture.as_ref().map(|t| t.uri.as_str()),
                    ) {
                        mat.base_color_texture = Some(TextureReference {
                            uri: splat_tex.uri.clone(),
                            tex_coord: 0,
                        });
                    }
                }
            }

            if import_asset.materials.iter().any(|mat| {
                pack_material_is_splatmap(mat.base_color_texture.as_ref().map(|t| t.uri.as_str()))
            }) {
                splatmap_assets += 1;
            }

            let first_mat = import_asset.materials.first();
            if pack_asset_is_foliage_wind(
                &import_asset.name,
                first_mat.and_then(|m| m.name.as_deref()),
                first_mat.and_then(|m| m.alpha_mode.as_ref()),
                &import_asset.lods[0].colors,
                import_asset.skin.is_some(),
            ) {
                wind_foliage_assets += 1;
            }

            let lod_set = renderer.import_moldpack_all_lods(
                zone_slug,
                &import_asset,
                &loaded.compressed_textures,
            )?;
            zone_lods_imported += lod_set.lods.len();
            lod_sets.insert(import_asset.name, lod_set);
        }

        let z_to_y = Mat4::from_cols_array_2d(&MOLD_Z_UP_TO_KILN_Y_UP);
        let mut instances = Vec::new();
        let mut counter = 0usize;
        for scene in &loaded.pack.scenes {
            for inst in &scene.instances {
                let Some(lod_set) = lod_sets.get(&inst.prototype) else {
                    continue;
                };
                let Some(lod0) = lod_set.lods.first() else {
                    continue;
                };
                let m_mold = Mat4::from_cols_array(&inst.matrix);
                let m_kiln = z_to_y * m_mold;
                let local_mid = Vec3::new(
                    0.5 * (lod0.bounds_min[0] + lod0.bounds_max[0]),
                    0.5 * (lod0.bounds_min[1] + lod0.bounds_max[1]),
                    0.5 * (lod0.bounds_min[2] + lod0.bounds_max[2]),
                );
                let world_mid = m_kiln.transform_point3(local_mid);
                let sx = m_kiln.x_axis.truncate().length();
                let sy = m_kiln.y_axis.truncate().length();
                let sz = m_kiln.z_axis.truncate().length();
                let max_scale = sx.max(sy).max(sz).max(0.05);
                instances.push(MoldPackZoneInstance {
                    prototype: inst.prototype.clone(),
                    attachment_id: format!("inst_{counter:04}_{}", inst.prototype),
                    world_matrix: m_kiln.to_cols_array_2d(),
                    world_center: world_mid.to_array(),
                    inv_max_scale: 1.0 / max_scale,
                    current_lod: 0,
                });
                counter += 1;
            }
        }

        let bvhs = loaded.world.trimesh_bvhs.into_values().collect();
        Ok(Self {
            zone_slug: zone_slug.to_owned(),
            lod_sets,
            instances,
            bvhs,
            zone_lods_imported,
            splatmap_assets,
            wind_foliage_assets,
        })
    }

    pub fn zone_slug(&self) -> &str {
        &self.zone_slug
    }

    pub fn asset_count(&self) -> usize {
        self.lod_sets.len()
    }

    pub fn lods_imported(&self) -> usize {
        self.zone_lods_imported
    }

    pub fn instance_count(&self) -> usize {
        self.instances.len()
    }

    pub fn splatmap_assets(&self) -> usize {
        self.splatmap_assets
    }

    pub fn wind_foliage_assets(&self) -> usize {
        self.wind_foliage_assets
    }

    /// Sample walkable ground height in Kiln Y-up coordinates at `(kiln_x, kiln_z)` by raycasting
    /// the zone's baked `TrimeshBvh`s in Mold Z-up space (`mx = kiln_x, my = -kiln_z`).
    pub fn sample_ground_y(&self, kiln_x: f32, kiln_z: f32) -> f32 {
        let mx = kiln_x;
        let my = -kiln_z;
        let mut best_walkable: Option<f32> = None;
        for bvh in &self.bvhs {
            if bvh.nodes.is_empty() {
                continue;
            }
            let mut z_start = 24.0_f32;
            for _ in 0..8 {
                let Some(hit) = bvh.raycast([mx, my, z_start], [0.0, 0.0, -1.0], 60.0) else {
                    break;
                };
                if hit.normal[2] >= 0.65 {
                    best_walkable = Some(match best_walkable {
                        Some(prev) => prev.min(hit.position[2]),
                        None => hit.position[2],
                    });
                }
                z_start = hit.position[2] - 0.15;
                if z_start < -20.0 {
                    break;
                }
            }
        }
        best_walkable.unwrap_or(0.0)
    }

    /// Build Kiln [`RenderEntity`] records for all zone instances using hysteresis LOD selection
    /// relative to `cam_eye`, returning `(entities, [lod0_count, lod1_count, lod2_count])`.
    pub fn build_render_entities(
        &mut self,
        cam_eye: [f32; 3],
        selector: &MoldPackLodSelector,
    ) -> (Vec<RenderEntity>, [usize; 3]) {
        let mut lod_counts = [0usize; 3];
        let mut resolved = Vec::with_capacity(self.instances.len());
        let eye = Vec3::from_array(cam_eye);

        for inst in &mut self.instances {
            let Some(lod_set) = self.lod_sets.get(&inst.prototype) else {
                continue;
            };
            let dist = (Vec3::from_array(inst.world_center) - eye).length();
            let effective_dist = dist * inst.inv_max_scale;
            let Some((lod_idx, asset_id)) =
                lod_set.select_lod_with_hysteresis(selector, effective_dist, inst.current_lod)
            else {
                continue;
            };
            inst.current_lod = lod_idx;
            lod_counts[lod_idx.min(2)] += 1;

            resolved.push(ResolvedSocketTransform {
                owner_id: self.zone_slug.clone(),
                attachment_id: inst.attachment_id.clone(),
                bone_name: "world".to_owned(),
                child_asset_id: asset_id.to_owned(),
                world_matrix: inst.world_matrix,
                translation: [
                    inst.world_matrix[3][0],
                    inst.world_matrix[3][1],
                    inst.world_matrix[3][2],
                ],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: [1.0, 1.0, 1.0],
            });
        }

        (moldpack_socket_render_entities(&resolved), lod_counts)
    }
}

/// Live GPU-skinned `.moldpack` actor supporting multi-clip SLERP blending, facial morph targets,
/// and dynamic bone-socket equipment swapping inside [`SceneRenderer`].
pub struct MoldPackLiveActor {
    actor_id: String,
    asset_id: String,
    evaluator: MoldPackPoseEvaluator,
    blender: MoldPackAnimBlender,
    sockets: MoldPackBoneSockets,
    morph_target_count: usize,
    attached_labels: Vec<String>,
}

fn sha256_asset_id(tag: &str, name: &str) -> String {
    let mut hasher = sha2::Sha256::new();
    hasher.update(tag.as_bytes());
    hasher.update(b":");
    hasher.update(name.as_bytes());
    format!("{:x}", hasher.finalize())
}

impl MoldPackLiveActor {
    /// Load a GPU-skinned character `.moldpack` into `renderer`.
    pub fn load_from_bytes(
        renderer: &mut SceneRenderer,
        actor_id: &str,
        bytes: &[u8],
    ) -> Result<Self, RenderError> {
        let loaded = load_moldpack_bytes(bytes).map_err(error)?;
        let asset = loaded
            .pack
            .assets
            .iter()
            .find(|a| a.skin.is_some())
            .or_else(|| loaded.pack.assets.first())
            .ok_or_else(|| error(format!("MoldPack actor '{actor_id}' contains no assets")))?;
        let skin = asset
            .skin
            .as_ref()
            .ok_or_else(|| error(format!("MoldPack actor '{actor_id}' has no skin data")))?;
        let morph_target_count = skin
            .morph_targets
            .len()
            .min(engine_assets::MAX_MORPH_TARGETS);
        let asset_id = sha256_asset_id(actor_id, &asset.name);
        renderer.import_moldpack_asset(&asset_id, asset, 0, &loaded.compressed_textures)?;

        let evaluator = MoldPackPoseEvaluator::from_pack_skin(skin).map_err(error)?;
        let blender = MoldPackAnimBlender::new(evaluator.clone());

        Ok(Self {
            actor_id: actor_id.to_owned(),
            asset_id,
            evaluator,
            blender,
            sockets: MoldPackBoneSockets::new(),
            morph_target_count,
            attached_labels: Vec::new(),
        })
    }

    pub fn actor_id(&self) -> &str {
        &self.actor_id
    }

    pub fn morph_target_count(&self) -> usize {
        self.morph_target_count
    }

    pub fn clip_names(&self) -> Vec<&str> {
        self.evaluator.clip_names()
    }

    pub fn has_clip(&self, name: &str) -> bool {
        self.evaluator.clip_names().contains(&name)
    }

    pub fn attached_labels(&self) -> &[String] {
        &self.attached_labels
    }

    /// Import a static prop `.moldpack` and attach it to a named skeleton bone or Mold socket.
    pub fn equip_socket_bytes(
        &mut self,
        renderer: &mut SceneRenderer,
        slot_id: &str,
        preferred_sockets: &[&str],
        prop_name: &str,
        bytes: &[u8],
    ) -> Result<(), RenderError> {
        let loaded = load_moldpack_bytes(bytes).map_err(error)?;
        let prop_asset = loaded
            .pack
            .assets
            .iter()
            .find(|a| !a.lods.is_empty())
            .ok_or_else(|| error(format!("Socket prop '{prop_name}' has no assets")))?;
        let grip_offset = prop_asset
            .skin
            .as_ref()
            .and_then(|skin| {
                skin.sockets
                    .iter()
                    .find(|sock| sock.name == "weapon_grip")
                    .map(|sock| {
                        [
                            -sock.local_translation[0],
                            -sock.local_translation[1],
                            -sock.local_translation[2],
                        ]
                    })
            })
            .unwrap_or([0.0, 0.0, 0.0]);
        let mut rigid_prop = prop_asset.clone();
        rigid_prop.skin = None;
        let child_asset_id = sha256_asset_id(&format!("{}:{slot_id}", self.actor_id), prop_name);
        renderer.import_moldpack_asset(
            &child_asset_id,
            &rigid_prop,
            0,
            &loaded.compressed_textures,
        )?;

        let bone_name = preferred_sockets
            .iter()
            .copied()
            .find(|name| {
                self.evaluator.sockets().contains_key(*name)
                    || self.evaluator.bone_index(name).is_some()
            })
            .ok_or_else(|| {
                error(format!(
                    "Actor '{}' has none of requested sockets/bones {:?}",
                    self.actor_id, preferred_sockets
                ))
            })?;
        let local_offset = NodeTransform {
            translation: grip_offset,
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
        };

        self.sockets
            .attach_to_bone_socket(
                &self.actor_id,
                slot_id,
                bone_name,
                local_offset,
                &child_asset_id,
            )
            .map_err(error)?;
        let label = format!("{slot_id}@{bone_name}:{prop_name}");
        self.attached_labels
            .retain(|existing| !existing.starts_with(&format!("{slot_id}@")));
        self.attached_labels.push(label);
        Ok(())
    }

    /// Detach a live equipment slot from this actor (e.g. toggling helm/weapon at runtime).
    pub fn unequip_socket(&mut self, slot_id: &str) -> bool {
        let removed = self.sockets.detach(&self.actor_id, slot_id);
        if removed {
            self.attached_labels
                .retain(|existing| !existing.starts_with(&format!("{slot_id}@")));
        }
        removed
    }

    /// Blend `layers`, apply optional `morph_weights`, and emit [`RenderEntity`] records for the
    /// skinned actor plus all currently equipped bone-socket props.
    pub fn build_render_entities(
        &self,
        transform: &NodeTransform,
        layers: &[ClipBlendLayer],
        morph_weights: Option<&[f32]>,
    ) -> Result<Vec<RenderEntity>, RenderError> {
        let pose = self.blender.blend_clips(layers).map_err(error)?;
        let owner_world = transform.matrix();
        let resolved = self.sockets.resolve_owner_attachments(
            &self.actor_id,
            &self.evaluator,
            &pose,
            owner_world,
        );
        let mut out = Vec::with_capacity(1 + resolved.len());
        let mut body =
            moldpack_skinned_render_entity(&self.actor_id, &self.asset_id, transform, &pose);
        if let Some(weights) = morph_weights
            && !weights.is_empty()
            && self.morph_target_count > 0
        {
            let mut clamped = vec![0.0_f32; self.morph_target_count];
            for (dst, &src) in clamped.iter_mut().zip(weights.iter()) {
                *dst = src.clamp(0.0, 1.0);
            }
            body.morph_weights = Some(Box::new(engine_core::MorphWeights { weights: clamped }));
        }
        out.push(body);
        out.extend(moldpack_socket_render_entities(&resolved));
        Ok(out)
    }
}
