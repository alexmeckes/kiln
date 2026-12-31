//! Persistent retained GPU scene behind the `EngineWorld -> SceneRenderer` bridge.
//!
//! Games and agents never manage manual GPU handles. `RetainedScene` keeps dense
//! entity slots with pre-interned `MeshId`, `TextureId`, `MaterialKey`, local AABB,
//! and static/dynamic tier assignment so steady-state frames with `K` moving dynamic
//! actors out of `N` total entities:
//! - skip rescanning and re-interning all `N - K` unchanged static entities,
//! - never `memcmp` or re-upload the static instance buffer range `[0..S)`,
//! - upload only the dirty dynamic instance slice via `queue.write_buffer` at exact
//!   byte offsets (`O(K)` bytes instead of `O(N)`), and
//! - partition static vs dynamic opaque batches so downstream `SceneBvh` and
//!   `ShadowMapCache` preserve static BVHs, static shadow bundles, and unaffected
//!   local shadow-atlas faces.

/// Mobility classification for an entity stored in [`RetainedScene`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RetainedMobility {
    /// Entity transform is expected to remain stationary across frames.
    /// Automatically promoted to [`Self::Dynamic`] in O(1) without a full rebuild
    /// if its transform later mutates.
    #[default]
    Static,
    /// Entity transform changes frequently (moving actors, projectiles, physics bodies).
    Dynamic,
}

/// Telemetry snapshot for the persistent retained GPU scene, exposed via
/// `SceneRenderer::retained_scene_stats()` and `capabilities_json()["retained_scene"]`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct RetainedSceneStats {
    pub enabled: bool,
    pub active: bool,
    pub static_entities: usize,
    pub dynamic_entities: usize,
    pub overlay_entities: usize,
    pub static_instances: usize,
    pub dynamic_instances: usize,
    pub dirty_transform_uploads: u64,
    pub dirty_upload_bytes: u64,
    pub full_rebuilds: u64,
    pub skipped_static_scans: u64,
    pub automatic_promotions: u64,
    pub in_place_patches: u64,
    pub incremental_frames: u64,
}

/// Deterministic 64-bit FNV-1a key derived from a stable entity UUID string.
#[inline]
pub fn entity_id_key(id: &str) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in id.as_bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Sort, deduplicate, and coalesce dirty instance slot indices into half-open
/// `(start, end)` ranges, merging consecutive indices separated by at most `max_gap`.
pub fn coalesce_dirty_ranges(dirty_indices: &mut Vec<u32>, max_gap: u32) -> Vec<(u32, u32)> {
    if dirty_indices.is_empty() {
        return Vec::new();
    }
    dirty_indices.sort_unstable();
    dirty_indices.dedup();
    let mut ranges = Vec::with_capacity(dirty_indices.len().min(16));
    let mut start = dirty_indices[0];
    let mut end = start.saturating_add(1);
    for &idx in &dirty_indices[1..] {
        if idx <= end.saturating_add(max_gap) {
            end = idx.saturating_add(1);
        } else {
            ranges.push((start, end));
            start = idx;
            end = idx.saturating_add(1);
        }
    }
    ranges.push((start, end));
    ranges
}

/// Heuristic initial mobility classification for `&[RenderEntity]` sync paths.
/// Entities with static roles start in the static tier and automatically promote to
/// dynamic in O(1) (with zero full rebuilds) on their first transform mutation.
#[inline]
pub fn is_likely_dynamic_role(role: &str) -> bool {
    matches!(
        role,
        "player"
            | "actor"
            | "enemy"
            | "npc"
            | "character"
            | "dynamic"
            | "projectile"
            | "vehicle"
            | "unit"
            | "agent"
    )
}

#[cfg(any(target_arch = "wasm32", feature = "native"))]
mod gpu {
    use super::super::view_pass::batch_cull_back;
    use super::super::*;
    use super::*;
    use std::mem::size_of;

    /// Mix a 64-bit word into a two-lane deterministic 128-bit fingerprint.
    #[inline]
    fn mix128(state: &mut [u64; 2], word: u64) {
        state[0] = (state[0] ^ word).wrapping_mul(0x0000_0100_0000_01b3);
        state[1] = (state[1].rotate_left(13) ^ word.wrapping_add(0x9e37_79b9_7f4a_7c15))
            .wrapping_mul(0x517c_c1b7_2722_0a95);
    }

    #[inline]
    fn mix_str(state: &mut [u64; 2], s: &str) {
        mix128(state, s.len() as u64);
        let (chunks, rem) = s.as_bytes().as_chunks::<8>();
        for chunk in chunks {
            mix128(state, u64::from_le_bytes(*chunk));
        }
        if !rem.is_empty() {
            let mut tail = [0u8; 8];
            tail[..rem.len()].copy_from_slice(rem);
            mix128(state, u64::from_le_bytes(tail));
        }
    }

    #[inline]
    fn mix_opt_str(state: &mut [u64; 2], s: Option<&str>) {
        match s {
            Some(v) => {
                mix128(state, 1);
                mix_str(state, v);
            }
            None => mix128(state, 0),
        }
    }

    #[inline]
    fn mix_f32(state: &mut [u64; 2], v: f32) {
        mix128(state, u64::from(v.to_bits()));
    }

    /// Exact transform-only bits for O(1) change detection without recomputing `Mat4`.
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(crate) struct TransformBits {
        has_world_matrix: bool,
        world_bits: [[u32; 4]; 4],
        trs_bits: [u32; 10],
    }

    impl TransformBits {
        #[inline]
        pub(crate) fn from_entity(e: &RenderEntity) -> Self {
            if let Some(m) = e.world_matrix {
                Self {
                    has_world_matrix: true,
                    world_bits: m.map(|c| c.map(f32::to_bits)),
                    trs_bits: [0; 10],
                }
            } else {
                Self {
                    has_world_matrix: false,
                    world_bits: [[0; 4]; 4],
                    trs_bits: [
                        e.translation[0].to_bits(),
                        e.translation[1].to_bits(),
                        e.translation[2].to_bits(),
                        e.rotation[0].to_bits(),
                        e.rotation[1].to_bits(),
                        e.rotation[2].to_bits(),
                        e.rotation[3].to_bits(),
                        e.scale[0].to_bits(),
                        e.scale[1].to_bits(),
                        e.scale[2].to_bits(),
                    ],
                }
            }
        }

        #[inline]
        pub(crate) fn from_world_matrix(m: [[f32; 4]; 4]) -> Self {
            Self {
                has_world_matrix: true,
                world_bits: m.map(|c| c.map(f32::to_bits)),
                trs_bits: [0; 10],
            }
        }
    }

    /// 128-bit fingerprint of structural/material-key fields on a `RenderEntity`.
    /// Excludes `active`, `color`, `roughness`, and `metallic`, which are patched in-place
    /// on the entity's GPU slot without rebuilding the static scene!
    pub(crate) fn entity_structural_fingerprint(e: &RenderEntity) -> [u64; 2] {
        let mut h = [0xcbf2_9ce4_8422_2325u64, 0x9e37_79b9_7f4a_7c15u64];
        mix128(
            &mut h,
            (u64::from(e.material_override) << 1)
                | (u64::from(e.light.is_some()) << 2)
                | (u64::from(e.render_pipeline.is_some()) << 3)
                | (u64::from(e.dither_fade.is_some()) << 4),
        );
        mix_str(&mut h, &e.kind);
        mix_opt_str(&mut h, e.mesh_id.as_deref());
        mix128(&mut h, e.mesh_node.map_or(u64::MAX, u64::from));
        mix_opt_str(&mut h, e.color_texture.as_deref());
        if let Some(f) = e.material_features.as_deref() {
            mix128(&mut h, 1);
            mix128(
                &mut h,
                match f.shading {
                    engine_model::MaterialShading::Pbr => 0,
                    engine_model::MaterialShading::Unlit => 1,
                    engine_model::MaterialShading::Toon => 2,
                },
            );
            mix_f32(&mut h, f.opacity);
            mix128(
                &mut h,
                match f.alpha_mode {
                    engine_model::AlphaMode::Opaque => 0,
                    engine_model::AlphaMode::Mask => 1,
                    engine_model::AlphaMode::Blend => 2,
                },
            );
            mix_f32(&mut h, f.alpha_cutoff);
            mix_opt_str(&mut h, f.normal_texture.as_deref());
            mix_f32(&mut h, f.normal_scale);
            mix_opt_str(&mut h, f.metallic_roughness_texture.as_deref());
            mix_f32(&mut h, f.emissive[0]);
            mix_f32(&mut h, f.emissive[1]);
            mix_f32(&mut h, f.emissive[2]);
            mix_opt_str(&mut h, f.emissive_texture.as_deref());
            mix128(
                &mut h,
                u64::from(f.double_sided) | (u64::from(f.use_vertex_color) << 1),
            );
            mix_opt_str(&mut h, f.occlusion_texture.as_deref());
            mix_f32(&mut h, f.occlusion_strength);
            mix_f32(&mut h, f.clearcoat);
            mix_f32(&mut h, f.clearcoat_roughness);
            mix_f32(&mut h, f.sheen);
            mix_f32(&mut h, f.sheen_roughness);
            mix_f32(&mut h, f.rim);
            mix_f32(&mut h, f.translucency);
            mix_f32(&mut h, f.transmission);
            mix_f32(&mut h, f.ior);
            mix_f32(&mut h, f.uv_scroll[0]);
            mix_f32(&mut h, f.uv_scroll[1]);
            for t in f.texture_transforms.maps() {
                mix_f32(&mut h, t.offset[0]);
                mix_f32(&mut h, t.offset[1]);
                mix_f32(&mut h, t.scale[0]);
                mix_f32(&mut h, t.scale[1]);
                mix_f32(&mut h, t.rotation);
                mix128(&mut h, u64::from(t.tex_coord));
            }
        } else {
            mix128(&mut h, 0);
        }
        h
    }

    /// 128-bit fingerprint of all `environment_lighting` and `reflection_probe` entities.
    pub(crate) fn environment_fingerprint(
        entities: &[RenderEntity],
        presence: EntityPresence,
    ) -> [u64; 2] {
        if !presence.environment {
            return [0, 0];
        }
        let mut h = [0xcbf2_9ce4_8422_2325u64, 0x9e37_79b9_7f4a_7c15u64];
        for e in entities {
            if let Some(env) = &e.environment_lighting {
                mix128(&mut h, 1);
                mix_str(&mut h, &e.id);
                mix128(&mut h, u64::from(e.active) | (u64::from(env.enabled) << 1));
                mix_str(&mut h, &env.texture);
                mix_f32(&mut h, env.intensity);
                mix_f32(&mut h, env.rotation);
            }
            if let Some(probe) = &e.reflection_probe {
                mix128(&mut h, 2);
                mix_str(&mut h, &e.id);
                mix128(
                    &mut h,
                    u64::from(e.active) | (u64::from(probe.enabled) << 1),
                );
                mix_str(&mut h, &probe.texture);
                mix_f32(&mut h, probe.intensity);
                mix_f32(&mut h, probe.rotation);
                mix_f32(&mut h, probe.radius);
                mix128(&mut h, probe.priority as i64 as u64);
                let tb = TransformBits::from_entity(e);
                mix128(&mut h, u64::from(tb.has_world_matrix));
                for col in tb.world_bits {
                    for w in col {
                        mix128(&mut h, u64::from(w));
                    }
                }
                for w in tb.trs_bits {
                    mix128(&mut h, u64::from(w));
                }
            }
        }
        h
    }

    /// Returns `true` when an entity uses per-frame deformation, LOD, procedural/terrain/
    /// instance-set geometry, custom programs, toon/outline/uv_scroll, or pixel-snap and
    /// therefore routes cleanly through the small per-frame `immediate_overlay` pass while
    /// all other static/dynamic meshes stay in `RetainedScene`!
    #[inline]
    pub(crate) fn entity_needs_immediate_overlay(
        e: &RenderEntity,
        assets: &AssetMap<MeshId, Asset>,
        has_reflection_probes: bool,
    ) -> bool {
        if e.lod.is_some()
            || e.mesh_lod.is_some()
            || e.skin.is_some()
            || e.morph_weights.is_some()
            || e.procedural_mesh.is_some()
            || e.terrain.is_some()
            || e.view_texture.is_some()
            || e.instance_set.is_some()
            || e.instance_burst.is_some()
            || e.surface.is_some()
            || e.dither_fade.is_some()
            || e.pixel_snap.is_some()
            || e.lightmap.is_some()
            || e.material_features.as_deref().is_some_and(|f| {
                f.outline.is_some()
                    || f.toon.is_some()
                    || f.shading == engine_model::MaterialShading::Toon
                    || f.uv_scroll != [0.0, 0.0]
            })
        {
            return true;
        }
        if has_reflection_probes
            && is_likely_dynamic_role(&e.role)
            && entity_has_retained_geometry(e)
        {
            return true;
        }
        if let Some(id) = e.mesh_id.as_deref()
            && let Some(asset) = assets.get(id)
            && asset.parts.iter().any(|p| !p.morph_targets.is_empty())
        {
            return true;
        }
        false
    }

    #[inline]
    fn entity_has_retained_geometry(e: &RenderEntity) -> bool {
        e.mesh_id.is_some()
            || matches!(e.kind.as_str(), "box" | "sphere")
            || CurvedKind::parse(&e.kind).is_some()
    }

    #[inline]
    fn hidden_instance(baked_bindless_slot: Option<u32>) -> Instance {
        let mut inst = Instance::zeroed();
        if let Some(slot) = baked_bindless_slot {
            inst.meta[2] = slot as f32;
        }
        inst
    }

    #[inline]
    fn is_hidden_instance(inst: &Instance) -> bool {
        inst.model_rows == [[0.0; 4]; 3]
    }

    /// Instance and world AABB of one opaque part at its slot's current transform. A hidden slot
    /// gets a hidden instance, so its parts keep a valid place in a rebuilt tier and
    /// `patch_slot_active` can show it again in place.
    fn placed_part(slot: &RetainedEntitySlot, part: &RetainedPartRef) -> (Instance, (Vec3, Vec3)) {
        if !slot.active {
            return (hidden_instance(None), (Vec3::ZERO, Vec3::ZERO));
        }
        let model = if part.part_source_world == Mat4::IDENTITY {
            slot.world_matrix
        } else {
            slot.world_matrix * part.part_source_world
        };
        let mut inst = Instance::with_model(model, part.color, part.roughness, part.metallic);
        inst.color[3] = part.opacity;
        inst.material[3] += part.instance_flags;
        let bounds = gpu_bounds::transform_aabb(part.local_bounds.0, part.local_bounds.1, model);
        (inst, bounds)
    }

    /// Union of the world AABBs of the visible instances, `None` when all are hidden.
    fn visible_bounds(instances: &[Instance], bounds: &[(Vec3, Vec3)]) -> Option<(Vec3, Vec3)> {
        instances
            .iter()
            .zip(bounds)
            .filter(|(inst, _)| !is_hidden_instance(inst))
            .map(|(_, &wb)| wb)
            .reduce(|(amin, amax), (bmin, bmax)| (amin.min(bmin), amax.max(bmax)))
    }

    /// Pre-interned renderable sub-mesh/primitive slot owned by one [`RetainedEntitySlot`].
    #[derive(Clone)]
    pub(crate) struct RetainedPartRef {
        pub(crate) is_dynamic: bool,
        pub(crate) blended: bool,
        pub(crate) batch_idx: u32,
        /// Slot inside `static_instances` (if `!is_dynamic && !blended`),
        /// `dynamic_instances` (if `is_dynamic && !blended`), or
        /// `transparent_entries` (if `blended`).
        pub(crate) instance_idx: u32,
        pub(crate) geometry: Geometry,
        pub(crate) material: MaterialKey,
        pub(crate) local_bounds: (Vec3, Vec3),
        pub(crate) part_source_world: Mat4,
        pub(crate) color: [f32; 3],
        pub(crate) roughness: f32,
        pub(crate) metallic: f32,
        pub(crate) opacity: f32,
        pub(crate) instance_flags: f32,
    }

