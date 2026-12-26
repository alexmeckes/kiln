//! Per-view decal, sprite, mesh, batch, transparent draw, and material preparation.
use super::super::*;
use super::batches::{batch_cull_back, compute_batch_world_bounds};

pub(super) struct MeshCollectBuffers<'a, 'b> {
    pub(super) group_map: &'a mut FastMap<GroupKey, usize>,
    pub(super) group_keys: &'a mut Vec<GroupKey>,
    pub(super) group_material_ids: &'a mut Vec<u32>,
    pub(super) group_lists: &'a mut GroupListPool,
    pub(super) transparent: &'a mut Vec<TransparentPending<'b>>,
    pub(super) shared_transparent: Option<&'a mut Vec<SharedTransparentMesh>>,
    pub(super) pending_skins: &'a mut Vec<PendingSkinWork<'b>>,
    pub(super) skin_scratch: &'a mut Vec<Mat4>,
    pub(super) camera_frustum: Option<&'a gpu_bounds::FrustumPlanes>,
}

pub(super) struct OpaqueBatchBuffers<'a> {
    pub(super) group_keys: &'a [GroupKey],
    pub(super) group_material_ids: &'a [u32],
    pub(super) group_lists: &'a mut GroupListPool,
    pub(super) group_order: &'a mut Vec<usize>,
    pub(super) instances: &'a mut Vec<Instance>,
    pub(super) batches: &'a mut Vec<Batch>,
    pub(super) instance_world_bounds: &'a mut Vec<(Vec3, Vec3)>,
    pub(super) bounds_spans: &'a mut Vec<BoundsSpan>,
    pub(super) lod_bucket_indices: &'a mut [Vec<usize>; MAX_BATCH_LODS],
}

pub(super) struct TransparentBuildBuffers<'a, 'b> {
    pub(super) entities: &'b [RenderEntity],
    pub(super) gpu_visible: &'a [&'b str],
    pub(super) transparent: &'a mut Vec<TransparentPending<'b>>,
    pub(super) transparent_order: &'a mut Vec<particles::TransparentEntry<'b>>,
    pub(super) transparent_sort_order: &'a mut Vec<u32>,
    pub(super) transparent_draws: &'a mut Vec<TransparentDraw<'b>>,
    pub(super) batches: &'a mut Vec<Batch>,
    pub(super) instances: &'a mut Vec<Instance>,
    /// Base GPU instance offset for transparent instances pushed into `instances`
    /// (`0` in immediate mode, `retained.opaque_instance_count` in retained mode).
    pub(super) instance_index_offset: u32,
    pub(super) instance_world_bounds: &'a mut Vec<(Vec3, Vec3)>,
    pub(super) billboards: &'a [particles::ParticleQuad<'b>],
    pub(super) billboard_instances: &'a mut Vec<sprites::Instance>,
    pub(super) trail_chunks: &'a [trails::Chunk<'b>],
    pub(super) xy_draws: &'a [trails::XyDraw<'b>],
    pub(super) weighted: bool,
}

pub(super) struct MaterialResolveBuffers<'a, 'b> {
    pub(super) batches: &'a mut [Batch],
    /// Additional live opaque batches (e.g. retained static/dynamic tiers) whose material
    /// keys must remain admitted and must not be retired during this view's resolution.
    pub(super) preserved_batches: &'a [Batch],
    pub(super) instances: &'a mut [Instance],
    /// Base GPU instance index corresponding to `instances[0]` (`0` in immediate mode,
    /// `overlay_range_start` when resolving overlay + transparent batches in retained mode).
    pub(super) instance_index_offset: usize,
    pub(super) xy_draws: &'a [trails::XyDraw<'b>],
    pub(super) cutout_batches: &'a [sprites::QuadBatch<'b>],
    pub(super) transparent_draws: &'a [TransparentDraw<'b>],
    pub(super) sprite_materials: &'a mut Vec<MaterialKey>,
    pub(super) sprite_material_used: &'a mut Vec<bool>,
    pub(super) sprite_material_cache: &'a mut FastMap<SpriteMaterialCacheKey, usize>,
    pub(super) xy_materials: &'a mut Vec<usize>,
    pub(super) cutout_materials: &'a mut Vec<usize>,
    pub(super) transparent_materials: &'a mut Vec<Option<usize>>,
    pub(super) material_keys: &'a mut FastSet<MaterialKey>,
    pub(super) post_materials: &'a mut Vec<MaterialKey>,
    pub(super) sprite_material_slots: &'a mut Vec<usize>,
    pub(super) post_material_slots: &'a mut Vec<usize>,
}

