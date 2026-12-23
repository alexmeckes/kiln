//! Per-view batching, sorting, GPU staging uploads, and render-pass recording.
use super::*;

mod batches;
mod passes;
mod prep;
mod shadows;
#[cfg(test)]
mod tests;

#[cfg(test)]
pub(super) use batches::order_opaque_batches_front_to_back;
pub(super) use batches::{
    batch_cull_back, compute_batch_world_bounds, order_visible_opaque_batches_front_to_back,
};
use passes::{LitSceneContext, OverlayLineCounts, PrepassContext, TransparentPassContext};
use prep::{
    MaterialResolveBuffers, MeshCollectBuffers, OpaqueBatchBuffers, TransparentBuildBuffers,
};

pub(super) struct ViewDrawRequest<'a> {
    pub(super) entities: &'a [RenderEntity],
    pub(super) particle_instances: &'a [engine_features::ParticleRenderInstance],
    pub(super) trail_strips: &'a [engine_features::TrailRenderStrip],
    pub(super) target: &'a post::Target,
    pub(super) settings: &'a engine_model::PostProcessSettings,
    pub(super) exclude_view_textures: bool,
    pub(super) pre_debug: Option<&'a debug::Frame>,
    pub(super) presence: EntityPresence,
    pub(super) multi_view: bool,
    pub(super) submit_now: bool,
}

impl SceneRenderer {
    pub(super) fn draw_view(
        &mut self,
        request: ViewDrawRequest<'_>,
    ) -> Result<Option<wgpu::CommandEncoder>, RenderError> {
        // Every Result exit returns cleared, bounded storage to the renderer.
        // GPU writes copy these owned values; no borrowed scene data survives.
        let mut buffers = ViewScratch {
            uploads: self.cpu_staging.take(),
            particles: std::mem::take(&mut self.particle_scratch),
            containers: std::mem::take(&mut self.view_containers),
        };
        let result = self.draw_view_staged(request, &mut buffers);
        buffers.containers.recycle();
        self.cpu_staging.finish(buffers.uploads, result.is_ok());
        self.particle_scratch = buffers.particles;
        self.view_containers = buffers.containers;
        result
    }