    /// Persistent dense slot for one entity in [`RetainedScene`].
    #[derive(Clone)]
    pub(crate) struct RetainedEntitySlot {
        pub(crate) id: String,
        pub(crate) is_static: bool,
        pub(crate) active: bool,
        pub(crate) is_overlay: bool,
        pub(crate) is_env_source: bool,
        pub(crate) uses_entity_color: bool,
        pub(crate) color_bits: [u32; 3],
        pub(crate) roughness_bits: u32,
        pub(crate) metallic_bits: u32,
        pub(crate) transform_bits: TransformBits,
        pub(crate) world_matrix: Mat4,
        pub(crate) structural_fingerprint: [u64; 2],
        /// Pre-interned mesh handle resolved once on insert/material change.
        pub(crate) mesh_id: Option<MeshId>,
        /// Pre-interned external texture handles resolved once on insert/material change.
        pub(crate) texture_ids: [Option<TextureId>; 5],
        pub(crate) parts_start: u32,
        pub(crate) parts_end: u32,
        /// `true` when this entity slot was removed via `remove_retained_entity`.
        pub(crate) removed: bool,
    }

    /// Pre-grouped opaque batch specification inside either the static or dynamic tier.
    #[derive(Clone)]
    pub(crate) struct RetainedBatchSpec {
        pub(crate) geometry: Geometry,
        pub(crate) material: Arc<MaterialKey>,
        /// Local range inside `static_instances` or `dynamic_instances`.
        pub(crate) start: u32,
        pub(crate) end: u32,
        pub(crate) world_bounds: Option<(Vec3, Vec3)>,
        pub(crate) cull_back: bool,
        pub(crate) material_slot: usize,
        pub(crate) bindless_material_slot: Option<u32>,
        /// Last bindless slot encoded into `Instance.meta[2]` for this batch.
        pub(crate) baked_bindless_slot: Option<u32>,
    }

    /// Pre-resolved transparent mesh entry (depth-sorted per view without rescanning static props).
    #[derive(Clone)]
    pub(crate) struct RetainedTransparentEntry {
        pub(crate) entity_id: String,
        pub(crate) part_index: usize,
        pub(crate) draw_center: Vec3,
        pub(crate) geometry: Geometry,
        pub(crate) material: MaterialKey,
        pub(crate) instance: Instance,
        pub(crate) local_bounds: (Vec3, Vec3),
        pub(crate) alive: bool,
    }

    /// Result of syncing `RetainedScene` GPU instance data for the current view.
    #[derive(Clone, Copy, Default)]
    pub(crate) struct RetainedGpuSyncOutcome {
        pub(crate) any_instance_written: bool,
        pub(crate) static_structural_written: bool,
        pub(crate) static_promotion_changed: bool,
        pub(crate) dynamic_written: bool,
    }

    type BuildGroupEntry = (u32, u32, Instance, (Vec3, Vec3));

    pub(crate) struct ResolvedRetainedPart {
        pub(crate) geometry: Geometry,
        pub(crate) material: MaterialKey,
        pub(crate) local_bounds: (Vec3, Vec3),
        pub(crate) part_source_world: Mat4,
        pub(crate) color: [f32; 3],
        pub(crate) roughness: f32,
        pub(crate) metallic: f32,
        pub(crate) opacity: f32,
        pub(crate) instance_flags: f32,
        pub(crate) blended: bool,
        pub(crate) part_index: usize,
    }

    pub(crate) struct ResolvedRetainedEntity {
        pub(crate) mesh_id: Option<MeshId>,
        pub(crate) texture_ids: [Option<TextureId>; 5],
        pub(crate) parts: Vec<ResolvedRetainedPart>,
    }

    /// Persistent retained GPU scene owned by `SceneRenderer`.
    pub(crate) struct RetainedScene {
        pub(crate) enabled: bool,
        pub(crate) active: bool,
        pub(crate) explicit_mode: bool,
        pub(crate) world_epoch: u64,
        pub(crate) topology_epoch: u64,
        pub(crate) has_world_epochs: bool,
        pub(crate) source_len: usize,
        pub(crate) cached_presence: EntityPresence,

        pub(crate) geometry_generation: u64,
        pub(crate) textures_generation: u64,
        pub(crate) programs_epoch: u64,
        pub(crate) materials_generation: u64,
        pub(crate) bindless_enabled: bool,
        pub(crate) materials_admitted: bool,
        pub(crate) has_uv_scroll: bool,
        pub(crate) presentation_time_bits: u32,

        pub(crate) slots: Vec<RetainedEntitySlot>,
        pub(in crate::renderer) key_to_slot: FastMap<u64, usize>,
        pub(crate) part_refs: Vec<RetainedPartRef>,

        // Static tier: GPU range [0 .. static_instances.len())
        pub(crate) static_batches: Vec<RetainedBatchSpec>,
        pub(crate) static_instances: Vec<Instance>,
        pub(crate) static_bounds: Vec<(Vec3, Vec3)>,
        /// Reverse map from static instance index -> `(entity_slot_idx, part_ref_idx)` for O(1) swap-remove.
        pub(crate) static_slot_owner: Vec<Option<(u32, u32)>>,
        pub(crate) static_dirty_slots: Vec<u32>,
        pub(crate) static_full_upload_needed: bool,
        pub(crate) static_gpu_synced_generation: u64,
        pub(crate) static_gap_slots: usize,
        pub(crate) static_layout_dirty: bool,
        pub(crate) static_active_toggled: bool,
        /// A static batch lost an instance to the dynamic tier since the last upload. Tracked
        /// apart from `static_dirty_slots`: removing the last instance of a batch writes no slot.
        pub(crate) static_instance_promoted: bool,
        pub(crate) static_scene_bounds: Option<(Vec3, Vec3)>,
        /// Old world AABBs of the entities promoted static -> dynamic for the next draw, or by the
        /// last one. A frame can be synced and then skipped, so the list is emptied only once its
        /// promotions were uploaded (`static_instance_promoted` is false), or when the static tier
        /// is rebuilt.
        pub(crate) promoted_old_aabbs: Vec<(Vec3, Vec3)>,
        /// Exact global opaque instance indices whose world AABBs changed since last GPU AABB sync.
        pub(crate) dirty_aabb_slots: Vec<u32>,
        pub(crate) aabb_full_upload_needed: bool,

        // Hybrid immediate-overlay entity indices (skinned/morphed/terrain/LOD/program/toon/outline)
        pub(crate) overlay_entity_indices: Vec<usize>,
        pub(crate) has_environment: bool,
        pub(crate) has_reflection_probes: bool,
        pub(crate) environment_fingerprint: [u64; 2],
        pub(crate) environment_receipt_entries: Vec<(usize, Option<String>)>,

        // Dynamic tier: GPU range [static_instances.len() .. static_instances.len() + dynamic_instances.len())
        pub(crate) dynamic_batches: Vec<RetainedBatchSpec>,
        pub(crate) dynamic_instances: Vec<Instance>,
        pub(crate) dynamic_bounds: Vec<(Vec3, Vec3)>,
        pub(crate) dynamic_dirty_slots: Vec<u32>,
        pub(crate) dynamic_batch_bounds_dirty: Vec<bool>,
        pub(crate) dynamic_full_upload_needed: bool,
        pub(crate) dynamic_gpu_synced_generation: u64,
        pub(crate) dynamic_layout_dirty: bool,
        pub(crate) dynamic_needs_bounds_refresh: bool,

        // Pre-resolved transparent meshes
        pub(crate) transparent_entries: Vec<RetainedTransparentEntry>,

        // Auxiliary non-mesh entities (lights, render_pipeline, etc.) for `draw_retained_scene`
        pub(crate) auxiliary_entities: Vec<RenderEntity>,
        pub(in crate::renderer) auxiliary_key_to_idx: FastMap<u64, usize>,
        pub(crate) light_entity_indices: Vec<usize>,
        pub(crate) pipeline_entity_index: Option<usize>,

        // Materialized view arrays (reused in-place across frames with zero static copy)
        pub(crate) render_batches: Vec<Batch>,
        pub(crate) render_world_bounds: Vec<(Vec3, Vec3)>,
        pub(crate) static_batch_count: usize,
        pub(crate) opaque_batch_count: usize,
        pub(crate) static_instance_count: usize,
        pub(crate) opaque_instance_count: usize,
        pub(crate) render_batches_dirty: bool,

        // Reusable build scratch
        build_group_map: FastMap<(Geometry, MaterialKey), usize>,
        build_group_keys: Vec<(Geometry, MaterialKey)>,
        build_group_entries: Vec<Vec<BuildGroupEntry>>,
        build_group_order: Vec<usize>,

        pub(crate) stats: RetainedSceneStats,
    }

    impl Default for RetainedScene {
        fn default() -> Self {
            Self {
                enabled: true,
                active: false,
                explicit_mode: false,
                world_epoch: 0,
                topology_epoch: 0,
                has_world_epochs: false,
                source_len: 0,
                cached_presence: EntityPresence::default(),
                geometry_generation: u64::MAX,
                textures_generation: u64::MAX,
                programs_epoch: u64::MAX,
                materials_generation: u64::MAX,
                bindless_enabled: false,
                materials_admitted: false,
                has_uv_scroll: false,
                presentation_time_bits: 0,
                slots: Vec::new(),
                key_to_slot: FastMap::default(),
                part_refs: Vec::new(),
                static_batches: Vec::new(),
                static_instances: Vec::new(),
                static_bounds: Vec::new(),
                static_slot_owner: Vec::new(),
                static_dirty_slots: Vec::new(),
                static_full_upload_needed: false,
                static_gpu_synced_generation: 0,
                static_gap_slots: 0,
                static_layout_dirty: false,
                static_active_toggled: false,
                static_instance_promoted: false,
                static_scene_bounds: None,
                promoted_old_aabbs: Vec::new(),
                dirty_aabb_slots: Vec::new(),
                aabb_full_upload_needed: true,
                overlay_entity_indices: Vec::new(),
                has_environment: false,
                has_reflection_probes: false,
                environment_fingerprint: [0, 0],
                environment_receipt_entries: Vec::new(),
                dynamic_batches: Vec::new(),
                dynamic_instances: Vec::new(),
                dynamic_bounds: Vec::new(),
                dynamic_dirty_slots: Vec::new(),
                dynamic_batch_bounds_dirty: Vec::new(),
                dynamic_full_upload_needed: false,
                dynamic_gpu_synced_generation: 0,
                dynamic_layout_dirty: false,
                dynamic_needs_bounds_refresh: false,
                transparent_entries: Vec::new(),
                auxiliary_entities: Vec::new(),
                auxiliary_key_to_idx: FastMap::default(),
                light_entity_indices: Vec::new(),
                pipeline_entity_index: None,
                render_batches: Vec::new(),
                render_world_bounds: Vec::new(),
                static_batch_count: 0,
                opaque_batch_count: 0,
                static_instance_count: 0,
                opaque_instance_count: 0,
                render_batches_dirty: true,
                build_group_map: FastMap::default(),
                build_group_keys: Vec::new(),
                build_group_entries: Vec::new(),
                build_group_order: Vec::new(),
                stats: RetainedSceneStats {
                    enabled: true,
                    ..RetainedSceneStats::default()
                },
            }
        }
    }

    impl RetainedScene {
        #[inline]
        pub(crate) fn presence_eligible(_presence: EntityPresence) -> bool {
            // Hybrid per-entity splitting keeps all static/dynamic meshes in RetainedScene
            // while routing skinned/morphed/terrain/LOD/program/toon/outline entities cleanly
            // through `overlay_entity_indices`!
            true
        }

        pub(crate) fn clear(&mut self) {
            self.active = false;
            self.explicit_mode = false;
            self.has_world_epochs = false;
            self.source_len = 0;
            self.slots.clear();
            self.key_to_slot.clear();
            self.part_refs.clear();
            self.static_batches.clear();
            self.static_instances.clear();
            self.static_bounds.clear();
            self.static_slot_owner.clear();
            self.static_dirty_slots.clear();
            self.static_full_upload_needed = false;
            self.static_gpu_synced_generation = 0;
            self.static_gap_slots = 0;
            self.static_layout_dirty = false;
            self.static_active_toggled = false;
            self.static_instance_promoted = false;
            self.static_scene_bounds = None;
            self.promoted_old_aabbs.clear();
            self.dirty_aabb_slots.clear();
            self.aabb_full_upload_needed = true;
            self.overlay_entity_indices.clear();
            self.has_environment = false;
            self.has_reflection_probes = false;
            self.environment_fingerprint = [0, 0];
            self.environment_receipt_entries.clear();
            self.dynamic_batches.clear();
            self.dynamic_instances.clear();
            self.dynamic_bounds.clear();
            self.dynamic_dirty_slots.clear();
            self.dynamic_batch_bounds_dirty.clear();
            self.dynamic_full_upload_needed = false;
            self.dynamic_gpu_synced_generation = 0;
            self.dynamic_layout_dirty = false;
            self.dynamic_needs_bounds_refresh = false;
            self.transparent_entries.clear();
            self.auxiliary_entities.clear();
            self.auxiliary_key_to_idx.clear();
            self.light_entity_indices.clear();
            self.pipeline_entity_index = None;
            self.render_batches.clear();
            self.render_world_bounds.clear();
            self.static_batch_count = 0;
            self.opaque_batch_count = 0;
            self.static_instance_count = 0;
            self.opaque_instance_count = 0;
            self.render_batches_dirty = true;
            self.materials_admitted = false;
            self.has_uv_scroll = false;
            self.presentation_time_bits = 0;
            self.stats.active = false;
            self.stats.static_entities = 0;
            self.stats.dynamic_entities = 0;
            self.stats.overlay_entities = 0;
            self.stats.static_instances = 0;
            self.stats.dynamic_instances = 0;
        }

        pub(crate) fn stats(&self) -> RetainedSceneStats {
            RetainedSceneStats {
                enabled: self.enabled,
                active: self.active,
                static_entities: self.stats.static_entities,
                dynamic_entities: self.stats.dynamic_entities,
                overlay_entities: self.overlay_entity_indices.len(),
                static_instances: self
                    .static_instances
                    .len()
                    .saturating_sub(self.static_gap_slots),
                dynamic_instances: self.dynamic_instances.len(),
                dirty_transform_uploads: self.stats.dirty_transform_uploads,
                dirty_upload_bytes: self.stats.dirty_upload_bytes,
                full_rebuilds: self.stats.full_rebuilds,
                skipped_static_scans: self.stats.skipped_static_scans,
                automatic_promotions: self.stats.automatic_promotions,
                in_place_patches: self.stats.in_place_patches,
                incremental_frames: self.stats.incremental_frames,
            }
        }

        #[inline]
        pub(crate) fn generations_match(
            &self,
            geometry_gen: u64,
            textures_gen: u64,
            programs_epoch: u64,
        ) -> bool {
            self.geometry_generation == geometry_gen
                && self.textures_generation == textures_gen
                && self.programs_epoch == programs_epoch
        }