impl SceneRenderer {
    pub(super) fn prepare_decals<'a>(
        &mut self,
        entities: &'a [RenderEntity],
        presence: EntityPresence,
        view_frustum: Option<gpu_bounds::FrustumPlanes>,
        source: &mut Vec<[Vec3; 3]>,
        billboards: &mut Vec<particles::ParticleQuad<'a>>,
    ) -> Result<(usize, usize), RenderError> {
        self.decal_receiver_visits = 0;
        let mut decal_input = 0usize;
        let mut decal_output = 0usize;
        let mut culled_decals = 0u32;
        if presence.decal {
            let receivers = decal_receivers::Receivers::collect(entities).map_err(error)?;
            self.decal_receiver_visits = receivers.visited;
            let decal_frustum = view_frustum;
            // Scratch is view-local: rejected draws cannot retain stale geometry.
            // Lazily initialize clipping buffers only when a visible decal needs them.
            let mut clip_scratch = None;
            for owner in &receivers.owners {
                let decal = owner.decal.as_ref().unwrap();
                decal.validate().map_err(error)?;
                if !self.textures.contains_key(&decal.texture) {
                    return Err(error("Decal texture is not loaded"));
                }
                let receiver = receivers
                    .get(&decal.receiver)
                    .ok_or_else(|| error("Decal receiver is missing"))?;
                if receiver.skin.is_some()
                    || receiver.morph_weights.is_some()
                    || receiver.decal.is_some()
                {
                    return Err(error("Decals require a nondeformed receiver"));
                }
                if !owner.active || !receiver.active || !self.geometry_visible(receiver) {
                    continue;
                }
                if !decals::is_visible(owner, decal_frustum.as_ref()) {
                    culled_decals = culled_decals.saturating_add(1);
                    continue;
                }
                source.clear();
                let mut append = |mesh: &Mesh, model: Mat4| -> Result<(), RenderError> {
                    decal_input += mesh.triangles.len() / 3;
                    if decal_input > decals::MAX_INPUT {
                        return Err(error("Decal view exceeds 131072 receiver triangles"));
                    }
                    for tri in mesh.triangles.as_chunks::<3>().0 {
                        source.push(std::array::from_fn(|i| {
                            model.transform_point3(Vec3::from_array(mesh.position(tri[i] as usize)))
                        }));
                    }
                    Ok(())
                };
                if let Some(id) = &receiver.mesh_id {
                    let asset = self
                        .assets
                        .get(id)
                        .ok_or_else(|| error("Decal receiver mesh is not loaded"))?;
                    for part in asset.parts.iter().filter(|p| {
                        receiver
                            .mesh_node
                            .is_none_or(|n| p.node == Some(n as usize))
                    }) {
                        if !part.morph_targets.is_empty() {
                            return Err(error("Decals do not support morphed receiver assets"));
                        }
                        append(part, self.part_model(receiver, part))?;
                    }
                } else {
                    let geometry = if receiver.terrain.is_some() {
                        self.terrain_geometry(receiver)?
                    } else {
                        match receiver.kind.as_str() {
                            "box" => Geometry::Cube,
                            "sphere" => Geometry::Sphere,
                            _ => match CurvedKind::parse(&receiver.kind) {
                                Some(kind) => Geometry::Curved(kind),
                                None => {
                                    return Err(error("Decal receiver has no supported geometry"));
                                }
                            },
                        }
                    };
                    append(self.geometry(&geometry), entity_matrix(receiver))?;
                }
                let emitted = decals::project_into(
                    owner,
                    source,
                    &self.effective_camera(),
                    clip_scratch.get_or_insert_with(decals::Scratch::default),
                    billboards,
                )
                .map_err(error)?;
                decal_output += emitted;
                if decal_output > decals::MAX_OUTPUT {
                    return Err(error("Decal view exceeds 8192 output triangles"));
                }
            }
        }
        self.culled_decals = culled_decals;
        Ok((decal_input, decal_output))
    }

    pub(super) fn upload_sprite_quads(
        &mut self,
        sprite_quads: &[sprites::Quad<'_>],
        xy_draws: &[trails::XyDraw<'_>],
        upload_scratch: &mut Vec<sprites::Instance>,
        open_encoder: &mut Option<wgpu::CommandEncoder>,
        prior_view_in_encoder: &mut bool,
    ) {
        self.sprite_count = sprite_quads.len() as u32;
        self.sprite_batch_count = xy_draws
            .iter()
            .filter(|draw| matches!(draw, trails::XyDraw::Quads(_)))
            .count() as u32;
        let mut resized = false;
        if sprite_quads.len() > self.sprite_capacity {
            self.sprite_capacity = sprite_quads
                .len()
                .next_power_of_two()
                .max(self.sprite_capacity.saturating_mul(2));
            self.sprite_buffer = sprites_gpu::instance_buffer(&self.device, self.sprite_capacity);
            resized = true;
        }
        if !sprite_quads.is_empty() {
            // Keep CPU staging within PER_BUFFER_LIMIT so 16k-65k sprite frames upload in
            // bounded chunks without triggering a 10+ MiB trim/reallocation every frame.
            let max_chunk = staging::max_elements::<sprites::Instance>();
            if sprite_quads.len() <= max_chunk {
                staging::reserve_bounded(upload_scratch, sprite_quads.len());
                upload_scratch.extend(sprite_quads.iter().map(|q| q.instance));
                if self
                    .sprite_upload_cache
                    .would_write(upload_scratch, resized)
                {
                    if *prior_view_in_encoder {
                        self.flush_open_encoder(open_encoder);
                        *prior_view_in_encoder = false;
                    }
                    self.sprite_upload_cache.write_if_changed(
                        &self.queue,
                        &self.sprite_buffer,
                        upload_scratch,
                        resized,
                    );
                    self.sprite_buffer_write_gen = self.sprite_buffer_write_gen.wrapping_add(1);
                    self.large_sprite_chunk_hashes.clear();
                    #[cfg(test)]
                    {
                        self.sprite_buffer_uploads += 1;
                    }
                }
            } else {
                use sha2::{Digest, Sha256};
                self.sprite_upload_cache.invalidate();
                let chunk_count = sprite_quads.len().div_ceil(max_chunk);
                if resized || self.large_sprite_chunk_hashes.len() != chunk_count {
                    self.large_sprite_chunk_hashes.clear();
                }
                let stride = std::mem::size_of::<sprites::Instance>() as u64;
                staging::reserve_bounded(upload_scratch, max_chunk);
                let mut wrote_any = false;
                for (chunk_idx, chunk) in sprite_quads.chunks(max_chunk).enumerate() {
                    upload_scratch.clear();
                    upload_scratch.extend(chunk.iter().map(|q| q.instance));
                    let bytes: &[u8] = bytemuck::cast_slice(upload_scratch);
                    let hash: [u8; 32] = Sha256::digest(bytes).into();
                    if self.large_sprite_chunk_hashes.get(chunk_idx) == Some(&hash) {
                        continue;
                    }
                    if *prior_view_in_encoder {
                        self.flush_open_encoder(open_encoder);
                        *prior_view_in_encoder = false;
                    }
                    let byte_offset = (chunk_idx * max_chunk) as u64 * stride;
                    self.queue
                        .write_buffer(&self.sprite_buffer, byte_offset, bytes);
                    if chunk_idx < self.large_sprite_chunk_hashes.len() {
                        self.large_sprite_chunk_hashes[chunk_idx] = hash;
                    } else {
                        self.large_sprite_chunk_hashes.push(hash);
                    }
                    wrote_any = true;
                }
                if wrote_any {
                    self.sprite_buffer_write_gen = self.sprite_buffer_write_gen.wrapping_add(1);
                    #[cfg(test)]
                    {
                        self.sprite_buffer_uploads += 1;
                    }
                }
            }
        }
    }

    /// Precompute world matrices, packed GPU instances, and primitive world AABBs across
    /// `entities`. Reused across all views of a multi-view frame sharing `&[RenderEntity]`,
    /// and parallelized via `engine_parallel` on large scenes (`>= 4096` entities).
    pub(super) fn prepare_entity_transforms(
        &mut self,
        entities: &[RenderEntity],
        multi_view: bool,
    ) {
        const MULTI_VIEW_PREP_THRESHOLD: usize = 256;
        const PARALLEL_PREP_THRESHOLD: usize = 4_096;
        if entities.len() < MULTI_VIEW_PREP_THRESHOLD
            || (!multi_view && entities.len() < PARALLEL_PREP_THRESHOLD)
        {
            self.prepared_transforms_key = None;
            return;
        }
        let key = (entities.as_ptr() as usize, entities.len());
        if self.prepared_transforms_key == Some(key) {
            return;
        }
        self.prepared_transforms.resize(
            entities.len(),
            PreparedTransform {
                world: Mat4::IDENTITY,
                instance: Instance::zeroed(),
                world_bounds: None,
            },
        );
        let cube_bounds = self.cube.local_bounds;
        let sphere_bounds = self.sphere.local_bounds;
        let curved_bounds = [
            self.curved[0].local_bounds,
            self.curved[1].local_bounds,
            self.curved[2].local_bounds,
        ];
        let fill_one = |e: &RenderEntity| -> PreparedTransform {
            if !e.active {
                return PreparedTransform {
                    world: Mat4::IDENTITY,
                    instance: Instance::zeroed(),
                    world_bounds: None,
                };
            }
            if e.mesh_id.is_some() {
                return PreparedTransform {
                    world: entity_matrix(e),
                    instance: Instance::zeroed(),
                    world_bounds: None,
                };
            }
            let local_bounds = if e.procedural_mesh.is_some() || e.terrain.is_some() {
                None
            } else {
                match e.kind.as_str() {
                    "box" => Some(cube_bounds),
                    "sphere" => Some(sphere_bounds),
                    _ => CurvedKind::parse(&e.kind).map(|k| curved_bounds[k as usize]),
                }
            };
            if local_bounds.is_some() || e.procedural_mesh.is_some() || e.terrain.is_some() {
                let world = entity_matrix(e);
                let world_bounds =
                    local_bounds.map(|(lmin, lmax)| gpu_bounds::transform_aabb(lmin, lmax, world));
                return PreparedTransform {
                    world,
                    instance: Instance::with_model(world, e.color, e.roughness, e.metallic),
                    world_bounds,
                };
            }
            PreparedTransform {
                world: Mat4::IDENTITY,
                instance: Instance::zeroed(),
                world_bounds: None,
            }
        };
        let dst = &mut self.prepared_transforms[..entities.len()];
        if entities.len() >= PARALLEL_PREP_THRESHOLD && crate::parallel::worker_count() > 1 {
            crate::parallel::for_each_chunk_mut(dst, 1_024, |offset, chunk| {
                for (i, out) in chunk.iter_mut().enumerate() {
                    *out = fill_one(&entities[offset + i]);
                }
            });
        } else {
            for (out, e) in dst.iter_mut().zip(entities.iter()) {
                *out = fill_one(e);
            }
        }
        self.prepared_transforms_key = Some(key);
    }

    pub(super) fn collect_mesh_draws<'b>(
        &mut self,
        selected_meshes: &'b selection::Selection<'_, RenderEntity>,
        prepared_transforms: Option<&[PreparedTransform]>,
        mesh_particles: &'b [RenderEntity],
        exclude_view_textures: bool,
        environment: &environment::Frame<'_>,
        buffers: &mut MeshCollectBuffers<'_, 'b>,
    ) -> Result<(), RenderError> {
        let mut last_group_slot: Option<usize> = None;
        let mut scratch_material = MaterialKey::DEFAULT;
        let mut scratch_material_dirty: u8 = 0;
        let mut next_material_id: u32 = 1;
        let mut admitted_instances = 0;
        let cam = self.effective_camera();
        let cam_eye = cam.eye();
        let view_direction = (cam.target - cam_eye).normalize();
        let mut skin_count = 0usize;
        let mut morph_uploads = 0usize;
        let mut mesh_lod_count = 0usize;
        let mut terrain_count = 0usize;
        for (entity_idx, (e, fade)) in selected_meshes
            .iter()
            .enumerate()
            .filter(|(_, (e, _))| e.active && !(exclude_view_textures && e.view_texture.is_some()))
            .chain(mesh_particles.iter().map(|e| (usize::MAX, (e, 0.))))
        {
            // engine.dither_fade@1 drives the same lane as mesh LOD (the two are
            // never combined on one entity).
            let fade = match stability::lane(e) {
                stability::Lane::Unset => fade,
                stability::Lane::Value(lane) => lane,
                stability::Lane::Skip => {
                    self.dither_skipped += 1;
                    continue;
                }
            };
            if e.instance_set.is_some() && e.mesh_lod.is_some() {
                continue;
            }
            if e.mesh_lod.is_some() {
                if let Some(slot) = self.mesh_lod_receipts.get_mut(mesh_lod_count) {
                    if slot.entity != e.id {
                        slot.entity.clear();
                        slot.entity.push_str(&e.id);
                    }
                    if slot.asset != e.mesh_id {
                        slot.asset = e.mesh_id.clone();
                    }
                    slot.fade = fade;
                } else {
                    self.mesh_lod_receipts.push(MeshLodReceipt {
                        entity: e.id.clone(),
                        asset: e.mesh_id.clone(),
                        fade,
                    });
                }
                mesh_lod_count += 1;
            }
            if !self.geometry_visible(e) {
                self.lod_culled += 1;
                continue;
            }
            let prepared = prepared_transforms.and_then(|slice| slice.get(entity_idx));
            let world = prepared.map_or_else(|| entity_matrix(e), |p| p.world);
            let world_origin = world.w_axis.truncate();
            let selected_environment = environment.select(world_origin);
            if e.mesh_id.is_some()
                || e.procedural_mesh.is_some()
                || e.terrain.is_some()
                || ["box", "sphere", "capsule", "cylinder", "ring"].contains(&e.kind.as_str())
            {
                #[cfg(feature = "allocation-tracing")]
                let _diagnostics = crate::allocation_probe::EnvironmentScope::new();
                self.environment_receipts.push(
                    &e.id,
                    selected_environment.map(|v| v.entity),
                    e.lightmap.as_ref().map(|v| v.texture.as_str()),
                );
            }
            if let Some(id) = &e.mesh_id {
                let (mesh_id, part_count, skin_meta) = {
                    let (mesh_id, asset) = self.assets.get_with_id(id).ok_or_else(|| {
                        missing_asset_error(
                            "Mesh asset",
                            id,
                            "is not loaded. Import its GLB bytes before drawing.",
                        )
                    })?;
                    let skin_meta = if let Some((asset_skin, render_skin)) =
                        skin::validate_binding(e, &asset.nodes, &asset.skins).map_err(error)?
                    {
                        let mut local_min = Vec3::splat(f32::INFINITY);
                        let mut local_max = Vec3::splat(f32::NEG_INFINITY);
                        let mut has_morph = false;
                        let mut has_blended = false;
                        let mut has_opaque = false;
                        let override_blended = e.material_override.then(|| {
                            e.material_features
                                .as_deref()
                                .map(material::Values::authored)
                                .unwrap_or_default()
                                .blended()
                        });
                        for part in asset.parts.iter().filter(|p| {
                            e.mesh_node.is_none_or(|node| p.node == Some(node as usize))
                        }) {
                            local_min = local_min.min(part.local_bounds.0);
                            local_max = local_max.max(part.local_bounds.1);
                            if !part.morph_targets.is_empty() {
                                has_morph = true;
                            }
                            let blended =
                                override_blended.unwrap_or_else(|| part.features.blended());
                            if blended {
                                has_blended = true;
                            } else {
                                has_opaque = true;
                            }
                        }
                        Some((
                            render_skin.skin_index,
                            asset_skin.joints.len(),
                            local_min,
                            local_max,
                            has_morph,
                            has_blended,
                            has_opaque,
                        ))
                    } else {
                        None
                    };
                    (mesh_id, asset.parts.len(), skin_meta)
                };
                let mut skin_world_bounds: Option<(Vec3, Vec3)> = None;
                let mut pose_unchanged = false;
                let mut computed_palette_in_collect = false;
                let palette_index = if let Some((
                    skin_index,
                    joint_count,
                    local_min,
                    local_max,
                    has_morph,
                    has_blended,
                    _has_opaque,
                )) = skin_meta
                {
                    if skin_count >= skin::MAX_SKIN_BINDINGS {
                        return Err(error("Skinned draw budget exceeds 512 mesh entities"));
                    }
                    skin_count += 1;
                    let slot_id = self.skin_pool.acquire_slot(&e.id, joint_count);
                    let render_skin = e.skin.as_deref().unwrap();
                    pose_unchanged = !has_morph
                        && self.skin_pool.matches_pose(
                            slot_id,
                            skin_pool::SkinPoseKey {
                                mesh_id,
                                mesh_node: e.mesh_node,
                                skin_index,
                                geometry_generation: self.geometry_generation,
                                world,
                                joint_worlds: &render_skin.joint_world_matrices,
                            },
                        );
                    if pose_unchanged {
                        skin_world_bounds = self.skin_pool.slot_world_bounds(slot_id);
                    } else {
                        if !world.inverse().is_finite() {
                            return Err(error("Skinned mesh world matrix must be invertible"));
                        }
                        skin_world_bounds = if has_morph || !local_min.is_finite() {
                            None
                        } else {
                            let inv_binds = &self.assets.by_id(mesh_id).skins[skin_index as usize]
                                .inverse_bind_matrices;
                            skin::conservative_world_bounds(
                                local_min,
                                local_max,
                                &render_skin.joint_world_matrices,
                                inv_binds,
                            )
                        };
                        self.skin_pool.invalidate_pose(slot_id, skin_world_bounds);
                    }
                    // Visible blended skinned meshes need exact deformed center for depth sorting;
                    // compute their compact palette now and reuse it when flushing uploads.
                    if has_blended
                        && !pose_unchanged
                        && buffers.camera_frustum.is_none_or(|f| {
                            skin_world_bounds.is_none_or(|(lo, hi)| f.intersects_aabb(lo, hi))
                        })
                    {
                        let inv_binds = &self.assets.by_id(mesh_id).skins[skin_index as usize]
                            .inverse_bind_matrices;
                        let raw_dst = self.skin_pool.slot_matrices_mut(slot_id);
                        skin::write_palette_matrices(
                            world,
                            &render_skin.joint_world_matrices,
                            inv_binds,
                            buffers.skin_scratch,
                            Some(raw_dst),
                        )
                        .map_err(error)?;
                        self.skin_pool.clear_blended_centers(slot_id);
                        computed_palette_in_collect = true;
                    }
                    Some(slot_id)
                } else {
                    None
                };
                for index in 0..part_count {
                    let node_matches = {
                        let part = &self.assets.by_id(mesh_id).parts[index];
                        e.mesh_node
                            .is_none_or(|node| part.node == Some(node as usize))
                    };
                    if !node_matches {
                        continue;
                    }
                    admitted_instances =
                        material::admit_instances(admitted_instances, 1).map_err(error)?;
                    let (
                        morphed_verts,
                        gpu_morph_binding,
                        draw_center,
                        features,
                        material,
                        instance,
                    ) = {
                        let part = &self.assets.by_id(mesh_id).parts[index];
                        let active_weights = morph::resolve_weights(
                            &part.morph_targets,
                            &part.morph_weights,
                            e.morph_weights.as_deref(),
                        )
                        .map_err(error)?;
                        let mut gpu_morph_binding = None;
                        let sampled_vertices = if let Some(weights) = active_weights {
                            if let Some(table) = &part.gpu_morph {
                                gpu_morph_binding = Some(
                                    self.morph_gpu.acquire_slot(table, weights).map_err(error)?,
                                );
                                self.morph_vertices += part.vertex_count();
                                if self.morph_vertices > skin::MAX_DEFORMED_VERTICES {
                                    return Err(error(
                                        "Morphed vertex budget exceeds 2,000,000 per frame",
                                    ));
                                }
                                std::borrow::Cow::Borrowed(part.cpu_vertices.as_slice())
                            } else {
                                let sampled = morph::vertices(
                                    &part.cpu_vertices,
                                    &part.morph_targets,
                                    &part.morph_weights,
                                    e.morph_weights.as_deref(),
                                )
                                .map_err(error)?;
                                if matches!(sampled, std::borrow::Cow::Owned(_)) {
                                    self.morph_vertices += sampled.len();
                                    self.cpu_morph_vertices += sampled.len();
                                    if self.morph_vertices > skin::MAX_DEFORMED_VERTICES {
                                        return Err(error(
                                            "Morphed vertex budget exceeds 2,000,000 per frame",
                                        ));
                                    }
                                }
                                sampled
                            }
                        } else {
                            std::borrow::Cow::Borrowed(part.cpu_vertices.as_slice())
                        };
                        let morphed = gpu_morph_binding.is_some()
                            || matches!(sampled_vertices, std::borrow::Cow::Owned(_));
                        let model = self.part_model(e, part);
                        let blended = if e.material_override {
                            e.material_features
                                .as_deref()
                                .map(material::Values::authored)
                                .unwrap_or_default()
                                .blended()
                        } else {
                            part.features.blended()
                        };
                        let mut draw_center = Vec3::ZERO;
                        if palette_index.is_some() || morphed {
                            self.skin_vertices += part.vertex_count();
                            if self.skin_vertices > skin::MAX_DEFORMED_VERTICES {
                                return Err(error(
                                    "Skinned CPU bounds/picking exceeds 2,000,000 vertices per frame",
                                ));
                            }
                            if blended {
                                if let Some(slot_id) = palette_index {
                                    if pose_unchanged {
                                        draw_center = self
                                            .skin_pool
                                            .blended_center(slot_id, index)
                                            .unwrap_or_else(|| {
                                                skin_world_bounds.map_or_else(
                                                    || {
                                                        model.transform_point3(
                                                            (part.local_bounds.0
                                                                + part.local_bounds.1)
                                                                * 0.5,
                                                        )
                                                    },
                                                    |(lo, hi)| (lo + hi) * 0.5,
                                                )
                                            });
                                    } else if computed_palette_in_collect {
                                        draw_center = skin::positions_bounds(
                                            &sampled_vertices,
                                            Some(buffers.skin_scratch.as_slice()),
                                            model,
                                        )
                                        .map_err(error)?
                                        .map_or_else(
                                            || {
                                                model.transform_point3(
                                                    (part.local_bounds.0 + part.local_bounds.1)
                                                        * 0.5,
                                                )
                                            },
                                            |(min, max)| (min + max) * 0.5,
                                        );
                                        self.skin_pool.set_blended_center(
                                            slot_id,
                                            index,
                                            draw_center,
                                        );
                                    } else {
                                        draw_center = skin_world_bounds.map_or_else(
                                            || {
                                                model.transform_point3(
                                                    (part.local_bounds.0 + part.local_bounds.1)
                                                        * 0.5,
                                                )
                                            },
                                            |(lo, hi)| (lo + hi) * 0.5,
                                        );
                                    }
                                } else if gpu_morph_binding.is_some() {
                                    if !model.is_finite() {
                                        return Err(error("Deformed mesh position is nonfinite"));
                                    }
                                    draw_center = model.transform_point3(
                                        (part.local_bounds.0 + part.local_bounds.1) * 0.5,
                                    );
                                } else {
                                    draw_center =
                                        skin::positions_bounds(&sampled_vertices, None, model)
                                            .map_err(error)?
                                            .map_or_else(
                                                || {
                                                    model.transform_point3(
                                                        (part.local_bounds.0 + part.local_bounds.1)
                                                            * 0.5,
                                                    )
                                                },
                                                |(min, max)| (min + max) * 0.5,
                                            );
                                }
                            } else if palette_index.is_some() {
                                if computed_palette_in_collect {
                                    skin::validate_skin(
                                        &sampled_vertices,
                                        buffers.skin_scratch.as_slice(),
                                        model,
                                    )
                                    .map_err(error)?;
                                }
                            } else if gpu_morph_binding.is_some() {
                                if !model.is_finite() {
                                    return Err(error("Deformed mesh position is nonfinite"));
                                }
                            } else if !model.is_finite()
                                || sampled_vertices
                                    .iter()
                                    .any(|v| !model.transform_point3(v.position.into()).is_finite())
                            {
                                return Err(error("Deformed mesh position is nonfinite"));
                            }
                            self.skin_draws += 1;
                        } else if blended {
                            draw_center = model.transform_point3(
                                (part.local_bounds.0 + part.local_bounds.1) * 0.5,
                            );
                        }
                        let (color, roughness, metallic) = if e.material_override {
                            (e.color, e.roughness, e.metallic)
                        } else {
                            (part.color, part.roughness, part.metallic)
                        };
                        let (features, material) = if e.material_override {
                            self.count_toon_row_clamp(e, part.material_name.as_deref());
                            let features = self.authored_part_material_into(
                                e,
                                part.material_name.as_deref(),
                                &mut scratch_material,
                                &mut scratch_material_dirty,
                            )?;
                            if e.view_texture.is_some()
                                || selected_environment.is_some()
                                || e.lightmap.is_some()
                            {
                                self.attach_environment_in_place(
                                    &mut scratch_material,
                                    e,
                                    selected_environment,
                                )?;
                                scratch_material_dirty |= 2;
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
                            if (scratch_material_dirty & 1) != 0 {
                                scratch_material.program = None;
                                scratch_material.program_parameters = [0; 64];
                                scratch_material.program_textures = [TextureKey::White; 4];
                                scratch_material.program_data = [false; 4];
                            }
                            if (scratch_material_dirty & 2) != 0 {
                                scratch_material.environment_texture = TextureKey::White;
                                scratch_material.lightmap_texture = TextureKey::White;
                                scratch_material.environment_parameters = [0; 52];
                            }
                            if (scratch_material_dirty & 4) != 0 {
                                scratch_material.toon_parameters = [0; toon::PARAMETER_COUNT];
                                scratch_material.toon_palette = TextureKey::White;
                            }
                            scratch_material_dirty = 0;
                            scratch_material.textures = textures;
                            scratch_material.parameters =
                                part.features.parameters(textures[1] != TextureKey::White);
                            if e.surface.is_some() {
                                self.attach_program_in_place(
                                    &mut scratch_material,
                                    e.surface.as_deref(),
                                    engine_assets::ProgramDomain::Surface,
                                )?;
                                scratch_material_dirty |= 1;
                            }
                            if e.view_texture.is_some()
                                || selected_environment.is_some()
                                || e.lightmap.is_some()
                            {
                                self.attach_environment_in_place(
                                    &mut scratch_material,
                                    e,
                                    selected_environment,
                                )?;
                                scratch_material_dirty |= 2;
                            }
                            (part.features, scratch_material)
                        };
                        if let Some(map) = &e.lightmap
                            && !(if map.transform.tex_coord == 0 {
                                part.has_uv
                            } else {
                                part.has_uv1
                            })
                        {
                            return Err(error(
                                "Mesh primitive is missing selected lightmap UV set",
                            ));
                        }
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
                        let mut instance = Instance::with_model(model, color, roughness, metallic);
                        instance.meta[0] = fade;
                        instance.color[3] = features.opacity;
                        instance.material[2] = if palette_index.is_some() { 1. } else { 0. };
                        instance.material[3] += features.instance_flags();
                        let morphed_verts = match sampled_vertices {
                            std::borrow::Cow::Owned(verts) => Some(verts),
                            std::borrow::Cow::Borrowed(_) => None,
                        };
                        (
                            morphed_verts,
                            gpu_morph_binding,
                            draw_center,
                            features,
                            material,
                            instance,
                        )
                    };
                    let geometry = if let Some(verts) = morphed_verts {
                        let slot = self.upload_morph(morph_uploads, &verts);
                        morph_uploads += 1;
                        Geometry::Morphed(mesh_id, index, slot)
                    } else {
                        Geometry::Asset(mesh_id, index)
                    };
                    if features.blended() {
                        buffers.transparent.push((
                            (draw_center - cam_eye).dot(view_direction),
                            (
                                geometry,
                                material,
                                palette_index,
                                gpu_morph_binding,
                                instance,
                                e.id.as_str(),
                                index,
                            ),
                        ));
                        if let Some(shared) = buffers.shared_transparent.as_deref_mut()
                            && entity_idx != usize::MAX
                        {
                            shared.push(SharedTransparentMesh {
                                draw_center,
                                geometry,
                                material,
                                skin: palette_index,
                                morph: gpu_morph_binding,
                                instance,
                                entity_index: entity_idx,
                                part_index: index,
                            });
                        }
                    } else {
                        let group_key = (geometry, material, palette_index, gpu_morph_binding);
                        let slot = if let Some(prev_slot) = last_group_slot
                            && buffers.group_keys[prev_slot] == group_key
                        {
                            prev_slot
                        } else {
                            let slot = if let Some(&slot) = buffers.group_map.get(&group_key) {
                                slot
                            } else {
                                let mat_id = if let Some(prev_slot) = last_group_slot
                                    && buffers.group_keys[prev_slot].1 == group_key.1
                                {
                                    buffers.group_material_ids[prev_slot]
                                } else {
                                    let id = next_material_id;
                                    next_material_id = next_material_id.wrapping_add(1);
                                    id
                                };
                                let slot = buffers.group_keys.len();
                                buffers.group_keys.push(group_key);
                                buffers.group_material_ids.push(mat_id);
                                buffers.group_map.insert(group_key, slot);
                                slot
                            };
                            last_group_slot = Some(slot);
                            slot
                        };
                        let inst_bounds = if palette_index.is_some() {
                            skin_world_bounds
                        } else {
                            None
                        };
                        buffers.group_lists.push(slot, instance, inst_bounds);
                    }
                }
                if let (Some(slot_id), Some((skin_index, _, _, _, has_morph, _, has_opaque))) =
                    (palette_index, skin_meta)
                {
                    if computed_palette_in_collect {
                        let render_skin = e.skin.as_deref().unwrap();
                        self.skin_pool.commit_pose(
                            slot_id,
                            skin_pool::SkinPoseKey {
                                mesh_id,
                                mesh_node: e.mesh_node,
                                skin_index,
                                geometry_generation: self.geometry_generation,
                                world,
                                joint_worlds: &render_skin.joint_world_matrices,
                            },
                            skin_world_bounds,
                            !has_morph,
                        );
                    }
                    buffers.pending_skins.push(PendingSkinWork {
                        slot_id,
                        entity: e,
                        mesh_id,
                        skin_index,
                        world,
                        world_bounds: skin_world_bounds,
                        casts_shadow: has_opaque,
                        pose_unchanged,
                        morphed: has_morph,
                        already_computed_in_collect: computed_palette_in_collect,
                    });
                }
            } else {
                let mut terrain_blend = None;
                let key = if let Some(source) = &e.procedural_mesh {
                    let hash = source.content_hash().map_err(error)?;
                    let id = self
                        .procedural_meshes
                        .get_id(&hash)
                        .ok_or_else(|| error("Procedural mesh is not prepared"))?;
                    Geometry::Procedural(id)
                } else if let Some(terrain) = &e.terrain {
                    let key = self.terrain_geometry(e).map_err(error)?;
                    let Geometry::Terrain(source, tier) = key else {
                        unreachable!()
                    };
                    let blend = terrain.lod_sample(cam_eye.distance(world_origin)).1;
                    terrain_blend = Some(blend);
                    let source_key = self.terrain_meshes.key_of(source);
                    let triangles = self.geometry(&key).count / 3;
                    if let Some(slot) = self.terrain_receipts.get_mut(terrain_count) {
                        if slot.entity != e.id {
                            slot.entity.clear();
                            slot.entity.push_str(&e.id);
                        }
                        if slot.source != source_key {
                            slot.source.clear();
                            slot.source.push_str(source_key);
                        }
                        slot.tier = tier;
                        slot.blend = blend;
                        slot.triangles = triangles;
                    } else {
                        self.terrain_receipts.push(TerrainReceipt {
                            entity: e.id.clone(),
                            source: source_key.to_owned(),
                            tier,
                            blend,
                            triangles,
                        });
                    }
                    terrain_count += 1;
                    key
                } else {
                    match e.kind.as_str() {
                        "box" => Geometry::Cube,
                        "sphere" => Geometry::Sphere,
                        _ => match CurvedKind::parse(&e.kind) {
                            Some(kind) => Geometry::Curved(kind),
                            None => continue,
                        },
                    }
                };
                admitted_instances =
                    material::admit_instances(admitted_instances, 1).map_err(error)?;
                let features = self.authored_part_material_into(
                    e,
                    None,
                    &mut scratch_material,
                    &mut scratch_material_dirty,
                )?;
                self.count_toon_row_clamp(e, None);
                if e.view_texture.is_some()
                    || selected_environment.is_some()
                    || e.lightmap.is_some()
                {
                    self.attach_environment_in_place(
                        &mut scratch_material,
                        e,
                        selected_environment,
                    )?;
                    scratch_material_dirty |= 2;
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
                let mut instance = prepared.map_or_else(
                    || Instance::with_model(world, e.color, e.roughness, e.metallic),
                    |p| p.instance,
                );
                instance.meta[0] = fade;
                if let Some(blend) = terrain_blend {
                    instance.material[2] = -1. - blend;
                }
                instance.color[3] = features.opacity;
                instance.material[3] += features.instance_flags();
                if features.blended() {
                    let material = scratch_material;
                    buffers.transparent.push((
                        (world_origin - cam_eye).dot(view_direction),
                        (key, material, None, None, instance, e.id.as_str(), 0),
                    ));
                    if let Some(shared) = buffers.shared_transparent.as_deref_mut()
                        && entity_idx != usize::MAX
                    {
                        shared.push(SharedTransparentMesh {
                            draw_center: world_origin,
                            geometry: key,
                            material,
                            skin: None,
                            morph: None,
                            instance,
                            entity_index: entity_idx,
                            part_index: 0,
                        });
                    }
                } else {
                    let slot = if let Some(prev_slot) = last_group_slot
                        && buffers.group_keys[prev_slot].0 == key
                        && buffers.group_keys[prev_slot].2.is_none()
                        && buffers.group_keys[prev_slot].3.is_none()
                        && buffers.group_keys[prev_slot].1 == scratch_material
                    {
                        prev_slot
                    } else {
                        let group_key = (key, scratch_material, None, None);
                        let slot = if let Some(&slot) = buffers.group_map.get(&group_key) {
                            slot
                        } else {
                            let mat_id = if let Some(prev_slot) = last_group_slot
                                && buffers.group_keys[prev_slot].1 == scratch_material
                            {
                                buffers.group_material_ids[prev_slot]
                            } else {
                                let id = next_material_id;
                                next_material_id = next_material_id.wrapping_add(1);
                                id
                            };
                            let slot = buffers.group_keys.len();
                            buffers.group_keys.push(group_key);
                            buffers.group_material_ids.push(mat_id);
                            buffers.group_map.insert(group_key, slot);
                            slot
                        };
                        last_group_slot = Some(slot);
                        slot
                    };
                    buffers
                        .group_lists
                        .push(slot, instance, prepared.and_then(|p| p.world_bounds));
                }
            }
        }
        self.mesh_lod_receipts.truncate(mesh_lod_count);
        self.terrain_receipts.truncate(terrain_count);
        self.morph_uploads = morph_uploads;
        if self.morph_pool.len() > morph_uploads {
            let excess_bytes: usize = self.morph_pool[morph_uploads..]
                .iter()
                .map(|(capacity, _, _)| *capacity)
                .sum();
            if excess_bytes > 4 * 1024 * 1024 || self.morph_pool.len() > morph_uploads.max(16) {
                self.morph_pool.truncate(morph_uploads);
                self.morph_pool_generation = self.morph_pool_generation.wrapping_add(1);
                self.morph_data_revision = self.morph_data_revision.wrapping_add(1);
            }
        }
        Ok(())
    }

    pub(super) fn build_opaque_batches(
        &mut self,
        entities: &[RenderEntity],
        presence: EntityPresence,
        environment: &environment::Frame<'_>,
        buffers: &mut OpaqueBatchBuffers<'_>,
    ) -> Result<usize, RenderError> {
        staging::reserve_bounded(buffers.instances, buffers.group_lists.total_len());
        buffers.group_order.extend(0..buffers.group_keys.len());
        let programs = self.programs.borrow();
        if buffers.group_order.len() > 1 {
            let material_ids = buffers.group_material_ids;
            buffers.group_order.sort_unstable_by(|&a, &b| {
                let (ga, ma, sa, mpa) = &buffers.group_keys[a];
                let (gb, mb, sb, mpb) = &buffers.group_keys[b];
                let prog_ord = match (ma.program, mb.program) {
                    (Some(pa), Some(pb)) => programs
                        .programs
                        .key_of(pa)
                        .cmp(programs.programs.key_of(pb)),
                    _ => ma.program.cmp(&mb.program),
                };
                prog_ord
                    .then_with(|| self.cmp_geometry(*ga, *gb))
                    .then_with(|| {
                        if material_ids[a] == material_ids[b] {
                            std::cmp::Ordering::Equal
                        } else {
                            self.cmp_material_key_after_program(ma, mb)
                        }
                    })
                    .then_with(|| sa.cmp(sb))
                    .then_with(|| {
                        mpa.map(|m| (m.table_id, m.slot))
                            .cmp(&mpb.map(|m| (m.table_id, m.slot)))
                    })
            });
        }
        buffers.batches.reserve(buffers.group_order.len());
        buffers.bounds_spans.clear();
        let mut total_bounded_instances = 0usize;
        let mut max_bounded_end = 0usize;
        for &slot in buffers.group_order.iter() {
            let (geometry, material, skin, morph) = buffers.group_keys[slot];
            let start = buffers.instances.len() as u32;
            let has_vertex_program = material
                .program
                .is_some_and(|id| programs.programs.by_id(id).source.vertex.is_some());
            let batch_idx = buffers.batches.len();
            let unbounded =
                matches!(geometry, Geometry::Morphed(..)) || morph.is_some() || has_vertex_program;
            let bounds_len_before = buffers.instance_world_bounds.len();
            if !unbounded && bounds_len_before < start as usize {
                buffers
                    .instance_world_bounds
                    .resize(start as usize, (Vec3::ZERO, Vec3::ZERO));
            }
            let precomputed_bounds = buffers.group_lists.extend_into(
                slot,
                buffers.instances,
                buffers.instance_world_bounds,
                !unbounded,
            );
            let end = buffers.instances.len() as u32;
            let world_bounds = if unbounded || start == end {
                buffers.instance_world_bounds.truncate(bounds_len_before);
                None
            } else if let Some(wb) = precomputed_bounds {
                Some(wb)
            } else if skin.is_some() {
                buffers.instance_world_bounds.truncate(bounds_len_before);
                None
            } else {
                buffers.instance_world_bounds.truncate(bounds_len_before);
                let (local_min, local_max) = self.geometry(&geometry).local_bounds;
                buffers.bounds_spans.push(BoundsSpan {
                    batch_idx,
                    start,
                    end,
                    local_min,
                    local_max,
                });
                total_bounded_instances += (end - start) as usize;
                max_bounded_end = max_bounded_end.max(end as usize);
                None
            };
            let cull_back =
                batch_cull_back(&material, &buffers.instances[start as usize..end as usize]);
            let has_splatmap = buffers.instances[start as usize..end as usize]
                .iter()
                .any(|inst| (inst.material[3].round() as u32 & 16) != 0);
            buffers.batches.push(Batch {
                static_instances: None,
                static_buffer_id: 0,
                static_bounds: None,
                lod_chain: None,
                casts_shadow: true,
                is_dynamic: true,
                world_bounds,
                skin,
                morph,
                material,
                material_slot: 0,
                bindless_material_slot: None,
                baked_bindless_slot: None,
                has_splatmap,
                blended: false,
                cull_back,
                geometry,
                start,
                end,
            });
        }
        drop(programs);
        if total_bounded_instances >= 4_096 && crate::parallel::worker_count() > 1 {
            if buffers.instance_world_bounds.len() < max_bounded_end {
                buffers
                    .instance_world_bounds
                    .resize(max_bounded_end, (Vec3::ZERO, Vec3::ZERO));
            }
            let spans = buffers.bounds_spans.as_slice();
            let instances = buffers.instances.as_slice();
            crate::parallel::for_each_chunk_mut(
                &mut buffers.instance_world_bounds[..max_bounded_end],
                1_024,
                |offset, chunk| {
                    let mut span_idx = spans.partition_point(|s| (s.end as usize) <= offset);
                    for (i, dst) in chunk.iter_mut().enumerate() {
                        let inst_idx = offset + i;
                        while span_idx < spans.len() && (spans[span_idx].end as usize) <= inst_idx {
                            span_idx += 1;
                        }
                        if let Some(span) = spans.get(span_idx)
                            && inst_idx >= span.start as usize
                        {
                            *dst = gpu_bounds::transform_aabb(
                                span.local_min,
                                span.local_max,
                                instances[inst_idx].model_mat4(),
                            );
                        }
                    }
                },
            );
            for span in spans {
                let mut bmin = Vec3::splat(f32::INFINITY);
                let mut bmax = Vec3::splat(f32::NEG_INFINITY);
                for &(imin, imax) in
                    &buffers.instance_world_bounds[span.start as usize..span.end as usize]
                {
                    bmin = bmin.min(imin);
                    bmax = bmax.max(imax);
                }
                buffers.batches[span.batch_idx].world_bounds = Some((bmin, bmax));
            }
        } else {
            for span in buffers.bounds_spans.iter() {
                buffers.batches[span.batch_idx].world_bounds = Some(compute_batch_world_bounds(
                    (span.local_min, span.local_max),
                    buffers.instances,
                    span.start as usize,
                    span.end as usize,
                    buffers.instance_world_bounds,
                ));
            }
        }
        let static_count = if presence.instance_set {
            self.append_instance_sets(
                entities,
                environment,
                buffers.instances,
                buffers.instance_world_bounds,
                buffers.batches,
                buffers.lod_bucket_indices,
            )?
        } else {
            if !self.instance_sets.is_empty() {
                self.instance_sets.clear();
                self.instance_set_generation = self.instance_set_generation.wrapping_add(1);
            }
            self.instance_set_receipts.clear();
            0
        };
        if presence.instance_burst {
            self.append_bursts(
                entities,
                environment,
                buffers.instances,
                buffers.instance_world_bounds,
                buffers.batches,
            )?;
        } else {
            self.burst_receipts.clear();
        }
        Ok(static_count)
    }

    pub(super) fn build_transparent_draws<'b>(
        &mut self,
        buffers: &mut TransparentBuildBuffers<'_, 'b>,
        open_encoder: &mut Option<wgpu::CommandEncoder>,
        prior_view_in_encoder: &mut bool,
    ) -> Result<(), RenderError> {
        for (pending_idx, &(depth, (_, _, _, _, _, entity, index))) in
            buffers.transparent.iter().enumerate()
        {
            buffers.transparent_order.push(particles::TransparentEntry {
                depth,
                entity,
                index,
                item: particles::TransparentItem::Mesh(pending_idx),
            });
        }
        for (index, particle) in buffers.billboards.iter().enumerate() {
            buffers.transparent_order.push(particles::TransparentEntry {
                depth: particle.depth,
                entity: particle.quad.entity,
                index: particle.quad.index,
                item: particles::TransparentItem::Particle(index),
            });
        }
        for (index, chunk) in buffers
            .trail_chunks
            .iter()
            .enumerate()
            .filter(|(_, chunk)| chunk.dimension == engine_features::TrailDimension::Billboard)
        {
            buffers.transparent_order.push(particles::TransparentEntry {
                depth: chunk.depth,
                entity: chunk.entity,
                index: chunk.serial,
                item: particles::TransparentItem::Trail(index),
            });
        }
        particles::sort_transparent_with_scratch(
            buffers.transparent_order,
            buffers.transparent_sort_order,
        );
        staging::reserve_bounded(buffers.billboard_instances, buffers.billboards.len());
        let programs = self.programs.borrow();
        for entry in buffers.transparent_order.drain(..) {
            match entry.item {
                particles::TransparentItem::Trail(index) => {
                    let chunk = &buffers.trail_chunks[index];
                    if let Some(TransparentDraw::Trail(last)) = buffers.transparent_draws.last_mut()
                        && last.append(chunk)
                    {
                        continue;
                    }
                    buffers
                        .transparent_draws
                        .push(TransparentDraw::Trail(trails::Batch::new(chunk)));
                }
                particles::TransparentItem::Mesh(pending_idx) => {
                    let (_, (geometry, material, skin, morph, instance, _, _)) =
                        buffers.transparent[pending_idx];
                    let has_vertex_program = material
                        .program
                        .is_some_and(|id| programs.programs.by_id(id).source.vertex.is_some());
                    let inst_bounds = if matches!(geometry, Geometry::Morphed(..))
                        || morph.is_some()
                        || has_vertex_program
                    {
                        None
                    } else if let Some(slot_id) = skin {
                        self.skin_pool.slot_world_bounds(slot_id)
                    } else {
                        let (lmin, lmax) = self.geometry(&geometry).local_bounds;
                        Some(gpu_bounds::transform_aabb(
                            lmin,
                            lmax,
                            instance.model_mat4(),
                        ))
                    };
                    let pos = buffers.instance_index_offset + buffers.instances.len() as u32;
                    buffers.instances.push(instance);
                    if let Some(&TransparentDraw::Mesh(prev_idx)) = buffers.transparent_draws.last()
                    {
                        let prev = &mut buffers.batches[prev_idx];
                        if prev.static_instances.is_none()
                            && prev.geometry == geometry
                            && prev.material == material
                            && prev.skin == skin
                            && prev.morph == morph
                            && prev.end == pos
                            && prev.world_bounds.is_some() == inst_bounds.is_some()
                        {
                            if let (Some((pmin, pmax)), Some((imin, imax))) =
                                (prev.world_bounds, inst_bounds)
                            {
                                let needed = pos as usize + 1;
                                if buffers.instance_world_bounds.len() < needed {
                                    buffers
                                        .instance_world_bounds
                                        .resize(needed, (Vec3::ZERO, Vec3::ZERO));
                                }
                                if prev.end == prev.start + 1 {
                                    buffers.instance_world_bounds[prev.start as usize] =
                                        (pmin, pmax);
                                }
                                buffers.instance_world_bounds[pos as usize] = (imin, imax);
                                prev.world_bounds = Some((pmin.min(imin), pmax.max(imax)));
                            }
                            prev.end = pos + 1;
                            continue;
                        }
                    }
                    let batch_idx = buffers.batches.len();
                    buffers.batches.push(Batch {
                        static_instances: None,
                        static_buffer_id: 0,
                        static_bounds: None,
                        lod_chain: None,
                        casts_shadow: true,
                        is_dynamic: true,
                        world_bounds: inst_bounds,
                        geometry,
                        material,
                        material_slot: 0,
                        bindless_material_slot: None,
                        baked_bindless_slot: None,
                        has_splatmap: (instance.material[3].round() as u32 & 16) != 0,
                        skin,
                        morph,
                        blended: true,
                        cull_back: false,
                        start: pos,
                        end: pos + 1,
                    });
                    buffers
                        .transparent_draws
                        .push(TransparentDraw::Mesh(batch_idx));
                }
                particles::TransparentItem::Particle(index) => {
                    let quad = &buffers.billboards[index].quad;
                    let start = buffers.billboard_instances.len() as u32;
                    buffers.billboard_instances.push(quad.instance);
                    if let Some(TransparentDraw::Particles(last)) =
                        buffers.transparent_draws.last_mut()
                        && last.texture == quad.texture
                        && last.surface == quad.surface
                        && last.additive == quad.additive
                    {
                        last.end = start + 1;
                    } else {
                        buffers.transparent_draws.push(TransparentDraw::Particles(
                            sprites::QuadBatch {
                                surface: quad.surface,
                                normal_texture: None,
                                emissive_texture: None,
                                receiver_material: sprites::SpriteReceiverMaterial::default(),
                                texture: quad.texture,
                                linear: true,
                                additive: quad.additive,
                                start,
                                end: start + 1,
                            },
                        ));
                    }
                }
            }
        }
        drop(programs);
        buffers.transparent.clear();
        if buffers.weighted {
            let gpu_triangles: u64 = if buffers.gpu_visible.is_empty() {
                0
            } else {
                buffers
                    .entities
                    .iter()
                    .filter(|e| buffers.gpu_visible.binary_search(&e.id.as_str()).is_ok())
                    .filter_map(|e| {
                        e.gpu_particle_emitter.as_ref().map(|source| {
                            u64::from(
                                e.gpu_particle_state
                                    .as_ref()
                                    .and_then(|s| s.stream.as_ref())
                                    .map_or(source.count, |s| s.live_count()),
                            ) * 2
                        })
                    })
                    .sum()
            };
            let triangles: u64 = buffers
                .transparent_draws
                .iter()
                .map(|draw| match draw {
                    TransparentDraw::Mesh(index) => {
                        let batch = &buffers.batches[*index];
                        u64::from(self.geometry(&batch.geometry).count / 3)
                            * u64::from(batch.end - batch.start)
                    }
                    TransparentDraw::Particles(batch) => u64::from(batch.end - batch.start) * 2,
                    TransparentDraw::Trail(batch) => u64::from(batch.end - batch.start) / 3,
                })
                .sum::<u64>()
                + gpu_triangles;
            if triangles > 4096 {
                return Err(error(
                    "Weighted transparency exceeds 4096 transparent triangles per view",
                ));
            }
        }
        self.trail_batch_count = buffers
            .transparent_draws
            .iter()
            .filter(|draw| matches!(draw, TransparentDraw::Trail(_)))
            .count()
            + buffers
                .xy_draws
                .iter()
                .filter(|draw| matches!(draw, trails::XyDraw::Trail(_)))
                .count();
        self.particle_batch_count = buffers
            .transparent_draws
            .iter()
            .filter(|draw| matches!(draw, TransparentDraw::Particles(_)))
            .count();
        let mut resized = false;
        if buffers.billboard_instances.len() > self.particle_capacity {
            self.particle_capacity = buffers.billboard_instances.len().next_power_of_two();
            self.particle_buffer =
                sprites_gpu::instance_buffer(&self.device, self.particle_capacity);
            resized = true;
        }
        if self
            .particle_upload_cache
            .would_write(buffers.billboard_instances, resized)
        {
            if *prior_view_in_encoder {
                self.flush_open_encoder(open_encoder);
                *prior_view_in_encoder = false;
            }
            self.particle_upload_cache.write_if_changed(
                &self.queue,
                &self.particle_buffer,
                buffers.billboard_instances,
                resized,
            );
            self.particle_buffer_write_gen = self.particle_buffer_write_gen.wrapping_add(1);
            #[cfg(test)]
            {
                self.particle_buffer_uploads += 1;
            }
        }
        Ok(())
    }

    pub(super) fn resolve_view_materials(
        &mut self,
        settings: &engine_model::PostProcessSettings,
        buffers: &mut MaterialResolveBuffers<'_, '_>,
        open_encoder: &mut Option<wgpu::CommandEncoder>,
        prior_view_in_encoder: &mut bool,
    ) -> Result<(), RenderError> {
        let mut resolve_sprite_material = |surface: Option<&engine_model::SurfaceDefinition>,
                                           normal: Option<&str>,
                                           emissive_tex: Option<&str>,
                                           receiver_material: sprites::SpriteReceiverMaterial,
                                           allow_sprite_domain: bool|
         -> Result<usize, RenderError> {
            let normal_id = match normal {
                Some(id) => Some(
                    self.textures
                        .get_id(id)
                        .ok_or_else(|| texture_not_loaded_error(id))?,
                ),
                None => None,
            };
            let emissive_tex_id = match emissive_tex {
                Some(id) => Some(
                    self.textures
                        .get_id(id)
                        .ok_or_else(|| texture_not_loaded_error(id))?,
                ),
                None => None,
            };
            let cache_key = (
                surface.map(|s| s as *const engine_model::SurfaceDefinition as usize),
                normal_id,
                emissive_tex_id,
                receiver_material,
            );
            if let Some(&idx) = buffers.sprite_material_cache.get(&cache_key) {
                if !allow_sprite_domain
                    && let Some(program_id) = buffers.sprite_materials[idx].program
                    && self
                        .programs
                        .borrow()
                        .programs
                        .by_id(program_id)
                        .source
                        .domain
                        != engine_assets::ProgramDomain::Surface
                {
                    return Err(error("Shader program domain does not match its binding"));
                }
                buffers.sprite_material_used[idx] = true;
                return Ok(idx);
            }
            let key = self.sprite_material(
                surface,
                normal,
                emissive_tex,
                receiver_material,
                allow_sprite_domain,
            )?;
            let idx = buffers.sprite_materials.len();
            buffers.sprite_materials.push(key);
            buffers.sprite_material_used.push(true);
            buffers.sprite_material_cache.insert(cache_key, idx);
            Ok(idx)
        };
        for draw in buffers.xy_draws.iter() {
            let idx = match draw {
                trails::XyDraw::Quads(batch) => resolve_sprite_material(
                    batch.surface,
                    batch.normal_texture,
                    batch.emissive_texture,
                    batch.receiver_material,
                    true,
                )?,
                trails::XyDraw::Trail(batch) => resolve_sprite_material(
                    batch.surface,
                    None,
                    None,
                    sprites::SpriteReceiverMaterial::default(),
                    false,
                )?,
            };
            buffers.xy_materials.push(idx);
        }
        for batch in buffers.cutout_batches.iter() {
            buffers.cutout_materials.push(resolve_sprite_material(
                batch.surface,
                batch.normal_texture,
                batch.emissive_texture,
                batch.receiver_material,
                true,
            )?);
        }
        for draw in buffers.transparent_draws.iter() {
            let idx = match draw {
                TransparentDraw::Mesh(_) => None,
                TransparentDraw::Particles(batch) => Some(resolve_sprite_material(
                    batch.surface,
                    None,
                    None,
                    sprites::SpriteReceiverMaterial::default(),
                    false,
                )?),
                TransparentDraw::Trail(batch) => Some(resolve_sprite_material(
                    batch.surface,
                    None,
                    None,
                    sprites::SpriteReceiverMaterial::default(),
                    false,
                )?),
            };
            buffers.transparent_materials.push(idx);
        }
        for batch in buffers.preserved_batches {
            buffers.material_keys.insert(batch.material);
        }
        for idx in 0..buffers.batches.len() {
            if idx == 0 || buffers.batches[idx].material != buffers.batches[idx - 1].material {
                buffers.material_keys.insert(buffers.batches[idx].material);
            }
        }
        buffers.material_keys.extend(
            buffers
                .sprite_materials
                .iter()
                .zip(buffers.sprite_material_used.iter())
                .filter(|&(_, used)| *used)
                .map(|(&key, _)| key),
        );
        self.fill_post_materials(settings, buffers.post_materials)?;
        buffers
            .material_keys
            .extend(buffers.post_materials.iter().copied());
        if *prior_view_in_encoder && !self.materials_all_admitted(buffers.material_keys) {
            self.flush_open_encoder(open_encoder);
            *prior_view_in_encoder = false;
        }
        self.prepare_bindless_texture_slots(buffers.batches);
        self.admit_materials(buffers.material_keys)?;
        let mut last_batch_slot = 0usize;
        for idx in 0..buffers.batches.len() {
            let slot =
                if idx > 0 && buffers.batches[idx].material == buffers.batches[idx - 1].material {
                    last_batch_slot
                } else {
                    let s = self.materials.slot(&buffers.batches[idx].material);
                    last_batch_slot = s;
                    s
                };
            buffers.batches[idx].material_slot = slot;
            if self.is_batch_bindless_eligible(&buffers.batches[idx]) {
                let entry = self.build_gpu_material_entry(&buffers.batches[idx].material);
                let table_slot = self.material_table.lookup(&entry).or_else(|| {
                    self.intern_material_table_entry(
                        &buffers.batches[idx].material,
                        buffers.material_keys,
                    )
                });
                if buffers.batches[idx].static_instances.is_some() {
                    buffers.batches[idx].bindless_material_slot = if table_slot.is_some()
                        && table_slot == buffers.batches[idx].baked_bindless_slot
                    {
                        table_slot
                    } else {
                        None
                    };
                } else {
                    buffers.batches[idx].bindless_material_slot = table_slot;
                    if let Some(mat_idx) = table_slot {
                        let start = (buffers.batches[idx].start as usize)
                            .saturating_sub(buffers.instance_index_offset);
                        let end = (buffers.batches[idx].end as usize)
                            .saturating_sub(buffers.instance_index_offset);
                        let encoded = mat_idx as f32;
                        if end <= buffers.instances.len() && start <= end {
                            for inst in &mut buffers.instances[start..end] {
                                inst.meta[2] = encoded;
                            }
                        }
                    }
                }
            } else {
                buffers.batches[idx].bindless_material_slot = None;
            }
        }
        for (key, &used) in buffers
            .sprite_materials
            .iter()
            .zip(buffers.sprite_material_used.iter())
        {
            buffers
                .sprite_material_slots
                .push(if used { self.materials.slot(key) } else { 0 });
        }
        for key in buffers.post_materials.iter() {
            buffers.post_material_slots.push(self.materials.slot(key));
        }
        Ok(())
    }
}