    fn draw_view_staged<'a>(
        &mut self,
        request: ViewDrawRequest<'a>,
        staging: &mut ViewScratch,
    ) -> Result<Option<wgpu::CommandEncoder>, RenderError> {
        let ViewDrawRequest {
            entities,
            particle_instances,
            trail_strips,
            target,
            settings,
            exclude_view_textures,
            pre_debug,
            presence,
            multi_view,
            submit_now,
        } = request;
        #[cfg(feature = "allocation-tracing")]
        let mut work = crate::allocation_probe::Scope::new();
        // Use the exact padded/snapped projection used by this view's shaders.
        // Recompute for every secondary and primary view; this is not simulation state.
        let mut gpu_visible: BorrowedVecLease<'_, &'static str, &'a str> =
            BorrowedVecLease::new(&mut staging.containers.gpu_visible);
        if presence.gpu_particles {
            gpu_visible.extend(
                entities
                    .iter()
                    .filter(|e| e.active && !(exclude_view_textures && e.view_texture.is_some()))
                    .filter_map(|e| {
                        let source = e.gpu_particle_emitter.as_ref()?;
                        let state = e.gpu_particle_state.as_ref()?;
                        gpu_bounds::visible(source, state, entity_matrix(e), self.view_projection)
                            .then_some(e.id.as_str())
                    }),
            );
            gpu_visible.sort_unstable();
            gpu_visible.dedup();
        }
        let has_effects = !particle_instances.is_empty() || !trail_strips.is_empty();
        let mut hidden_emitters: BorrowedVecLease<'_, &'static str, &'a str> =
            BorrowedVecLease::new(&mut staging.containers.hidden_emitters);
        if has_effects {
            hidden_emitters.extend(
                entities
                    .iter()
                    .filter(|e| !e.active && !(exclude_view_textures && e.view_texture.is_some()))
                    .map(|e| e.id.as_str()),
            );
            hidden_emitters.sort_unstable();
            hidden_emitters.dedup();
        }
        staging.containers.mesh_particles.clear();
        if particle_instances.iter().any(|p| p.mesh.is_some()) {
            particles::fill_meshes_sorted_into(
                particle_instances,
                &hidden_emitters,
                &mut staging.containers.mesh_particles,
            )
            .map_err(error)?;
        }
        let mesh_particles: &[RenderEntity] = &staging.containers.mesh_particles;
        // Bound source complexity before expanding repeated imported geometry.
        let mut particle_triangles = 0usize;
        for p in mesh_particles {
            let asset = self
                .assets
                .get(p.mesh_id.as_ref().unwrap())
                .ok_or_else(|| error("Mesh particle asset is not loaded"))?;
            if !asset.skins.is_empty()
                || asset
                    .parts
                    .iter()
                    .any(|part| !part.morph_targets.is_empty())
            {
                return Err(error(
                    "Mesh particles require static unskinned geometry without morph targets",
                ));
            }
            particle_triangles += asset
                .parts
                .iter()
                .map(|part| part.count as usize / 3)
                .sum::<usize>();
        }
        if particle_triangles > 131072 {
            return Err(error("Mesh particle frame exceeds 131072 triangles"));
        }

        if let Some(message) = self.gpu_failure() {
            return Err(error(message));
        }
        // Validate the complete lighting candidate before writing any frame buffers.
        let lighting2d_active = if presence.light2d {
            lighting2d::extract_if_active_for_view_into(
                entities,
                Some(self.view_projection),
                &mut staging.containers.lighting2d_scratch,
            )
            .map_err(error)?
        } else {
            false
        };
        let view_camera = self.effective_camera();
        let view_aspect = self.aspect();
        let view_projection = self.view_projection;
        let view_frustum = view_projection
            .to_cols_array()
            .iter()
            .all(|v| v.is_finite())
            .then(|| gpu_bounds::FrustumPlanes::new(view_projection));
        let sprite_batches = Arc::clone(&self.sprite_batches);
        let mut sprite_quads: BorrowedVecLease<'_, sprites::Quad<'static>, sprites::Quad<'_>> =
            BorrowedVecLease::new(&mut staging.containers.sprite_quads);
        let sprite_statistics = if presence.sprite_or_tilemap || !sprite_batches.batches.is_empty()
        {
            #[cfg(feature = "allocation-tracing")]
            let _preparation = crate::allocation_probe::PreparationScope::new(0);
            let mut sprite_batch_chunks: BorrowedChunkVecLease<
                '_,
                sprites::Quad<'static>,
                sprites::Quad<'_>,
            > = BorrowedChunkVecLease::new(&mut staging.containers.sprite_batch_chunks);
            let mut statistics = if presence.sprite_or_tilemap {
                sprites::extract_visible_quads_into_with_scratch(
                    entities,
                    view_projection,
                    &mut sprite_quads,
                    &mut sprite_batch_chunks,
                )
                .map_err(error)?
            } else {
                sprites::VisibilityStatistics::default()
            };
            if !sprite_batches.batches.is_empty() {
                sprites::append_validated_batch_quads_with_scratch(
                    &sprite_batches,
                    Some(view_projection),
                    &mut sprite_quads,
                    &mut sprite_batch_chunks,
                    &mut statistics,
                )
                .map_err(error)?;
            }
            statistics
        } else {
            sprites::VisibilityStatistics::default()
        };
        for batch in &sprite_batches.batches {
            if !self.textures.contains_key(&batch.texture)
                && batch.instances.iter().any(|inst| inst.tint[3] > 0.)
            {
                return Err(error(format!(
                    "Quad texture {} is not loaded",
                    batch.texture
                )));
            }
        }
        self.sprite_visibility = sprite_statistics;
        let sprite_materials = &mut staging.containers.sprite_materials;
        let sprite_material_used = &mut staging.containers.sprite_material_used;
        let sprite_material_cache = &mut staging.containers.sprite_material_cache;
        // Camera visibility must not hide missing assets or invalid authored
        // surface parameters. Host asset discovery/retention also stays complete.
        if presence.sprite_or_tilemap {
            for entity in entities.iter().filter(|entity| entity.active) {
                let texture = if let Some(sprite) = &entity.sprite {
                    (sprite.tint[3] > 0. || entity.surface.is_some()).then_some(&sprite.texture)
                } else if let Some(map) = &entity.tilemap {
                    (map.tint[3] > 0. || entity.surface.is_some()).then_some(&map.texture)
                } else {
                    None
                };
                if let Some(texture) = texture {
                    let missing = !self.textures.contains_key(texture);
                    if (missing || entity.surface.is_some())
                        && (entity.sprite.is_some()
                            || entity
                                .tilemap
                                .as_ref()
                                .is_some_and(|map| map.tiles.iter().any(Option::is_some)))
                    {
                        if missing {
                            return Err(missing_asset_error(
                                "Quad texture",
                                texture,
                                "is not loaded",
                            ));
                        }
                        let surface = entity.surface.as_deref();
                        let normal = entity
                            .light2d_receiver
                            .as_ref()
                            .and_then(|r| r.normal_texture.as_deref());
                        let emissive_tex = entity
                            .light2d_receiver
                            .as_ref()
                            .and_then(|r| r.emissive_texture.as_deref());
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
                        let receiver_material =
                            sprites::SpriteReceiverMaterial::from_entity(entity);
                        let cache_key = (
                            surface.map(|s| s as *const engine_model::SurfaceDefinition as usize),
                            normal_id,
                            emissive_tex_id,
                            receiver_material,
                        );
                        if let std::collections::hash_map::Entry::Vacant(slot) =
                            sprite_material_cache.entry(cache_key)
                        {
                            let key = self.sprite_material(
                                surface,
                                normal,
                                emissive_tex,
                                receiver_material,
                                true,
                            )?;
                            let idx = sprite_materials.len();
                            sprite_materials.push(key);
                            sprite_material_used.push(false);
                            slot.insert(idx);
                        }
                    }
                }
            }
        }
        let mut effect_surfaces: BorrowedVecLease<
            '_,
            (&'static str, &'static engine_model::SurfaceDefinition),
            (&'a str, &'a engine_model::SurfaceDefinition),
        > = BorrowedVecLease::new(&mut staging.containers.effect_surfaces);
        if has_effects && presence.surface {
            effect_surfaces.extend(
                entities
                    .iter()
                    .filter(|e| !(exclude_view_textures && e.view_texture.is_some()))
                    .filter_map(|e| e.surface.as_deref().map(|surface| (e.id.as_str(), surface))),
            );
            effect_surfaces.sort_unstable_by_key(|(id, _)| *id);
        }
        let mut particle_frame = staging.particles.lease();
        if !particle_instances.is_empty() {
            particles::fill_frame_with_view(
                particle_instances,
                particles::ParticleView {
                    camera: &view_camera,
                    aspect: view_aspect,
                    precomputed: Some((view_projection, view_frustum)),
                },
                &hidden_emitters,
                &effect_surfaces,
                &mut particle_frame,
            )
            .map_err(error)?;
        }
        let (decal_input, decal_output) = self.prepare_decals(
            entities,
            presence,
            view_frustum,
            &mut staging.containers.decal_source,
            &mut particle_frame.billboards,
        )?;
        self.effects_receipts = [decal_input, decal_output, particle_triangles];
        let trail_scratch = &mut staging.containers.trail_scratch;
        let mut trail_chunks: BorrowedVecLease<'_, trails::Chunk<'static>, trails::Chunk<'_>> =
            BorrowedVecLease::new(&mut staging.containers.trail_chunks);
        let (trail_statistics, trail_needs_soft_depth) = if trail_strips.is_empty() {
            trail_scratch.vertices.clear();
            (trails::Statistics::default(), false)
        } else {
            trails::fill_frame_sorted(
                trail_strips,
                &self.effective_camera(),
                self.aspect(),
                &hidden_emitters,
                &effect_surfaces,
                trail_scratch,
                &mut trail_chunks,
            )
            .map_err(error)?
        };
        for chunk in trail_chunks.iter() {
            if let Some(texture) = chunk.texture
                && !self.textures.contains_key(texture)
            {
                return Err(missing_asset_error(
                    "Trail texture",
                    texture,
                    "is not loaded",
                ));
            }
        }
        self.trail_vertex_count = trail_scratch.vertices.len();
        self.culled_trails = trail_statistics.culled_strips as u32;
        self.trail_statistics = trail_statistics;
        let mut trail_resized = false;
        if trail_scratch.vertices.len() > self.trail_capacity {
            self.trail_capacity = trail_scratch.vertices.len().next_power_of_two();
            self.trail_buffer = trails_gpu::vertex_buffer(&self.device, self.trail_capacity);
            trail_resized = true;
        }
        self.trail_upload_cache.write_if_changed(
            &self.queue,
            &self.trail_buffer,
            &trail_scratch.vertices,
            trail_resized,
        );
        self.particle_count = particle_instances.len();
        self.particle_culled = particle_frame.culled;
        self.culled_particles = particle_frame.frustum_culled as u32;
        self.particle_hidden = particle_frame.hidden;
        sprite_quads.extend(particle_frame.xy.drain(..));
        // Every quad in `sprite_quads` was already clip-tested against `view_projection`
        // during sprite/tilemap/batch/XY-particle extraction; skip redundant AABB rescanning.
        self.sprite_culled_quads = (self.sprite_visibility.culled_sprites as u32)
            .saturating_add(self.sprite_visibility.culled_tile_quads as u32);
        sprites::sort_quads_with_scratch(
            &mut sprite_quads,
            &mut staging.containers.sprite_sort_keys,
        );
        // Cutout pixel sprites leave the transparent painter list for the opaque pass.
        // The stable sort keeps painter order inside each group, and the cutout group
        // follows the blend group so one instance buffer serves both.
        let blend_count = if presence.pixel_sprite {
            let is_cutout = |quad: &sprites::Quad<'_>| quad.instance.pixel[2] > 0.5;
            if sprite_quads.iter().any(is_cutout) {
                sprite_quads.sort_by_key(is_cutout);
                sprite_quads.partition_point(|quad| !is_cutout(quad))
            } else {
                sprite_quads.len()
            }
        } else {
            sprite_quads.len()
        };
        for quad in &mut sprite_quads[blend_count..] {
            quad.instance.pixel[3] = self.outline_frame.owner(quad.entity).unwrap_or(0) as f32;
        }
        let mut xy_draws: BorrowedVecLease<'_, trails::XyDraw<'static>, trails::XyDraw<'_>> =
            BorrowedVecLease::new(&mut staging.containers.xy_draws);
        fill_xy_draws(&sprite_quads[..blend_count], &trail_chunks, &mut xy_draws);
        let mut cutout_batches: BorrowedVecLease<
            '_,
            sprites::QuadBatch<'static>,
            sprites::QuadBatch<'_>,
        > = BorrowedVecLease::new(&mut staging.containers.cutout_batches);
        fill_quad_batches(
            &sprite_quads[blend_count..],
            blend_count as u32,
            &mut cutout_batches,
        );
        // Validate textures once per draw batch (and per billboard particle) instead of
        // repeating up to 65,536 hashmap lookups per quad.
        for draw in xy_draws.iter() {
            if let trails::XyDraw::Quads(batch) = draw
                && let Some(texture) = batch.texture
                && !self.textures.contains_key(texture)
            {
                return Err(missing_asset_error(
                    "Quad texture",
                    texture,
                    "is not loaded",
                ));
            }
        }
        for batch in cutout_batches.iter() {
            if let Some(texture) = batch.texture
                && !self.textures.contains_key(texture)
            {
                return Err(missing_asset_error(
                    "Quad texture",
                    texture,
                    "is not loaded",
                ));
            }
        }
        for billboard in &particle_frame.billboards {
            if let Some(texture) = billboard.quad.texture
                && !self.textures.contains_key(texture)
            {
                return Err(missing_asset_error(
                    "Quad texture",
                    texture,
                    "is not loaded",
                ));
            }
        }
        self.upload_sprite_quads(&sprite_quads, &xy_draws, &mut staging.uploads.sprites);
        self.skin_draws = 0;
        self.toon_row_clamped.set(0);
        self.skin_vertices = 0;
        self.skin_palettes_uploaded = 0;
        self.skin_palettes_skipped_unchanged = 0;
        self.skin_palettes_skipped_culled = 0;
        self.skin_bytes_uploaded = 0;
        if self.skin_pool.begin_view() {
            self.skin_pool_generation = self.skin_pool_generation.wrapping_add(1);
        }
        self.morph_vertices = 0;
        self.lod_culled = 0;
        self.dither_skipped = 0;
        self.mesh_lod_receipts.clear();
        self.terrain_receipts.clear();
        self.environment_receipts.begin_view();
        let environment = if presence.environment {
            environment::frame(entities).map_err(error)?
        } else {
            environment::Frame::default()
        };
        #[cfg(feature = "allocation-tracing")]
        work.stage(1);
        // Ordinary entities are already complete projections. Only mesh LOD
        // needs owned per-view substitutions; keep those alive through encoding
        // so borrowed material/entity identities cannot outlive their source.
        let has_entity_mesh_lod = presence.mesh_lod
            && entities
                .iter()
                .any(|e| e.mesh_lod.is_some() && e.instance_set.is_none());
        let selected_meshes = if has_entity_mesh_lod {
            selection::Selection::new(entities, |e| {
                (e.active
                    && !(exclude_view_textures && e.view_texture.is_some())
                    && e.mesh_lod.is_some()
                    && e.instance_set.is_none())
                .then(|| self.mesh_level_selection(e))
            })
        } else {
            selection::Selection::borrowed(entities)
        };
        let mut transparent: BorrowedVecLease<
            '_,
            TransparentPending<'static>,
            TransparentPending<'_>,
        > = BorrowedVecLease::new(&mut staging.containers.transparent);
        let mut pending_skins: BorrowedVecLease<'_, PendingSkinWork<'static>, PendingSkinWork<'_>> =
            BorrowedVecLease::new(&mut staging.containers.pending_skins);
        let camera_frustum = (!view_camera.flat_2d).then_some(view_frustum).flatten();
        #[cfg(feature = "allocation-tracing")]
        work.stage(2);
        let prepared_storage = if !has_entity_mesh_lod {
            self.prepare_entity_transforms(entities, multi_view);
            (self.prepared_transforms_key == Some((entities.as_ptr() as usize, entities.len())))
                .then(|| std::mem::take(&mut self.prepared_transforms))
        } else {
            None
        };
        let collect_result = self.collect_mesh_draws(
            &selected_meshes,
            prepared_storage.as_deref(),
            mesh_particles,
            exclude_view_textures,
            &environment,
            &mut MeshCollectBuffers {
                group_map: &mut staging.containers.group_map,
                group_keys: &mut staging.containers.group_keys,
                group_lists: &mut staging.containers.group_lists,
                transparent: &mut transparent,
                pending_skins: &mut pending_skins,
                skin_scratch: &mut staging.containers.skin_scratch,
                camera_frustum: camera_frustum.as_ref(),
            },
        );
        if let Some(storage) = prepared_storage {
            self.prepared_transforms = storage;
        }
        collect_result?;
        #[cfg(feature = "allocation-tracing")]
        work.stage(3);
        let static_count = self.build_opaque_batches(
            entities,
            presence,
            &environment,
            &mut OpaqueBatchBuffers {
                group_keys: &staging.containers.group_keys,
                group_lists: &mut staging.containers.group_lists,
                group_order: &mut staging.containers.group_order,
                instances: &mut staging.uploads.meshes,
                batches: &mut staging.containers.batches,
                instance_world_bounds: &mut staging.containers.instance_world_bounds,
                bounds_spans: &mut staging.containers.bounds_spans,
            },
        )?;
        let opaque_instance_end = staging.uploads.meshes.len();
        #[cfg(feature = "allocation-tracing")]
        work.stage(4);
        let mut transparent_order: BorrowedVecLease<
            '_,
            particles::TransparentEntry<'static>,
            particles::TransparentEntry<'_>,
        > = BorrowedVecLease::new(&mut staging.containers.transparent_order);
        let mut transparent_draws: BorrowedVecLease<
            '_,
            TransparentDraw<'static>,
            TransparentDraw<'_>,
        > = BorrowedVecLease::new(&mut staging.containers.transparent_draws);
        let weighted = target.oit.is_some();
        self.build_transparent_draws(&mut TransparentBuildBuffers {
            entities,
            gpu_visible: &gpu_visible,
            transparent: &mut transparent,
            transparent_order: &mut transparent_order,
            transparent_sort_order: &mut staging.containers.transparent_sort_order,
            transparent_draws: &mut transparent_draws,
            batches: &mut staging.containers.batches,
            instances: &mut staging.uploads.meshes,
            instance_world_bounds: &mut staging.containers.instance_world_bounds,
            billboards: &particle_frame.billboards,
            billboard_instances: &mut staging.uploads.billboards,
            trail_chunks: &trail_chunks,
            xy_draws: &xy_draws,
            weighted,
        })?;
        #[cfg(feature = "allocation-tracing")]
        work.stage(5);
        self.resolve_view_materials(
            settings,
            &mut MaterialResolveBuffers {
                batches: &mut staging.containers.batches,
                xy_draws: &xy_draws,
                cutout_batches: &cutout_batches,
                transparent_draws: &transparent_draws,
                sprite_materials,
                sprite_material_used,
                sprite_material_cache,
                xy_materials: &mut staging.containers.xy_materials,
                cutout_materials: &mut staging.containers.cutout_materials,
                transparent_materials: &mut staging.containers.transparent_materials,
                material_keys: &mut staging.containers.material_keys,
                post_materials: &mut staging.containers.post_materials,
                sprite_material_slots: &mut staging.containers.sprite_material_slots,
                post_material_slots: &mut staging.containers.post_material_slots,
            },
        )?;
        let instances = &staging.uploads.meshes;
        let batches = &staging.containers.batches;
        if instances.len() > 50_000 {
            return Err(error(
                "Renderer exceeds the 50,000 primitive-instance budget",
            ));
        }
        self.mesh_instance_count = instances.len() + static_count;
        self.mesh_batch_count = batches.len();
        let mut instance_resized = false;
        if instances.len() > self.instance_capacity {
            self.instance_capacity = instances.len().next_power_of_two();
            self.instance_buffer = instance_buffer(
                &self.device,
                self.instance_capacity,
                self.gpu_cull.is_some(),
            );
            self.instance_buffer_generation = self.instance_buffer_generation.wrapping_add(1);
            instance_resized = true;
        }
        let (instances_changed, opaque_instances_changed) =
            self.instance_upload_cache.write_if_changed_with_prefix(
                &self.queue,
                &self.instance_buffer,
                instances,
                opaque_instance_end,
                instance_resized,
            );
        if instances_changed {
            self.instance_data_revision = self.instance_data_revision.wrapping_add(1);
        }
        if opaque_instances_changed {
            self.opaque_instance_data_revision = self.opaque_instance_data_revision.wrapping_add(1);
        }
        let shadow_plan = self.prepare_lighting_and_uniforms(
            entities,
            mesh_particles,
            batches,
            shadows::ViewLightingInputs {
                exclude_view_textures,
                presence,
                lighting2d_active,
                lighting2d_scratch: staging.containers.lighting2d_scratch.as_deref(),
            },
        )?;
        let lines = &mut staging.containers.lines;
        let grid_count = self.fill_editor_lines(entities, exclude_view_textures, lines);
        // This legacy bound applies only to editor grid/selection controls.
        // Explicit runtime diagnostics are admitted separately and never truncated.
        if lines.len() > 4096 {
            lines.truncate(4096);
        }
        let editor_count = lines.len() as u32;
        let extracted_debug;
        let debug = match pre_debug {
            Some(frame) => frame,
            None => {
                extracted_debug = debug::extract(entities).map_err(error)?;
                &extracted_debug
            }
        };
        lines.extend_from_slice(&debug.depth);
        let debug_depth_end = lines.len() as u32;
        lines.extend_from_slice(&debug.overlay);
        let has_debug_lines = !debug.depth.is_empty() || !debug.overlay.is_empty();
        self.line_upload_cache
            .write_if_changed(&self.queue, &self.line_buffer, lines, false);
        let line_counts = OverlayLineCounts {
            grid_count,
            editor_count,
            debug_depth_end,
            total_lines: lines.len() as u32,
        };
        self.scene_bvh
            .sync(batches, &staging.containers.instance_world_bounds);
        if !pending_skins.is_empty() {
            let shadow_frustums = &mut staging.containers.skin_shadow_frustums;
            shadow_frustums.clear();
            if self.shadows && shadow_plan.casters {
                shadow_frustums.push(gpu_bounds::FrustumPlanes::new(shadow_plan.light_projection));
                if shadow_plan.cascade_count == 2 {
                    shadow_frustums.push(gpu_bounds::FrustumPlanes::new(
                        shadow_plan.light_projection_far,
                    ));
                }
                for index in 0..self.local_shadow_faces {
                    let proj = Mat4::from_cols_array_2d(&shadow_plan.local_plan.projections[index]);
                    shadow_frustums.push(gpu_bounds::FrustumPlanes::new(proj));
                }
            }
            self.finalize_and_upload_visible_skins(
                &pending_skins,
                camera_frustum.as_ref(),
                shadow_frustums,
                &mut staging.containers.skin_scratch,
            )?;
        }
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Scene frame"),
            });
        self.encode_shadow_passes(
            &mut encoder,
            &shadow_plan,
            shadows::ShadowSceneData {
                batches,
                instances,
                instance_world_bounds: &staging.containers.instance_world_bounds,
            },
            shadows::ShadowPassScratch {
                visible_shadow: &mut staging.containers.visible_shadow_batches,
                shadow_frustum_visible: &mut staging.containers.shadow_frustum_visible,
                shadow_frustums: &mut staging.containers.shadow_frustums,
                shadow_cull_frustums: &mut staging.containers.shadow_cull_frustums,
                visible_instances: &mut staging.containers.visible_instances,
                bundle_ops: &mut staging.containers.bundle_ops,
                bundle_op_batches: &mut staging.containers.bundle_op_batches,
            },
        );
        target.soft.update(
            &self.queue,
            &self.effective_camera(),
            target.size,
            self.soft_depth_projection(target.size),
        );
        let visible_opaque = &mut staging.containers.visible_opaque;
        let (bvh_culled_draws, bvh_culled_instances) = if let Some(frustum) =
            camera_frustum.as_ref()
        {
            let culled = self
                .scene_bvh
                .query_camera_batches(frustum, batches, visible_opaque);
            order_visible_opaque_batches_front_to_back(batches, view_camera.eye(), visible_opaque);
            culled
        } else {
            visible_opaque.clear();
            visible_opaque.extend(
                batches
                    .iter()
                    .enumerate()
                    .filter_map(|(index, batch)| (!batch.blended).then_some((index, false))),
            );
            (0, 0)
        };
        self.prepare_gpu_cull(
            &mut encoder,
            batches::CameraGpuCullRequest {
                batches,
                visible_opaque,
                instance_world_bounds: &staging.containers.instance_world_bounds,
                frustum: camera_frustum.as_ref(),
                camera_eye: view_camera.eye(),
                has_outline_pass: target.outline.is_some(),
            },
        );
        self.encode_opaque_prepass(
            &mut encoder,
            &PrepassContext {
                target,
                settings,
                entities,
                particle_instances,
                gpu_visible: &gpu_visible,
                trail_needs_soft_depth,
                batches,
                visible_opaque,
                instances,
                instance_world_bounds: &staging.containers.instance_world_bounds,
                camera_frustum: camera_frustum.as_ref(),
                cutout_batches: &cutout_batches,
                has_debug_lines,
            },
            &mut staging.containers.visible_instances,
            &mut staging.containers.bundle_ops,
            &mut staging.containers.bundle_op_batches,
        );
        if presence.gpu_particles {
            self.compute_gpu_particles(&mut encoder, entities, &gpu_visible)?;
        } else {
            self.gpu_particle_receipts.clear();
        }
        let transparent_ctx = TransparentPassContext {
            target,
            entities,
            gpu_visible: &gpu_visible,
            batches,
            instance_world_bounds: &staging.containers.instance_world_bounds,
            camera_frustum: camera_frustum.as_ref(),
            transparent_draws: &transparent_draws,
            transparent_materials: &staging.containers.transparent_materials,
            sprite_materials,
            sprite_material_slots: &staging.containers.sprite_material_slots,
            weighted,
        };
        let can_merge_transparent = target.outline.is_none() && target.oit.is_none();
        let (opaque_front_to_back_draws, mut main_culled_draws, mut main_culled_instances) = self
            .encode_lit_scene_pass(
                &mut encoder,
                &LitSceneContext {
                    target,
                    grid_count,
                    batches,
                    visible_opaque,
                    instances,
                    instance_world_bounds: &staging.containers.instance_world_bounds,
                    camera_frustum: camera_frustum.as_ref(),
                    cutout_batches: &cutout_batches,
                    cutout_materials: &staging.containers.cutout_materials,
                    sprite_materials,
                    sprite_material_slots: &staging.containers.sprite_material_slots,
                    has_debug_lines,
                },
                &mut staging.containers.visible_instances,
                &mut staging.containers.bundle_ops,
                &mut staging.containers.bundle_op_batches,
                can_merge_transparent.then_some((
                    &transparent_ctx,
                    &mut xy_draws,
                    staging.containers.xy_materials.as_slice(),
                )),
            );
        main_culled_draws = main_culled_draws.saturating_add(bvh_culled_draws);
        main_culled_instances = main_culled_instances.saturating_add(bvh_culled_instances);
        if !can_merge_transparent {
            let (oit_cd, oit_ci) = self.encode_oit_passes(&mut encoder, &transparent_ctx);
            main_culled_draws = main_culled_draws.saturating_add(oit_cd);
            main_culled_instances = main_culled_instances.saturating_add(oit_ci);
            let (sorted_cd, sorted_ci) = self.encode_sorted_transparent_and_xy_pass(
                &mut encoder,
                &transparent_ctx,
                &mut xy_draws,
                &staging.containers.xy_materials,
            );
            main_culled_draws = main_culled_draws.saturating_add(sorted_cd);
            main_culled_instances = main_culled_instances.saturating_add(sorted_ci);
        }
        self.main_culled_draws = main_culled_draws;
        self.main_culled_instances = main_culled_instances;
        self.opaque_front_to_back_draws = opaque_front_to_back_draws;
        self.encode_post_and_overlay_passes(
            &mut encoder,
            target,
            settings,
            &staging.containers.post_materials,
            &staging.containers.post_material_slots,
            line_counts,
        );
        if submit_now {
            self.queue.submit([encoder.finish()]);
            Ok(None)
        } else {
            Ok(Some(encoder))
        }
    }

    /// Compute, validate, and upload compact active-joint palettes ONLY for skinned characters
    /// visible in the main camera or any active shadow frustum whose pose changed or is not yet
    /// resident on the GPU.
    fn finalize_and_upload_visible_skins(
        &mut self,
        pending_skins: &[PendingSkinWork<'_>],
        camera_frustum: Option<&gpu_bounds::FrustumPlanes>,
        shadow_frustums: &[gpu_bounds::FrustumPlanes],
        skin_scratch: &mut Vec<Mat4>,
    ) -> Result<(), RenderError> {
        let mut uploaded = 0usize;
        let mut skipped_unchanged = 0usize;
        let mut skipped_culled = 0usize;

        for work in pending_skins {
            let visible = match (camera_frustum, work.world_bounds) {
                (None, _) | (_, None) => true,
                (Some(cam), Some((lo, hi))) => {
                    cam.intersects_aabb(lo, hi)
                        || (work.casts_shadow
                            && shadow_frustums.iter().any(|f| f.intersects_aabb(lo, hi)))
                }
            };
            if !visible {
                skipped_culled += 1;
                continue;
            }
            if work.already_computed_in_collect {
                uploaded += 1;
                continue;
            }
            if work.pose_unchanged
                && self.skin_pool.is_gpu_synced(work.slot_id)
                && self.skin_pool.is_validated(work.slot_id)
            {
                skipped_unchanged += 1;
                continue;
            }

            let e = work.entity;
            let render_skin = e.skin.as_deref().unwrap();
            {
                let asset = self.assets.by_id(work.mesh_id);
                let inv_binds = &asset.skins[work.skin_index as usize].inverse_bind_matrices;
                let raw_dst = self.skin_pool.slot_matrices_mut(work.slot_id);
                skin::write_palette_matrices(
                    work.world,
                    &render_skin.joint_world_matrices,
                    inv_binds,
                    skin_scratch,
                    Some(raw_dst),
                )
                .map_err(error)?;
            }
            if !self.skin_pool.is_validated(work.slot_id) || work.morphed {
                let asset = self.assets.by_id(work.mesh_id);
                for part in asset
                    .parts
                    .iter()
                    .filter(|p| e.mesh_node.is_none_or(|node| p.node == Some(node as usize)))
                {
                    let sampled = if work.morphed {
                        morph::vertices(
                            &part.cpu_vertices,
                            &part.morph_targets,
                            &part.morph_weights,
                            e.morph_weights.as_deref(),
                        )
                        .map_err(error)?
                    } else {
                        std::borrow::Cow::Borrowed(part.cpu_vertices.as_slice())
                    };
                    let model = self.part_model(e, part);
                    skin::validate_skin(&sampled, skin_scratch.as_slice(), model).map_err(error)?;
                }
            }
            self.skin_pool.commit_pose(
                work.slot_id,
                skin_pool::SkinPoseKey {
                    mesh_id: work.mesh_id,
                    mesh_node: e.mesh_node,
                    skin_index: work.skin_index,
                    geometry_generation: self.geometry_generation,
                    world: work.world,
                    joint_worlds: &render_skin.joint_world_matrices,
                },
                work.world_bounds,
                !work.morphed,
            );
            uploaded += 1;
        }

        let (bytes_uploaded, resized) =
            self.skin_pool
                .flush_dirty(&self.device, &self.queue, &self.skin_layout);
        if resized {
            self.skin_pool_generation = self.skin_pool_generation.wrapping_add(1);
        }

        self.skin_palettes_uploaded = uploaded;
        self.skin_palettes_skipped_unchanged = skipped_unchanged;
        self.skin_palettes_skipped_culled = skipped_culled;
        self.skin_bytes_uploaded = bytes_uploaded;
        self.total_skin_palettes_uploaded = self
            .total_skin_palettes_uploaded
            .saturating_add(uploaded as u64);
        self.total_skin_palettes_skipped_unchanged = self
            .total_skin_palettes_skipped_unchanged
            .saturating_add(skipped_unchanged as u64);
        self.total_skin_palettes_skipped_culled = self
            .total_skin_palettes_skipped_culled
            .saturating_add(skipped_culled as u64);
        self.total_skin_bytes_uploaded = self
            .total_skin_bytes_uploaded
            .saturating_add(bytes_uploaded);
        Ok(())
    }
}