        /// Update transform for an already-tracked entity slot in O(1).
        /// If the entity is currently in the static tier, promotes it to the dynamic
        /// tier in O(1) via batch-local swap-remove without triggering a full rebuild!
        pub(crate) fn update_slot_transform(
            &mut self,
            slot_idx: usize,
            new_bits: TransformBits,
            new_world: Mat4,
        ) -> bool {
            let slot = &self.slots[slot_idx];
            if slot.removed || !slot.active {
                return false;
            }
            if slot.transform_bits == new_bits {
                return false;
            }
            let was_static = slot.is_static;
            let parts_start = slot.parts_start as usize;
            let parts_end = slot.parts_end as usize;

            if parts_start == parts_end {
                // Non-renderable entity (e.g. light or empty); record transform only.
                self.slots[slot_idx].transform_bits = new_bits;
                self.slots[slot_idx].world_matrix = new_world;
                return false;
            }

            if was_static {
                self.promote_slot_to_dynamic(slot_idx);
            }

            self.slots[slot_idx].transform_bits = new_bits;
            self.slots[slot_idx].world_matrix = new_world;

            let static_len = self.static_instances.len();
            let mut updated_any_opaque = false;
            for part_idx in parts_start..parts_end {
                let part = &self.part_refs[part_idx];
                let model = if part.part_source_world == Mat4::IDENTITY {
                    new_world
                } else {
                    new_world * part.part_source_world
                };
                let mut inst =
                    Instance::with_model(model, part.color, part.roughness, part.metallic);
                inst.color[3] = part.opacity;
                inst.material[3] += part.instance_flags;
                if part.blended {
                    let entry = &mut self.transparent_entries[part.instance_idx as usize];
                    entry.instance = inst;
                    entry.draw_center =
                        model.transform_point3((part.local_bounds.0 + part.local_bounds.1) * 0.5);
                } else if !self.dynamic_layout_dirty {
                    let batch_idx = part.batch_idx as usize;
                    let dyn_idx = part.instance_idx as usize;
                    if let Some(mat_idx) = self.dynamic_batches[batch_idx].baked_bindless_slot {
                        inst.meta[2] = mat_idx as f32;
                    }
                    let wb =
                        gpu_bounds::transform_aabb(part.local_bounds.0, part.local_bounds.1, model);
                    self.dynamic_instances[dyn_idx] = inst;
                    self.dynamic_bounds[dyn_idx] = wb;
                    if static_len + dyn_idx < self.render_world_bounds.len() {
                        self.render_world_bounds[static_len + dyn_idx] = wb;
                    }
                    self.dynamic_dirty_slots.push(dyn_idx as u32);
                    if !self.aabb_full_upload_needed {
                        self.dirty_aabb_slots.push((static_len + dyn_idx) as u32);
                    }
                    if batch_idx < self.dynamic_batch_bounds_dirty.len() {
                        self.dynamic_batch_bounds_dirty[batch_idx] = true;
                        self.dynamic_needs_bounds_refresh = true;
                    }
                    updated_any_opaque = true;
                } else {
                    updated_any_opaque = true;
                }
            }
            updated_any_opaque
        }

        /// Patch `e.color` / `e.roughness` / `e.metallic` in-place on an existing retained entity
        /// without setting `needs_full_rebuild = true` or touching unchanged static entities!
        pub(crate) fn patch_slot_color_material(
            &mut self,
            slot_idx: usize,
            color: [f32; 3],
            roughness: f32,
            metallic: f32,
        ) {
            let slot = &mut self.slots[slot_idx];
            slot.color_bits = color.map(f32::to_bits);
            slot.roughness_bits = roughness.to_bits();
            slot.metallic_bits = metallic.to_bits();
            if !slot.uses_entity_color || slot.removed {
                return;
            }
            let active = slot.active;
            let parts_start = slot.parts_start as usize;
            let parts_end = slot.parts_end as usize;
            if parts_start == parts_end {
                return;
            }
            let mut patched_any = false;
            for part_idx in parts_start..parts_end {
                let part = &mut self.part_refs[part_idx];
                part.color = color;
                part.roughness = roughness;
                part.metallic = metallic;
                if !active {
                    continue;
                }
                if part.blended {
                    let entry = &mut self.transparent_entries[part.instance_idx as usize];
                    entry.instance.color[0] = color[0];
                    entry.instance.color[1] = color[1];
                    entry.instance.color[2] = color[2];
                    entry.instance.material[0] = roughness;
                    entry.instance.material[1] = metallic;
                    patched_any = true;
                } else if !part.is_dynamic {
                    let s_idx = part.instance_idx as usize;
                    let inst = &mut self.static_instances[s_idx];
                    inst.color[0] = color[0];
                    inst.color[1] = color[1];
                    inst.color[2] = color[2];
                    inst.material[0] = roughness;
                    inst.material[1] = metallic;
                    self.static_dirty_slots.push(s_idx as u32);
                    patched_any = true;
                } else if !self.dynamic_layout_dirty {
                    let d_idx = part.instance_idx as usize;
                    let inst = &mut self.dynamic_instances[d_idx];
                    inst.color[0] = color[0];
                    inst.color[1] = color[1];
                    inst.color[2] = color[2];
                    inst.material[0] = roughness;
                    inst.material[1] = metallic;
                    self.dynamic_dirty_slots.push(d_idx as u32);
                    patched_any = true;
                }
            }
            if patched_any {
                self.stats.in_place_patches = self.stats.in_place_patches.saturating_add(1);
            }
        }

        fn recompute_static_batch_bounds(&mut self, batch_idx: usize) {
            let spec = &mut self.static_batches[batch_idx];
            let mut bmin = Vec3::splat(f32::INFINITY);
            let mut bmax = Vec3::splat(f32::NEG_INFINITY);
            let mut any_visible = false;
            for idx in spec.start as usize..spec.end as usize {
                if !is_hidden_instance(&self.static_instances[idx]) {
                    let (lo, hi) = self.static_bounds[idx];
                    bmin = bmin.min(lo);
                    bmax = bmax.max(hi);
                    any_visible = true;
                }
            }
            spec.world_bounds = any_visible.then_some((bmin, bmax));
            spec.cull_back = batch_cull_back(
                &spec.material,
                &self.static_instances[spec.start as usize..spec.end as usize],
            );
            if !self.render_batches_dirty {
                // Map static batch index to its position in `render_batches` (skipping empty batches).
                let mut rb_idx = 0usize;
                for (i, sb) in self.static_batches.iter().enumerate() {
                    if sb.start == sb.end {
                        continue;
                    }
                    if i == batch_idx {
                        if rb_idx < self.static_batch_count {
                            self.render_batches[rb_idx].world_bounds = sb.world_bounds;
                            self.render_batches[rb_idx].cull_back = sb.cull_back;
                        }
                        break;
                    }
                    rb_idx += 1;
                }
            }
            let mut smin = Vec3::splat(f32::INFINITY);
            let mut smax = Vec3::splat(f32::NEG_INFINITY);
            for sb in &self.static_batches {
                if let Some((lo, hi)) = sb.world_bounds {
                    smin = smin.min(lo);
                    smax = smax.max(hi);
                }
            }
            self.static_scene_bounds = smin.is_finite().then_some((smin, smax));
        }

        /// Toggle `e.active` in-place on an existing retained entity by zeroing its GPU instance
        /// scale (hiding it with 0 rasterized pixels & 0 shadow depth) or restoring its transform
        /// and color, without rebuilding the static scene!
        /// Returns `false` only if an initially-inactive renderable entity is activating for the
        /// very first time and has no resolved parts yet.
        pub(crate) fn patch_slot_active(
            &mut self,
            slot_idx: usize,
            new_active: bool,
            has_geometry: bool,
        ) -> bool {
            let slot = &self.slots[slot_idx];
            if slot.removed {
                return false;
            }
            if slot.active == new_active {
                return true;
            }
            let parts_start = slot.parts_start as usize;
            let parts_end = slot.parts_end as usize;
            if parts_start == parts_end {
                if new_active && has_geometry {
                    // Entity started inactive so parts were never resolved yet; rebuild once.
                    return false;
                }
                self.slots[slot_idx].active = new_active;
                return true;
            }

            let world = slot.world_matrix;
            self.slots[slot_idx].active = new_active;
            let static_len = self.static_instances.len();
            let mut touched_static_batches = Vec::new();
            let mut patched_any = false;

            for part_idx in parts_start..parts_end {
                let part = &self.part_refs[part_idx];
                if part.blended {
                    let entry = &mut self.transparent_entries[part.instance_idx as usize];
                    entry.alive = new_active;
                    if new_active {
                        let model = if part.part_source_world == Mat4::IDENTITY {
                            world
                        } else {
                            world * part.part_source_world
                        };
                        let mut inst =
                            Instance::with_model(model, part.color, part.roughness, part.metallic);
                        inst.color[3] = part.opacity;
                        inst.material[3] += part.instance_flags;
                        entry.instance = inst;
                        entry.draw_center = model
                            .transform_point3((part.local_bounds.0 + part.local_bounds.1) * 0.5);
                    }
                    patched_any = true;
                } else if !part.is_dynamic {
                    let batch_idx = part.batch_idx as usize;
                    let s_idx = part.instance_idx as usize;
                    let baked = self.static_batches[batch_idx].baked_bindless_slot;
                    if new_active {
                        let model = if part.part_source_world == Mat4::IDENTITY {
                            world
                        } else {
                            world * part.part_source_world
                        };
                        let mut inst =
                            Instance::with_model(model, part.color, part.roughness, part.metallic);
                        inst.color[3] = part.opacity;
                        inst.material[3] += part.instance_flags;
                        if let Some(mat_idx) = baked {
                            inst.meta[2] = mat_idx as f32;
                        }
                        let wb = gpu_bounds::transform_aabb(
                            part.local_bounds.0,
                            part.local_bounds.1,
                            model,
                        );
                        self.static_instances[s_idx] = inst;
                        self.static_bounds[s_idx] = wb;
                        if s_idx < self.render_world_bounds.len() {
                            self.render_world_bounds[s_idx] = wb;
                        }
                    } else {
                        self.static_instances[s_idx] = hidden_instance(baked);
                        self.static_bounds[s_idx] = (Vec3::ZERO, Vec3::ZERO);
                        if s_idx < self.render_world_bounds.len() {
                            self.render_world_bounds[s_idx] = (Vec3::ZERO, Vec3::ZERO);
                        }
                    }
                    self.static_dirty_slots.push(s_idx as u32);
                    if !self.aabb_full_upload_needed {
                        self.dirty_aabb_slots.push(s_idx as u32);
                    }
                    self.static_active_toggled = true;
                    if !touched_static_batches.contains(&batch_idx) {
                        touched_static_batches.push(batch_idx);
                    }
                    patched_any = true;
                } else if !self.dynamic_layout_dirty {
                    let batch_idx = part.batch_idx as usize;
                    let d_idx = part.instance_idx as usize;
                    let baked = self.dynamic_batches[batch_idx].baked_bindless_slot;
                    if new_active {
                        let model = if part.part_source_world == Mat4::IDENTITY {
                            world
                        } else {
                            world * part.part_source_world
                        };
                        let mut inst =
                            Instance::with_model(model, part.color, part.roughness, part.metallic);
                        inst.color[3] = part.opacity;
                        inst.material[3] += part.instance_flags;
                        if let Some(mat_idx) = baked {
                            inst.meta[2] = mat_idx as f32;
                        }
                        let wb = gpu_bounds::transform_aabb(
                            part.local_bounds.0,
                            part.local_bounds.1,
                            model,
                        );
                        self.dynamic_instances[d_idx] = inst;
                        self.dynamic_bounds[d_idx] = wb;
                        if static_len + d_idx < self.render_world_bounds.len() {
                            self.render_world_bounds[static_len + d_idx] = wb;
                        }
                    } else {
                        self.dynamic_instances[d_idx] = hidden_instance(baked);
                        self.dynamic_bounds[d_idx] = (Vec3::ZERO, Vec3::ZERO);
                        if static_len + d_idx < self.render_world_bounds.len() {
                            self.render_world_bounds[static_len + d_idx] = (Vec3::ZERO, Vec3::ZERO);
                        }
                    }
                    self.dynamic_dirty_slots.push(d_idx as u32);
                    if !self.aabb_full_upload_needed {
                        self.dirty_aabb_slots.push((static_len + d_idx) as u32);
                    }
                    if batch_idx < self.dynamic_batch_bounds_dirty.len() {
                        self.dynamic_batch_bounds_dirty[batch_idx] = true;
                        self.dynamic_needs_bounds_refresh = true;
                    }
                    patched_any = true;
                }
            }
            for batch_idx in touched_static_batches {
                self.recompute_static_batch_bounds(batch_idx);
            }
            if patched_any {
                self.stats.in_place_patches = self.stats.in_place_patches.saturating_add(1);
            }
            true
        }

        /// Forget the promotions of the last drawn frame. Those of a skipped frame are still
        /// waiting for their upload and stay for the shadow tiles of the next draw.
        fn start_promotion_list(&mut self) {
            if !self.static_instance_promoted {
                self.promoted_old_aabbs.clear();
            }
        }

        /// O(1) static -> dynamic promotion: swap-removes each opaque part from its
        /// static batch slice (recording its old world AABB for surgical shadow tile
        /// preservation) and marks the dynamic tier for compact O(D) relayout.
        fn promote_slot_to_dynamic(&mut self, slot_idx: usize) {
            let slot = &mut self.slots[slot_idx];
            if !slot.is_static {
                return;
            }
            slot.is_static = false;
            self.stats.static_entities = self.stats.static_entities.saturating_sub(1);
            self.stats.dynamic_entities = self.stats.dynamic_entities.saturating_add(1);
            self.stats.automatic_promotions = self.stats.automatic_promotions.saturating_add(1);

            let parts_start = slot.parts_start as usize;
            let parts_end = slot.parts_end as usize;
            for part_idx in parts_start..parts_end {
                if self.part_refs[part_idx].blended || self.part_refs[part_idx].is_dynamic {
                    self.part_refs[part_idx].is_dynamic = true;
                    continue;
                }
                let batch_idx = self.part_refs[part_idx].batch_idx as usize;
                let s_idx = self.part_refs[part_idx].instance_idx as usize;
                let old_aabb = self.static_bounds[s_idx];
                self.promoted_old_aabbs.push(old_aabb);
                self.static_instance_promoted = true;

                let batch = &mut self.static_batches[batch_idx];
                let last_idx = (batch.end - 1) as usize;
                if s_idx != last_idx {
                    self.static_instances[s_idx] = self.static_instances[last_idx];
                    self.static_bounds[s_idx] = self.static_bounds[last_idx];
                    if s_idx < self.render_world_bounds.len() {
                        self.render_world_bounds[s_idx] = self.static_bounds[s_idx];
                    }
                    let moved_owner = self.static_slot_owner[last_idx];
                    self.static_slot_owner[s_idx] = moved_owner;
                    self.static_slot_owner[last_idx] = None;
                    if let Some((_, moved_part_idx)) = moved_owner {
                        self.part_refs[moved_part_idx as usize].instance_idx = s_idx as u32;
                    }
                    self.static_dirty_slots.push(s_idx as u32);
                    if !self.aabb_full_upload_needed {
                        self.dirty_aabb_slots.push(s_idx as u32);
                    }
                } else {
                    self.static_slot_owner[last_idx] = None;
                }
                batch.end -= 1;
                self.static_gap_slots = self.static_gap_slots.saturating_add(1);
                if batch.start == batch.end {
                    batch.world_bounds = None;
                } else {
                    let mut bmin = Vec3::splat(f32::INFINITY);
                    let mut bmax = Vec3::splat(f32::NEG_INFINITY);
                    let mut any_visible = false;
                    for idx in batch.start as usize..batch.end as usize {
                        if !is_hidden_instance(&self.static_instances[idx]) {
                            let (lo, hi) = self.static_bounds[idx];
                            bmin = bmin.min(lo);
                            bmax = bmax.max(hi);
                            any_visible = true;
                        }
                    }
                    batch.world_bounds = any_visible.then_some((bmin, bmax));
                    batch.cull_back = batch_cull_back(
                        &batch.material,
                        &self.static_instances[batch.start as usize..batch.end as usize],
                    );
                }
                self.part_refs[part_idx].is_dynamic = true;
                self.dynamic_layout_dirty = true;
                self.aabb_full_upload_needed = true;
                self.render_batches_dirty = true;
            }
        }

        /// Recompute `world_bounds` and `cull_back` ONLY for dynamic batches that had
        /// a transform mutation this frame (`O(dirty dynamic batches)`).
        pub(crate) fn refresh_dirty_dynamic_batch_bounds(&mut self) {
            if !self.dynamic_needs_bounds_refresh {
                return;
            }
            let static_batch_count = self.static_batch_count;
            for (local_b, dirty) in self.dynamic_batch_bounds_dirty.iter_mut().enumerate() {
                if !*dirty {
                    continue;
                }
                *dirty = false;
                let spec = &mut self.dynamic_batches[local_b];
                if spec.start == spec.end {
                    spec.world_bounds = None;
                } else {
                    let mut bmin = Vec3::splat(f32::INFINITY);
                    let mut bmax = Vec3::splat(f32::NEG_INFINITY);
                    let mut any_visible = false;
                    for idx in spec.start as usize..spec.end as usize {
                        if !is_hidden_instance(&self.dynamic_instances[idx]) {
                            let (lo, hi) = self.dynamic_bounds[idx];
                            bmin = bmin.min(lo);
                            bmax = bmax.max(hi);
                            any_visible = true;
                        }
                    }
                    spec.world_bounds = any_visible.then_some((bmin, bmax));
                    spec.cull_back = batch_cull_back(
                        &spec.material,
                        &self.dynamic_instances[spec.start as usize..spec.end as usize],
                    );
                }
                if !self.render_batches_dirty
                    && static_batch_count + local_b < self.render_batches.len()
                {
                    let rb = &mut self.render_batches[static_batch_count + local_b];
                    rb.world_bounds = spec.world_bounds;
                    rb.cull_back = spec.cull_back;
                }
            }
            self.dynamic_needs_bounds_refresh = false;
        }

        /// Materialize `render_batches` and `render_world_bounds` when batch layout changed
        /// (initial build, promotion, or dynamic add/remove). Steady-state transform frames
        /// update `render_world_bounds` and `render_batches` in-place without calling this!
        pub(crate) fn sync_render_arrays(&mut self) {
            if !self.render_batches_dirty {
                return;
            }
            let static_len = self.static_instances.len();
            let dyn_len = self.dynamic_instances.len();
            let total_opaque = static_len + dyn_len;

            self.render_world_bounds.clear();
            self.render_world_bounds.reserve(total_opaque);
            self.render_world_bounds
                .extend_from_slice(&self.static_bounds);
            self.render_world_bounds
                .extend_from_slice(&self.dynamic_bounds);

            self.render_batches.clear();
            self.render_batches
                .reserve(self.static_batches.len() + self.dynamic_batches.len());
            for spec in &self.static_batches {
                if spec.start == spec.end {
                    continue;
                }
                let has_splatmap = self.static_instances[spec.start as usize..spec.end as usize]
                    .iter()
                    .any(|inst| (inst.material[3].round() as u32 & 16) != 0);
                self.render_batches.push(Batch {
                    static_instances: None,
                    static_buffer_id: 0,
                    static_bounds: None,
                    lod_chain: None,
                    casts_shadow: true,
                    is_dynamic: false,
                    world_bounds: spec.world_bounds,
                    skin: None,
                    morph: None,
                    material: Arc::clone(&spec.material),
                    material_slot: spec.material_slot,
                    bindless_material_slot: spec.bindless_material_slot,
                    baked_bindless_slot: spec.baked_bindless_slot,
                    has_splatmap,
                    blended: false,
                    cull_back: spec.cull_back,
                    geometry: spec.geometry,
                    start: spec.start,
                    end: spec.end,
                });
            }
            self.static_batch_count = self.render_batches.len();

            let dyn_base = static_len as u32;
            for spec in &self.dynamic_batches {
                if spec.start == spec.end {
                    continue;
                }
                let has_splatmap = self.dynamic_instances[spec.start as usize..spec.end as usize]
                    .iter()
                    .any(|inst| (inst.material[3].round() as u32 & 16) != 0);
                self.render_batches.push(Batch {
                    static_instances: None,
                    static_buffer_id: 0,
                    static_bounds: None,
                    lod_chain: None,
                    casts_shadow: true,
                    is_dynamic: true,
                    world_bounds: spec.world_bounds,
                    skin: None,
                    morph: None,
                    material: Arc::clone(&spec.material),
                    material_slot: spec.material_slot,
                    bindless_material_slot: spec.bindless_material_slot,
                    baked_bindless_slot: spec.baked_bindless_slot,
                    has_splatmap,
                    blended: false,
                    cull_back: spec.cull_back,
                    geometry: spec.geometry,
                    start: dyn_base + spec.start,
                    end: dyn_base + spec.end,
                });
            }
            self.opaque_batch_count = self.render_batches.len();
            self.static_instance_count = static_len;
            self.opaque_instance_count = total_opaque;
            self.render_batches_dirty = false;
        }

        /// Truncate any per-view transparent batches/bounds appended after opaque data.
        #[inline]
        pub(crate) fn truncate_view_transparent(&mut self) {
            self.render_batches.truncate(self.opaque_batch_count);
            self.render_world_bounds
                .truncate(self.opaque_instance_count);
        }

        /// Compute exact auto-fit scene bounds matching `scene_bounds_iter` in O(D)
        /// by combining cached `static_scene_bounds` with live dynamic entities.
        pub(crate) fn scene_bounds(&self) -> (Vec3, Vec3) {
            let mut min = Vec3::splat(f32::INFINITY);
            let mut max = Vec3::splat(f32::NEG_INFINITY);
            if let Some((smin, smax)) = self.static_scene_bounds {
                min = min.min(smin);
                max = max.max(smax);
            }
            for (inst, &(dmin, dmax)) in self
                .dynamic_instances
                .iter()
                .zip(self.dynamic_bounds.iter())
            {
                if is_hidden_instance(inst) {
                    continue;
                }
                min = min.min(dmin);
                max = max.max(dmax);
            }
            for entry in &self.transparent_entries {
                if !entry.alive {
                    continue;
                }
                let model = entry.instance.model_mat4();
                let (tmin, tmax) =
                    gpu_bounds::transform_aabb(entry.local_bounds.0, entry.local_bounds.1, model);
                min = min.min(tmin);
                max = max.max(tmax);
            }
            if !min.is_finite() {
                (Vec3::splat(-1.0), Vec3::splat(1.0))
            } else {
                (min, max)
            }
        }
    }

    impl SceneRenderer {
        /// Resolve a single entity's renderable parts into `(mesh_id, texture_ids, parts)`.
        /// Performs SHA-256 string asset & texture interning ONCE per entity insertion/edit.
        pub(in crate::renderer) fn resolve_retained_entity_parts(
            &self,
            e: &RenderEntity,
            is_static: bool,
            selected_environment: Option<environment::Selection<'_>>,
        ) -> Result<ResolvedRetainedEntity, RenderError> {
            let mut out = Vec::new();
            if !e.active {
                return Ok(ResolvedRetainedEntity {
                    mesh_id: None,
                    texture_ids: [None; 5],
                    parts: out,
                });
            }
            let _ = is_static;
            let mut scratch_material = MaterialKey::DEFAULT;
            let mut scratch_dirty: u8 = 0;

            if let Some(id) = &e.mesh_id {
                let (mesh_id, asset) = self.assets.get_with_id(id).ok_or_else(|| {
                    missing_asset_error(
                        "Mesh asset",
                        id,
                        "is not loaded. Import its GLB bytes before drawing.",
                    )
                })?;
                let mut first_tex_ids = [None; 5];
                for (index, part) in asset.parts.iter().enumerate() {
                    if !e
                        .mesh_node
                        .is_none_or(|node| part.node == Some(node as usize))
                    {
                        continue;
                    }
                    let (color, roughness, metallic) = if e.material_override {
                        (e.color, e.roughness, e.metallic)
                    } else {
                        (part.color, part.roughness, part.metallic)
                    };
                    let (features, material) = if e.material_override {
                        let features = self.authored_part_material_into(
                            e,
                            part.material_name.as_deref(),
                            &mut scratch_material,
                            &mut scratch_dirty,
                        )?;
                        if selected_environment.is_some() || e.lightmap.is_some() {
                            self.attach_environment_in_place(
                                &mut scratch_material,
                                e,
                                selected_environment,
                            )?;
                            scratch_dirty |= 2;
                        }
                        (features, scratch_material)
                    } else {
                        let textures = [
                            part.color_texture,
                            part.normal_texture,
                            part.metallic_roughness_texture,
                            part.emissive_texture,
                            part.occlusion_texture,
                        ]
                        .map(|texture| {
                            texture
                                .map(|i| TextureKey::Embedded(mesh_id, i as u32))
                                .unwrap_or(TextureKey::White)
                        });
                        if (scratch_dirty & 1) != 0 {
                            scratch_material.program = None;
                            scratch_material.program_parameters = [0; 64];
                            scratch_material.program_textures = [TextureKey::White; 4];
                            scratch_material.program_data = [false; 4];
                        }
                        if (scratch_dirty & 2) != 0 {
                            scratch_material.environment_texture = TextureKey::White;
                            scratch_material.lightmap_texture = TextureKey::White;
                            scratch_material.environment_parameters = [0; 52];
                        }
                        if (scratch_dirty & 4) != 0 {
                            scratch_material.toon_parameters = [0; toon::PARAMETER_COUNT];
                            scratch_material.toon_palette = TextureKey::White;
                        }
                        scratch_dirty = 0;
                        scratch_material.textures = textures;
                        scratch_material.parameters =
                            part.features.parameters(textures[1] != TextureKey::White);
                        if selected_environment.is_some() || e.lightmap.is_some() {
                            self.attach_environment_in_place(
                                &mut scratch_material,
                                e,
                                selected_environment,
                            )?;
                            scratch_dirty |= 2;
                        }
                        (part.features, scratch_material)
                    };
                    for (map, transform) in material.textures.iter().zip(features.transforms) {
                        if *map != TextureKey::White
                            && !(if transform.tex_coord == 0 {
                                part.has_uv
                            } else {
                                part.has_uv1
                            })
                        {
                            return Err(missing_uv_error(id, index, transform.tex_coord));
                        }
                    }
                    if out.is_empty() {
                        for (slot_i, tk) in material.textures.iter().enumerate() {
                            if let TextureKey::External(tid) = *tk {
                                first_tex_ids[slot_i] = Some(tid);
                            }
                        }
                    }
                    let part_source_world = if e.mesh_node.is_some() {
                        Mat4::IDENTITY
                    } else {
                        part.source_world
                    };
                    out.push(ResolvedRetainedPart {
                        geometry: Geometry::Asset(mesh_id, index),
                        material,
                        local_bounds: part.local_bounds,
                        part_source_world,
                        color,
                        roughness,
                        metallic,
                        opacity: features.opacity,
                        instance_flags: features.instance_flags(),
                        blended: features.blended(),
                        part_index: index,
                    });
                }
                return Ok(ResolvedRetainedEntity {
                    mesh_id: Some(mesh_id),
                    texture_ids: first_tex_ids,
                    parts: out,
                });
            }

            let geometry = match e.kind.as_str() {
                "box" => Geometry::Cube,
                "sphere" => Geometry::Sphere,
                _ => match CurvedKind::parse(&e.kind) {
                    Some(kind) => Geometry::Curved(kind),
                    None => {
                        return Ok(ResolvedRetainedEntity {
                            mesh_id: None,
                            texture_ids: [None; 5],
                            parts: out,
                        });
                    }
                },
            };
            let features = self.authored_part_material_into(
                e,
                None,
                &mut scratch_material,
                &mut scratch_dirty,
            )?;
            if selected_environment.is_some() || e.lightmap.is_some() {
                self.attach_environment_in_place(&mut scratch_material, e, selected_environment)?;
            }
            if scratch_material
                .textures
                .iter()
                .zip(features.transforms)
                .any(|(map, transform)| *map != TextureKey::White && transform.tex_coord == 1)
            {
                return Err(error(
                    "Generated primitive geometry has UV0 only; authored maps cannot select UV1",
                ));
            }
            let mut tex_ids = [None; 5];
            for (slot_i, tk) in scratch_material.textures.iter().enumerate() {
                if let TextureKey::External(tid) = *tk {
                    tex_ids[slot_i] = Some(tid);
                }
            }
            let local_bounds = match geometry {
                Geometry::Cube => self.cube.local_bounds,
                Geometry::Sphere => self.sphere.local_bounds,
                Geometry::Curved(k) => self.curved[k as usize].local_bounds,
                _ => unreachable!("retained primitive geometry"),
            };
            out.push(ResolvedRetainedPart {
                geometry,
                material: scratch_material,
                local_bounds,
                part_source_world: Mat4::IDENTITY,
                color: e.color,
                roughness: e.roughness,
                metallic: e.metallic,
                opacity: features.opacity,
                instance_flags: features.instance_flags(),
                blended: features.blended(),
                part_index: 0,
            });
            Ok(ResolvedRetainedEntity {
                mesh_id: None,
                texture_ids: tex_ids,
                parts: out,
            })
        }

        /// Rebuild ONLY the static tier batches and packed static instance array (`O(S)`),
        /// called when explicit delta operations add/remove/modify static entities.
        pub(crate) fn rebuild_retained_static_tier(&mut self) {
            let mut retained = std::mem::take(&mut self.retained_scene);
            retained.static_batches.clear();
            retained.static_instances.clear();
            retained.static_bounds.clear();
            retained.static_slot_owner.clear();
            retained.static_dirty_slots.clear();
            // The full upload redraws every shadow tile, so older promotions no longer matter.
            retained.promoted_old_aabbs.clear();
            retained.static_gap_slots = 0;
            retained.build_group_map.clear();
            retained.build_group_keys.clear();
            retained.build_group_entries.clear();
            retained.build_group_order.clear();

            for (slot_idx, slot) in retained.slots.iter().enumerate() {
                if slot.removed || !slot.is_static {
                    continue;
                }
                for part_idx in slot.parts_start as usize..slot.parts_end as usize {
                    let part = &retained.part_refs[part_idx];
                    if part.blended {
                        continue;
                    }
                    let (inst, wb) = placed_part(slot, part);
                    let gk = (part.geometry, part.material);
                    let group_idx = if let Some(&existing) = retained.build_group_map.get(&gk) {
                        existing
                    } else {
                        let idx = retained.build_group_keys.len();
                        retained.build_group_keys.push(gk);
                        retained.build_group_entries.push(Vec::new());
                        retained.build_group_map.insert(gk, idx);
                        idx
                    };
                    retained.build_group_entries[group_idx].push((
                        slot_idx as u32,
                        part_idx as u32,
                        inst,
                        wb,
                    ));
                }
            }

            retained
                .build_group_order
                .extend(0..retained.build_group_keys.len());
            if retained.build_group_order.len() > 1 {
                retained.build_group_order.sort_unstable_by(|&a, &b| {
                    let (ga, ma) = &retained.build_group_keys[a];
                    let (gb, mb) = &retained.build_group_keys[b];
                    ga.cmp(gb).then_with(|| ma.cmp(mb))
                });
            }

            for &group_idx in &retained.build_group_order {
                let (geometry, material) = retained.build_group_keys[group_idx];
                let entries = &retained.build_group_entries[group_idx];
                if entries.is_empty() {
                    continue;
                }
                let batch_idx = retained.static_batches.len() as u32;
                let start = retained.static_instances.len() as u32;
                for &(slot_idx, part_idx, inst, wb) in entries {
                    let inst_idx = retained.static_instances.len() as u32;
                    retained.static_instances.push(inst);
                    retained.static_bounds.push(wb);
                    retained.static_slot_owner.push(Some((slot_idx, part_idx)));
                    let pref = &mut retained.part_refs[part_idx as usize];
                    pref.is_dynamic = false;
                    pref.batch_idx = batch_idx;
                    pref.instance_idx = inst_idx;
                }
                let end = retained.static_instances.len() as u32;
                let cull_back = batch_cull_back(
                    &material,
                    &retained.static_instances[start as usize..end as usize],
                );
                retained.static_batches.push(RetainedBatchSpec {
                    geometry,
                    material: Arc::new(material),
                    start,
                    end,
                    world_bounds: visible_bounds(
                        &retained.static_instances[start as usize..end as usize],
                        &retained.static_bounds[start as usize..end as usize],
                    ),
                    cull_back,
                    material_slot: 0,
                    bindless_material_slot: None,
                    baked_bindless_slot: None,
                });
            }

            retained.static_scene_bounds =
                visible_bounds(&retained.static_instances, &retained.static_bounds);
            retained.static_layout_dirty = false;
            retained.static_full_upload_needed = true;
            retained.aabb_full_upload_needed = true;
            retained.dirty_aabb_slots.clear();
            retained.render_batches_dirty = true;
            retained.materials_admitted = false;
            retained.stats.full_rebuilds = retained.stats.full_rebuilds.saturating_add(1);
            self.retained_scene = retained;
        }

        /// Begin an explicit incremental retained-scene delta frame for `world_epoch`.
        pub fn begin_retained_delta(&mut self, world_epoch: u64) {
            self.retained_scene.start_promotion_list();
            let programs_epoch = self.programs.borrow().epoch;
            if !self.retained_scene.explicit_mode
                || !self.retained_scene.generations_match(
                    self.geometry_generation,
                    self.textures_generation,
                    programs_epoch,
                )
            {
                let enabled = self.retained_scene.enabled;
                let prev_stats = self.retained_scene.stats;
                self.retained_scene.clear();
                self.retained_scene.enabled = enabled;
                self.retained_scene.stats = prev_stats;
                self.retained_scene.stats.enabled = enabled;
                self.retained_scene.stats.static_entities = 0;
                self.retained_scene.stats.dynamic_entities = 0;
                self.retained_scene.explicit_mode = true;
                self.retained_scene.geometry_generation = self.geometry_generation;
                self.retained_scene.textures_generation = self.textures_generation;
                self.retained_scene.programs_epoch = programs_epoch;
            }
            self.retained_scene.world_epoch = world_epoch;
            self.retained_scene.has_world_epochs = true;
            self.retained_scene.active = true;
            self.retained_scene.stats.active = true;
        }

        /// Insert or update a single entity in the retained GPU scene, resolving its
        /// `MeshId`, `TextureId`s, `MaterialKey`, and local AABB once on insert or material change.
        pub fn upsert_retained_entity(
            &mut self,
            entity_key: u64,
            entity: &RenderEntity,
            is_static: bool,
        ) -> Result<(), RenderError> {
            if !self.retained_scene.explicit_mode {
                self.begin_retained_delta(self.retained_scene.world_epoch);
            }
            let is_aux = entity.light.is_some()
                || entity.render_pipeline.is_some()
                || entity.debug_draw.is_some()
                || entity.light2d.is_some()
                || entity.light2d_environment.is_some()
                || entity.light2d_occluder.is_some()
                || entity.light2d_receiver.is_some();
            if is_aux {
                if let Some(&aux_idx) = self.retained_scene.auxiliary_key_to_idx.get(&entity_key) {
                    self.retained_scene.auxiliary_entities[aux_idx] = entity.clone();
                } else {
                    let aux_idx = self.retained_scene.auxiliary_entities.len();
                    self.retained_scene.auxiliary_entities.push(entity.clone());
                    self.retained_scene
                        .auxiliary_key_to_idx
                        .insert(entity_key, aux_idx);
                }
            } else if let Some(aux_idx) =
                self.retained_scene.auxiliary_key_to_idx.remove(&entity_key)
            {
                let last_idx = self.retained_scene.auxiliary_entities.len() - 1;
                self.retained_scene.auxiliary_entities.swap_remove(aux_idx);
                if aux_idx < last_idx {
                    let moved_key =
                        entity_id_key(&self.retained_scene.auxiliary_entities[aux_idx].id);
                    self.retained_scene
                        .auxiliary_key_to_idx
                        .insert(moved_key, aux_idx);
                }
            }

            let transform_bits = TransformBits::from_entity(entity);
            let structural_fp = entity_structural_fingerprint(entity);
            let color_bits = entity.color.map(f32::to_bits);
            let roughness_bits = entity.roughness.to_bits();
            let metallic_bits = entity.metallic.to_bits();

            if let Some(&slot_idx) = self.retained_scene.key_to_slot.get(&entity_key) {
                let slot = &self.retained_scene.slots[slot_idx];
                if !slot.removed
                    && !slot.is_overlay
                    && slot.structural_fingerprint == structural_fp
                    && slot.is_static == is_static
                {
                    let mut in_place_ok = true;
                    if slot.active != entity.active {
                        in_place_ok = self.retained_scene.patch_slot_active(
                            slot_idx,
                            entity.active,
                            entity_has_retained_geometry(entity),
                        );
                    }
                    if in_place_ok {
                        let slot = &self.retained_scene.slots[slot_idx];
                        if slot.color_bits != color_bits
                            || slot.roughness_bits != roughness_bits
                            || slot.metallic_bits != metallic_bits
                        {
                            self.retained_scene.patch_slot_color_material(
                                slot_idx,
                                entity.color,
                                entity.roughness,
                                entity.metallic,
                            );
                        }
                        if self.retained_scene.slots[slot_idx].transform_bits != transform_bits {
                            let world = entity_matrix(entity);
                            if entity.active {
                                self.retained_scene.update_slot_transform(
                                    slot_idx,
                                    transform_bits,
                                    world,
                                );
                            } else {
                                self.retained_scene.slots[slot_idx].transform_bits = transform_bits;
                                self.retained_scene.slots[slot_idx].world_matrix = world;
                            }
                        }
                        return Ok(());
                    }
                }
                // Visual/material/mobility changed: retire old parts before re-resolving.
                self.retire_retained_slot_parts(slot_idx);
            }

            let world = if entity.active {
                entity_matrix(entity)
            } else {
                Mat4::IDENTITY
            };
            let ResolvedRetainedEntity {
                mesh_id,
                texture_ids,
                parts: resolved_parts,
            } = self.resolve_retained_entity_parts(entity, is_static, None)?;

            let uses_entity_color = entity.mesh_id.is_none() || entity.material_override;
            let slot_idx = if let Some(&existing) = self.retained_scene.key_to_slot.get(&entity_key)
            {
                existing
            } else {
                let idx = self.retained_scene.slots.len();
                self.retained_scene.slots.push(RetainedEntitySlot {
                    id: entity.id.clone(),
                    is_static,
                    active: entity.active,
                    is_overlay: false,
                    is_env_source: entity.environment_lighting.is_some()
                        || entity.reflection_probe.is_some(),
                    uses_entity_color,
                    color_bits,
                    roughness_bits,
                    metallic_bits,
                    transform_bits,
                    world_matrix: world,
                    structural_fingerprint: structural_fp,
                    mesh_id,
                    texture_ids,
                    parts_start: 0,
                    parts_end: 0,
                    removed: false,
                });
                self.retained_scene.key_to_slot.insert(entity_key, idx);
                idx
            };

            let parts_start = self.retained_scene.part_refs.len() as u32;
            let mut has_opaque = false;
            for ResolvedRetainedPart {
                geometry,
                material,
                local_bounds,
                part_source_world,
                color,
                roughness,
                metallic,
                opacity,
                instance_flags,
                blended,
                part_index,
            } in resolved_parts
            {
                if blended {
                    let model = if part_source_world == Mat4::IDENTITY {
                        world
                    } else {
                        world * part_source_world
                    };
                    let mut inst = Instance::with_model(model, color, roughness, metallic);
                    inst.color[3] = opacity;
                    inst.material[3] += instance_flags;
                    let draw_center =
                        model.transform_point3((local_bounds.0 + local_bounds.1) * 0.5);
                    let t_idx = self.retained_scene.transparent_entries.len() as u32;
                    self.retained_scene
                        .transparent_entries
                        .push(RetainedTransparentEntry {
                            entity_id: entity.id.clone(),
                            part_index,
                            draw_center,
                            geometry,
                            material,
                            instance: inst,
                            local_bounds,
                            alive: true,
                        });
                    self.retained_scene.part_refs.push(RetainedPartRef {
                        is_dynamic: !is_static,
                        blended: true,
                        batch_idx: 0,
                        instance_idx: t_idx,
                        geometry,
                        material,
                        local_bounds,
                        part_source_world,
                        color,
                        roughness,
                        metallic,
                        opacity,
                        instance_flags,
                    });
                } else {
                    has_opaque = true;
                    self.retained_scene.part_refs.push(RetainedPartRef {
                        is_dynamic: !is_static,
                        blended: false,
                        batch_idx: 0,
                        instance_idx: 0,
                        geometry,
                        material,
                        local_bounds,
                        part_source_world,
                        color,
                        roughness,
                        metallic,
                        opacity,
                        instance_flags,
                    });
                }
            }
            let parts_end = self.retained_scene.part_refs.len() as u32;
            let slot = &mut self.retained_scene.slots[slot_idx];
            slot.id.clear();
            slot.id.push_str(&entity.id);
            slot.is_static = is_static;
            slot.active = entity.active;
            slot.is_overlay = false;
            slot.is_env_source =
                entity.environment_lighting.is_some() || entity.reflection_probe.is_some();
            slot.uses_entity_color = uses_entity_color;
            slot.color_bits = color_bits;
            slot.roughness_bits = roughness_bits;
            slot.metallic_bits = metallic_bits;
            slot.transform_bits = transform_bits;
            slot.world_matrix = world;
            slot.structural_fingerprint = structural_fp;
            slot.mesh_id = mesh_id;
            slot.texture_ids = texture_ids;
            slot.parts_start = parts_start;
            slot.parts_end = parts_end;
            slot.removed = false;

            if has_opaque {
                if is_static {
                    self.retained_scene.stats.static_entities += 1;
                    self.retained_scene.static_layout_dirty = true;
                } else {
                    self.retained_scene.stats.dynamic_entities += 1;
                    self.retained_scene.dynamic_layout_dirty = true;
                }
            }
            self.retained_scene.render_batches_dirty = true;
            self.retained_scene.materials_admitted = false;
            Ok(())
        }

        fn retire_retained_slot_parts(&mut self, slot_idx: usize) {
            let slot = &self.retained_scene.slots[slot_idx];
            if slot.removed {
                return;
            }
            let parts_start = slot.parts_start as usize;
            let parts_end = slot.parts_end as usize;
            let was_static = slot.is_static;
            let mut had_opaque = false;
            for part_idx in parts_start..parts_end {
                let part = &self.retained_scene.part_refs[part_idx];
                if part.blended {
                    if let Some(entry) = self
                        .retained_scene
                        .transparent_entries
                        .get_mut(part.instance_idx as usize)
                    {
                        entry.alive = false;
                    }
                } else {
                    had_opaque = true;
                }
            }
            if had_opaque {
                if was_static {
                    self.retained_scene.stats.static_entities =
                        self.retained_scene.stats.static_entities.saturating_sub(1);
                    self.retained_scene.static_layout_dirty = true;
                } else {
                    self.retained_scene.stats.dynamic_entities =
                        self.retained_scene.stats.dynamic_entities.saturating_sub(1);
                    self.retained_scene.dynamic_layout_dirty = true;
                }
            }
        }

        /// Update only the world transform of an existing retained entity in O(1) without
        /// re-interning any string mesh/texture IDs or rebuilding static buffers.
        pub fn update_retained_transform(
            &mut self,
            entity_key: u64,
            world_matrix: [[f32; 4]; 4],
        ) -> bool {
            let Some(&slot_idx) = self.retained_scene.key_to_slot.get(&entity_key) else {
                return false;
            };
            if let Some(&aux_idx) = self.retained_scene.auxiliary_key_to_idx.get(&entity_key) {
                self.retained_scene.auxiliary_entities[aux_idx].world_matrix = Some(world_matrix);
            }
            let bits = TransformBits::from_world_matrix(world_matrix);
            let mat = Mat4::from_cols_array_2d(&world_matrix);
            self.retained_scene
                .update_slot_transform(slot_idx, bits, mat)
        }

        /// Remove an entity from the retained GPU scene by its stable `u64` key.
        pub fn remove_retained_entity(&mut self, entity_key: u64) -> bool {
            let Some(slot_idx) = self.retained_scene.key_to_slot.remove(&entity_key) else {
                return false;
            };
            self.retire_retained_slot_parts(slot_idx);
            self.retained_scene.slots[slot_idx].removed = true;
            if let Some(aux_idx) = self.retained_scene.auxiliary_key_to_idx.remove(&entity_key) {
                let last_idx = self.retained_scene.auxiliary_entities.len() - 1;
                self.retained_scene.auxiliary_entities.swap_remove(aux_idx);
                if aux_idx < last_idx {
                    let moved_key =
                        entity_id_key(&self.retained_scene.auxiliary_entities[aux_idx].id);
                    self.retained_scene
                        .auxiliary_key_to_idx
                        .insert(moved_key, aux_idx);
                }
            }
            self.retained_scene.render_batches_dirty = true;
            true
        }

        /// Finalize pending explicit retained-scene deltas before `draw_retained_scene`.
        pub(crate) fn finalize_explicit_retained(&mut self) {
            let static_rebuilt = self.retained_scene.static_layout_dirty;
            if self.retained_scene.static_layout_dirty {
                self.rebuild_retained_static_tier();
            }
            if self.retained_scene.dynamic_layout_dirty {
                self.rebuild_retained_dynamic_tier();
            }
            if !static_rebuilt {
                self.retained_scene.stats.skipped_static_scans = self
                    .retained_scene
                    .stats
                    .skipped_static_scans
                    .saturating_add(self.retained_scene.stats.static_entities as u64);
                self.retained_scene.stats.incremental_frames = self
                    .retained_scene
                    .stats
                    .incremental_frames
                    .saturating_add(1);
            }
            self.retained_scene.refresh_dirty_dynamic_batch_bounds();
            self.retained_scene.sync_render_arrays();
        }

        /// Rebuild ONLY the dynamic tier batches and packed dynamic instance array (`O(D)`),
        /// leaving the entire static tier untouched!
        pub(crate) fn rebuild_retained_dynamic_tier(&mut self) {
            let mut retained = std::mem::take(&mut self.retained_scene);
            retained.dynamic_batches.clear();
            retained.dynamic_instances.clear();
            retained.dynamic_bounds.clear();
            retained.dynamic_dirty_slots.clear();
            retained.dynamic_batch_bounds_dirty.clear();
            retained.build_group_map.clear();
            retained.build_group_keys.clear();
            retained.build_group_entries.clear();
            retained.build_group_order.clear();

            for (slot_idx, slot) in retained.slots.iter().enumerate() {
                if slot.removed || slot.is_static {
                    continue;
                }
                for part_idx in slot.parts_start as usize..slot.parts_end as usize {
                    let part = &retained.part_refs[part_idx];
                    if part.blended {
                        continue;
                    }
                    let (inst, wb) = placed_part(slot, part);
                    let gk = (part.geometry, part.material);
                    let group_idx = if let Some(&existing) = retained.build_group_map.get(&gk) {
                        existing
                    } else {
                        let idx = retained.build_group_keys.len();
                        retained.build_group_keys.push(gk);
                        retained.build_group_entries.push(Vec::new());
                        retained.build_group_map.insert(gk, idx);
                        idx
                    };
                    retained.build_group_entries[group_idx].push((
                        slot_idx as u32,
                        part_idx as u32,
                        inst,
                        wb,
                    ));
                }
            }

            retained
                .build_group_order
                .extend(0..retained.build_group_keys.len());
            if retained.build_group_order.len() > 1 {
                retained.build_group_order.sort_unstable_by(|&a, &b| {
                    let (ga, ma) = &retained.build_group_keys[a];
                    let (gb, mb) = &retained.build_group_keys[b];
                    ga.cmp(gb).then_with(|| ma.cmp(mb))
                });
            }

            for &group_idx in &retained.build_group_order {
                let (geometry, material) = retained.build_group_keys[group_idx];
                let entries = &retained.build_group_entries[group_idx];
                if entries.is_empty() {
                    continue;
                }
                let batch_idx = retained.dynamic_batches.len() as u32;
                let start = retained.dynamic_instances.len() as u32;
                for &(_slot_idx, part_idx, inst, wb) in entries {
                    let inst_idx = retained.dynamic_instances.len() as u32;
                    retained.dynamic_instances.push(inst);
                    retained.dynamic_bounds.push(wb);
                    let pref = &mut retained.part_refs[part_idx as usize];
                    pref.is_dynamic = true;
                    pref.batch_idx = batch_idx;
                    pref.instance_idx = inst_idx;
                }
                let end = retained.dynamic_instances.len() as u32;
                let cull_back = batch_cull_back(
                    &material,
                    &retained.dynamic_instances[start as usize..end as usize],
                );
                retained.dynamic_batches.push(RetainedBatchSpec {
                    geometry,
                    material: Arc::new(material),
                    start,
                    end,
                    world_bounds: visible_bounds(
                        &retained.dynamic_instances[start as usize..end as usize],
                        &retained.dynamic_bounds[start as usize..end as usize],
                    ),
                    cull_back,
                    material_slot: 0,
                    bindless_material_slot: None,
                    baked_bindless_slot: None,
                });
                retained.dynamic_batch_bounds_dirty.push(false);
            }

            retained.dynamic_layout_dirty = false;
            retained.dynamic_needs_bounds_refresh = false;
            retained.dynamic_full_upload_needed = true;
            retained.aabb_full_upload_needed = true;
            retained.dirty_aabb_slots.clear();
            retained.render_batches_dirty = true;
            retained.materials_admitted = false;
            self.retained_scene = retained;
        }

        /// Full initial (or topology-change) build of `RetainedScene` from `&[RenderEntity]`.
        /// Interns all mesh/texture/material keys ONCE and partitions static vs dynamic tiers
        /// while routing per-entity special meshes (skinned/morphed/terrain/LOD/program/toon/
        /// outline) into `overlay_entity_indices` so 50K static props stay retained!
        pub(crate) fn rebuild_retained_scene_from_slice(
            &mut self,
            world_epoch: Option<(u64, u64)>,
            entities: &[RenderEntity],
            presence: EntityPresence,
        ) -> Result<bool, RenderError> {
            let env_frame = if presence.environment {
                environment::frame(entities).map_err(error)?
            } else {
                environment::Frame::default()
            };
            let has_reflection_probes = env_frame.has_probes();
            let env_fp = environment_fingerprint(entities, presence);

            let mut retained = std::mem::take(&mut self.retained_scene);
            let prev_stats = retained.stats;
            let enabled = retained.enabled;
            retained.clear();
            retained.enabled = enabled;
            retained.stats = prev_stats;
            retained.stats.enabled = enabled;
            retained.stats.static_entities = 0;
            retained.stats.dynamic_entities = 0;
            retained.stats.overlay_entities = 0;
            retained.has_environment = presence.environment;
            retained.has_reflection_probes = has_reflection_probes;
            retained.environment_fingerprint = env_fp;

            retained.slots.reserve(entities.len());
            retained.key_to_slot.reserve(entities.len());

            // Temporary static grouping buffers (reuse retained's build scratch).
            retained.build_group_map.clear();
            retained.build_group_keys.clear();
            retained.build_group_entries.clear();
            retained.build_group_order.clear();

            let mut dyn_group_map: FastMap<(Geometry, MaterialKey), usize> = FastMap::default();
            let mut dyn_group_keys: Vec<(Geometry, MaterialKey)> = Vec::new();
            let mut dyn_group_entries: Vec<Vec<BuildGroupEntry>> = Vec::new();

            let mut static_scene_min = Vec3::splat(f32::INFINITY);
            let mut static_scene_max = Vec3::splat(f32::NEG_INFINITY);
            let mut admitted_instances = 0usize;

            for (idx, e) in entities.iter().enumerate() {
                let key = entity_id_key(&e.id);
                if e.light.is_some() {
                    retained.light_entity_indices.push(idx);
                }
                if e.render_pipeline.is_some() {
                    retained.pipeline_entity_index = Some(idx);
                }
                if e.light.is_some()
                    || e.render_pipeline.is_some()
                    || e.debug_draw.is_some()
                    || e.light2d.is_some()
                    || e.light2d_environment.is_some()
                    || e.light2d_occluder.is_some()
                    || e.light2d_receiver.is_some()
                {
                    let aux_idx = retained.auxiliary_entities.len();
                    retained.auxiliary_entities.push(e.clone());
                    retained.auxiliary_key_to_idx.insert(key, aux_idx);
                }

                let is_env_source =
                    e.environment_lighting.is_some() || e.reflection_probe.is_some();
                let is_overlay =
                    entity_needs_immediate_overlay(e, &self.assets, has_reflection_probes);
                let is_static = !is_overlay && !is_likely_dynamic_role(&e.role);
                let transform_bits = TransformBits::from_entity(e);
                let structural_fp = entity_structural_fingerprint(e);
                let color_bits = e.color.map(f32::to_bits);
                let roughness_bits = e.roughness.to_bits();
                let metallic_bits = e.metallic.to_bits();
                let uses_entity_color = e.mesh_id.is_none() || e.material_override;
                let slot_idx = retained.slots.len() as u32;

                if is_overlay {
                    retained.overlay_entity_indices.push(idx);
                    let parts_end = retained.part_refs.len() as u32;
                    retained.slots.push(RetainedEntitySlot {
                        id: e.id.clone(),
                        is_static: false,
                        active: e.active,
                        is_overlay: true,
                        is_env_source,
                        uses_entity_color,
                        color_bits,
                        roughness_bits,
                        metallic_bits,
                        transform_bits,
                        world_matrix: Mat4::IDENTITY,
                        structural_fingerprint: structural_fp,
                        mesh_id: None,
                        texture_ids: [None; 5],
                        parts_start: parts_end,
                        parts_end,
                        removed: false,
                    });
                    retained.key_to_slot.insert(key, slot_idx as usize);
                    continue;
                }

                let world = if e.active {
                    entity_matrix(e)
                } else {
                    Mat4::IDENTITY
                };
                let selected_env = if presence.environment {
                    env_frame.select(world.w_axis.truncate())
                } else {
                    None
                };
                if presence.environment && entity_has_retained_geometry(e) {
                    retained
                        .environment_receipt_entries
                        .push((slot_idx as usize, selected_env.map(|s| s.entity.to_owned())));
                }
                let ResolvedRetainedEntity {
                    mesh_id,
                    texture_ids,
                    parts: resolved_parts,
                } = match self.resolve_retained_entity_parts(e, is_static, selected_env) {
                    Ok(res) => res,
                    Err(err) => {
                        retained.clear();
                        self.retained_scene = retained;
                        return Err(err);
                    }
                };

                let parts_start = retained.part_refs.len() as u32;
                let mut has_opaque_part = false;
                for ResolvedRetainedPart {
                    geometry,
                    material,
                    local_bounds,
                    part_source_world,
                    color,
                    roughness,
                    metallic,
                    opacity,
                    instance_flags,
                    blended,
                    part_index,
                } in resolved_parts
                {
                    admitted_instances = match material::admit_instances(admitted_instances, 1) {
                        Ok(n) => n,
                        Err(msg) => {
                            retained.clear();
                            self.retained_scene = retained;
                            return Err(error(msg));
                        }
                    };
                    let model = if part_source_world == Mat4::IDENTITY {
                        world
                    } else {
                        world * part_source_world
                    };
                    let mut inst = Instance::with_model(model, color, roughness, metallic);
                    inst.color[3] = opacity;
                    inst.material[3] += instance_flags;
                    let wb = gpu_bounds::transform_aabb(local_bounds.0, local_bounds.1, model);
                    if blended {
                        let t_idx = retained.transparent_entries.len() as u32;
                        let draw_center =
                            model.transform_point3((local_bounds.0 + local_bounds.1) * 0.5);
                        retained.transparent_entries.push(RetainedTransparentEntry {
                            entity_id: e.id.clone(),
                            part_index,
                            draw_center,
                            geometry,
                            material,
                            instance: inst,
                            local_bounds,
                            alive: true,
                        });
                        retained.part_refs.push(RetainedPartRef {
                            is_dynamic: !is_static,
                            blended: true,
                            batch_idx: 0,
                            instance_idx: t_idx,
                            geometry,
                            material,
                            local_bounds,
                            part_source_world,
                            color,
                            roughness,
                            metallic,
                            opacity,
                            instance_flags,
                        });
                    } else {
                        has_opaque_part = true;
                        let part_ref_idx = retained.part_refs.len() as u32;
                        retained.part_refs.push(RetainedPartRef {
                            is_dynamic: !is_static,
                            blended: false,
                            batch_idx: 0,
                            instance_idx: 0,
                            geometry,
                            material,
                            local_bounds,
                            part_source_world,
                            color,
                            roughness,
                            metallic,
                            opacity,
                            instance_flags,
                        });
                        let gk = (geometry, material);
                        if is_static {
                            static_scene_min = static_scene_min.min(wb.0);
                            static_scene_max = static_scene_max.max(wb.1);
                            let group_idx = if let Some(&g) = retained.build_group_map.get(&gk) {
                                g
                            } else {
                                let g = retained.build_group_keys.len();
                                retained.build_group_keys.push(gk);
                                retained.build_group_entries.push(Vec::new());
                                retained.build_group_map.insert(gk, g);
                                g
                            };
                            retained.build_group_entries[group_idx].push((
                                slot_idx,
                                part_ref_idx,
                                inst,
                                wb,
                            ));
                        } else {
                            let group_idx = if let Some(&g) = dyn_group_map.get(&gk) {
                                g
                            } else {
                                let g = dyn_group_keys.len();
                                dyn_group_keys.push(gk);
                                dyn_group_entries.push(Vec::new());
                                dyn_group_map.insert(gk, g);
                                g
                            };
                            dyn_group_entries[group_idx].push((slot_idx, part_ref_idx, inst, wb));
                        }
                    }
                }
                let parts_end = retained.part_refs.len() as u32;
                if has_opaque_part {
                    if is_static {
                        retained.stats.static_entities += 1;
                    } else {
                        retained.stats.dynamic_entities += 1;
                    }
                }
                retained.slots.push(RetainedEntitySlot {
                    id: e.id.clone(),
                    is_static,
                    active: e.active,
                    is_overlay: false,
                    is_env_source,
                    uses_entity_color,
                    color_bits,
                    roughness_bits,
                    metallic_bits,
                    transform_bits,
                    world_matrix: world,
                    structural_fingerprint: structural_fp,
                    mesh_id,
                    texture_ids,
                    parts_start,
                    parts_end,
                    removed: false,
                });
                retained.key_to_slot.insert(key, slot_idx as usize);
            }

            // Pack static tier batches in deterministic geometry/material order.
            retained
                .build_group_order
                .extend(0..retained.build_group_keys.len());
            if retained.build_group_order.len() > 1 {
                retained.build_group_order.sort_unstable_by(|&a, &b| {
                    let (ga, ma) = &retained.build_group_keys[a];
                    let (gb, mb) = &retained.build_group_keys[b];
                    ga.cmp(gb).then_with(|| ma.cmp(mb))
                });
            }
            for &group_idx in &retained.build_group_order {
                let (geometry, material) = retained.build_group_keys[group_idx];
                let entries = &retained.build_group_entries[group_idx];
                if entries.is_empty() {
                    continue;
                }
                let batch_idx = retained.static_batches.len() as u32;
                let start = retained.static_instances.len() as u32;
                let mut bmin = Vec3::splat(f32::INFINITY);
                let mut bmax = Vec3::splat(f32::NEG_INFINITY);
                for &(slot_idx, part_ref_idx, inst, wb) in entries {
                    let inst_idx = retained.static_instances.len() as u32;
                    retained.static_instances.push(inst);
                    retained.static_bounds.push(wb);
                    retained
                        .static_slot_owner
                        .push(Some((slot_idx, part_ref_idx)));
                    bmin = bmin.min(wb.0);
                    bmax = bmax.max(wb.1);
                    let pref = &mut retained.part_refs[part_ref_idx as usize];
                    pref.batch_idx = batch_idx;
                    pref.instance_idx = inst_idx;
                }
                let end = retained.static_instances.len() as u32;
                let cull_back = batch_cull_back(
                    &material,
                    &retained.static_instances[start as usize..end as usize],
                );
                retained.static_batches.push(RetainedBatchSpec {
                    geometry,
                    material: Arc::new(material),
                    start,
                    end,
                    world_bounds: Some((bmin, bmax)),
                    cull_back,
                    material_slot: 0,
                    bindless_material_slot: None,
                    baked_bindless_slot: None,
                });
            }

            // Pack dynamic tier batches in deterministic geometry/material order.
            let mut dyn_order: Vec<usize> = (0..dyn_group_keys.len()).collect();
            if dyn_order.len() > 1 {
                dyn_order.sort_unstable_by(|&a, &b| {
                    let (ga, ma) = &dyn_group_keys[a];
                    let (gb, mb) = &dyn_group_keys[b];
                    ga.cmp(gb).then_with(|| ma.cmp(mb))
                });
            }
            for group_idx in dyn_order {
                let (geometry, material) = dyn_group_keys[group_idx];
                let entries = &dyn_group_entries[group_idx];
                if entries.is_empty() {
                    continue;
                }
                let batch_idx = retained.dynamic_batches.len() as u32;
                let start = retained.dynamic_instances.len() as u32;
                let mut bmin = Vec3::splat(f32::INFINITY);
                let mut bmax = Vec3::splat(f32::NEG_INFINITY);
                for &(_slot_idx, part_ref_idx, inst, wb) in entries {
                    let inst_idx = retained.dynamic_instances.len() as u32;
                    retained.dynamic_instances.push(inst);
                    retained.dynamic_bounds.push(wb);
                    bmin = bmin.min(wb.0);
                    bmax = bmax.max(wb.1);
                    let pref = &mut retained.part_refs[part_ref_idx as usize];
                    pref.batch_idx = batch_idx;
                    pref.instance_idx = inst_idx;
                }
                let end = retained.dynamic_instances.len() as u32;
                let cull_back = batch_cull_back(
                    &material,
                    &retained.dynamic_instances[start as usize..end as usize],
                );
                retained.dynamic_batches.push(RetainedBatchSpec {
                    geometry,
                    material: Arc::new(material),
                    start,
                    end,
                    world_bounds: Some((bmin, bmax)),
                    cull_back,
                    material_slot: 0,
                    bindless_material_slot: None,
                    baked_bindless_slot: None,
                });
                retained.dynamic_batch_bounds_dirty.push(false);
            }

            // If the scene has ZERO retained meshes (e.g., standalone instance_set, standalone
            // skinned/morphed actor, or pure 2D sprites), keep RetainedScene inactive so the
            // direct path runs without hybrid overlay overhead.
            if retained.static_batches.is_empty()
                && retained.dynamic_batches.is_empty()
                && retained.transparent_entries.is_empty()
            {
                retained.active = false;
                retained.stats.active = false;
                retained.stats.overlay_entities = retained.overlay_entity_indices.len();
                self.retained_scene = retained;
                return Ok(false);
            }

            retained.static_scene_bounds = static_scene_min
                .is_finite()
                .then_some((static_scene_min, static_scene_max));
            retained.static_full_upload_needed = true;
            retained.dynamic_full_upload_needed = true;
            retained.aabb_full_upload_needed = true;
            retained.dirty_aabb_slots.clear();
            retained.render_batches_dirty = true;
            retained.materials_admitted = false;
            retained.active = true;
            retained.explicit_mode = false;
            retained.source_len = entities.len();
            retained.cached_presence = presence;
            if let Some((we, te)) = world_epoch {
                retained.world_epoch = we;
                retained.topology_epoch = te;
                retained.has_world_epochs = true;
            }
            retained.geometry_generation = self.geometry_generation;
            retained.textures_generation = self.textures_generation;
            retained.programs_epoch = self.programs.borrow().epoch;
            retained.stats.active = true;
            retained.stats.overlay_entities = retained.overlay_entity_indices.len();
            retained.stats.full_rebuilds = retained.stats.full_rebuilds.saturating_add(1);
            retained.sync_render_arrays();

            self.retained_scene = retained;
            Ok(true)
        }

        /// Synchronize `RetainedScene` incrementally from `&[RenderEntity]` with optional
        /// exact `dirty_indices` and `(world_epoch, topology_epoch)` hints.
        /// Returns `Ok(true)` when `RetainedScene` is active and ready for rendering, or
        /// `Ok(false)` when the scene must use the legacy immediate-mode path.
        pub(crate) fn sync_retained_from_entities(
            &mut self,
            world_epoch: Option<(u64, u64)>,
            entities: &[RenderEntity],
            dirty_indices: Option<&[usize]>,
            presence: EntityPresence,
        ) -> Result<bool, RenderError> {
            if !self.retained_scene.enabled || !RetainedScene::presence_eligible(presence) {
                self.retained_scene.active = false;
                self.retained_scene.stats.active = false;
                return Ok(false);
            }
            let programs_epoch = self.programs.borrow().epoch;
            let can_incremental = self.retained_scene.active
                && !self.retained_scene.explicit_mode
                && self.retained_scene.source_len == entities.len()
                && self.retained_scene.has_environment == presence.environment
                && (!self.retained_scene.has_uv_scroll
                    || self.retained_scene.presentation_time_bits
                        == self.presentation_time.to_bits())
                && self.retained_scene.generations_match(
                    self.geometry_generation,
                    self.textures_generation,
                    programs_epoch,
                )
                && world_epoch.is_none_or(|(we, te)| {
                    !self.retained_scene.has_world_epochs
                        || (self.retained_scene.world_epoch == we
                            && self.retained_scene.topology_epoch == te)
                });

            if !can_incremental {
                return self.rebuild_retained_scene_from_slice(world_epoch, entities, presence);
            }

            self.retained_scene.start_promotion_list();
            let has_probes = self.retained_scene.has_reflection_probes;
            let mut needs_full_rebuild = false;
            let mut check_env_fp = false;

            if let Some(dirty) = dirty_indices {
                // O(K) fast path: skip scanning all N - K unchanged static entities!
                let static_count = self.retained_scene.stats.static_entities as u64;
                let mut touched_static = 0u64;
                for &idx in dirty {
                    let Some(e) = entities.get(idx) else {
                        needs_full_rebuild = true;
                        break;
                    };
                    let slot = &self.retained_scene.slots[idx];
                    if slot.id != e.id {
                        needs_full_rebuild = true;
                        break;
                    }
                    let is_env_src =
                        e.environment_lighting.is_some() || e.reflection_probe.is_some();
                    if is_env_src || slot.is_env_source {
                        check_env_fp = true;
                    }
                    let wants_overlay = entity_needs_immediate_overlay(e, &self.assets, has_probes);
                    if wants_overlay != slot.is_overlay {
                        needs_full_rebuild = true;
                        break;
                    }
                    if slot.is_overlay {
                        // Overlay entity (skinned hero, terrain, morph, LOD, etc.) is evaluated
                        // live every frame without rebuilding RetainedScene!
                        continue;
                    }
                    if slot.is_static {
                        touched_static += 1;
                    }
                    let fp = entity_structural_fingerprint(e);
                    if fp != slot.structural_fingerprint {
                        needs_full_rebuild = true;
                        break;
                    }
                    if e.active != slot.active
                        && !self.retained_scene.patch_slot_active(
                            idx,
                            e.active,
                            entity_has_retained_geometry(e),
                        )
                    {
                        needs_full_rebuild = true;
                        break;
                    }
                    let color_bits = e.color.map(f32::to_bits);
                    let rough_bits = e.roughness.to_bits();
                    let metal_bits = e.metallic.to_bits();
                    let slot = &self.retained_scene.slots[idx];
                    if color_bits != slot.color_bits
                        || rough_bits != slot.roughness_bits
                        || metal_bits != slot.metallic_bits
                    {
                        self.retained_scene.patch_slot_color_material(
                            idx,
                            e.color,
                            e.roughness,
                            e.metallic,
                        );
                    }
                    let bits = TransformBits::from_entity(e);
                    if bits != self.retained_scene.slots[idx].transform_bits {
                        if has_probes && self.retained_scene.slots[idx].is_static {
                            needs_full_rebuild = true;
                            break;
                        }
                        let world = entity_matrix(e);
                        if e.active {
                            self.retained_scene.update_slot_transform(idx, bits, world);
                        } else {
                            self.retained_scene.slots[idx].transform_bits = bits;
                            self.retained_scene.slots[idx].world_matrix = world;
                        }
                    }
                }
                if !needs_full_rebuild {
                    self.retained_scene.stats.skipped_static_scans = self
                        .retained_scene
                        .stats
                        .skipped_static_scans
                        .saturating_add(static_count.saturating_sub(touched_static));
                }
            } else {
                // Automatic slice-diff fast path: check transform + structural fingerprint
                // without re-interning SHA-256 mesh/texture strings or rebuilding static props!
                let mut skipped_static = 0u64;
                for (idx, e) in entities.iter().enumerate() {
                    let slot = &self.retained_scene.slots[idx];
                    if slot.id != e.id {
                        needs_full_rebuild = true;
                        break;
                    }
                    let is_env_src =
                        e.environment_lighting.is_some() || e.reflection_probe.is_some();
                    if is_env_src || slot.is_env_source {
                        check_env_fp = true;
                    }
                    let wants_overlay = entity_needs_immediate_overlay(e, &self.assets, has_probes);
                    if wants_overlay != slot.is_overlay {
                        needs_full_rebuild = true;
                        break;
                    }
                    if slot.is_overlay {
                        continue;
                    }
                    let fp = entity_structural_fingerprint(e);
                    if fp != slot.structural_fingerprint {
                        needs_full_rebuild = true;
                        break;
                    }
                    let active_changed = e.active != slot.active;
                    if active_changed
                        && !self.retained_scene.patch_slot_active(
                            idx,
                            e.active,
                            entity_has_retained_geometry(e),
                        )
                    {
                        needs_full_rebuild = true;
                        break;
                    }
                    let color_bits = e.color.map(f32::to_bits);
                    let rough_bits = e.roughness.to_bits();
                    let metal_bits = e.metallic.to_bits();
                    let slot = &self.retained_scene.slots[idx];
                    let color_changed = color_bits != slot.color_bits
                        || rough_bits != slot.roughness_bits
                        || metal_bits != slot.metallic_bits;
                    if color_changed {
                        self.retained_scene.patch_slot_color_material(
                            idx,
                            e.color,
                            e.roughness,
                            e.metallic,
                        );
                    }
                    let bits = TransformBits::from_entity(e);
                    let slot = &self.retained_scene.slots[idx];
                    if bits == slot.transform_bits {
                        if !active_changed
                            && !color_changed
                            && slot.is_static
                            && slot.parts_start != slot.parts_end
                        {
                            skipped_static += 1;
                        }
                    } else {
                        if has_probes && slot.is_static {
                            needs_full_rebuild = true;
                            break;
                        }
                        let world = entity_matrix(e);
                        if e.active {
                            self.retained_scene.update_slot_transform(idx, bits, world);
                        } else {
                            self.retained_scene.slots[idx].transform_bits = bits;
                            self.retained_scene.slots[idx].world_matrix = world;
                        }
                    }
                }
                if !needs_full_rebuild {
                    self.retained_scene.stats.skipped_static_scans = self
                        .retained_scene
                        .stats
                        .skipped_static_scans
                        .saturating_add(skipped_static);
                }
            }

            if !needs_full_rebuild
                && check_env_fp
                && environment_fingerprint(entities, presence)
                    != self.retained_scene.environment_fingerprint
            {
                needs_full_rebuild = true;
            }

            if needs_full_rebuild {
                return self.rebuild_retained_scene_from_slice(world_epoch, entities, presence);
            }

            // If promotions left excessive static gaps (>25% of static capacity and >= 64),
            // compact cleanly; otherwise static batches keep their O(1) swap-removed ranges!
            if self.retained_scene.static_gap_slots >= 64
                && self.retained_scene.static_gap_slots * 4
                    > self.retained_scene.static_instances.len()
            {
                return self.rebuild_retained_scene_from_slice(world_epoch, entities, presence);
            }

            if self.retained_scene.dynamic_layout_dirty {
                self.rebuild_retained_dynamic_tier();
            }
            self.retained_scene.refresh_dirty_dynamic_batch_bounds();
            self.retained_scene.sync_render_arrays();
            self.retained_scene.cached_presence = presence;
            if let Some((we, te)) = world_epoch {
                self.retained_scene.world_epoch = we;
                self.retained_scene.topology_epoch = te;
                self.retained_scene.has_world_epochs = true;
            }
            self.retained_scene.stats.incremental_frames = self
                .retained_scene
                .stats
                .incremental_frames
                .saturating_add(1);
            Ok(true)
        }

        /// Admit retained opaque batch materials and bake bindless material table slots
        /// into static/dynamic instances ONCE (skipped on steady-state frames!).
        pub(in crate::renderer) fn ensure_retained_materials_admitted(
            &mut self,
            material_keys: &mut FastSet<MaterialKey>,
            open_encoder: &mut Option<wgpu::CommandEncoder>,
            prior_view_in_encoder: &mut bool,
        ) -> Result<(), RenderError> {
            let bindless_enabled = self.bindless_textures.is_enabled();
            let mats_gen = self.materials.generation();
            if self.retained_scene.materials_admitted
                && self.retained_scene.materials_generation == mats_gen
                && self.retained_scene.bindless_enabled == bindless_enabled
            {
                return Ok(());
            }
            material_keys.clear();
            for spec in &self.retained_scene.static_batches {
                if spec.start < spec.end {
                    material_keys.insert(*spec.material);
                }
            }
            for spec in &self.retained_scene.dynamic_batches {
                if spec.start < spec.end {
                    material_keys.insert(*spec.material);
                }
            }
            for entry in &self.retained_scene.transparent_entries {
                if entry.alive {
                    material_keys.insert(entry.material);
                }
            }
            if *prior_view_in_encoder && !self.materials_all_admitted(material_keys) {
                self.flush_open_encoder(open_encoder);
                *prior_view_in_encoder = false;
            }
            // In hybrid mode (when overlay entities exist), never retire live overlay
            // materials during retained admission; the unified `resolve_view_materials`
            // pass handles retirement once overlay + transparent keys are collected.
            if self.retained_scene.overlay_entity_indices.is_empty() {
                self.admit_materials(material_keys)?;
            } else {
                self.admit_materials_preserving_live(material_keys)?;
            }

            let mut retained = std::mem::take(&mut self.retained_scene);
            let mut static_bindless_changed = false;
            for spec in &mut retained.static_batches {
                if spec.start == spec.end {
                    continue;
                }
                spec.material_slot = self.materials.slot(&spec.material);
                let has_splatmap = retained.static_instances
                    [spec.start as usize..spec.end as usize]
                    .iter()
                    .any(|inst| (inst.material[3].round() as u32 & 16) != 0);
                if !has_splatmap && !matches!(spec.geometry, Geometry::Terrain(..)) {
                    self.prepare_bindless_material_textures(&spec.material);
                }
                let probe = Batch {
                    static_instances: None,
                    static_buffer_id: 0,
                    static_bounds: None,
                    lod_chain: None,
                    casts_shadow: true,
                    is_dynamic: false,
                    world_bounds: spec.world_bounds,
                    skin: None,
                    morph: None,
                    material: Arc::clone(&spec.material),
                    material_slot: spec.material_slot,
                    bindless_material_slot: None,
                    baked_bindless_slot: spec.baked_bindless_slot,
                    has_splatmap,
                    blended: false,
                    cull_back: spec.cull_back,
                    geometry: spec.geometry,
                    start: spec.start,
                    end: spec.end,
                };
                let new_slot = if self.is_batch_bindless_eligible(&probe) {
                    let entry = self.build_gpu_material_entry(&spec.material);
                    self.material_table
                        .lookup(&entry)
                        .or_else(|| self.intern_material_table_entry(&spec.material, material_keys))
                } else {
                    None
                };
                spec.bindless_material_slot = new_slot;
                if spec.baked_bindless_slot != new_slot {
                    let encoded = new_slot.map_or(0.0, |idx| idx as f32);
                    for inst in
                        &mut retained.static_instances[spec.start as usize..spec.end as usize]
                    {
                        inst.meta[2] = encoded;
                    }
                    spec.baked_bindless_slot = new_slot;
                    static_bindless_changed = true;
                }
            }
            if static_bindless_changed {
                retained.static_full_upload_needed = true;
            }

            let mut dynamic_bindless_changed = false;
            for spec in &mut retained.dynamic_batches {
                if spec.start == spec.end {
                    continue;
                }
                spec.material_slot = self.materials.slot(&spec.material);
                let has_splatmap = retained.dynamic_instances
                    [spec.start as usize..spec.end as usize]
                    .iter()
                    .any(|inst| (inst.material[3].round() as u32 & 16) != 0);
                if !has_splatmap && !matches!(spec.geometry, Geometry::Terrain(..)) {
                    self.prepare_bindless_material_textures(&spec.material);
                }
                let probe = Batch {
                    static_instances: None,
                    static_buffer_id: 0,
                    static_bounds: None,
                    lod_chain: None,
                    casts_shadow: true,
                    is_dynamic: true,
                    world_bounds: spec.world_bounds,
                    skin: None,
                    morph: None,
                    material: Arc::clone(&spec.material),
                    material_slot: spec.material_slot,
                    bindless_material_slot: None,
                    baked_bindless_slot: spec.baked_bindless_slot,
                    has_splatmap,
                    blended: false,
                    cull_back: spec.cull_back,
                    geometry: spec.geometry,
                    start: spec.start,
                    end: spec.end,
                };
                let new_slot = if self.is_batch_bindless_eligible(&probe) {
                    let entry = self.build_gpu_material_entry(&spec.material);
                    self.material_table
                        .lookup(&entry)
                        .or_else(|| self.intern_material_table_entry(&spec.material, material_keys))
                } else {
                    None
                };
                spec.bindless_material_slot = new_slot;
                if spec.baked_bindless_slot != new_slot {
                    let encoded = new_slot.map_or(0.0, |idx| idx as f32);
                    for inst in
                        &mut retained.dynamic_instances[spec.start as usize..spec.end as usize]
                    {
                        inst.meta[2] = encoded;
                    }
                    spec.baked_bindless_slot = new_slot;
                    dynamic_bindless_changed = true;
                }
            }
            if dynamic_bindless_changed {
                retained.dynamic_full_upload_needed = true;
            }

            retained.render_batches_dirty = true;
            retained.sync_render_arrays();
            retained.materials_generation = self.materials.generation();
            retained.bindless_enabled = bindless_enabled;
            retained.materials_admitted = true;
            self.retained_scene = retained;
            Ok(())
        }

        /// Upload ONLY dirty retained instance slices into `self.instance_buffer` at exact
        /// byte offsets (zero `memcmp` and zero GPU writes over unchanged static instances!).
        /// `tail_instances` holds per-view hybrid overlay opaque instances (`[0..overlay_opaque_len)`)
        /// followed by transparent mesh instances (`[overlay_opaque_len..]`), placed at disjoint
        /// `tail_offset >= opaque_len` so multi-view frames share one CommandEncoder.
        pub(crate) fn upload_retained_instances(
            &mut self,
            tail_instances: &[Instance],
            overlay_opaque_len: usize,
            tail_offset: usize,
            open_encoder: &mut Option<wgpu::CommandEncoder>,
            prior_view_in_encoder: &mut bool,
        ) -> Result<RetainedGpuSyncOutcome, RenderError> {
            let static_len = self.retained_scene.static_instances.len();
            let dyn_len = self.retained_scene.dynamic_instances.len();
            let opaque_len = static_len + dyn_len;
            let tail_offset = tail_offset.max(opaque_len);
            let total_len = tail_offset + tail_instances.len();
            if total_len > 50_000 {
                return Err(error(
                    "Renderer exceeds the 50,000 primitive-instance budget",
                ));
            }
            if total_len > self.instance_capacity {
                if *prior_view_in_encoder {
                    self.flush_open_encoder(open_encoder);
                    *prior_view_in_encoder = false;
                }
                self.instance_capacity = total_len.next_power_of_two();
                self.instance_buffer = instance_buffer(
                    &self.device,
                    self.instance_capacity,
                    self.gpu_cull.is_some(),
                );
                self.instance_buffer_generation = self.instance_buffer_generation.wrapping_add(1);
                self.instance_upload_cache.invalidate();
            }

            let buf_gen = self.instance_buffer_generation;
            let stride = size_of::<Instance>() as u64;
            let mut outcome = RetainedGpuSyncOutcome::default();
            let static_active_toggled = self.retained_scene.static_active_toggled;
            self.retained_scene.static_active_toggled = false;
            let static_instance_promoted =
                std::mem::take(&mut self.retained_scene.static_instance_promoted);

            // 1. Static tier: uploaded ONCE on initial build / resize / static structural edit.
            let need_static_full = self.retained_scene.static_full_upload_needed
                || self.retained_scene.static_gpu_synced_generation != buf_gen;
            if need_static_full {
                if static_len > 0 {
                    if *prior_view_in_encoder {
                        self.flush_open_encoder(open_encoder);
                        *prior_view_in_encoder = false;
                    }
                    self.queue.write_buffer(
                        &self.instance_buffer,
                        0,
                        bytemuck::cast_slice(&self.retained_scene.static_instances),
                    );
                    self.instance_upload_cache.invalidate();
                    outcome.any_instance_written = true;
                    outcome.static_structural_written = true;
                }
                self.retained_scene.static_dirty_slots.clear();
                self.retained_scene.static_full_upload_needed = false;
                self.retained_scene.static_gpu_synced_generation = buf_gen;
            } else if !self.retained_scene.static_dirty_slots.is_empty() {
                if *prior_view_in_encoder {
                    self.flush_open_encoder(open_encoder);
                    *prior_view_in_encoder = false;
                }
                let ranges = coalesce_dirty_ranges(&mut self.retained_scene.static_dirty_slots, 0);
                for (start, end) in ranges {
                    let slice = &self.retained_scene.static_instances[start as usize..end as usize];
                    self.queue.write_buffer(
                        &self.instance_buffer,
                        u64::from(start) * stride,
                        bytemuck::cast_slice(slice),
                    );
                }
                self.retained_scene.static_dirty_slots.clear();
                self.instance_upload_cache.invalidate();
                outcome.any_instance_written = true;
                outcome.static_structural_written = static_active_toggled;
            }
            outcome.static_promotion_changed =
                static_instance_promoted && !outcome.static_structural_written;

            // 2. Dynamic tier: upload ONLY dirty dynamic slots at exact byte offset!
            let need_dyn_full = self.retained_scene.dynamic_full_upload_needed
                || self.retained_scene.dynamic_gpu_synced_generation != buf_gen;
            let dyn_base = static_len as u64;
            if need_dyn_full {
                if dyn_len > 0 {
                    if *prior_view_in_encoder {
                        self.flush_open_encoder(open_encoder);
                        *prior_view_in_encoder = false;
                    }
                    self.queue.write_buffer(
                        &self.instance_buffer,
                        dyn_base * stride,
                        bytemuck::cast_slice(&self.retained_scene.dynamic_instances),
                    );
                    self.instance_upload_cache.invalidate();
                    outcome.any_instance_written = true;
                    outcome.dynamic_written = true;
                    // Count dynamic tier uploads on incremental promotions/updates,
                    // not on the initial full rebuild frame.
                    if self.retained_scene.stats.incremental_frames > 0
                        || self.retained_scene.explicit_mode
                    {
                        self.retained_scene.stats.dirty_transform_uploads = self
                            .retained_scene
                            .stats
                            .dirty_transform_uploads
                            .saturating_add(dyn_len as u64);
                        self.retained_scene.stats.dirty_upload_bytes = self
                            .retained_scene
                            .stats
                            .dirty_upload_bytes
                            .saturating_add((dyn_len * size_of::<Instance>()) as u64);
                    }
                }
                self.retained_scene.dynamic_dirty_slots.clear();
                self.retained_scene.dynamic_full_upload_needed = false;
                self.retained_scene.dynamic_gpu_synced_generation = buf_gen;
            } else if !self.retained_scene.dynamic_dirty_slots.is_empty() {
                if *prior_view_in_encoder {
                    self.flush_open_encoder(open_encoder);
                    *prior_view_in_encoder = false;
                }
                let ranges = coalesce_dirty_ranges(&mut self.retained_scene.dynamic_dirty_slots, 0);
                for (start, end) in ranges {
                    let slice =
                        &self.retained_scene.dynamic_instances[start as usize..end as usize];
                    let byte_offset = (dyn_base + u64::from(start)) * stride;
                    self.queue.write_buffer(
                        &self.instance_buffer,
                        byte_offset,
                        bytemuck::cast_slice(slice),
                    );
                    let count = u64::from(end - start);
                    self.retained_scene.stats.dirty_transform_uploads = self
                        .retained_scene
                        .stats
                        .dirty_transform_uploads
                        .saturating_add(count);
                    self.retained_scene.stats.dirty_upload_bytes = self
                        .retained_scene
                        .stats
                        .dirty_upload_bytes
                        .saturating_add(count * stride);
                }
                self.retained_scene.dynamic_dirty_slots.clear();
                self.instance_upload_cache.invalidate();
                outcome.any_instance_written = true;
                outcome.dynamic_written = true;
            }

            // 3. Hybrid overlay opaque + transparent tail (if any): written at disjoint
            // `tail_offset` so multi-view frames share one CommandEncoder without aliasing!
            if !tail_instances.is_empty() {
                if *prior_view_in_encoder && tail_offset == opaque_len {
                    self.flush_open_encoder(open_encoder);
                    *prior_view_in_encoder = false;
                }
                self.queue.write_buffer(
                    &self.instance_buffer,
                    (tail_offset as u64) * stride,
                    bytemuck::cast_slice(tail_instances),
                );
                self.instance_upload_cache.invalidate();
                outcome.any_instance_written = true;
                if overlay_opaque_len > 0 {
                    outcome.dynamic_written = true;
                }
            }

            if outcome.any_instance_written {
                self.instance_data_revision = self.instance_data_revision.wrapping_add(1);
            }
            if outcome.static_structural_written
                || outcome.static_promotion_changed
                || outcome.dynamic_written
                || (!need_static_full && outcome.any_instance_written && tail_instances.is_empty())
            {
                self.opaque_instance_data_revision =
                    self.opaque_instance_data_revision.wrapping_add(1);
            }
            if outcome.static_structural_written {
                self.static_opaque_instance_data_revision =
                    self.static_opaque_instance_data_revision.wrapping_add(1);
            }
            if outcome.static_promotion_changed {
                self.static_promotion_revision = self.static_promotion_revision.wrapping_add(1);
            }
            if outcome.dynamic_written {
                self.dynamic_opaque_instance_data_revision =
                    self.dynamic_opaque_instance_data_revision.wrapping_add(1);
            }
            Ok(outcome)
        }
    }
}

#[cfg(any(target_arch = "wasm32", feature = "native"))]
pub(crate) use gpu::{RetainedGpuSyncOutcome, RetainedScene};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesce_dirty_ranges_packs_contiguous_and_disjoint_slots_tightly() {
        let mut empty = Vec::new();
        assert!(coalesce_dirty_ranges(&mut empty, 0).is_empty());

        let mut single = vec![42];
        assert_eq!(coalesce_dirty_ranges(&mut single, 0), vec![(42, 43)]);

        // Unsorted with duplicates and two contiguous islands.
        let mut slots = vec![10, 2, 11, 0, 1, 2, 12, 25];
        assert_eq!(
            coalesce_dirty_ranges(&mut slots, 0),
            vec![(0, 3), (10, 13), (25, 26)]
        );

        // With max_gap = 2, islands separated by 2 slots merge.
        let mut gapped = vec![1, 4, 5, 20];
        assert_eq!(
            coalesce_dirty_ranges(&mut gapped, 2),
            vec![(1, 6), (20, 21)]
        );
    }

    #[test]
    fn entity_id_key_is_deterministic_and_distinct() {
        let a = entity_id_key("prop-0001");
        let b = entity_id_key("prop-0002");
        assert_eq!(a, entity_id_key("prop-0001"));
        assert_ne!(a, b);
    }

    #[test]
    fn likely_dynamic_role_classifies_actors_vs_static_props() {
        assert!(is_likely_dynamic_role("player"));
        assert!(is_likely_dynamic_role("actor"));
        assert!(is_likely_dynamic_role("enemy"));
        assert!(is_likely_dynamic_role("dynamic"));
        assert!(!is_likely_dynamic_role("decoration"));
        assert!(!is_likely_dynamic_role("static"));
        assert!(!is_likely_dynamic_role("object"));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn retained_scene_slot_interning_static_dynamic_partition_sparse_upload_and_add_remove_replace()
    {
        use super::super::*;
        use engine_core::RenderEntity;
        use glam::{Mat4, Quat, Vec3};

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
                    "target": [0.0, 0.5, 0.0],
                    "yaw": 0.4,
                    "pitch": 0.45,
                    "distance": 18.0,
                    "ortho_height": 10.0,
                    "fov_y": 0.8,
                    "near": 0.1,
                    "far": 100.0
                })
                .to_string(),
            )
            .unwrap();

        // Import a valid 2x2 PNG texture so we can verify TextureId persistent interning.
        let mut img = image::RgbaImage::new(2, 2);
        for p in img.pixels_mut() {
            *p = image::Rgba([220, 180, 140, 255]);
        }
        let mut png = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let tex_id = {
            use sha2::{Digest, Sha256};
            format!("{:x}", Sha256::digest(&png))
        };
        renderer.import_texture(&tex_id, &png).unwrap();

        let make_box = |idx: usize, pos: [f32; 3], color: [f32; 3], tex: Option<String>| {
            let world = Mat4::from_scale_rotation_translation(
                Vec3::splat(0.6),
                Quat::IDENTITY,
                Vec3::from_array(pos),
            )
            .to_cols_array_2d();
            RenderEntity {
                id: format!("e7100000-0000-4000-8000-{idx:012}"),
                label: format!("RetainedEnt {idx}"),
                kind: "box".into(),
                role: "decoration".into(),
                active: true,
                color,
                roughness: 0.6,
                metallic: 0.1,
                material_override: false,
                translation: pos,
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: [0.6, 0.6, 0.6],
                world_matrix: Some(world),
                color_texture: tex,
                material_features: None,
                surface: None,
                light: None,
                light2d: None,
                light2d_environment: None,
                light2d_occluder: None,
                light2d_receiver: None,
                environment_lighting: None,
                reflection_probe: None,
                lightmap: None,
                decal: None,
                debug_draw: None,
                gpu_particle_emitter: None,
                gpu_particle_state: None,
                instance_set: None,
                instance_burst: None,
                vat_crowd: None,
                procedural_mesh: None,
                terrain: None,
                mesh_id: None,
                mesh_node: None,
                mesh_lod: None,
                lod: None,
                camera2d: None,
                skin: None,
                morph_weights: None,
                sprite: None,
                tilemap: None,
                sprite_skin: None,
                render_pipeline: None,
                view_texture: None,
                pixel_snap: None,
                dither_fade: None,
            }
        };

        // Frame 0: populate 64 static props + 4 dynamic actors via explicit delta API.
        renderer.begin_retained_delta(1);
        for i in 0..64usize {
            let x = (i % 8) as f32 * 1.5 - 5.25;
            let z = (i / 8) as f32 * 1.5 - 5.25;
            let e = make_box(i, [x, 0.0, z], [0.6, 0.65, 0.7], Some(tex_id.clone()));
            renderer
                .upsert_retained_entity(100 + i as u64, &e, true)
                .unwrap();
        }
        for j in 0..4usize {
            let e = make_box(
                1000 + j,
                [j as f32 * 1.2 - 1.8, 1.2, 0.0],
                [0.9, 0.3, 0.2],
                Some(tex_id.clone()),
            );
            renderer
                .upsert_retained_entity(1000 + j as u64, &e, false)
                .unwrap();
        }
        renderer.draw_retained_scene(&[], &[]).unwrap();

        let s0 = renderer.retained_scene_stats();
        assert!(s0.enabled && s0.active);
        assert_eq!(s0.static_entities, 64);
        assert_eq!(s0.dynamic_entities, 4);
        assert_eq!(s0.static_instances, 64);
        assert_eq!(s0.dynamic_instances, 4);
        assert_eq!(s0.full_rebuilds, 1);
        // Verify persistent TextureId interning on slots.
        assert!(
            renderer
                .retained_scene
                .slots
                .iter()
                .all(|slot| slot.texture_ids[0].is_some()),
            "all textured slots must retain pre-interned TextureId handles"
        );
        let uploads_after_build = s0.dirty_transform_uploads;
        let bytes_after_build = s0.dirty_upload_bytes;
        let static_rev_after_build = renderer.static_opaque_instance_data_revision;

        // Frames 1..=5: move ONLY 2 of the 4 dynamic actors per frame.
        // Verify O(K) upload bytes (2 * 144 bytes/frame), zero static scans, zero full rebuilds.
        let stride = std::mem::size_of::<Instance>() as u64;
        for step in 1..=5u64 {
            renderer.begin_retained_delta(1 + step);
            for j in 0..2u64 {
                let m = Mat4::from_scale_rotation_translation(
                    Vec3::splat(0.6),
                    Quat::IDENTITY,
                    Vec3::new(
                        -1.8 + j as f32 * 1.2,
                        1.2 + step as f32 * 0.2,
                        0.25 * step as f32,
                    ),
                )
                .to_cols_array_2d();
                assert!(renderer.update_retained_transform(1000 + j, m));
            }
            renderer.draw_retained_scene(&[], &[]).unwrap();
        }

        let s5 = renderer.retained_scene_stats();
        assert_eq!(
            s5.full_rebuilds, 1,
            "moving dynamic actors must never trigger full rebuild"
        );
        assert_eq!(
            renderer.static_opaque_instance_data_revision, static_rev_after_build,
            "moving dynamic actors must never rewrite static GPU instances"
        );
        assert_eq!(
            s5.dirty_transform_uploads - uploads_after_build,
            10,
            "expected exactly 2 dirty dynamic actors * 5 frames = 10 transform uploads"
        );
        assert_eq!(
            s5.dirty_upload_bytes - bytes_after_build,
            10 * stride,
            "dirty upload bytes must be strictly O(K) = 10 * sizeof(Instance), not O(N)"
        );
        assert_eq!(s5.skipped_static_scans, 64 * 5);

        // Test clean add, replace (color/material update), and remove on dynamic tier without touching static!
        renderer.begin_retained_delta(10);
        let extra = make_box(2000, [0.0, 2.0, 0.0], [0.2, 0.9, 0.3], None);
        renderer
            .upsert_retained_entity(2000, &extra, false)
            .unwrap();
        renderer.draw_retained_scene(&[], &[]).unwrap();
        assert_eq!(renderer.retained_scene_stats().dynamic_entities, 5);
        assert_eq!(renderer.retained_scene_stats().full_rebuilds, 1);

        // Replace dynamic entity 2000 with a different color.
        renderer.begin_retained_delta(11);
        let replaced = make_box(2000, [0.0, 2.0, 0.0], [0.95, 0.9, 0.1], None);
        renderer
            .upsert_retained_entity(2000, &replaced, false)
            .unwrap();
        renderer.draw_retained_scene(&[], &[]).unwrap();
        assert_eq!(renderer.retained_scene_stats().dynamic_entities, 5);
        assert_eq!(renderer.retained_scene_stats().full_rebuilds, 1);

        // Remove dynamic entity 2000.
        renderer.begin_retained_delta(12);
        assert!(renderer.remove_retained_entity(2000));
        assert!(!renderer.remove_retained_entity(2000));
        renderer.draw_retained_scene(&[], &[]).unwrap();
        assert_eq!(renderer.retained_scene_stats().dynamic_entities, 4);
        assert_eq!(renderer.retained_scene_stats().full_rebuilds, 1);

        // Automatic O(1) static -> dynamic promotion without a full rebuild!
        renderer.begin_retained_delta(13);
        let moved_prop = Mat4::from_scale_rotation_translation(
            Vec3::splat(0.6),
            Quat::IDENTITY,
            Vec3::new(0.0, 3.0, 0.0),
        )
        .to_cols_array_2d();
        assert!(renderer.update_retained_transform(100, moved_prop));
        renderer.draw_retained_scene(&[], &[]).unwrap();
        let s_prom = renderer.retained_scene_stats();
        assert_eq!(s_prom.automatic_promotions, 1);
        assert_eq!(s_prom.static_entities, 63);
        assert_eq!(s_prom.dynamic_entities, 5);
        assert_eq!(s_prom.full_rebuilds, 1);
        assert!(renderer.fault.lock().unwrap().is_none());
    }
}
